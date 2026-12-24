//! Multi-domain organization registers, immutable merge redirects and compaction-safe Undo.
pub mod migrate;
#[cfg(test)]
mod tests;

use super::{DeviceSettings, TaskStore, people, store_io, sync_state};
use meetings_domain::{PERSONAL_WORKSPACE_ID, entity::Register};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

static READ_SEQ: AtomicU64 = AtomicU64::new(1);

/// Monotonic read sequence shared across foreground and background company/org reads.
pub fn next_read_seq() -> u64 {
    READ_SEQ.fetch_add(1, Ordering::Relaxed)
}

pub const ORGS_STORE: &str = "organizations.json";
pub const REMOVED_COMPANY_MESSAGE: &str =
    "This company was removed. Your typed text is still here.";
const ORG_PREFIX: &str = "org:";
const MERGE_PREFIX: &str = "org_merge:";
const OP_PREFIX: &str = "org_op:";
const BACKUP_MAX: u64 = 1024 * 1024;
pub type Store = BTreeMap<String, Value>;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OrgKind {
    OwnOrg,
    Customer,
    Vendor,
    Partner,
    #[default]
    Other,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Organization {
    pub name: String,
    #[serde(default)]
    pub domains: Vec<String>,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub kind: OrgKind,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub instructions: String,
    #[serde(default)]
    pub archived: bool,
    pub updated_at: String,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct OrgMerge {
    pub into_org_id: String,
    pub op_id: String,
    pub active: bool,
    pub updated_at: String,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OrgOpKind {
    #[default]
    MergeOrg,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct OrgOp {
    pub kind: OrgOpKind,
    pub label: String,
    pub device_id: String,
    pub from_org_id: String,
    pub into_org_id: String,
    pub created_at: String,
    pub expected_post_versions: BTreeMap<String, String>,
    pub backup_rel: String,
    pub backup_blake3: String,
    pub undone_at: Option<String>,
    pub updated_at: String,
}
#[derive(Clone, Debug, Default)]
pub struct OrgsSnapshot {
    pub own_device: Option<String>,
    pub orgs: BTreeMap<String, Register<Organization>>,
    pub merges: BTreeMap<String, Register<OrgMerge>>,
    pub ops: BTreeMap<String, Register<OrgOp>>,
    pub merge_conflicts: Vec<Vec<String>>,
    pub problems: Vec<String>,
    pub read_seq: u64,
}

fn ensure(ok: bool, msg: &str) -> io::Result<()> {
    ok.then_some(()).ok_or_else(|| store_io::invalid(msg))
}
pub(crate) fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}
fn valid_id(id: &str) -> bool {
    !id.is_empty() && !id.contains(':')
}
fn hash_hex(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

pub fn normalize_domain(raw: &str) -> io::Result<String> {
    let raw = raw.trim().trim_start_matches('@');
    let ascii = idna::domain_to_ascii_cow(raw.as_bytes(), idna::AsciiDenyList::EMPTY)
        .map_err(|_| store_io::invalid("Organization domain is invalid"))?;
    let d = ascii.as_ref();
    let label = |l: &str| {
        let ch = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
        let ends = !l.starts_with('-') && !l.ends_with('-');
        !l.is_empty() && l.len() <= 63 && ends && l.bytes().all(ch)
    };
    let ok = !d.is_empty() && d.len() <= 253 && d.contains('.') && d.split('.').all(label);
    ensure(ok, "Organization domain is invalid")?;
    Ok(d.to_owned())
}

fn normalize_org(org: &mut Organization) -> io::Result<()> {
    let ws = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    org.name = ws(&org.name);
    ensure(!org.name.is_empty(), "Enter an organization name")?;
    ensure(
        org.notes.len() <= 32 * 1024 && org.instructions.len() <= 32 * 1024,
        "Text limit is 32 KiB",
    )?;
    let (mut seen, mut domains) = (BTreeSet::new(), Vec::with_capacity(org.domains.len()));
    for raw in &org.domains {
        let d = normalize_domain(raw)?;
        if seen.insert(d.clone()) {
            domains.push(d);
        }
    }
    org.domains = domains;
    let mut seen_a = BTreeSet::from([people::key(&org.name)]);
    org.aliases = org
        .aliases
        .iter()
        .map(|s| ws(s))
        .filter(|a| {
            let k = people::key(a);
            !k.is_empty() && seen_a.insert(k)
        })
        .collect();
    Ok(())
}

fn decode<T: DeserializeOwned>(value: &Value) -> io::Result<Register<T>> {
    let reg: Register<T> = serde_json::from_value(value.clone())
        .map_err(|_| store_io::invalid("Organization register is unreadable"))?;
    ensure(reg.workspace_id == PERSONAL_WORKSPACE_ID, "Wrong workspace")?;
    Ok(reg)
}
fn decode_at<T: DeserializeOwned>(store: &Store, key: &str, msg: &str) -> io::Result<Register<T>> {
    decode(store.get(key).ok_or_else(|| store_io::invalid(msg))?)
}
pub(crate) fn stamped<T: Serialize>(reg: &Register<T>, stamp: &str) -> io::Result<Value> {
    let mut val = serde_json::to_value(reg)?;
    val.as_object_mut()
        .ok_or_else(|| store_io::invalid("Invalid org"))?
        .insert("updated_at".into(), json!(stamp));
    Ok(val)
}
fn read_prefix<T: DeserializeOwned>(
    store: &Store,
    prefix: &str,
    problems: &mut Vec<String>,
) -> BTreeMap<String, Register<T>> {
    let mut out = BTreeMap::new();
    for (name, val) in store {
        if let Some(id) = name.strip_prefix(prefix) {
            if valid_id(id)
                && let Ok(reg) = decode::<T>(val)
            {
                out.insert(id.into(), reg);
            } else {
                problems.push(format!("Could not read organization register {name}"));
            }
        }
    }
    out
}
fn backup_path(root: &Path, op_id: &str) -> io::Result<PathBuf> {
    let ch = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
    ensure(!op_id.is_empty() && op_id.bytes().all(ch), "Invalid op id")?;
    let base = root.join("local/org-ops");
    let (dir, path) = (base.join(op_id), base.join(op_id).join("backup.json"));
    for p in [&base, &dir, &path] {
        store_io::reject_reparse(p)?;
    }
    Ok(path)
}
fn write_verified_backup(root: &Path, op_id: &str, bak: &[u8]) -> io::Result<(PathBuf, String)> {
    ensure(
        bak.len() as u64 <= BACKUP_MAX,
        "Merge backup exceeds size limit",
    )?;
    let (blake, path) = (hash_hex(bak), backup_path(root, op_id)?);
    store_io::atomic_write(&path, bak)?;
    let verified = store_io::read_bounded(&path, BACKUP_MAX)
        .ok()
        .is_some_and(|saved| hash_hex(&saved) == blake);
    if !verified {
        let _ = fs::remove_file(&path);
        if let Some(dir) = path.parent() {
            let _ = fs::remove_dir(dir);
        }
        return Err(store_io::invalid("Backup verification failed"));
    }
    Ok((path, blake))
}
fn active_merge(store: &Store, id: &str) -> io::Result<Option<Register<OrgMerge>>> {
    let raw = store.get(&format!("{MERGE_PREFIX}{id}"));
    Ok(raw
        .map(decode::<OrgMerge>)
        .transpose()?
        .filter(|r| r.data.active))
}
fn live_org_id(store: &Store, start: &str) -> io::Result<Option<String>> {
    let mut cur = start.to_string();
    let (mut path, mut seen) = (Vec::new(), BTreeMap::new());
    while let Some(merge) = active_merge(store, &cur)? {
        if let Some(&pos) = seen.get(&cur) {
            let mut cycle = path[pos..].to_vec();
            cycle.sort();
            cur = cycle[0].clone();
            break;
        }
        seen.insert(cur.clone(), path.len());
        path.push(cur);
        cur = merge.data.into_org_id;
    }
    let key = format!("{ORG_PREFIX}{cur}");
    let Some(raw) = store.get(&key) else {
        return Ok(None);
    };
    let org = decode::<Organization>(raw)?;
    Ok((!org.data.archived).then_some(cur))
}
fn removed_company_error() -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        store_io::UserMessage(REMOVED_COMPANY_MESSAGE.into()),
    )
}
fn check_endpoints(store: &Store, from: &str, into: &str) -> io::Result<(String, String)> {
    let a = decode_at::<Organization>(store, &format!("{ORG_PREFIX}{from}"), "Missing org")?;
    let b = decode_at::<Organization>(store, &format!("{ORG_PREFIX}{into}"), "Missing org")?;
    let ok = active_merge(store, from)?.is_none() && active_merge(store, into)?.is_none();
    ensure(ok, "Choose active organizations to merge")?;
    Ok((a.data.name, b.data.name))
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
        if next.data.into_org_id == from {
            return Ok(false);
        }
        cur = next.data.into_org_id;
    }
    Ok(true)
}

impl OrgsSnapshot {
    pub fn load(root: &Path) -> io::Result<Arc<Self>> {
        Self::load_inner(root, true)
    }
    /// Loads readable organizations even when this device's own journal is damaged,
    /// reporting the damage in `problems`. Use only for read-only agent tools.
    pub fn load_lenient(root: &Path) -> io::Result<Arc<Self>> {
        Self::load_inner(root, false)
    }
    fn load_inner(root: &Path, reject_own_bad: bool) -> io::Result<Arc<Self>> {
        let read_seq = next_read_seq();
        let (store, incomplete, own_bad): (Store, bool, bool) =
            sync_state::load_report_detail(root, ORGS_STORE)?;
        if reject_own_bad && own_bad {
            return Err(store_io::invalid(
                "Own journal is unreadable; refusing to edit or import",
            ));
        }
        let mut problems = Vec::new();
        if incomplete {
            problems.push(format!("Incomplete synced records in {ORGS_STORE}"));
        }
        let mut snap = Self {
            own_device: DeviceSettings::read_in(root)
                .ok()
                .map(|d| d.id)
                .filter(|id| !id.is_empty()),
            orgs: read_prefix(&store, ORG_PREFIX, &mut problems),
            merges: read_prefix(&store, MERGE_PREFIX, &mut problems),
            ops: read_prefix(&store, OP_PREFIX, &mut problems),
            merge_conflicts: Vec::new(),
            problems,
            read_seq,
        };
        let cycles: BTreeSet<_> = snap.merges.keys().filter_map(|k| snap.walk(k).1).collect();
        snap.merge_conflicts = cycles.into_iter().collect();
        Ok(Arc::new(snap))
    }
    fn walk(&self, id: &str) -> (String, Option<Vec<String>>) {
        let (mut path, mut seen, mut cur) = (Vec::new(), BTreeMap::new(), id);
        while let Some(m) = self.merges.get(cur).filter(|m| m.data.active) {
            if let Some(&pos) = seen.get(cur) {
                let mut cycle: Vec<String> = path[pos..].to_vec();
                cycle.sort();
                return (cycle[0].clone(), Some(cycle));
            }
            seen.insert(cur, path.len());
            path.push(cur.to_string());
            cur = &m.data.into_org_id;
        }
        (cur.into(), None)
    }
    pub fn resolve_org_id(&self, id: &str) -> (String, bool) {
        let (canon, cycle) = self.walk(id);
        (canon, cycle.is_some())
    }
    pub fn effective_domains(&self, id: &str) -> BTreeSet<String> {
        let canon = self.walk(id).0;
        let mut out = BTreeSet::new();
        for (k, r) in &self.orgs {
            if self.walk(k).0 == canon {
                out.extend(r.data.domains.iter().cloned());
            }
        }
        out
    }
    pub fn effective_aliases(&self, id: &str) -> BTreeSet<String> {
        let canon = self.walk(id).0;
        let cname = self.orgs.get(&canon).map(|o| people::key(&o.data.name));
        let mut out = BTreeSet::new();
        for (k, r) in &self.orgs {
            if self.walk(k).0 == canon {
                let n = &r.data.name;
                if !n.is_empty() && cname.as_deref() != Some(people::key(n).as_str()) {
                    out.insert(n.clone());
                }
                out.extend(r.data.aliases.iter().cloned());
            }
        }
        out
    }
    pub fn find_by_domain(&self, raw: &str) -> Vec<String> {
        let Ok(domain) = normalize_domain(raw) else {
            return Vec::new();
        };
        let mut hits = BTreeSet::new();
        for (id, r) in &self.orgs {
            if r.data.domains.iter().any(|d| d == &domain) {
                let canon = self.walk(id).0;
                if self.orgs.get(&canon).is_some_and(|o| !o.data.archived) {
                    hits.insert(canon);
                }
            }
        }
        hits.into_iter().collect()
    }
    pub fn find_by_name(&self, raw: &str) -> Vec<String> {
        let key = people::key(raw);
        if key.is_empty() {
            return Vec::new();
        }
        let mut hits = BTreeSet::new();
        for (id, r) in &self.orgs {
            let matches = people::key(&r.data.name) == key
                || r.data.aliases.iter().any(|a| people::key(a) == key);
            if matches {
                let canon = self.walk(id).0;
                if self.orgs.get(&canon).is_some_and(|o| !o.data.archived) {
                    hits.insert(canon);
                }
            }
        }
        hits.into_iter().collect()
    }
}

impl TaskStore {
    pub fn orgs_snapshot(&self) -> io::Result<Arc<OrgsSnapshot>> {
        OrgsSnapshot::load(&self.root)
    }
    pub fn update_org(
        &self,
        org_id: &str,
        change: impl FnOnce(&mut Organization),
    ) -> io::Result<Store> {
        ensure(valid_id(org_id), "Org id must be nonempty and without ':'")?;
        let key = format!("{ORG_PREFIX}{org_id}");
        sync_state::update_checked(&self.root, ORGS_STORE, |state: &mut Store| {
            let (mut reg, existed) = match state.get(&key) {
                Some(v) => (decode::<Organization>(v)?, true),
                None => (
                    Register::new(PERSONAL_WORKSPACE_ID, Default::default()),
                    false,
                ),
            };
            let before = reg.data.clone();
            change(&mut reg.data);
            normalize_org(&mut reg.data)?;
            if !(existed && reg.data == before) {
                state.insert(key.clone(), stamped(&reg, &now())?);
            }
            Ok(())
        })
    }
    pub fn edit_org(
        &self,
        org_id: &str,
        change: impl FnOnce(&mut Organization),
    ) -> io::Result<Store> {
        ensure(valid_id(org_id), "Org id must be nonempty and without ':'")?;
        sync_state::update_checked_complete(
            &self.root,
            ORGS_STORE,
            |state: &mut Store| {
                let Some(id) = live_org_id(state, org_id)? else {
                    return Err(removed_company_error());
                };
                let key = format!("{ORG_PREFIX}{id}");
                let mut reg = decode_at::<Organization>(state, &key, "Missing org")?;
                let before = reg.data.clone();
                change(&mut reg.data);
                normalize_org(&mut reg.data)?;
                if reg.data != before {
                    state.insert(key, stamped(&reg, &now())?);
                }
                Ok(())
            },
            |_| Ok(()),
        )
    }
    pub fn merge_orgs(&self, from: &str, into: &str) -> io::Result<String> {
        let valid = valid_id(from) && valid_id(into) && from != into;
        ensure(valid, "Choose two orgs")?;
        let own = DeviceSettings::load_in(&self.root)?;
        let (cur, incomplete): (Store, bool) = sync_state::load_report(&self.root, ORGS_STORE)?;
        ensure(!incomplete, "Repair unreadable organization journals first")?;
        let (from_name, into_name) = check_endpoints(&cur, from, into)?;
        let (mkey, op_id) = (
            format!("{MERGE_PREFIX}{from}"),
            sync_state::new_id(&self.root)?,
        );
        let bak = serde_json::to_vec(&json!({
            "schema_version": 1, "op_id": op_id, "from_org_id": from,
            "into_org_id": into, "previous_merge": cur.get(&mkey),
        }))?;
        let (path, blake) = write_verified_backup(&self.root, &op_id, &bak)?;
        let (stamp, label) = (now(), format!("Merge {from_name} into {into_name}"));
        let op_key = format!("{OP_PREFIX}{op_id}");
        let pub_res = sync_state::update_checked_complete(
            &self.root,
            ORGS_STORE,
            |state: &mut Store| {
                check_endpoints(state, from, into)?;
                let mut m = state
                    .get(&mkey)
                    .map(decode::<OrgMerge>)
                    .transpose()?
                    .unwrap_or_else(|| Register::new(PERSONAL_WORKSPACE_ID, Default::default()));
                (m.data.into_org_id, m.data.op_id, m.data.active) =
                    (into.into(), op_id.clone(), true);
                let mval = stamped(&m, &stamp)?;
                let mhash = hash_hex(&serde_json::to_vec(&Some(&mval))?);
                let op = OrgOp {
                    kind: OrgOpKind::MergeOrg,
                    label: label.clone(),
                    device_id: own.id.clone(),
                    from_org_id: from.into(),
                    into_org_id: into.into(),
                    created_at: stamp.clone(),
                    expected_post_versions: BTreeMap::from([(mkey.clone(), mhash)]),
                    backup_rel: format!("{op_id}/backup.json"),
                    backup_blake3: blake.clone(),
                    undone_at: None,
                    updated_at: stamp.clone(),
                };
                let op_reg = Register::new(PERSONAL_WORKSPACE_ID, op);
                state.insert(mkey.clone(), mval);
                state.insert(op_key.clone(), stamped(&op_reg, &stamp)?);
                Ok(())
            },
            |_| Ok(()),
        );
        if let Err(err) = pub_res {
            let confirmed_absent = matches!(
                sync_state::load_report::<Store>(&self.root, ORGS_STORE),
                Ok((s, false))
                    if !s.contains_key(&op_key)
                        && active_merge(&s, from)
                            .is_ok_and(|m| !m.is_some_and(|m| m.data.op_id == op_id))
            );
            if confirmed_absent {
                let _ = fs::remove_file(&path);
                if let Some(dir) = path.parent() {
                    let _ = fs::remove_dir(dir);
                }
            }
            return Err(err);
        }
        Ok(op_id)
    }
    pub fn undo_org_merge(&self, op_id: &str) -> io::Result<Store> {
        let path = backup_path(&self.root, op_id)?;
        let own = DeviceSettings::read_in(&self.root)?;
        let (op_key, stamp) = (format!("{OP_PREFIX}{op_id}"), now());
        sync_state::update_checked_complete(
            &self.root,
            ORGS_STORE,
            |state: &mut Store| {
                let mut op_reg = decode_at::<OrgOp>(state, &op_key, "Merge receipt not found")?;
                let op = &op_reg.data;
                ensure(op.undone_at.is_none(), "Merge already undone")?;
                ensure(op.device_id == own.id, "Undo only on merging device")?;
                let meta = !op.expected_post_versions.is_empty()
                    && op.backup_rel == format!("{op_id}/backup.json");
                ensure(meta, "Bad receipt")?;
                let bytes = store_io::read_bounded(&path, BACKUP_MAX)
                    .map_err(|_| store_io::invalid("Merge backup is missing"))?;
                ensure(hash_hex(&bytes) == op.backup_blake3, "Merge backup changed")?;
                let bak: Value = serde_json::from_slice(&bytes)
                    .map_err(|_| store_io::invalid("Merge backup is unreadable"))?;
                let ok_bak = (
                    bak["op_id"].as_str(),
                    bak["from_org_id"].as_str(),
                    bak["into_org_id"].as_str(),
                ) == (Some(op_id), Some(&op.from_org_id), Some(&op.into_org_id));
                ensure(ok_bak, "Merge backup mismatch")?;
                let blocked = has_non_cyclic_later_merge(state, &op.from_org_id, &op.into_org_id)?;
                ensure(!blocked, "Undo the later organization merge first")?;
                let mkey = format!("{MERGE_PREFIX}{}", op.from_org_id);
                let mut m = decode_at::<OrgMerge>(state, &mkey, "Merge missing")?;
                let ok =
                    m.data.active && m.data.op_id == op_id && m.data.into_org_id == op.into_org_id;
                ensure(ok, "Organization changed after merge; Undo refused")?;
                m.data.active = false;
                op_reg.data.undone_at = Some(stamp.clone());
                state.insert(mkey, stamped(&m, &stamp)?);
                state.insert(op_key.clone(), stamped(&op_reg, &stamp)?);
                Ok(())
            },
            |before: &Store| {
                let op = decode_at::<OrgOp>(before, &op_key, "Merge receipt not found")?.data;
                let vers = sync_state::settle_versions(&self.root, ORGS_STORE)?;
                let op_ver = vers
                    .get(&vec![op_key.clone()])
                    .ok_or_else(|| store_io::invalid("Missing org merge receipt version"))?;
                let (op_at, op_dev, _): (u64, String, String) = serde_json::from_str(op_ver)
                    .map_err(|_| store_io::invalid("Invalid org merge receipt version"))?;
                let same = op.expected_post_versions.iter().all(|(k, exp)| {
                    let expected =
                        serde_json::to_string(&(op_at, &op_dev, exp)).unwrap_or_default();
                    vers.get(&vec![k.clone()]).is_some_and(|c| {
                        sync_state::same_settle_version(&expected, c)
                            || sync_state::same_settle_version(exp, c)
                    })
                });
                ensure(same, "Organization changed after merge; Undo refused")
            },
        )
    }
}
