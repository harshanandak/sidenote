//! Focus and visible-window refresh, led by filesystem events with bounded timer reconciliation.
mod coalesce;
mod watch;

use super::{Waker, check, memory};
use coalesce::{DirtyRoots, DirtySet, Hint};
use notify::Watcher as _;
use sidenote::{
    core::{self, Meeting, Saved},
    desktop::startup,
};
use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, SyncSender},
    },
    time::{Duration, Instant, SystemTime},
};
#[cfg(test)]
thread_local! {
    static RAW_COMPARISONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Scans replace raw text as a unit. A live transcript edit replaces the parsed
/// lines too, invalidating the stamp. The notes editor invalidates its row on save.
#[derive(Default)]
pub(super) struct TextStamps(HashMap<String, TextStamp>);

struct TextStamp {
    hash: blake3::Hash,
    lines: std::sync::Weak<[core::Line]>,
}

impl TextStamps {
    pub(super) fn invalidate(&mut self, id: &str) {
        self.0.remove(id);
    }

    pub(super) fn read(meetings: &[Meeting]) -> Self {
        Self(
            meetings
                .iter()
                .map(|m| {
                    let mut hash = blake3::Hasher::new();
                    for text in [
                        m.summary_raw.as_str(),
                        m.summary.edited_raw.as_deref().unwrap_or_default(),
                        &m.draft_raw,
                        &m.transcript_raw,
                        &m.notes,
                    ] {
                        hash.update(&text.len().to_le_bytes());
                        hash.update(text.as_bytes());
                    }
                    (
                        m.id.clone(),
                        TextStamp {
                            hash: hash.finalize(),
                            lines: Arc::downgrade(&m.lines),
                        },
                    )
                })
                .collect(),
        )
    }

    fn get(&self, m: &Meeting) -> Option<blake3::Hash> {
        let stamp = self.0.get(&m.id)?;
        Arc::ptr_eq(&stamp.lines.upgrade()?, &m.lines).then_some(stamp.hash)
    }

    pub(super) fn same(&self, old: &[Meeting], incoming: &mut Self, new: &[Meeting]) -> bool {
        let same = old.len() == new.len()
            && old.iter().zip(new).all(|(x, y)| {
                x.id == y.id
                    && x.folder == y.folder
                    && x.device == y.device
                    && x.source_device_id == y.source_device_id
                    && x.started == y.started
                    && x.title == y.title
                    && x.minutes == y.minutes
                    && x.routed_revision == y.routed_revision
                    && match (self.get(x), incoming.get(y)) {
                        (Some(a), Some(b)) => a == b,
                        _ => {
                            #[cfg(test)]
                            RAW_COMPARISONS.with(|count| count.set(count.get() + 1));
                            x.summary_raw == y.summary_raw
                                && x.summary.edited_raw == y.summary.edited_raw
                                && x.draft_raw == y.draft_raw
                                && x.transcript_raw == y.transcript_raw
                                && x.notes == y.notes
                        }
                    }
            });
        if same {
            for m in old {
                if let Some(stamp) = incoming.0.get_mut(&m.id) {
                    stamp.lines = Arc::downgrade(&m.lines);
                }
            }
        }
        same
    }
}

static FIRST_FRAME: AtomicBool = AtomicBool::new(false);
/// The first refresh of a launch preview runs while the window is still being created.
static LAUNCHING: AtomicBool = AtomicBool::new(false);
static LAUNCH_STARTED: AtomicBool = AtomicBool::new(false);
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
                    transcript: None,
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

pub(super) fn launch_started() -> bool {
    LAUNCH_STARTED.load(Ordering::Acquire)
}
/// The launch preview has been replaced, so later scans wait for a visible window.
pub(super) fn launched() {
    LAUNCHING.store(false, Ordering::Release);
}
pub(super) fn first_frame() {
    FIRST_FRAME.store(true, Ordering::Release);
}
const EVERY: Duration = Duration::from_secs(10);
const MEETINGS_EVERY: Duration = Duration::from_secs(1);
const RECENT_MEETINGS: usize = 8;
type Watched = [Option<String>; 2];

pub(super) struct TranscriptRead {
    meeting: String,
    part: Option<String>,
    generation: u64,
    status: core::retranscribe::TranscriptStatus,
}

impl TranscriptRead {
    fn read(
        [meeting, part]: Watched,
        generation: u64,
        read: impl FnOnce(&str) -> core::retranscribe::TranscriptStatus,
    ) -> Option<Self> {
        let meeting = meeting?;
        let status = read(&meeting);
        Some(Self {
            meeting,
            part,
            generation,
            status,
        })
    }

    pub(super) fn apply(self, state: &mut super::State) {
        if state
            .scan_tx
            .as_ref()
            .is_some_and(|handle| handle.watched.lock().unwrap().1 == self.generation)
            && state
                .current()
                .is_some_and(|m| m.device.is_none() && m.id == self.meeting)
            && super::hex::recording_id(state) == self.part
        {
            state.transcribe.status = Some((self.meeting, self.status));
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Options {
    pub check_date: Option<chrono::NaiveDate>,
    pub people: bool,
    pub memory: bool,
    pub check: bool,
    pub relay_enabled: bool,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            check_date: None,
            people: true,
            memory: true,
            check: true,
            relay_enabled: false,
        }
    }
}
impl Options {
    /// The Knowledge base card lives in Memory-gated settings, so its roster
    /// diagnostic refreshes even while the People pages stay hidden.
    pub(super) fn read_affiliations(self) -> Option<core::people::Affiliations> {
        (self.people || self.memory)
            .then(|| loaded(core::Config::load()))
            .flatten()
            .map(|config| core::people::Affiliations::load(&config))
    }
    /// Every field that changes what a scan reads, ignoring the check date:
    /// relay and memory reads never use the date, and a scan started with no
    /// date resolves the newest report exactly as the UI does after deferred init.
    pub(super) fn same_without_check_date(self, other: Self) -> bool {
        Self {
            check_date: None,
            ..self
        } == Self {
            check_date: None,
            ..other
        }
    }
}
#[derive(Default)]
pub(super) struct RelayRead {
    pub settings: Option<core::relay_preview::Settings>,
    pub enabled: bool,
    pub operational: Option<core::relay_preview::operations::Operational>,
    pub peers: Option<Vec<core::relay_preview::pairing::PairedDevice>>,
    pub conflicts: Option<Vec<core::relay_preview::Conflict>>,
    pub resolutions: Option<Vec<core::relay_preview::Resolution>>,
}
impl RelayRead {
    fn read(root: &Path, fallback_enabled: bool) -> Self {
        let settings = core::relay_preview::Settings::load(root).ok();
        let enabled = settings
            .as_ref()
            .map(|settings| settings.enabled)
            .unwrap_or(fallback_enabled);
        Self {
            enabled,
            settings,
            operational: enabled
                .then(|| core::relay_preview::operations::status(root).ok())
                .flatten(),
            peers: enabled
                .then(|| core::relay_preview::pairing::devices(root).ok())
                .flatten(),
            conflicts: enabled
                .then(|| core::relay_preview::conflicts(root).ok())
                .flatten(),
            resolutions: enabled
                .then(|| {
                    core::relay_preview::get(root)
                        .ok()
                        .flatten()
                        .and_then(|preview| preview.resolutions().ok())
                })
                .flatten(),
        }
    }
}

pub(super) struct RelayResult {
    pub(super) generation: u64,
    pub(super) options: Options,
    pub(super) read: RelayRead,
    /// The team roster can run `git`, so it is read after the meetings are published.
    pub(super) affiliations: Option<core::people::Affiliations>,
}

pub(super) struct MemoryResult {
    pub(super) generation: u64,
    pub(super) options: Options,
    pub(super) shared: Option<bool>,
    pub(super) view: Option<memory::MemoryView>,
    pub(super) error: Option<String>,
}

/// Lightweight read-only chat thread summary hydrated off the UI thread (`5b`/`5c` populate).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[allow(dead_code)]
pub struct ChatSummary {
    pub id: String,
    pub title: String,
    pub scope: String,
    pub updated_at: String,
    pub message_count: usize,
    pub pinned: bool,
    pub preview: String,
}

/// Read-only index of persistent chats hydrated off the UI thread.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChatsIndex {
    pub threads: Vec<ChatSummary>,
}

pub(super) struct HubResult {
    pub(super) generation: u64,
    pub(super) read_seq: u64,
    pub(super) options: Options,
    pub(super) graph: Option<Arc<core::graph::GraphSnapshot>>,
    pub(super) orgs: Option<Arc<core::orgs::OrgsSnapshot>>,
    pub(super) chats: Option<Arc<ChatsIndex>>,
}

impl HubResult {
    pub(super) fn read(root: &Path, generation: u64, options: Options) -> Self {
        let read_seq = core::orgs::next_read_seq();
        let graph = options
            .people
            .then(|| loaded(core::graph::GraphSnapshot::load(root)))
            .flatten();
        let orgs = options
            .people
            .then(|| loaded(core::orgs::OrgsSnapshot::load(root)))
            .flatten();
        let chats = loaded(core::chat_store::ChatStore::load_index(root)).map(|entries| {
            Arc::new(ChatsIndex {
                threads: entries
                    .into_iter()
                    .map(|e| ChatSummary {
                        id: e.id,
                        title: e.title,
                        scope: super::chats::scope_short_label(&e.scope).to_string(),
                        updated_at: e.updated_at,
                        message_count: e.message_count,
                        pinned: e.pinned,
                        preview: e.preview,
                    })
                    .collect(),
            })
        });
        Self {
            generation,
            read_seq,
            options,
            graph,
            orgs,
            chats,
        }
    }
}

pub(super) struct Data {
    pub meetings: Vec<Meeting>,
    pub text_stamps: TextStamps,
    pub note_catalog_read: Option<NoteCatalogRead>,
    // Candidate for these exact rows. The receiver must check the catalog after retention/deletion.
    pub search_index: Option<SearchCandidate>,
    pub short_recordings: Option<Vec<core::recording_guard::ShortRecording>>,
    pub recent_meeting: Option<(i64, core::ask_options::LiveSource)>,
    pub pending_sessions: Option<std::collections::HashSet<String>>,
    pub notes_jobs: std::collections::BTreeMap<String, super::notes_status::Job>,
    pub retained: Vec<PathBuf>,
    pub temporary: bool,
    pub errors: Vec<String>,
    pub pipeline: core::Pipeline,
    pub shared: Option<bool>,
    pub projects: Option<core::Projects>,
    pub companies: Option<core::companies::Companies>,
    pub companies_read_seq: u64,
    pub overrides: Option<core::Overrides>,
    pub cutoff: Option<Option<chrono::NaiveDate>>,
    pub saved: HashMap<String, Saved>,
    pub profile: Option<core::relay_preview::SharedProfile>,
    pub check: Option<check::Refresh>,
}
pub(crate) struct Result {
    pub(super) transcript: Option<TranscriptRead>,
    pub(super) generation: u64,
    pub(super) options: Options,
    pub(super) data: Option<Box<Data>>,
}
pub(super) struct NoteCatalogRead {
    captures: Vec<core::annotations::Capture>,
    capture_errors: bool,
    unreadable_roots: Vec<PathBuf>,
    scanned_roots: Vec<PathBuf>,
    notebooks: std::io::Result<Vec<core::annotations::notebook::Notebook>>,
}

#[cfg(test)]
pub(super) fn note_catalog_read_for_test(
    captures: Vec<core::annotations::Capture>,
    capture_errors: bool,
    scanned_roots: Vec<PathBuf>,
) -> NoteCatalogRead {
    NoteCatalogRead {
        captures,
        capture_errors,
        unreadable_roots: Vec::new(),
        scanned_roots,
        notebooks: Ok(Vec::new()),
    }
}

#[derive(Default)]
pub(super) struct RetainedNoteSources {
    captures: Vec<core::annotations::Capture>,
    scanned_roots: Vec<PathBuf>,
    notebooks: Vec<core::annotations::notebook::Notebook>,
}

impl RetainedNoteSources {
    pub(super) fn build(
        &mut self,
        meetings: &[Meeting],
        incoming: NoteCatalogRead,
    ) -> core::note_catalog::Catalog {
        let captures_unavailable = incoming.capture_errors || !incoming.unreadable_roots.is_empty();
        let mut next_captures = incoming.captures;
        if captures_unavailable {
            core::annotations::keep_unread(
                &mut next_captures,
                &self.captures,
                &incoming.unreadable_roots,
                incoming.capture_errors,
            );
        }
        self.captures = next_captures;
        self.scanned_roots = incoming.scanned_roots;
        let (notebooks_unavailable, notebooks) = match incoming.notebooks {
            Ok(books) => {
                self.notebooks = books.clone();
                (false, books)
            }
            Err(_) => (true, self.notebooks.clone()),
        };
        let mut catalog = core::note_catalog::catalog(meetings, &self.captures, Ok(notebooks));
        catalog.notebooks_unavailable = notebooks_unavailable;
        catalog.captures_unavailable = captures_unavailable;
        catalog
    }

    pub(super) fn capture(&self, catalog_id: &str) -> Option<&core::annotations::Capture> {
        matches!(
            core::note_catalog::parse(catalog_id),
            Some(
                core::note_catalog::NoteRef::Capture(_)
                    | core::note_catalog::NoteRef::CapturePath(_)
            )
        )
        .then(|| {
            self.captures
                .iter()
                .find(|c| core::note_catalog::capture_id(c) == catalog_id)
        })
        .flatten()
    }

    pub(super) fn captures(&self) -> &[core::annotations::Capture] {
        &self.captures
    }

    pub(super) fn scanned_roots(&self) -> &[PathBuf] {
        &self.scanned_roots
    }

    #[cfg(test)]
    pub(super) fn notebook(&self, raw_id: &str) -> Option<&core::annotations::notebook::Notebook> {
        self.notebooks.iter().find(|b| b.id == raw_id)
    }

    #[cfg(test)]
    pub(super) fn seed(
        &mut self,
        captures: Vec<core::annotations::Capture>,
        notebooks: Vec<core::annotations::notebook::Notebook>,
    ) {
        self.captures = captures;
        self.notebooks = notebooks;
    }
}

fn read_note_catalog_sources(state: &Path, capture_roots: &[PathBuf]) -> NoteCatalogRead {
    let mut readable = Vec::new();
    let mut unreadable_roots = Vec::new();
    for root in capture_roots {
        if matches!(
            std::fs::read_dir(root),
            Err(e) if e.kind() != std::io::ErrorKind::NotFound
        ) {
            unreadable_roots.push(root.clone());
            continue;
        }
        readable.push(root.clone());
    }
    let scan = core::annotations::scan_roots(&readable);
    let notebooks = core::annotations::notebook::list(state);
    NoteCatalogRead {
        captures: scan.captures,
        capture_errors: !scan.errors.is_empty(),
        unreadable_roots,
        scanned_roots: capture_roots.to_vec(),
        notebooks,
    }
}
fn normalized_capture_roots(roots: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = BTreeSet::new();
    roots
        .into_iter()
        .filter(|root| seen.insert((*root).clone()))
        .collect()
}

pub(super) fn same_capture_roots(a: &[PathBuf], b: &[PathBuf]) -> bool {
    a.iter().collect::<BTreeSet<_>>() == b.iter().collect()
}

pub(super) fn capture_roots_change(
    current: &[PathBuf],
    reported: Vec<PathBuf>,
) -> Option<Vec<PathBuf>> {
    let reported = normalized_capture_roots(reported);
    (!same_capture_roots(current, &reported)).then_some(reported)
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
        Self::read_in(options, &core::annotations::annotation_roots())
    }

    fn read_in(options: Options, capture_roots: &[PathBuf]) -> Self {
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
        let note_catalog_read = Some(read_note_catalog_sources(&core::state_dir(), capture_roots));
        let short_recordings = loaded(core::recording_guard::short_recordings(
            &core::state_dir(),
            &core::meetings_dir(),
        ));
        let shared = shared.map(|seen| seen || meetings.iter().any(|m| m.device.is_some()));
        let pending_sessions = super::notes_status::pending_sessions(&core::state_dir());
        let notes_jobs = super::notes_status::read(&core::state_dir(), &meetings);
        let pipeline = core::load_pipeline(&meetings);
        let store = core::TaskStore::default();
        let saved_store = core::StateStore::default();
        let companies_read_seq = core::orgs::next_read_seq();
        let companies = options
            .people
            .then(|| loaded(core::companies::Companies::load(&core::state_dir())))
            .flatten();
        let orgs = options
            .people
            .then(|| loaded(store.orgs_snapshot()))
            .flatten();
        let company_threads: std::collections::BTreeSet<_> = companies
            .iter()
            .flat_map(|f| f.catalog.records.keys())
            .chain(orgs.iter().flat_map(|o| o.orgs.keys()))
            .map(|id| core::company_ask_key(id))
            .collect();
        let saved = saved_store
            .load_many(
                meetings
                    .iter()
                    .map(|m| m.id.as_str())
                    .chain(std::iter::once(core::ALL_KEY))
                    .chain(company_threads.iter().map(String::as_str)),
            )
            .into_iter()
            .filter_map(|(id, result)| loaded(result).map(|s| (id.to_string(), s)))
            .collect();
        let profile = loaded(core::relay_preview::profile(&store.root));
        let projects = loaded(store.load_projects());
        let overrides = loaded(store.load_overrides());
        let cutoff = loaded(store.load_settings()).map(|s| s.cutoff());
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
        let data = Self {
            recent_meeting: core::ask_options::recent_meeting(
                &core::meetings_dir(),
                chrono::Utc::now().timestamp_millis(),
            ),
            text_stamps: TextStamps::read(&meetings),
            meetings,
            note_catalog_read,
            search_index: None,
            short_recordings,
            pending_sessions,
            notes_jobs,
            retained: scope.failed(),
            temporary: reads.temporary,
            errors,
            pipeline,
            shared,
            projects,
            companies,
            companies_read_seq,
            overrides,
            cutoff,
            saved,
            profile,
            check,
        };
        let draft_entries =
            match core::file_reads::entries(&core::state_dir().join("local/draft-summaries")) {
                Ok(entries) => Some(entries),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(Vec::new()),
                Err(_) => None,
            };
        drop(scope);
        if draft_entries
            .as_ref()
            .is_none_or(|entries| !entries.is_empty())
        {
            for meeting in &data.meetings {
                if meeting.has_summary()
                    && meeting
                        .folder
                        .parent()
                        .is_some_and(|p| p == core::meetings_dir())
                    && draft_entries.as_ref().is_none_or(|entries| {
                        let expected = format!("{}.json", meeting.id);
                        entries.iter().any(|e| {
                            #[cfg(windows)]
                            {
                                e.file_name()
                                    .to_string_lossy()
                                    .eq_ignore_ascii_case(&expected)
                            }
                            #[cfg(not(windows))]
                            {
                                e.file_name() == expected.as_str()
                            }
                        })
                    })
                {
                    core::notes::draft::discard_final(
                        &core::state_dir(),
                        &meeting.folder,
                        &meeting.id,
                    );
                }
            }
        }
        data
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
    incoming.sort_by(core::Meeting::cmp_newest_first);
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
                    .is_some_and(|n| n == "sidenote-part-baselines.bin")
                || (path.extension().is_some_and(|e| e == "blob")
                    && path.parent().and_then(Path::parent).is_some_and(|dir| {
                        dir.file_name().is_some_and(|name| name == "retained-v1")
                            && dir.parent().is_some_and(|state| {
                                state.file_name().is_some_and(|n| n == "state")
                            })
                    })))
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
#[test]
fn peer_source_changes_invalidate_refresh_even_when_text_is_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let local = root.join("meetings");
    let peers = root.join("peers");
    for folder in [local.join("101-200"), peers.join("Studio PC/100-200")] {
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("english-summary.json"),
            br#"{"title":"Northwind"}"#,
        )
        .unwrap();
    }
    let read = || {
        let _scope = core::file_reads::Scope::begin();
        let (mut meetings, errors) = core::scan_catalog(root, &local, &peers);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(meetings.len(), 2);
        meetings.sort_by_key(|m| m.device.is_some());
        assert_eq!(meetings[0].device, None);
        assert_eq!(meetings[1].device.as_deref(), Some("Studio PC"));
        let stamps = TextStamps::read(&meetings);
        (
            meetings,
            stamps,
            background_metadata_in(root, &local, &peers, &[]),
        )
    };
    let a = "1".repeat(32);
    let b = "2".repeat(32);
    let marker = |id: &str| root.join("state").join(id).join("graph-format.json");
    let (mut before, mut stamps, mut metadata) = read();
    assert_eq!(before[1].source_device_id, None);
    for (id, expected) in [(&a, Some(a.as_str())), (&b, Some(b.as_str())), (&a, None)] {
        if id == &b {
            std::fs::remove_file(marker(&a)).unwrap();
        }
        let path = marker(id);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let data = serde_json::json!({"device": id, "name": "Studio PC"});
        std::fs::write(&path, data.to_string()).unwrap();
        let (after, mut incoming, updated) = read();
        assert_eq!(after[1].source_device_id.as_deref(), expected);
        assert!(metadata != updated);
        assert!(!metadata.files.iter().any(|f| f.0 == path));
        assert!(updated.files.iter().any(|f| f.0 == path));
        let old = &before[1];
        let new = &after[1];
        assert_eq!(old.id, new.id);
        assert_eq!(old.folder, new.folder);
        assert_eq!(old.started, new.started);
        assert_eq!(old.minutes, new.minutes);
        assert_eq!(old.title, new.title);
        assert_eq!(old.routed_revision, new.routed_revision);
        assert_eq!(old.summary_raw, new.summary_raw);
        assert_eq!(old.summary.edited_raw, new.summary.edited_raw);
        assert_eq!(old.draft_raw, new.draft_raw);
        assert_eq!(old.transcript_raw, new.transcript_raw);
        assert_eq!(old.notes, new.notes);
        assert!(stamps.get(old).is_some());
        assert_eq!(stamps.get(old), incoming.get(new));
        assert!(!stamps.same(&before[1..], &mut incoming, &after[1..]));
        assert!(!TextStamps::default().same(&before[1..], &mut incoming, &after[1..]));
        let (repeat, mut repeated, _) = read();
        assert!(incoming.same(&after, &mut repeated, &repeat));
        assert!(TextStamps::default().same(&after, &mut repeated, &repeat));
        assert!(stamps.same(&before[..1], &mut repeated, &repeat[..1]));
        assert!(TextStamps::default().same(&before[..1], &mut repeated, &repeat[..1]));
        (before, stamps, metadata) = (after, incoming, updated);
    }
}

#[test]
fn point_edit_changes_background_metadata_and_only_its_meeting_stamp() {
    use core::summary_edits::{Field, Store};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let local = root.join("meetings");
    let peers = root.join("peers");
    for id in ["100-200", "101-200"] {
        let folder = local.join(id);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("english-summary.json"),
            br#"{"title":"Northwind","topics":[{"points":[{"text":"Original"}]}]}"#,
        )
        .unwrap();
    }
    let read = || {
        let _scope = core::file_reads::Scope::begin();
        let (meetings, errors) = core::scan_catalog(root, &local, &peers);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(meetings.len(), 2);
        let stamps = TextStamps::read(&meetings);
        (
            meetings,
            stamps,
            background_metadata_in(root, &local, &peers, &[]),
        )
    };
    let (before, stamps, metadata) = read();
    let folder = local.join("100-200");
    let store = Store::new(root, &folder, "100-200");
    let point = Field::Point(0, 0);
    store
        .save(point, &store.current(point).unwrap(), "Updated")
        .unwrap();
    let (after, mut incoming, updated) = read();
    assert!(metadata != updated);
    for (a, b) in before.iter().zip(&after) {
        assert_eq!(a.id, b.id);
        assert_eq!(a.summary_raw, b.summary_raw);
        assert_eq!(stamps.get(a) != incoming.get(b), a.id == "100-200");
    }
    assert!(!stamps.same(&before, &mut incoming, &after));
    assert!(!TextStamps::default().same(&before, &mut incoming, &after));
    let edited = index_catalog(&after, 1, false).unwrap();
    assert_eq!(
        edited.query("Updated").next().unwrap().meeting_id,
        "100-200"
    );
    assert!(
        !edited
            .query("Original")
            .any(|hit| hit.meeting_id == "100-200")
    );
    store
        .revert_to_original(&[(point, store.current(point).unwrap())])
        .unwrap();
    let (restored, mut reverted, final_metadata) = read();
    assert!(updated != final_metadata);
    assert!(!incoming.same(&after, &mut reverted, &restored));
    let original = index_catalog(&restored, 2, false).unwrap();
    assert!(original.query("Updated").next().is_none());
    assert_eq!(original.query("Original").count(), 2);
}

#[cfg(test)]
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

fn background_metadata_in(
    root: &Path,
    meetings: &Path,
    peers: &Path,
    capture_roots: &[PathBuf],
) -> Metadata {
    let mut out = Metadata {
        relay_revision: core::relay_preview::revision(root).ok().flatten(),
        ..Metadata::default()
    };
    for folder in [
        root.join("state"),
        root.join("memory"),
        root.join("checks"),
        root.join("annotations/notebooks"),
        peers.to_path_buf(),
        meetings.to_path_buf(),
    ]
    .into_iter()
    .chain(capture_roots.iter().cloned())
    {
        walk(&folder, &mut out, None);
    }
    if let Ok(entries) = core::file_reads::entries(root) {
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
    (
        meeting_metadata_in(
            &core::state_dir(),
            &core::meetings_dir(),
            &Watched::default(),
        ),
        background_metadata_in(
            &core::state_dir(),
            &core::meetings_dir(),
            &core::peers_dir(),
            &core::annotations::annotation_roots(),
        ),
    )
}
const PARTIAL_EVERY: Duration = Duration::from_millis(350);

type PartialTarget = (String, PathBuf, u64);
type PartialUpdate = (String, u64, Option<core::notes::partial::Text>);

#[derive(Clone)]
pub(super) struct Handle {
    tx: Arc<mpsc::Sender<Trigger>>,
    options: Arc<Mutex<Options>>,
    slot: Arc<Mutex<Option<Result>>>,
    #[cfg(any(test, all(windows, feature = "idle-cpu-proof")))]
    completed_scans: Arc<AtomicU64>,
    #[cfg(test)]
    metadata_scans: Arc<AtomicU64>,
    #[cfg(all(test, target_os = "linux"))]
    watcher_active: Arc<AtomicBool>,
    scheduled: Arc<Mutex<DirtySet>>,
    relay_slot: Arc<Mutex<Option<RelayResult>>>,
    memory_slot: Arc<Mutex<Option<MemoryResult>>>,
    hub_slot: Arc<Mutex<Option<HubResult>>>,
    recognition_ready: Arc<AtomicBool>,
    partial_target: Arc<Mutex<Option<PartialTarget>>>,
    partial_slot: Arc<Mutex<Option<PartialUpdate>>>,
    dirty: Arc<AtomicBool>,
    watched: Arc<Mutex<(Watched, u64)>>,
    #[cfg(test)]
    company_read_requests: Arc<AtomicU64>,
}
impl Handle {
    pub(super) fn watch_partial(&self, target: Option<PartialTarget>) {
        let mut current = self.partial_target.lock().unwrap();
        if *current != target {
            *current = target;
            *self.partial_slot.lock().unwrap() = None;
            let _ = self.tx.send(Trigger::Partial);
        }
    }

    pub(super) fn take_partial(&self) -> Option<PartialUpdate> {
        self.partial_slot.lock().unwrap().take()
    }

    /// A new selection can return to the same meeting between two frame polls.
    pub(super) fn invalidate_transcript(&self) {
        let mut guard = self.watched.lock().unwrap();
        guard.1 = guard.1.wrapping_add(1);
    }

    pub(super) fn watch(&self, ids: [Option<&str>; 2]) {
        let mut guard = self.watched.lock().unwrap();
        let (watched, generation) = &mut *guard;
        for (current, id) in watched.iter_mut().zip(ids) {
            if current.as_deref() != id {
                *generation = generation.wrapping_add(1);
                *current = id.map(str::to_owned);
            }
        }
    }

    pub(super) fn update_capture_roots(&self, roots: Vec<PathBuf>) {
        let _ = self.tx.send(Trigger::CaptureRoots(roots));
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
    pub(super) fn completed_scans(&self) -> u64 {
        self.completed_scans.load(Ordering::Acquire)
    }

    #[cfg(test)]
    fn metadata_scans(&self) -> u64 {
        self.metadata_scans.load(Ordering::Acquire)
    }

    #[cfg(all(test, target_os = "linux"))]
    fn watcher_active(&self) -> bool {
        self.watcher_active.load(Ordering::Acquire)
    }

    #[cfg(test)]
    fn test_events(&self, hints: impl IntoIterator<Item = Hint>) {
        let now = Instant::now();
        let mut scheduled = self.scheduled.lock().unwrap();
        for hint in hints {
            scheduled.event(now, hint);
        }
        drop(scheduled);
        let _ = self.tx.send(Trigger::Watch);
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
        let _ = self.tx.send(Trigger::Request);
    }
    pub fn request_company_read(&self, options: Options, migrate: bool) {
        #[cfg(test)]
        self.company_read_requests.fetch_add(1, Ordering::AcqRel);
        let mut current = self.options.lock().unwrap();
        if *current != options {
            *current = options;
            self.dirty.store(true, Ordering::Release);
        }
        drop(current);
        self.force_scan();
        let _ = self.tx.send(Trigger::CompanyRead(migrate));
    }
    #[cfg(test)]
    pub(super) fn company_read_requests(&self) -> u64 {
        self.company_read_requests.load(Ordering::Acquire)
    }
    fn force_scan(&self) {
        self.dirty.store(true, Ordering::Release);
        self.scheduled
            .lock()
            .unwrap()
            .event(Instant::now(), Hint::AllRoots);
    }
    pub fn invalidate(&self) {
        self.force_scan();
        let _ = self.tx.send(Trigger::Watch);
    }
    pub fn take(&self) -> Option<Result> {
        let mut result = self.slot.lock().unwrap().take()?;
        if let Some(data) = result.data.as_mut() {
            data.search_index
                .take_if(|_| result.generation != core::mutation_generation());
        }
        Some(result)
    }
    pub fn take_relay(&self) -> Option<RelayResult> {
        self.relay_slot.lock().unwrap().take()
    }
    pub fn take_memory(&self) -> Option<MemoryResult> {
        self.memory_slot.lock().unwrap().take()
    }
    pub fn take_hub(&self) -> Option<HubResult> {
        self.hub_slot.lock().unwrap().take()
    }
    pub fn take_recognition(&self) -> bool {
        self.recognition_ready.swap(false, Ordering::Acquire)
    }
}

fn publish_recognition(changed: bool, ready: &AtomicBool, wake: &dyn Fn()) {
    if changed {
        ready.store(true, Ordering::Release);
        wake();
    }
}

#[test]
fn only_changed_recognition_wakes_once_without_invalidating_the_scan() {
    let (handle, dirty) = observing_handle();
    let wakes = std::cell::Cell::new(0);
    let wake = || wakes.set(wakes.get() + 1);
    publish_recognition(false, &handle.recognition_ready, &wake);
    assert!(!handle.take_recognition());
    assert_eq!(wakes.get(), 0);
    publish_recognition(true, &handle.recognition_ready, &wake);
    publish_recognition(false, &handle.recognition_ready, &wake);
    assert_eq!(wakes.get(), 1);
    assert!(handle.take_recognition());
    assert!(!handle.take_recognition());
    assert!(!dirty.load(Ordering::Acquire));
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
        self.ready_at(Instant::now())
    }
    fn ready_at(&self, now: Instant) -> bool {
        self.due.is_some_and(|d| now >= d)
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
fn read_caught(options: Options, capture_roots: &[PathBuf]) -> (Data, bool) {
    read_caught_with(|| Data::read_in(options, capture_roots))
}
fn read_caught_with(read: impl FnOnce() -> Data + std::panic::UnwindSafe) -> (Data, bool) {
    let companies_read_seq = core::orgs::next_read_seq();
    match std::panic::catch_unwind(read) {
        Ok(data) => (data, false),
        Err(_) => {
            PANICS.fetch_add(1, Ordering::Relaxed);
            (
                Data {
                    recent_meeting: None,
                    short_recordings: None,
                    meetings: vec![],
                    note_catalog_read: None,
                    text_stamps: Default::default(),
                    search_index: None,
                    pending_sessions: None,
                    notes_jobs: Default::default(),
                    retained: vec![core::meetings_dir(), core::peers_dir()],
                    temporary: false,
                    errors: vec!["Refresh hit a problem and will retry".into()],
                    pipeline: HashMap::new(),
                    shared: None,
                    projects: None,
                    companies: None,
                    companies_read_seq,
                    overrides: None,
                    cutoff: None,
                    saved: HashMap::new(),
                    profile: None,
                    check: None,
                },
                true,
            )
        }
    }
}
fn migrate_company_read(root: &Path) {
    if std::panic::catch_unwind(|| core::companies::Companies::migrate(root)).is_err() {
        PANICS.fetch_add(1, Ordering::Relaxed);
    }
}
enum Trigger {
    Request,
    CompanyRead(bool),
    Watch,
    WatchFailed,
    Partial,
    CaptureRoots(Vec<PathBuf>),
}

#[derive(Clone, Copy)]
enum WatcherSource {
    Native,
    #[cfg(test)]
    External,
    #[cfg(test)]
    Fail,
}

/// Whether an event on a watched root means that root is gone.
fn root_is_lost(kind: &notify::EventKind, is_first_path: bool) -> bool {
    use notify::event::{ModifyKind, RenameMode};
    matches!(
        kind,
        notify::EventKind::Remove(_)
            | notify::EventKind::Modify(ModifyKind::Name(RenameMode::From | RenameMode::Any,))
    ) || (is_first_path
        && matches!(
            kind,
            notify::EventKind::Modify(ModifyKind::Name(RenameMode::Both))
        ))
}

/// Whether an access event carries no freshness signal worth a refresh.
fn access_event_is_ignored(kind: &notify::EventKind) -> bool {
    use notify::event::{AccessKind, AccessMode};
    matches!(kind, notify::EventKind::Access(_))
        && !matches!(
            kind,
            notify::EventKind::Access(AccessKind::Close(AccessMode::Write))
        )
}

fn native_watcher(
    roots: &watch::Roots,
    scheduled: &Arc<Mutex<DirtySet>>,
    tx: &std::sync::Weak<mpsc::Sender<Trigger>>,
) -> notify::Result<notify::RecommendedWatcher> {
    let roots = roots.clone();
    let scheduled = scheduled.clone();
    let tx = tx.clone();
    let config = notify::Config::default()
        .with_event_kinds(notify::EventKindMask::CORE | notify::EventKindMask::ACCESS_CLOSE)
        .with_follow_symlinks(false);
    notify::RecommendedWatcher::new(
        move |result: notify::Result<notify::Event>| {
            let now = Instant::now();
            let trigger = match result {
                Ok(event) if event.need_rescan() => {
                    scheduled.lock().unwrap().event(now, Hint::AllRoots);
                    Trigger::WatchFailed
                }
                Ok(event) => {
                    if access_event_is_ignored(&event.kind) {
                        return;
                    }
                    let mut scheduled = scheduled.lock().unwrap();
                    let mut relevant = event.paths.is_empty();
                    let mut partial_hit = false;
                    let mut lost = false;
                    if event.paths.is_empty() {
                        scheduled.event(now, Hint::AllRoots);
                    }
                    for (index, path) in event.paths.iter().enumerate() {
                        for root in roots.all() {
                            if path == root {
                                lost |= root_is_lost(&event.kind, index == 0);
                            }
                        }
                        if watch::is_partial_path(path, &roots.state) {
                            partial_hit = true;
                        } else if let Some(hint) = watch::event_hint(path, &roots) {
                            relevant = true;
                            scheduled.event(now, hint);
                        }
                    }
                    if !relevant && !partial_hit {
                        return;
                    }
                    if partial_hit
                        && relevant
                        && let Some(tx) = tx.upgrade()
                    {
                        let _ = tx.send(Trigger::Partial);
                    }
                    if lost {
                        Trigger::WatchFailed
                    } else if relevant {
                        Trigger::Watch
                    } else {
                        Trigger::Partial
                    }
                }
                Err(_) => {
                    scheduled.lock().unwrap().event(now, Hint::AllRoots);
                    Trigger::WatchFailed
                }
            };
            if let Some(tx) = tx.upgrade() {
                let _ = tx.send(trigger);
            }
        },
        config,
    )
}

fn start_watch(
    source: WatcherSource,
    roots: &watch::Roots,
    scheduled: &Arc<Mutex<DirtySet>>,
    tx: &std::sync::Weak<mpsc::Sender<Trigger>>,
) -> (Option<(notify::RecommendedWatcher, watch::Registry)>, bool) {
    match source {
        WatcherSource::Native => {
            let Ok(mut watcher) = native_watcher(roots, scheduled, tx) else {
                return (None, false);
            };
            let mut registry = watch::Registry::default();
            if registry.sync(&mut watcher, roots).is_err() {
                (None, false)
            } else {
                (Some((watcher, registry)), true)
            }
        }
        #[cfg(test)]
        WatcherSource::External => (None, true),
        #[cfg(test)]
        WatcherSource::Fail => (None, false),
    }
}

fn dirty_scope(dirty: &DirtyRoots, roots: &watch::Roots) -> (bool, bool) {
    match dirty {
        DirtyRoots::All => (true, true),
        DirtyRoots::Roots(paths) => (
            paths.contains(&roots.meetings),
            paths.contains(&roots.state),
        ),
    }
}

pub(super) fn start(waker: Waker, initial: Options) -> Handle {
    start_when(waker, initial, ready)
}

fn ready() -> bool {
    LAUNCHING.load(Ordering::Acquire) || (FIRST_FRAME.load(Ordering::Acquire) && visible())
}

/// Starts the refresh a launch preview is waiting for. `recover` finishes interrupted writes
/// on the worker before it reads or watches anything.
pub(super) fn launch(
    waker: Waker,
    initial: Options,
    recover: impl FnOnce() + Send + 'static,
) -> Handle {
    LAUNCHING.store(true, Ordering::Release);
    LAUNCH_STARTED.store(true, Ordering::Release);
    start_worker(
        waker,
        initial,
        ready,
        watch::Roots::current(),
        WatcherSource::Native,
        recover,
    )
}

pub(super) fn start_when(
    waker: Waker,
    initial: Options,
    ready: impl Fn() -> bool + Send + 'static,
) -> Handle {
    start_worker(
        waker,
        initial,
        ready,
        watch::Roots::current(),
        WatcherSource::Native,
        || {},
    )
}

fn start_worker(
    waker: Waker,
    initial: Options,
    ready: impl Fn() -> bool + Send + 'static,
    roots: watch::Roots,
    watcher_source: WatcherSource,
    recover: impl FnOnce() + Send + 'static,
) -> Handle {
    start_worker_with_reader(
        waker,
        initial,
        ready,
        roots,
        watcher_source,
        recover,
        core::retranscribe::recording_status,
    )
}

fn start_worker_with_reader(
    waker: Waker,
    initial: Options,
    ready: impl Fn() -> bool + Send + 'static,
    roots: watch::Roots,
    watcher_source: WatcherSource,
    recover: impl FnOnce() + Send + 'static,
    mut read_status: impl FnMut(&str) -> core::retranscribe::TranscriptStatus + Send + 'static,
) -> Handle {
    let (tx, rx) = mpsc::channel();
    let tx = Arc::new(tx);
    let tx_weak = Arc::downgrade(&tx);
    let options = Arc::new(Mutex::new(initial));
    let worker_options = options.clone();
    let slot = Arc::new(Mutex::new(None));
    let worker_slot = slot.clone();
    #[cfg(any(test, all(windows, feature = "idle-cpu-proof")))]
    let completed_scans = Arc::new(AtomicU64::new(0));
    #[cfg(any(test, all(windows, feature = "idle-cpu-proof")))]
    let worker_completed_scans = completed_scans.clone();
    #[cfg(test)]
    let metadata_scans = Arc::new(AtomicU64::new(0));
    #[cfg(test)]
    let worker_metadata_scans = metadata_scans.clone();
    #[cfg(all(test, target_os = "linux"))]
    let watcher_active_state = Arc::new(AtomicBool::new(false));
    #[cfg(all(test, target_os = "linux"))]
    let worker_watcher_active = watcher_active_state.clone();
    let scheduled = Arc::new(Mutex::new(DirtySet::default()));
    let worker_scheduled = scheduled.clone();
    let relay_slot = Arc::new(Mutex::new(None));
    let worker_relay_slot = relay_slot.clone();
    let memory_slot = Arc::new(Mutex::new(None));
    let worker_memory_slot = memory_slot.clone();
    let hub_slot = Arc::new(Mutex::new(None));
    let worker_hub_slot = hub_slot.clone();
    let recognition_ready = Arc::new(AtomicBool::new(false));
    let worker_recognition_ready = recognition_ready.clone();
    let partial_target: Arc<Mutex<Option<PartialTarget>>> = Arc::new(Mutex::new(None));
    let worker_partial_target = partial_target.clone();
    let partial_slot: Arc<Mutex<Option<PartialUpdate>>> = Arc::new(Mutex::new(None));
    let worker_partial_slot = partial_slot.clone();
    let dirty = Arc::new(AtomicBool::new(true));
    let worker_dirty = dirty.clone();
    let watched = Arc::new(Mutex::new((Watched::default(), 0_u64)));
    let worker_watched = watched.clone();
    std::thread::spawn(move || {
        let mut roots = roots;
        recover();
        let reclaim = reclaimer(drop).ok();
        let (mut active_watch, mut watcher_active) =
            start_watch(watcher_source, &roots, &worker_scheduled, &tx_weak);
        #[cfg(all(test, target_os = "linux"))]
        worker_watcher_active.store(watcher_active, Ordering::Release);
        let mut previous_meetings = None;
        let mut previous_background = None;
        let mut retry = Retry::default();
        let start = Instant::now();
        let mut next_meeting = Some(start);
        let mut next_background = Some(start);
        let mut partial_probe: Option<(String, PathBuf, u64, super::meeting::partial::Probe)> =
            None;
        let mut next_partial: Option<Instant> = None;
        let mut first_iteration = true;
        let mut ready_now = true;
        let mut not_ready_at = start;
        let mut company_migration = false;
        loop {
            let wake_at = if first_iteration {
                Some(Instant::now())
            } else if ready_now {
                [
                    worker_scheduled.lock().unwrap().due(),
                    retry.due,
                    next_meeting,
                    next_background,
                    next_partial,
                ]
                .into_iter()
                .flatten()
                .min()
            } else {
                Some(not_ready_at)
            };
            let first = match wake_at {
                Some(deadline) => {
                    match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                        Ok(trigger) => Some(trigger),
                        Err(mpsc::RecvTimeoutError::Timeout) => None,
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
                None => match rx.recv() {
                    Ok(trigger) => Some(trigger),
                    Err(mpsc::RecvError) => break,
                },
            };
            first_iteration = false;
            let mut requested = false;
            let mut watcher_failed = false;
            let mut partial_triggered = false;
            let mut capture_roots_update = None;
            for trigger in first.into_iter().chain(rx.try_iter()) {
                match trigger {
                    Trigger::Request => requested = true,
                    Trigger::CompanyRead(migrate) => {
                        requested = true;
                        company_migration |= migrate;
                    }
                    Trigger::Watch => {}
                    Trigger::WatchFailed => watcher_failed = true,
                    Trigger::Partial => partial_triggered = true,
                    Trigger::CaptureRoots(updated) => capture_roots_update = Some(updated),
                }
            }
            let now = Instant::now();
            let roots_changed = if let Some(reported) = capture_roots_update
                .and_then(|reported| capture_roots_change(&roots.captures, reported))
            {
                roots.captures = reported;
                drop(active_watch.take());
                let (watch, active) =
                    start_watch(watcher_source, &roots, &worker_scheduled, &tx_weak);
                active_watch = watch;
                watcher_active = active;
                #[cfg(all(test, target_os = "linux"))]
                worker_watcher_active.store(active, Ordering::Release);
                watcher_failed = !active;
                worker_dirty.store(true, Ordering::Release);
                worker_scheduled
                    .lock()
                    .unwrap()
                    .event(now, Hint::Root(roots.state.clone()));
                true
            } else {
                false
            };
            let mut failed_now = watcher_failed;
            if !roots_changed
                && !failed_now
                && let Some((watcher, registry)) = active_watch.as_mut()
                && registry.sync(watcher, &roots).is_err()
            {
                failed_now = true;
            }
            if failed_now {
                watcher_active = false;
                #[cfg(all(test, target_os = "linux"))]
                worker_watcher_active.store(false, Ordering::Release);
                active_watch = None;
                next_meeting = Some(now);
                next_background = Some(now);
            }
            if !ready() {
                ready_now = false;
                not_ready_at = now + EVERY;
                continue;
            }
            ready_now = true;
            let partial_target = worker_partial_target.lock().unwrap().clone();
            match partial_target {
                None => {
                    partial_probe = None;
                    next_partial = None;
                }
                Some((id, root, generation)) => {
                    let same = partial_probe
                        .as_ref()
                        .is_some_and(|(p_id, p_root, p_gen, _)| {
                            *p_id == id && *p_root == root && *p_gen == generation
                        });
                    let due = !same || partial_triggered || next_partial.is_none_or(|at| now >= at);
                    if !same {
                        let probe = super::meeting::partial::Probe::new(root.clone(), id.clone());
                        partial_probe = Some((id, root, generation, probe));
                    }
                    if due && let Some((p_id, _, p_gen, probe)) = partial_probe.as_mut() {
                        if let Some(text) = probe.step() {
                            *worker_partial_slot.lock().unwrap() =
                                Some((p_id.clone(), *p_gen, text));
                            waker();
                        }
                        next_partial = Some(now + PARTIAL_EVERY);
                    }
                }
            }
            let scan_all = requested || retry.ready_at(now);
            let mut scan_meetings = scan_all;
            let mut scan_background = scan_all;
            let mut background_timer = false;
            if next_meeting.is_some_and(|due| now >= due) {
                scan_meetings = true;
                next_meeting = None;
            }
            if next_background.is_some_and(|due| now >= due) {
                scan_background = true;
                background_timer = true;
                next_background = None;
            }
            let scan = {
                let mut scheduled = worker_scheduled.lock().unwrap();
                scheduled.scan_started(now).or_else(|| {
                    if scan_meetings || scan_background {
                        scheduled.scan_started_now()
                    } else {
                        None
                    }
                })
            };
            if let Some(scan) = &scan {
                let (meetings, background) = dirty_scope(&scan.roots, &roots);
                scan_meetings |= meetings;
                scan_background |= background;
            }
            if !scan_meetings && !scan_background {
                continue;
            }
            let options = *worker_options.lock().unwrap();
            if std::mem::take(&mut company_migration) && options.people {
                migrate_company_read(&roots.state);
            }
            let generation = core::mutation_generation();
            let force = worker_dirty.swap(false, Ordering::AcqRel);
            let (watched, watch_generation) = worker_watched.lock().unwrap().clone();
            let mut changed = false;
            let mut temporary = false;
            {
                let _meta_scope = core::file_reads::Scope::begin();
                if scan_meetings {
                    let meetings = meeting_metadata_in(&roots.state, &roots.meetings, &watched);
                    changed |= previous_meetings.as_ref() != Some(&meetings);
                    temporary |= meetings.temporary;
                    previous_meetings = Some(meetings);
                }
                if scan_background {
                    let background = background_metadata_in(
                        &roots.state,
                        &roots.meetings,
                        &roots.peers,
                        &roots.captures,
                    );
                    changed |= previous_background.as_ref() != Some(&background);
                    temporary |= background.temporary;
                    previous_background = Some(background);
                }
                #[cfg(test)]
                worker_metadata_scans.fetch_add(1, Ordering::AcqRel);
            }
            let mut scan_failure = None;
            let data = if refresh_needed(force, changed, &retry) {
                startup::observe(startup::REFRESH_READ_BEGIN, Instant::now());
                let (mut data, panicked) = read_caught(options, &roots.captures);
                startup::observe_meetings(
                    startup::REFRESH_READ_END,
                    Instant::now(),
                    data.meetings.len(),
                );
                scan_failure = Some(panicked || temporary || data.temporary);
                data.search_index = reclaim.as_ref().and_then(|reclaim| {
                    let index = index_catalog(&data.meetings, generation, panicked)?;
                    SearchCandidate::admit(index, reclaim)
                });
                Some(Box::new(data))
            } else {
                None
            };
            let deferred_after = data.is_some();
            let recognition_meetings = data
                .as_ref()
                .filter(|_| options.people && scan_failure == Some(false))
                .map(|data| data.meetings.clone());
            let shared = data.as_ref().and_then(|data| data.shared);
            if data.is_some() || requested || background_timer {
                let result = Result {
                    transcript: TranscriptRead::read(watched, watch_generation, &mut read_status),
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
                #[cfg(any(test, all(windows, feature = "idle-cpu-proof")))]
                worker_completed_scans.fetch_add(1, Ordering::AcqRel);
                waker();
            }
            if deferred_after {
                let root = core::state_dir();
                let revision_before = core::relay_preview::revision(&root).ok().flatten();
                startup::observe(startup::REFRESH_DEFERRED_RELAY_BEGIN, Instant::now());
                let relay =
                    std::panic::catch_unwind(|| RelayRead::read(&root, options.relay_enabled));
                startup::observe(startup::REFRESH_DEFERRED_RELAY_END, Instant::now());
                let affiliations = std::panic::catch_unwind(|| options.read_affiliations());
                let memory = options.memory.then(|| {
                    startup::observe(startup::REFRESH_DEFERRED_MEMORY_BEGIN, Instant::now());
                    let read = std::panic::catch_unwind(|| {
                        let scope = core::file_reads::Scope::begin();
                        let view = loaded(memory::MemoryView::read(
                            &core::memory::MemoryStore::default(),
                        ));
                        let stats = scope.stats();
                        let error = (stats.skipped > 0).then(|| {
                            format!(
                                "Skipped {} unreadable or unsafe files. Previous data is kept where a read failed.",
                                stats.skipped
                            )
                        });
                        (view, error, stats.temporary)
                    });
                    startup::observe(startup::REFRESH_DEFERRED_MEMORY_END, Instant::now());
                    read
                });
                let hub = std::panic::catch_unwind(|| {
                    let scope = core::file_reads::Scope::begin();
                    let read = HubResult::read(&root, generation, options);
                    (read, scope.stats().temporary)
                });
                let revision_after = core::relay_preview::revision(&root).ok().flatten();
                let memory_temporary = memory
                    .as_ref()
                    .and_then(|read| read.as_ref().ok())
                    .is_some_and(|(_, _, temporary)| *temporary);
                let hub_temporary = hub.as_ref().ok().is_some_and(|(_, temporary)| *temporary);
                let panics = usize::from(relay.is_err())
                    + usize::from(affiliations.is_err())
                    + usize::from(memory.as_ref().is_some_and(|read| read.is_err()))
                    + usize::from(hub.is_err());
                if let Some(failed) = scan_failure.as_mut() {
                    *failed |= panics > 0 || memory_temporary || hub_temporary;
                }
                if panics > 0 {
                    PANICS.fetch_add(panics, Ordering::Relaxed);
                }
                if revision_before == revision_after {
                    let recognition = recognition_meetings.and_then(|meetings| {
                        let (read, _) = hub.as_ref().ok()?;
                        Some((
                            meetings,
                            read.graph.clone()?,
                            read.orgs.clone()?,
                            affiliations.as_ref().ok()?.clone()?,
                        ))
                    });
                    let mut published = false;
                    if let Ok(read) = relay {
                        let old = worker_relay_slot.lock().unwrap().replace(RelayResult {
                            generation,
                            options,
                            read,
                            affiliations: affiliations.ok().flatten(),
                        });
                        drop(old);
                        published = true;
                    }
                    if let Some(Ok((view, error, _))) = memory {
                        let old = worker_memory_slot.lock().unwrap().replace(MemoryResult {
                            generation,
                            options,
                            shared,
                            view,
                            error,
                        });
                        drop(old);
                        published = true;
                    }
                    if let Ok((read, _)) = hub {
                        let old = worker_hub_slot.lock().unwrap().replace(read);
                        drop(old);
                        published = true;
                    }
                    if published && worker_slot.lock().unwrap().is_none() {
                        waker();
                    }
                    if let Some((meetings, graph, orgs, affiliations)) = recognition
                        && !hub_temporary
                    {
                        match std::panic::catch_unwind(|| {
                            core::recognition::refresh_cache(
                                &root,
                                &meetings,
                                &graph,
                                &orgs,
                                &affiliations,
                            )
                        }) {
                            Ok(Ok(changed)) => publish_recognition(
                                changed,
                                &worker_recognition_ready,
                                waker.as_ref(),
                            ),
                            Ok(Err(error)) => eprintln!("Recognition cache write failed: {error}"),
                            Err(_) => eprintln!("Recognition refresh panicked"),
                        }
                    }
                } else {
                    worker_dirty.store(true, Ordering::Release);
                    worker_scheduled
                        .lock()
                        .unwrap()
                        .event(Instant::now(), Hint::AllRoots);
                }
            }
            if let Some(failed) = scan_failure {
                retry.complete(failed);
            }
            let retry_at = if matches!(scan_failure, Some(true)) {
                retry.due
            } else {
                None
            };
            let event_scan = scan.is_some();
            if let Some(scan) = scan {
                worker_scheduled
                    .lock()
                    .unwrap()
                    .scan_finished(scan.id, retry_at);
            }
            if watcher_active {
                if event_scan {
                    next_meeting = Some(now + MEETINGS_EVERY);
                    next_background = Some(now + EVERY);
                }
            } else {
                if scan_meetings {
                    next_meeting = Some(now + MEETINGS_EVERY);
                }
                if scan_background {
                    next_background = Some(now + EVERY);
                }
            }
        }
    });
    Handle {
        tx,
        options,
        slot,
        #[cfg(any(test, all(windows, feature = "idle-cpu-proof")))]
        completed_scans,
        #[cfg(test)]
        metadata_scans,
        #[cfg(all(test, target_os = "linux"))]
        watcher_active: watcher_active_state,
        scheduled,
        relay_slot,
        memory_slot,
        hub_slot,
        recognition_ready,
        partial_target,
        partial_slot,
        dirty,
        watched,
        #[cfg(test)]
        company_read_requests: Default::default(),
    }
}

#[cfg(test)]
pub(super) fn observing_handle() -> (Handle, Arc<AtomicBool>) {
    let (tx, _) = mpsc::channel();
    let dirty = Arc::new(AtomicBool::new(false));
    (
        Handle {
            tx: Arc::new(tx),
            options: Arc::new(Mutex::new(Options::default())),
            slot: Arc::new(Mutex::new(None)),
            completed_scans: Arc::new(AtomicU64::new(0)),
            metadata_scans: Arc::new(AtomicU64::new(0)),
            #[cfg(all(test, target_os = "linux"))]
            watcher_active: Arc::new(AtomicBool::new(false)),
            scheduled: Arc::new(Mutex::new(DirtySet::default())),
            relay_slot: Arc::new(Mutex::new(None)),
            memory_slot: Arc::new(Mutex::new(None)),
            hub_slot: Arc::new(Mutex::new(None)),
            recognition_ready: Arc::default(),
            partial_target: Arc::new(Mutex::new(None)),
            partial_slot: Arc::new(Mutex::new(None)),
            dirty: dirty.clone(),
            watched: Default::default(),
            company_read_requests: Default::default(),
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
mod worker_tests {
    use super::*;

    fn options() -> Options {
        Options {
            check_date: None,
            people: false,
            memory: false,
            check: false,
            relay_enabled: false,
        }
    }

    fn roots(base: &Path) -> watch::Roots {
        let roots = watch::Roots {
            state: base.join("state"),
            meetings: base.join("meetings"),
            peers: base.join("peers"),
            captures: vec![base.join("missing-captures")],
        };
        for path in [
            roots.state.join("local/meeting-inputs"),
            roots.meetings.clone(),
            roots.peers.clone(),
        ] {
            std::fs::create_dir_all(path).unwrap();
        }
        roots
    }

    fn wait_for_scans(handle: &Handle, count: u64, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while handle.metadata_scans() < count {
            assert!(
                Instant::now() < deadline,
                "worker scan count did not reach {count}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn wait_for_completed_scans(handle: &Handle, count: u64, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while handle.completed_scans() < count {
            assert!(
                Instant::now() < deadline,
                "worker completed scan count did not reach {count}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn repeat_company_read_triggers_coalesce_into_one_worker_scan() {
        let temp = tempfile::tempdir().unwrap();
        let roots = roots(temp.path());
        let (release_tx, release_rx) = mpsc::channel();
        let handle = start_worker(
            Arc::new(|| {}),
            options(),
            || true,
            roots,
            WatcherSource::External,
            move || {
                release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            },
        );
        handle.request_company_read(options(), false);
        handle.request_company_read(options(), false);
        release_tx.send(()).unwrap();

        wait_for_completed_scans(&handle, 1, Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(350));
        assert_eq!(handle.metadata_scans(), 1);
    }

    #[test]
    fn company_read_trigger_runs_legacy_migration_on_the_worker() {
        let temp = tempfile::tempdir().unwrap();
        let roots = roots(temp.path());
        std::fs::write(roots.state.join("local/ui.json"), "{}").unwrap();
        std::fs::write(
            roots.state.join("people.json"),
            r#"{"people":[{"name":"Tamsin Vale","company":"Cedar"}]}"#,
        )
        .unwrap();
        let people_options = Options {
            people: true,
            ..options()
        };
        let handle = start_worker(
            Arc::new(|| {}),
            people_options,
            || true,
            roots.clone(),
            WatcherSource::External,
            || {},
        );
        wait_for_scans(&handle, 1, Duration::from_secs(10));
        assert!(
            !core::companies::Companies::load(&roots.state)
                .unwrap()
                .catalog
                .migrated
        );

        handle.request_company_read(people_options, true);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !core::companies::Companies::load(&roots.state)
            .map(|data| data.catalog.migrated)
            .unwrap_or(false)
        {
            assert!(
                Instant::now() < deadline,
                "company read trigger did not migrate the legacy catalog"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn paused_worker_keeps_company_read_migration_pending() {
        let temp = tempfile::tempdir().unwrap();
        let roots = roots(temp.path());
        std::fs::write(roots.state.join("local/ui.json"), "{}").unwrap();
        std::fs::write(
            roots.state.join("people.json"),
            r#"{"people":[{"name":"Tamsin Vale","company":"Cedar"}]}"#,
        )
        .unwrap();
        let people_options = Options {
            people: true,
            ..options()
        };
        let paused = Arc::new(AtomicBool::new(true));
        let ready_calls = Arc::new(AtomicU64::new(0));
        let worker_paused = paused.clone();
        let worker_ready_calls = ready_calls.clone();
        let scoped_roots = roots.clone();
        let handle = start_worker(
            Arc::new(|| {}),
            people_options,
            move || {
                worker_ready_calls.fetch_add(1, Ordering::AcqRel);
                !worker_paused.load(Ordering::Acquire)
            },
            roots.clone(),
            WatcherSource::External,
            move || {
                core::set_test_scoped_paths((
                    Some(scoped_roots.state.clone()),
                    Some(scoped_roots.meetings.clone()),
                    Some(scoped_roots.peers.clone()),
                ));
            },
        );
        assert!(
            !core::companies::Companies::load(&roots.state)
                .unwrap()
                .catalog
                .migrated
        );

        handle.request_company_read(people_options, true);
        for ready_count in 1..=2 {
            let deadline = Instant::now() + Duration::from_secs(5);
            while ready_calls.load(Ordering::Acquire) < ready_count {
                assert!(
                    Instant::now() < deadline,
                    "paused worker pass {ready_count} did not run"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            if ready_count == 1 {
                handle.request(people_options);
            }
        }
        paused.store(false, Ordering::Release);
        handle.request(people_options);

        wait_for_completed_scans(&handle, 1, Duration::from_secs(5));
        let result = handle.take().expect("migration scan was not published");
        let data = result.data.expect("migration scan had no data");
        assert!(
            data.companies
                .as_ref()
                .expect("migration scan had no companies")
                .catalog
                .migrated
        );
        assert!(
            core::companies::Companies::load(&roots.state)
                .unwrap()
                .catalog
                .migrated
        );
    }

    #[test]
    fn capture_parent_hint_scans_background_without_meetings() {
        let roots = watch::Roots {
            state: PathBuf::from("/state"),
            meetings: PathBuf::from("/meetings"),
            peers: PathBuf::from("/peers"),
            captures: vec![PathBuf::from("/capture-parent/captures")],
        };
        let root = match watch::event_hint(Path::new("/capture-parent"), &roots) {
            Some(Hint::Root(root)) => root,
            _ => panic!("capture parent did not produce a scoped hint"),
        };
        let dirty = DirtyRoots::Roots(BTreeSet::from([root]));
        assert_eq!(dirty_scope(&dirty, &roots), (false, true));
        assert!(matches!(
            watch::event_hint(Path::new("/meetings/1/manifest.json"), &roots),
            Some(Hint::AllRoots)
        ));
        assert_eq!(dirty_scope(&DirtyRoots::All, &roots), (true, true));
    }

    #[test]
    fn burst_file_events_produce_one_coalesced_scan_through_the_worker() {
        let temp = tempfile::tempdir().unwrap();
        let roots = roots(temp.path());
        let handle = start_worker(
            Arc::new(|| {}),
            options(),
            || true,
            roots.clone(),
            WatcherSource::External,
            || {},
        );
        wait_for_scans(&handle, 1, Duration::from_secs(10));
        let before = handle.metadata_scans();
        let folder = roots.state.join("local/meeting-inputs/burst");
        std::fs::create_dir_all(&folder).unwrap();
        for i in 0..16 {
            std::fs::write(folder.join(format!("part-{i}.json")), br#"{}"#).unwrap();
        }
        handle.test_events((0..16).map(|_| Hint::Root(roots.meetings.clone())));

        wait_for_scans(&handle, before + 1, Duration::from_secs(2));
        std::thread::sleep(Duration::from_millis(350));
        assert_eq!(
            handle.metadata_scans(),
            before + 1,
            "a filesystem burst was not coalesced into one worker scan"
        );
    }

    #[test]
    fn change_written_without_watcher_after_initial_read_is_detected() {
        fn write_meeting(meetings_root: &Path, id: &str, title: &str) {
            let folder = meetings_root.join(id);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(
                folder.join("manifest.json"),
                format!(r#"{{"title":"{title}","status":"complete"}}"#),
            )
            .unwrap();
            std::fs::write(
                folder.join("english-summary.json"),
                format!(r#"{{"title":"{title}"}}"#),
            )
            .unwrap();
        }

        let temp = tempfile::tempdir().unwrap();
        let roots = roots(temp.path());
        write_meeting(&roots.meetings, "1793955600001-1", "Before launch");

        let injected = Arc::new(AtomicBool::new(false));
        let injected_waker = injected.clone();
        let meetings_for_waker = roots.meetings.clone();
        let scoped_roots = roots.clone();
        let ready_gate = Arc::new(AtomicBool::new(false));
        let worker_ready = ready_gate.clone();

        let handle = start_worker(
            Arc::new(move || {
                if !injected_waker.swap(true, Ordering::AcqRel) {
                    write_meeting(&meetings_for_waker, "1793955600002-1", "During gap");
                }
            }),
            options(),
            move || worker_ready.load(Ordering::Acquire),
            roots.clone(),
            WatcherSource::Fail,
            move || {
                core::set_test_scoped_paths((
                    Some(scoped_roots.state.clone()),
                    Some(scoped_roots.meetings.clone()),
                    Some(scoped_roots.peers.clone()),
                ));
            },
        );
        ready_gate.store(true, Ordering::Release);
        handle.request(options());

        wait_for_completed_scans(&handle, 1, Duration::from_secs(10));
        assert!(injected.load(Ordering::Acquire));

        let deadline = Instant::now() + Duration::from_secs(10);
        let mut latest_ids = Vec::new();
        while Instant::now() < deadline {
            if let Some(result) = handle.take()
                && let Some(data) = result.data
            {
                latest_ids = data.meetings.iter().map(|m| m.id.clone()).collect();
                latest_ids.sort_unstable();
                if latest_ids == ["1793955600001-1", "1793955600002-1"] {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(
            latest_ids,
            ["1793955600001-1", "1793955600002-1"],
            "change written without watcher after initial read was missed"
        );
    }

    #[test]
    fn only_removal_and_rename_away_mark_a_watched_root_lost() {
        use notify::EventKind;
        use notify::event::{
            AccessKind, AccessMode, CreateKind, DataChange, MetadataKind, ModifyKind, RemoveKind,
            RenameMode,
        };
        for kind in [
            EventKind::Access(AccessKind::Close(AccessMode::Read)),
            EventKind::Access(AccessKind::Close(AccessMode::Write)),
            EventKind::Access(AccessKind::Close(AccessMode::Any)),
            EventKind::Access(AccessKind::Read),
            EventKind::Access(AccessKind::Open(AccessMode::Read)),
            EventKind::Access(AccessKind::Any),
            EventKind::Modify(ModifyKind::Data(DataChange::Any)),
            EventKind::Modify(ModifyKind::Data(DataChange::Content)),
            EventKind::Modify(ModifyKind::Metadata(MetadataKind::Any)),
            EventKind::Modify(ModifyKind::Metadata(MetadataKind::WriteTime)),
            EventKind::Modify(ModifyKind::Metadata(MetadataKind::AccessTime)),
            EventKind::Modify(ModifyKind::Any),
            EventKind::Modify(ModifyKind::Other),
            EventKind::Modify(ModifyKind::Name(RenameMode::To)),
            EventKind::Modify(ModifyKind::Name(RenameMode::Other)),
            EventKind::Create(CreateKind::Any),
            EventKind::Create(CreateKind::File),
            EventKind::Create(CreateKind::Folder),
            EventKind::Any,
            EventKind::Other,
        ] {
            assert!(
                !root_is_lost(&kind, true),
                "{kind:?} on the first path must not mark a watched root lost"
            );
            assert!(
                !root_is_lost(&kind, false),
                "{kind:?} on a later path must not mark a watched root lost"
            );
        }
        for kind in [
            EventKind::Remove(RemoveKind::Folder),
            EventKind::Remove(RemoveKind::File),
            EventKind::Remove(RemoveKind::Any),
            EventKind::Remove(RemoveKind::Other),
            EventKind::Modify(ModifyKind::Name(RenameMode::From)),
            EventKind::Modify(ModifyKind::Name(RenameMode::Any)),
        ] {
            assert!(
                root_is_lost(&kind, true),
                "{kind:?} on the first path must mark a watched root lost"
            );
        }
        assert!(
            root_is_lost(&EventKind::Modify(ModifyKind::Name(RenameMode::Both)), true),
            "rename Both away from the first path must mark a watched root lost"
        );
        assert!(
            !root_is_lost(
                &EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
                false
            ),
            "rename Both into a later path must not mark a watched root lost"
        );
        assert!(
            !root_is_lost(&EventKind::Modify(ModifyKind::Name(RenameMode::To)), false),
            "rename To into a later path must not mark a watched root lost"
        );
    }

    #[test]
    fn only_write_close_access_events_are_not_ignored() {
        use notify::EventKind;
        use notify::event::{AccessKind, AccessMode};
        for kind in [
            EventKind::Access(AccessKind::Read),
            EventKind::Access(AccessKind::Open(AccessMode::Read)),
            EventKind::Access(AccessKind::Close(AccessMode::Read)),
            EventKind::Access(AccessKind::Close(AccessMode::Any)),
            EventKind::Access(AccessKind::Any),
        ] {
            assert!(
                access_event_is_ignored(&kind),
                "{kind:?} must be ignored before any root is marked dirty"
            );
        }
        assert!(
            !access_event_is_ignored(&EventKind::Access(AccessKind::Close(AccessMode::Write))),
            "write-close access events must be kept"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn native_watcher_stays_active_across_startup_scan_and_root_metadata_change() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let roots = roots(temp.path());
        let handle = start_worker(
            Arc::new(|| {}),
            options(),
            || true,
            roots.clone(),
            WatcherSource::Native,
            || {},
        );
        wait_for_scans(&handle, 1, Duration::from_secs(10));
        for root in [&roots.state, &roots.meetings, &roots.peers] {
            for _ in std::fs::read_dir(root).unwrap() {}
        }
        let before = handle.metadata_scans();
        let mode = std::fs::metadata(&roots.meetings)
            .unwrap()
            .permissions()
            .mode();
        std::fs::set_permissions(
            &roots.meetings,
            std::fs::Permissions::from_mode(mode ^ 0o001),
        )
        .unwrap();
        wait_for_scans(&handle, before + 1, Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(500));
        let active = handle.watcher_active();
        std::fs::set_permissions(&roots.meetings, std::fs::Permissions::from_mode(mode)).unwrap();
        assert!(
            active,
            "native watcher was dropped after a root metadata change"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn native_watcher_idle_scan_does_not_retrigger_itself() {
        let temp = tempfile::tempdir().unwrap();
        let roots = roots(temp.path());
        for folder in [&roots.meetings, &roots.peers] {
            for name in ["100-1", "100-2", "100-3"] {
                let folder = folder.join(name);
                std::fs::create_dir_all(&folder).unwrap();
                std::fs::write(folder.join("manifest.json"), br#"{}"#).unwrap();
            }
        }
        std::fs::write(roots.state.join("local/meeting-inputs/note.json"), br#"{}"#).unwrap();
        let handle = start_worker(
            Arc::new(|| {}),
            options(),
            || true,
            roots.clone(),
            WatcherSource::Native,
            || {},
        );
        wait_for_scans(&handle, 1, Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(500));
        let before = handle.metadata_scans();
        std::thread::sleep(Duration::from_secs(1));
        assert_eq!(
            handle.metadata_scans(),
            before,
            "idle native watcher re-scanned itself"
        );
    }

    #[test]
    fn watcher_startup_failure_keeps_the_fallback_walk_running() {
        let temp = tempfile::tempdir().unwrap();
        let roots = roots(temp.path());
        let handle = start_worker(
            Arc::new(|| {}),
            options(),
            || true,
            roots,
            WatcherSource::Fail,
            || {},
        );
        wait_for_scans(&handle, 1, Duration::from_secs(10));
        let before = handle.metadata_scans();
        wait_for_scans(&handle, before + 1, Duration::from_secs(3));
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

#[cfg(test)]
mod note_catalog_tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    fn write_meeting(meetings: &Path, id: &str, started_ms: i64) {
        let folder = meetings.join(id);
        fs::create_dir_all(&folder).unwrap();
        fs::write(
            folder.join("manifest.json"),
            json!({"created_at_ms": started_ms, "duration_ms": 60_000}).to_string(),
        )
        .unwrap();
        fs::write(
            folder.join("english-summary.json"),
            r#"{"title":"Planning sync"}"#,
        )
        .unwrap();
    }

    fn write_capture(root: &Path, name: &str, id: &str, at_ms: i64) -> PathBuf {
        let folder = root.join(format!("{name}.scrawl"));
        fs::create_dir_all(&folder).unwrap();
        let manifest = folder.join("scrawl.json");
        fs::write(
            &manifest,
            json!({
                "id": id,
                "createdAtMs": at_ms,
                "durationMs": 90_000,
                "target": {"windowTitle": name},
                "marks": [],
                "keyframes": []
            })
            .to_string(),
        )
        .unwrap();
        folder
    }

    fn write_notebook(state: &Path, id: &str, title: &str) -> PathBuf {
        let dir = state.join("annotations/notebooks");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{id}.json"));
        let mut book = core::annotations::notebook::Notebook::new(title);
        book.id = id.into();
        fs::write(&path, serde_json::to_vec(&book).unwrap()).unwrap();
        path
    }

    fn worker_roots(base: &Path, captures: Vec<PathBuf>) -> watch::Roots {
        let roots = watch::Roots {
            state: base.join("state"),
            meetings: base.join("meetings"),
            peers: base.join("peers"),
            captures,
        };
        for path in [
            roots.state.join("local/meeting-inputs"),
            roots.meetings.clone(),
            roots.peers.clone(),
        ] {
            fs::create_dir_all(path).unwrap();
        }
        roots
    }

    fn worker_options() -> Options {
        Options {
            check_date: None,
            people: false,
            memory: false,
            check: false,
            relay_enabled: false,
        }
    }

    fn wait_for_completed_scans(handle: &Handle, count: u64) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while handle.completed_scans() < count {
            assert!(
                Instant::now() < deadline,
                "completed scan count did not reach {count}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn repeated_capture_root_does_not_duplicate_rows_or_schedule_a_reload() {
        let first = PathBuf::from("first-captures");
        let second = PathBuf::from("second-captures");
        let normalized =
            normalized_capture_roots(vec![first.clone(), first.clone(), second.clone()]);
        assert_eq!(normalized, vec![first.clone(), second.clone()]);
        assert_eq!(
            capture_roots_change(
                std::slice::from_ref(&first),
                vec![first.clone(), first.clone()]
            ),
            None
        );
        assert_eq!(
            capture_roots_change(
                &[first.clone(), second.clone()],
                vec![second.clone(), first.clone()]
            ),
            None
        );
        assert_eq!(
            capture_roots_change(&[], vec![first.clone(), first.clone()]),
            Some(vec![first.clone()])
        );

        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let captures = temp.path().join("captures");
        fs::create_dir_all(&state).unwrap();
        fs::create_dir_all(&captures).unwrap();
        write_capture(&captures, "Once", "cap-once", 1_000);
        let mut sources = RetainedNoteSources::default();
        let catalog = sources.build(
            &[],
            read_note_catalog_sources(&state, &[captures.clone(), captures]),
        );
        assert_eq!(catalog.rows.len(), 1);
        assert_eq!(catalog.annotations, 1);
    }

    #[test]
    fn engine_reported_capture_root_loads_in_the_combined_list() {
        let temp = tempfile::tempdir().unwrap();
        let missing = temp.path().join("missing-captures");
        let roots = worker_roots(temp.path(), vec![missing]);
        let reported = temp.path().join("engine-reported");
        write_capture(&reported, "Engine", "cap-engine", 1_000);
        let handle = start_worker(
            Arc::new(|| {}),
            worker_options(),
            || true,
            roots,
            WatcherSource::External,
            || {},
        );
        wait_for_completed_scans(&handle, 1);
        assert!(handle.take().is_some());

        let completed = handle.completed_scans();
        handle.update_capture_roots(vec![reported.clone()]);
        wait_for_completed_scans(&handle, completed + 1);
        let result = handle.take().expect("updated scan was not published");
        let data = result.data.expect("updated scan did not reload data");
        let read = data
            .note_catalog_read
            .expect("updated scan did not read note sources");
        let mut sources = RetainedNoteSources::default();
        let catalog = sources.build(&data.meetings, read);
        assert!(
            catalog
                .rows
                .iter()
                .any(|row| row.id == "capture:cap-engine")
        );

        let completed = handle.completed_scans();
        handle.update_capture_roots(vec![reported.clone(), reported]);
        handle.request(worker_options());
        wait_for_completed_scans(&handle, completed + 1);
        let unchanged = handle.take().expect("unchanged request was not published");
        assert!(unchanged.data.is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn reported_capture_folder_created_afterwards_is_picked_up() {
        let temp = tempfile::tempdir().unwrap();
        let missing = temp.path().join("missing-captures");
        let roots = worker_roots(temp.path(), vec![missing]);
        let reported = temp.path().join("reported-captures");
        let handle = start_worker(
            Arc::new(|| {}),
            worker_options(),
            || true,
            roots,
            WatcherSource::Native,
            || {},
        );
        wait_for_completed_scans(&handle, 1);
        assert!(handle.take().is_some());

        let completed = handle.completed_scans();
        handle.update_capture_roots(vec![reported.clone()]);
        wait_for_completed_scans(&handle, completed + 1);
        assert!(handle.take().is_some());

        let completed = handle.completed_scans();
        write_capture(&reported, "Created", "cap-created", 1_000);
        wait_for_completed_scans(&handle, completed + 1);
        let result = handle
            .take()
            .expect("created capture scan was not published");
        let data = result
            .data
            .expect("created capture scan did not reload data");
        let read = data
            .note_catalog_read
            .expect("created capture scan did not read note sources");
        let mut sources = RetainedNoteSources::default();
        let catalog = sources.build(&data.meetings, read);
        assert!(
            catalog
                .rows
                .iter()
                .any(|row| row.id == "capture:cap-created")
        );
        assert!(handle.watcher_active());
    }

    #[test]
    fn mixed_catalog_loads_meetings_captures_and_notebooks_newest_first() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let meetings_dir = temp.path().join("meetings");
        let peers_dir = temp.path().join("peers");
        let captures_dir = temp.path().join("captures");
        for dir in [&state, &meetings_dir, &peers_dir, &captures_dir] {
            fs::create_dir_all(dir).unwrap();
        }
        write_meeting(&meetings_dir, "100-1", 1_000);
        write_capture(&captures_dir, "Sketch", "cap-1", 2_000);
        write_notebook(&state, "3000000000-1-1", "Field guide");

        let (meetings, errors) = core::scan_catalog(&state, &meetings_dir, &peers_dir);
        assert!(errors.is_empty(), "{errors:?}");
        let mut sources = RetainedNoteSources::default();
        let catalog = sources.build(
            &meetings,
            read_note_catalog_sources(&state, &[captures_dir]),
        );
        let ids: Vec<_> = catalog.rows.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(
            ids,
            ["notebook:3000000000-1-1", "capture:cap-1", "meeting:100-1"]
        );
        assert_eq!((catalog.meetings, catalog.annotations), (1, 2));
        assert!(!catalog.notebooks_unavailable);
    }

    #[test]
    fn damaged_capture_keeps_previous_row_while_good_new_capture_appears_and_deleted_goes() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let captures_dir = temp.path().join("captures");
        fs::create_dir_all(&state).unwrap();
        fs::create_dir_all(&captures_dir).unwrap();
        let roots = std::slice::from_ref(&captures_dir);
        let mut sources = RetainedNoteSources::default();

        let cap_keep = write_capture(&captures_dir, "Keep", "cap-keep", 1_000);
        let cap_del = write_capture(&captures_dir, "Gone", "cap-del", 2_000);
        let first = sources.build(&[], read_note_catalog_sources(&state, roots));
        assert_eq!(first.annotations, 2);

        fs::write(cap_keep.join("scrawl.json"), b"{").unwrap();
        fs::remove_dir_all(&cap_del).unwrap();
        write_capture(&captures_dir, "New", "cap-new", 3_000);

        let second = sources.build(&[], read_note_catalog_sources(&state, roots));
        let ids: Vec<_> = second.rows.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(ids, ["capture:cap-new", "capture:cap-keep"]);
        assert_eq!(second.annotations, 2);
    }

    #[test]
    fn unreadable_meeting_does_not_block_new_capture_and_failed_notebooks_keep_rows() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let meetings_dir = temp.path().join("meetings");
        let peers_dir = temp.path().join("peers");
        let captures_dir = temp.path().join("captures");
        for dir in [&state, &meetings_dir, &peers_dir, &captures_dir] {
            fs::create_dir_all(dir).unwrap();
        }
        write_meeting(&meetings_dir, "100-1", 1_000);
        write_notebook(&state, "3000000000-1-1", "Guide");
        let (initial_meetings, _) = core::scan_catalog(&state, &meetings_dir, &peers_dir);
        let mut sources = RetainedNoteSources::default();
        let first = sources.build(
            &initial_meetings,
            read_note_catalog_sources(&state, std::slice::from_ref(&captures_dir)),
        );
        assert_eq!((first.meetings, first.annotations), (1, 1));
        assert!(!first.notebooks_unavailable);

        let mut incoming_meetings = Vec::new();
        assert!(retain_catalog_in(
            &state,
            &initial_meetings,
            &mut incoming_meetings,
            &[meetings_dir.join("100-1")],
        ));
        write_capture(&captures_dir, "Fresh", "cap-fresh", 2_000);
        let notebook_dir = state.join("annotations/notebooks");
        fs::write(notebook_dir.join("broken.json"), b"{").unwrap();

        let second = sources.build(
            &incoming_meetings,
            read_note_catalog_sources(&state, std::slice::from_ref(&captures_dir)),
        );
        let ids: Vec<_> = second.rows.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "notebook:3000000000-1-1",
                "capture:cap-fresh",
                "meeting:100-1"
            ]
        );
        assert_eq!((second.meetings, second.annotations), (1, 2));
        assert!(second.notebooks_unavailable);

        fs::remove_dir_all(&notebook_dir).unwrap();
        fs::create_dir_all(&notebook_dir).unwrap();
        let cleared = sources.build(
            &[],
            read_note_catalog_sources(&state, std::slice::from_ref(&captures_dir)),
        );
        assert!(!cleared.notebooks_unavailable);
        let ids: Vec<_> = cleared.rows.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(ids, ["capture:cap-fresh"]);
    }

    #[test]
    fn duplicate_capture_id_prefers_legacy_scrawl_when_hex_root_is_first() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let hex_root = temp.path().join("hex");
        let legacy_root = temp.path().join("scrawl");
        for dir in [&state, &hex_root, &legacy_root] {
            fs::create_dir_all(dir).unwrap();
        }
        let hex_folder = hex_root.join("dup.hexannotation");
        fs::create_dir_all(&hex_folder).unwrap();
        fs::write(
            hex_folder.join("annotation.json"),
            json!({
                "formatVersion": 1,
                "annotation": {
                    "id": "duplicate",
                    "createdAtMs": 1_000,
                    "durationMs": 60_000,
                    "target": {"windowTitle": "Hex copy"},
                    "marks": [],
                    "keyframes": []
                }
            })
            .to_string(),
        )
        .unwrap();
        write_capture(&legacy_root, "Legacy copy", "duplicate", 2_000);

        let mut sources = RetainedNoteSources::default();
        let catalog = sources.build(
            &[],
            read_note_catalog_sources(&state, &[hex_root, legacy_root]),
        );
        assert_eq!(catalog.rows.len(), 1);
        let row = &catalog.rows[0];
        assert_eq!(row.id, "capture:duplicate");
        assert_eq!(row.title, "Legacy copy");
        assert_eq!(row.at.unwrap().timestamp_millis(), 2_000);
    }

    #[test]
    fn missing_capture_folder_is_harmless() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let missing = temp.path().join("does-not-exist");
        fs::create_dir_all(&state).unwrap();
        let mut sources = RetainedNoteSources::default();
        let catalog = sources.build(&[], read_note_catalog_sources(&state, &[missing]));
        assert!(catalog.rows.is_empty());
        assert!(!catalog.notebooks_unavailable);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn capture_change_triggers_refresh_with_native_watcher_active() {
        let temp = tempfile::tempdir().unwrap();
        let captures = temp.path().join("captures");
        fs::create_dir_all(&captures).unwrap();
        let roots = watch::Roots {
            state: temp.path().join("state"),
            meetings: temp.path().join("meetings"),
            peers: temp.path().join("peers"),
            captures: vec![captures.clone()],
        };
        for path in [
            roots.state.join("local/meeting-inputs"),
            roots.meetings.clone(),
            roots.peers.clone(),
        ] {
            fs::create_dir_all(path).unwrap();
        }
        let handle = start_worker(
            Arc::new(|| {}),
            Options {
                check_date: None,
                people: false,
                memory: false,
                check: false,
                relay_enabled: false,
            },
            || true,
            roots,
            WatcherSource::Native,
            || {},
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        while handle.metadata_scans() < 1 {
            assert!(Instant::now() < deadline, "initial worker scan timed out");
            std::thread::sleep(Duration::from_millis(5));
        }
        let before = handle.metadata_scans();
        write_capture(&captures, "Live", "cap-live", 1_000);
        let deadline = Instant::now() + Duration::from_secs(10);
        while handle.metadata_scans() <= before {
            assert!(
                Instant::now() < deadline,
                "capture change did not trigger a worker scan"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(handle.watcher_active());
    }

    #[test]
    fn capture_and_notebook_changes_invalidate_background_metadata() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let meetings = temp.path().join("meetings");
        let peers = temp.path().join("peers");
        let captures = temp.path().join("captures");
        for dir in [&state, &meetings, &peers, &captures] {
            fs::create_dir_all(dir).unwrap();
        }
        let meta =
            || background_metadata_in(&state, &meetings, &peers, std::slice::from_ref(&captures));

        let mut previous = meta();

        let cap_folder = write_capture(&captures, "First", "cap-1", 1_000);
        let current = meta();
        assert!(refresh_needed(
            false,
            current != previous,
            &Retry::default()
        ));
        previous = current;

        let cap_manifest = cap_folder.join("scrawl.json");
        fs::write(
            &cap_manifest,
            json!({
                "id": "cap-1",
                "createdAtMs": 1_000,
                "durationMs": 120_000,
                "target": {"windowTitle": "First updated"},
                "marks": [],
                "keyframes": []
            })
            .to_string(),
        )
        .unwrap();
        let current = meta();
        assert!(refresh_needed(
            false,
            current != previous,
            &Retry::default()
        ));
        previous = current;

        fs::remove_dir_all(&cap_folder).unwrap();
        let current = meta();
        assert!(refresh_needed(
            false,
            current != previous,
            &Retry::default()
        ));
        previous = current;

        let notebook_path = write_notebook(&state, "3000000000-1-1", "Guide");
        let current = meta();
        assert!(refresh_needed(
            false,
            current != previous,
            &Retry::default()
        ));
        previous = current;

        write_notebook(&state, "3000000000-1-1", "Guide updated with longer title");
        let current = meta();
        assert!(refresh_needed(
            false,
            current != previous,
            &Retry::default()
        ));
        previous = current;

        fs::remove_file(&notebook_path).unwrap();
        let current = meta();
        assert!(refresh_needed(
            false,
            current != previous,
            &Retry::default()
        ));
    }
}
