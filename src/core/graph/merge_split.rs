//! Immutable person merge redirects and compaction-safe guarded Undo.
use super::records::*;
use super::snapshot::GraphSnapshot;
use crate::core::{
    DeviceSettings, TaskStore,
    orgs::{now, stamped},
    store_io, sync_state,
};
use meetings_domain::{PERSONAL_WORKSPACE_ID, entity::Register};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

pub(super) const BACKUP_DIR: &str = "local/graph-ops";
pub(super) const BACKUP_MAX: u64 = 1024 * 1024;
const MAX_BACKUPS: usize = 10;
pub(super) static SEQ: AtomicU64 = AtomicU64::new(1);

pub(super) fn ensure(ok: bool, msg: &str) -> io::Result<()> {
    ok.then_some(()).ok_or_else(|| store_io::invalid(msg))
}
pub(super) fn valid_id(id: &str) -> bool {
    !id.is_empty() && !id.contains(':')
}
pub(super) fn hash_hex(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}
pub(super) fn val_hash(v: &Value) -> io::Result<String> {
    Ok(hash_hex(&serde_json::to_vec(&Some(v))?))
}
fn decode_at<T: Payload>(store: &Store, key: &str, msg: &str) -> io::Result<Register<T>> {
    decode(store.get(key).ok_or_else(|| store_io::invalid(msg))?)
}
pub(super) fn backup_path(root: &Path, op_id: &str) -> io::Result<PathBuf> {
    let ch = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
    ensure(!op_id.is_empty() && op_id.bytes().all(ch), "Invalid op id")?;
    let path = root.join(BACKUP_DIR).join(op_id).join("backup.json");
    store_io::reject_reparse(&path)?;
    Ok(path)
}
pub(super) fn write_backup(root: &Path, op_id: &str, val: &Value) -> io::Result<(PathBuf, String)> {
    let bytes = serde_json::to_vec(val)?;
    let (blake, path) = (hash_hex(&bytes), backup_path(root, op_id)?);
    store_io::atomic_write(&path, &bytes)?;
    let saved = store_io::read_bounded(&path, BACKUP_MAX)?;
    ensure(hash_hex(&saved) == blake, "Backup verification failed")?;
    Ok((path, blake))
}
pub(super) fn prune_backups(root: &Path, keep: &str) {
    let Ok(rd) = fs::read_dir(root.join(BACKUP_DIR)) else {
        return;
    };
    let mut dirs = Vec::new();
    for e in rd.flatten() {
        let (Ok(m), Some(name)) = (e.metadata(), e.file_name().to_str().map(str::to_owned)) else {
            continue;
        };
        if m.is_dir() {
            let Some(seq) = store_io::read_bounded(&e.path().join("backup.json"), BACKUP_MAX)
                .ok()
                .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                .and_then(|v| v["seq"].as_u64())
            else {
                if name != keep {
                    let _ = fs::remove_dir(e.path());
                }
                continue;
            };
            dirs.push((
                m.modified().unwrap_or(std::time::UNIX_EPOCH),
                seq,
                name,
                e.path(),
            ));
        }
    }
    dirs.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    let mut drop_n = dirs.len().saturating_sub(MAX_BACKUPS);
    for (_, _, name, dir) in dirs {
        if drop_n > 0
            && name != keep
            && !dir.join("pending_links.json").exists()
            && fs::remove_dir_all(&dir).is_ok()
        {
            drop_n -= 1;
        }
    }
}
fn active_merge(store: &Store, id: &str) -> io::Result<Option<Register<PersonMerge>>> {
    let raw = store.get(&format!("{}{id}", PersonMerge::PREFIX));
    Ok(raw
        .map(decode::<PersonMerge>)
        .transpose()?
        .filter(|r| r.data.active))
}
pub(super) fn has_person(store: &Store, id: &str) -> bool {
    store.contains_key(&format!("{}{id}", PersonCore::PREFIX))
        || store.contains_key(&format!("{}{id}", PersonName::PREFIX))
}
fn check_merge_endpoints(store: &Store, from: &str, into: &str) -> io::Result<()> {
    ensure(
        has_person(store, from) && has_person(store, into),
        "Missing person",
    )?;
    ensure(
        active_merge(store, from)?.is_none() && active_merge(store, into)?.is_none(),
        "Choose active people to merge",
    )
}
fn has_non_cyclic_later_merge(store: &Store, from: &str, into: &str) -> io::Result<bool> {
    if active_merge(store, into)?.is_none() {
        return Ok(false);
    }
    let (mut seen, mut cur) = (BTreeSet::new(), into.to_string());
    while seen.insert(cur.clone()) {
        let Some(next) = active_merge(store, &cur)? else {
            return Ok(true);
        };
        if next.data.into_person_id == from {
            return Ok(false);
        }
        cur = next.data.into_person_id;
    }
    Ok(true)
}
fn has_extra_person_refs(
    root: &Path,
    state: &Store,
    np: &str,
    allowed: &BTreeSet<String>,
    op_key: &str,
) -> io::Result<bool> {
    let prefix_id = format!("{np}:");
    let suffix_id = format!(":{np}");
    for (k, v) in state {
        if k == op_key || allowed.contains(k) {
            continue;
        }
        let direct = [
            PersonCore::PREFIX,
            PersonName::PREFIX,
            PersonRole::PREFIX,
            PersonNotes::PREFIX,
            PersonOrg::PREFIX,
            PersonSide::PREFIX,
            PersonMerge::PREFIX,
        ]
        .iter()
        .any(|p| k.strip_prefix(p) == Some(np));
        let compound = [PersonAlias::PREFIX, PersonEmail::PREFIX]
            .iter()
            .any(|p| k.strip_prefix(p).is_some_and(|r| r.starts_with(&prefix_id)))
            || k.strip_prefix(Membership::PREFIX)
                .is_some_and(|r| r.ends_with(&suffix_id));
        if direct || compound {
            return Ok(true);
        }
        if k.starts_with(PersonMerge::PREFIX)
            && decode::<PersonMerge>(v)
                .map(|m| m.data.active && m.data.into_person_id == np)
                .unwrap_or(true)
        {
            return Ok(true);
        }
        if k.starts_with(GraphOp::PREFIX)
            && decode::<GraphOp>(v)
                .map(|o| {
                    o.data.undone_at.is_none()
                        && (o.data.from_person_id == np || o.data.into_person_id == np)
                })
                .unwrap_or(true)
        {
            return Ok(true);
        }
    }
    let (links, incomplete): (Store, bool) = sync_state::load_report(root, LINK_STORE)?;
    if incomplete {
        return Ok(true);
    }
    Ok(links
        .keys()
        .any(|k| k.starts_with(MeetingPersonLink::PREFIX) && k.ends_with(&suffix_id)))
}
fn check_versions(root: &Path, op_key: &str, exp: &BTreeMap<String, String>) -> io::Result<()> {
    let vers = sync_state::settle_versions(root, GRAPH_STORE)?;
    let raw = vers
        .get(&vec![op_key.into()])
        .ok_or_else(|| store_io::invalid("Missing version"))?;
    let (at, dev, _): (u64, String, String) =
        serde_json::from_str(raw).map_err(|_| store_io::invalid("Invalid receipt version"))?;
    let ok = exp.iter().all(|(k, e)| {
        let packed = serde_json::to_string(&(at, &dev, e)).unwrap_or_default();
        vers.get(&vec![k.clone()]).is_some_and(|c| {
            sync_state::same_settle_version(&packed, c) || sync_state::same_settle_version(e, c)
        })
    });
    ensure(ok, "Person changed after operation; Undo refused")
}
pub(super) fn op_value(
    kind: GraphOpKind,
    meta: (&str, &str, &str, &str, &str, &str),
    exp: BTreeMap<String, String>,
) -> io::Result<Value> {
    let (dev, from, into, op_id, blake, stamp) = meta;
    let mut op = GraphOp::default();
    (op.kind, op.label, op.device_id) = (kind, format!("{from}->{into}"), dev.into());
    (op.from_person_id, op.into_person_id) = (from.into(), into.into());
    (op.created_at, op.updated_at) = (stamp.into(), stamp.into());
    (op.expected_post_versions, op.backup_rel, op.backup_blake3) =
        (exp, format!("{op_id}/backup.json"), blake.into());
    stamped(&Register::new(PERSONAL_WORKSPACE_ID, op), stamp)
}
pub(super) fn finish_pub(
    root: &Path,
    op_id: &str,
    op_key: &str,
    path: &Path,
    res: io::Result<Store>,
) -> io::Result<String> {
    if let Err(err) = res {
        let confirmed_absent = matches!(
            sync_state::load_report::<Store>(root, GRAPH_STORE),
            Ok((s, false)) if !s.contains_key(op_key)
        );
        if confirmed_absent {
            let _ = fs::remove_file(path);
            if let Some(dir) = path.parent() {
                let _ = fs::remove_file(dir.join("pending_links.json"));
                let _ = fs::remove_dir(dir);
            }
        }
        return Err(err);
    }
    prune_backups(root, op_id);
    Ok(op_id.into())
}

impl GraphSnapshot {
    pub fn can_undo_op(&self, root: &Path, op_id: &str) -> bool {
        let Some(op) = self.ops.get(op_id).map(|r| &r.data) else {
            return false;
        };
        let (Ok(own), Ok(path)) = (DeviceSettings::read_in(root), backup_path(root, op_id)) else {
            return false;
        };
        op.undone_at.is_none()
            && op.device_id == own.id
            && op.backup_rel == format!("{op_id}/backup.json")
            && store_io::read_bounded(&path, BACKUP_MAX)
                .map(|b| hash_hex(&b) == op.backup_blake3)
                .unwrap_or(false)
    }
}

impl TaskStore {
    pub fn merge_people(&self, from: &str, into: &str) -> io::Result<String> {
        ensure(
            valid_id(from) && valid_id(into) && from != into,
            "Choose two people",
        )?;
        let own = DeviceSettings::load_in(&self.root)?;
        let (cur, incomplete): (Store, bool) = sync_state::load_report(&self.root, GRAPH_STORE)?;
        ensure(!incomplete, "Repair unreadable graph journals first")?;
        check_merge_endpoints(&cur, from, into)?;
        let (mkey, op_id, stamp) = (
            format!("{}{from}", PersonMerge::PREFIX),
            sync_state::new_id(&self.root)?,
            now(),
        );
        let op_key = format!("{}{op_id}", GraphOp::PREFIX);
        let bak = json!({"schema_version": 1, "seq": SEQ.fetch_add(1, Ordering::Relaxed), "op_id": op_id, "from_person_id": from, "into_person_id": into, "previous_merge": cur.get(&mkey)});
        let (path, blake) = write_backup(&self.root, &op_id, &bak)?;
        let res = sync_state::update_checked_complete(
            &self.root,
            GRAPH_STORE,
            |state: &mut Store| {
                check_merge_endpoints(state, from, into)?;
                let mut m = state
                    .get(&mkey)
                    .map(decode::<PersonMerge>)
                    .transpose()?
                    .unwrap_or_else(|| Register::new(PERSONAL_WORKSPACE_ID, Default::default()));
                (m.data.into_person_id, m.data.op_id, m.data.active) =
                    (into.into(), op_id.clone(), true);
                let mval = stamped(&m, &stamp)?;
                let exp = BTreeMap::from([(mkey.clone(), val_hash(&mval)?)]);
                let meta = (
                    own.id.as_str(),
                    from,
                    into,
                    op_id.as_str(),
                    blake.as_str(),
                    stamp.as_str(),
                );
                state.insert(mkey.clone(), mval);
                state.insert(
                    op_key.clone(),
                    op_value(GraphOpKind::MergePeople, meta, exp)?,
                );
                Ok(())
            },
            |_| Ok(()),
        );
        finish_pub(&self.root, &op_id, &op_key, &path, res)
    }

    pub fn undo_graph_op(&self, op_id: &str) -> io::Result<Store> {
        let (path, own) = (
            backup_path(&self.root, op_id)?,
            DeviceSettings::read_in(&self.root)?,
        );
        let (op_key, stamp) = (format!("{}{op_id}", GraphOp::PREFIX), now());
        sync_state::update_checked_complete(
            &self.root,
            GRAPH_STORE,
            |state: &mut Store| {
                let mut op_reg = decode_at::<GraphOp>(state, &op_key, "Graph receipt not found")?;
                let op = &op_reg.data;
                let ok = op.undone_at.is_none()
                    && op.device_id == own.id
                    && !op.expected_post_versions.is_empty()
                    && op.backup_rel == format!("{op_id}/backup.json");
                ensure(ok, "Undo refused")?;
                let bytes = store_io::read_bounded(&path, BACKUP_MAX)
                    .map_err(|_| store_io::invalid("Backup expired; use Guided Split instead"))?;
                ensure(hash_hex(&bytes) == op.backup_blake3, "Graph backup changed")?;
                let bak: Value = serde_json::from_slice(&bytes)
                    .map_err(|_| store_io::invalid("Graph backup is unreadable"))?;
                ensure(
                    bak["op_id"].as_str() == Some(op_id),
                    "Graph backup mismatch",
                )?;
                match op.kind {
                    GraphOpKind::MergePeople => {
                        let blocked = has_non_cyclic_later_merge(
                            state,
                            &op.from_person_id,
                            &op.into_person_id,
                        )?;
                        ensure(!blocked, "Undo the later person merge first")?;
                        let mkey = format!("{}{}", PersonMerge::PREFIX, op.from_person_id);
                        let mut m = decode_at::<PersonMerge>(state, &mkey, "Merge missing")?;
                        let same = m.data.active
                            && m.data.op_id == op_id
                            && m.data.into_person_id == op.into_person_id;
                        ensure(same, "Person changed after merge; Undo refused")?;
                        m.data.active = false;
                        state.insert(mkey, stamped(&m, &stamp)?);
                    }
                    GraphOpKind::SplitPerson => {
                        ensure(
                            !bak["has_meeting_links"].as_bool().unwrap_or(false),
                            "Split moved meeting links; use Guided Split",
                        )?;
                        let before = bak["before_graph"]
                            .as_object()
                            .ok_or_else(|| store_io::invalid("Missing split backup"))?;
                        let allowed: BTreeSet<String> = before.keys().cloned().collect();
                        ensure(
                            !has_extra_person_refs(
                                &self.root,
                                state,
                                &op.into_person_id,
                                &allowed,
                                &op_key,
                            )?,
                            "Split person has later records; Undo refused",
                        )?;
                        for (k, v) in before {
                            if v.is_null() {
                                state.remove(k);
                            } else {
                                state.insert(k.clone(), v.clone());
                            }
                        }
                    }
                }
                op_reg.data.undone_at = Some(stamp.clone());
                state.insert(op_key.clone(), stamped(&op_reg, &stamp)?);
                Ok(())
            },
            |before: &Store| {
                let op = decode_at::<GraphOp>(before, &op_key, "Graph receipt not found")?.data;
                if op.kind == GraphOpKind::SplitPerson {
                    let allowed: BTreeSet<String> =
                        op.expected_post_versions.keys().cloned().collect();
                    ensure(
                        !has_extra_person_refs(
                            &self.root,
                            before,
                            &op.into_person_id,
                            &allowed,
                            &op_key,
                        )?,
                        "Split person has later records; Undo refused",
                    )?;
                }
                check_versions(&self.root, &op_key, &op.expected_post_versions)
            },
        )
    }
}
