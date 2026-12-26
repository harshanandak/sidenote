//! The meeting page records ordered Hex parts. Pause stops a part without starting notes.
//! Only Generate notes or Update notes snapshots the parts and asks for notes. The live
//! reader and personal-note writer remain independent of the notes engine.
use super::{
    State, ask, hex, icons,
    kit::tokens::Space,
    meeting::{self, note_frame::NoteFrame},
    roles,
    theme::Palette,
    widgets::{
        dot, label, link, notice_bar, page_notices, quiet_button,
        state::{empty_state, error_state},
    },
};
use chrono::{DateTime, Local, TimeZone};
use rune::{El, ScrollSpec, TextEdit, Transition, Tx, col, el, memo::memo, row};
use rune_kit::{Kit, Spinner};
use rune_motion::tokens::pair;
use sidenote::core::live::{self as feed_io, LiveLine, Read};
use sidenote::core::{Meeting as CatalogMeeting, meeting_delete};
use std::{
    collections::{BTreeSet, HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant, SystemTime},
};

#[cfg(windows)]
pub(super) use recording_control::nub;

type Work = Box<dyn FnOnce() + Send>;

pub(super) const NO_ID_COPY: &str = "Recording saved. Its summary will appear in Notes.";
pub(super) struct NoteWriter {
    tx: mpsc::Sender<Work>,
    stopped: Arc<AtomicBool>,
}

struct WriterExit {
    stopped: Arc<AtomicBool>,
    wake: Option<super::Waker>,
}

impl Drop for WriterExit {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        if thread::panicking()
            && let Some(wake) = &self.wake
        {
            wake();
        }
    }
}

impl NoteWriter {
    fn new(wake: Option<super::Waker>) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel::<Work>();
        let stopped = Arc::new(AtomicBool::new(false));
        let exit = WriterExit {
            stopped: stopped.clone(),
            wake,
        };
        thread::Builder::new()
            .name("live-notes".into())
            .spawn(move || {
                let _exit = exit;
                for work in rx {
                    work();
                }
            })?;
        Ok(Self { tx, stopped })
    }

    fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }

    fn drain(&self, wait: Duration) -> bool {
        let (done, result) = mpsc::channel();
        self.tx
            .send(Box::new(move || {
                let _ = done.send(());
            }))
            .is_ok()
            && result.recv_timeout(wait).is_ok()
    }
}
type SaveResult = (String, Result<Option<PathBuf>, String>);

/// How long a start may take before the page gives up waiting for Hex to say it is recording.
pub(super) const START_WAIT: Duration = Duration::from_secs(25);
/// After this long without a new meeting, the page says the notes are slow.
const MAKING_SLOW: Duration = Duration::from_secs(10 * 60);
/// How often the new meeting's folder is checked for its quick title after Stop.
const TITLE_EVERY: Duration = Duration::from_secs(2);
/// How often the live transcript file is read while the page is visible.
const FEED_EVERY: Duration = Duration::from_millis(2500);
/// Notes are saved this long after the last key.
const SAVE_AFTER: Duration = Duration::from_secs(2);
// Give an in-flight write one autosave interval and a second for disk latency.
const CLOSE_WAIT: Duration = Duration::from_secs(3);
#[cfg(not(test))]
const CLOSE_RECOVERY_WAIT: Duration = Duration::from_secs(1);
#[cfg(test)]
thread_local! {
    static CLOSE_RECOVERY_TIMEOUT: std::cell::Cell<Option<Duration>> =
        const { std::cell::Cell::new(None) };
}

fn close_recovery_wait() -> Option<Duration> {
    #[cfg(test)]
    {
        CLOSE_RECOVERY_TIMEOUT.get()
    }
    #[cfg(not(test))]
    {
        Some(CLOSE_RECOVERY_WAIT)
    }
}
static NEXT_CLOSE_RECOVERY: AtomicU64 = AtomicU64::new(0);
const WRITER_STOPPED: &str = "Notes saving stopped. Copy your notes or try saving again.";
/// With no live file after this long, the panel says so instead of only "Listening".
const NO_FEED_AFTER: Duration = Duration::from_secs(45);
/// How long fresh transcript lines keep the recording status truthful after a status probe
/// misses. A transient miss must not override live evidence; only when neither status nor
/// evidence has been seen within this bound does the page admit it does not know.
pub(super) const LIVE_EVIDENCE_BOUND: Duration = Duration::from_secs(10);
/// Seconds elapsed in the synthetic recording scenes.
const SCENE_RECORDING_SECONDS: i64 = 754;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    /// Hex was asked to record and has not said so yet.
    Starting,
    Recording,
    Paused,
    /// Stopped; waiting for the pipeline to write the meeting.
    Making,
}

/// The total shown when a Hex duration was adopted for a part, and when.
/// `wall_ms` comes from `wall_now`, so render scenes keep their fixed clock,
/// while `at` is the `parts_checked` instant of the adopting sync, which lets
/// a later pause be compared against the adoption.
#[derive(Clone)]
pub(super) struct AdoptedDuration {
    part_id: String,
    wall_ms: i64,
    at: Instant,
    base_ms: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Transcript {
    Finishing,
    Interrupted,
    Ready,
}

impl Transcript {
    fn heading(self, slow: bool) -> &'static str {
        match self {
            Self::Finishing => "You can leave this page",
            Self::Interrupted => "Transcript waiting for the recorder",
            Self::Ready if slow => "The summary is taking a while",
            Self::Ready => "Writing the summary",
        }
    }

    fn detail(self) -> Option<&'static str> {
        match self {
            Self::Finishing => None,
            Self::Interrupted => Some(
                "The recorder was restarted. It will finish this transcript when it starts again.",
            ),
            Self::Ready => {
                Some("The summary opens here when it is ready. You can leave this page.")
            }
        }
    }
}

fn read_transcript_state(folder: &Path) -> Option<Transcript> {
    let raw = sidenote::core::file_reads::read(&folder.join("manifest.json"), 1024 * 1024).ok()?;
    let manifest: sidenote::core::Manifest = serde_json::from_slice(&raw).ok()?;
    match manifest.status.as_deref() {
        Some("recording" | "starting" | "transcribing") => Some(Transcript::Finishing),
        Some("interrupted") if folder.join("final.pending").is_file() => {
            Some(Transcript::Interrupted)
        }
        Some("complete") => Some(Transcript::Ready),
        _ => None,
    }
}

fn feed_summary_state(
    feed: &mut Feed,
    folder: &Path,
    root: &Path,
    off: bool,
    job: Option<&sidenote::core::notes::JobState>,
) -> bool {
    use sidenote::core::{notes, recording_guard};
    let transcript = read_transcript_state(folder);
    let skipped = (transcript == Some(Transcript::Ready))
        .then(|| folder.file_name()?.to_str())
        .flatten()
        .and_then(|id| notes::summary_skip(recording_guard::receipt(root, id), off, job));
    let changed = feed.transcript != transcript || feed.summary_skip != skipped;
    feed.transcript = transcript;
    feed.summary_skip = skipped;
    changed
}

fn making_transcript(s: &State) -> Transcript {
    s.live
        .as_ref()
        .and_then(|live| {
            live.feed
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .transcript
        })
        .unwrap_or_else(|| {
            if s.hex
                .status
                .as_ref()
                .and_then(|r| r.as_ref().ok())
                .is_some_and(|st| st.meeting_state == "transcribing")
            {
                Transcript::Finishing
            } else {
                Transcript::Ready
            }
        })
}

pub(super) fn summary_skip(s: &State) -> Option<sidenote::core::notes::SummarySkip> {
    s.live
        .as_ref()?
        .feed
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .summary_skip
}

pub(super) fn scene_making(s: &mut State, status: &str) {
    hex::scene(s, false);
    let mut live = Live::scene(Phase::Making, Some("Weekly planning"));
    live.feed.lock().unwrap_or_else(|e| e.into_inner()).hint = Some("1800000000000-1".into());
    live.feed
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .transcript = Some(match status {
        "transcribing" => Transcript::Finishing,
        "interrupted" => Transcript::Interrupted,
        _ => Transcript::Ready,
    });
    if status == "short" {
        live.feed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .summary_skip = sidenote::core::notes::summary_skip(
            sidenote::core::recording_guard::Eligibility::Short,
            false,
            None,
        );
    }
    if status == "slow" {
        live.stopped = Some(Instant::now() - Duration::from_secs(49 * 60));
    }
    s.ai_notes.settings = Some(sidenote::core::notes::NotesSettings {
        engine: "scripts".into(),
        ..Default::default()
    });
    if let Some(meeting) = s.meetings.iter_mut().find(|m| m.device.is_none()) {
        meeting.summary_raw.clear();
        live.folder = Some(meeting.folder.clone());
    }
    s.live = Some(live);
    s.live_open = true;
    s.live_notes = TextEdit::new("Check the launch date with the team.");
}

/// Where the feed's meeting folder came from. A time-inferred folder must go once Hex
/// confirms explicit ids; an explicit one stays.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum FolderSource {
    #[default]
    Inferred,
    Explicit,
}

/// Word, speaker and minute counts for the transcript intro line.
type TranscriptStats = (usize, usize, Option<u64>);

/// What the reader thread knows about the live transcript. The page reads it; only the thread
/// (and the page's recording hints) writes it.
#[derive(Default)]
pub struct Feed {
    /// The id Hex reports for the running recording, when it reports one.
    hint: Option<String>,
    /// The start inferred from Hex's status, never the page's local startup time.
    start_ms: Option<i64>,
    /// Capable pins resolve only by explicit id and never infer from time.
    explicit_only: bool,
    /// The meeting folder, once found.
    folder: Option<PathBuf>,
    /// Whether `folder` was resolved by explicit id or by the time window.
    folder_source: FolderSource,
    pub lines: Vec<LiveLine>,
    /// A plain sentence when the file could not be read.
    pub error: Option<String>,
    /// Words seen so far, and when that number last grew. The voice bars follow this.
    words: usize,
    last_words: Option<Instant>,
    stamp: Option<feed_io::Stamp>,
    /// Counts every change, so the page knows to draw again.
    version: u64,
    /// Memoised transcript stats keyed by `(recording id, feed version)`.
    stats_key: Option<(u64, u64)>,
    /// The memoised stats for `stats_key`.
    stats_value: Option<TranscriptStats>,
    summary_skip: Option<sidenote::core::notes::SummarySkip>,
    notes_problem: Option<&'static str>,
    transcript: Option<Transcript>,
}

/// Where the notes stand, for the quiet line beside the heading.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Saving {
    /// Nothing typed, or nothing new since the last save.
    Quiet,
    Pending,
    Saved,
    Failed(String),
}

static NEXT_RECORDING_ID: AtomicU64 = AtomicU64::new(1);

pub struct Live {
    pub(super) session: Option<sidenote::core::meeting_parts::Meeting>,
    highlights: recording_control::highlights::Known,
    // Set only by Hex's accepted Stop reply for this live session.
    pub(super) generate_after_pause: bool,
    pause_save_pending: bool,
    notes_visible_at_external_stop: bool,
    notes_focus_within: bool,
    ask_focus_within: bool,
    notes_request: std::sync::Weak<()>,
    recovering_part: bool,
    recovery_in_flight: bool,
    audio_recovered_part: Option<String>,
    parts_checked: Option<Instant>,
    progress: parts::ProgressWriter,
    transcript_work: parts::TranscriptWork,
    adopted_duration: Option<AdoptedDuration>,
    // Session-local recording identity; never included in timing records.
    pub(super) recording_id: u64,
    pub(super) notes_response_time: u64,
    pub phase: Phase,
    /// The meetings that existed when this one began, so the new one can be told apart.
    known: HashSet<String>,
    source_lost: bool,
    source_seen: bool,
    pub(super) began: Instant,
    stopped: Option<Instant>,
    /// When the meeting began, for the heading. `exact` is false until Hex gives the real start.
    wall_start: DateTime<Local>,
    exact: bool,
    /// The quick title, once its file exists. The title thread fills it in after Stop.
    quick_title: Arc<Mutex<Option<String>>>,
    /// Ends the scanning threads when the page lets go of this meeting.
    cancel: Arc<AtomicBool>,
    /// The live transcript, filled by the reader thread. `watching` tells that thread whether
    /// anyone can see the result: it reads only while the page is shown.
    pub feed: Arc<Mutex<Feed>>,
    watching: Arc<AtomicBool>,
    shown_version: u64,
    transcript_body: Option<TranscriptBody>,
    transcript_error: Option<String>,
    /// The live page's Your notes | Transcript switch. Saved meetings use their own tab,
    /// so leaving the live page never confuses the saved page's selected tab.
    pub tab: LiveTab,
    /// The meeting folder the notes are saved into, once Hex has made it.
    folder: Option<PathBuf>,
    /// The time-inferred feed folder last copied into `folder`. Other writers replace
    /// `folder` freely; it counts as inferred only while it still equals this.
    inferred_folder: Option<PathBuf>,
    notes_loaded: bool,
    /// The editor's text at the last look, and the text on disk. They differ while typing.
    seen: String,
    saved: String,
    save_unconfirmed: bool,
    recovered: Option<String>,
    edited_at: Option<Instant>,
    pub saving: Saving,
    timer_armed: Arc<AtomicBool>,
    /// A render scene: nothing is read, and the bars hold still.
    scene: bool,
    /// The fixed wall clock for a render scene.
    scene_now: Option<DateTime<Local>>,
    pub close_failed: bool,
    pub(super) start_failed: bool,
    retirement_error: Option<i64>,
    /// Why the last Generate press on this page was refused.
    generate_refused: Option<&'static str>,
    saves: Arc<Mutex<Vec<SaveResult>>>,
    late_recovery: Arc<Mutex<Option<String>>>,
    queued: VecDeque<String>,
}

impl Drop for Live {
    fn drop(&mut self) {
        super::response_time::superseded(std::mem::take(&mut self.notes_response_time));
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Live {
    #[cfg(test)]
    pub(super) fn watching_transcript(&self) -> bool {
        self.watching.load(Ordering::Relaxed)
    }

    pub(super) fn pause_feed(&self) {
        let mut feed = self.feed.lock().unwrap_or_else(|e| e.into_inner());
        self.watching.store(false, Ordering::Relaxed);
        feed.version += 1;
    }

    /// Whether the current part shows live evidence: transcript lines arriving within
    /// [`LIVE_EVIDENCE_BOUND`]. Render scenes fake their feed, so they never count.
    pub(in crate::ui) fn transcript_evidence_recent(&self) -> bool {
        if self.scene {
            return false;
        }
        let feed = self.feed.lock().unwrap_or_else(|e| e.into_inner());
        let Some(at) = feed.last_words.filter(|_| !feed.lines.is_empty()) else {
            return false;
        };
        if at.elapsed() > LIVE_EVIDENCE_BOUND {
            return false;
        }
        // Words stamped before the current part began belong to an earlier part.
        match self.session.as_ref().and_then(|m| m.parts.last()) {
            Some(part) if part.started_ms > 0 => {
                let since_start = chrono::Local::now()
                    .timestamp_millis()
                    .saturating_sub(part.started_ms)
                    .max(0) as u64;
                at.elapsed() <= Duration::from_millis(since_start)
            }
            _ => at.elapsed() <= self.began.elapsed(),
        }
    }

    /// Shown total for `part_id` at `now_wall_ms` from its adopted duration, if any.
    /// The interval after adoption is excluded when a pause began after the
    /// adoption: `stopped` marks the pause and `began` its resume, which
    /// `meeting_resume` resets, so a resumed part never counts the gap.
    pub(super) fn adopted_elapsed_ms(&self, part_id: &str, now_wall_ms: i64) -> Option<u64> {
        let adopted = self
            .adopted_duration
            .as_ref()
            .filter(|adopted| adopted.part_id == part_id)?;
        let mut running_ms = now_wall_ms.saturating_sub(adopted.wall_ms).max(0) as u64;
        if let Some(stopped) = self.stopped
            && stopped >= adopted.at
            && self.began > stopped
        {
            let gap_ms = u64::try_from(self.began.saturating_duration_since(stopped).as_millis())
                .unwrap_or(u64::MAX);
            running_ms = running_ms.saturating_sub(gap_ms);
        }
        Some(adopted.base_ms.saturating_add(running_ms))
    }

    /// Anchors the part's shown total at an adopted Hex duration. For the same
    /// part the base never drops below what was already shown, so a later
    /// smaller observation cannot move the clock backwards.
    pub(super) fn adopt_duration(
        &mut self,
        part_id: &str,
        total_ms: u64,
        wall_ms: i64,
        at: Instant,
    ) {
        let base_ms = self
            .adopted_elapsed_ms(part_id, wall_ms)
            .map_or(total_ms, |shown| shown.max(total_ms));
        self.adopted_duration = Some(AdoptedDuration {
            part_id: part_id.to_owned(),
            wall_ms,
            at,
            base_ms,
        });
    }

    pub(super) fn take_notes_timing(&mut self, recording: u64) -> u64 {
        if self.recording_id == recording {
            std::mem::take(&mut self.notes_response_time)
        } else {
            0
        }
    }

    fn can_close(&self, text: &str) -> bool {
        self.queued.is_empty()
            && ((!self.save_unconfirmed && text == self.saved)
                || self.recovered.as_deref() == Some(text))
    }

    fn recover_on_close(
        &mut self,
        root: &Path,
        text: &str,
        wake: Option<super::Waker>,
        write_recovery: impl FnOnce(&str, &Path) -> bool + Send + 'static,
    ) -> bool {
        // An older save can still overwrite or remove its own recovery file.
        let path = root.join("unsaved-notes").join(format!(
            "{}-close-{}-{}.md",
            self.wall_start.timestamp_millis(),
            std::process::id(),
            NEXT_CLOSE_RECOVERY.fetch_add(1, Ordering::Relaxed),
        ));
        let (done, result) = mpsc::channel();
        let draft = text.to_owned();
        let late_recovery = self.late_recovery.clone();
        let spawned = thread::Builder::new()
            .name("live-notes-recovery".into())
            .spawn(move || {
                let ok = write_recovery(&draft, &path);
                if ok {
                    *late_recovery.lock().unwrap_or_else(|e| e.into_inner()) = Some(draft);
                }
                if done.send(ok).is_err()
                    && ok
                    && let Some(wake) = wake
                {
                    wake();
                }
            })
            .is_ok();
        let mut recovered = spawned
            && match close_recovery_wait() {
                Some(limit) => matches!(result.recv_timeout(limit), Ok(true)),
                None => matches!(result.recv(), Ok(true)),
            };
        drop(result);
        if !recovered && spawned {
            recovered = self
                .late_recovery
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_deref()
                == Some(text);
        }
        if recovered {
            *self.late_recovery.lock().unwrap_or_else(|e| e.into_inner()) = None;
            self.recovered = Some(text.to_owned());
        }
        recovered
    }

    fn needs_save(&self, text: &str) -> bool {
        self.save_unconfirmed
            || text != self.saved
            || self.queued.back().is_some_and(|queued| queued != text)
    }

    fn new(phase: Phase, known: HashSet<String>) -> Self {
        Self {
            recording_id: NEXT_RECORDING_ID.fetch_add(1, Ordering::Relaxed),
            notes_response_time: 0,
            phase,
            known,
            source_lost: false,
            source_seen: false,
            began: Instant::now(),
            session: None,
            highlights: Default::default(),
            generate_after_pause: false,
            pause_save_pending: false,
            notes_visible_at_external_stop: false,
            notes_focus_within: false,
            ask_focus_within: false,
            notes_request: Default::default(),
            recovering_part: false,
            recovery_in_flight: false,
            audio_recovered_part: None,
            parts_checked: None,
            progress: Default::default(),
            transcript_work: Default::default(),
            adopted_duration: None,
            stopped: (phase == Phase::Making).then(Instant::now),
            wall_start: Local::now(),
            exact: false,
            quick_title: Arc::new(Mutex::new(None)),
            cancel: Arc::new(AtomicBool::new(false)),
            feed: Arc::new(Mutex::new(Feed::default())),
            watching: Arc::new(AtomicBool::new(false)),
            shown_version: 0,
            transcript_body: None,
            transcript_error: None,
            tab: LiveTab::Notes,
            folder: None,
            inferred_folder: None,
            notes_loaded: false,
            seen: String::new(),
            saved: String::new(),
            save_unconfirmed: false,
            recovered: None,
            edited_at: None,
            saving: Saving::Quiet,
            timer_armed: Arc::new(AtomicBool::new(false)),
            scene: false,
            scene_now: None,
            close_failed: false,
            start_failed: false,
            retirement_error: None,
            generate_refused: None,
            saves: Arc::new(Mutex::new(Vec::new())),
            late_recovery: Arc::new(Mutex::new(None)),
            queued: VecDeque::new(),
        }
    }

    /// A stand-in for a render scene: no thread, and nothing waits on Hex. The start time is
    /// fixed so a render does not change with the clock, and `title` is the quick title if the
    /// scene has one.
    pub fn scene(phase: Phase, title: Option<&str>) -> Self {
        let mut live = Self::new(phase, HashSet::new());
        live.wall_start = Local
            .with_ymd_and_hms(2026, 11, 8, 14, 30, 0)
            .earliest()
            .unwrap_or_else(|| {
                chrono::Utc
                    .with_ymd_and_hms(2026, 11, 8, 14, 30, 0)
                    .single()
                    .expect("the UTC scene start is always unambiguous")
                    .with_timezone(&Local)
            });
        live.scene_now = Some(live.wall_start + chrono::Duration::seconds(SCENE_RECORDING_SECONDS));
        live.exact = true;
        live.scene = true;
        *live.quick_title.lock().unwrap_or_else(|e| e.into_inner()) = title.map(str::to_string);
        live
    }

    fn wall_now(&self) -> DateTime<Local> {
        self.scene_now.unwrap_or_else(Local::now)
    }

    /// The fixed scene clock as a `SystemTime`, or `None` outside a render scene.
    pub(in crate::ui) fn scene_system_now(&self) -> Option<SystemTime> {
        self.scene.then(|| SystemTime::from(self.wall_now()))
    }

    fn meeting_id(&self) -> Option<String> {
        if let Some(folder) = &self.folder {
            return Some(folder.file_name()?.to_string_lossy().into_owned());
        }
        let feed = self.feed.lock().unwrap_or_else(|e| e.into_inner());
        feed.hint.clone().or_else(|| {
            let folder = feed.folder.as_deref()?;
            Some(folder.file_name()?.to_string_lossy().into_owned())
        })
    }
    fn matches_meeting(&self, meeting: &sidenote::core::Meeting) -> bool {
        meeting.device.is_none() && self.meeting_id().is_some_and(|id| meeting.id == id)
    }

    pub(super) fn matches_delete_id(&self, id: &str) -> bool {
        self.session.as_ref().is_some_and(|session| {
            session.id == id || session.parts.iter().any(|part| part.id == id)
        }) || !self.known.contains(id) && self.meeting_id().as_deref() == Some(id)
    }

    #[cfg(test)]
    pub(in crate::ui) fn with_session(session: sidenote::core::meeting_parts::Meeting) -> Self {
        let mut live = Self::new(Phase::Recording, HashSet::new());
        live.session = Some(session);
        live
    }

    pub fn scene_pending(mut self, id: &str) -> Self {
        self.folder = Some(PathBuf::from(id));
        self
    }

    fn folder_is_inferred(&self) -> bool {
        self.folder.is_some() && self.folder == self.inferred_folder
    }

    /// A scene with the given transcript lines shown. `lines` are `(seconds, you, text)`.
    pub fn scene_feed(self, lines: &[(u64, bool, &str)]) -> Self {
        {
            let mut feed = self.feed.lock().unwrap_or_else(|e| e.into_inner());
            feed.lines = lines
                .iter()
                .map(|(seconds, you, text)| LiveLine {
                    seconds: *seconds,
                    subsec_ms: None,
                    you: *you,
                    speaker: None,
                    text: (*text).to_string(),
                })
                .collect();
            feed.words = feed.lines.iter().map(|l| l.text.split(' ').count()).sum();
            feed.last_words = (!lines.is_empty()).then(Instant::now);
        }
        self
    }

    /// "Meeting at 14:30": the heading until the meeting has a real title.
    fn heading(&self) -> String {
        format!("Meeting at {}", self.wall_start.format("%H:%M"))
    }

    pub(super) fn quick_title(&self) -> Option<String> {
        self.quick_title
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    #[cfg(test)]
    pub(in crate::ui) fn test_set_quick_title(&self, title: &str) {
        *self.quick_title.lock().unwrap_or_else(|e| e.into_inner()) = Some(title.into());
    }

    #[cfg(test)]
    pub(in crate::ui) fn is_exact(&self) -> bool {
        self.exact
    }
}

impl State {
    #[cfg(test)]
    pub(super) fn capture_live_work(&mut self) -> mpsc::Receiver<Work> {
        let (tx, rx) = mpsc::channel();
        self.live_writer = Some(NoteWriter {
            tx,
            stopped: Arc::new(AtomicBool::new(false)),
        });
        rx
    }

    pub(super) fn live_work(&mut self, work: impl FnOnce() + Send + 'static) -> bool {
        if self.live_writer.is_none() {
            self.live_writer = NoteWriter::new(self.waker.clone()).ok();
        }
        self.live_writer
            .as_ref()
            .is_some_and(|writer| writer.tx.send(Box::new(work)).is_ok())
    }

    fn live_saved(&mut self) -> bool {
        let stopped = self.live_writer.as_ref().is_some_and(NoteWriter::stopped);
        if stopped {
            self.live_writer = None;
        }
        let Some(live) = self.live.as_mut() else {
            return false;
        };
        let results = std::mem::take(&mut *live.saves.lock().unwrap_or_else(|e| e.into_inner()));
        let mut changed = !results.is_empty();
        if let Some(draft) = live
            .late_recovery
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            && live.saved != draft
            && live.recovered.as_deref() != Some(self.live_notes.text.as_str())
        {
            live.recovered = Some(draft);
            if matches!(live.saving, Saving::Failed(_)) {
                live.saving = Saving::Failed(
                    "Notes are in a recovery copy. Trying the meeting folder again.".into(),
                );
            }
            changed = true;
        }
        for (text, result) in results {
            let _ = live.queued.pop_front();
            match result {
                Ok(Some(folder)) => {
                    live.recovered = None;
                    live.folder = Some(folder);
                    live.saved = text;
                    live.save_unconfirmed = false;
                    if self.live_notes.text == live.saved {
                        live.edited_at = None;
                        live.saving = Saving::Saved;
                    }
                }
                Ok(None) => {
                    live.recovered = Some(text);
                    live.edited_at = Some(Instant::now());
                    live.saving = Saving::Failed(
                        "Notes are in a recovery copy. Trying the meeting folder again.".into(),
                    );
                }
                Err(error) => {
                    live.edited_at = Some(Instant::now());
                    live.saving = Saving::Failed(error);
                }
            }
        }
        if stopped {
            live.save_unconfirmed |= !live.queued.is_empty();
            live.queued.clear();
            live.edited_at = Some(Instant::now());
            live.saving = Saving::Failed(WRITER_STOPPED.into());
            changed = true;
        }
        if live.close_failed && live.can_close(&self.live_notes.text) {
            live.close_failed = false;
            changed = true;
        }
        changed
    }

    pub fn live_close(&mut self) -> bool {
        self.live_close_after(CLOSE_WAIT)
    }

    fn live_close_after(&mut self, wait: Duration) -> bool {
        self.live_close_after_with(wait, write_recovery)
    }

    /// Saves the typed notes and waits up to `wait` for the write to finish.
    fn live_flush_and_wait(&mut self, wait: Duration) {
        if self
            .live_writer
            .as_ref()
            .is_none_or(|writer| !writer.stopped())
        {
            self.live_flush();
        }
        let drained = self
            .live_writer
            .as_ref()
            .is_none_or(|writer| writer.drain(wait));
        self.live_saved();
        if drained {
            self.live_writer = None;
        }
    }

    fn live_close_after_with(
        &mut self,
        wait: Duration,
        write_recovery: impl FnOnce(&str, &Path) -> bool + Send + 'static,
    ) -> bool {
        let safe = self.live_try_close(wait, write_recovery);
        if !safe {
            self.go_home();
            self.live_open = true;
        }
        safe
    }

    /// Like [`Self::live_close`], but notes that could not be saved are not
    /// brought on screen.
    fn live_try_close(
        &mut self,
        wait: Duration,
        write_recovery: impl FnOnce(&str, &Path) -> bool + Send + 'static,
    ) -> bool {
        self.finish_progress();
        self.live_flush_and_wait(wait);
        let wake = self.waker.clone();
        let safe = self.live.as_mut().is_none_or(|live| {
            let text = &self.live_notes.text;
            let safe = live.can_close(text)
                || live.recover_on_close(&self.store.root, text, wake, write_recovery);
            live.close_failed = !safe;
            if !safe {
                live.saving = Saving::Failed("Could not save the latest notes.".into());
            }
            safe
        });
        // Pending-part cleanup takes the same write lock a stalled save may hold.
        if safe && self.live_writer.is_none() {
            self.parts_drop_unstarted(true);
        }
        safe
    }

    pub(super) fn live_install_blocker(&self) -> Option<&'static str> {
        let live = self.live.as_ref()?;
        if !live.start_failed && (live.phase == Phase::Starting || self.pending_recording_start()) {
            Some("Waiting for the built-in recorder to start recording.")
        } else if !live.can_close(&self.live_notes.text) {
            Some("Save your meeting notes before installing.")
        } else {
            None
        }
    }

    pub(super) fn live_delete_refusal(
        &self,
        meeting: &sidenote::core::Meeting,
    ) -> Option<sidenote::core::meeting_delete::Eligibility> {
        use sidenote::core::meeting_delete::Eligibility;
        if meeting.device.is_some() {
            return Some(Eligibility::Peer);
        }
        if self.hex_start_unresolved(Some(&meeting.id)) {
            return Some(Eligibility::Recording);
        }
        if let Some(live) = &self.live {
            if live.phase == Phase::Starting
                && !live.start_failed
                && (live.session.is_none() || live.matches_delete_id(&meeting.id))
            {
                return Some(Eligibility::Recording);
            }
            if live.matches_delete_id(&meeting.id) {
                if live.phase == Phase::Paused && live.session.is_some() {
                    if self.hex_record_busy() || self.pending_recording_start() {
                        return Some(Eligibility::Recording);
                    }
                    return live.pause_save_pending.then_some(Eligibility::Processing);
                }
                if live.needs_save(&self.live_notes.text)
                    || !live.queued.is_empty()
                    || matches!(live.saving, Saving::Pending | Saving::Failed(_))
                    || live.close_failed
                    || live.recovered.is_some()
                {
                    return Some(Eligibility::UnsavedNotes);
                }
                if live.phase == Phase::Making {
                    if let Some(refusal) = self.making_delete_running(&meeting.id) {
                        return Some(refusal);
                    }
                } else {
                    return Some(match live.phase {
                        Phase::Starting | Phase::Recording => Eligibility::Recording,
                        Phase::Paused => Eligibility::Paused,
                        Phase::Making => Eligibility::Processing,
                    });
                }
            }
        }
        matches!(
            read_transcript_state(&meeting.folder),
            Some(Transcript::Finishing | Transcript::Interrupted)
        )
        .then_some(Eligibility::Processing)
    }

    /// Why a Making kept page still has work for this meeting, if it does.
    fn making_delete_running(
        &self,
        _id: &str,
    ) -> Option<sidenote::core::meeting_delete::Eligibility> {
        use sidenote::core::meeting_delete::Eligibility;
        if self.hex_record_busy() || self.pending_recording_start() {
            return Some(Eligibility::Recording);
        }
        let live = self.live.as_ref()?;
        if live.pause_save_pending {
            return Some(Eligibility::Processing);
        }
        None
    }

    pub(super) fn paused_delete_id(&self) -> Option<&str> {
        let live = self.live.as_ref()?;
        let id = live.session.as_ref()?.id.as_str();
        if live.phase == Phase::Paused {
            return Some(id);
        }
        if live.phase != Phase::Making {
            return None;
        }
        self.making_delete_running(id).is_none().then_some(id)
    }

    pub(super) fn flush_paused_notes_for_delete(&mut self, id: &str) -> bool {
        if !self.live.as_ref().is_some_and(|live| {
            live.phase == Phase::Paused && live.session.is_some() && live.matches_delete_id(id)
        }) {
            return true;
        }
        self.live_saved();
        self.live_flush();
        let live = self.live.as_ref().unwrap();
        let drained = live.queued.is_empty()
            || self
                .live_writer
                .as_ref()
                .is_some_and(|w| w.drain(CLOSE_WAIT));
        self.live_saved();
        let live = self.live.as_ref().unwrap();
        drained && live.queued.is_empty() && !live.needs_save(&self.live_notes.text)
    }

    pub(super) fn clear_deleted_live(&mut self, ids: &BTreeSet<String>) {
        self.pending_notes_submissions
            .retain(|id, _| !ids.contains(id));
        self.deferred_notes_failures
            .retain(|id, _| !ids.contains(id));
        self.hex.summary_refusal.take_if(|(id, _)| ids.contains(id));
        self.hex.notes_error.retain(|id, _| !ids.contains(id));
        self.live_ready.take_if(|id| ids.contains(id));
        if self
            .live
            .as_ref()
            .is_some_and(|live| ids.iter().any(|id| live.matches_delete_id(id)))
        {
            self.live = None;
            self.live_open = false;
            self.live_notes = TextEdit::default();
        }
    }

    fn live_delete_running(&self) -> bool {
        self.deleting_meeting()
            .zip(self.live.as_ref())
            .is_some_and(|(id, live)| live.matches_delete_id(id))
    }

    fn recording_is_deleted(&self) -> bool {
        hex::recording_id(self).is_some_and(|id| {
            !meeting_delete::suppressed_ids(&self.store.root).is_ok_and(|ids| !ids.contains(&id))
        })
    }

    pub fn on_live(&self) -> bool {
        self.live_open
            && self.live.is_some()
            && self.view.is_base()
            && self.selected.is_none()
            && !self.check_open
            && !self.memory_open
            && !self.hex_open
    }

    fn known_ids(&self) -> HashSet<String> {
        self.meetings
            .iter()
            .filter(|m| m.has_summary())
            .map(|m| m.id.clone())
            .collect()
    }

    /// Starts a live page with empty notes and, while a recording runs, the reader thread.
    fn live_begin(&mut self, phase: Phase, known: HashSet<String>) -> bool {
        let closed = self.live_close();
        if closed {
            self.live_replace(phase, known);
        }
        closed
    }

    /// Puts a new live meeting in place of the last one, which was closed.
    fn live_replace(&mut self, phase: Phase, known: HashSet<String>) {
        let live = Live::new(phase, known);
        self.live_notes = TextEdit::new("");
        if let Some(waker) = self.waker.clone() {
            let (feed, cancel, watching) = (
                live.feed.clone(),
                live.cancel.clone(),
                live.watching.clone(),
            );
            let _ = thread::Builder::new()
                .name("live-feed".into())
                .spawn(move || feed_loop(&feed, &cancel, &watching, &waker, feed_io::read_rolling));
        }
        self.live = Some(live);
    }

    #[cfg(test)]
    pub(in crate::ui) fn test_pending_start(&mut self) -> (u64, String) {
        assert!(self.live_begin(Phase::Starting, self.known_ids()));
        let root = sidenote::core::state_dir();
        let meeting = sidenote::core::meeting_parts::Meeting::pending(
            &root,
            chrono::Utc::now().timestamp_millis(),
        )
        .expect("pending start meeting");
        let id = meeting.id.clone();
        let live = self.live.as_mut().expect("pending start live page");
        live.folder = Some(sidenote::core::meeting_parts::inputs(&root).join(&id));
        let recording = live.recording_id;
        live.session = Some(meeting);
        self.live_open = true;
        (recording, id)
    }

    /// The New meeting button: start a recording and show the live page.
    pub fn new_meeting(&mut self) {
        self.start_meeting(true);
    }

    /// Starts a recording like New meeting. Without `show`, the open page and
    /// everything typed there stay as they are.
    pub(super) fn start_meeting(&mut self, show: bool) {
        if !self.updates.applying && self.hex.connection.begin_action() {
            self.start_meeting_continue(show);
        }
    }

    /// The error-bar Retry: record into the open failed note, or start a new meeting if none is open.
    pub(super) fn retry_failed_start(&mut self) {
        if !self.updates.applying && self.hex.connection.begin_action() {
            self.retry_failed_start_continue();
        }
    }

    fn retry_flush_notes(&mut self) -> bool {
        let needs_flush = self.live.as_ref().is_some_and(|live| {
            live.needs_save(&self.live_notes.text) || matches!(live.saving, Saving::Failed(_))
        });
        if !needs_flush {
            return true;
        }
        self.live_flush_and_wait(CLOSE_WAIT);
        let Some(live) = self.live.as_mut() else {
            return true;
        };
        let text = &self.live_notes.text;
        let saved = !live.needs_save(text)
            && live.queued.is_empty()
            && !matches!(live.saving, Saving::Failed(_));
        if !saved && !matches!(live.saving, Saving::Failed(_)) {
            live.saving = Saving::Failed("Could not save the latest notes.".into());
        }
        saved
    }

    fn retry_failed_start_continue(&mut self) {
        let has_failed_note = self
            .live
            .as_ref()
            .is_some_and(|live| live.start_failed && live.session.is_some());
        if !has_failed_note {
            self.new_meeting_continue();
            return;
        }
        if self.pending_recording_start() {
            self.hex.connection.finish_action();
            self.open_live();
            return;
        }
        if self.hex_start_refused() {
            self.hex.connection.finish_action();
            return;
        }
        if !self.generate_paused_before_new() {
            self.hex.connection.finish_action();
            return;
        }
        if hex::start_blocked(self).is_some() {
            self.hex.connection.finish_action();
            return;
        }
        if !self.retry_flush_notes() {
            self.hex.connection.finish_action();
            return;
        }
        let root = sidenote::core::state_dir();
        let Some(live) = self.live.as_mut() else {
            self.hex.connection.finish_action();
            return;
        };
        let Some(m) = live.session.as_mut() else {
            self.hex.connection.finish_action();
            return;
        };
        if m.pending_start_ms.is_some() {
            self.hex.connection.finish_action();
            return;
        }
        m.pending_start_ms = Some(chrono::Utc::now().timestamp_millis());
        m.pending_start_id = None;
        if m.save(&root).is_err() {
            m.pending_start_ms = None;
            self.hex.error = Some("Could not save meeting before recording.");
            self.hex.connection.finish_action();
            return;
        }
        live.recording_id = NEXT_RECORDING_ID.fetch_add(1, Ordering::Relaxed);
        live.start_failed = false;
        live.phase = Phase::Starting;
        live.began = Instant::now();
        live.adopted_duration = None;
        self.go_home();
        self.live_open = true;
        self.probe_annotation_recording();
        self.hex_record_start();
        self.nav_done();
    }
    pub(in crate::ui) fn paused_live_id(s: &State) -> Option<String> {
        s.live
            .as_ref()
            .and_then(|live| live.session.as_ref())
            .map(|session| session.id.clone())
            .filter(|id| {
                meeting_state::derive(s, Some(id)).state == meeting_state::MeetingState::Paused
                    && !s.hex_has_finishing(id)
            })
    }

    /// A paused meeting must not be left behind or end silently when another one starts:
    /// it gets its notes first, through the same path as its Generate notes button.
    /// Returns whether the new meeting may start now.
    fn generate_paused_before_new(&mut self) -> bool {
        let Some(id) = Self::paused_live_id(self) else {
            return true;
        };
        let held = self.native_recording_active() || self.hex_recording();
        self.meeting_generate_for(&id);
        if held {
            self.hex.new_meeting_after_generate = self.hex_stop_pending();
            return false;
        }
        self.pending_notes_submissions.contains_key(&id)
    }

    pub(super) fn new_meeting_continue(&mut self) {
        self.start_meeting_continue(true);
    }

    fn start_meeting_continue(&mut self, show: bool) {
        if self.pending_recording_start() {
            self.hex.connection.finish_action();
            if show {
                self.open_live();
            }
            return;
        }
        if self.hex_start_refused() {
            self.hex.connection.finish_action();
            return;
        }
        if !self.generate_paused_before_new() {
            self.hex.connection.finish_action();
            return;
        }
        if hex::start_blocked(self).is_some() {
            self.hex.connection.finish_action();
            return;
        }
        let (known, live_open) = (self.known_ids(), self.live_open);
        let closed = if show {
            self.live_close()
        } else {
            self.live_try_close(CLOSE_WAIT, write_recovery)
        };
        if !closed {
            self.hex.error = Some("Save these notes before starting another meeting.");
            self.hex.connection.finish_action();
            return;
        }
        self.live_replace(Phase::Starting, known);
        if show {
            self.go_home();
        }
        self.live_open = show || live_open;
        self.probe_annotation_recording();
        match sidenote::core::meeting_parts::Meeting::pending(
            &sidenote::core::state_dir(),
            chrono::Utc::now().timestamp_millis(),
        ) {
            Ok(m) => {
                if let Some(live) = &mut self.live {
                    live.folder = Some(
                        sidenote::core::meeting_parts::inputs(&sidenote::core::state_dir())
                            .join(&m.id),
                    );
                    live.session = Some(m);
                }
            }
            Err(_) => {
                self.hex_retire_start("Could not save meeting before recording.");
                self.hex.connection.finish_action();
                return;
            }
        }
        self.hex_record_start();
        if show {
            self.nav_done();
        }
    }

    /// Back to the live page: from the top-right pill, or the sidebar's status line.
    pub fn open_live(&mut self) {
        if self.live.is_none() {
            if !self.hex_can_adopt_live() || self.recording_is_deleted() {
                return;
            }
            self.live_begin(Phase::Recording, self.known_ids());
            self.live_sync_start();
        }
        self.go_home();
        self.live_open = true;
        self.probe_annotation_recording();
        self.nav_done();
    }

    /// Takes the heading's start time from the running recording, until Hex gives the real one.
    fn live_sync_start(&mut self) {
        let start = hex::recording_start(self);
        if let (Some(live), Some((at, exact))) = (self.live.as_mut(), start)
            && !live.exact
            && live.phase != Phase::Making
        {
            live.wall_start = at;
            live.exact = exact;
        }
    }

    /// The sidebar's Hex line: the live page while recording, else the Hex settings.
    pub fn hex_line_press(&mut self) {
        if self.hex_recording() {
            self.open_live();
        } else {
            self.open_hex();
            self.nav_done();
        }
    }

    /// Leaves the live page for the meetings list, keeping a recording going.
    pub fn leave_live(&mut self) {
        if self.live_close() {
            self.go_meetings();
        }
    }

    /// Ends a wait that has no source identity without claiming any meeting.
    pub fn finish_no_id_wait(&mut self) {
        if self.live_close() {
            self.live = None;
            self.live_open = false;
            self.go_meetings();
        }
    }

    pub(super) fn start_confirmation_left(&self) -> Option<Duration> {
        self.start_confirmation_left_at(Instant::now())
    }

    pub(super) fn start_confirmation_left_at(&self, at: Instant) -> Option<Duration> {
        let live = self.live.as_ref()?;
        if live.scene
            || live.start_failed
            || live.close_failed
            || live.source_lost
            || live.retirement_error.is_some()
            || self.hex_confirmed_recording()
            || self.native_confirmed_recording()
        {
            return None;
        }
        let pending = live
            .session
            .as_ref()
            .and_then(|meeting| meeting.pending_start_ms)
            .map(|start| {
                let age = chrono::Utc::now().timestamp_millis().saturating_sub(start);
                Duration::from_millis(age.max(0) as u64).saturating_sub(at.elapsed())
            });
        let starting = (live.phase == Phase::Starting || pending.is_some())
            .then(|| at.saturating_duration_since(live.began));
        let elapsed = starting.into_iter().chain(pending).max()?;
        Some(START_WAIT.saturating_sub(elapsed))
    }

    /// Called after each Hex sample and each scan: moves the page along its three phases.
    pub fn live_sync(&mut self) {
        if self.hex.new_meeting_after_generate
            && !self.hex_stop_pending()
            && !self.hex_record_busy()
            && !self.native_recording_active()
        {
            self.hex.new_meeting_after_generate = false;
            self.new_meeting();
        }
        if self.hex_expire_start()
            || self.hex_stop_pending()
            || self.live_delete_running()
            || self.recording_is_deleted()
        {
            return;
        }
        if matches!(self.live.as_ref(), Some(live) if live.close_failed || live.source_lost) {
            return;
        }
        super::recording_end::close_lost_parts(self);
        self.parts_sync();
        if self.live.is_none() && !self.hex.parts_restore_checked {
            return;
        }
        let recording = self.hex_recording() || self.native_recording_active();
        let confirmed = self.hex_confirmed_recording() || self.native_confirmed_recording();
        let running = self.hex_running() || self.native_recording_active();
        let busy = self.hex_record_busy();
        // A recording begun in Hex itself gets the same page and the same notes afterwards.
        if self.live.is_none() {
            if self.hex_can_adopt_live() {
                self.live_begin(Phase::Recording, self.known_ids());
                self.live_sync_start();
            }
            return;
        }
        self.live_sync_start();
        if !recording
            && !busy
            && (self.hex_stop_confirmed() || self.hex.stopped())
            && let Some(live) = &self.live
        {
            if live.generate_after_pause {
                self.retry_paused_notes();
            } else if live.pause_save_pending {
                self.parts_paused();
            }
        }
        let recording_end_owned = super::recording_end::owns_recording(self);
        let adopt_next = self.live.as_ref().is_some_and(|live| {
            live.phase == Phase::Paused
                && !live.scene
                && self.hex_starts_next_live(live.session.as_ref())
        });
        let native_owns = self.native_backend_owns();
        let native_positive_idle = self.native_positive_idle();
        let on_live = self.on_live();
        let Some(live) = self.live.as_mut() else {
            return;
        };
        if live.close_failed {
            return;
        }
        match live.phase {
            Phase::Starting if confirmed && !live.start_failed => live.phase = Phase::Recording,
            Phase::Recording
                if (running && !native_owns || native_positive_idle)
                    && !recording
                    && !busy
                    && !live.pause_save_pending
                    && !recording_end_owned =>
            {
                live.notes_visible_at_external_stop = on_live && live.tab == LiveTab::Notes;
                self.live_stopped();
            }
            Phase::Paused if adopt_next => {
                if self.live_begin(Phase::Recording, self.known_ids()) {
                    // Wait for an owner before resolving a folder by recording time.
                    self.live.as_mut().unwrap().recovering_part = true;
                    self.live_sync_start();
                    if confirmed {
                        self.parts_sync();
                    }
                }
            }
            // A cached Stop target cannot confirm that another recording began.
            Phase::Making if matches!(&self.hex.status, Some(Ok(status)) if status.recording.is_some()) =>
            {
                // Another recording began while the notes were still being made.
                let known = self.known_ids();
                if self.live_begin(Phase::Recording, known) {
                    self.live_sync_start();
                }
            }
            _ => {}
        }
    }

    /// Recording ended, by Stop here or in Hex: wait for the notes.
    pub fn live_stopped(&mut self) {
        if self.live.as_ref().is_some_and(|l| l.session.is_some()) {
            self.parts_paused();
            return;
        }
        let Some(live) = self.live.as_mut() else {
            return;
        };
        if live.phase == Phase::Making {
            return;
        }
        self.live_flush();
        let Some(live) = self.live.as_mut() else {
            return;
        };
        live.phase = Phase::Making;
        live.stopped = Some(Instant::now());
        live.watching.store(false, Ordering::Relaxed);
        let title_cancel = live.cancel.clone();
        let quick = live.quick_title.clone();
        // Folder ids start with their creation time; allow for a clock a little behind the start.
        let since_ms = live.wall_start.timestamp_millis().saturating_sub(120_000);
        let known = live.known.clone();
        let waker = self.waker.clone();
        self.request_refresh();
        // The quick title lands a few seconds after Stop, well before the notes, so look often.
        let _ = thread::Builder::new()
            .name("live-title".into())
            .spawn(move || {
                let root = sidenote::core::meetings_dir();
                for _ in 0..(MAKING_SLOW.as_secs() / TITLE_EVERY.as_secs()) {
                    if title_cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    if let Some(title) =
                        sidenote::core::pending_quick_title(&root, since_ms, &known)
                    {
                        *quick.lock().unwrap_or_else(|e| e.into_inner()) = Some(title);
                        if let Some(w) = &waker {
                            w();
                        }
                        break;
                    }
                    thread::sleep(TITLE_EVERY);
                }
            });
        // The normal refresh keeps calling live_scanned, even when notes take hours.
    }

    pub(super) fn cancel_missing_summary(
        &mut self,
        known: bool,
        incoming: &[CatalogMeeting],
        failed: &[PathBuf],
    ) {
        if let Some(id) = self.live.as_ref().and_then(Live::meeting_id) {
            let in_catalog = |m: &CatalogMeeting| m.device.is_none() && m.id == id;
            // A failed read never publishes presence, so the previous catalog counts even when
            // this read failed and is about to replace it with an empty one.
            if (self.meetings.iter().any(in_catalog) || (known && incoming.iter().any(in_catalog)))
                && let Some(live) = self.live.as_mut()
            {
                live.source_seen = true;
            }
        }
        let missing = self.live.as_ref().is_some_and(|live| {
            known
                && live.phase == Phase::Making
                && (live.source_lost
                    || live.meeting_id().is_some_and(|id| {
                        let in_catalog = |m: &CatalogMeeting| m.device.is_none() && m.id == id;
                        let deleted = meeting_delete::suppressed_ids(&self.store.root);
                        let suppressed = deleted.is_ok_and(|ids| ids.contains(&id));
                        // A source can live under several roots (Hex folders, meeting parts),
                        // so only a refresh that read everything proves it is gone.
                        (live.source_seen || self.meetings.iter().any(in_catalog) || suppressed)
                            && !incoming.iter().any(in_catalog)
                            && failed.is_empty()
                    }))
        });
        if !missing {
            return;
        }
        self.live.as_mut().unwrap().source_lost = true;
        if self.live_close() {
            self.live = None;
            self.live_open = false;
        }
    }
    /// Accept a result only when Hex supplied this recording's source identity.
    pub fn live_scanned(&mut self) {
        let Some(live) = self.live.as_mut() else {
            return;
        };
        if live.phase != Phase::Making || live.close_failed || live.source_lost {
            return;
        }
        let Some(id) = live.meeting_id() else {
            return;
        };
        let found = self
            .meetings
            .iter()
            .find(|m| {
                m.device.is_none()
                    && id == m.id
                    && m.has_summary()
                    && if let Some(session) = &live.session {
                        session
                            .notes_ready(&sidenote::core::state_dir())
                            .unwrap_or(false)
                    } else {
                        !live.known.contains(&m.id)
                    }
            })
            .map(|m| (m.id.clone(), m.folder.clone()));
        if let Some((id, folder)) = found {
            let timing_matched = live.folder.as_ref() == Some(&folder);
            self.finish_progress();
            if let Some(m) = self.live.as_mut().and_then(|l| l.session.as_mut()) {
                let _ = m.save_progress(&sidenote::core::state_dir(), true, None);
            }
            if !timing_matched && let Some(live) = &mut self.live {
                super::response_time::unmatched(std::mem::take(&mut live.notes_response_time));
            }
            let was_open = self.on_live();
            if let Some(live) = &mut self.live {
                live.folder = Some(folder.clone());
            }
            if !self.live_close() {
                return;
            }
            if let Ok(fresh) = sidenote::core::Meeting::load_generated(&folder)
                && let Some(meeting) = self.meetings.iter_mut().find(|m| m.id == id)
            {
                *meeting = fresh;
                self.refresh_list();
            }
            let timing = self
                .live
                .as_mut()
                .map_or(0, |live| std::mem::take(&mut live.notes_response_time));
            self.live = None;
            self.live_open = false;
            // Opening a meeting needs the UI's scroll handle, so `poll` finishes the job.
            if timing_matched {
                super::response_time::ready(timing);
            }
            if was_open {
                self.live_ready = Some(id);
            }
        }
    }
}

// ---- the live transcript and the notes -------------------------------------------------------

/// Keeps notes that could not be saved in a file of their own.
fn write_recovery(text: &str, path: &Path) -> bool {
    feed_io::preserve_notes(None, text, path).is_ok()
}

/// Reads while the page is shown or a stopped meeting still needs a summary outcome.
fn feed_loop(
    feed: &Mutex<Feed>,
    cancel: &AtomicBool,
    watching: &AtomicBool,
    waker: &rune::Waker,
    mut read: impl FnMut(&Path, Option<feed_io::Stamp>) -> std::io::Result<Read>,
) {
    let root = sidenote::core::meetings_dir();
    let mut wait = Duration::from_millis(600);
    while !cancel.load(Ordering::Relaxed) {
        thread::sleep(wait);
        wait = FEED_EVERY;
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if !watching.load(Ordering::Relaxed) {
            continue;
        }
        let generation;
        let (mut folder, hint, start_ms, explicit_only, last) = {
            let f = feed.lock().unwrap_or_else(|e| e.into_inner());
            if !watching.load(Ordering::Relaxed) {
                continue;
            }
            generation = f.version;
            (
                f.folder.clone(),
                f.hint.clone(),
                f.start_ms,
                f.explicit_only,
                f.stamp,
            )
        };
        // Remember how the folder was found: an id hint resolves explicitly, while the
        // time window only infers. A folder already held needs no lookup and keeps its source.
        let mut resolved_source = None;
        if folder.is_none() {
            if explicit_only {
                folder = hint
                    .as_deref()
                    .and_then(|id| feed_io::find_folder_explicit(&root, id));
                if folder.is_some() {
                    resolved_source = Some(FolderSource::Explicit);
                }
            } else if hint.is_some() {
                folder = feed_io::find_folder(&root, hint.as_deref(), start_ms);
                if folder.is_some() {
                    resolved_source = Some(FolderSource::Explicit);
                }
            } else {
                folder = feed_io::find_folder(&root, hint.as_deref(), start_ms);
                if folder.is_some() {
                    resolved_source = Some(FolderSource::Inferred);
                }
            }
        }
        let Some(folder) = folder else {
            continue;
        };
        let read = read(&folder, last);
        let words = match &read {
            Ok(Read::Lines(lines, _)) => lines.iter().map(|l| l.text.split(' ').count()).sum(),
            _ => 0,
        };
        let notes_problem = feed_io::notes_problem(&folder);
        let job = folder
            .file_name()
            .and_then(|id| id.to_str())
            .and_then(sidenote::core::notes::status);
        let mut summary = Feed::default();
        feed_summary_state(
            &mut summary,
            &folder,
            &sidenote::core::state_dir(),
            sidenote::core::notes::scripts_policy() == "off",
            job.as_ref(),
        );
        let mut f = feed.lock().unwrap_or_else(|e| e.into_inner());
        if !watching.load(Ordering::Relaxed) || f.version != generation {
            continue;
        }
        let mut changed = f.folder.as_ref() != Some(&folder)
            || f.notes_problem != notes_problem
            || f.transcript != summary.transcript
            || f.summary_skip != summary.summary_skip;
        f.transcript = summary.transcript;
        f.summary_skip = summary.summary_skip;
        f.notes_problem = notes_problem;
        if let Some(source) = resolved_source {
            f.folder_source = source;
        }
        f.folder = Some(folder);
        match read {
            Ok(Read::Waiting | Read::Same) => {
                if f.error.take().is_some() {
                    changed = true;
                }
            }
            Ok(Read::Lines(lines, stamp)) => {
                if words > f.words {
                    f.last_words = Some(Instant::now());
                }
                f.words = words;
                f.lines = lines;
                f.stamp = Some(stamp);
                f.error = None;
                changed = true;
            }
            Err(e) => {
                let message = format!("Could not read the live transcript ({})", e.kind());
                if f.error.as_deref() != Some(message.as_str()) {
                    f.error = Some(message);
                    changed = true;
                }
            }
        }
        if changed {
            f.version += 1;
            drop(f);
            waker();
        }
    }
}

impl State {
    #[cfg(test)]
    pub(super) fn stop_during_feed_read(&mut self) {
        let dir = tempfile::tempdir().unwrap();
        let rolling = dir.path().join("transcript.rolling.ndjson");
        std::fs::write(rolling, r#"{"text":"Synthetic line"}"#).unwrap();
        let live = self.live.as_ref().unwrap();
        let (feed, watching) = (live.feed.clone(), live.watching.clone());
        feed.lock().unwrap().folder = Some(dir.path().to_owned());
        watching.store(true, Ordering::Relaxed);
        let cancel = AtomicBool::new(false);
        let waker: rune::Waker = Arc::new(|| {});
        feed_loop(&feed, &cancel, &watching, &waker, |folder, last| {
            let result = feed_io::read_rolling(folder, last);
            assert!(matches!(&result, Ok(Read::Lines(lines, _)) if lines.len() == 1));
            self.hex_record_stop(hex::recording_id(self));
            cancel.store(true, Ordering::Relaxed);
            result
        });
        assert!(feed.lock().unwrap().lines.is_empty());
    }

    /// Called on every poll. Hands the reader thread its hint and whether to read, adopts the
    /// meeting folder, and saves the notes 2 s after the last key. True when the page changed.
    pub(super) fn live_tick_tx(&mut self, tx: &mut Tx) -> bool {
        #[cfg(windows)]
        {
            static INIT: std::sync::Once = std::sync::Once::new();
            INIT.call_once(|| {
                sidenote::platform::meeting_shortcut::initialize(|| {
                    if let Some(app) = super::window::handle() {
                        app.update(super::nav::meeting_shortcut);
                    }
                });
            });
        }
        let changed = self.live_tick();
        self.publish_transcript_error(tx) || changed
    }

    fn publish_transcript_error(&mut self, tx: &mut Tx) -> bool {
        let Some(live) = &mut self.live else {
            return false;
        };
        let feed = live.feed.lock().unwrap_or_else(|e| e.into_inner());
        if live.transcript_error != feed.error {
            if live.transcript_error.is_none() {
                tx.scroll_to_y(TRANSCRIPT_SCROLL, 0.0);
                live.transcript_body = Some(TranscriptBody::Error);
            } else if feed.error.is_none() {
                live.transcript_body = Some(if feed.lines.is_empty() {
                    tx.scroll_to_y(TRANSCRIPT_SCROLL, 0.0);
                    TranscriptBody::Empty
                } else {
                    tx.scroll_to_bottom_instant(TRANSCRIPT_SCROLL);
                    TranscriptBody::Rows
                });
            }
            // The reader can publish at any time. Show its error only with the scroll reset.
            live.transcript_error.clone_from(&feed.error);
            return true;
        }
        false
    }

    pub(super) fn live_tick(&mut self) -> bool {
        if self.live_delete_running() {
            return false;
        }
        let list_rev = self.list_rev;
        if self.live.as_ref().is_some_and(|l| {
            !l.scene
                && !(l.close_failed || l.source_lost)
                && l.session.is_some()
                && l.parts_checked.is_none_or(|at| at.elapsed() >= FEED_EVERY)
        }) {
            self.parts_sync();
        }
        let saved = (self.list_rev != list_rev) | self.live_saved() | self.poll_transcript(false);
        let stopping = self.hex_stop_pending();
        let visible = self.on_live() && hex::window_shown();
        let hint = hex::recording_id(self);
        let start_ms = hex::recording_start(self).map(|(at, _)| at.timestamp_millis());
        let explicit_only = self.hex_explicit_id_only();
        let Some(live) = self.live.as_mut() else {
            return saved;
        };
        if live.scene {
            return saved;
        }
        let mut changed = saved;
        live.watching.store(
            !stopping
                && !live.recovering_part
                && live.session.is_none()
                && (visible || live.phase == Phase::Making),
            Ordering::Relaxed,
        );
        {
            let mut feed = live.feed.lock().unwrap_or_else(|e| e.into_inner());
            if explicit_only && !feed.explicit_only {
                // Hex caps just confirmed explicit ids. A lookup that started under time
                // inference must not publish, and any inferred folder must go.
                feed.version += 1;
                if feed.folder_source == FolderSource::Inferred {
                    feed.folder = None;
                }
                if live.folder_is_inferred() {
                    live.folder = None;
                }
            }
            feed.explicit_only = explicit_only;
            if feed.hint.is_none() {
                feed.hint = hint;
            }
            if feed.start_ms.is_none() {
                feed.start_ms = start_ms;
            }
            if live.folder.is_none() {
                live.folder = feed.folder.clone();
                live.inferred_folder = feed
                    .folder
                    .clone()
                    .filter(|_| feed.folder_source == FolderSource::Inferred);
            }
            if feed.version != live.shown_version {
                live.shown_version = feed.version;
                changed = true;
            }
        }
        // A recording that was already running (the app was restarted) has notes on disk.
        if let (Some(folder), false, false) = (live.folder.clone(), live.notes_loaded, stopping) {
            live.notes_loaded = true;
            let existing = feed_io::read_notes(&folder);
            if self.live_notes.text.is_empty() && !existing.is_empty() {
                self.live_notes = TextEdit::new(&existing);
                live.seen = existing.clone();
                live.saved = existing;
                live.saving = Saving::Saved;
                changed = true;
            }
        }
        let edited = self.live_notes.text != live.seen;
        if edited {
            live.seen = self.live_notes.text.clone();
            live.edited_at = Some(Instant::now());
            if !matches!(live.saving, Saving::Failed(_)) {
                live.saving = Saving::Pending;
            }
            changed = true;
        }
        if live.needs_save(&live.seen) {
            let due = live.edited_at.is_none_or(|t| t.elapsed() >= SAVE_AFTER);
            if due {
                changed |= self.live_save();
            } else {
                self.live_arm_save();
            }
        }
        ((saved || edited) && self.parts_drop_unstarted(false)) || changed
    }

    /// Wakes the page once, about 2 s from now, so a save happens with no key pressed.
    fn live_arm_save(&self) {
        let (Some(live), Some(waker)) = (self.live.as_ref(), self.waker.clone()) else {
            return;
        };
        if live.timer_armed.swap(true, Ordering::Relaxed) {
            return;
        }
        let armed = live.timer_armed.clone();
        let _ = thread::Builder::new()
            .name("live-save-timer".into())
            .spawn(move || {
                thread::sleep(SAVE_AFTER + Duration::from_millis(150));
                armed.store(false, Ordering::Relaxed);
                waker();
            });
    }

    /// Writes the notes now. True when the page's state changed.
    fn live_save(&mut self) -> bool {
        if self.updates.applying || self.live_delete_running() {
            return false;
        }
        let text = self.live_notes.text.clone();
        let hint = hex::recording_id(self);
        let start_ms = hex::recording_start(self).map(|(at, _)| at.timestamp_millis());
        let explicit_only = self.hex_explicit_id_only();
        let Some(live) = self.live.as_mut() else {
            return false;
        };
        if live.queued.back() == Some(&text) {
            return false;
        }
        // In explicit mode an inferred folder is never the meeting: resolve by hint
        // instead, or fall back to the recovery copy when there is no hint.
        let folder = if explicit_only && live.folder_is_inferred() {
            None
        } else {
            live.folder.clone()
        };
        let resolve_folder = !live.recovering_part;
        let recovery = self
            .store
            .root
            .join("unsaved-notes")
            .join(format!("{}.md", live.wall_start.timestamp_millis()));
        let results = live.saves.clone();
        live.queued.push_back(text.clone());
        live.saving = Saving::Pending;
        let wake = self.waker.clone();
        let queued = self.live_work(move || {
            let folder = folder.or_else(|| {
                if !resolve_folder {
                    return None;
                }
                if explicit_only {
                    hint.as_deref().and_then(|id| {
                        feed_io::find_folder_explicit(&sidenote::core::meetings_dir(), id)
                    })
                } else {
                    feed_io::find_folder(&sidenote::core::meetings_dir(), hint.as_deref(), start_ms)
                }
            });
            let result = feed_io::preserve_notes(folder, &text, &recovery);
            results
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((text, result));
            if let Some(wake) = wake {
                wake();
            }
        });
        if !queued {
            // A disconnected writer has already published every result it will deliver.
            self.live_writer = None;
            self.live_saved();
            let live = self.live.as_mut().unwrap();
            live.save_unconfirmed = true;
            live.queued.clear();
            live.saving = Saving::Failed(WRITER_STOPPED.into());
        }
        true
    }

    /// Saves any unsaved notes at once: before Stop, and when the recording ends in Hex.
    pub fn live_flush(&mut self) {
        let Some(live) = self.live.as_mut() else {
            return;
        };
        if live.scene {
            return;
        }
        live.seen = self.live_notes.text.clone();
        if live.needs_save(&live.seen) {
            self.live_save();
        }
    }
}

// ---- the page ---------------------------------------------------------------------------------

/// "1:05" or "1:02:05" for a line in the live transcript.
fn stamp(seconds: u64) -> String {
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

/// Bottom padding of the live page: the 48 px Ask bar, its 20 px bottom inset and
/// a 20 px margin, so the last line can scroll clear of the floating bar and fade.
/// While the generate pill floats above the bar (78 to 110 px above the bottom),
/// the padding grows to 130 px so the last row can scroll clear of the pill too.
fn live_page_bottom(s: &State) -> f32 {
    if generate_pill_shown(s) { 130.0 } else { 88.0 }
}
/// Minimum transcript region height: five 35 px rows (a 21 px line plus 7 px padding above and below).
const TRANSCRIPT_MIN_HEIGHT: f32 = 5.0 * 35.0;

const TRANSCRIPT_SCROLL: &str = "live-tx-scroll";

#[derive(Clone, Copy, PartialEq, Eq)]
enum TranscriptBody {
    Error,
    Empty,
    Rows,
}

#[cfg(test)]
thread_local! {
    static TRANSCRIPT_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Prefers sub-second start so a growing rolling turn keeps its key; falls back to content for whole-second rows.
fn transcript_keys(lines: &[LiveLine]) -> Vec<String> {
    let mut occurrences = HashMap::<_, usize>::new();
    lines
        .iter()
        .map(|line| {
            let gap = line.text == "Recording resumed";
            let (source, turn) = match line.subsec_ms {
                Some(ms) => ("ms", u64::from(ms)),
                None => {
                    let mut hash = super::theme::Fnv::new();
                    hash.text(line.speaker.as_deref().unwrap_or_default());
                    hash.text(&line.text);
                    ("text", hash.finish())
                }
            };
            let occurrence = occurrences
                .entry((line.seconds, line.you, gap, source, turn))
                .or_default();
            let id = format!(
                "live-line-{}-{}-{gap}-{source}{turn}-{occurrence}",
                line.seconds, line.you
            );
            *occurrence += 1;
            id
        })
        .collect()
}

#[cfg(test)]
mod transcript_key_tests {
    use super::{LiveLine, feed_io, transcript_keys};

    #[test]
    fn rolling_turn_keeps_its_key_across_insert_drop_and_growth() {
        let mut rows = feed_io::parse_rolling(
            r#"{"source":"microphone","start_ms":3100,"text":"First"}
{"source":"microphone","start_ms":3800,"text":"Second"}"#,
        );
        let initial = transcript_keys(&rows);
        assert_ne!(initial[0], initial[1]);
        assert_eq!(initial[0], "live-line-3-true-false-ms100-0");
        assert_eq!(initial[1], "live-line-3-true-false-ms800-0");

        rows.insert(
            0,
            feed_io::parse_rolling(r#"{"source":"microphone","start_ms":3050,"text":"Earlier"}"#)
                .pop()
                .unwrap(),
        );
        assert_eq!(transcript_keys(&rows)[2], initial[1]);

        rows.remove(0);
        rows.remove(0);
        assert_eq!(transcript_keys(&rows)[0], initial[1]);

        rows[0].text = "Second words still growing".into();
        assert_eq!(transcript_keys(&rows)[0], initial[1]);
    }

    #[test]
    fn markdown_rows_use_content_and_suffix_only_identical_duplicates() {
        let line = |speaker: Option<&str>, text: &str| LiveLine {
            seconds: 3,
            subsec_ms: None,
            you: speaker.is_none(),
            speaker: speaker.map(str::to_owned),
            text: text.into(),
        };
        let mut rows = vec![line(None, "First"), line(None, "Second")];
        let initial = transcript_keys(&rows);
        assert_ne!(initial[0], initial[1]);

        rows.insert(0, line(None, "Earlier"));
        assert_eq!(transcript_keys(&rows)[2], initial[1]);

        rows.remove(0);
        rows.remove(0);
        assert_eq!(transcript_keys(&rows)[0], initial[1]);

        rows.push(line(None, "Second"));
        let dupes = transcript_keys(&rows);
        assert!(dupes[0].ends_with("-0"));
        assert!(dupes[1].ends_with("-1"));
        assert_eq!(dupes[0].strip_suffix('0'), dupes[1].strip_suffix('1'));

        let speakers = transcript_keys(&[line(Some("Alice"), "Yes"), line(Some("Bob"), "Yes")]);
        assert_ne!(speakers[0], speakers[1]);
    }
}

fn transcript_rows(live: &Live, feed: &Feed, p: Palette) -> El {
    let look = super::theme::palette_epoch(&p);
    let highlights = live.highlight_times();
    memo(
        "live-tx-rows",
        (live.recording_id, feed.version, look, &highlights),
        || {
            let time_role = roles::Role {
                lh: 21.0,
                ..roles::TIME.medium()
            };
            let time_width = transcript_time_width(feed, time_role);
            let row_context = (live.recording_id, look, time_width as u32);
            let speaker_role = roles::Role {
                lh: 21.0,
                ..roles::NAME.bold()
            };
            let marked = recording_control::highlights::lines(&highlights, &feed.lines);
            let keys = std::rc::Rc::new(transcript_keys(&feed.lines));
            let ids = keys.clone();
            let lines = feed.lines.clone();
            col()
                .w_full()
                .pb(8.0)
                .growth(rune::GrowthSpec::default())
                .virtual_rows(
                    lines.len(),
                    35.0,
                    move |_: &State, at| keys[at].clone().into(),
                    move |_: &State, at| {
                        #[cfg(test)]
                        TRANSCRIPT_BUILDS.with(|n| n.set(n.get() + 1));
                        let line = &lines[at];
                        let id = &ids[at];
                        let gap = line.text == "Recording resumed";
                        let marked = marked.contains(&at);
                        let speaker = line.speaker.as_deref().unwrap_or(if line.you {
                            "You"
                        } else {
                            "Others"
                        });
                        memo(id, (row_context, &line.text, speaker, marked), || {
                            if gap {
                                return row()
                                    .w_full()
                                    .justify_center()
                                    .py(8.0)
                                    .child(roles::META.line("Recording resumed", p.faint));
                            }
                            let elapsed = elapsed_stamp(line.seconds);
                            row()
                                .w_full()
                                .gap(14.0)
                                .items_start()
                                .py(7.0)
                                .child(
                                    time_role
                                        .line(elapsed, p.link.unwrap_or(p.ink))
                                        .w(time_width)
                                        .key("live-transcript-time"),
                                )
                                .child(
                                    speaker_role
                                        .line(speaker, p.ink)
                                        .help_when_truncated(speaker)
                                        .w(78.0)
                                        .key("live-transcript-speaker"),
                                )
                                .child(
                                    roles::COMPACT_READ
                                        .wrap(&line.text, p.body)
                                        .wrap_anywhere()
                                        .grow(1.0)
                                        .min_w(0.0)
                                        .key("live-transcript-words"),
                                )
                                .children(marked.then(|| recording_control::highlights::mark(p)))
                        })
                    },
                )
                .virtual_rows_version((live.recording_id, feed.version))
                .virtual_fill(rune::VirtualFill::Eager)
        },
    )
}

fn elapsed_stamp(seconds: u64) -> String {
    let time = stamp(seconds);
    time.strip_prefix('0').unwrap_or(&time).to_string()
}

/// Tabular digits let the longest stamp size the column; 42 px is the floor, so a
/// recording past one hour widens it instead of truncating every timestamp.
fn transcript_time_width(feed: &Feed, role: roles::Role) -> f32 {
    feed.lines
        .iter()
        .filter(|line| line.text != "Recording resumed")
        .map(|line| line.seconds)
        .max()
        .map_or(42.0, |seconds| {
            rune::text::advance(&elapsed_stamp(seconds), role.style())
                .ceil()
                .max(42.0)
        })
}

fn transcript_height(s: &State) -> f32 {
    let viewport_h = rune::memo::layout_with("live-scroll", |rect| rect[3]);
    let document_top = rune::memo::layout_with("live", |rect| rect[1]);
    let transcript_top = rune::memo::layout_with(TRANSCRIPT_SCROLL, |rect| rect[1]);
    if let (Some(viewport_h), Some(document_top), Some(transcript_top)) =
        (viewport_h, document_top, transcript_top)
    {
        (viewport_h - (transcript_top - document_top) - live_page_bottom(s))
            .max(TRANSCRIPT_MIN_HEIGHT)
    } else {
        TRANSCRIPT_MIN_HEIGHT
    }
}

fn transcript_stats(feed: &mut Feed, recording_id: u64) -> TranscriptStats {
    let key = (recording_id, feed.version);
    if feed.stats_key == Some(key)
        && let Some(value) = feed.stats_value
    {
        return value;
    }
    let mut words = 0;
    let mut speakers = HashSet::new();
    let mut last_seconds = None;
    for line in feed
        .lines
        .iter()
        .filter(|line| line.text != "Recording resumed")
    {
        words += line.text.split_whitespace().count();
        speakers.insert(
            line.speaker
                .as_deref()
                .unwrap_or(if line.you { "You" } else { "Others" }),
        );
        last_seconds = Some(last_seconds.unwrap_or(0).max(line.seconds));
    }
    let minutes = last_seconds.map(|seconds| seconds.saturating_add(1).div_ceil(60));
    let value = (words, speakers.len(), minutes);
    feed.stats_key = Some(key);
    feed.stats_value = Some(value);
    value
}

fn live_transcript(s: &State, live: &Live, p: Palette) -> El {
    col()
        .key("live-transcript-view")
        .w_full()
        .child(transcript_section(s, live, p))
}

/// Reads everything it needs from `s` before locking the feed: the meeting's state locks it too.
fn transcript_section(s: &State, live: &Live, p: Palette) -> El {
    let region_height = transcript_height(s);
    let stopped = live.phase == Phase::Making || s.hex_stop_pending();
    let mut feed = live.feed.lock().unwrap_or_else(|e| e.into_inner());
    let (kind, region_label, content) = if let Some(error) = &live.transcript_error {
        (
            TranscriptBody::Error,
            "Transcript error",
            error_state(
                error,
                "Your notes are still saved, and the full transcript appears after you stop.",
                None,
                p,
            )
            .label(error.as_str())
            .key("live-panel-note"),
        )
    } else if feed.lines.is_empty() {
        let message = if stopped {
            empty_state(
                "No live transcript",
                "No words arrived while recording.",
                None,
                p,
            )
            .pt(0.0)
        } else if live.phase == Phase::Paused {
            empty_state(
                "No transcript yet",
                "Words appear here while recording.",
                None,
                p,
            )
            .pt(0.0)
        } else {
            let spinner = (!s.ask_settings.reduced_motion.get()).then(|| {
                Spinner::new()
                    .size(icons::INLINE)
                    .color(p.faint)
                    .build(&super::theme::kit(&p))
                    .key("loading-spinner")
                    .a11y_hidden()
            });
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .children(spinner)
                .child(
                    roles::CONTROL
                        .wrap(
                            "Listening\u{2026} words appear a few seconds after they are said",
                            p.soft,
                        )
                        .min_w(0.0)
                        .shrink(),
                )
        };
        let content = col()
            .key("live-tx-empty")
            .w_full()
            .py(6.0)
            .gap(8.0)
            .child(message.key("live-panel-note").role("status"))
            .children((!stopped && live.began.elapsed() > NO_FEED_AFTER && !live.scene).then(|| {
                roles::META
                    .wrap(
                        "No words have arrived yet. The full transcript still appears after you stop.",
                        p.faint,
                    )
                    .role("status")
            }));
        (TranscriptBody::Empty, "Transcript status", content)
    } else {
        (
            TranscriptBody::Rows,
            "Live transcript",
            transcript_rows(live, &feed, p),
        )
    };
    let stick_bottom = kind == TranscriptBody::Rows;
    let content = if kind == TranscriptBody::Error || live.transcript_body == Some(kind) {
        content
    } else {
        // Rows follow the bottom; empty copy starts at the top. Errors reset in the poll.
        let recording_id = live.recording_id;
        content.on_layout_tx(move |s: &mut State, _, tx| {
            if let Some(live) = &mut s.live
                && live.recording_id == recording_id
                && live.transcript_error.is_none()
                && live.transcript_body.replace(kind) != Some(kind)
            {
                if stick_bottom {
                    tx.scroll_to_bottom_instant(TRANSCRIPT_SCROLL);
                } else {
                    tx.scroll_to_y(TRANSCRIPT_SCROLL, 0.0);
                }
            }
        })
    };
    let sized_body = col()
        .key(TRANSCRIPT_SCROLL)
        .w_full()
        .scroll(ScrollSpec { stick_bottom });
    let body = if kind == TranscriptBody::Rows {
        sized_body.h(region_height)
    } else {
        sized_body.max_h(region_height)
    };
    let body = body
        .role("region")
        .label(region_label)
        .focusable(true)
        .focus_return("live-title")
        .focus_ring(2.0, -2.0, p.accent)
        .child(content);
    let transition = if s.ask_settings.reduced_motion.get() {
        Transition::none()
    } else {
        Transition::offset(0.0, 10.0)
            .combined(Transition::opacity())
            .springs(pair::SNAP)
    };
    let surface = col()
        .key("live-transcript-surface")
        .w_full()
        .transition(transition);
    if kind == TranscriptBody::Rows {
        let (words, speakers, minutes) = transcript_stats(&mut feed, live.recording_id);
        surface
            .child(meeting::transcript_intro((words, speakers, minutes), p))
            .child(body)
    } else {
        surface.child(body)
    }
}

fn bar(s: &State, k: &Kit, p: Palette, layer: &mut Vec<El>) -> El {
    ask::overlay_with(
        s,
        k,
        p,
        layer,
        parts_control(s, p),
        generate_pill_in_stack(s, p),
    )
    .focus_return("live-title")
    .chain_on_focus_within_change(|s: &mut State, within, _| {
        if let Some(live) = &mut s.live {
            live.ask_focus_within = within;
        }
    })
}

/// The generate pill's bottom offset: the bar's 20 px inset, its 48 px height,
/// and a 10 px gap.
const GENERATE_BOTTOM: f32 = 78.0;

/// Escalation for a transcript stuck behind a dead recorder: an alert, plus
/// the built-in recorder's readiness message when it cannot start. Shared by
/// the live, meeting and making pages.
pub(super) fn finishing_failed_notice(_s: &State, p: Palette) -> El {
    col()
        .gap(8.0)
        .child(
            roles::SMALL
                .wrap(hex::stop::FINISHING_FAILED, p.warn)
                .key("meeting-finishing-failed")
                .role("alert"),
        )
        .children(recorder_problem(p))
}

/// Why the recorder cannot run now, when it cannot.
fn recorder_problem(p: Palette) -> Option<El> {
    match sidenote::recorder::native_availability() {
        sidenote_recorder::Availability::Ready => None,
        sidenote_recorder::Availability::NeedsSetup(message)
        | sidenote_recorder::Availability::Unavailable(message) => {
            Some(roles::SMALL.wrap(message, p.soft))
        }
    }
}

/// The live page's tab row while recording or paused: notes or the live transcript.
/// The page opens on Your notes; the Transcript tab reuses the existing live transcript
/// view. Saved meetings use their own tab, so this state never leaks onto them.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum LiveTab {
    /// Your notes: the editor fills the column.
    #[default]
    Notes,
    /// Transcript: the live transcript view fills the column at full height.
    Transcript,
}

/// Whether the live page shows the Your notes | Transcript switch: in every
/// phase with a session or a recording, except the close-failed stop-wait
/// page, which keeps notes only.
fn tabbed(s: &State) -> bool {
    s.live.as_ref().is_some_and(|live| {
        !(live.close_failed && s.hex_stop_pending())
            && matches!(live.phase, Phase::Recording | Phase::Paused | Phase::Making)
    })
}

/// The Your notes | Transcript switch above the live editor. It reuses the saved page's
/// segmented control and button look, with live keys so the two rows cannot collide.
fn live_tab_row(s: &State, k: &Kit, p: Palette) -> El {
    const LABELS: [&str; 2] = ["Your notes", "Transcript"];
    const KEYS: [&str; 2] = ["live-view-notes", "live-view-transcript"];
    let selected = match s.live.as_ref().map(|live| live.tab).unwrap_or_default() {
        LiveTab::Notes => 0,
        LiveTab::Transcript => 1,
    };
    let transcript_error = s
        .live
        .as_ref()
        .is_some_and(|live| live.transcript_error.is_some());
    meeting::note_frame::tab_group(p)
        .key("live-view")
        .on_focus_within_change(notes_focus_changed)
        .label("Live view")
        .children(LABELS.into_iter().enumerate().map(|(index, name)| {
            let on = index == selected;
            let label = (if on {
                roles::CONTROL.bold()
            } else {
                roles::CONTROL
            })
            .line(name, if on { p.ink } else { p.soft })
            .key(format!("live-view-label-{index}"))
            .a11y_hidden();
            let trailing = (index == 1 && transcript_error).then(|| {
                dot(6.0, p.warn)
                    .key("live-transcript-error-dot")
                    .a11y_hidden()
            });
            crate::ui::kit::segmented::segment(
                "live-view",
                label,
                trailing,
                on,
                crate::ui::kit::segmented::SegmentedVariant::Regular,
                p,
            )
            .key(KEYS[index].to_owned())
            .label(if index == 1 && transcript_error {
                "Transcript, has an error"
            } else {
                name
            })
            .position_in_set(index + 1, 2)
            .focus_selected(on)
            .focus_ring(2.0, 1.0, p.accent)
            .token_motion(k.motion.control)
            .hover(p.button_hover)
            .on_press(move |s: &mut State| {
                if let Some(live) = s.live.as_mut() {
                    live.tab = if index == 0 {
                        LiveTab::Notes
                    } else {
                        LiveTab::Transcript
                    };
                }
            })
        }))
}

/// The problem banner the live page mounts under the notes once the recording is over.
/// Progress stays in the status line.
pub(super) fn live_banner(s: &State, p: Palette) -> Option<super::notes_status::MeetingBanner> {
    let live = s.live.as_ref().filter(|live| live.phase == Phase::Making)?;
    super::notes_status::multipart_banner(s, live.session.as_ref()?, p)
        .filter(|banner| !banner.progress)
}

fn notes_focus_changed(s: &mut State, within: bool, _: &mut Tx) {
    if let Some(live) = &mut s.live {
        live.notes_focus_within = within;
    }
}

fn keep_notes_editable(s: &State, live: &Live) -> bool {
    s.live_notes.focused
        || live.notes_focus_within
        || (live.notes_visible_at_external_stop && matches!(live.saving, Saving::Failed(_)))
}

/// The notes editor: plain text, several lines, under the "Meeting at HH:MM" heading.
fn notes_view(s: &State, k: &Kit, p: Palette, narrow: bool, more: Option<El>) -> El {
    let saving = s.live.as_ref().map(|l| l.saving.clone());
    let close_failed = s.live.as_ref().is_some_and(|live| live.close_failed);
    let head = live_header(s, &heading(s), more, Some(live_status_line(s, p)), p);
    let notes_min_h = 2.0 * roles::READ.lh;
    let viewport_h = rune::memo::layout_with("live-scroll", |rect| rect[3]);
    let document_top = rune::memo::layout_with("live", |rect| rect[1]);
    let notes_top = rune::memo::layout_with("live-notes", |rect| rect[1]);
    let banner = live_banner(s, p);
    let banner_h = if banner.is_some() {
        rune::memo::layout_with("live-notes-banner", |rect| rect[3]).unwrap_or(0.0)
            + Space::X16
            + Space::X8
    } else {
        0.0
    };
    let notes_h = match (viewport_h, document_top, notes_top) {
        (Some(viewport_h), Some(document_top), Some(notes_top)) => {
            (viewport_h - (notes_top - document_top) - live_page_bottom(s) - banner_h)
                .max(notes_min_h)
        }
        _ => notes_min_h,
    };
    let listening = matches!(
        RecordingStatus::for_live(s, s.live.as_ref()),
        RecordingStatus::Starting | RecordingStatus::Recording
    );
    let placeholder = if listening {
        "\u{2009}Write here, or just talk"
    } else {
        "\u{2009}Write notes\u{2026}"
    };
    let field = rune::text_input(&s.live_notes, roles::READ.style())
        .key("live-notes-input")
        .w_full()
        .min_h(notes_h)
        .color(p.body)
        .placeholder(placeholder, p.faint)
        .caret(p.ink, k.selection())
        .label("Your notes");
    let field = if s.updates.applying || s.live_delete_running() {
        field.read_only(true)
    } else {
        field
            .on_edit(|s: &mut State| &mut s.live_notes)
            // Return starts a new line here; it would otherwise submit.
            .on_submit(|s: &mut State, _| s.live_notes.insert("\n"))
    };
    let mut c = col()
        .key("live-editing")
        .focus_return("live-title")
        .w_full()
        .items_start()
        .gap(8.0)
        .child(head)
        .children(recording_control::generate_refused(s, p));
    if close_failed || matches!(&saving, Some(Saving::Failed(_))) {
        let recovered = s
            .live
            .as_ref()
            .is_some_and(|live| live.recovered.as_deref() == Some(s.live_notes.text.as_str()));
        let warning = match saving {
            _ if close_failed => {
                "Sidenote could not save your latest notes. Copy them before closing.".into()
            }
            Some(Saving::Failed(error)) if error == WRITER_STOPPED => error,
            _ => save_warning(s.hex_recording() && !s.hex_status_unknown(), recovered),
        };
        c = c.child(
            col()
                .key("live-save-warning")
                .on_focus_within_change(notes_focus_changed)
                .w_full()
                .padding(16.0)
                .radius(crate::ui::kit::tokens::corner(10.0))
                .border(1.0, p.warn)
                .fill(p.warnbg)
                .gap(12.0)
                .role("alert")
                .child(
                    row()
                        .gap(8.0)
                        .items_center()
                        .child(icons::draw(&icons::WARNING, icons::ROW, p.warn))
                        .child(roles::NAME.wrap("Your notes need saving", p.warn)),
                )
                .child(roles::SMALL.wrap(warning, p.ink))
                .child(
                    row()
                        .flex_wrap()
                        .gaps(8.0, 8.0)
                        .child(
                            super::widgets::button(
                                "Copy notes",
                                "live-copy-notes",
                                super::widgets::ButtonRole::Primary,
                                p,
                            )
                            .on_press(
                                |s: &mut State, tx: &mut rune::Tx| {
                                    tx.copy(s.live_notes.text.clone());
                                },
                            ),
                        )
                        .child(
                            super::area::button("Try saving again", "live-save-retry", p)
                                .key("live-close-retry")
                                .on_press(|s: &mut State| {
                                    s.live_flush();
                                    s.parts_drop_unstarted(false);
                                }),
                        )
                        .children(close_failed.then(|| {
                            super::area::button("Close anyway", "live-close-anyway", p)
                                .on_press(|_: &mut State, tx: &mut rune::Tx| tx.quit())
                        })),
                ),
        );
    }
    let tabs = tabbed(s);
    let top = if narrow { Space::X4 } else { Space::X8 };
    if tabs {
        c = c.child(live_tab_row(s, k, p).mt(top));
    }
    let transcript_open = tabs
        && s.live
            .as_ref()
            .is_some_and(|live| live.tab == LiveTab::Transcript);
    let making_static = s.live.as_ref().is_some_and(|live| {
        live.phase == Phase::Making && !keep_notes_editable(s, live) && live.session.is_some()
    });
    if !transcript_open && making_static {
        c = c.child(
            plain_notes(&s.live_notes.text, p)
                .key("live-notes")
                .mt(if tabs { Space::X0 } else { top }),
        );
    } else if !transcript_open {
        c = c.child(
            col()
                .key("live-notes")
                .on_focus_within_change(notes_focus_changed)
                .w_full()
                .h(notes_h)
                .min_h(notes_min_h)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .mt(if tabs { Space::X0 } else { top })
                .child(field),
        );
    }
    if transcript_open {
        c = c.child(live_transcript(s, s.live.as_ref().unwrap(), p).mt(Space::X8));
    }
    c = c.children(banner.map(|banner| {
        col()
            .key("live-notes-banner")
            .w_full()
            .mt(Space::X16)
            .child(banner.element)
    }));
    if s.live
        .as_ref()
        .and_then(|live| live.session.as_ref())
        .is_some_and(|session| s.hex_finishing_failed(&session.id))
    {
        c = c.children(recorder_problem(p).map(|problem| problem.mt(Space::X16)));
    }
    framed(s, c)
}

fn save_warning(recording: bool, recovered: bool) -> String {
    let saved = if recovered {
        "Sidenote saved a backup copy, but could not save your notes in the meeting folder."
    } else {
        "Sidenote could not save your notes, even to a backup copy."
    };
    let status = if recording {
        " The meeting is still recording."
    } else {
        ""
    };
    format!(
        "{saved}{status} Copy your notes now, then try saving again. Do not close Sidenote yet."
    )
}

/// The page heading: "Meeting at HH:MM" from the start time.
fn heading(s: &State) -> String {
    s.live
        .as_ref()
        .map_or_else(|| "Meeting".into(), Live::heading)
}

/// Centre a live view on the shared meeting frame.
fn framed(s: &State, e: El) -> El {
    meeting::MeetingFrame::new(s).wrap(e, "live-grid")
}

fn live_header(s: &State, title: &str, more: Option<El>, status: Option<El>, p: Palette) -> El {
    let back = crate::ui::kit::icon_button::back_button("Back to Notes", p)
        .key("live-back")
        .on_press(State::leave_live);
    live_header_with_back(s, title, more, status, p, back)
}

fn live_no_id_back(p: Palette) -> El {
    crate::ui::kit::icon_button::back_button("Back to Notes", p)
        .key("live-back")
        .on_press(|s: &mut State| s.finish_no_id_wait())
}

fn live_header_with_back(
    s: &State,
    title: &str,
    more: Option<El>,
    status: Option<El>,
    p: Palette,
    back: El,
) -> El {
    let frame = meeting::MeetingFrame::new(s);
    let mark = crate::ui::list::mark_screen_button(s, "live-mark-screen", p);
    let title_action = match (mark, more) {
        (Some(mark), Some(more)) => row().gap(Space::X4).items_center().child(mark).child(more),
        (Some(mark), None) => mark,
        (None, Some(more)) => more,
        (None, None) => el(),
    };
    let head = NoteFrame {
        key_prefix: "live",
        title,
        back,
        title_action,
        align_action_to_top: frame.phone,
        back_overhang: frame.back_overhang,
        reading_rhythm: true,
        gutter: 0.0,
        facts: Vec::new(),
        tabs: el(),
        sections: None,
        status,
    }
    .build(p);
    match frame.back_overhang {
        Some(overhang) => head.w(frame.column_w(s) + overhang),
        None => head,
    }
}

fn making_view(s: &State, p: Palette, narrow: bool) -> El {
    let header = || live_header(s, &heading(s), None, None, p);
    if s.live
        .as_ref()
        .is_some_and(|live| live.session.is_none() && live.meeting_id().is_none())
    {
        return framed(
            s,
            col()
                .key("live-no-id")
                .focus_return("live-title")
                .w_full()
                .items_start()
                .gap(16.0)
                .child(live_header_with_back(
                    s,
                    &heading(s),
                    None,
                    None,
                    p,
                    live_no_id_back(p),
                ))
                .child(roles::SECTION.wrap(NO_ID_COPY, p.ink).role("status"))
                .children(
                    (!s.live_notes.text.is_empty()).then(|| your_notes(&s.live_notes.text, p)),
                ),
        );
    }
    if let Some(skipped) = summary_skip(s) {
        return framed(
            s,
            col()
                .key("live-summary-skipped")
                .w_full()
                .gap(16.0)
                .child(header())
                .child(roles::SECTION.wrap(skipped.heading(), p.ink).role("status"))
                .child(roles::SMALL.wrap(skipped.detail(), p.soft))
                .children(
                    (!s.live_notes.text.trim().is_empty())
                        .then(|| your_notes(s.live_notes.text.trim(), p)),
                ),
        );
    }
    let transcript = making_transcript(s);
    let finishing = transcript != Transcript::Ready;
    let finishing_failed = transcript == Transcript::Finishing
        && s.live
            .as_ref()
            .and_then(|live| live.meeting_id())
            .is_some_and(|id| s.hex_finishing_failed(&id));
    let scripts = s
        .ai_notes
        .settings
        .as_ref()
        .is_some_and(|n| n.engine == "scripts");
    if !finishing
        && !scripts
        && let Some(live) = &s.live
    {
        let id = live
            .folder
            .as_ref()
            .and_then(|p| p.file_name())
            .and_then(|v| v.to_str());
        let meeting = s.meetings.iter().find(|m| live.matches_meeting(m));
        let job = id
            .and_then(|id| {
                s.ai_notes
                    .jobs
                    .get(id)
                    .cloned()
                    .map(|j| (id.to_string(), j))
            })
            .or_else(|| {
                meeting.and_then(|m| super::notes_status::job(s, m).map(|j| (m.id.clone(), j)))
            });
        if let Some((id, job)) = job
            && let Some(banner) = super::notes_status::banner_for(s, &id, &job, p)
        {
            return framed(
                s,
                col()
                    .key("live-notes-state")
                    .w_full()
                    .gap(16.0)
                    .child(header())
                    .child(banner)
                    .children(
                        (!s.live_notes.text.trim().is_empty())
                            .then(|| your_notes(s.live_notes.text.trim(), p)),
                    )
                    .child(link("Open meeting and transcript", p).on_press(
                        move |s: &mut State, tx: &mut rune::Tx| {
                            s.leave_live();
                            if !s.on_live() {
                                s.select(&id, tx);
                                s.toggle_transcript();
                            }
                        },
                    )),
            );
        }
    }
    let slow = s
        .live
        .as_ref()
        .and_then(|l| l.stopped)
        .is_some_and(|t| t.elapsed() > MAKING_SLOW);
    let problem = s.live.as_ref().and_then(|live| {
        if !finishing && scripts {
            live.feed
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .notes_problem
        } else {
            None
        }
    });
    if let Some(problem) = problem {
        return framed(
            s,
            col().key("live-notes-problem").w_full().gap(16.0)
            .child(header())
            .child(roles::READ.wrap(problem, p.ink).role("status"))
            .child(roles::SMALL.wrap("Your recording is saved. Your own notes appear in saved meetings once they are saved.", p.soft))
            .children((!s.live_notes.text.trim().is_empty()).then(|| your_notes(s.live_notes.text.trim(), p))),
        );
    }
    // The quick title as soon as it exists; until then the time heading, with a small note.
    let quick = s.live.as_ref().and_then(Live::quick_title);
    let step = |done: bool, text_: &str| {
        row()
            .gap(10.0)
            .items_center()
            .child(if done {
                label("\u{2713}", 14.0, 700.0, p.ok).w(14.0)
            } else {
                dot(8.0, p.ink).mx(3.0)
            })
            .child(if done {
                roles::READ.wrap(text_, p.soft)
            } else {
                roles::READ.bold().wrap(text_, p.ink)
            })
    };
    let bar = row()
        .w(260.0)
        .h(4.0)
        .radius(2.0)
        .fill(p.chip)
        .child(el().w(96.0).h(4.0).radius(2.0).fill(p.ink));
    let naming = (quick.is_none() && !finishing).then(|| {
        roles::META
            .wrap("Naming\u{2026}", p.faint)
            .key("live-naming")
            .role("status")
    });
    let mut c = col()
        .key("live-making")
        .w_full()
        .items_start()
        .gap(14.0)
        .child(live_header(
            s,
            quick.as_deref().unwrap_or(&heading(s)),
            None,
            naming,
            p,
        ))
        .child(
            roles::SECTION
                .wrap(transcript.heading(slow), p.ink)
                .mt(if narrow { 6.0 } else { 18.0 })
                .role("status"),
        )
        .child(bar)
        .child(if finishing_failed {
            finishing_failed_notice(s, p)
        } else {
            col()
                .gap(6.0)
                .mt(4.0)
                .child(step(
                    true,
                    if finishing {
                        "Recording stopped"
                    } else {
                        "Transcript ready"
                    },
                ))
                .child(step(
                    false,
                    match transcript {
                        Transcript::Finishing => hex::stop::FINISHING,
                        Transcript::Interrupted => "Waiting for the recorder",
                        Transcript::Ready => "Writing the summary",
                    },
                ))
        })
        .children(
            transcript
                .detail()
                .map(|detail| roles::SMALL.wrap(detail, p.soft).max_w(460.0).mt(6.0)),
        );
    if !s.live_notes.text.trim().is_empty() {
        c = c.child(
            your_notes(s.live_notes.text.trim(), p)
                .key("live-your-notes")
                .mt(10.0),
        );
    }
    framed(s, c)
}

/// The user's own notes as plain text, with the same line spacing as the editor.
fn plain_notes(notes: &str, p: Palette) -> El {
    col().w_full().children(notes.lines().map(|line| {
        if line.trim().is_empty() {
            el().h(roles::READ.style().line_height)
        } else {
            roles::READ.wrap(line, p.body)
        }
    }))
}

/// The user's own notes as paragraphs on the page, with a small caption. Shared with the
/// meeting page.
pub fn your_notes(notes: &str, p: Palette) -> El {
    let mut body = col().w_full().gap(6.0);
    for line in notes.lines() {
        body = body.child(if line.trim().is_empty() {
            el().h(6.0)
        } else {
            roles::READ.wrap(line, p.ink)
        });
    }
    col()
        .w_full()
        .gap(10.0)
        .child(roles::SECTION.wrap("Your notes", p.ink))
        .child(body)
}

fn stopping_view(s: &State, k: &Kit, p: Palette, narrow: bool) -> El {
    let timed_out = s.hex_stop_unconfirmed();
    let abandon = timed_out && s.hex_stop_wait_abandonable();
    let status = if abandon {
        hex::stop::STOP_WAIT_MESSAGE
    } else if timed_out {
        hex::stop::UNCONFIRMED
    } else {
        hex::stop::FINISHING
    };
    let body = match &s.live {
        Some(live) if live.tab == LiveTab::Transcript => live_transcript(s, live, p).mt(Space::X8),
        _ => plain_notes(&s.live_notes.text, p).key("live-notes"),
    };
    framed(
        s,
        col()
            .key("live-stop-progress")
            .focus_return("live-title")
            .w_full()
            .items_start()
            .gap(Space::X8)
            .child(live_header(
                s,
                &heading(s),
                None,
                Some(roles::SMALL.wrap(status, p.soft).role("status")),
                p,
            ))
            .child(live_tab_row(s, k, p).mt(if narrow { Space::X4 } else { Space::X8 }))
            .child(body)
            .child(
                roles::SMALL
                    .wrap("You can leave this page", p.soft)
                    .mt(Space::X16),
            )
            .children(abandon.then(|| {
                quiet_button(hex::stop::STOP_WAIT_ACTION, "live-stop-abandon", p)
                    .self_start()
                    .px(0.0)
                    .on_press(|s: &mut State| s.hex_abandon_stop_wait())
            }))
            .children((!abandon && timed_out).then(|| {
                quiet_button("Check again", "live-stop-recheck", p)
                    .self_start()
                    .px(0.0)
                    .on_press(|s: &mut State| s.hex_recheck_stop())
            })),
    )
}

pub fn pane(s: &State, k: &Kit, p: Palette, narrow: bool, layer: &mut Vec<El>) -> El {
    let phase = s.live.as_ref().map_or(Phase::Recording, |l| l.phase);
    let stopping = s.hex_stop_pending();
    let body = if s.live.as_ref().is_some_and(|l| l.close_failed) {
        notes_view(s, k, p, narrow, None)
    } else if stopping {
        stopping_view(s, k, p, narrow)
    } else if phase == Phase::Making
        && s.live
            .as_ref()
            .is_some_and(|live| live.session.is_none() && !keep_notes_editable(s, live))
    {
        making_view(s, p, narrow)
    } else {
        let more = s
            .paused_delete_id()
            .filter(|_| s.delete_available())
            .map(|id| super::more::live_delete_menu(s, k, id, p, layer));
        notes_view(s, k, p, narrow, more)
    };
    let meeting_frame = meeting::MeetingFrame::new(s);
    let mut doc = col()
        .key("live")
        .focus_return("meetings-title-more")
        .w_full()
        .pb(live_page_bottom(s))
        .items_start()
        .gap(16.0);
    if phase == Phase::Making
        && let Some(live) = &s.live
        && let Saving::Failed(error) = &live.saving
    {
        let alert = roles::SMALL.wrap(error, p.warn).role("alert");
        doc = doc.child(meeting_frame.wrap(alert.key("live-save-failed"), "live-alert-grid"));
    }
    doc = doc.child(body.key("live-body"));
    let mut pane = col()
        .key("live-pane")
        .focus_return("meeting-pane")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .fill(p.bg);
    pane = pane.children(page_notices(
        s.notice.as_ref().map(|note| notice_bar(note, p)),
    ));
    pane = pane.child(super::widgets::scroll(doc, "live-scroll"));
    // An external stop can arrive while the user is typing in Ask.
    if live_ask_bar_mounted(s)
        || (!stopping
            && !s.ask_hidden
            && (s.live.as_ref().is_some_and(|live| live.ask_focus_within)
                || s.ask_settings.scope_open
                || s.runner_open))
    {
        pane = pane.child(bar(s, k, p, layer).pr(meeting_frame.rail_slot(false)));
        if let Some(pill) = generate_pill(s, p) {
            pane = pane.child(
                col()
                    .key("live-generate-pill")
                    .pin(Some(0.0), None, Some(0.0), Some(0.0))
                    .items_center()
                    .pr(meeting_frame.rail_slot(false))
                    .pb(GENERATE_BOTTOM)
                    .child(pill),
            );
        }
    }
    pane
}

#[cfg(test)]
pub(super) fn scene_wait_for_summary(s: &mut State, id: Option<&str>, start_ms: i64) {
    let mut live = Live::scene(Phase::Making, None);
    live.known = s.known_ids();
    live.wall_start = DateTime::from_timestamp_millis(start_ms)
        .unwrap()
        .with_timezone(&Local);
    {
        let mut feed = live.feed.lock().unwrap();
        feed.hint = id.map(str::to_owned);
        feed.transcript = Some(Transcript::Ready);
    }
    s.live = Some(live);
    s.live_open = true;
}

#[cfg(test)]
mod writer_tests {
    #[test]
    fn feed_skip_requires_ready_receipt_and_clears_on_resume() {
        use sidenote::core::notes::{JobState, SummarySkip};
        use std::fs;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("state");
        let folder = temp.path().join("1800000000000-1");
        fs::create_dir(&folder).unwrap();
        let manifest = |status| {
            let value = serde_json::json!({"status":status,"duration_ms":16700});
            fs::write(folder.join("manifest.json"), value.to_string()).unwrap();
        };
        fs::write(folder.join("transcript.ndjson"), "").unwrap();
        manifest("complete");
        let mut feed = Feed::default();
        feed_summary_state(&mut feed, &folder, &root, false, None);
        assert_eq!(feed.summary_skip, None);
        assert!(!root.exists(), "UI read created guard state or a lock");
        for job in [
            JobState::Queued,
            JobState::Running,
            JobState::BackendError {
                next_try_ms: Some(i64::MAX),
                exit: None,
            },
        ] {
            feed_summary_state(&mut feed, &folder, &root, true, Some(&job));
            assert_eq!(feed.summary_skip, None);
        }
        let receipt = root.join("local/recording-guard/1800000000000-1.json");
        fs::create_dir_all(receipt.parent().unwrap()).unwrap();
        fs::write(&receipt, r#"{"short":true,"kept":false}"#).unwrap();
        fs::write(folder.join("final.pending"), "").unwrap();
        for status in ["transcribing", "interrupted", "recording", "starting"] {
            manifest("complete");
            feed_summary_state(&mut feed, &folder, &root, false, None);
            assert_eq!(feed.summary_skip, Some(SummarySkip::Short));
            manifest(status);
            feed_summary_state(&mut feed, &folder, &root, true, Some(&JobState::Empty));
            assert_eq!(feed.summary_skip, None);
        }
        manifest("complete");
        fs::write(&receipt, r#"{"short":true,"kept":true}"#).unwrap();
        feed_summary_state(&mut feed, &folder, &root, false, None);
        assert_eq!(feed.summary_skip, None);
        assert!(!receipt.with_extension("lock").exists());
    }

    use super::*;

    #[test]
    fn replacing_recording_discards_stop_and_rejects_old_reply() {
        let mut first = Live::scene(Phase::Making, None);
        first.notes_response_time = 17;
        let first_id = first.recording_id;
        let mut current = Some(first);
        drop(current.replace(Live::scene(Phase::Recording, None)));
        let second = current.as_mut().unwrap();
        assert_ne!(second.recording_id, first_id);
        assert_eq!(second.notes_response_time, 0);
        second.notes_response_time = 29;
        assert_eq!(second.take_notes_timing(first_id), 0);
        assert_eq!(second.notes_response_time, 29);
        assert_eq!(second.take_notes_timing(second.recording_id), 29);
    }

    #[test]
    fn pending_notes_status_survives_switching_live_meetings() {
        use sidenote::core::meeting_parts;

        const A: &str = "1800000000000-1";
        const B: &str = "1800000000000-2";
        fn view(s: &State, _: &mut rune::Cx<State>) -> El {
            let session = meeting_parts::Meeting {
                id: s.selected.clone().unwrap(),
                phase: meeting_parts::Phase::Ended,
                requested_parts: 1,
                ..Default::default()
            };
            super::super::notes_status::multipart_banner(
                s,
                &session,
                super::super::theme::palette(false),
            )
            .unwrap()
            .element
        }
        let submission = Arc::new(());
        let mut state = State::new();
        state.selected = Some(A.into());
        let mut live = Live::scene(Phase::Making, None).scene_pending(A);
        live.notes_request = Arc::downgrade(&submission);
        state.live = Some(live);
        state
            .pending_notes_submissions
            .insert(A.into(), (submission.clone(), 1));
        let mut rt = rune::Runtime::new(state, view, (360.0, 480.0), rune::Env::default());
        let preparing = |rt: &rune::Runtime<State>| {
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("Preparing notes…"))
        };
        rt.frame(0.0);
        assert!(preparing(&rt));
        rt.update(|s, _| {
            s.live = Some(Live::scene(Phase::Paused, None).scene_pending(B));
            s.selected = Some(B.into());
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!(!preparing(&rt));
        rt.update(|s, _| s.selected = Some(A.into()));
        rt.settle_all();
        rt.frame(0.0);
        assert!(preparing(&rt));
        rt.update(|s, _| s.parts_notes_requested(A, &submission, Ok(None)));
        rt.settle_all();
        rt.frame(0.0);
        assert!(!preparing(&rt));
    }

    #[test]
    fn making_delete_refusal_follows_running_work() {
        use sidenote::core::{
            meeting_delete::Eligibility,
            notes::{JobState, StatusDetail},
        };
        use std::fs;

        crate::test_paths::isolate();
        crate::ui::hex::SKIP_INSTALL_DETECT.set(true);
        const ID: &str = "1890000000000-16";
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join(ID);
        fs::create_dir(&folder).unwrap();
        let manifest = |status: &str| {
            fs::write(
                folder.join("manifest.json"),
                format!(
                    r#"{{"status":"{status}","created_at_ms":1890000000000,"duration_ms":60000}}"#
                ),
            )
            .unwrap();
        };
        manifest("complete");
        fs::write(
            folder.join("english-summary.json"),
            r#"{"title":"Synthetic workshop"}"#,
        )
        .unwrap();
        fs::write(folder.join("notes.md"), "").unwrap();
        let meeting = sidenote::core::Meeting::load_pending(&folder).unwrap();
        let making = || {
            let mut state = State::new();
            state.live = Some(Live::scene(Phase::Making, None).scene_pending(ID));
            state
        };
        let job = |state: JobState| {
            let mut job = StatusDetail::queued();
            job.state = state;
            job
        };

        assert_eq!(making().live_delete_refusal(&meeting), None, "idle Making");

        let mut state = making();
        state.ai_notes.jobs.insert(
            ID.into(),
            job(JobState::BackendError {
                next_try_ms: None,
                exit: None,
            }),
        );
        assert_eq!(
            state.live_delete_refusal(&meeting),
            None,
            "notes job failed"
        );

        let mut state = making();
        state.ai_notes.jobs.insert(ID.into(), job(JobState::Queued));
        assert_eq!(
            state.live_delete_refusal(&meeting),
            None,
            "notes job queued"
        );

        let mut state = making();
        state
            .ai_notes
            .jobs
            .insert(ID.into(), job(JobState::Running));
        assert_eq!(
            state.live_delete_refusal(&meeting),
            None,
            "notes job running"
        );

        let mut state = making();
        state
            .pending_notes_submissions
            .insert(ID.into(), (Arc::new(()), 1));
        assert_eq!(
            state.live_delete_refusal(&meeting),
            None,
            "pending notes submission"
        );

        let request = Arc::new(());
        let mut state = making();
        state.live.as_mut().unwrap().notes_request = Arc::downgrade(&request);
        assert_eq!(
            state.live_delete_refusal(&meeting),
            None,
            "live notes request"
        );

        let mut state = making();
        state.live.as_mut().unwrap().pause_save_pending = true;
        assert_eq!(
            state.live_delete_refusal(&meeting),
            Some(Eligibility::Processing),
            "pause save pending"
        );

        manifest("transcribing");
        assert_eq!(
            making().live_delete_refusal(&meeting),
            Some(Eligibility::Processing),
            "transcript finishing"
        );
        manifest("interrupted");
        fs::write(folder.join("final.pending"), "").unwrap();
        assert_eq!(
            making().live_delete_refusal(&meeting),
            Some(Eligibility::Processing),
            "transcript interrupted"
        );
        manifest("complete");
        fs::remove_file(folder.join("final.pending")).unwrap();

        let mut state = making();
        state.live_notes = TextEdit::new("Draft");
        assert_eq!(
            state.live_delete_refusal(&meeting),
            Some(Eligibility::UnsavedNotes),
            "unsaved notes"
        );

        let mut state = making();
        let mut session = sidenote::core::meeting_parts::Meeting {
            id: ID.into(),
            ..Default::default()
        };
        session.pending_start_ms = Some(1_890_000_000_000);
        state.live.as_mut().unwrap().session = Some(session);
        assert_eq!(
            state.live_delete_refusal(&meeting),
            Some(Eligibility::Recording),
            "pending recording start"
        );
    }

    #[test]
    fn finishing_page_announces_transcript_progress_once() {
        fn view(s: &State, _: &mut rune::Cx<State>) -> El {
            making_view(s, super::super::theme::palette(false), true)
        }

        let mut state = State::new();
        scene_making(&mut state, "transcribing");
        let mut runtime = rune::Runtime::new(state, view, (360.0, 900.0), rune::Env::default());
        runtime.frame(0.0);
        let elements = runtime.elements();
        let text: Vec<_> = elements.iter().filter_map(|e| e.text.as_deref()).collect();
        let transcript_lines: Vec<_> = text
            .iter()
            .copied()
            .filter(|line| line.contains("transcript"))
            .collect();
        assert_eq!(transcript_lines, [hex::stop::FINISHING]);
        assert!(text.contains(&"You can leave this page"));
        assert!(text.contains(&"Recording stopped"));
        assert!(!text.contains(&"Back to meetings"));
        assert!(!text.contains(&"Go to Meetings"));
    }

    #[test]
    fn stopping_and_no_id_making_views_have_no_meetings_text_link() {
        fn stopping(s: &State, _: &mut rune::Cx<State>) -> El {
            let p = super::super::theme::palette(false);
            stopping_view(s, &super::super::theme::kit(&p), p, true)
        }
        fn no_id(s: &State, _: &mut rune::Cx<State>) -> El {
            making_view(s, super::super::theme::palette(false), true)
        }
        let texts = |state: State, view: fn(&State, &mut rune::Cx<State>) -> El| {
            let mut runtime = rune::Runtime::new(state, view, (360.0, 900.0), rune::Env::default());
            runtime.frame(0.0);
            runtime
                .elements()
                .into_iter()
                .filter_map(|e| e.text)
                .collect::<Vec<_>>()
        };
        let stopping_text = texts(State::new(), stopping);
        assert!(
            stopping_text
                .iter()
                .any(|text| text == "You can leave this page")
        );
        assert!(!stopping_text.iter().any(|text| text == "Back to meetings"));
        let mut no_id_state = State::new();
        no_id_state.live = Some(Live::scene(Phase::Making, None));
        let no_id_text = texts(no_id_state, no_id);
        assert!(!no_id_text.iter().any(|text| text == "Go to Meetings"));
        assert!(!no_id_text.iter().any(|text| text == "Back to meetings"));
    }

    #[test]
    fn restart_and_late_summary_preserve_live_notes() {
        use sidenote::{
            core,
            hex_engine::{EngineState, HexError},
        };
        #[cfg(windows)]
        use std::os::windows::process::CommandExt;
        use std::{fs, process::Command};

        // Give State and all of its workers private paths without changing other tests' env.
        if std::env::var_os("SIDENOTE_LIVE_TIMELINE_CHILD").is_none() {
            let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("artifacts")
                .join(format!("live-timeline-{}", std::process::id()));
            fs::create_dir_all(&root).unwrap();
            let thread = std::thread::current();
            let test = thread.name().unwrap();
            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .args(["--exact", test, "--nocapture"])
                .env("SIDENOTE_LIVE_TIMELINE_CHILD", "1")
                .env("APPDATA", root.join("appdata"))
                .env("LOCALAPPDATA", root.join("localappdata"))
                .env("USERPROFILE", root.join("home"))
                .env("SIDENOTE_DATA_DIR", root.join("state"))
                .env("SIDENOTE_STATE_DIR", root.join("state"))
                .env("SIDENOTE_HEX_DIR", root.join("meetings"))
                .env("SIDENOTE_PEERS_DIR", root.join("peers"));
            #[cfg(windows)]
            command.creation_flags(0x08000000);
            let status = command.status().unwrap();
            assert!(status.success(), "isolated live timeline failed");
            return;
        }
        let root = core::meetings_dir();
        let folder = root.join("1794303362394-45464");
        fs::create_dir_all(&folder).unwrap();
        let manifest = |status: &str| {
            fs::write(
                folder.join("manifest.json"),
                serde_json::to_vec(&serde_json::json!({
                    "status": status, "created_at_ms": 1794303362394_i64
                }))
                .unwrap(),
            )
            .unwrap();
        };
        manifest("recording");
        let mut state = State::new();
        let mut live = Live::scene(Phase::Recording, None);
        live.wall_start = DateTime::from_timestamp_millis(1794303362394 + 1000)
            .unwrap()
            .with_timezone(&Local);
        live.feed.lock().unwrap().hint = Some("1794303362394-45464".into());
        live.folder = Some(folder.clone());
        state.live = Some(live);
        state.live_open = true;
        state.live_notes = TextEdit::new("Typed notes must survive");
        let status = |name: &str| EngineState {
            labs: Default::default(),
            running: true,
            version: "test".into(),
            protocol: sidenote::hex_engine::PROTOCOL,
            recording: None,
            meeting_state: name.into(),
            dictating: Some(false),
            capture_state: "idle".into(),
            model: serde_json::from_str("{}").unwrap(),
        };
        manifest("transcribing");
        state.hex.status = Some(Ok(status("transcribing")));
        state.live_sync();
        assert_eq!(state.live.as_ref().unwrap().phase, Phase::Making);
        assert_eq!(making_transcript(&state), Transcript::Finishing);
        assert_eq!(read_transcript_state(&folder), Some(Transcript::Finishing));
        manifest("interrupted");
        fs::write(folder.join("final.pending"), "").unwrap();
        state.hex.status = Some(Err(HexError::HexNotRunning));
        state.live_sync();
        assert_eq!(state.live.as_ref().unwrap().phase, Phase::Making);
        let transcript = read_transcript_state(&folder);
        assert_eq!(transcript, Some(Transcript::Interrupted));
        state.live.as_ref().unwrap().feed.lock().unwrap().transcript = transcript;
        state.hex.status = Some(Ok(status("idle")));
        state.live_sync();
        assert_eq!(state.live.as_ref().unwrap().phase, Phase::Making);
        assert_eq!(making_transcript(&state), Transcript::Interrupted);
        assert_eq!(
            making_transcript(&state).detail(),
            Some(
                "The recorder was restarted. It will finish this transcript when it starts again."
            )
        );
        manifest("complete");
        fs::remove_file(folder.join("final.pending")).unwrap();
        let transcript = read_transcript_state(&folder);
        assert_eq!(transcript, Some(Transcript::Ready));
        state.live.as_ref().unwrap().feed.lock().unwrap().transcript = transcript;
        assert_eq!(
            making_transcript(&state).heading(false),
            "Writing the summary"
        );
        let refresh = |state: &mut State| {
            let options = state.refresh_options();
            state.apply_event(super::super::Event::Refreshed(
                super::super::refresh::Result {
                    transcript: None,
                    generation: core::mutation_generation(),
                    options,
                    data: Some(Box::new(super::super::refresh::Data::read(options))),
                },
            ));
        };
        refresh(&mut state);
        assert!(state.live.is_some());
        state.live.as_mut().unwrap().stopped = Some(Instant::now() - Duration::from_secs(49 * 60));
        state.live.as_mut().unwrap().scene = false;
        state.live.as_mut().unwrap().folder = None;
        assert_eq!(
            making_transcript(&state).heading(true),
            "The summary is taking a while"
        );
        fs::write(
            folder.join("english-summary.json"),
            r#"{"title":"Finished meeting"}"#,
        )
        .unwrap();
        refresh(&mut state);
        assert!(state.live.is_none());
        assert_eq!(state.live_ready.as_deref(), Some("1794303362394-45464"));
        assert_eq!(feed_io::read_notes(&folder), "Typed notes must survive");
        assert_eq!(state.meetings[0].notes, "Typed notes must survive");

        state.live = Some(Live::new(Phase::Making, HashSet::new()));
        state.live.as_mut().unwrap().folder = Some(folder.clone());
        state.live_open = true;
        state.live_notes = TextEdit::new("Notes from the last Stop click");
        state.hex_record_stop(None);
        assert!(
            !state.on_live(),
            "Stop after Hex stopped should release the page"
        );
        assert!(state.live_close());
        assert_eq!(
            feed_io::read_notes(&folder),
            "Notes from the last Stop click"
        );

        // Back leaves the page; completion later must not pull the owner away from the list.
        state.live = Some(Live::new(Phase::Making, HashSet::new()));
        state.live.as_mut().unwrap().folder = Some(folder.clone());
        state.live_open = true;
        state.live_notes = TextEdit::new("Notes saved when leaving");
        state.live_ready = None;
        state.leave_live();
        assert!(!state.on_live());
        assert_eq!(feed_io::read_notes(&folder), "Notes saved when leaving");
        state.live_scanned();
        assert!(state.live.is_none());
        assert!(state.live_ready.is_none());
    }

    #[test]
    fn no_id_never_matches_without_hex_id_or_manifest_start() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("artifacts/live-match-test")
            .join("1794303362394-45464");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("english-summary.json"), "{}").unwrap();
        let mut meeting = sidenote::core::Meeting::load(&root).unwrap();
        let mut live = Live::scene(Phase::Making, None);
        live.wall_start = DateTime::from_timestamp_millis(1794303362394 + 120_000)
            .unwrap()
            .with_timezone(&Local);
        assert!(!live.matches_meeting(&meeting));
        live.wall_start += chrono::Duration::milliseconds(1);
        assert!(!live.matches_meeting(&meeting));
        live.wall_start -= chrono::Duration::milliseconds(1);
        meeting.device = Some("peer".into());
        assert!(!live.matches_meeting(&meeting));
    }

    #[test]
    fn save_warning_tells_the_truth_about_recording_and_backups() {
        for recording in [false, true] {
            for recovered in [false, true] {
                let warning = save_warning(recording, recovered);
                assert_eq!(warning.contains("still recording"), recording);
                assert_eq!(warning.contains("saved a backup copy"), recovered);
                assert!(warning.contains("Copy your notes now"));
                assert!(warning.contains("Do not close Sidenote yet"));
            }
        }
    }

    #[test]
    fn close_requires_the_latest_text_to_be_durable_and_the_queue_drained() {
        let mut live = Live::scene(Phase::Starting, None);
        assert!(live.can_close(""));
        live.saving = Saving::Failed("disk full".into());
        assert!(!live.can_close("draft"));
        live.saved = "older notes".into();
        assert!(!live.can_close(""));
        live.recovered = Some("draft".into());
        assert!(live.can_close("draft"));
        assert!(!live.can_close("newer draft"));
        live.saved = "newer draft".into();
        live.queued.push_back("old draft".into());
        assert!(!live.can_close("newer draft"));
        live.queued.clear();
        assert!(live.can_close("newer draft"));
    }

    #[test]
    fn a_previous_pending_meeting_cannot_replace_the_current_live_meeting() {
        let root = std::env::temp_dir().join(format!(
            "notes-live-match-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("english-summary.json"), "{}").unwrap();
        let mut meeting = sidenote::core::Meeting::load(&root).unwrap();
        let mut live = Live::scene(Phase::Making, None);
        meeting.started = Some(live.wall_start - chrono::Duration::minutes(20));
        assert!(!live.matches_meeting(&meeting));
        meeting.started = Some(live.wall_start);
        assert!(!live.matches_meeting(&meeting));
        live.folder = Some(PathBuf::from("1234-1"));
        assert!(!live.matches_meeting(&meeting));
        meeting.id = "1234-1".into();
        meeting.started = None;
        assert!(live.matches_meeting(&meeting));
        meeting.device = Some("peer".into());
        assert!(!live.matches_meeting(&meeting));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn reverting_text_still_flushes_after_an_older_queued_save() {
        let mut live = Live::scene(Phase::Recording, None);
        live.saved = "original".into();
        live.queued.push_back("edited".into());
        assert!(live.needs_save("original"));
        live.queued.push_back("original".into());
        assert!(!live.needs_save("original"));
    }

    #[test]
    fn close_drains_queued_saves_before_stop() {
        let writer = NoteWriter::new(None).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        for message in ["first save", "failed save", "last save", "stop"] {
            let tx = tx.clone();
            writer
                .tx
                .send(Box::new(move || {
                    tx.send(message).unwrap();
                }))
                .unwrap();
        }
        assert!(writer.drain(Duration::from_secs(1)));
        assert_eq!(
            rx.try_iter().collect::<Vec<_>>(),
            ["first save", "failed save", "last save", "stop"]
        );
    }

    fn close_fixture() -> (tempfile::TempDir, State) {
        let root = tempfile::tempdir().unwrap();
        let mut state = State::new();
        state.store.root = root.path().to_owned();
        let mut live = Live::new(Phase::Recording, HashSet::new());
        live.folder = Some(root.path().to_owned());
        live.notes_loaded = true;
        state.live = Some(live);
        state.live_notes = TextEdit::new("The latest draft");
        (root, state)
    }

    #[test]
    fn close_failed_without_a_pending_stop_keeps_the_transcript_section() {
        use super::super::view;
        let (_root, mut state) = close_fixture();
        state.live.as_mut().unwrap().close_failed = true;
        assert!(!state.hex_stop_pending());
        state.live.as_mut().unwrap().tab = LiveTab::Transcript;
        state.live_open = true;
        let mut rt = rune::Runtime::new(state, view, (360.0, 480.0), rune::Env::default());
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("live-transcript-surface").is_some());
    }

    /// A real (non-scene) meeting reads its feed for the timer. The tab must not hold it.
    #[test]
    fn transcript_tab_opens_while_recording_and_while_paused() {
        use super::super::view;
        use sidenote::core::meeting_parts::{Meeting, Part, Phase as Saved};
        for (phase, saved) in [
            (Phase::Recording, Saved::Recording),
            (Phase::Recording, Saved::Paused),
            (Phase::Paused, Saved::Paused),
        ] {
            for words in [false, true] {
                let (done, opened) = mpsc::channel();
                thread::spawn(move || {
                    crate::test_paths::isolate();
                    let (_root, mut state) = close_fixture();
                    let live = state.live.as_mut().unwrap();
                    live.phase = phase;
                    live.session = Some(Meeting {
                        id: "1800000000000-1".into(),
                        phase: saved,
                        parts: vec![Part {
                            id: "1800000000000-1".into(),
                            started_ms: 1_800_000_000_000,
                            duration_ms: 5_000,
                        }],
                        ..Default::default()
                    });
                    if words {
                        let mut feed = live.feed.lock().unwrap();
                        feed.lines = vec![LiveLine {
                            seconds: 1,
                            subsec_ms: None,
                            you: true,
                            speaker: None,
                            text: "Invented words".into(),
                        }];
                        feed.last_words = Some(Instant::now());
                    }
                    state.live_open = true;
                    let mut rt =
                        rune::Runtime::new(state, view, (900.0, 700.0), rune::Env::default());
                    rt.settle_all();
                    rt.frame(0.0);
                    rt.click("live-view-transcript");
                    rt.settle_all();
                    rt.frame(0.0);
                    let _ = done.send(rt.find("live-transcript-surface").is_some());
                });
                assert_eq!(
                    opened.recv_timeout(Duration::from_secs(30)),
                    Ok(true),
                    "{phase:?} {saved:?} words={words}"
                );
            }
        }
    }

    #[test]
    fn stuck_save_closes_with_an_independent_copy_of_the_latest_text() {
        let (root, mut state) = close_fixture();
        let (release, blocked) = mpsc::channel();
        state.live_work(move || {
            let _ = blocked.recv_timeout(Duration::from_secs(2));
        });
        state.live_notes = TextEdit::new("An earlier draft");
        state.live_flush();
        state.live_notes = TextEdit::new("The latest draft");
        assert!(state.live_close_after(Duration::ZERO));
        let copy = std::fs::read_dir(root.path().join("unsaved-notes"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), "The latest draft");
        release.send(()).unwrap();
        assert!(
            state
                .live_writer
                .take()
                .unwrap()
                .drain(Duration::from_secs(1))
        );
        assert_eq!(std::fs::read_to_string(copy).unwrap(), "The latest draft");
    }

    #[test]
    fn panicked_worker_wakes_the_page_and_keeps_a_close_copy() {
        let (root, mut state) = close_fixture();
        let (wake, woken) = mpsc::channel();
        state.waker = Some(Arc::new(move || {
            let _ = wake.send(());
        }));
        state.live_work(|| panic!("simulated writer panic"));
        woken.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(state.live_writer.as_ref().unwrap().stopped());
        assert!(state.live_close_after(Duration::ZERO));
        assert!(matches!(
            &state.live.as_ref().unwrap().saving,
            Saving::Failed(message) if message == WRITER_STOPPED
        ));
        assert_eq!(
            state.live.as_ref().unwrap().recovered.as_deref(),
            Some("The latest draft")
        );
        assert_eq!(
            std::fs::read_dir(root.path().join("unsaved-notes"))
                .unwrap()
                .count(),
            1
        );
    }

    #[test]
    fn close_after_writer_panic_writes_recovery_off_thread() {
        let (root, mut state) = close_fixture();
        let (wake, woken) = mpsc::channel();
        state.waker = Some(Arc::new(move || {
            let _ = wake.send(());
        }));
        state.live_work(|| panic!("simulated writer panic"));
        woken.recv_timeout(Duration::from_secs(1)).unwrap();

        let closing_thread = thread::current().id();
        let closed = state.live_close_after_with(Duration::ZERO, move |text, path| {
            assert_ne!(thread::current().id(), closing_thread);
            feed_io::preserve_notes(None, text, path).is_ok()
        });
        assert!(closed);
        let copies = std::fs::read_dir(root.path().join("unsaved-notes")).unwrap();
        let paths: Vec<_> = copies.map(|entry| entry.unwrap().path()).collect();
        assert_eq!(paths.len(), 1);
        assert_eq!(
            std::fs::read_to_string(&paths[0]).unwrap(),
            "The latest draft"
        );
    }

    #[test]
    fn panic_marks_the_next_edit_failed_until_it_is_retried() {
        let (root, mut state) = close_fixture();
        let (wake, woken) = mpsc::channel();
        state.waker = Some(Arc::new(move || {
            let _ = wake.send(());
        }));
        state.live_work(|| panic!("simulated writer panic"));
        woken.recv_timeout(Duration::from_secs(1)).unwrap();
        state.waker = None;
        state.live_notes = TextEdit::new("A new edit");
        assert!(state.live_tick());
        assert!(state.live_writer.is_none());
        assert!(matches!(
            &state.live.as_ref().unwrap().saving,
            Saving::Failed(message) if message == WRITER_STOPPED
        ));
        assert!(state.live_close_after(Duration::from_secs(1)));
        assert_eq!(feed_io::read_notes(root.path()), "A new edit");
    }

    #[test]
    fn closed_channel_uses_recovery_or_keeps_the_notes_on_screen() {
        for blocked in [false, true] {
            let (root, mut state) = close_fixture();
            if blocked {
                std::fs::write(root.path().join("unsaved-notes"), "blocked").unwrap();
            }
            let (tx, rx) = mpsc::channel();
            drop(rx);
            state.live_writer = Some(NoteWriter {
                tx,
                stopped: Arc::new(AtomicBool::new(false)),
            });
            assert_eq!(state.live_close_after(Duration::ZERO), !blocked);
            assert_eq!(state.on_live(), blocked);
            let live = state.live.as_ref().unwrap();
            assert_eq!(live.close_failed, blocked);
            assert_eq!(
                live.recovered.as_deref(),
                (!blocked).then_some("The latest draft")
            );
            assert_eq!(state.live_notes.text, "The latest draft");
            assert!(state.live_writer.is_none());
        }
    }

    #[test]
    fn a_quiet_close_that_fails_keeps_the_notes_and_the_page() {
        let (root, mut state) = close_fixture();
        std::fs::write(root.path().join("unsaved-notes"), "blocked").unwrap();
        let (tx, rx) = mpsc::channel();
        drop(rx);
        state.live_writer = Some(NoteWriter {
            tx,
            stopped: Arc::new(AtomicBool::new(false)),
        });
        state.selected = Some("synthetic".into());
        state.question = TextEdit::new("A synthetic question");
        assert!(!state.live_try_close(Duration::ZERO, write_recovery));
        assert!(state.live.as_ref().unwrap().close_failed);
        assert_eq!(state.live_notes.text, "The latest draft");
        assert_eq!(state.selected.as_deref(), Some("synthetic"));
        assert_eq!(state.question.text, "A synthetic question");
        assert!(!state.live_open);
    }

    #[test]
    fn slow_work_within_the_close_limit_saves_to_the_meeting_folder() {
        let (root, mut state) = close_fixture();
        state.live_work(|| thread::sleep(Duration::from_millis(20)));
        assert!(state.live_close_after(Duration::from_secs(1)));
        assert_eq!(feed_io::read_notes(root.path()), "The latest draft");
        assert!(!root.path().join("unsaved-notes").exists());
    }

    struct CloseRecoveryTimeoutGuard(Option<Duration>);

    impl CloseRecoveryTimeoutGuard {
        fn set(timeout: Option<Duration>) -> Self {
            Self(CLOSE_RECOVERY_TIMEOUT.replace(timeout))
        }
    }

    impl Drop for CloseRecoveryTimeoutGuard {
        fn drop(&mut self) {
            CLOSE_RECOVERY_TIMEOUT.set(self.0);
        }
    }

    #[test]
    fn close_bounds_failed_start_retirement() {
        use sidenote::core::meeting_parts::{Meeting, read};

        for stalled in [true, false] {
            let (root, mut state) = close_fixture();
            state.live_notes = TextEdit::new("");
            let meeting = Meeting {
                id: "1890000000000-16".into(),
                pending_start_ms: Some(123),
                ..Default::default()
            };
            meeting.save(root.path()).unwrap();
            let live = state.live.as_mut().unwrap();
            live.start_failed = true;
            live.session = Some(meeting.clone());
            let path = root.path().to_owned();
            let (release, blocked) = mpsc::channel();
            let (wake, woken) = mpsc::channel();
            state.waker = Some(Arc::new(move || {
                let _ = wake.send(());
            }));
            parts::RETIRE_ROOT.set(Some(Box::new(move || {
                if stalled {
                    let _ = blocked.recv_timeout(Duration::from_secs(5));
                }
                path
            })));
            let _timeout = CloseRecoveryTimeoutGuard::set(stalled.then_some(Duration::ZERO));
            let start = Instant::now();
            assert!(state.live_close_after(Duration::ZERO));
            if stalled {
                assert!(start.elapsed() < Duration::from_secs(2));
                let saved = read(root.path(), &meeting.id).unwrap().unwrap();
                assert_eq!(saved.pending_start_ms, Some(123));
                release.send(()).unwrap();
                woken.recv_timeout(Duration::from_secs(5)).unwrap();
            } else {
                assert!(state.live.is_none());
            }
            assert!(read(root.path(), &meeting.id).unwrap().is_none());
        }
    }

    #[test]
    fn late_close_recovery_clears_close_failed_and_allows_closing_without_a_duplicate_copy() {
        let (root, mut state) = close_fixture();
        let (wake, woken) = mpsc::channel();
        state.waker = Some(Arc::new(move || {
            let _ = wake.send(());
        }));
        let (tx, rx) = mpsc::channel();
        drop(rx);
        state.live_writer = Some(NoteWriter {
            tx,
            stopped: Arc::new(AtomicBool::new(false)),
        });

        let (started_tx, started_rx) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        {
            let _timeout = CloseRecoveryTimeoutGuard::set(Some(Duration::ZERO));
            let closed = state.live_close_after_with(Duration::ZERO, move |text, path| {
                let _ = started_tx.send(());
                let _ = blocked.recv();
                feed_io::preserve_notes(None, text, path).is_ok()
            });
            assert!(!closed);
        }
        assert!(state.live.as_ref().unwrap().close_failed);

        started_rx.recv().unwrap();
        release.send(()).unwrap();
        woken.recv().unwrap();

        assert!(state.live_saved());
        assert!(!state.live.as_ref().unwrap().close_failed);
        assert!(state.live.as_ref().unwrap().can_close("The latest draft"));
        let (tx, _rx) = mpsc::channel();
        state.live_writer = Some(NoteWriter {
            tx,
            stopped: Arc::new(AtomicBool::new(true)),
        });
        assert!(state.live_close_after(Duration::ZERO));
        let copies: Vec<_> = std::fs::read_dir(root.path().join("unsaved-notes"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(copies.len(), 1);
        assert_eq!(
            std::fs::read_to_string(&copies[0]).unwrap(),
            "The latest draft"
        );
    }

    fn explicit_caps(state: &mut State) {
        use sidenote::hex_engine::{Capabilities, Feature, Support};
        state.hex_set_caps(Capabilities::from([(
            Feature::ConfirmedStartId,
            Support::Supported,
        )]));
    }

    fn flip_fixture() -> State {
        let mut state = State::new();
        let mut live = Live::new(Phase::Recording, HashSet::new());
        live.notes_loaded = true;
        state.live = Some(live);
        state.live_open = true;
        state.live_notes = TextEdit::new("");
        state
    }

    #[test]
    fn explicit_flip_bumps_version_so_inferred_lookups_cannot_publish() {
        let mut state = flip_fixture();
        state.live_tick();
        // A lookup starting now snapshots this generation before resolving.
        let generation = state.live.as_ref().unwrap().feed.lock().unwrap().version;
        explicit_caps(&mut state);
        state.live_tick();
        let after = state.live.as_ref().unwrap().feed.lock().unwrap().version;
        assert!(
            after > generation,
            "the flip must bump feed.version so generation {generation} cannot publish"
        );
    }

    #[test]
    fn inferred_folder_drops_on_flip_and_save_recovers() {
        let root = tempfile::tempdir().unwrap();
        let mut state = flip_fixture();
        state.store.root = root.path().to_owned();
        let inferred = root.path().join("inferred-folder");
        {
            let live = state.live.as_mut().unwrap();
            let mut feed = live.feed.lock().unwrap();
            feed.folder = Some(inferred.clone());
            feed.folder_source = FolderSource::Inferred;
        }
        // Legacy mode adopts the time-inferred folder onto the page.
        state.live_tick();
        {
            let live = state.live.as_ref().unwrap();
            assert_eq!(live.folder.as_ref(), Some(&inferred));
            assert!(live.folder_is_inferred());
        }
        explicit_caps(&mut state);
        state.live_tick();
        {
            let live = state.live.as_ref().unwrap();
            assert!(live.folder.is_none(), "inferred page folder must go");
            assert!(live.feed.lock().unwrap().folder.is_none());
        }
        // With no id hint the next save cannot resolve explicitly, so it recovers.
        state.live_notes = TextEdit::new("unsaved draft");
        let work = state.capture_live_work();
        state.live_flush();
        work.try_recv().expect("save queued")();
        drop(work);
        state.live_writer = None;
        state.live_saved();
        let live = state.live.as_ref().unwrap();
        assert!(live.folder.is_none());
        assert_eq!(live.recovered.as_deref(), Some("unsaved draft"));
        assert_eq!(
            std::fs::read_dir(root.path().join("unsaved-notes"))
                .unwrap()
                .count(),
            1
        );
    }

    #[test]
    fn bound_folder_survives_explicit_flip() {
        let mut state = flip_fixture();
        let bound = PathBuf::from("bound-folder");
        {
            let live = state.live.as_mut().unwrap();
            let mut feed = live.feed.lock().unwrap();
            feed.folder = Some(PathBuf::from("inferred-folder"));
            feed.folder_source = FolderSource::Inferred;
        }
        // The page first adopts the inferred folder, then a binding (as parts.rs does)
        // replaces it without knowing about inference.
        state.live_tick();
        state.live.as_mut().unwrap().folder = Some(bound.clone());
        let before = state.live.as_ref().unwrap().feed.lock().unwrap().version;
        explicit_caps(&mut state);
        state.live_tick();
        let live = state.live.as_ref().unwrap();
        assert_eq!(live.folder.as_ref(), Some(&bound));
        assert!(!live.folder_is_inferred());
        assert!(live.feed.lock().unwrap().folder.is_none());
        assert!(live.feed.lock().unwrap().version > before);
    }

    #[test]
    fn explicit_feed_folder_survives_flip() {
        let mut state = flip_fixture();
        let explicit = PathBuf::from("explicit-folder");
        {
            let live = state.live.as_mut().unwrap();
            let mut feed = live.feed.lock().unwrap();
            feed.folder = Some(explicit.clone());
            feed.folder_source = FolderSource::Explicit;
        }
        explicit_caps(&mut state);
        state.live_tick();
        let live = state.live.as_ref().unwrap();
        assert_eq!(live.feed.lock().unwrap().folder.as_ref(), Some(&explicit));
        assert_eq!(live.folder.as_ref(), Some(&explicit));
        assert!(!live.folder_is_inferred());
    }

    #[test]
    fn missing_source_survives_a_failed_catalog_read() {
        fn catalog_entry(dir: &std::path::Path, id: &str) -> CatalogMeeting {
            let folder = dir.join(id);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("english-summary.json"), "{}").unwrap();
            CatalogMeeting::load(&folder).unwrap()
        }
        fn waiting_state(store_root: &std::path::Path, id: &str) -> State {
            let mut state = State::new();
            state.store.root = store_root.to_owned();
            let mut live = Live::new(Phase::Making, HashSet::new());
            live.folder = Some(PathBuf::from(id));
            state.live = Some(live);
            state.live_open = true;
            state.live_notes = TextEdit::new("");
            state
        }
        let id = "1794303362394-45464";
        let store_root = tempfile::tempdir().unwrap();
        let catalog_dir = tempfile::tempdir().unwrap();
        let entry = catalog_entry(catalog_dir.path(), id);

        // (a) A known refresh that lists the meeting keeps the wait.
        let mut state = waiting_state(store_root.path(), id);
        state.meetings = vec![entry.clone()];
        state.cancel_missing_summary(true, std::slice::from_ref(&entry), &[]);
        assert!(
            state.live.is_some(),
            "a known refresh listing the meeting must not cancel the wait"
        );
        assert!(!state.live.as_ref().unwrap().source_lost);
        assert!(state.live.as_ref().unwrap().source_seen);

        // (b) A failed refresh with an empty catalog does not cancel.
        state.meetings = Vec::new();
        state.cancel_missing_summary(false, &[], &[]);
        assert!(
            state.live.is_some(),
            "a failed catalog read must not cancel the wait"
        );
        assert!(!state.live.as_ref().unwrap().source_lost);

        // (c) The next known refresh without the meeting cancels the wait.
        state.cancel_missing_summary(true, &[], &[]);
        assert!(
            state.live.is_none(),
            "a known refresh missing a previously seen source must cancel the wait"
        );

        // A source that was never seen does not cancel.
        let mut unseen = waiting_state(store_root.path(), id);
        unseen.meetings = Vec::new();
        unseen.cancel_missing_summary(true, &[], &[]);
        assert!(
            unseen.live.is_some(),
            "a source that was never seen must not cancel the wait"
        );
        assert!(!unseen.live.as_ref().unwrap().source_lost);

        // Listed while recording, then the first refresh after Stop fails: still cancels later.
        let mut early = waiting_state(store_root.path(), id);
        early.live.as_mut().unwrap().phase = Phase::Recording;
        early.meetings = vec![entry.clone()];
        early.cancel_missing_summary(true, std::slice::from_ref(&entry), &[]);
        early.live.as_mut().unwrap().phase = Phase::Making;
        early.cancel_missing_summary(false, &[], &[]);
        assert!(
            early.live.is_some(),
            "a failed catalog read must not cancel the wait"
        );
        early.meetings = Vec::new();
        early.cancel_missing_summary(true, &[], &[]);
        assert!(
            early.live.is_none(),
            "a source listed before Stop and lost during a failed read must cancel the wait"
        );

        // A good read that failed to open any folder does not cancel a seen source.
        let mut unread = waiting_state(store_root.path(), id);
        unread.live.as_mut().unwrap().source_seen = true;
        let folder = sidenote::core::meetings_dir().join(id);
        unread.cancel_missing_summary(true, &[], std::slice::from_ref(&folder));
        assert!(
            unread.live.is_some(),
            "a source folder the refresh could not read must not cancel the wait"
        );
        unread.cancel_missing_summary(true, &[], &[PathBuf::from("local/meeting-parts")]);
        assert!(
            unread.live.is_some(),
            "an unreadable meeting-parts folder must not cancel the wait"
        );
    }

    #[test]
    fn empty_editor_placeholder_matches_benchmark() {
        use super::super::view;
        for (phase, start_failed, evidenced, expected) in [
            (
                Phase::Starting,
                false,
                false,
                "\u{2009}Write here, or just talk",
            ),
            (
                Phase::Recording,
                false,
                true,
                "\u{2009}Write here, or just talk",
            ),
            (Phase::Paused, false, false, "\u{2009}Write notes\u{2026}"),
            (Phase::Starting, true, false, "\u{2009}Write notes\u{2026}"),
        ] {
            let (_root, mut state) = close_fixture();
            state.live_notes = TextEdit::new("");
            state.live_open = true;
            if let Some(live) = state.live.as_mut() {
                live.phase = phase;
                live.scene = false;
                live.start_failed = start_failed;
                if evidenced {
                    let mut feed = live.feed.lock().unwrap();
                    feed.lines = vec![LiveLine {
                        seconds: 1,
                        subsec_ms: None,
                        you: true,
                        speaker: None,
                        text: "Listening".into(),
                    }];
                    feed.last_words = Some(Instant::now());
                }
            }
            let mut rt = rune::Runtime::new(state, view, (1280.0, 900.0), rune::Env::default());
            rt.settle_all();
            rt.frame(0.0);
            let tree = rt.accessibility_tree();
            let placeholder = tree
                .nodes
                .iter()
                .find(|(_, node)| node.author_id() == Some("live-notes-input"))
                .and_then(|(_, node)| node.placeholder());
            assert_eq!(
                placeholder,
                Some(expected),
                "{phase:?} failed={start_failed}"
            );
        }
    }

    #[test]
    fn start_failure_keeps_unsaved_text_without_recording_state() {
        use super::super::view;
        use sidenote::core::meeting_parts::Meeting;
        let (_root, mut state) = close_fixture();
        let draft = "Notes written before microphone error";
        state.live_notes = TextEdit::new(draft);
        state.live_open = true;
        let meeting = Meeting {
            id: "1890000000000-42".into(),
            pending_start_ms: Some(123),
            ..Default::default()
        };
        if let Some(live) = state.live.as_mut() {
            live.phase = Phase::Starting;
            live.scene = false;
            live.saved.clear();
            live.session = Some(meeting);
        }
        let reason = "No microphone found";
        state.hex_retire_start(reason);
        let mut rt = rune::Runtime::new(state, view, (1280.0, 900.0), rune::Env::default());
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.state.on_live());
        assert_eq!(rt.state.live_notes.text, draft);
        assert_eq!(rt.state.hex.error, Some(reason));
        assert_eq!(
            RecordingStatus::for_live(&rt.state, rt.state.live.as_ref()),
            RecordingStatus::StartFailed
        );
        assert_eq!(
            derive(&rt.state, Some("1890000000000-42")).state,
            MeetingState::Idle
        );
        assert!(rt.find("meeting-pause").is_none());
        assert!(rt.find("recording-pill-time").is_none());
    }

    #[test]
    fn ctrl_n_twice_and_while_recording_keeps_active_live() {
        use super::super::{nav, view};
        for phase in [Phase::Starting, Phase::Recording] {
            let (_root, mut state) = close_fixture();
            crate::ui::updates::settings_fixture(&mut state);
            let draft = "Keep this active recording";
            state.live_notes = TextEdit::new(draft);
            state.live_open = true;
            if let Some(live) = state.live.as_mut() {
                live.phase = phase;
                live.scene = false;
            }
            let before_id = state.live.as_ref().map(|live| live.recording_id);
            let mut rt = rune::Runtime::new(state, view, (1280.0, 900.0), rune::Env::default());
            rt.settle_all();
            rt.frame(0.0);
            rt.update(nav::start_meeting_key);
            assert_eq!(
                rt.state.live.as_ref().map(|live| live.recording_id),
                before_id
            );
            assert_eq!(rt.state.live.as_ref().map(|live| live.phase), Some(phase));
            assert_eq!(rt.state.live_notes.text, draft);
            assert!(rt.state.toast.is_some());
        }
    }

    #[test]
    fn mark_screen_button_on_live_and_paused() {
        use super::super::view;
        fn element(rt: &rune::Runtime<State>, key: &str) -> rune::ElementInfo {
            rt.elements()
                .into_iter()
                .find(|el| !el.exiting && el.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("missing {key}"))
        }
        for phase in [Phase::Recording, Phase::Paused] {
            for width in [390.0, 1280.0] {
                for dark in [false, true] {
                    let (_root, mut state) = close_fixture();
                    crate::ui::updates::settings_fixture(&mut state);
                    state.live_open = true;
                    state.config.features.annotations = true;
                    state.hex.status =
                        Some(Ok(crate::ui::ask_switch_tests::hex_engine_recording()));
                    state.annotation_recording_available(true);
                    if let Some(live) = state.live.as_mut() {
                        live.phase = phase;
                        live.scene = false;
                    }
                    let mut rt =
                        rune::Runtime::new(state, view, (width, 820.0), rune::Env::default());
                    rt.set_system_dark(dark);
                    rt.settle_all();
                    rt.frame(0.0);
                    let mark = element(&rt, "live-mark-screen");
                    assert_eq!(mark.label.as_deref(), Some("Mark the screen"));
                    assert_eq!(mark.help.as_deref(), Some("Mark the screen"));
                    let back = element(&rt, "live-back").rect;
                    assert!(back[0] + back[2] <= mark.rect[0]);
                    assert!(mark.rect[0] + mark.rect[2] <= width);
                }
            }
        }
        let (_root, mut state) = close_fixture();
        crate::ui::updates::settings_fixture(&mut state);
        state.live_open = true;
        state.config.features.annotations = false;
        state.hex.status = Some(Ok(crate::ui::ask_switch_tests::hex_engine_recording()));
        state.annotation_recording_available(true);
        let mut rt = rune::Runtime::new(state, view, (1280.0, 820.0), rune::Env::default());
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("live-mark-screen").is_none());
        rt.update(|s, _| {
            s.config.features.annotations = true;
            s.hex.status = None;
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("live-mark-screen").is_none());
        rt.update(|s, _| {
            s.hex.status = Some(Ok(crate::ui::ask_switch_tests::hex_engine_recording()));
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!(!rt.state.annotation_record_busy());
        rt.click("live-mark-screen");
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.state.annotation_record_busy());
        assert!(element(&rt, "live-mark-screen").disabled);
        for key in [rune::Key::Enter, rune::Key::Text(" ".into())] {
            rt.update(|s, _| {
                s.apply_event(crate::ui::Event::Annotations(
                    crate::ui::annotations::Msg::Recording(Ok(())),
                ));
            });
            rt.settle_all();
            rt.frame(0.0);
            assert!(!rt.state.annotation_record_busy());
            rt.update(|_, tx| tx.focus("live-mark-screen", true));
            rt.frame(0.0);
            assert!(element(&rt, "live-mark-screen").focused);
            rt.key(rune::KeyEvent {
                key,
                mods: rune::Mods::default(),
            });
            rt.settle_all();
            rt.frame(0.0);
            assert!(rt.state.annotation_record_busy());
            assert!(element(&rt, "live-mark-screen").disabled);
        }
    }

    #[test]
    fn mark_screen_button_times_and_stops_a_recording() {
        use super::super::view;
        fn element(rt: &rune::Runtime<State>, key: &str) -> rune::ElementInfo {
            rt.elements()
                .into_iter()
                .find(|el| !el.exiting && el.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("missing {key}"))
        }
        fn show(rt: &mut rune::Runtime<State>, elapsed_ms: Option<u64>) -> rune::ElementInfo {
            rt.update(|s, _| s.annotation_capture_fixture(elapsed_ms));
            rt.settle_all();
            rt.frame(0.0);
            element(rt, "live-mark-screen")
        }
        for width in [390.0, 1280.0] {
            for dark in [false, true] {
                let (_root, mut state) = close_fixture();
                crate::ui::updates::settings_fixture(&mut state);
                state.live_open = true;
                state.config.features.annotations = true;
                state.hex.status = None;
                if let Some(live) = state.live.as_mut() {
                    live.scene = false;
                }
                let mut rt = rune::Runtime::new(state, view, (width, 820.0), rune::Env::default());
                rt.set_system_dark(dark);
                let first = show(&mut rt, Some(42_000));
                assert!(!rt.state.can_start_annotation());
                assert_eq!(first.label.as_deref(), Some("Stop marking the screen"));
                assert_eq!(first.role, "button");
                assert!(
                    rt.elements()
                        .iter()
                        .any(|e| e.text.as_deref() == Some("0:42"))
                );
                for elapsed_ms in [43_000, 611_000, 3_661_000] {
                    let later = show(&mut rt, Some(elapsed_ms));
                    assert_eq!(later.rect, first.rect);
                    assert_eq!(later.label, first.label);
                }
                let back = element(&rt, "live-back").rect;
                assert!(back[0] + back[2] <= first.rect[0]);
                assert!(first.rect[0] + first.rect[2] <= width);
                rt.click("live-mark-screen");
                assert_eq!(rt.state.annotation_capture_requests(), [true]);

                let saving = show(&mut rt, None);
                assert_eq!(saving.label.as_deref(), Some("Saving the pictures…"));
                assert_eq!(saving.role, "status");
                assert!(saving.disabled);
                assert!(back[0] + back[2] <= saving.rect[0]);
                assert!(saving.rect[0] + saving.rect[2] <= width);
            }
        }
    }
}

#[cfg(test)]
#[path = "live/layout.rs"]
mod layout;
#[path = "live/meeting_state.rs"]
mod meeting_state;
#[path = "live/parts.rs"]
mod parts;
pub(super) use parts::PART_FINISHING_WAIT;
#[path = "live/parts_scene.rs"]
mod parts_scene;
pub(super) use parts_scene::{
    isolation as parts_isolation, pre_recording as parts_pre_recording,
    scene_over as parts_scene_over,
};
#[path = "live/recording_control.rs"]
mod recording_control;
#[cfg(test)]
pub(super) use meeting_state::recording_elapsed_secs;
#[cfg(test)]
pub(super) use meeting_state::{Control, MeetingState, controls, derive, saved_elapsed_ms};
pub(super) use parts_scene::scene as parts_scene;
pub(super) fn paused_live_id(s: &State) -> Option<String> {
    State::paused_live_id(s)
}
pub(super) use recording_control::{
    RecordingStatus, generate_pill, generate_pill_in_stack, generate_pill_shown,
    live_ask_bar_mounted, live_status_line, parts_control, status as parts_status,
};
