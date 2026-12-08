//! Focus and visible-window timer refresh. One worker, no filesystem watcher.
// The polling worker stays in use until the event-led refresh integration.
#[cfg(test)]
mod coalesce;

use super::{Waker, check, memory};
use sidenote::{
    core::{self, Meeting, Saved},
    desktop::startup::projection,
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, SyncSender},
    },
    time::{Duration, Instant, SystemTime},
};
static FIRST_FRAME: AtomicBool = AtomicBool::new(false);
static CATALOG_EPOCH: AtomicU64 = AtomicU64::new(0);
type Index = Arc<core::SearchIndex>;
const RECLAIM_PENDING: usize = 4;
type ReclaimJob = (Index, mpsc::Receiver<()>);

fn reclaimer(dispose: impl Fn(Index) + Send + 'static) -> std::io::Result<SyncSender<ReclaimJob>> {
    let (tx, rx) = mpsc::sync_channel::<ReclaimJob>(RECLAIM_PENDING);
    std::thread::Builder::new().spawn(move || {
        for (index, released) in rx {
            let _ = released.recv();
            // Keep an unwinding disposer from abandoning later candidates.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| dispose(index)));
        }
    })?;
    Ok(tx)
}

pub(super) struct SearchCandidate {
    // Field drop order releases our index reference before waking the reclaimer.
    index: Index,
    _release: SyncSender<()>,
}
impl SearchCandidate {
    fn admit(index: Index, reclaim: &SyncSender<ReclaimJob>) -> Option<Self> {
        let (release, released) = mpsc::sync_channel(0);
        // Admit on the refresh worker, so full or disconnected jobs die there.
        reclaim.try_send((index.clone(), released)).ok()?;
        Some(Self {
            index,
            _release: release,
        })
    }
}
impl AsRef<Index> for SearchCandidate {
    fn as_ref(&self) -> &Index {
        &self.index
    }
}
fn index_catalog(meetings: &[Meeting], generation: u64, panicked: bool) -> Option<Index> {
    (!panicked).then(|| {
        Arc::new(core::SearchIndex::from_meetings(
            Arc::new(meetings.to_vec()),
            core::SearchIndexVersion {
                catalog_epoch: CATALOG_EPOCH.fetch_add(1, Ordering::Relaxed) + 1,
                mutation_generation: generation,
                visibility_generation: 0,
            },
        ))
    })
}

#[cfg(test)]
#[test]
fn successful_empty_catalog_replaces_the_index_but_failed_read_does_not() {
    let old = index_catalog(&[], 6, false).unwrap();
    assert!(index_catalog(&[], 7, true).is_none());
    let replacement = index_catalog(&[], 7, false).expect("publish a successful zero-row scan");
    assert!(replacement.version().catalog_epoch > old.version().catalog_epoch);
    assert_eq!(replacement.version().mutation_generation, 7);
    assert!(replacement.query("abc").next().is_none());
}

#[test]
fn unused_search_candidates_do_not_drop_on_the_caller() {
    let (retired, done) = mpsc::channel();
    let caller = std::thread::current().id();
    let reclaim = reclaimer(move |index| {
        assert!(Arc::try_unwrap(index).is_ok());
        retired.send(std::thread::current().id()).unwrap();
    })
    .unwrap();
    let (handle, _) = observing_handle();
    for stale in [true, false] {
        let index = index_catalog(&[], u64::MAX, false).unwrap();
        let (mut data, _) = read_caught_with(|| panic!("synthetic blank refresh"));
        data.search_index = SearchCandidate::admit(index, &reclaim);
        {
            let data = if stale {
                *handle.slot.lock().unwrap() = Some(Result {
                    generation: u64::MAX,
                    options: Options::default(),
                    data: Some(Box::new(data)),
                });
                handle.take().unwrap().data.unwrap()
            } else {
                Box::new(data)
            };
            assert_eq!(data.search_index.is_none(), stale);
            let Data { meetings, .. } = *data;
            drop(meetings);
        }
        assert_ne!(done.recv_timeout(Duration::from_secs(10)).unwrap(), caller);
    }
}

#[test]
fn stalled_reclaimer_retains_at_most_four_pending_candidates() {
    let (entered, started) = mpsc::sync_channel(1);
    let (resume, stalled) = mpsc::sync_channel(1);
    let (retired, done) = mpsc::channel();
    let caller = std::thread::current().id();
    let reclaim = reclaimer(move |index| {
        if index.version().mutation_generation == 0 {
            entered.send(()).unwrap();
            stalled.recv_timeout(Duration::from_secs(30)).unwrap();
        }
        assert!(Arc::try_unwrap(index).is_ok());
        retired.send(std::thread::current().id()).unwrap();
    })
    .unwrap();
    let candidate = |generation| {
        let index = index_catalog(&[], generation, false).unwrap();
        let pending = Arc::downgrade(&index);
        (SearchCandidate::admit(index, &reclaim), pending)
    };
    drop(candidate(0).0.unwrap());
    started.recv_timeout(Duration::from_secs(10)).unwrap();
    let pending: Vec<_> = (1..=32)
        .map(|generation| {
            let (accepted, index) = candidate(generation);
            assert_eq!(accepted.is_some(), generation <= 4);
            drop(accepted);
            index
        })
        .collect();
    let retained = pending
        .iter()
        .filter(|index| index.strong_count() != 0)
        .count();
    resume.send(()).unwrap();
    assert_eq!(retained, 4, "maximum number of pending retired indexes");
    for _ in 0..=4 {
        assert_ne!(done.recv_timeout(Duration::from_secs(10)).unwrap(), caller);
    }
    assert!(pending.iter().all(|index| index.strong_count() == 0));
}

#[test]
fn disconnected_reclaimer_does_not_publish_an_index() {
    let (reclaim, receiver) = mpsc::sync_channel(RECLAIM_PENDING);
    drop(receiver);
    let index = index_catalog(&[], 0, false).unwrap();
    let pending = Arc::downgrade(&index);
    assert!(SearchCandidate::admit(index, &reclaim).is_none());
    assert_eq!(pending.strong_count(), 0);
}

#[test]
fn reclaimer_panic_does_not_abandon_an_admitted_candidate() {
    let (retired, done) = mpsc::channel();
    let caller = std::thread::current().id();
    let reclaim = reclaimer(move |index| {
        if index.version().mutation_generation == 0 {
            panic!("synthetic disposer failure");
        }
        assert!(Arc::try_unwrap(index).is_ok());
        retired.send(std::thread::current().id()).unwrap();
    })
    .unwrap();
    let candidate = |generation| {
        let index = index_catalog(&[], generation, false).unwrap();
        SearchCandidate::admit(index, &reclaim).unwrap()
    };
    let failing = candidate(0);
    let next = candidate(1);
    drop(reclaim);
    drop(failing);
    drop(next);
    assert_ne!(done.recv_timeout(Duration::from_secs(10)).unwrap(), caller);
}

pub(super) fn first_frame() {
    FIRST_FRAME.store(true, Ordering::Release);
}
const EVERY: Duration = Duration::from_secs(10);
const MEETINGS_EVERY: Duration = Duration::from_secs(1);
const RECENT_MEETINGS: usize = 8;
type Watched = [Option<String>; 2];
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Options {
    pub check_date: Option<chrono::NaiveDate>,
    pub people: bool,
    pub memory: bool,
    pub check: bool,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            check_date: None,
            people: true,
            memory: true,
            check: true,
        }
    }
}
impl Options {
    /// The Knowledge base card lives in Memory-gated settings, so its roster
    /// diagnostic refreshes even while the People pages stay hidden.
    pub(super) fn loads_affiliations(self) -> bool {
        self.people || self.memory
    }
}
#[derive(Default)]
pub(super) struct Data {
    pub meetings: Vec<Meeting>,
    // Candidate for these exact rows. The receiver must check the catalog after retention/deletion.
    pub search_index: Option<SearchCandidate>,
    pub short_recordings: Option<Vec<core::recording_guard::ShortRecording>>,
    pub recent_meeting: Option<(i64, core::ask_options::LiveSource)>,
    pub notes_jobs: std::collections::BTreeMap<String, super::notes_status::Job>,
    pub retained: Vec<PathBuf>,
    pub temporary: bool,
    pub errors: Vec<String>,
    pub pipeline: core::Pipeline,
    pub shared: Option<bool>,
    pub projects: Option<core::Projects>,
    pub companies: Option<core::companies::Companies>,
    pub affiliations: Option<core::people::Affiliations>,
    pub overrides: Option<core::Overrides>,
    pub cutoff: Option<Option<chrono::NaiveDate>>,
    pub saved: HashMap<String, Saved>,
    pub memory: Option<memory::MemoryView>,
    pub profile: Option<core::relay_preview::SharedProfile>,
    pub check: Option<check::Refresh>,
}
pub(crate) struct Result {
    pub(super) generation: u64,
    pub(super) options: Options,
    pub(super) data: Option<Box<Data>>,
}
fn loaded<T>(result: std::io::Result<T>) -> Option<T> {
    result
        .inspect_err(|e| {
            core::file_reads::error(&core::state_dir().join("state"), e);
        })
        .ok()
}
impl Data {
    pub(super) fn read(options: Options) -> Self {
        let scope = core::file_reads::Scope::begin();
        let device = core::DeviceSettings::load();
        let shared = device.as_ref().ok().and_then(|d| {
            core::file_reads::entries(&core::state_dir().join("state"))
                .ok()
                .map(|entries| {
                    entries.iter().any(|e| {
                        let name = e.file_name();
                        let name = name.to_string_lossy();
                        name != d.id
                            && name.len() == 32
                            && name.bytes().all(|c| c.is_ascii_hexdigit())
                            && core::file_reads::directory(&e.path())
                    })
                })
        });
        let device_error = device.is_err();
        let (meetings, mut errors) = core::scan();
        let short_recordings = loaded(core::recording_guard::short_recordings(
            &core::state_dir(),
            &core::meetings_dir(),
        ));
        let shared = shared.map(|seen| seen || meetings.iter().any(|m| m.device.is_some()));
        let notes_jobs = super::notes_status::read(&core::state_dir(), &meetings);
        let pipeline = core::load_pipeline(&meetings);
        let store = core::TaskStore::default();
        let saved_store = core::StateStore::default();
        let affiliations = options
            .loads_affiliations()
            .then(|| loaded(core::Config::load()))
            .flatten()
            .map(|config| {
                if FIRST_FRAME.load(Ordering::Acquire) {
                    core::people::Affiliations::load(&config)
                } else {
                    core::people::Affiliations::identity(&config)
                }
            });
        let companies = options
            .people
            .then(|| loaded(core::companies::Companies::load(&core::state_dir())))
            .flatten();
        let company_threads: Vec<_> = companies
            .iter()
            .flat_map(|f| f.catalog.records.keys())
            .map(|id| core::company_ask_key(id))
            .collect();
        let saved = meetings
            .iter()
            .map(|m| m.id.as_str())
            .chain(std::iter::once(core::ALL_KEY))
            .chain(company_threads.iter().map(String::as_str))
            .filter_map(|id| loaded(saved_store.load(id)).map(|s| (id.to_string(), s)))
            .collect();
        let profile = loaded(core::relay_preview::profile(&store.root));
        let projects = loaded(store.load_projects());
        let overrides = loaded(store.load_overrides());
        let cutoff = loaded(store.load_settings()).map(|s| s.cutoff());
        let memory = if options.memory {
            loaded(memory::MemoryView::read(
                &core::memory::MemoryStore::default(),
            ))
        } else {
            None
        };
        let check = options
            .check
            .then(|| check::CheckState::read_refresh(options.check_date))
            .filter(|c| {
                if let Some(notice) = &c.notice {
                    errors.push(notice.clone());
                    false
                } else {
                    true
                }
            });

        let reads = scope.stats();
        if device_error {
            errors.push("Device settings could not be read. Refresh will retry.".into());
        }
        if reads.skipped > 0 {
            errors.push(format!(
                "Skipped {} unreadable or unsafe files. Previous data is kept where a read failed.",
                reads.skipped
            ));
        }
        Self {
            recent_meeting: core::ask_options::recent_meeting(
                &core::meetings_dir(),
                chrono::Utc::now().timestamp_millis(),
            ),
            meetings,
            search_index: None,
            short_recordings,
            notes_jobs,
            retained: scope.failed(),
            temporary: reads.temporary,
            errors,
            pipeline,
            shared,
            projects,
            companies,
            affiliations,
            overrides,
            cutoff,
            saved,
            memory,
            profile,
            check,
        }
    }
}
pub(super) fn retain_catalog(
    current: &[Meeting],
    incoming: &mut Vec<Meeting>,
    failed: &[PathBuf],
) -> bool {
    retain_catalog_in(&core::state_dir(), current, incoming, failed)
}

fn retain_catalog_in(
    state: &Path,
    current: &[Meeting],
    incoming: &mut Vec<Meeting>,
    failed: &[PathBuf],
) -> bool {
    let Ok(suppressed) = core::meeting_delete::suppressed_ids(state) else {
        incoming.clear();
        return false;
    };
    incoming.retain(|meeting| !suppressed.contains(&meeting.id));
    for old in current {
        if !suppressed.contains(&old.id)
            && failed
                .iter()
                .any(|p| old.folder.starts_with(p) || p.starts_with(&old.folder))
            // One copy per meeting id, as the scan keeps: a readable peer copy replaces a failed one.
            && !incoming
                .iter()
                .any(|m| m.folder == old.folder || m.id == old.id)
        {
            incoming.push(old.clone());
        }
    }
    incoming.sort_by(|a, b| b.started.cmp(&a.started).then(b.id.cmp(&a.id)));
    true
}
#[derive(Default, PartialEq, Eq)]
pub(super) struct Metadata {
    files: Vec<(PathBuf, u64, Option<SystemTime>)>,
    pub skipped: usize,
    temporary: bool,
    relay_revision: Option<String>,
}
fn walk(path: &Path, out: &mut Metadata, watched: Option<&Watched>) {
    if !core::file_reads::directory(path) {
        if path.exists() {
            out.skipped += 1;
        }
        return;
    }
    walk_checked(path, out, 0, watched);
}
// Roots are checked above; every child is checked in its parent's enumeration.
fn walk_checked(path: &Path, out: &mut Metadata, depth: usize, watched: Option<&Watched>) {
    #[cfg(windows)]
    use std::os::windows::fs::MetadataExt;
    if depth > 8 {
        out.skipped += 1;
        return;
    }
    let entries = match std::fs::read_dir(path) {
        Ok(e) => e,
        Err(e) => {
            out.temporary |= matches!(e.raw_os_error(), Some(32 | 33));
            out.skipped += 1;
            return;
        }
    };
    let mut recent = Vec::new();
    for (n, e) in entries.enumerate() {
        if n >= core::file_reads::ENTRIES_MAX {
            out.skipped += 1;
            break;
        }
        let e = match e {
            Ok(e) => e,
            Err(_) => {
                out.skipped += 1;
                continue;
            }
        };
        let path = e.path();
        let m = match e.metadata() {
            Ok(m) => m,
            Err(_) => {
                out.skipped += 1;
                continue;
            }
        };
        #[cfg(windows)]
        let linked = m.file_attributes() & 0x400 != 0;
        #[cfg(not(windows))]
        let linked = m.file_type().is_symlink();
        if path.as_os_str().len() > 1024 || linked {
            out.skipped += 1;
            continue;
        }
        if m.is_dir() {
            if path.extension().is_some_and(|e| e == "json") {
                out.skipped += 1;
                continue;
            }
            if let Some(watched) = watched {
                let modified = m.modified().ok();
                out.files.push((path.clone(), 0, modified));
                if !watched
                    .iter()
                    .flatten()
                    .any(|id| path.file_name() == Some(std::ffi::OsStr::new(id)))
                {
                    recent.push((modified, path));
                    continue;
                }
            }
            walk_checked(&path, out, depth + 1, None);
        } else if core::file_reads::regular(&m)
            && (path
                .extension()
                .is_some_and(|e| matches!(e.to_str(), Some("json" | "md" | "ndjson")))
                || path
                    .file_name()
                    .is_some_and(|n| n == "sidenote-part-baselines.bin"))
        {
            out.files.push((path, m.len(), m.modified().ok()));
        } else if !m.is_file() {
            out.skipped += 1;
        }
    }
    recent.sort_unstable();
    for (_, folder) in recent.into_iter().rev().take(RECENT_MEETINGS) {
        walk_checked(&folder, out, depth + 1, None);
    }
}
fn meeting_metadata(watched: &Watched) -> Metadata {
    meeting_metadata_in(&core::state_dir(), &core::meetings_dir(), watched)
}

fn meeting_metadata_in(root: &Path, meetings: &Path, watched: &Watched) -> Metadata {
    let mut out = Metadata::default();
    let suppression = root.join("local/deleted-meeting-ids.json");
    if let Ok(m) = core::file_reads::checked_metadata(&suppression) {
        out.files.push((suppression, m.len(), m.modified().ok()));
    }
    for folder in [
        root.join("local/meeting-inputs"),
        root.join("local/meeting-parts"),
        root.join("local/notes-jobs"),
        root.join("local/draft-summaries"),
        root.join("local/recording-guard"),
    ] {
        walk(&folder, &mut out, None);
    }
    walk(meetings, &mut out, Some(watched));
    out.files.sort();
    out
}

#[cfg(test)]
#[test]
fn prepared_baselines_invalidate_notes_status_on_damage_and_repair() {
    use core::notes::{JobState, status_records};
    use std::fs;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let id = "1793955600000-1";
    let meetings = root.join("meetings");
    let folder = root.join("local/meeting-inputs").join(id);
    let parts = root.join("local/meeting-parts");
    let jobs = root.join("local/notes-jobs");
    for path in [&folder, &parts, &jobs, &meetings] {
        fs::create_dir_all(path).unwrap();
    }
    let record = include_bytes!(
        "../../tools/ui-fixtures/notes-input-refusal/meeting-parts/1793955600000-1.json"
    );
    fs::write(parts.join(format!("{id}.json")), record).unwrap();
    let record: serde_json::Value = serde_json::from_slice(record).unwrap();
    let ordered = record["parts"].to_string();
    let manifest = br#"{"status":"complete","notes_requested_at_ms":1,"duration_ms":60000}"#;
    let transcript = br#"{"start_ms":1000,"text":"Synthetic capture"}"#;
    let mut frames = (transcript.len() as u64).to_le_bytes().to_vec();
    frames.extend_from_slice(transcript);
    let mut revision = blake3::Hasher::new();
    for (name, bytes) in [
        ("manifest.json", manifest.as_slice()),
        ("sidenote-parts.json", ordered.as_bytes()),
        ("transcript.ndjson", transcript.as_slice()),
        ("sidenote-part-baselines.bin", frames.as_slice()),
    ] {
        revision.update(blake3::hash(bytes).as_bytes());
        fs::write(folder.join(name), bytes).unwrap();
    }
    let revision = format!("ended:1:{}", revision.finalize().to_hex());
    fs::write(folder.join("sidenote-notes-binding-1"), &revision).unwrap();
    let receipt = serde_json::json!({"state":"queued", "input_revision":revision}).to_string();
    let job = jobs.join(format!("{id}.json"));
    fs::write(&job, &receipt).unwrap();
    let metadata = || meeting_metadata_in(root, &meetings, &Watched::default());
    let mut previous = metadata();
    assert_eq!(status_records(root, [id])[id].state, JobState::Queued);
    let baselines = folder.join("sidenote-part-baselines.bin");
    for (contents, expected) in [
        (b"invalid frames".as_slice(), JobState::InputBlocked),
        (frames.as_slice(), JobState::Queued),
    ] {
        fs::write(&baselines, contents).unwrap();
        let current = metadata();
        assert!(refresh_needed(
            false,
            current != previous,
            &Retry::default()
        ));
        assert_eq!(status_records(root, [id])[id].state, expected);
        assert_eq!(fs::read(&job).unwrap(), receipt.as_bytes());
        previous = current;
    }
}

fn background_metadata() -> Metadata {
    let root = core::state_dir();
    let mut out = Metadata {
        relay_revision: core::relay_preview::revision(&root).ok().flatten(),
        ..Metadata::default()
    };
    for folder in [
        root.join("state"),
        root.join("memory"),
        root.join("checks"),
        core::peers_dir(),
        core::meetings_dir(),
    ] {
        walk(&folder, &mut out, None);
    }
    if let Ok(entries) = core::file_reads::entries(&root) {
        for e in entries {
            if e.path().extension().is_some_and(|e| e == "json") {
                if let Ok(m) = core::file_reads::checked_metadata(&e.path()) {
                    out.files.push((e.path(), m.len(), m.modified().ok()));
                } else {
                    out.skipped += 1;
                }
            }
        }
    }
    out.files.sort();
    out
}

#[cfg(all(windows, test))]
pub(super) fn metadata() -> (Metadata, Metadata) {
    (meeting_metadata(&Watched::default()), background_metadata())
}
#[derive(Clone)]
pub(super) struct Handle {
    tx: Arc<SyncSender<()>>,
    options: Arc<Mutex<Options>>,
    slot: Arc<Mutex<Option<Result>>>,
    dirty: Arc<AtomicBool>,
    watched: Arc<Mutex<Watched>>,
}
impl Handle {
    pub(super) fn watch(&self, ids: [Option<&str>; 2]) {
        let mut watched = self.watched.lock().unwrap();
        for (current, id) in watched.iter_mut().zip(ids) {
            if current.as_deref() != id {
                *current = id.map(str::to_owned);
            }
        }
    }

    #[cfg(any(test, all(windows, feature = "idle-cpu-proof")))]
    pub(super) fn unchanged_snapshot_ready(&self) -> bool {
        self.slot
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|result| result.data.is_none())
    }

    #[cfg(any(test, all(windows, feature = "idle-cpu-proof")))]
    pub(super) fn pause_take(
        &self,
        acquired: mpsc::SyncSender<()>,
        release: mpsc::Receiver<()>,
    ) -> std::thread::JoinHandle<()> {
        let slot = self.slot.clone();
        std::thread::spawn(move || {
            let _guard = slot.lock().unwrap();
            acquired.send(()).unwrap();
            let _ = release.recv();
        })
    }
    pub fn request(&self, options: Options) {
        let mut current = self.options.lock().unwrap();
        if *current != options {
            *current = options;
            self.dirty.store(true, Ordering::Release);
        }
        drop(current);
        let _ = self.tx.try_send(());
    }
    pub fn invalidate(&self) {
        self.dirty.store(true, Ordering::Release);
    }
    pub fn take(&self) -> Option<Result> {
        let mut result = self.slot.lock().unwrap().take()?;
        if let Some(data) = result.data.as_mut() {
            data.search_index
                .take_if(|_| result.generation != core::mutation_generation());
        }
        Some(result)
    }
}
fn visible() -> bool {
    super::hex::window_shown()
}
pub(super) fn updated_at(
    previous: Option<Instant>,
    shared: Option<bool>,
    changed: bool,
) -> Option<Instant> {
    if shared == Some(false) {
        None
    } else if changed && shared == Some(true) {
        Some(Instant::now())
    } else {
        previous
    }
}
fn refresh_needed(force: bool, changed: bool, retry: &Retry) -> bool {
    force || changed || retry.ready()
}
#[derive(Default)]
struct Retry {
    attempts: usize,
    due: Option<Instant>,
}
impl Retry {
    fn ready(&self) -> bool {
        self.due.is_some_and(|d| Instant::now() >= d)
    }
    fn complete(&mut self, temporary: bool) {
        if temporary {
            self.failed();
        } else {
            self.clear();
        }
    }
    fn clear(&mut self) {
        *self = Self::default();
    }
    fn failed(&mut self) {
        let delays = [10, 30, 60, 300];
        self.due = Some(Instant::now() + Duration::from_secs(delays[self.attempts.min(3)]));
        self.attempts = self.attempts.saturating_add(1);
    }
}
static PANICS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
fn read_caught(options: Options) -> (Data, bool) {
    read_caught_with(|| Data::read(options))
}
fn read_caught_with(read: impl FnOnce() -> Data + std::panic::UnwindSafe) -> (Data, bool) {
    match std::panic::catch_unwind(read) {
        Ok(data) => (data, false),
        Err(_) => {
            PANICS.fetch_add(1, Ordering::Relaxed);
            (
                Data {
                    retained: vec![core::meetings_dir(), core::peers_dir()],
                    errors: vec!["Refresh hit a problem and will retry".into()],
                    ..Default::default()
                },
                true,
            )
        }
    }
}
fn revision() -> (u64, u64) {
    (
        core::mutation_generation(),
        *core::meeting_delete::read_visibility(),
    )
}
fn preview_text(value: &str, max: usize) -> String {
    let mut out = String::new();
    for c in core::home_rows::tidy(value)
        .chars()
        .filter(|c| !c.is_control())
    {
        if out.len() + c.len_utf8() > max {
            break;
        }
        out.push(c);
    }
    out
}
fn preview_row(
    kind: projection::PreviewKind,
    id: String,
    meeting_id: String,
    title: &str,
    meta: &str,
    due: Option<&str>,
    overdue: bool,
) -> projection::PreviewRow {
    let meta = preview_text(meta, projection::MAX_LABEL_BYTES);
    projection::PreviewRow {
        kind,
        id,
        meeting_id,
        title: preview_text(title, projection::MAX_TITLE_BYTES),
        meta: (!meta.is_empty()).then_some(meta),
        due_label: due.map(|d| preview_text(d, projection::MAX_LABEL_BYTES)),
        overdue,
    }
}
fn preview_rows(
    data: &Data,
    owner: &str,
    now: chrono::DateTime<chrono::Local>,
) -> Option<Vec<projection::PreviewRow>> {
    use projection::PreviewKind::{BriefDecided, BriefOpen, TaskNeeds, TaskWaiting};
    let today = now.date_naive();
    let recent: Vec<_> = core::home_rows::recent_meetings(&data.meetings, now).collect();
    let mut rows = Vec::new();
    for (kind, mut items) in [
        (
            BriefDecided,
            core::home_rows::collect_brief_items(&recent, "decided", false),
        ),
        (
            BriefOpen,
            core::home_rows::collect_brief_items(&recent, "open", true),
        ),
    ] {
        items.truncate(core::home_rows::BRIEF_ROWS);
        rows.extend(items.iter().map(|item| {
            preview_row(
                kind,
                item.id.clone(),
                item.meeting_id.clone(),
                &item.text,
                &item.attribution,
                None,
                false,
            )
        }));
    }
    let default_projects = core::Projects::default();
    let default_overrides = core::Overrides::default();
    let projects = data.projects.as_ref().unwrap_or(&default_projects);
    let overrides = data.overrides.as_ref().unwrap_or(&default_overrides);
    let checked: HashMap<_, _> = data
        .saved
        .iter()
        .map(|(id, saved)| (id.clone(), saved.checked.clone()))
        .collect();
    let mut tasks = core::build_tasks(
        &data.meetings,
        &data.pipeline,
        projects,
        overrides,
        &checked,
    );
    let teams = core::TaskStore::default().load_teams().ok()?;
    teams.apply(&mut tasks);
    let cutoff = data.cutoff.flatten();
    let (needs, waiting) = core::home_rows::task_sections(&tasks, owner, &teams, cutoff, today);
    let future: std::collections::HashSet<_> = data
        .meetings
        .iter()
        .filter(|meeting| meeting.started > Some(now))
        .map(|meeting| meeting.id.as_str())
        .collect();
    for (kind, section) in [(TaskNeeds, needs), (TaskWaiting, waiting)] {
        for row in section {
            let task = &tasks[row.index];
            if kind == TaskNeeds && future.contains(task.meeting_id.as_str()) {
                continue;
            }
            rows.push(preview_row(
                kind,
                row.id,
                task.meeting_id.clone(),
                &task.title,
                &task.meeting_title,
                task.due.as_deref(),
                row.overdue,
            ));
        }
    }
    rows.retain(|row| !row.title.trim().is_empty());
    rows.truncate(projection::MAX_ROWS);
    Some(rows)
}
fn catalog_stamp(meetings: &[Meeting], revision: (u64, u64)) -> String {
    let mut hash = blake3::Hasher::new();
    for meeting in meetings {
        for part in [&meeting.id, &meeting.routed_revision, &meeting.summary_raw] {
            hash.update(part.as_bytes());
            hash.update(b"\0");
        }
    }
    hash.update(&revision.0.to_le_bytes());
    hash.update(&revision.1.to_le_bytes());
    hash.finalize().to_hex().to_string()
}
fn derive_preview(
    data: &Data,
    options: Options,
    revision: (u64, u64),
) -> Option<projection::HomePreview> {
    let now = chrono::Local::now();
    let today = now.date_naive();
    let state = core::state_dir();
    let meetings = core::meetings_dir();
    let peers = core::peers_dir();
    let device = core::DeviceSettings::load().ok()?;
    let roots = projection::RootIdentity::from_paths(device.id, &state, &meetings, &peers).ok()?;
    let owner = data.profile.as_ref().map_or("", |p| p.your_name.trim());
    let owner_name = preview_text(owner, projection::MAX_LABEL_BYTES);
    let context = projection::PreviewContext {
        roots,
        mutation_generation: revision.0,
        catalog_stamp: catalog_stamp(&data.meetings, revision),
        visibility_mask: u8::from(options.people)
            | (u8::from(options.memory) << 1)
            | (u8::from(options.check) << 2),
        owner_name,
        window_from: today.pred_opt().unwrap_or(today),
        window_to: today,
    };
    Some(projection::HomePreview {
        version: projection::SCHEMA_VERSION,
        context,
        opener: Some("Daily brief.".into()),
        rows: preview_rows(data, owner, now)?,
    })
}
fn publish_home_preview(
    data: &Data,
    options: Options,
    before: (u64, u64),
    after: (u64, u64),
) -> std::io::Result<bool> {
    let Some(preview) = derive_preview(data, options, after) else {
        return Ok(false);
    };
    projection::publish_candidate(&core::state_dir(), &preview, before, after, revision)
}
fn publish_accepted(
    data: &Data,
    incomplete: bool,
    before: (u64, u64),
    after: (u64, u64),
    declined: &mut Retry,
    publish: impl FnOnce() -> std::io::Result<bool>,
) {
    if incomplete
        || !data.errors.is_empty()
        || data.temporary
        || !data.retained.is_empty()
        || before != after
    {
        if (incomplete || data.temporary) && declined.attempts > 0 {
            declined.failed();
        }
        return;
    }
    if matches!(publish(), Ok(true)) {
        declined.clear();
    } else {
        declined.failed();
    }
}
pub(super) fn start(waker: Waker, initial: Options) -> Handle {
    start_when(waker, initial, || {
        FIRST_FRAME.load(Ordering::Acquire) && visible()
    })
}

fn start_when(waker: Waker, initial: Options, ready: impl Fn() -> bool + Send + 'static) -> Handle {
    let (tx, rx) = mpsc::sync_channel(1);
    let tx = Arc::new(tx);
    let options = Arc::new(Mutex::new(initial));
    let worker_options = options.clone();
    let slot = Arc::new(Mutex::new(None));
    let worker_slot = slot.clone();
    let dirty = Arc::new(AtomicBool::new(true));
    let worker_dirty = dirty.clone();
    let watched = Arc::new(Mutex::new(Watched::default()));
    let worker_watched = watched.clone();
    std::thread::spawn(move || {
        let reclaim = reclaimer(drop).ok();
        let mut previous_meetings = None;
        let mut previous_background = None;
        let mut retry = Retry::default();
        let mut declined = Retry::default();
        let mut next = Instant::now();
        let mut next_background = next;
        loop {
            let requested = match rx.recv_timeout(next.saturating_duration_since(Instant::now())) {
                Ok(()) => true,
                Err(mpsc::RecvTimeoutError::Timeout) => false,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            };
            let now = Instant::now();
            if !ready() {
                next = now + EVERY;
                continue;
            }
            next = now + MEETINGS_EVERY;
            let generation = core::mutation_generation();
            let options = *worker_options.lock().unwrap();
            let force = worker_dirty.swap(false, Ordering::AcqRel);
            let watched = worker_watched.lock().unwrap().clone();
            let meetings = meeting_metadata(&watched);
            let mut changed = previous_meetings.as_ref() != Some(&meetings);
            let mut temporary = meetings.temporary;
            previous_meetings = Some(meetings);
            let background_due = force || now >= next_background;
            if background_due {
                let background = background_metadata();
                changed |= previous_background.as_ref() != Some(&background);
                temporary |= background.temporary;
                previous_background = Some(background);
                next_background = now + EVERY;
            }
            let data = if refresh_needed(force, changed, &retry) || declined.ready() {
                declined.due = None;
                let before = revision();
                let (mut data, panicked) = read_caught(options);
                let after = revision();
                retry.complete(panicked || temporary || data.temporary);
                data.search_index = reclaim.as_ref().and_then(|reclaim| {
                    let index = index_catalog(&data.meetings, generation, panicked)?;
                    SearchCandidate::admit(index, reclaim)
                });
                publish_accepted(
                    &data,
                    panicked || temporary,
                    before,
                    after,
                    &mut declined,
                    || publish_home_preview(&data, options, before, after),
                );
                Some(Box::new(data))
            } else {
                None
            };
            if data.is_none() && !requested && !background_due {
                continue;
            }
            let result = Result {
                generation,
                options,
                data,
            };
            let mut slot = worker_slot.lock().unwrap();
            // An unchanged poll must not replace changed data the UI has yet to take.
            let old = if result.data.is_none() && slot.is_some() {
                None
            } else {
                slot.replace(result)
            };
            drop(slot);
            drop(old);
            waker();
        }
    });
    Handle {
        tx,
        options,
        slot,
        dirty,
        watched,
    }
}

#[cfg(test)]
pub(super) fn observing_handle() -> (Handle, Arc<AtomicBool>) {
    let (tx, _) = mpsc::sync_channel(1);
    let dirty = Arc::new(AtomicBool::new(false));
    (
        Handle {
            tx: Arc::new(tx),
            options: Arc::new(Mutex::new(Options::default())),
            slot: Arc::new(Mutex::new(None)),
            dirty: dirty.clone(),
            watched: Default::default(),
        },
        dirty,
    )
}

#[cfg(test)]
#[path = "final_refresh_proofs.rs"]
mod final_refresh_proofs;

#[cfg(test)]
#[path = "refresh_delivery_tests.rs"]
mod delivery_tests;

#[cfg(test)]
mod startup_publish_tests {
    use super::*;
    use crate::ui::isolated_process;
    use std::fs;
    const MARKER: &str = "SIDENOTE_STARTUP_PUBLISH_TEST";
    fn isolated(name: &str, seed: impl FnOnce(&Path)) -> bool {
        let name = format!("ui::refresh::startup_publish_tests::{name}");
        if isolated_process::run(MARKER, &name, seed) {
            return true;
        }
        crate::test_paths::isolate();
        false
    }
    fn seed(state: &Path) {
        fs::create_dir_all(state.join("local")).unwrap();
        let device = r#"{"id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}"#;
        fs::write(state.join("device.json"), device).unwrap();
        fs::write(state.join("local/settle-log.lock"), b"").unwrap();
        fs::write(state.join("local/deleted-meetings.lock"), b"").unwrap();
        let meetings = state.parent().unwrap().join("meetings");
        let started = chrono::Utc::now().timestamp_millis();
        let folder = meetings.join(format!("{started}-1"));
        fs::create_dir_all(&folder).unwrap();
        let manifest = format!(r#"{{"status":"complete","created_at_ms":{started}}}"#);
        fs::write(folder.join("manifest.json"), manifest).unwrap();
        let summary = r#"{"title":"Synthetic planning","topics":[{"points":[{"type":"decided","text":"Approve the synthetic release"}]}]}"#;
        fs::write(folder.join("english-summary.json"), summary).unwrap();
    }
    fn snapshot(handle: &Handle, wake: &mpsc::Receiver<()>) -> Result {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            wake.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("no refresh snapshot");
            if let Some(result) = handle.take().filter(|result| result.data.is_some()) {
                return result;
            }
        }
    }
    #[test]
    fn clean_refresh_publishes_startup_home_preview() {
        if isolated("clean_refresh_publishes_startup_home_preview", seed) {
            return;
        }
        let state = core::state_dir();
        let (send, wake) = mpsc::channel();
        let handle = start_when(
            Arc::new(move || {
                let _ = send.send(());
            }),
            Options::default(),
            || true,
        );
        let result = snapshot(&handle, &wake);
        let path = sidenote::desktop::startup::projection::path(&state);
        assert!(
            path.is_file(),
            "clean refresh did not publish the startup Home preview"
        );
        let saved = fs::read(&path).unwrap();
        let preview = sidenote::desktop::startup::projection::decode(&saved).unwrap();
        assert!(!preview.rows.is_empty());
        let (data, current) = (result.data.unwrap(), revision());
        assert!(publish_home_preview(&data, Options::default(), current, current).unwrap());
        isolated_process::acknowledge_pass();
    }
    fn blocked(data: &Data, panicked: bool, before: (u64, u64), after: (u64, u64)) {
        let called = std::cell::Cell::new(false);
        let mut retry = Retry::default();
        publish_accepted(data, panicked, before, after, &mut retry, || {
            called.set(true);
            Ok(true)
        });
        assert!(!called.get());
    }
    #[test]
    fn incomplete_reads_never_publish() {
        let mut partial = Data::default();
        partial.retained.push(PathBuf::from("synthetic"));
        let temporary = Data {
            temporary: true,
            ..Default::default()
        };
        let mut errored = Data::default();
        errored.errors.push("synthetic".into());
        for (data, panicked) in [
            (partial, false),
            (temporary, false),
            (errored, false),
            (Data::default(), true),
        ] {
            blocked(&data, panicked, (1, 2), (1, 2));
        }
    }
    #[test]
    fn generation_or_visibility_change_never_publishes() {
        for (before, after) in [((1, 2), (2, 2)), ((1, 2), (1, 3))] {
            blocked(&Data::default(), false, before, after);
        }
    }
    #[test]
    fn unreadable_teams_never_publish() {
        if isolated("unreadable_teams_never_publish", |state| {
            seed(state);
            fs::write(state.join("teams.json"), b"{not json").unwrap();
        }) {
            return;
        }
        let (now, data) = (revision(), Data::default());
        assert!(!publish_home_preview(&data, Options::default(), now, now).unwrap());
        assert!(!sidenote::desktop::startup::projection::path(&core::state_dir()).exists());
        isolated_process::acknowledge_pass();
    }
    #[test]
    fn declined_publish_backs_off_across_clean_reads() {
        let (mut declined, mut delays, data) = (Retry::default(), Vec::new(), Data::default());
        let mut errored = Data::default();
        errored.errors.push("synthetic".into());
        let incomplete = [true, false, false, true, false, false, false];
        let error = [false, false, false, false, true, false, false];
        let ok = [false, false, false, true, true, false, true];
        for ((incomplete, error), ok) in incomplete.into_iter().zip(error).zip(ok) {
            declined.due = None;
            let read = if error { &errored } else { &data };
            publish_accepted(read, incomplete, (1, 1), (1, 1), &mut declined, || Ok(ok));
            let due = declined.due.map(|due| due - Instant::now());
            delays.push(due.map(|delay| delay.as_secs_f64().ceil() as u64));
        }
        let expected = [None, Some(10), Some(30), Some(60), None, Some(300), None];
        assert_eq!(delays, expected);
    }
}
#[cfg(test)]
mod recycle_tests {
    use super::*;

    #[test]
    fn stale_refresh_cannot_admit_or_retain_deleted_meetings() {
        use sidenote::core::meeting_delete::{Eligibility, Storage};
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let local = temp.path().join("meetings");
        let folder = local.join("100-1");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::create_dir(&state).unwrap();
        std::fs::write(folder.join("manifest.json"), br#"{"status":"complete"}"#).unwrap();
        let initial = Meeting::load_pending(&folder).unwrap();
        let generation = core::mutation_generation();
        let storage = Storage::new(&local, &state).unwrap();
        let id = storage
            .delete(
                "100-1",
                "Synthetic".into(),
                1,
                |_| Ok(Eligibility::Ready),
                |_| Ok(()),
            )
            .unwrap();
        assert_ne!(core::mutation_generation(), generation);
        let mut incoming = vec![initial.clone()];
        assert!(retain_catalog_in(
            &state,
            &[initial],
            &mut incoming,
            &[folder]
        ));
        assert!(incoming.is_empty());
        storage.restore(&id).unwrap();
        assert_eq!(
            core::scan_catalog(&state, &local, &temp.path().join("peers"))
                .0
                .len(),
            1
        );
    }

    #[test]
    fn failed_peer_copy_is_not_retained_beside_a_readable_copy() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        std::fs::create_dir(&state).unwrap();
        let copy = |device: &str| {
            let folder = temp.path().join("peers").join(device).join("100-1");
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("manifest.json"), br#"{"status":"complete"}"#).unwrap();
            Meeting::load_pending(&folder).unwrap()
        };
        let (failed, readable) = (copy("a"), copy("b"));
        assert_eq!(failed.id, readable.id);
        let mut incoming = vec![readable.clone()];
        assert!(retain_catalog_in(
            &state,
            std::slice::from_ref(&failed),
            &mut incoming,
            std::slice::from_ref(&failed.folder)
        ));
        assert_eq!(incoming.len(), 1);
        assert_eq!(incoming[0].folder, readable.folder);
    }
}
