//! Idempotent legacy `companies.json` migration into `organizations.json`.
use super::*;
use crate::core::{
    TaskStore,
    companies::{Catalog, Companies, Company},
    file_reads::STORE_MAX,
    people, store_io, sync_state,
};
use meetings_domain::{PERSONAL_WORKSPACE_ID, entity::Register};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
};

pub(crate) const META_KEY: &str = "migration_meta:legacy_v1";
const CHUNK_LIMIT: usize = 500;
const CHUNK_MAX_BYTES: usize = 2 * 1024 * 1024;
const BACKUP_DIR: &str = "local/graph-migration-backup";

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub(crate) struct MigrationMarker {
    pub(crate) backup_rel: String,
    pub(crate) source_hash: String,
    pub(crate) updated_at: String,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MigrationReport {
    pub migrated_orgs: usize,
    pub migrated_registers: usize,
    pub skipped_existing: usize,
    pub team_merge_suggestions: Vec<(String, String)>,
    pub returning_legacy_companies: Vec<String>,
    pub backup_rel: String,
    pub backup_blake3: String,
}
impl MigrationReport {
    pub(crate) fn from_marker(m: MigrationMarker) -> Self {
        let mut r = Self::default();
        (r.backup_rel, r.backup_blake3) = (m.backup_rel, m.source_hash);
        r
    }
}
pub(crate) fn legacy_org_id(c: &Company) -> String {
    if valid_id(&c.id) {
        c.id.clone()
    } else {
        format!("org-{}", &hash_hex(people::key(&c.name).as_bytes())[..16])
    }
}
pub(crate) fn read_marker(store: &Store) -> Option<MigrationMarker> {
    let val = store.get(META_KEY)?;
    decode::<MigrationMarker>(val).ok().map(|r| r.data)
}
pub(crate) fn commit_migration(
    root: &Path,
    target: (&str, &str),
    bytes: &[u8],
    planned: BTreeMap<String, Value>,
    stamp: &str,
) -> io::Result<MigrationReport> {
    let (store, tag) = target;
    let hash = hash_hex(bytes);
    let rel = format!("{tag}-{}/backup.json", &hash[..16]);
    let path = root.join(BACKUP_DIR).join(&rel);
    store_io::reject_reparse(&path)?;
    let same = || store_io::read_bounded(&path, STORE_MAX).map(|b| hash_hex(&b) == hash);
    if !path.try_exists()? || !same()? {
        store_io::atomic_write(&path, bytes)?;
    }
    ensure(same()?, "Migration backup verification failed")?;
    let m = MigrationMarker {
        backup_rel: rel,
        source_hash: hash,
        updated_at: stamp.into(),
    };
    let mut entries: Vec<(String, Value)> = planned.into_iter().collect();
    let mval = stamped(&Register::new(PERSONAL_WORKSPACE_ID, m.clone()), stamp)?;
    entries.push((META_KEY.into(), mval));
    let mut report = MigrationReport::from_marker(m);
    let mut chunks: Vec<Vec<(String, Value)>> = Vec::new();
    let mut cur_chunk = Vec::new();
    let mut cur_bytes = 0usize;
    for (k, v) in entries {
        let est = k.len() + serde_json::to_vec(&v)?.len() + 128;
        if !cur_chunk.is_empty()
            && (cur_chunk.len() >= CHUNK_LIMIT || cur_bytes.saturating_add(est) > CHUNK_MAX_BYTES)
        {
            chunks.push(std::mem::take(&mut cur_chunk));
            cur_bytes = 0;
        }
        cur_bytes = cur_bytes.saturating_add(est);
        cur_chunk.push((k, v));
    }
    if !cur_chunk.is_empty() {
        chunks.push(cur_chunk);
    }
    for chunk in chunks {
        let (mut cm, mut cs) = (0usize, 0usize);
        sync_state::update_checked(root, store, |state: &mut Store| {
            (cm, cs) = (0, 0);
            for (k, v) in &chunk {
                let n = usize::from(k != META_KEY);
                if state.contains_key(k) {
                    cs += n;
                } else {
                    state.insert(k.clone(), v.clone());
                    cm += n;
                }
            }
            Ok(())
        })?;
        (report.migrated_registers, report.skipped_existing) =
            (report.migrated_registers + cm, report.skipped_existing + cs);
    }
    Ok(report)
}
fn build_org(c: &Company) -> Option<Organization> {
    let mut notes = c.notes.clone().unwrap_or_default();
    while notes.len() > 32 * 1024 {
        notes.pop();
    }
    let dom = c.domain.as_deref().and_then(|d| normalize_domain(d).ok());
    let mut org = Organization::default();
    (org.name, org.aliases, org.notes) = (c.name.clone(), c.aliases.clone(), notes);
    org.domains = dom.into_iter().collect();
    normalize_org(&mut org).ok()?;
    Some(org)
}
fn returning_companies(
    root: &Path,
    store: &Store,
    cat: &Catalog,
    m: &MigrationMarker,
) -> Vec<String> {
    let p = root.join(BACKUP_DIR).join(&m.backup_rel);
    let base = (!m.backup_rel.is_empty() && store_io::reject_reparse(&p).is_ok())
        .then(|| store_io::read_bounded(&p, STORE_MAX).ok())
        .flatten()
        .filter(|b| hash_hex(b) == m.source_hash)
        .and_then(|b| serde_json::from_slice::<Catalog>(&b).ok());
    if let Some(b) = &base {
        return b
            .records
            .keys()
            .chain(cat.records.keys())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .filter(|id| b.records.get(*id) != cat.records.get(*id))
            .cloned()
            .collect();
    }
    let mut out = Vec::new();
    for (id, c) in &cat.records {
        let drifted = build_org(c).is_some_and(|w| {
            let k = format!("{ORG_PREFIX}{}", legacy_org_id(c));
            store
                .get(&k)
                .and_then(|v| decode::<Organization>(v).ok())
                .is_none_or(|r| {
                    r.data.name != w.name
                        || r.data.notes != w.notes
                        || w.domains.iter().any(|d| !r.data.domains.contains(d))
                })
        });
        if drifted {
            out.push(id.clone());
        }
    }
    out
}
impl TaskStore {
    pub fn migrate_legacy_orgs(&self) -> io::Result<MigrationReport> {
        let cur: Store = sync_state::load(&self.root, ORGS_STORE)?;
        if let Some(m) = read_marker(&cur) {
            let companies = Companies::load(&self.root)?;
            let bytes = serde_json::to_vec(&companies.catalog)?;
            let mut r = MigrationReport::from_marker(m.clone());
            if m.source_hash != hash_hex(&bytes) {
                r.returning_legacy_companies =
                    returning_companies(&self.root, &cur, &companies.catalog, &m);
            }
            return Ok(r);
        }
        let companies = Companies::migrate(&self.root)?;
        if companies.degraded {
            return Err(store_io::invalid(
                "Companies could not be read completely. Try again after the synced file is repaired.",
            ));
        }
        let bytes = serde_json::to_vec(&companies.catalog)?;
        let (stamp, mut planned) = (now(), BTreeMap::new());
        for c in companies.catalog.records.values() {
            let k = format!("{ORG_PREFIX}{}", legacy_org_id(c));
            if !planned.contains_key(&k)
                && let Some(org) = build_org(c)
            {
                let reg = Register::new(PERSONAL_WORKSPACE_ID, org);
                planned.insert(k, stamped(&reg, &stamp)?);
            }
        }
        let mut r = commit_migration(&self.root, (ORGS_STORE, "orgs"), &bytes, planned, &stamp)?;
        r.migrated_orgs = std::mem::take(&mut r.migrated_registers);
        Ok(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::companies::{Companies, Company};
    use serde_json::json;
    use std::fs;

    fn write_device(root: &Path, id: &str) -> io::Result<()> {
        fs::create_dir_all(root)?;
        fs::write(
            root.join("device.json"),
            serde_json::to_vec(&json!({"id": id, "name": format!("dev-{id}")}))?,
        )
    }

    #[test]
    fn org_migration_chunks_over_500_is_idempotent_and_surfaces_returning_offline_edits()
    -> io::Result<()> {
        let root = tempfile::tempdir()?;
        write_device(root.path(), &"1".repeat(32))?;
        sync_state::update::<Companies>(root.path(), "companies.json", |c| {
            c.catalog.migrated = true;
            for i in 0..520usize {
                let id = format!("c-{i:04}");
                c.catalog.records.insert(
                    id.clone(),
                    Company {
                        id,
                        name: format!("Org {i}"),
                        domain: Some(format!("org{i}.example.com")),
                        notes: Some("legacy".into()),
                        aliases: vec![format!("Alias {i}")],
                    },
                );
            }
        })?;
        let store = TaskStore::new(root.path().to_path_buf());
        store.update_org("c-0000", |o| {
            o.name = "Manual Override".into();
            o.instructions = "Keep user edit".into();
        })?;

        let first = store.migrate_legacy_orgs()?;
        assert_eq!(first.migrated_orgs, 519);
        assert_eq!(first.skipped_existing, 1);
        assert!(first.returning_legacy_companies.is_empty());
        assert!(
            root.path()
                .join("local/graph-migration-backup")
                .join(&first.backup_rel)
                .exists()
        );
        let snap = store.orgs_snapshot()?;
        assert_eq!(snap.orgs.len(), 520);
        assert_eq!(snap.orgs["c-0000"].data.name, "Manual Override");
        assert_eq!(snap.orgs["c-0519"].data.domains, vec!["org519.example.com"]);
        assert!(snap.problems.is_empty());

        let second = store.migrate_legacy_orgs()?;
        assert_eq!(second.migrated_orgs, 0);
        assert!(second.returning_legacy_companies.is_empty());

        Companies::save_company(
            root.path(),
            Company {
                id: "c-late".into(),
                name: "Returning Offline Co".into(),
                domain: Some("late.example.com".into()),
                notes: None,
                aliases: vec![],
            },
        )?;
        Companies::merge(root.path(), "c-0001", "c-0002")?;
        let drift = store.migrate_legacy_orgs()?;
        assert_eq!(
            drift.returning_legacy_companies,
            vec!["c-0001", "c-0002", "c-late"]
        );
        assert!(!store.orgs_snapshot()?.orgs.contains_key("c-late"));
        assert!(store.orgs_snapshot()?.orgs.contains_key("c-0001"));
        Ok(())
    }

    #[test]
    fn org_migration_splits_large_notes_chunks_below_journal_byte_limit() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let dev = "9".repeat(32);
        write_device(root.path(), &dev)?;
        let big_note = "n".repeat(32 * 1024);
        sync_state::update::<Companies>(root.path(), "companies.json", |c| {
            c.catalog.migrated = true;
            for i in 0..100usize {
                let id = format!("big-{i:03}");
                c.catalog.records.insert(
                    id.clone(),
                    Company {
                        id,
                        name: format!("Big Co {i}"),
                        domain: None,
                        notes: Some(big_note.clone()),
                        aliases: vec![],
                    },
                );
            }
        })?;
        let store = TaskStore::new(root.path().to_path_buf());
        let report = store.migrate_legacy_orgs()?;
        assert_eq!(report.migrated_orgs, 100);
        assert_eq!(store.orgs_snapshot()?.orgs.len(), 100);
        let jdir = root
            .path()
            .join("state")
            .join(&dev)
            .join(blake3::hash(ORGS_STORE.as_bytes()).to_hex().as_str());
        assert!(fs::read_dir(&jdir)?.count() >= 2);

        let root2 = tempfile::tempdir()?;
        write_device(root2.path(), &dev)?;
        let stamp = now();
        let mut planned = BTreeMap::new();
        for i in 0..135usize {
            let org = Organization {
                name: format!("Huge Co {i}"),
                notes: big_note.clone(),
                ..Default::default()
            };
            planned.insert(
                format!("{ORG_PREFIX}huge-{i:03}"),
                stamped(&Register::new(PERSONAL_WORKSPACE_ID, org), &stamp)?,
            );
        }
        let r2 = commit_migration(root2.path(), (ORGS_STORE, "orgs"), b"huge", planned, &stamp)?;
        assert_eq!(r2.migrated_registers, 135);
        assert_eq!(
            TaskStore::new(root2.path().to_path_buf())
                .orgs_snapshot()?
                .orgs
                .len(),
            135
        );
        Ok(())
    }
}
