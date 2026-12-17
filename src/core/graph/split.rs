//! Guided person split preserving post-merge manual edits and immutable meeting files.
use super::merge_split::{
    SEQ, ensure, finish_pub, has_person, op_value, val_hash, valid_id, write_backup,
};
use super::records::*;
use super::snapshot::GraphSnapshot;
use crate::core::{
    DeviceSettings, TaskStore,
    orgs::{now, stamped},
    sync_state,
};
use meetings_domain::{PERSONAL_WORKSPACE_ID, entity::Register};
use serde_json::json;
use std::{collections::BTreeMap, io, sync::atomic::Ordering};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SplitSpec {
    pub source_person_id: String,
    pub new_person_id: String,
    pub new_display_name: String,
    pub alias_keys: Vec<String>,
    pub email_keys: Vec<String>,
    pub team_ids: Vec<String>,
    pub meeting_uuids: Vec<String>,
}

impl TaskStore {
    pub fn split_person(&self, spec: &SplitSpec) -> io::Result<String> {
        let name = spec
            .new_display_name
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let ok = valid_id(&spec.source_person_id)
            && valid_id(&spec.new_person_id)
            && spec.source_person_id != spec.new_person_id
            && !name.is_empty();
        ensure(ok, "Invalid split specification")?;
        let own = DeviceSettings::load_in(&self.root)?;
        let srcs = GraphSnapshot::load(&self.root)?.merged_sources(&spec.source_person_id);
        let cur: Store = sync_state::load(&self.root, GRAPH_STORE)?;
        ensure(
            has_person(&cur, &spec.source_person_id) && !has_person(&cur, &spec.new_person_id),
            "Invalid split people",
        )?;
        let (op_id, stamp, np) = (sync_state::new_id(&self.root)?, now(), &spec.new_person_id);
        let (ck, nk) = (
            format!("{}{np}", PersonCore::PREFIX),
            format!("{}{np}", PersonName::PREFIX),
        );
        let mut before = BTreeMap::from([(ck.clone(), None), (nk.clone(), None)]);
        let mut pairs = Vec::new();
        for (pfx, keys) in [
            (PersonAlias::PREFIX, &spec.alias_keys),
            (PersonEmail::PREFIX, &spec.email_keys),
        ] {
            for k in keys {
                if let Some((o, s)) = k.split_once(':')
                    && srcs.contains(o)
                {
                    pairs.push((format!("{pfx}{k}"), format!("{pfx}{np}:{s}")));
                }
            }
        }
        for tid in &spec.team_ids {
            for o in &srcs {
                pairs.push((
                    format!("{}{tid}:{o}", Membership::PREFIX),
                    format!("{}{tid}:{np}", Membership::PREFIX),
                ));
            }
        }
        let mut writes = Vec::new();
        for (sk, dk) in pairs {
            if let Some(raw) = cur.get(&sk)
                && raw["active"].as_bool() == Some(true)
            {
                let (mut sv, mut dv) = (raw.clone(), raw.clone());
                (sv["active"], sv["updated_at"]) = (json!(false), json!(stamp));
                (dv["active"], dv["updated_at"]) = (json!(true), json!(stamp));
                before.insert(sk.clone(), Some(raw.clone()));
                before.insert(dk.clone(), cur.get(&dk).cloned());
                writes.extend([(sk, sv), (dk, dv)]);
            }
        }
        let bak = json!({
            "schema_version": 1,
            "seq": SEQ.fetch_add(1, Ordering::Relaxed),
            "op_id": op_id,
            "before_graph": before,
            "has_meeting_links": !spec.meeting_uuids.is_empty(),
        });
        let (path, blake) = write_backup(&self.root, &op_id, &bak)?;
        let op_key = format!("{}{op_id}", GraphOp::PREFIX);
        let res = sync_state::update_checked(&self.root, GRAPH_STORE, |s: &mut Store| {
            for (k, prev) in &before {
                ensure(s.get(k) == prev.as_ref(), "Person changed during split")?;
            }
            let pn = PersonName {
                display_name: name.clone(),
                locked: true,
                ..Default::default()
            };
            let mut all = vec![
                (
                    ck.clone(),
                    stamped(
                        &Register::new(PERSONAL_WORKSPACE_ID, PersonCore::default()),
                        &stamp,
                    )?,
                ),
                (
                    nk.clone(),
                    stamped(&Register::new(PERSONAL_WORKSPACE_ID, pn), &stamp)?,
                ),
            ];
            all.extend(writes.iter().cloned());
            let mut exp = BTreeMap::new();
            for (k, v) in all {
                exp.insert(k.clone(), val_hash(&v)?);
                s.insert(k, v);
            }
            let meta = (
                own.id.as_str(),
                spec.source_person_id.as_str(),
                np.as_str(),
                op_id.as_str(),
                blake.as_str(),
                stamp.as_str(),
            );
            s.insert(
                op_key.clone(),
                op_value(GraphOpKind::SplitPerson, meta, exp)?,
            );
            Ok(())
        });
        let op_id = finish_pub(&self.root, &op_id, &op_key, &path, res)?;
        if !spec.meeting_uuids.is_empty() {
            sync_state::update_checked(&self.root, LINK_STORE, |links: &mut Store| {
                for mid in &spec.meeting_uuids {
                    for o in &srcs {
                        let sk = format!("{}{mid}:{o}", MeetingPersonLink::PREFIX);
                        if let Some(raw) = links.get(&sk)
                            && let Ok(mut reg) = decode::<MeetingPersonLink>(raw)
                            && reg.data.state == ParticipantState::Confirmed
                        {
                            (reg.data.state, reg.data.locked) = (ParticipantState::Dismissed, true);
                            links.insert(sk, stamped(&reg, &stamp)?);
                            let dst = Register::new(
                                PERSONAL_WORKSPACE_ID,
                                MeetingPersonLink {
                                    state: ParticipantState::Confirmed,
                                    locked: true,
                                    ..Default::default()
                                },
                            );
                            let dk = format!("{}{mid}:{np}", MeetingPersonLink::PREFIX);
                            links.insert(dk, stamped(&dst, &stamp)?);
                        }
                    }
                }
                Ok(())
            })?;
        }
        Ok(op_id)
    }
}
