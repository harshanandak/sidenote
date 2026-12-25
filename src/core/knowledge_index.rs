//! Disposable SQLite (WAL + FTS5) query index over meetings and domain stores.
//!
//! Canonical data stays in recording folders, v2 JSON journals and the sync replica. This file
//! is a cache: it lives in its own DB under the state folder, is never read by `sidenote-sync`,
//! and is deleted and rebuilt whenever it is missing, unreadable or from another schema.
//!
//! Text is folded with Rust `to_lowercase` before it reaches FTS5, and the trigram tokenizer runs
//! case-sensitively over that folded text, so a match for a query of three or more characters is
//! exactly the substring test `search.rs` performs. Shorter queries have no trigram, so they fall
//! back to the same substring test over stored rows.
use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction, params};
use std::{
    borrow::Borrow,
    collections::{BTreeMap, HashMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, UNIX_EPOCH},
};

pub mod catalog;

/// Bump when the table layout or the meaning of a stored column changes; older files are rebuilt.
pub const SCHEMA_VERSION: i32 = 4;
/// Sources written per transaction, so a large rebuild never holds the write lock for long.
pub const BATCH: usize = 128;
/// After a sync, a WAL larger than this is truncated rather than only checkpointed.
const WAL_TRUNCATE_BYTES: u64 = 16 * 1024 * 1024;
pub const FILE: &str = "knowledge.sqlite3";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    Meeting,
    Task,
    Person,
    Organization,
    Project,
}
impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Meeting => "meeting",
            Kind::Task => "task",
            Kind::Person => "person",
            Kind::Organization => "organization",
            Kind::Project => "project",
        }
    }
    fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "meeting" => Kind::Meeting,
            "task" => Kind::Task,
            "person" => Kind::Person,
            "organization" => Kind::Organization,
            "project" => Kind::Project,
            _ => return None,
        })
    }
}

/// One indexed unit. `recorder` keeps two devices' copies of the same id apart.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub kind: Kind,
    pub key: String,
    pub recorder: String,
    /// Changes whenever any stored column or field changes; equal revisions are not rewritten.
    pub revision: String,
    /// Owning meeting for tasks; empty otherwise.
    pub parent: String,
    /// Catalog order. Rewritten in place without touching text when only the order moved.
    pub position: i64,
    pub started: Option<i64>,
    pub title: String,
    /// Caller-defined JSON returned verbatim.
    pub payload: String,
    /// Searchable text in priority order: the first matching field supplies the snippet.
    pub fields: Vec<(String, String)>,
}
impl Source {
    /// A content revision for sources with no upstream revision of their own.
    pub fn content_revision(&self) -> String {
        let mut h = blake3::Hasher::new();
        for part in [&self.parent, &self.title, &self.payload] {
            h.update(&(part.len() as u64).to_le_bytes());
            h.update(part.as_bytes());
        }
        h.update(&self.started.unwrap_or(i64::MIN).to_le_bytes());
        for (name, body) in &self.fields {
            h.update(&(name.len() as u64).to_le_bytes());
            h.update(name.as_bytes());
            h.update(&(body.len() as u64).to_le_bytes());
            h.update(body.as_bytes());
        }
        h.finalize().to_hex()[..32].to_string()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub kind: Kind,
    pub key: String,
    pub recorder: String,
    pub parent: String,
    pub started: Option<i64>,
    pub title: String,
    pub payload: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub row: Row,
    pub field: String,
    pub body: String,
}

/// Two or more recorders hold the same id with different content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Divergence {
    pub kind: Kind,
    pub key: String,
    /// (recorder, revision), sorted by recorder.
    pub revisions: Vec<(String, String)>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SyncStats {
    pub inserted: usize,
    pub updated: usize,
    pub moved: usize,
    pub unchanged: usize,
    pub deleted: usize,
    pub batches: usize,
}

#[derive(Debug)]
pub enum Error {
    Sql(rusqlite::Error),
    Io(io::Error),
    /// The caller's source iterator failed; committed batches stay, the sync is not marked complete.
    Source(String),
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Sql(e) => write!(f, "knowledge index: {e}"),
            Error::Io(e) => write!(f, "knowledge index: {e}"),
            Error::Source(e) => write!(f, "knowledge index source: {e}"),
        }
    }
}
impl std::error::Error for Error {}
impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Error::Sql(e)
    }
}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}
pub type Result<T> = std::result::Result<T, Error>;

/// Whether an error means the file itself is unusable and should be rebuilt.
pub fn is_corrupt(error: &Error) -> bool {
    matches!(
        error,
        Error::Sql(rusqlite::Error::SqliteFailure(e, _))
            if matches!(e.code, rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase)
    )
}

pub fn fold(text: &str) -> String {
    text.to_lowercase().replace('ς', "σ")
}

fn contains_folded(body: &str, folded_needle: &str, ascii_needle: bool) -> bool {
    if ascii_needle && body.is_ascii() {
        let needle = folded_needle.as_bytes();
        let haystack = body.as_bytes();
        return match needle {
            [] => true,
            [b] => haystack.iter().any(|&c| c.to_ascii_lowercase() == *b),
            [b0, b1] => haystack
                .windows(2)
                .any(|w| w[0].to_ascii_lowercase() == *b0 && w[1].to_ascii_lowercase() == *b1),
            _ => haystack.windows(needle.len()).any(|w| {
                w.iter()
                    .zip(needle)
                    .all(|(&h, &n)| h.to_ascii_lowercase() == n)
            }),
        };
    }
    fold(body).contains(folded_needle)
}

const SCHEMA: &str = "
CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE sources(
    id INTEGER PRIMARY KEY,
    kind TEXT NOT NULL,
    key TEXT NOT NULL,
    recorder TEXT NOT NULL,
    revision TEXT NOT NULL,
    parent TEXT NOT NULL,
    position INTEGER NOT NULL,
    started INTEGER,
    title TEXT NOT NULL,
    payload TEXT NOT NULL,
    UNIQUE(kind, key, recorder)
);
CREATE INDEX sources_order ON sources(kind, position, key, recorder);
CREATE INDEX sources_parent ON sources(kind, parent, position, key, recorder);
CREATE TABLE fields(
    id INTEGER PRIMARY KEY,
    source INTEGER NOT NULL,
    ord INTEGER NOT NULL,
    name TEXT NOT NULL,
    body TEXT NOT NULL
);
CREATE INDEX fields_source ON fields(source, ord);
CREATE VIRTUAL TABLE fields_fts USING fts5(
    folded, content='', contentless_delete=1, tokenize='trigram case_sensitive 1'
);
";

/// The advisory lock that serializes index file creation and repair across processes.
///
/// Hold this guard for the full span that may create, delete, or recreate the database files,
/// then drop it before lock-free reads.
pub struct RefreshLock(fs::File);

impl RefreshLock {
    /// Acquires `refresh.lock` beside the index at `path`, creating the index directory if needed.
    pub fn acquire(path: &Path) -> io::Result<Self> {
        let file = Self::open_file(path)?;
        file.lock()?;
        Ok(Self(file))
    }

    pub fn try_acquire(path: &Path) -> io::Result<Option<Self>> {
        let file = Self::open_file(path)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Self(file))),
            Err(fs::TryLockError::WouldBlock) => Ok(None),
            Err(fs::TryLockError::Error(error)) => Err(error),
        }
    }

    fn open_file(path: &Path) -> io::Result<fs::File> {
        let directory = path.parent().ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "missing knowledge index directory")
        })?;
        fs::create_dir_all(directory)?;
        fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(directory.join("refresh.lock"))
    }
}

impl Drop for RefreshLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

#[cfg(unix)]
fn file_id(path: &Path) -> io::Result<(u64, [u8; 16])> {
    use std::os::unix::fs::MetadataExt;
    let metadata = fs::metadata(path)?;
    Ok((metadata.dev(), u128::from(metadata.ino()).to_le_bytes()))
}

#[cfg(windows)]
fn file_id(path: &Path) -> io::Result<(u64, [u8; 16])> {
    super::meeting_router::inputs::file_id(&fs::File::open(path)?)
}

pub struct KnowledgeIndex {
    identity: (u64, [u8; 16]),
    generation: String,
    conn: Connection,
    path: PathBuf,
    /// True when `open` had to create the file from nothing.
    pub rebuilt: bool,
}

impl KnowledgeIndex {
    /// The index file under a state folder. Never the sync replica's DB.
    pub fn path_in(state: &Path) -> PathBuf {
        state.join("index").join(FILE)
    }

    /// Opens the index, recreating it when it is missing, corrupt or from another schema.
    ///
    /// `lock` must be the guard for `path` and must be held until this call returns.
    pub fn open(path: &Path, lock: &RefreshLock) -> Result<Self> {
        Self::open_with_timeout(path, Duration::from_secs(5), lock)
    }

    #[cfg(test)]
    fn open_with_busy_timeout(path: &Path, timeout: Duration, lock: &RefreshLock) -> Result<Self> {
        Self::open_with_timeout(path, timeout, lock)
    }

    fn open_with_timeout(path: &Path, timeout: Duration, lock: &RefreshLock) -> Result<Self> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        match Self::open_existing(path, timeout) {
            Ok(Some(index)) => Ok(index),
            Ok(None) => {
                remove_files(path, lock)?;
                Self::create(path, timeout, lock)
            }
            Err(error) if is_corrupt(&error) => {
                remove_files(path, lock)?;
                Self::create(path, timeout, lock)
            }
            Err(error) => Err(error),
        }
    }

    /// Deletes the file and starts again, for callers that hit corruption mid-query.
    ///
    /// `lock` must be the guard for this index's path and must be held until this call returns.
    pub fn rebuild(self, lock: &RefreshLock) -> Result<Self> {
        let path = self.path.clone();
        drop(self);
        remove_files(&path, lock)?;
        Self::create(&path, Duration::from_secs(5), lock)
    }

    /// Waits briefly for the single write lock, which another process (the app or the MCP owner)
    /// may hold.
    fn connect(path: &Path, timeout: Duration) -> Result<Connection> {
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(timeout)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "journal_size_limit", WAL_TRUNCATE_BYTES as i64)?;
        conn.pragma_update(None, "temp_store", "MEMORY")?;
        conn.pragma_update(None, "cache_size", -8000)?;
        Ok(conn)
    }

    /// Touches every table so a truncated or foreign file fails here, not on the hot path.
    fn open_existing(path: &Path, timeout: Duration) -> Result<Option<Self>> {
        if !path.exists() {
            return Ok(None);
        }
        let conn = Self::connect(path, timeout)?;
        let version: i32 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version != SCHEMA_VERSION {
            return Ok(None);
        }
        conn.query_row(
            "SELECT (SELECT count(*) FROM meta), (SELECT max(id) FROM sources), \
             (SELECT max(id) FROM fields), (SELECT count(*) FROM fields_fts WHERE fields_fts MATCH 'xyz')",
            [],
            |_| Ok(()),
        )?;
        let Some(generation) = Self::generation(&conn)? else {
            return Ok(None);
        };
        Ok(Some(Self {
            identity: file_id(path)?,
            generation,
            conn,
            path: path.to_owned(),
            rebuilt: false,
        }))
    }

    fn create(path: &Path, timeout: Duration, _lock: &RefreshLock) -> Result<Self> {
        let mut conn = Self::connect(path, timeout)?;
        let tx = conn.transaction()?;
        tx.execute_batch(SCHEMA)?;
        let generation: String = tx.query_row(
            "INSERT INTO meta VALUES ('generation', hex(randomblob(16))) RETURNING value",
            [],
            |r| r.get(0),
        )?;
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        tx.commit()?;
        Ok(Self {
            identity: file_id(path)?,
            generation,
            conn,
            path: path.to_owned(),
            rebuilt: true,
        })
    }

    fn generation(conn: &Connection) -> Result<Option<String>> {
        Ok(conn
            .query_row("SELECT value FROM meta WHERE key = 'generation'", [], |r| {
                r.get(0)
            })
            .optional()?)
    }

    fn adopt(self, lock: &RefreshLock) -> Result<Self> {
        if file_id(&self.path).is_ok_and(|id| id == self.identity)
            && matches!(Self::generation(&self.conn), Ok(Some(id)) if id == self.generation)
        {
            return Ok(self);
        }
        let path = self.path.clone();
        drop(self);
        Self::open(&path, lock)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Whether SQLite's quick check finds the file intact.
    pub fn is_intact(&self) -> bool {
        self.conn
            .query_row("PRAGMA quick_check(1)", [], |r| r.get::<_, String>(0))
            .is_ok_and(|result| result == "ok")
    }

    pub fn meta(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
            .optional()?)
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO meta(key, value) VALUES(?1, ?2) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    /// Replaces the full set of sources of `kinds` with `sources`, writing only what changed.
    ///
    /// Batches commit as they fill, so an interrupted sync keeps its progress; `complete` stays
    /// unset until the final batch, which also deletes rows the source no longer lists.
    /// A no-op sync over an already-complete index performs no write transactions or checkpoints.
    pub fn sync<I, S>(&mut self, kinds: &[Kind], sources: I) -> Result<SyncStats>
    where
        I: IntoIterator<Item = std::result::Result<S, String>>,
        S: Borrow<Source>,
    {
        let mut stats = SyncStats::default();
        let was_complete = self.is_complete()?;
        let mut known: HashMap<(Kind, String, String), (i64, String, i64)> = HashMap::new();
        if !kinds.is_empty() {
            let kinds_sql = kinds
                .iter()
                .map(|k| format!("'{}'", k.as_str()))
                .collect::<Vec<_>>()
                .join(",");
            let sql = format!(
                "SELECT id, kind, key, recorder, revision, position FROM sources \
                 WHERE kind IN ({kinds_sql})"
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, i64>(5)?,
                ))
            })?;
            for row in rows {
                let (id, kind, key, recorder, revision, position) = row?;
                if let Some(kind) = Kind::parse(&kind) {
                    known.insert((kind, key, recorder), (id, revision, position));
                }
            }
        }
        let mut marked_incomplete = false;
        let mut batch: Vec<S> = Vec::with_capacity(BATCH);
        for source in sources {
            let source = match source {
                Ok(source) => source,
                Err(error) => {
                    if !marked_incomplete {
                        let _ = self.set_meta("complete", "0");
                    }
                    return Err(Error::Source(error));
                }
            };
            batch.push(source);
            if batch.len() == BATCH {
                self.write_batch(
                    &mut known,
                    std::mem::take(&mut batch),
                    &mut stats,
                    &mut marked_incomplete,
                )?;
            }
        }
        self.write_batch(&mut known, batch, &mut stats, &mut marked_incomplete)?;
        if known.is_empty() && !marked_incomplete && was_complete {
            return Ok(stats);
        }
        let tx = self.conn.transaction()?;
        for (id, _, _) in known.into_values() {
            delete_source(&tx, id)?;
            stats.deleted += 1;
        }
        tx.execute(
            "INSERT INTO meta(key, value) VALUES('complete', '1') \
             ON CONFLICT(key) DO UPDATE SET value = '1'",
            [],
        )?;
        tx.commit()?;
        self.checkpoint()?;
        Ok(stats)
    }

    /// Writes one batch; unchanged sources cost no transaction, so a no-op sync writes nothing to
    /// the WAL.
    fn write_batch<S: Borrow<Source>>(
        &mut self,
        known: &mut HashMap<(Kind, String, String), (i64, String, i64)>,
        batch: Vec<S>,
        stats: &mut SyncStats,
        marked_incomplete: &mut bool,
    ) -> Result<()> {
        let batch: Vec<_> = batch
            .into_iter()
            .filter(|entry| {
                let source = entry.borrow();
                let id = (source.kind, source.key.clone(), source.recorder.clone());
                let same = known
                    .get(&id)
                    .is_some_and(|(_, r, p)| *r == source.revision && *p == source.position);
                if same {
                    known.remove(&id);
                    stats.unchanged += 1;
                }
                !same
            })
            .collect();
        if batch.is_empty() {
            return Ok(());
        }
        let tx = self.conn.transaction()?;
        if !*marked_incomplete {
            tx.execute(
                "INSERT INTO meta(key, value) VALUES('complete', '0') \
                 ON CONFLICT(key) DO UPDATE SET value = '0'",
                [],
            )?;
            *marked_incomplete = true;
        }
        for entry in batch {
            let source = entry.borrow();
            let id = (source.kind, source.key.clone(), source.recorder.clone());
            match known.remove(&id) {
                Some((row, revision, _)) if revision == source.revision => {
                    tx.execute(
                        "UPDATE sources SET position = ?2 WHERE id = ?1",
                        params![row, source.position],
                    )?;
                    stats.moved += 1;
                }
                Some((row, _, _)) => {
                    delete_source(&tx, row)?;
                    insert_source(&tx, source)?;
                    stats.updated += 1;
                }
                None => {
                    insert_source(&tx, source)?;
                    stats.inserted += 1;
                }
            }
        }
        tx.commit()?;
        stats.batches += 1;
        Ok(())
    }

    /// Checkpoints without blocking readers; truncates the WAL only when it has grown large.
    pub fn checkpoint(&self) -> Result<()> {
        let wal = wal_path(&self.path);
        let big = fs::metadata(&wal).is_ok_and(|m| m.len() > WAL_TRUNCATE_BYTES);
        let mode = if big { "TRUNCATE" } else { "PASSIVE" };
        self.conn
            .query_row(&format!("PRAGMA wal_checkpoint({mode})"), [], |_| Ok(()))?;
        Ok(())
    }

    pub fn is_complete(&self) -> Result<bool> {
        Ok(self.meta("complete")?.as_deref() == Some("1"))
    }

    /// All sources of `kind` in catalog order.
    pub fn list(&self, kind: Kind) -> Result<Vec<Row>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT kind, key, recorder, parent, started, title, payload FROM sources \
             WHERE kind = ?1 ORDER BY position, key, recorder",
        )?;
        let rows = stmt.query_map([kind.as_str()], row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn get(&self, kind: Kind, key: &str) -> Result<Vec<Row>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT kind, key, recorder, parent, started, title, payload FROM sources \
             WHERE kind = ?1 AND key = ?2 ORDER BY position, recorder",
        )?;
        let rows = stmt.query_map(params![kind.as_str(), key], row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Selected sources of `kind` in catalog order, avoiding a full table scan when `keys` is small.
    pub fn list_by_keys(&self, kind: Kind, keys: &[&str]) -> Result<Vec<Row>> {
        if keys.is_empty() {
            return Ok(Vec::new());
        }
        if keys.len() > 500 {
            let wanted: HashSet<&str> = keys.iter().copied().collect();
            return Ok(self
                .list(kind)?
                .into_iter()
                .filter(|r| wanted.contains(r.key.as_str()))
                .collect());
        }
        let placeholders = (0..keys.len())
            .map(|i| format!("?{}", i + 2))
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!(
            "SELECT kind, key, recorder, parent, started, title, payload FROM sources \
             WHERE kind = ?1 AND key IN ({placeholders}) ORDER BY position, key, recorder"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let mut params_vec: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(keys.len() + 1);
        let kind_str = kind.as_str();
        params_vec.push(&kind_str);
        for key in keys {
            params_vec.push(key);
        }
        let rows = stmt.query_map(params_vec.as_slice(), row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn children(&self, kind: Kind, parent: &str) -> Result<Vec<Row>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT kind, key, recorder, parent, started, title, payload FROM sources \
             WHERE kind = ?1 AND parent = ?2 ORDER BY position, key, recorder",
        )?;
        let rows = stmt.query_map(params![kind.as_str(), parent], row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// One stored field's full text, such as a transcript to page through.
    pub fn field(
        &self,
        kind: Kind,
        key: &str,
        recorder: &str,
        name: &str,
    ) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT f.body FROM fields f JOIN sources s ON s.id = f.source \
                 WHERE s.kind = ?1 AND s.key = ?2 AND s.recorder = ?3 AND f.name = ?4 \
                 ORDER BY f.ord LIMIT 1",
                params![kind.as_str(), key, recorder, name],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Case-insensitive substring search, one hit per source in catalog order.
    ///
    /// In the FTS path, the bare columns come from the row that holds `MIN(f.ord)`: the first
    /// matching field.
    pub fn search(&self, query: &str, kinds: &[Kind]) -> Result<Vec<Hit>> {
        self.search_filtered(query, kinds, true)
    }

    /// Searches indexed fields, optionally excluding raw transcript bodies.
    pub fn search_filtered(
        &self,
        query: &str,
        kinds: &[Kind],
        include_transcript: bool,
    ) -> Result<Vec<Hit>> {
        let folded = fold(query.trim());
        if folded.is_empty() || kinds.is_empty() {
            return Ok(Vec::new());
        }
        let kinds_sql = kinds
            .iter()
            .map(|k| format!("'{}'", k.as_str()))
            .collect::<Vec<_>>()
            .join(",");
        let field_filter = if include_transcript {
            ""
        } else {
            " AND f.name != 'transcript'"
        };
        if folded.chars().count() >= 3 {
            let phrase = format!("\"{}\"", folded.replace('"', "\"\""));
            let sql = format!(
                "SELECT s.kind, s.key, s.recorder, s.parent, s.started, s.title, s.payload, \
                        f.name, f.body, MIN(f.ord) \
                 FROM fields_fts JOIN fields f ON f.id = fields_fts.rowid \
                 JOIN sources s ON s.id = f.source \
                 WHERE fields_fts MATCH ?1 AND s.kind IN ({kinds_sql}){field_filter} \
                 GROUP BY s.id ORDER BY s.kind, s.position, s.key, s.recorder"
            );
            let mut stmt = self.conn.prepare_cached(&sql)?;
            let hits = stmt.query_map([phrase], |r| {
                Ok(Hit {
                    row: row(r)?,
                    field: r.get(7)?,
                    body: r.get(8)?,
                })
            })?;
            return Ok(hits.collect::<rusqlite::Result<_>>()?);
        }
        let sql = format!(
            "SELECT f.source, f.name, f.body \
             FROM sources s JOIN fields f ON f.source = s.id \
             WHERE s.kind IN ({kinds_sql}){field_filter} ORDER BY s.kind, s.position, s.key, s.recorder, f.ord"
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let mut row_stmt = self.conn.prepare_cached(
            "SELECT kind, key, recorder, parent, started, title, payload FROM sources WHERE id = ?1",
        )?;
        let mut rows = stmt.query([])?;
        let mut hits = Vec::new();
        let mut last = None;
        let ascii_needle = folded.is_ascii();
        while let Some(r) = rows.next()? {
            let source: i64 = r.get(0)?;
            if last == Some(source) {
                continue;
            }
            let body_ref = r.get_ref(2)?.as_str().map_err(rusqlite::Error::from)?;
            if contains_folded(body_ref, &folded, ascii_needle) {
                last = Some(source);
                let matched_row = row_stmt.query_row([source], row)?;
                hits.push(Hit {
                    row: matched_row,
                    field: r.get(1)?,
                    body: body_ref.to_owned(),
                });
            }
        }
        Ok(hits)
    }

    /// Ids held by more than one recorder whose revisions disagree.
    pub fn divergent(&self) -> Result<Vec<Divergence>> {
        let mut stmt = self.conn.prepare(
            "SELECT kind, key, recorder, revision FROM sources WHERE (kind, key) IN ( \
                 SELECT kind, key FROM sources GROUP BY kind, key \
                 HAVING count(DISTINCT revision) > 1) \
             ORDER BY kind, key, recorder",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        let mut grouped: BTreeMap<(Kind, String), Vec<(String, String)>> = BTreeMap::new();
        for r in rows {
            let (kind, key, recorder, revision) = r?;
            if let Some(kind) = Kind::parse(&kind) {
                grouped
                    .entry((kind, key))
                    .or_default()
                    .push((recorder, revision));
            }
        }
        Ok(grouped
            .into_iter()
            .map(|((kind, key), revisions)| Divergence {
                kind,
                key,
                revisions,
            })
            .collect())
    }

    /// Bytes on disk for the DB and its WAL.
    pub fn disk_bytes(&self) -> u64 {
        [self.path.clone(), wal_path(&self.path)]
            .iter()
            .filter_map(|p| fs::metadata(p).ok())
            .map(|m| m.len())
            .sum()
    }
}

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    let kind: String = r.get(0)?;
    Ok(Row {
        kind: Kind::parse(&kind).ok_or_else(|| {
            rusqlite::Error::FromSqlConversionFailure(
                0,
                rusqlite::types::Type::Text,
                format!("unknown kind {kind}").into(),
            )
        })?,
        key: r.get(1)?,
        recorder: r.get(2)?,
        parent: r.get(3)?,
        started: r.get(4)?,
        title: r.get(5)?,
        payload: r.get(6)?,
    })
}

fn insert_source(tx: &Transaction<'_>, s: &Source) -> rusqlite::Result<()> {
    tx.prepare_cached(
        "INSERT INTO sources(kind, key, recorder, revision, parent, position, started, title, payload) \
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
    )?
    .execute(params![
        s.kind.as_str(),
        s.key,
        s.recorder,
        s.revision,
        s.parent,
        s.position,
        s.started,
        s.title,
        s.payload
    ])?;
    let source = tx.last_insert_rowid();
    let mut field =
        tx.prepare_cached("INSERT INTO fields(source, ord, name, body) VALUES(?1, ?2, ?3, ?4)")?;
    let mut fts = tx.prepare_cached("INSERT INTO fields_fts(rowid, folded) VALUES(?1, ?2)")?;
    for (ord, (name, body)) in s.fields.iter().enumerate() {
        if body.is_empty() {
            continue;
        }
        field.execute(params![source, ord as i64, name, body])?;
        fts.execute(params![tx.last_insert_rowid(), fold(body)])?;
    }
    Ok(())
}

fn delete_source(tx: &Transaction<'_>, id: i64) -> rusqlite::Result<()> {
    tx.prepare_cached(
        "DELETE FROM fields_fts WHERE rowid IN (SELECT id FROM fields WHERE source = ?1)",
    )?
    .execute([id])?;
    tx.prepare_cached("DELETE FROM fields WHERE source = ?1")?
        .execute([id])?;
    tx.prepare_cached("DELETE FROM sources WHERE id = ?1")?
        .execute([id])?;
    Ok(())
}

fn wal_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push("-wal");
    PathBuf::from(name)
}

fn remove_files(path: &Path, _lock: &RefreshLock) -> io::Result<()> {
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        match fs::remove_file(PathBuf::from(name)) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// A stat-only fingerprint of the folders the index is built from.
///
/// Walks each root to `depth` levels and hashes every entry's relative path, size and mtime;
/// no file is opened. Equal stamps mean the canonical files did not change since the last sync.
/// `skip` names directories that must not affect the stamp (the index's own folder, logs).
pub struct Inventory {
    hasher: blake3::Hasher,
    entries: usize,
}
/// Above this many entries the stamp is not trusted and every call rebuilds from the catalog.
pub const INVENTORY_MAX: usize = 200_000;
impl Default for Inventory {
    fn default() -> Self {
        Self {
            hasher: blake3::Hasher::new(),
            entries: 0,
        }
    }
}
impl Inventory {
    pub fn add_root(&mut self, label: &str, root: &Path, depth: usize, skip: &[&str]) {
        self.hasher.update(label.as_bytes());
        self.hasher.update(&[0]);
        let path = root.as_os_str().as_encoded_bytes();
        self.hasher.update(&(path.len() as u64).to_le_bytes());
        self.hasher.update(path);
        let mut rel = PathBuf::new();
        self.walk(root, &mut rel, depth, skip, label == "state");
    }
    pub fn add_value(&mut self, label: &str, value: &str) {
        for part in [label, value] {
            self.hasher.update(&(part.len() as u64).to_le_bytes());
            self.hasher.update(part.as_bytes());
        }
    }
    /// `state_root` leaves out the app log, which grows without any catalog change.
    fn walk(
        &mut self,
        dir: &Path,
        rel: &mut PathBuf,
        depth: usize,
        skip: &[&str],
        state_root: bool,
    ) {
        if self.entries > INVENTORY_MAX {
            return;
        }
        let mut entries: Vec<_> = match fs::read_dir(dir) {
            Ok(entries) => match entries
                .take(INVENTORY_MAX - self.entries + 1)
                .collect::<io::Result<Vec<_>>>()
            {
                Ok(entries) => entries,
                Err(_) => {
                    self.entries = INVENTORY_MAX + 1;
                    return;
                }
            },
            Err(e) => {
                self.hasher.update(b"!");
                let rel_bytes = rel.as_os_str().as_encoded_bytes();
                self.hasher.update(&(rel_bytes.len() as u64).to_le_bytes());
                self.hasher.update(rel_bytes);
                self.hasher.update(b":");
                self.hasher.update(format!("{:?}\n", e.kind()).as_bytes());
                return;
            }
        };
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            if self.entries >= INVENTORY_MAX {
                self.entries = INVENTORY_MAX + 1;
                return;
            }
            self.entries += 1;
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if skip.iter().any(|s| *s == name_str) {
                continue;
            }
            if state_root && name == "sidenote.log" && entry.file_type().is_ok_and(|t| t.is_file())
            {
                continue;
            }
            rel.push(&name);
            let rel_bytes = rel.as_os_str().as_encoded_bytes();
            let Ok(meta) = entry.metadata() else {
                self.hasher.update(b"?");
                self.hasher.update(&(rel_bytes.len() as u64).to_le_bytes());
                self.hasher.update(rel_bytes);
                self.hasher.update(b"\n");
                rel.pop();
                continue;
            };
            let is_dir = meta.is_dir();
            let len = if is_dir { 0 } else { meta.len() };
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            self.hasher.update(&(rel_bytes.len() as u64).to_le_bytes());
            self.hasher.update(rel_bytes);
            self.hasher.update(&[u8::from(is_dir)]);
            self.hasher.update(&len.to_le_bytes());
            self.hasher.update(&mtime.to_le_bytes());
            if is_dir && depth > 1 {
                self.walk(&entry.path(), rel, depth - 1, skip, false);
            }
            rel.pop();
        }
    }
    /// `None` when the walk hit the entry cap, so the caller must not trust the stamp.
    pub fn finish(self) -> Option<String> {
        (self.entries <= INVENTORY_MAX).then(|| self.hasher.finalize().to_hex().to_string())
    }
}

#[cfg(test)]
mod scale_tests;
#[cfg(test)]
mod tests;
