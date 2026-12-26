//! Guided person split preserving post-merge manual edits and immutable meeting files.
use super::merge_split::{
    BACKUP_DIR, BACKUP_MAX, SEQ, ensure, finish_pub, has_person, op_value, val_hash, valid_id,
    write_backup,
};
use super::records::*;
use super::snapshot::GraphSnapshot;
use crate::core::{
    DeviceSettings, TaskStore,
    orgs::{now, stamped},
    store_io, sync_state,
};
use meetings_domain::{PERSONAL_WORKSPACE_ID, entity::Register};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    sync::atomic::Ordering,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PendingSplitLinks {
    op_id: String,
    source_ids: Vec<String>,
    new_person_id: String,
    meeting_uuids: Vec<String>,
}

fn split_lock(root: &Path) -> io::Result<store_io::LockGuard> {
    store_io::lock(&root.join("local/locks/graph-split.lock"))
}

fn pending_links_path(root: &Path, op_id: &str) -> io::Result<PathBuf> {
    let path = root.join(BACKUP_DIR).join(op_id).join("pending_links.json");
    store_io::reject_reparse(&path)?;
    Ok(path)
}

fn apply_split_meeting_links(
    root: &Path,
    srcs: &[String],
    np: &str,
    meeting_uuids: &[String],
    stamp: &str,
) -> io::Result<()> {
    sync_state::update_checked_complete(
        root,
        LINK_STORE,
        |links: &mut Store| {
            for mid in meeting_uuids {
                for o in srcs {
                    let sk = format!("{}{mid}:{o}", MeetingPersonLink::PREFIX);
                    if let Some(raw) = links.get(&sk)
                        && let Ok(mut reg) = decode::<MeetingPersonLink>(raw)
                        && reg.data.state == ParticipantState::Confirmed
                    {
                        (reg.data.state, reg.data.locked) = (ParticipantState::Dismissed, true);
                        links.insert(sk, stamped(&reg, stamp)?);
                        let dst = Register::new(
                            PERSONAL_WORKSPACE_ID,
                            MeetingPersonLink {
                                state: ParticipantState::Confirmed,
                                locked: true,
                                ..Default::default()
                            },
                        );
                        let dk = format!("{}{mid}:{np}", MeetingPersonLink::PREFIX);
                        links.insert(dk, stamped(&dst, stamp)?);
                    }
                }
            }
            Ok(())
        },
        |_| Ok(()),
    )
    .map(drop)
}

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
        let (cur, incomplete): (Store, bool) = sync_state::load_report(&self.root, GRAPH_STORE)?;
        ensure(!incomplete, "Repair unreadable graph journals first")?;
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
        let merge_preconditions: BTreeMap<String, Option<Value>> = srcs
            .iter()
            .map(|o| {
                let mk = format!("{}{o}", PersonMerge::PREFIX);
                (mk.clone(), cur.get(&mk).cloned())
            })
            .collect();
        let bak = json!({
            "schema_version": 1,
            "seq": SEQ.fetch_add(1, Ordering::Relaxed),
            "op_id": op_id,
            "before_graph": before,
            "has_meeting_links": !spec.meeting_uuids.is_empty(),
        });
        let _split_guard = split_lock(&self.root)?;
        let (path, blake) = write_backup(&self.root, &op_id, &bak)?;
        let pending_path = if !spec.meeting_uuids.is_empty() {
            let p = pending_links_path(&self.root, &op_id)?;
            let pending = PendingSplitLinks {
                op_id: op_id.clone(),
                source_ids: srcs.iter().cloned().collect(),
                new_person_id: np.clone(),
                meeting_uuids: spec.meeting_uuids.clone(),
            };
            store_io::atomic_write(&p, &serde_json::to_vec(&pending)?)?;
            Some(p)
        } else {
            None
        };
        let op_key = format!("{}{op_id}", GraphOp::PREFIX);
        let res = sync_state::update_checked_complete(
            &self.root,
            GRAPH_STORE,
            |s: &mut Store| {
                ensure(
                    has_person(s, &spec.source_person_id) && !has_person(s, np),
                    "Person changed during split",
                )?;
                for (mk, prev) in &merge_preconditions {
                    ensure(
                        s.get(mk) == prev.as_ref(),
                        "Person merge changed during split",
                    )?;
                }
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
            },
            |_| Ok(()),
        );
        let op_id = finish_pub(&self.root, &op_id, &op_key, &path, res)?;
        if let Some(p) = pending_path {
            let src_list: Vec<String> = srcs.iter().cloned().collect();
            apply_split_meeting_links(&self.root, &src_list, np, &spec.meeting_uuids, &stamp)?;
            let _ = fs::remove_file(p);
        }
        Ok(op_id)
    }

    pub fn resume_pending_split_links(&self) -> io::Result<usize> {
        let _split_guard = split_lock(&self.root)?;
        let dir = self.root.join(BACKUP_DIR);
        let Ok(rd) = fs::read_dir(&dir) else {
            return Ok(0);
        };
        let (graph, incomplete): (Store, bool) = sync_state::load_report(&self.root, GRAPH_STORE)?;
        let mut resumed = 0;
        for entry in rd.flatten() {
            let p = entry.path().join("pending_links.json");
            if !p.exists() {
                continue;
            }
            store_io::reject_reparse(&p)?;
            let bytes = store_io::read_bounded(&p, BACKUP_MAX)?;
            let pending: PendingSplitLinks = serde_json::from_slice(&bytes)
                .map_err(|_| store_io::invalid("Pending split links unreadable"))?;
            let op_key = format!("{}{}", GraphOp::PREFIX, pending.op_id);
            if graph.contains_key(&op_key) {
                apply_split_meeting_links(
                    &self.root,
                    &pending.source_ids,
                    &pending.new_person_id,
                    &pending.meeting_uuids,
                    &now(),
                )?;
                let _ = fs::remove_file(&p);
                resumed += 1;
            } else if !incomplete {
                let _ = fs::remove_file(&p);
            }
        }
        Ok(resumed)
    }
}
