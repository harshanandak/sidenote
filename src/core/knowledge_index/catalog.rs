//! Keeps the knowledge index in step with the merged catalog for hot read paths.
//!
//! A call stats the canonical folders (no file is opened). When the stamp matches the one saved
//! by the last complete sync, the caller is served from SQLite. Otherwise the caller's `build`
//! runs the usual full catalog load once and the index takes only the changed sources.
use super::{Error, Inventory, Kind, KnowledgeIndex, RefreshLock, Source, is_corrupt};
use std::{
    path::{Path, PathBuf},
    sync::Mutex,
};

/// Bump when the payload a builder writes changes shape, so old rows are rewritten.
pub const PAYLOAD_VERSION: &str = "4";
pub const ALL_KINDS: [Kind; 5] = [
    Kind::Meeting,
    Kind::Task,
    Kind::Person,
    Kind::Organization,
    Kind::Project,
];

/// Folders whose changes invalidate the index.
pub struct Roots {
    pub state: PathBuf,
    pub meetings: PathBuf,
    pub peers: PathBuf,
    /// This process's mutation generation, when edits made here should invalidate the stamp.
    pub generation: Option<u64>,
}
impl Roots {
    pub fn current() -> Self {
        Self {
            state: crate::core::state_dir(),
            meetings: crate::core::meetings_dir(),
            peers: crate::core::peers_dir(),
            generation: Some(crate::core::mutation_generation()),
        }
    }
    /// `None` when the stamp cannot be trusted (too many entries).
    ///
    /// In-process edits bump the mutation generation before their files settle; an extra rebuild is
    /// always safe. `state/local/meeting-inputs/<id>/<file>` is four levels deep, so the state root
    /// is scanned to depth four.
    pub fn stamp(&self) -> Option<String> {
        self.stamp_with_offset(&chrono::Local::now().offset().to_string())
    }

    pub(super) fn stamp_with_offset(&self, offset: &str) -> Option<String> {
        let mut inventory = Inventory::default();
        inventory.add_value("schema", &super::SCHEMA_VERSION.to_string());
        inventory.add_value("payload", PAYLOAD_VERSION);
        inventory.add_value("app", env!("CARGO_PKG_VERSION"));
        inventory.add_value("zone", offset);
        if let Some(generation) = self.generation {
            inventory.add_value("mutation", &generation.to_string());
        }
        inventory.add_root("state", &self.state, 4, &["index", "logs"]);
        inventory.add_root("meetings", &self.meetings, 2, &[]);
        inventory.add_root("peers", &self.peers, 3, &[]);
        inventory.finish()
    }
}

pub struct Built {
    pub sources: Vec<Source>,
    /// Catalog load warnings. Any warning means the build is incomplete: its rows are written, but
    /// the inventory stamp is withheld so the next read rebuilds from canonical data.
    pub warnings: Vec<String>,
    /// Small JSON values readers need alongside rows, such as project aliases.
    pub meta: Vec<(String, String)>,
}

/// What a read saw: whether it rebuilt from the catalog, and the warnings of that build.
pub struct View<'a> {
    pub index: &'a KnowledgeIndex,
    pub warnings: Vec<String>,
    pub refreshed: bool,
}

/// One writer per process; other processes serialize on the refresh lock file.
static INDEX: Mutex<Option<KnowledgeIndex>> = Mutex::new(None);

pub(crate) struct RefreshOutcome {
    pub(crate) index: KnowledgeIndex,
    pub(crate) built: Option<Built>,
}

pub(crate) fn refresh_locked(
    mut index: KnowledgeIndex,
    roots: &Roots,
    check_integrity: bool,
    lock: &RefreshLock,
    build: impl FnOnce() -> Result<Built, String>,
) -> Result<RefreshOutcome, String> {
    index = index.adopt(lock).map_err(|e| e.to_string())?;
    if check_integrity && !index.is_intact() {
        index = index.rebuild(lock).map_err(|e| e.to_string())?;
    }
    let stamp = roots.stamp();
    let fresh = match (&stamp, current_stamp(&index)) {
        (Some(now), Ok(Some(saved))) => *now == saved,
        (_, Err(e)) if is_corrupt(&e) => {
            index = index.rebuild(lock).map_err(|e| e.to_string())?;
            false
        }
        _ => false,
    };
    if fresh {
        crate::core::meeting_delete::suppressed_ids(&roots.state).map_err(|e| e.to_string())?;
        return Ok(RefreshOutcome { index, built: None });
    }
    let built = build()?;
    match sync(&mut index, &built, stamp.as_deref()) {
        Ok(()) => {}
        Err(e) if is_corrupt(&e) => {
            index = index.rebuild(lock).map_err(|e| e.to_string())?;
            sync(&mut index, &built, stamp.as_deref()).map_err(|e| e.to_string())?;
        }
        Err(e) => return Err(e.to_string()),
    }
    Ok(RefreshOutcome {
        index,
        built: Some(built),
    })
}

pub fn with_fresh<T>(
    roots: &Roots,
    build: impl FnOnce() -> Result<Built, String>,
    mut read: impl FnMut(View<'_>) -> Result<T, String>,
) -> Result<T, String> {
    let path = KnowledgeIndex::path_in(&roots.state);
    let mut slot = INDEX.lock().unwrap_or_else(|e| e.into_inner());
    let acquired = RefreshLock::acquire(&path).map_err(|e| e.to_string())?;
    *slot = Some(
        match slot.take() {
            Some(index) if index.path() == path => index.adopt(&acquired),
            _ => KnowledgeIndex::open(&path, &acquired),
        }
        .map_err(|e| e.to_string())?,
    );
    let mut lock = Some(acquired);
    let index = slot.as_mut().unwrap();
    let snapshot = index
        .conn
        .unchecked_transaction()
        .map_err(|e| e.to_string())?;
    let stamp = roots.stamp();
    let fresh = matches!(
        (&stamp, current_stamp(index)),
        (Some(now), Ok(Some(saved))) if *now == saved
    );
    if fresh {
        crate::core::meeting_delete::suppressed_ids(&roots.state).map_err(|e| e.to_string())?;
        drop(lock.take());
        let warnings = saved_warnings(index);
        let result = read(View {
            index,
            warnings,
            refreshed: false,
        });
        drop(snapshot);
        let Err(error) = result else {
            return result;
        };
        if index.is_intact() {
            return Err(error);
        }
    } else {
        drop(snapshot);
    }
    let lock = match lock {
        Some(lock) => lock,
        None => RefreshLock::acquire(&path).map_err(|e| e.to_string())?,
    };
    let outcome = refresh_locked(slot.take().unwrap(), roots, fresh, &lock, build)?;
    *slot = Some(outcome.index);
    let index = slot.as_ref().unwrap();
    let _snapshot = index
        .conn
        .unchecked_transaction()
        .map_err(|e| e.to_string())?;
    current_stamp(index).map_err(|e| e.to_string())?;
    drop(lock);
    let refreshed = outcome.built.is_some();
    let warnings = match outcome.built {
        Some(built) => built.warnings,
        None => saved_warnings(slot.as_ref().unwrap()),
    };
    read(View {
        index: slot.as_ref().unwrap(),
        warnings,
        refreshed,
    })
}

fn saved_warnings(index: &KnowledgeIndex) -> Vec<String> {
    index
        .meta("warnings")
        .ok()
        .flatten()
        .and_then(|w| serde_json::from_str(&w).ok())
        .unwrap_or_default()
}

fn current_stamp(index: &KnowledgeIndex) -> Result<Option<String>, Error> {
    if !index.is_complete()? {
        return Ok(None);
    }
    index.meta("inventory")
}

/// Clears the saved stamp first: a crash between the sync and the stamp write must not leave an
/// old stamp valid.
///
/// Rows and warnings are written even for an incomplete build, but a build with warnings leaves
/// the inventory stamp empty. The next read then rebuilds from canonical data rather than serving
/// the incomplete catalog until an unrelated file change.
pub fn sync(index: &mut KnowledgeIndex, built: &Built, stamp: Option<&str>) -> Result<(), Error> {
    index.set_meta("inventory", "")?;
    index.sync(&ALL_KINDS, built.sources.iter().map(Ok))?;
    let warnings_json = serde_json::to_string(&built.warnings).unwrap_or_else(|_| "[]".into());
    let inventory = if built.warnings.is_empty() {
        stamp.unwrap_or("")
    } else {
        ""
    };
    let tx = index.conn.transaction()?;
    {
        let mut stmt = tx.prepare_cached(
            "INSERT INTO meta(key, value) VALUES(?1, ?2) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        )?;
        for (key, value) in &built.meta {
            stmt.execute(rusqlite::params![format!("x:{key}"), value])?;
        }
        stmt.execute(rusqlite::params!["warnings", warnings_json])?;
        stmt.execute(rusqlite::params!["inventory", inventory])?;
    }
    tx.commit()?;
    Ok(())
}

/// Recorder label for a meeting: the source device id when known, else the folder's device.
pub fn recorder(device: Option<&str>, source_device_id: Option<&str>) -> String {
    match (source_device_id, device) {
        (Some(id), _) if !id.is_empty() => id.to_owned(),
        (_, Some(device)) => format!("peer:{device}"),
        _ => "local".to_owned(),
    }
}

pub fn index_path(state: &Path) -> PathBuf {
    KnowledgeIndex::path_in(state)
}
