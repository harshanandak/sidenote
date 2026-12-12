//! The Hex engine in the Sidenote window: the status the sidebar and the top right show, and a
//! Hex page with the model, the vocabulary and the settings in sections. Starting and stopping a
//! recording is the New meeting flow in `nav` and `live`.
//!
//! No call here runs on the UI thread. Status comes from the engine's `StatusWatcher`, which a
//! forwarder thread owns. Every other call runs on a short thread and comes back as a `Msg`.
use super::{
    Event, State, roles,
    theme::Palette,
    widgets::{badge, hairline, pressable, scroll},
};
mod connection;
mod meeting_languages;
mod readable;
pub(super) mod settings;
mod setup;
#[path = "hex/connection/stop.rs"]
pub(super) mod stop;
use rune::{Color, El, Key, KeyEvent, TextEdit, Tx, Waker, col, row};
use rune_kit::{Kit, Select, SelectAppearance, Switch, TextInput};
use serde_json::Value;
pub use settings::{
    nav_docked, nav_open, sidebar as settings_sidebar, tick as settings_tick, toggle_nav,
};
use sidenote::core::RecorderChoice;
use sidenote::core::meeting_parts::{Meeting, PendingStartRecovery};
use sidenote::hex_engine::{
    AudioRetention, Capabilities, EngineState, Feature, HexEngine, HexError, ModelInfo, ModelState,
    RecordStopResult, Recording, Setting, StartFailure, StartOutcome, StatusSample, Support,
    VocabularyEntry, sample_status,
};
use sidenote::hex_install::{Installation, State as InstallState};
use std::{
    collections::{HashMap, HashSet},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError, Sender, TryRecvError},
    },
    thread,
    time::{Duration, Instant, SystemTime},
};
#[cfg(windows)]
use windows_sys::Win32::UI::WindowsAndMessaging::{IsIconic, IsWindowVisible};

/// How long after a failed capability lookup the next status sample may try again.
const CAPS_RETRY: Duration = Duration::from_secs(30);
/// How long after a failed automatic Meetings enable the next lease may try again.
const MEETINGS_AUTO_RETRY: Duration = Duration::from_secs(60);
/// How often the forwarder looks for a visibility change while the window is visible.
const FORWARD_TICK: Duration = Duration::from_millis(500);

// ---- automatic Hex launch -------------------------------------------------------------------

/// At most one launch per cooldown and three launches per app session.
pub(super) const AUTO_LAUNCH_COOLDOWN: Duration = Duration::from_secs(120);
pub(super) const AUTO_LAUNCH_MAX: u32 = 3;
pub(super) const STARTING_RECORDER: &str = "Starting the recorder…";
pub(super) const RECORDER_DID_NOT_START: &str = "The recorder did not start.";

/// Installed but closed. `open_installed_hex` can only launch an `Installed` build.
pub(super) fn auto_launch_eligible(h: &HexState) -> bool {
    h.stopped() && matches!(h.installation, Installation::Installed { .. })
}

pub(super) fn auto_launch_failed(h: &HexState) -> bool {
    h.launch_failed || h.launch_attempts >= AUTO_LAUNCH_MAX
}

fn auto_launch_guarded(h: &HexState) -> bool {
    setup::install_scene() || h.install_busy()
}

/// The launch itself runs an installation check, so the copy steps aside only for a real
/// install or repair; otherwise Windows would show Open Hex while the recorder starts.
/// Scenes still show the copy (they never launch), so renders can inspect it.
fn auto_launch_copy_guarded(h: &HexState) -> bool {
    h.install.busy() || matches!(h.install, InstallState::Failed(_))
}

/// New copy replaces the Open Hex prompts wherever the automatic path applies.
pub(super) fn auto_launch_starting(h: &HexState) -> bool {
    !auto_launch_copy_guarded(h) && auto_launch_eligible(h) && !auto_launch_failed(h)
}

pub(super) fn auto_launch_failed_copy(h: &HexState) -> bool {
    !auto_launch_copy_guarded(h) && auto_launch_eligible(h) && auto_launch_failed(h)
}

/// Sample path: at most one attempt per cooldown, still capped. `now` is injected.
pub(super) fn should_auto_launch_on_sample(h: &HexState, now: Instant) -> bool {
    if auto_launch_guarded(h) || !auto_launch_eligible(h) || auto_launch_failed(h) {
        return false;
    }
    match h.launch_last_at {
        None => true,
        Some(last) => now.saturating_duration_since(last) >= AUTO_LAUNCH_COOLDOWN,
    }
}

/// User path (Try again): one attempt even inside the cooldown, still capped.
pub(super) fn should_auto_launch_on_user(h: &HexState) -> bool {
    !auto_launch_guarded(h) && auto_launch_eligible(h) && !auto_launch_failed(h)
}

pub(super) fn record_auto_launch(h: &mut HexState, now: Instant) {
    h.launch_attempts = h.launch_attempts.saturating_add(1);
    h.launch_last_at = Some(now);
}

/// A running sample clears the count but keeps the last attempt time, so a recorder that
/// starts and dies again is still relaunched at most once per cooldown.
fn auto_launch_running(h: &mut HexState) {
    h.launch_attempts = 0;
    h.launch_failed = false;
}

pub(super) fn reset_auto_launch(h: &mut HexState) {
    h.launch_attempts = 0;
    h.launch_last_at = None;
    h.launch_failed = false;
}

/// The owner's explicit retry of the automatic recorder launch: forget past
/// failures, then start Hex again when an automatic launch is allowed. Shared
/// by the setup page retry and the stuck-transcript escalation.
pub(in crate::ui) fn relaunch_recorder(s: &mut State) {
    reset_auto_launch(&mut s.hex);
    if should_auto_launch_on_user(&s.hex) {
        record_auto_launch(&mut s.hex, Instant::now());
        s.open_installed_hex();
    }
}

/// The error-bar Retry when Hex is installed but closed: record one user-path
/// attempt and launch Hex, then clear the stale retired start so the bar and
/// the New meeting control fall back to the derived launch copy. No Hex
/// process exists in this state, so the retired start can't still be running.
pub(super) fn retry_failed_start(s: &mut State) {
    if s.hex.recorder_choice == RecorderChoice::Native || s.native_backend_owns() {
        s.new_meeting();
        return;
    }
    if !should_auto_launch_on_user(&s.hex) {
        s.new_meeting();
        return;
    }
    record_auto_launch(&mut s.hex, Instant::now());
    s.open_installed_hex();
    s.hex.error = None;
    s.hex.retry_start = None;
    s.hex.start_recheck_after = None;
}

// ---- window visibility ----------------------------------------------------------------------

#[cfg(windows)]
static WINDOW: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

#[cfg(test)]
thread_local! {
    /// What the tests answer for `window_shown`, so none needs a real native window.
    pub(in crate::ui) static TEST_WINDOW_SHOWN: std::cell::Cell<Option<bool>> =
        const { std::cell::Cell::new(None) };
}

/// Called once with the window's handle, so the indicator can tell shown from minimized.
#[cfg(windows)]
pub fn remember_window(hwnd: isize) {
    use std::sync::atomic::Ordering;
    WINDOW.store(hwnd, Ordering::Relaxed);
    sidenote::listener::status::remember_window(hwnd);
}

/// On screen and not minimized. Before the handle is known the window counts as shown.
#[cfg(windows)]
pub fn window_shown() -> bool {
    #[cfg(test)]
    if let Some(shown) = TEST_WINDOW_SHOWN.get() {
        return shown;
    }
    use std::sync::atomic::Ordering;
    let hwnd = WINDOW.load(Ordering::Relaxed);
    if hwnd == 0 {
        return true;
    }
    let handle = hwnd as *mut std::ffi::c_void;
    // SAFETY: the handle belongs to this process's window; both calls only read its state.
    unsafe { IsWindowVisible(handle) != 0 && IsIconic(handle) == 0 }
}

#[cfg(not(windows))]
pub fn window_shown() -> bool {
    #[cfg(test)]
    if let Some(shown) = TEST_WINDOW_SHOWN.get() {
        return shown;
    }
    super::window::shown()
}

// ---- messages from worker threads -----------------------------------------------------------

pub enum Action {
    Start,
    Stop(u64, Box<StopReply>),
    Set(String),
    Add,
    Remove,
    Model,
}

pub struct StopReply {
    started: Instant,
    finished: Instant,
    sample: Option<StatusSample>,
}

impl StopReply {
    fn boxed(started: Instant, sample: Option<StatusSample>) -> Box<Self> {
        Box::new(Self {
            started,
            finished: Instant::now(),
            sample,
        })
    }
}

#[derive(Clone, Copy)]
pub enum RecordCommand {
    Start(u64),
    RecheckStart,
    RecheckResume,
    Stop(u64),
}

struct StartCommand {
    sequence: u64,
    action: Option<u64>,
    recording: Option<u64>,
    meeting: Option<String>,
    retired: bool,
}

struct StartObservation {
    requested_at: Instant,
    recording_seen: bool,
    resolved: Option<(Instant, bool)>,
}

impl StartObservation {
    fn failure_message(&self, terminal: bool) -> &'static str {
        if self.recording_seen {
            START_SOURCE_MISSING
        } else if terminal {
            START_NOT_CONFIRMED
        } else {
            START_CONFIRMATION_MISSING
        }
    }
}

impl RecordCommand {
    fn run(self, work: impl FnOnce() -> Msg) -> Msg {
        catch_unwind(AssertUnwindSafe(work)).unwrap_or(Msg::RecordDispatchFailed(self))
    }
}

pub enum Msg {
    RecordDispatchFailed(RecordCommand),
    StartDone(u64, StartOutcome),
    NotesRequested {
        id: String,
        request: std::sync::Arc<()>,
        result: Result<Option<sidenote::core::notes::Submission>, HexError>,
    },
    Meetings(Result<(Instant, EngineState), HexError>),
    Installation(Installation, Option<&'static str>),
    Install(InstallState, Option<Installation>),
    ObservedStatus(StatusSample),
    RecoveryStatus(StatusSample),
    RecordingRecovered {
        worker: thread::ThreadId,
        session: u64,
        id: String,
        part: String,
        result: std::io::Result<Option<Meeting>>,
    },
    PendingStartsRecovered {
        worker: thread::ThreadId,
        session: Option<u64>,
        hidden: Vec<(String, i64)>,
        shown: Option<(i64, Meeting, PendingStartRecovery)>,
    },
    WatcherStopped,
    NativeLive(NativeLive),
    StopStatus(Instant, StatusSample),
    RecheckStart(StatusSample),
    RecheckResume(Option<String>, String, StatusSample),
    SettingsStatus(StatusSample),
    Caps(String, Result<Capabilities, HexError>),
    Data {
        settings: Result<Vec<Setting>, HexError>,
        vocabulary: Result<Vec<VocabularyEntry>, HexError>,
        models: Result<Vec<ModelInfo>, HexError>,
    },
    Settings(Result<Vec<Setting>, HexError>),
    AudioSettings(Result<(), HexError>, Result<Vec<Setting>, HexError>),
    Labs(
        Result<sidenote::hex_labs::Snapshot, HexError>,
        Result<(), HexError>,
    ),
    Vocabulary(Result<Vec<VocabularyEntry>, HexError>),
    Done(Action, Result<(), HexError>),
    IndicatorChecked(bool),
}

/// Why a built-in start cannot run, without naming a missing piece: the
/// precise detail stays in Settings, Recording and Audio.
pub(super) const NATIVE_UNAVAILABLE: &str = "Built-in recorder is unavailable. The sidenote-asr worker or a GGUF model may be missing: see Settings, Meetings, Recording and Audio.";

fn plain(e: &HexError) -> &'static str {
    match e {
        HexError::HexNotRunning => "Hex is not running.",
        HexError::Unsupported(detail) => detail.action_message(),
        HexError::Timeout => "Hex did not answer in time.",
        HexError::Failed { code, .. } => match code.as_deref() {
            Some("unknown-setting") => "Hex does not know that setting.",
            Some("read-only") => "That setting is read only.",
            Some("invalid-value") => "Hex rejected that value.",
            Some("shortcut-in-use") => "That shortcut is in use.",
            Some("feature-off") => "That feature is off in Hex.",
            Some("not-ready") => "Hex is not ready yet.",
            Some("busy") => "Hex is busy.",
            Some("unavailable") => "Hex is unavailable.",
            Some("recording-changed") => {
                "Hex is recording a different meeting. Stop it from Hex if you meant that one."
            }
            Some("stop-unconfirmed") => {
                "Could not confirm this recording. Stop was not confirmed. Stop it from Hex."
            }
            Some("not-recording") => "Hex says no meeting is recording.",
            Some("native-unavailable") => NATIVE_UNAVAILABLE,
            Some("native-not-recording") => "No built-in recording is active.",
            _ => "Hex could not do that.",
        },
    }
}

/// Maps a built-in recorder start onto the outcome the live flow already handles.
/// The precise missing-piece detail stays on the `RecorderError` and in Settings;
/// the live flow's error words are static, so they name the likely cause.
fn map_native_start(
    result: Result<sidenote_recorder::RecordingId, sidenote_recorder::RecorderError>,
) -> StartOutcome {
    match result {
        Ok(id) => StartOutcome::AcceptedConfirmed(id.as_str().to_owned()),
        Err(sidenote_recorder::RecorderError::Busy) => StartOutcome::Failed {
            kind: StartFailure::Busy,
            error: HexError::Failed {
                code: Some("busy".into()),
                stderr_summary: "Built-in recorder is busy.",
            },
        },
        Err(_) => StartOutcome::Failed {
            kind: StartFailure::Unavailable,
            error: HexError::Failed {
                code: Some("native-unavailable".into()),
                stderr_summary: "Built-in recorder is unavailable.",
            },
        },
    }
}

/// Maps a built-in recorder stop onto the stop result the live flow already handles.
fn map_native_stop(
    result: Result<sidenote_recorder::StopReport, sidenote_recorder::RecorderError>,
) -> RecordStopResult {
    match result {
        Ok(_) => (None, Ok(())),
        Err(sidenote_recorder::RecorderError::NotRecording) => (
            None,
            Err(HexError::Failed {
                code: Some("native-not-recording".into()),
                stderr_summary: "No built-in recording is active.",
            }),
        ),
        Err(_) => (
            None,
            Err(HexError::Failed {
                code: Some("native-unavailable".into()),
                stderr_summary: "Built-in recorder could not stop.",
            }),
        ),
    }
}

/// One published native-recorder snapshot: the watcher fold plus the raw id,
/// wall start, pause flag and levels, which `LiveStatus` alone does not carry.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct NativeLive {
    pub(super) live: sidenote_recorder::watcher::LiveStatus,
    pub(super) recording_id: Option<String>,
    pub(super) started_at_ms: Option<u64>,
    pub(super) paused: bool,
    pub(super) levels: Option<sidenote_recorder::Levels>,
    pub(super) saw_active: bool,
    pub(super) paused_total: Duration,
    pub(super) paused_since: Option<Instant>,
    /// Watcher generation that published this snapshot; `0` until a watcher tags it.
    pub(super) generation: u64,
}

impl NativeLive {
    /// Wall-clock start in epoch milliseconds, from the backend stamp or the fold's instant.
    fn started_ms(&self) -> Option<i64> {
        if let Some(started) = self.started_at_ms {
            return i64::try_from(started).ok();
        }
        let sidenote_recorder::watcher::LiveStatus::Recording { started, .. } = self.live else {
            return None;
        };
        let now_ms = i64::try_from(
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_millis()),
        )
        .unwrap_or(i64::MAX);
        let ago = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        Some(now_ms.saturating_sub(i64::try_from(ago).unwrap_or(i64::MAX)))
    }

    /// Captured milliseconds, excluding backend-paused stretches.
    fn elapsed_ms(&self) -> Option<u64> {
        let started_ms = self.started_ms()?;
        let now_ms = i64::try_from(
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_millis()),
        )
        .unwrap_or(i64::MAX);
        let paused_ms = self.paused_total.as_millis()
            + self
                .paused_since
                .map_or(0, |since| since.elapsed().as_millis());
        let paused_ms = u64::try_from(paused_ms).unwrap_or(u64::MAX);
        Some(
            u64::try_from(now_ms.saturating_sub(started_ms).max(0))
                .unwrap_or(0)
                .saturating_sub(paused_ms),
        )
    }
}

/// Pause accounting for one fold: a new recording starts at zero, a continuing
/// pause keeps its start, and ending a pause folds the stretch into the total.
fn native_pause_accounting(
    previous: Option<&NativeLive>,
    recording_id: &Option<String>,
    paused: bool,
    now: Instant,
) -> (Duration, Option<Instant>) {
    let same = previous.is_some_and(|previous| {
        previous.recording_id.is_some() && previous.recording_id == *recording_id
    });
    let Some(previous) = previous.filter(|_| same) else {
        return (Duration::ZERO, paused.then_some(now));
    };
    match (previous.paused, paused) {
        (true, true) => (previous.paused_total, previous.paused_since.or(Some(now))),
        (true, false) => (
            previous.paused_total
                + previous
                    .paused_since
                    .map_or(Duration::ZERO, |since| now.saturating_duration_since(since)),
            None,
        ),
        (false, true) => (previous.paused_total, Some(now)),
        (false, false) => (previous.paused_total, None),
    }
}

/// Folds one backend poll into a snapshot, reusing the previous fold so a
/// recording keeps its start instant and pause accounting across polls.
fn fold_native_live(
    backend: &Arc<dyn sidenote::recorder::RecorderBackend>,
    previous: Option<&NativeLive>,
    status_hint: Option<sidenote_recorder::watcher::LiveStatus>,
) -> Option<NativeLive> {
    let status = backend.status().ok()?;
    let mut live = status_hint
        .or_else(|| previous.map(|previous| previous.live.clone()))
        .unwrap_or_default();
    live.apply(&status);
    let (recording_id, started_at_ms) = match &status {
        sidenote_recorder::RecorderStatus::Starting(id) => (Some(id.as_str().to_owned()), None),
        sidenote_recorder::RecorderStatus::Recording { id, started_at_ms } => {
            (Some(id.as_str().to_owned()), Some(*started_at_ms))
        }
        sidenote_recorder::RecorderStatus::Finishing(id) => (Some(id.as_str().to_owned()), None),
        sidenote_recorder::RecorderStatus::Idle => (None, None),
    };
    let paused = matches!(&status, sidenote_recorder::RecorderStatus::Recording { id, .. } if backend.is_paused(id));
    let levels = backend.levels().ok().flatten();
    let saw_active = match &status {
        sidenote_recorder::RecorderStatus::Idle => {
            previous.is_some_and(|previous| previous.saw_active && previous.live != live)
        }
        _ => true,
    };
    let (paused_total, paused_since) =
        native_pause_accounting(previous, &recording_id, paused, Instant::now());
    Some(NativeLive {
        live,
        recording_id,
        started_at_ms,
        paused,
        levels,
        saw_active,
        paused_total,
        paused_since,
        generation: previous.map_or(0, |previous| previous.generation),
    })
}

/// Whether two snapshots differ in levels by at least one twentieth, so the
/// forwarder publishes levels without waking the UI for inaudible jitter.
fn native_levels_changed(a: &NativeLive, b: &NativeLive) -> bool {
    let step = |levels: Option<sidenote_recorder::Levels>| {
        levels.map(|levels| {
            (
                (levels.microphone * 20.0).round() as i64,
                (levels.system * 20.0).round() as i64,
            )
        })
    };
    step(a.levels) != step(b.levels) || a.paused != b.paused || a.live != b.live
}

/// The two threads behind one native watcher: the recorder poller from
/// `spawn_watcher` and the forwarder that hands its folds to the UI thread.
/// Dropping or stopping it sets the shared flag and joins both, so no watcher
/// thread outlives the recording that started it.
pub(super) struct NativeWatcher {
    shutdown: Arc<AtomicBool>,
    watcher: Option<thread::JoinHandle<()>>,
    forwarder: Option<thread::JoinHandle<()>>,
}

impl NativeWatcher {
    fn stop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        for handle in [self.watcher.take(), self.forwarder.take()]
            .into_iter()
            .flatten()
        {
            if handle.thread().id() != thread::current().id() {
                let _ = handle.join();
            }
        }
    }
}

impl Drop for NativeWatcher {
    fn drop(&mut self) {
        self.stop();
    }
}

// ---- state ----------------------------------------------------------------------------------

pub struct HexState {
    pub(super) parts_restore_checked: bool,
    meetings_setup_checked: bool,
    pub(super) meetings_auto_lease: Option<(u64, String)>,
    pub(super) meetings_auto_failures: u32,
    pub(super) meetings_auto_failure_lease: Option<(u64, String)>,
    pub(super) meetings_auto_retry_at: Option<Instant>,
    pub(super) launch_attempts: u32,
    pub(super) launch_last_at: Option<Instant>,
    pub(super) launch_failed: bool,
    pub(super) installation: Installation,
    install_check_pending: bool,
    pub(super) setup_on_missing: bool,
    install: InstallState,
    engine: HexEngine,
    /// Which backend records, mirrored from persisted `UiPrefs` at startup.
    pub(super) recorder_choice: RecorderChoice,
    /// Microphone endpoint for the built-in recorder; `None` is the system default.
    pub(super) recorder_microphone: Option<String>,
    /// Whether the built-in recorder also captures system audio.
    pub(super) recorder_system_audio: bool,
    /// The live built-in recorder, kept while its recording runs.
    pub(super) native_recorder: Option<Arc<dyn sidenote::recorder::RecorderBackend>>,
    /// The latest watcher-published native snapshot.
    pub(super) native_live: Option<NativeLive>,
    /// The native watcher threads, live only while a native recording runs.
    pub(super) native_watcher: Option<NativeWatcher>,
    /// Bumped on each `start_native_watcher`, tagging that watcher's snapshots.
    pub(super) native_watcher_generation: u64,
    /// Tells the forwarder thread when the window is shown or hidden.
    visibility: Option<Sender<bool>>,
    visible: bool,
    /// Latest result, separate from the bounded last-known-good snapshot.
    pub status: Option<Result<EngineState, HexError>>,
    pub(super) last_status_request: Option<Instant>,
    pub(super) part_recovery_sample: Option<(Instant, String, [Option<u64>; 2])>,
    pub(super) restored_pending_starts: Vec<(String, i64)>,
    pub(super) pending_recovery_in_flight: bool,
    pub(super) connection: connection::Connection,
    was_running: bool,
    settings_status_pending: bool,
    settings_status_at: Option<Instant>,
    caps: Option<Capabilities>,
    caps_version: Option<String>,
    caps_loading: bool,
    caps_retry_at: Option<Instant>,
    indicator_checked: bool,
    #[cfg(test)]
    pub(super) indicator_test_armed: bool,
    pub settings: Vec<Setting>,
    pub vocabulary: Vec<VocabularyEntry>,
    pub models: Vec<ModelInfo>,
    settings_note: Option<&'static str>,
    vocabulary_note: Option<&'static str>,
    models_note: Option<&'static str>,
    data_dirty: bool,
    data_loading: bool,
    /// The note under the top bar, on every page: why Record or Stop failed.
    pub error: Option<&'static str>,
    pub(super) notes_error: Option<(String, &'static str)>,
    pub(super) summary_refusal: Option<(String, &'static str)>,
    row_errors: HashMap<String, String>,
    vocab_error: Option<&'static str>,
    record_busy: bool,
    start_command: Option<StartCommand>,
    start_recheck_after: Option<Instant>,
    start_observation: Option<StartObservation>,
    start_failure: Option<&'static str>,
    retry_start: Option<&'static str>,
    stop: Option<stop::Completion>,
    pending_stop_receipts: Vec<stop::ReceiptWrite>,
    finishing_stops: Vec<stop::ReceiptWrite>,
    notes_stop_recording: Option<u64>,
    vocab_busy: bool,
    model_busy: bool,
    busy_keys: HashSet<String>,
    /// Keys whose draft takes the value Hex reports next, because the write just went through.
    fresh: HashSet<String>,
    drafts: HashMap<String, TextEdit>,
    pub filter: TextEdit,
    pub term: TextEdit,
    pub sounds: TextEdit,
    select_open: Option<String>,
    /// The section the page shows, and which Advanced groups the owner opened.
    pub section: Section,
    pub shell: settings::Settings,
    open_groups: HashSet<&'static str>,
}

#[cfg(test)]
thread_local! { pub(super) static SKIP_INSTALL_DETECT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }

impl Default for HexState {
    fn default() -> Self {
        let installation = Installation::Checking;
        #[cfg(test)]
        let installation = if SKIP_INSTALL_DETECT.get() {
            Installation::Incomplete
        } else {
            installation
        };
        Self {
            parts_restore_checked: false,
            meetings_setup_checked: false,
            meetings_auto_lease: None,
            meetings_auto_failures: 0,
            meetings_auto_failure_lease: None,
            meetings_auto_retry_at: None,
            launch_attempts: 0,
            launch_last_at: None,
            launch_failed: false,
            installation,
            install_check_pending: false,
            setup_on_missing: true,
            install: InstallState::default(),
            engine: HexEngine::new(),
            recorder_choice: RecorderChoice::Hex,
            recorder_microphone: None,
            recorder_system_audio: true,
            native_recorder: None,
            native_live: None,
            native_watcher: None,
            native_watcher_generation: 0,
            visibility: None,
            visible: false,
            status: None,
            last_status_request: None,
            part_recovery_sample: None,
            restored_pending_starts: Vec::new(),
            pending_recovery_in_flight: false,
            connection: connection::Connection::default(),
            was_running: false,
            settings_status_pending: false,
            settings_status_at: None,
            caps: None,
            caps_version: None,
            caps_loading: false,
            caps_retry_at: None,
            indicator_checked: false,
            #[cfg(test)]
            indicator_test_armed: false,
            settings: Vec::new(),
            vocabulary: Vec::new(),
            models: Vec::new(),
            settings_note: None,
            vocabulary_note: None,
            models_note: None,
            data_dirty: true,
            data_loading: false,
            error: None,
            notes_error: None,
            summary_refusal: None,
            row_errors: HashMap::new(),
            vocab_error: None,
            record_busy: false,
            start_command: None,
            start_recheck_after: None,
            start_observation: None,
            start_failure: None,
            retry_start: None,
            stop: None,
            pending_stop_receipts: Vec::new(),
            finishing_stops: Vec::new(),
            notes_stop_recording: None,
            vocab_busy: false,
            model_busy: false,
            busy_keys: HashSet::new(),
            fresh: HashSet::new(),
            drafts: HashMap::new(),
            filter: TextEdit::default(),
            term: TextEdit::default(),
            sounds: TextEdit::default(),
            select_open: None,
            section: Section::Identity,
            shell: settings::Settings::default(),
            open_groups: HashSet::new(),
        }
    }
}

impl HexState {
    pub(super) fn installation_blocker(&self) -> Option<&'static str> {
        (self.installation == Installation::Checking).then_some(match self.install {
            InstallState::Failed(message) => message,
            _ => CHECKING,
        })
    }

    fn install_busy(&self) -> bool {
        self.install_check_pending || self.install.busy()
    }

    pub fn language_picker_open(&self) -> bool {
        self.open_groups.contains("languages")
    }
    pub fn open_language_picker(&mut self) -> bool {
        self.open_groups.insert("languages")
    }
    pub fn close_language_picker(&mut self) {
        self.open_groups.remove("languages");
    }

    pub fn typing(&self) -> bool {
        self.filter.focused
            || self.term.focused
            || self.sounds.focused
            || self.drafts.values().any(|d| d.focused)
    }

    fn state(&self) -> Option<&EngineState> {
        if self.connection.expired() {
            return None;
        }
        self.status
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .or_else(|| self.connection.state())
    }

    fn running(&self) -> bool {
        self.state().is_some()
    }

    /// Hex answered that it is not running. A missing, slow or expired answer is not this.
    pub(super) fn stopped(&self) -> bool {
        matches!(self.status, Some(Err(HexError::HexNotRunning)))
    }

    // A Stop target is an observation, not a claim that an expired recording is still live.
    fn recording(&self) -> Option<&Recording> {
        self.status
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .and_then(|state| state.recording.as_ref())
            .or_else(|| self.connection.recording())
    }

    /// Hex is up and this build has the command.
    /// One automatic Meetings enable is allowed per Hex server lease and version.
    pub(super) fn meetings_auto_lease_id(&self) -> (u64, String) {
        let version = self.state().map(|state| state.version.clone());
        (self.engine.lease_seq(), version.unwrap_or_default())
    }

    fn can(&self, f: Feature) -> bool {
        self.running() && self.caps.as_ref().and_then(|c| c.get(&f)) == Some(&Support::Supported)
    }

    /// Hex is up and the build says it lacks the command.
    fn lacks(&self, f: Feature) -> bool {
        self.running() && self.caps.as_ref().and_then(|c| c.get(&f)) == Some(&Support::Unsupported)
    }

    /// Opens every Advanced group, for a render that shows what is inside.
    pub fn open_all_groups(&mut self) {
        self.open_groups.extend(["labs", "rare"]);
    }

    pub fn draft_mut(&mut self, key: &str) -> &mut TextEdit {
        self.drafts.entry(key.to_string()).or_default()
    }

    fn setting(&self, key: &str) -> Option<&Setting> {
        self.settings.iter().find(|s| s.key == key)
    }
}

fn setting_text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn editable(st: &Setting) -> bool {
    st.writable
        && st.available != Some(false)
        && !st.secret
        && (matches!(
            st.kind.as_str(),
            "bool" | "choice" | "number" | "integer" | "text" | "path"
        ) || (st.key == "meetings.providers" && st.kind == "json" && st.value.is_array()))
}

fn is_numeric(kind: &str) -> bool {
    matches!(kind, "number" | "integer")
}

/// True when `new` would change the setting. Numbers compare as numbers, so `1` equals `1.0`.
fn changed(st: &Setting, new: &str) -> bool {
    match st.kind.as_str() {
        "bool" => st.value.as_bool().map(|b| b.to_string()).as_deref() != Some(new),
        k if is_numeric(k) => match (st.value.as_f64(), new.parse::<f64>()) {
            (Some(a), Ok(b)) => a != b,
            _ => setting_text(&st.value) != new,
        },
        _ => setting_text(&st.value) != new,
    }
}

fn pretty(key: &str) -> String {
    // Words that read wrong in lower case ("api key") keep their capitals.
    let words = |s: &str| {
        s.split('_')
            .map(|w| match w {
                "api" | "url" | "id" | "ui" | "gpu" | "cpu" => w.to_uppercase(),
                _ => w.to_string(),
            })
            .collect::<Vec<_>>()
            .join(" ")
    };
    let text = match key.split_once('.') {
        Some((head, rest)) => format!("{}: {}", words(head), words(rest)),
        None => words(key),
    };
    let mut chars = text.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().chain(chars).collect(),
        None => text,
    }
}

fn clock(seconds: u64) -> String {
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Seconds into the recording: from `since` against the scene clock in a render
/// scene, so a scene never reads the wall clock, and from the wall clock otherwise.
fn elapsed(s: &State, r: &Recording) -> Option<u64> {
    if let Some(now) = s.live.as_ref().and_then(|live| live.scene_system_now()) {
        return r
            .since
            .and_then(|t| now.duration_since(t).ok())
            .map(|d| d.as_secs())
            .or(r.elapsed_seconds);
    }
    r.since
        .and_then(|t| SystemTime::now().duration_since(t).ok())
        .map(|d| d.as_secs())
        .or(r.elapsed_seconds)
}

// ---- actions --------------------------------------------------------------------------------

impl State {
    pub fn on_hex(&self) -> bool {
        self.hex_open && self.view.is_base() && self.selected.is_none()
    }

    pub fn open_hex(&mut self) {
        let timing = if !self.on_hex() {
            super::Operation::new(super::TimedAction::Settings)
        } else {
            super::Operation::default()
        };
        if !self.on_hex() {
            settings::remember_back(self);
            self.hex.shell.last_tabs =
                sidenote::core::UiPrefs::load(&self.store.root).settings_tabs;
        }
        self.go_home();
        self.hex_open = true;
        self.hex.data_dirty = true;
        self.hex.select_open = None;
        timing.ready();
        if !super::isolated() {
            self.hex_check_settings();
        }
        self.hex_refresh_if_due();
        self.refresh_ai_notes();
    }

    /// Runs `work` on its own thread and delivers the result to the UI.
    pub(super) fn hex_spawn(&self, work: impl FnOnce(HexEngine) -> Msg + Send + 'static) -> bool {
        let engine = self.hex.engine.clone();
        let events = self.events_tx.clone();
        let waker = self.waker.clone();
        thread::Builder::new()
            .name("hex-call".into())
            .spawn(move || {
                let _ = events.send(Event::Hex(work(engine)));
                if let Some(w) = &waker {
                    w();
                }
            })
            .is_ok()
    }

    /// Starts the status watcher. Its forwarder thread owns the watcher and reads its updates.
    pub fn hex_start(&mut self, waker: Waker) {
        if self.hex.installation == Installation::Checking {
            self.hex_refresh_installation();
        }
        self.hex_visibility(window_shown());
        let watcher = match self.hex.engine.watch() {
            Ok(w) => w,
            Err(e) => {
                if self.hex.status.is_none() {
                    self.hex_observed_event(sample_status(|| Err(e)));
                }
                return;
            }
        };
        let (commands, input) = mpsc::channel::<bool>();
        let events = self.events_tx.clone();
        let started = thread::Builder::new()
            .name("hex-ui-status".into())
            .spawn(move || {
                let mut visible = false;
                loop {
                    // Hidden, the thread waits for a command and does nothing else.
                    let mut want = visible;
                    if visible {
                        match watcher.updates.recv_timeout(FORWARD_TICK) {
                            Ok(update) => {
                                if events
                                    .send(Event::Hex(Msg::ObservedStatus(update)))
                                    .is_err()
                                {
                                    return;
                                }
                                waker();
                            }
                            Err(RecvTimeoutError::Timeout) => {}
                            Err(RecvTimeoutError::Disconnected) => break,
                        }
                        loop {
                            match input.try_recv() {
                                Ok(v) => want = v,
                                Err(TryRecvError::Empty) => break,
                                Err(TryRecvError::Disconnected) => return,
                            }
                        }
                    } else {
                        match input.recv() {
                            Ok(v) => want = v,
                            Err(_) => return,
                        }
                    }
                    if want != visible {
                        if want {
                            // A sample left over from before the window hid would block the fresh one.
                            while watcher.updates.try_recv().is_ok() {}
                        }
                        watcher.set_visible(want);
                        visible = want;
                    }
                }
                let _ = events.send(Event::Hex(Msg::WatcherStopped));
                waker();
            });
        if started.is_ok() {
            let _ = commands.send(self.hex.visible);
            self.hex.visibility = Some(commands);
        }
    }

    /// Tells the watcher the window is shown or hidden. It makes no Hex calls while hidden,
    /// and a paused watcher sends no samples, so the connection's clock pauses with it.
    pub fn hex_visibility(&mut self, visible: bool) {
        if self.hex.visible != visible {
            self.hex.visible = visible;
            if let Some(tx) = &self.hex.visibility {
                let _ = tx.send(visible);
            }
        }
        self.hex
            .connection
            .set_paused(!self.hex.visible, Instant::now());
    }

    pub fn hex_apply(&mut self, msg: Msg) {
        match msg {
            Msg::RecordDispatchFailed(command) => self.hex_record_dispatch_failed(command),
            Msg::Meetings(result) => {
                self.hex.busy_keys.remove("meetings.enabled");
                match result {
                    Ok((sent, state)) => {
                        self.hex.row_errors.remove("meetings.enabled");
                        self.hex.meetings_auto_failures = 0;
                        self.hex.meetings_auto_failure_lease = None;
                        self.hex.meetings_auto_retry_at = None;
                        self.hex.data_dirty = true;
                        self.hex_observed_event((sent, Ok(state)));
                    }
                    Err(error) => {
                        self.hex
                            .row_errors
                            .insert("meetings.enabled".into(), plain(&error).into());
                        self.hex.meetings_auto_failures =
                            self.hex.meetings_auto_failures.saturating_add(1);
                        self.hex.meetings_auto_retry_at =
                            Some(Instant::now() + MEETINGS_AUTO_RETRY);
                        // Unsupported will not change by retrying; show the manual steps.
                        if matches!(error, HexError::Unsupported(_)) {
                            self.hex.meetings_auto_failures = 2;
                        }
                        // One more automatic try on this lease once the backoff ends.
                        if self.hex.meetings_auto_failures < 2 {
                            self.hex.meetings_auto_lease = None;
                        }
                        let failed = self
                            .hex
                            .meetings_auto_lease
                            .clone()
                            .unwrap_or_else(|| self.hex.meetings_auto_lease_id());
                        self.hex.meetings_auto_failure_lease = Some(failed);
                    }
                }
            }
            Msg::Installation(installation, error) => {
                self.hex_installation_checked(installation, error);
            }
            Msg::Install(state, installation) => {
                if let Some(installation) = installation {
                    self.hex.installation = installation;
                    self.hex_refresh_if_due();
                }
                self.hex.install = state;
            }
            Msg::ObservedStatus(sample) => {
                self.hex_observed_event(sample);
            }
            Msg::RecordingRecovered {
                worker,
                session,
                id,
                part,
                result,
            } => {
                debug_assert_ne!(worker, thread::current().id());
                self.parts_recording_recovered(session, &id, &part, result);
            }
            Msg::RecoveryStatus(sample) => {
                self.hex.connection.finish_recovery(Instant::now());
                if !matches!(&sample.1, Err(HexError::Timeout | HexError::Failed { .. })) {
                    self.hex_observed_event(sample);
                }
            }
            Msg::PendingStartsRecovered {
                worker,
                session,
                hidden,
                shown,
            } => {
                debug_assert_ne!(worker, thread::current().id());
                self.parts_pending_starts_recovered(session, &hidden, shown);
            }
            Msg::WatcherStopped => self.hex.visibility = None,
            Msg::NativeLive(live) => self.apply_native_live(live),
            Msg::StopStatus(deadline, r) => self.hex_stop_status(deadline, r),
            Msg::SettingsStatus(result) => {
                self.hex.settings_status_pending = false;
                self.hex.settings_status_at = Some(Instant::now());
                self.hex_observed_event(result);
            }
            Msg::NotesRequested {
                id,
                request,
                result,
            } => self.parts_notes_requested(&id, &request, result),
            Msg::RecheckResume(selected, meeting, (sent, result)) => {
                self.hex.record_busy = false;
                match result {
                    Ok(status) => {
                        self.hex_observed_event((sent, Ok(status)));
                        if self.hex_recording() {
                            self.hex.error =
                                Some("Hex is already recording. No new part was started.");
                        } else if self.selected == selected
                            && self.hex_resume_target() == Some(meeting.as_str())
                            && self.hex_start_rechecked(sent)
                        {
                            self.meeting_resume();
                        }
                    }
                    Err(e) => {
                        self.hex.error = Some(plain(&e));
                        self.hex_observed_event((sent, Err(e)));
                    }
                }
            }
            Msg::RecheckStart((sent, result)) => {
                self.hex.connection.action_stage("recheck_done");
                self.hex.record_busy = false;
                match result {
                    Ok(status) => {
                        self.hex_observed_event((sent, Ok(status)));
                        if self.hex_recording() {
                            self.hex.error =
                                Some("Hex is already recording. No new meeting was started.");
                        } else if !self.hex_start_rechecked(sent) {
                            self.hex.connection.finish_action();
                            return;
                        } else if let Some(reason) = start_blocked(self) {
                            self.hex.error = Some(reason);
                        } else {
                            self.new_meeting_continue();
                        }
                    }
                    Err(error) => {
                        self.hex_observed_event((sent, Err(error)));
                        self.hex.error =
                            Some("Could not check Hex. New meeting was not started. Try again.");
                    }
                }
                if !self.hex.record_busy {
                    self.hex.connection.finish_action();
                }
            }
            Msg::Caps(version, r) => {
                self.hex.caps_loading = false;
                match r {
                    Ok(caps) => {
                        self.hex.caps = Some(caps);
                        self.hex.caps_version = Some(version);
                        #[cfg(test)]
                        let armed = self.hex.indicator_test_armed;
                        #[cfg(not(test))]
                        let armed = true;
                        if !self.hex.indicator_checked
                            && armed
                            && self.hex.can(Feature::SettingsSet)
                            && self.hex.can(Feature::SettingsGet)
                            && !self.config.hex_recording_indicator_hidden
                            && !self.hex_recording()
                        {
                            self.hex.indicator_checked = true;
                            let root = self.store.root.clone();
                            let caps = self.hex.caps.clone().unwrap_or_default();
                            self.hex_spawn(move |engine| {
                                Msg::IndicatorChecked(
                                    engine.ensure_recording_indicator_hidden(&root, &caps),
                                )
                            });
                        }
                    }
                    Err(_) => self.hex.caps_retry_at = Some(Instant::now() + CAPS_RETRY),
                }
            }
            Msg::IndicatorChecked(persisted) => {
                if persisted {
                    self.config.hex_recording_indicator_hidden = true;
                    self.hex_spawn(|e| Msg::Settings(e.settings_list()));
                }
            }
            Msg::Data {
                settings,
                vocabulary,
                models,
            } => {
                self.hex.data_loading = false;
                self.hex_set_settings(settings);
                self.hex_set_vocabulary(vocabulary);
                match models {
                    Ok(m) => {
                        self.hex.models = m;
                        self.hex.models_note = None;
                    }
                    Err(e) => self.hex.models_note = Some(plain(&e)),
                }
            }
            Msg::Labs(snapshot, result) => {
                self.hex.shell.labs_loading = false;
                self.hex.shell.lab_error = result.err().map(|e| match &e {
                    HexError::Failed { stderr_summary, .. } => {
                        format!("{} {stderr_summary}", plain(&e))
                    }
                    _ => plain(&e).to_owned(),
                });
                match snapshot {
                    Ok(snapshot) => self.hex.shell.labs = snapshot,
                    Err(e) => {
                        self.hex.shell.labs = Default::default();
                        let previous = self.hex.shell.lab_error.take().unwrap_or_default();
                        self.hex.shell.lab_error =
                            Some(format!("{previous} Labs state unavailable. {}", plain(&e)));
                    }
                }
            }
            Msg::Settings(r) => self.hex_set_settings(r),
            Msg::AudioSettings(result, settings) => {
                self.hex.busy_keys.remove("meetings.audio_retention");
                self.hex_set_settings(settings);
                if result.is_ok() {
                    self.hex.shell.saved = Some(Instant::now() + Duration::from_secs(2));
                }
                if let Err(e) = result {
                    self.hex
                        .row_errors
                        .insert("meetings.audio_retention".into(), plain(&e).into());
                }
            }
            Msg::Vocabulary(r) => self.hex_set_vocabulary(r),
            Msg::StartDone(sequence, outcome) => {
                let Some(command) = self.hex_take_start_command(sequence) else {
                    return;
                };
                let status = self
                    .hex
                    .status
                    .as_ref()
                    .and_then(|status| status.as_ref().ok());
                connection::Connection::finish_start(command.action, &outcome, status);
                if command.retired
                    || command.recording != self.live.as_ref().map(|l| l.recording_id)
                {
                    return;
                }
                if let StartOutcome::AcceptedConfirmed(id) = &outcome {
                    self.hex_bind_confirmed_start(&command, id);
                    if self.native_backend_owns() && self.native_recording_active() {
                        self.start_native_watcher();
                    }
                }
                let result = match outcome {
                    StartOutcome::Accepted
                    | StartOutcome::AcceptedConfirmed(_)
                    | StartOutcome::Unchanged => {
                        if let Some(start) = &mut self.hex.start_observation {
                            start.resolved =
                                Some((Instant::now(), matches!(outcome, StartOutcome::Unchanged)));
                        }
                        Ok(())
                    }
                    StartOutcome::Failed {
                        kind:
                            StartFailure::Busy
                            | StartFailure::FeatureOff
                            | StartFailure::Unavailable
                            | StartFailure::OtherRefusal,
                        error,
                    } => {
                        self.release_native_recorder();
                        self.hex_retire_start(plain(&error));
                        return;
                    }
                    StartOutcome::Failed { error, .. } => Err(error),
                };
                self.hex_done(Action::Start, result);
            }
            Msg::Done(action, r) => self.hex_done(action, r),
        }
    }

    fn hex_accept_status(&mut self, (sent, result): &StatusSample) -> bool {
        // A late recording reply is evidence for Start, even after idle wins status ordering.
        if let Some(start) = &mut self.hex.start_observation
            && *sent > start.requested_at
            && result
                .as_ref()
                .is_ok_and(|state| state.meeting_state == "recording")
        {
            start.recording_seen = true;
        }
        if self
            .hex
            .last_status_request
            .is_some_and(|last| *sent < last)
        {
            return false;
        }
        // A transport failure has no observation to supersede a slow, successful reply.
        if !matches!(result, Err(HexError::Timeout | HexError::Failed { .. })) {
            self.hex.last_status_request = Some(*sent);
        }
        if let Ok(status) = result {
            self.recording_timing.observe_hex(status, *sent);
        }
        true
    }

    pub(super) fn hex_observed_event(&mut self, sample: StatusSample) -> bool {
        if !self.hex_accept_status(&sample) {
            return false;
        }
        let (sent, r) = sample;
        let stopped = self.hex_observed_stop(sent, &r, false);
        let changed = self.hex.status.as_ref() != Some(&r) || self.live.is_some();
        let before = (
            self.hex.caps.clone(),
            self.hex.caps_loading,
            self.hex.data_loading,
            self.ask_settings.recording,
            self.hex_receipt_error(),
        );
        self.hex_status_at(r, sent);
        if let Some(recording) = stopped {
            self.hex_complete_stop(recording);
        }
        changed
            || stopped.is_some()
            || self.live.is_some()
            || before
                != (
                    self.hex.caps.clone(),
                    self.hex.caps_loading,
                    self.hex.data_loading,
                    self.ask_settings.recording,
                    self.hex_receipt_error(),
                )
    }

    fn hex_status_at(&mut self, r: Result<EngineState, HexError>, now: Instant) {
        self.hex_retry_stop_receipts();
        if self.hex.error == Some(stop::FINISHING)
            && r.as_ref()
                .is_ok_and(|state| state.meeting_state != "transcribing")
        {
            self.hex.error = None;
        }
        let running = r.is_ok();
        let model_changed = r
            .as_ref()
            .ok()
            .zip(self.hex.state())
            .is_some_and(|(now, before)| now.model != before.model);
        if running && (!self.hex.was_running || model_changed) {
            self.hex.data_dirty = true;
        }
        self.hex.was_running = running;
        if let Ok(st) = &r
            && self.hex.caps_version.as_deref() != Some(st.version.as_str())
        {
            self.hex.caps = None;
            if !self.hex.caps_loading && self.hex.caps_retry_at.is_none_or(|t| Instant::now() >= t)
            {
                self.hex.caps_loading = true;
                let version = st.version.clone();
                self.hex_spawn(move |e| Msg::Caps(version, e.capabilities()));
            }
        }
        let recording = r.as_ref().ok().map(|state| state.recording.is_some());
        if self.ask_settings.recording && recording == Some(false) {
            if !self.hex_stop_pending() {
                self.request_refresh();
            }
            self.ask_settings.last_end_ms = Some(chrono::Local::now().timestamp_millis());
            self.ask_settings.last_live = self.ask_settings.recording_source.take();
        }
        self.hex.connection.apply(&self.hex.status, &r, now);
        if !self.hex.record_busy && r.as_ref().is_ok_and(stop::terminal) {
            self.hex_check_stop();
        }
        self.hex.status = Some(r);
        // Decide the launch before refreshing the installation: the refresh marks an install
        // check pending, which would block the launch on every sample. The launch re-detects
        // the installation itself, so it replaces the refresh on that sample.
        let launched = if running {
            auto_launch_running(&mut self.hex);
            false
        } else if should_auto_launch_on_sample(&self.hex, now) {
            record_auto_launch(&mut self.hex, now);
            self.open_installed_hex();
            true
        } else {
            false
        };
        if self.waker.is_some() && !launched {
            self.hex_refresh_installation();
        }
        let stopped = matches!(
            self.hex.status,
            Some(Err(HexError::HexNotRunning | HexError::Unsupported(_)))
        ) || self.hex.connection.expired();
        if stopped {
            self.hex.meetings_auto_lease = None;
            self.hex.meetings_auto_failures = 0;
            self.hex.meetings_auto_failure_lease = None;
            self.hex.meetings_auto_retry_at = None;
        } else {
            // A restart between polls changes the lease without a stopped sample: old
            // failures belong to the previous lease and must not block the new one.
            let current = self.hex.meetings_auto_lease_id();
            match &self.hex.meetings_auto_failure_lease {
                Some(failed) if *failed != current => {
                    self.hex.meetings_auto_failures = 0;
                    self.hex.meetings_auto_failure_lease = None;
                    self.hex.meetings_auto_retry_at = None;
                }
                None if self.hex.meetings_auto_failures > 0 => {
                    self.hex.meetings_auto_failure_lease = Some(current);
                }
                _ => {}
            }
        }
        self.maybe_auto_enable_meetings();
        // Decided after the auto enable could start; a backoff failure stays on the card.
        let show_meetings_setup = !self.hex.meetings_setup_checked
            && !setup::meetings_auto_pending(self)
            && !self.hex.meetings_auto_retry_at.is_some_and(|at| now < at)
            && self
                .hex
                .state()
                .is_some_and(|state| state.labs.state("meetings") == Some(false));
        if show_meetings_setup {
            self.hex.meetings_setup_checked = true;
        }
        if self
            .hex
            .start_recheck_after
            .is_some_and(|after| now > after)
            && self.hex.last_status_request.is_none_or(|last| now >= last)
            && self.hex.start_command.is_none()
            && !self.hex.pending_recovery_in_flight
            && self.hex_stop_confirmed()
        {
            self.hex.start_recheck_after = None;
        }
        if !self.hex_fresh_recording() || recording_id(self).is_some() {
            self.hex.part_recovery_sample = None;
        }
        if self.hex_fresh_recording() {
            let failure = self.hex.start_failure.take();
            self.hex.error.take_if(|error| Some(*error) == failure);
            self.hex.retry_start = None;
        }
        if show_meetings_setup && !super::isolated() {
            self.open_hex();
            self.hex.section = Section::Dictation;
        }
        if let Some(recording) = recording {
            if recording {
                self.ask_settings.recording_source =
                    Some(sidenote::core::ask_options::LiveSource {
                        hint: recording_id(self),
                        start_ms: recording_start(self).map(|(at, _)| at.timestamp_millis()),
                        explicit_only: self.hex_explicit_id_only(),
                    });
            }
            if recording != self.ask_settings.recording {
                self.meeting_agent_transition();
                self.ask_settings.recording = recording;
                self.load_saved();
                if self.waker.is_some() {
                    sidenote::core::ask_session::recording(recording);
                    if recording {
                        self.ask_settings.warm_signature.clear();
                        self.warm_ask();
                    }
                }
            }
        }
        if self.hex_stop_pending() {
            self.hex_finish_stops();
        }
        super::recording_end::reconcile_accepted_status(self, now);
        self.live_sync();
        if self.hex.start_observation.is_none()
            && self.hex.start_command.is_none()
            && !self.hex_record_busy()
            && self.hex.last_status_request == Some(now)
            && self.hex_stop_confirmed()
        {
            self.parts_recover_interrupted_starts(now);
        }
        self.hex_refresh_if_due();
        self.hex_visibility(window_shown());
    }

    fn hex_refresh_if_due(&mut self) {
        if self.on_hex() && self.hex.data_dirty && self.hex.running() && !self.hex.data_loading {
            self.hex.data_dirty = false;
            self.hex.data_loading = true;
            self.hex_spawn(|e| Msg::Data {
                settings: e.settings_list(),
                vocabulary: e.vocabulary_list(),
                models: e.models_list(),
            });
        }
    }

    /// Whether a status sample may trigger one automatic Meetings enable.
    fn should_auto_enable_meetings(&self) -> bool {
        if super::isolated() {
            return false;
        }
        let off = self
            .hex
            .status
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .is_some_and(|state| state.labs.state("meetings") == Some(false));
        if !off || self.hex.connection.expired() {
            return false;
        }
        if !setup::meetings_can_try(&self.hex) {
            return false;
        }
        if self.hex.busy_keys.contains("meetings.enabled") || self.hex.meetings_auto_failures >= 2 {
            return false;
        }
        if setup::meetings_auto_start_blocked(self) {
            return false;
        }
        if self
            .hex
            .meetings_auto_retry_at
            .is_some_and(|at| Instant::now() < at)
        {
            return false;
        }
        self.hex.meetings_auto_lease != Some(self.hex.meetings_auto_lease_id())
    }

    fn maybe_auto_enable_meetings(&mut self) {
        if !self.should_auto_enable_meetings() {
            return;
        }
        let lease = self.hex.meetings_auto_lease_id();
        if self.enable_hex_meetings() {
            self.hex.meetings_auto_lease = Some(lease);
        }
    }

    fn hex_set_settings(&mut self, r: Result<Vec<Setting>, HexError>) {
        let list = match r {
            Ok(list) => list,
            Err(e) => {
                self.hex.settings_note = Some(plain(&e));
                return;
            }
        };
        self.hex.settings_note = None;
        // A draft the owner changed and has not saved survives the refresh.
        let kept: HashSet<String> = self
            .hex
            .drafts
            .iter()
            .filter(|(k, d)| {
                !self.hex.fresh.contains(*k)
                    && self
                        .hex
                        .setting(k)
                        .is_some_and(|old| d.text != setting_text(&old.value))
            })
            .map(|(k, _)| k.clone())
            .collect();
        self.hex
            .drafts
            .retain(|k, _| list.iter().any(|s| &s.key == k));
        for st in &list {
            if editable(st)
                && !matches!(st.kind.as_str(), "bool" | "choice")
                && !kept.contains(&st.key)
            {
                self.hex
                    .drafts
                    .insert(st.key.clone(), TextEdit::new(setting_text(&st.value)));
            }
        }
        self.hex.fresh.clear();
        self.hex.settings = list;
    }

    fn hex_set_vocabulary(&mut self, r: Result<Vec<VocabularyEntry>, HexError>) {
        match r {
            Ok(v) => {
                self.hex.vocabulary = v;
                self.hex.vocabulary_note = None;
            }
            Err(e) => self.hex.vocabulary_note = Some(plain(&e)),
        }
    }

    fn hex_done(&mut self, mut action: Action, r: Result<(), HexError>) {
        let (sample, notes_requested) = match &mut action {
            Action::Stop(recording, reply) => {
                if !self.hex_stop_command_finished(*recording, reply.started, reply.finished) {
                    return;
                }
                (
                    reply.sample.take(),
                    self.hex.notes_stop_recording.take() == Some(*recording),
                )
            }
            _ => (None, false),
        };
        let confirmed_part = sample
            .as_ref()
            .and_then(|(_, status)| status.as_ref().ok()?.recording.as_ref()?.id.clone());
        let checked = sample.is_some();
        let observed = sample.filter(|sample| self.hex_accept_status(sample));
        let applied = observed.is_some();
        if let Some((sent, status)) = observed {
            self.hex_status_at(status, sent);
        }
        match action {
            Action::Start | Action::Stop(..) => {
                self.hex.record_busy = false;
                match r {
                    Ok(()) => {
                        self.hex.error = None;
                        if let Action::Stop(recording, _) = action {
                            self.hex_acknowledge_stop(confirmed_part.as_deref());
                            if notes_requested
                                && let Some(live) = &mut self.live
                                && live.recording_id == recording
                            {
                                live.generate_after_pause = true;
                            }
                            self.hex_check_stop();
                            // The native stop completion is applied here, so
                            // only now may the retained recorder be released.
                            self.release_native_recorder();
                        } else {
                            self.hex_spawn(|e| Msg::ObservedStatus(sample_status(|| e.status())));
                        }
                    }
                    Err(e) => {
                        if matches!(action, Action::Start) {
                            if self.hex_fresh_recording()
                                && let Some(start) = &mut self.hex.start_observation
                                && start.recording_seen
                            {
                                start.resolved = Some((Instant::now(), false));
                                self.hex.start_failure = Some(plain(&e));
                            } else {
                                if !self.native_recording_active() {
                                    self.release_native_recorder();
                                }
                                self.hex_retire_start(plain(&e));
                                return;
                            }
                        }
                        self.hex.error = Some(match (&action, &e) {
                            (
                                Action::Stop(..),
                                HexError::Failed {
                                    code: Some(code), ..
                                },
                            ) if matches!(
                                code.as_str(),
                                "recording-changed" | "stop-unconfirmed" | "not-recording"
                            ) =>
                            {
                                plain(&e)
                            }
                            (
                                Action::Stop(..),
                                HexError::Failed {
                                    code: Some(code), ..
                                },
                            ) if code.starts_with("native-") => plain(&e),
                            (Action::Stop(..), _) => "Could not stop recording. Stop it from Hex.",
                            _ => plain(&e),
                        });
                        if let Action::Stop(recording, _) = action {
                            self.hex_stop_failed(recording, &e, checked, applied);
                            // Retain the native recorder while its recording
                            // is still active so a repeated Stop reaches the
                            // same backend; release it only on a terminal
                            // outcome with nothing left recording.
                            if !self.native_recording_active() {
                                self.release_native_recorder();
                            }
                        }
                    }
                }
            }
            Action::Set(key) => {
                self.hex.busy_keys.remove(&key);
                match r {
                    Ok(()) => {
                        self.hex.shell.saved = Some(Instant::now() + Duration::from_secs(2));
                        self.hex.fresh.insert(key);
                        self.hex_spawn(|e| Msg::Settings(e.settings_list()));
                    }
                    Err(e) => {
                        self.hex.row_errors.insert(key, plain(&e).into());
                    }
                }
            }
            Action::Model => {
                self.hex.model_busy = false;
                match r {
                    Ok(()) => {
                        self.hex.models_note = None;
                        self.hex.data_dirty = true;
                        self.hex_refresh_if_due();
                    }
                    Err(e) => self.hex.models_note = Some(plain(&e)),
                }
            }
            Action::Add | Action::Remove => {
                self.hex.vocab_busy = false;
                match r {
                    Ok(()) => {
                        self.hex.shell.saved = Some(Instant::now() + Duration::from_secs(2));
                        self.hex.vocab_error = None;
                        self.hex_spawn(|e| Msg::Vocabulary(e.vocabulary_list()));
                    }
                    Err(e) => self.hex.vocab_error = Some(plain(&e)),
                }
            }
        }
    }

    fn hex_change_model(&mut self, id: &str, action: ModelAction) {
        if rune::tooling::headless_run().is_some()
            || self.hex.installation_blocker().is_some()
            || self.hex.model_busy
            || self.hex_recording()
            || self
                .hex
                .state()
                .is_none_or(|st| st.dictating != Some(false) || st.model.preparing.is_some())
        {
            return;
        }
        let Some(model) = self.hex.models.iter().find(|m| m.id == id) else {
            return;
        };
        if model_action(model, self.hex.can(Feature::ModelInstall)) != Some(action) {
            return;
        }
        let feature = match action {
            ModelAction::Use => Feature::ModelUse,
            ModelAction::Install => Feature::ModelInstall,
            ModelAction::OpenHex => Feature::WindowShow,
        };
        if !self.hex.can(feature) {
            return;
        }
        self.hex.model_busy = true;
        self.hex.models_note = None;
        let id = id.to_owned();
        self.hex_spawn(move |e| {
            Msg::Done(
                Action::Model,
                match action {
                    ModelAction::Use => e.model_use(&id),
                    ModelAction::Install => e.model_install(&id),
                    ModelAction::OpenHex => e.open_models(),
                },
            )
        });
    }

    pub(super) fn hex_check_settings(&mut self) {
        if self.hex.settings_status_pending {
            return;
        }
        self.hex.settings_status_pending = true;
        self.hex_spawn(|engine| Msg::SettingsStatus(sample_status(|| engine.status_for_command())));
    }

    fn hex_connection_status_unknown(&self) -> bool {
        self.hex.connection.expired()
            || (self.hex.retry_start.is_some()
                && self.hex_recording()
                && !self.hex_fresh_recording())
    }

    /// A known native snapshot answers for the built-in backend: Hex being
    /// down or expired says nothing about a native recording.
    pub fn hex_status_unknown(&self) -> bool {
        if self.native_live_snapshot().is_some() {
            return false;
        }
        self.hex_connection_status_unknown()
            || (self.hex_recording() && !matches!(self.hex.status, Some(Ok(_))))
    }

    pub(super) fn hex_start_was_unidentified(&self) -> bool {
        self.hex.start_failure == Some(START_SOURCE_MISSING)
    }

    pub(super) fn hex_has_starting_target(&self) -> bool {
        !self.hex.connection.expired()
            && matches!(&self.hex.status, Some(Ok(state)) if state.meeting_state == "starting"
                && state.recording.is_some())
    }

    pub(super) fn hex_connection_tick(&mut self, tx: &mut Tx) -> bool {
        let now = Instant::now();
        self.hex_visibility(window_shown());
        let expired = self.hex_expire_start();
        if let Some(left) = self
            .start_confirmation_left()
            .filter(|left| !left.is_zero())
        {
            tx.wake_after(left);
        }
        if self.hex.visibility.is_some() && !self.hex_connection_status_unknown() {
            self.hex.connection.reset_recovery_backoff();
        } else if cfg!(windows)
            && self.hex.visible
            && window_shown()
            && !self.hex.record_busy
            && let Some(waker) = self.waker.clone()
            && self.hex.connection.begin_recovery(now, tx)
        {
            if self.hex.visibility.is_none() {
                self.hex_start(waker);
            }
            if !self.hex_spawn(|engine| {
                Msg::RecoveryStatus(sample_status(|| engine.status_for_command()))
            }) {
                tx.wake_after(self.hex.connection.finish_recovery(now));
            }
        }
        expired | self.hex.connection.tick(tx, now) | self.hex_stop_tick(now, tx)
    }

    /// Hex reported not running, or its last good answer expired, and no recording is
    /// remembered: the state a user trigger may re-probe. Connected and recording
    /// states never qualify.
    fn hex_unreachable_for_probe(&self) -> bool {
        (self.hex.stopped() || self.hex.connection.stopped() || self.hex.connection.expired())
            && !self.hex_recording()
            && !self.hex_stop_pending()
            && !self.hex.record_busy
    }

    /// Requests an immediate status sample through the existing watcher sample path,
    /// debounced to one per second while Hex is unreachable.
    pub(super) fn hex_trigger_probe_at(&mut self, now: Instant) -> bool {
        let unreachable = self.hex_unreachable_for_probe();
        if !self.hex.connection.request_trigger_probe(now, unreachable) {
            return false;
        }
        if super::isolated() {
            return true;
        }
        self.hex_spawn(|engine| Msg::ObservedStatus(sample_status(|| engine.status())))
    }

    /// The focus and hover trigger used by the window and the New meeting button.
    pub(super) fn hex_trigger_probe(&mut self) -> bool {
        self.hex_trigger_probe_at(Instant::now())
    }

    fn hex_live_meeting_id(&self) -> Option<&str> {
        Some(self.live.as_ref()?.session.as_ref()?.id.as_str())
    }

    fn hex_resume_target(&self) -> Option<&str> {
        self.selected.as_deref().or(self.hex_live_meeting_id())
    }

    pub(super) fn hex_recheck_resume(&mut self) {
        if self.hex.record_busy {
            return;
        }
        let Some(meeting) = self.hex_resume_target().map(str::to_owned) else {
            return;
        };
        let selected = self.selected.clone();
        self.hex_spawn_record_command(RecordCommand::RecheckResume, move |engine| {
            let sample = sample_status(|| engine.status_for_command());
            Msg::RecheckResume(selected, meeting, sample)
        });
    }
    pub(super) fn hex_recheck_start(&mut self) {
        self.hex_spawn_record_command(RecordCommand::RecheckStart, |engine| {
            Msg::RecheckStart(sample_status(|| engine.status_for_command()))
        });
    }

    pub(super) fn hex_start_needs_recheck(&self) -> bool {
        self.hex.start_recheck_after.is_some()
    }

    fn hex_start_rechecked(&mut self, sent: Instant) -> bool {
        let Some(after) = self.hex.start_recheck_after else {
            return true;
        };
        if self.hex.start_command.is_some() {
            self.hex.error =
                Some("Hex has not answered the previous recording request. Try again.");
            return false;
        }
        if sent < after
            || self.hex.last_status_request.is_some_and(|last| sent < last)
            || !self.hex_stop_confirmed()
        {
            self.hex.error = Some("Could not get a fresh recording status from Hex. Try again.");
            return false;
        }
        self.hex.start_recheck_after = None;
        true
    }

    pub(super) fn hex_owns_live_start(&self) -> bool {
        self.hex.start_command.as_ref().is_some_and(|command| {
            !command.retired
                && command.recording.is_some()
                && command.recording == self.live.as_ref().map(|l| l.recording_id)
        })
    }

    pub(super) fn hex_detach_start_command(&mut self) {
        if self.hex_owns_live_start() {
            self.hex.start_command.as_mut().unwrap().retired = true;
            self.hex.start_recheck_after = Some(Instant::now());
            self.hex.record_busy = false;
            self.hex.error = Some(START_CONFIRMATION_MISSING);
            self.hex.start_failure = self.hex.error;
        }
    }

    fn hex_take_start_command(&mut self, sequence: u64) -> Option<StartCommand> {
        let command = self
            .hex
            .start_command
            .take_if(|command| command.sequence == sequence)?;
        if command.retired {
            // An idle response sampled before the old command ended cannot admit a retry.
            self.hex.start_recheck_after = Some(Instant::now());
        } else {
            self.hex.record_busy = false;
        }
        Some(command)
    }

    /// Binds a confirmed Start reply id to the attempt that sent it. Only the
    /// matching active or persisted pending Start may claim the physical part;
    /// a retired or superseded completion never reaches here.
    fn hex_bind_confirmed_start(&mut self, command: &StartCommand, id: &str) {
        // A native AcceptedConfirmed id is confirmed by the built-in backend
        // itself, so the Hex ConfirmedStartId cap must not gate it.
        let native_confirmed = self.native_backend_owns();
        if command.retired
            || command.recording != self.live.as_ref().map(|live| live.recording_id)
            || !sidenote::hex_engine::HexEngine::valid_recording_id(id)
            || (!native_confirmed && !self.hex.can(Feature::ConfirmedStartId))
        {
            return;
        }
        let Some(meeting) = command.meeting.as_deref() else {
            return;
        };
        let pending_matches = self
            .live
            .as_ref()
            .and_then(|live| live.session.as_ref())
            .is_some_and(|session| session.id == meeting && session.pending_start_ms.is_some());
        if pending_matches {
            self.parts_confirm_start(id);
        }
    }

    pub fn hex_recording(&self) -> bool {
        self.hex.recording().is_some()
    }

    pub(super) fn hex_can_adopt_live(&self) -> bool {
        self.hex_recording()
            && (self.hex.start_recheck_after.is_none() || self.hex_confirmed_recording())
    }

    pub(super) fn hex_fresh_recording(&self) -> bool {
        !self.hex.connection.expired()
            && matches!(&self.hex.status, Some(Ok(state)) if state.meeting_state == "recording")
    }

    #[cfg(test)]
    pub(super) fn hex_fixture_requested_start(&mut self) {
        self.hex.start_observation = Some(StartObservation {
            requested_at: Instant::now() - Duration::from_millis(1),
            recording_seen: false,
            resolved: None,
        });
    }

    pub(super) fn hex_start_recording_observed(&self) -> bool {
        let start = self.hex.start_observation.as_ref();
        self.hex_fresh_recording()
            && start
                .zip(self.hex.last_status_request)
                .is_some_and(|(start, sent)| sent > start.requested_at)
    }

    /// A fresh status confirms that Hex is recording and gives the part Sidenote can own.
    pub(super) fn hex_confirmed_recording(&self) -> bool {
        self.hex_fresh_recording() && recording_id(self).is_some_and(|id| !id.is_empty())
    }

    pub(super) fn pending_recording_start(&self) -> bool {
        self.live
            .as_ref()
            .filter(|live| !live.start_failed)
            .and_then(|live| live.session.as_ref())
            .is_some_and(|m| m.pending_start_ms.is_some())
    }

    pub(super) fn hex_stop_confirmed(&self) -> bool {
        !self.hex_status_unknown() && matches!(&self.hex.status, Some(Ok(s)) if stop::terminal(s))
    }

    pub fn hex_running(&self) -> bool {
        self.hex.running()
    }

    pub fn hex_record_busy(&self) -> bool {
        self.hex.record_busy || self.hex_stop_pending()
    }

    pub(super) fn hex_start_unresolved(&self, meeting: Option<&str>) -> bool {
        self.hex
            .start_command
            .as_ref()
            .is_some_and(|command| meeting.is_none_or(|id| command.meeting.as_deref() == Some(id)))
    }

    fn hex_queue_record_command(
        &mut self,
        command: RecordCommand,
        submit: impl FnOnce(&Self) -> bool,
    ) -> bool {
        self.hex.record_busy = true;
        self.hex.error = None;
        if submit(self) {
            return true;
        }
        self.hex_record_dispatch_failed(command);
        false
    }

    fn hex_spawn_record_command(
        &mut self,
        command: RecordCommand,
        work: impl FnOnce(HexEngine) -> Msg + Send + 'static,
    ) {
        self.hex_queue_record_command(command, |s| {
            s.hex_spawn(move |engine| command.run(|| work(engine)))
        });
    }

    pub(super) fn hex_confirmed_start_matches_status(&self) -> bool {
        let Some(status_id) = recording_id(self) else {
            return false;
        };
        if status_id.is_empty() {
            return false;
        }
        self.live
            .as_ref()
            .and_then(|live| live.session.as_ref())
            .is_some_and(|m| {
                m.pending_start_ms.is_some()
                    && m.pending_start_id.as_deref() == Some(status_id.as_str())
            })
    }

    #[cfg(test)]
    pub(super) fn hex_set_caps(&mut self, caps: Capabilities) {
        self.hex.caps = Some(caps);
    }

    /// Capable pins resolve live folders only by explicit recording id.
    /// Kept while Hex is briefly unreachable: the caps stay until a new version
    /// replaces them, so a dropped status never reopens time inference.
    pub(super) fn hex_explicit_id_only(&self) -> bool {
        let caps = self.hex.caps.as_ref();
        caps.and_then(|caps| caps.get(&Feature::ConfirmedStartId)) == Some(&Support::Supported)
    }

    pub(super) fn hex_can_attach_pending(&self) -> bool {
        if self.native_confirmed_recording() {
            return match self
                .live
                .as_ref()
                .and_then(|live| live.session.as_ref())
                .and_then(|m| m.pending_start_id.as_deref())
            {
                Some(pending) => recording_id(self).as_deref() == Some(pending),
                None => true,
            };
        }
        // New pins bind the Start reply id to the requesting attempt, so a
        // status poll must not correlate an accepted Start to another recording.
        // It may still adopt the remembered confirmed id once its manifest lands.
        if self.hex.can(Feature::ConfirmedStartId) && !self.hex_confirmed_start_matches_status() {
            return false;
        }
        self.hex_fresh_recording()
            && !self.hex_start_unresolved(None)
            && self.hex.start_observation.as_ref().is_none_or(|start| {
                start
                    .resolved
                    .zip(self.hex.last_status_request)
                    .is_some_and(|((resolved_at, unchanged), sent)| {
                        !unchanged && sent > resolved_at
                    })
            })
    }

    pub(super) fn hex_expire_start(&mut self) -> bool {
        if self.hex.start_observation.is_none() && self.pending_recording_start() {
            return false;
        }
        if (self.hex.record_busy || self.hex_stop_pending()) && !self.hex_owns_live_start()
            || self
                .hex
                .state()
                .is_some_and(|state| state.meeting_state == "recording")
        {
            return false;
        }
        let start = self.hex.start_observation.as_ref();
        let resolved = start.and_then(|start| start.resolved);
        let terminal = self.hex_stop_confirmed()
            && self.hex.start_command.is_none()
            && resolved
                .zip(self.hex.last_status_request)
                .is_some_and(|((at, _), observed)| observed >= at);
        let unchanged = terminal
            && self.pending_recording_start()
            && resolved.is_some_and(|(_, unchanged)| unchanged);
        if !unchanged && self.start_confirmation_left() != Some(Duration::ZERO) {
            return false;
        }
        let message = start.map_or(START_CONFIRMATION_MISSING, |start| {
            start.failure_message(terminal)
        });
        self.hex_retire_start(message);
        true
    }

    pub(super) fn hex_retire_start(&mut self, message: &'static str) {
        self.hex.start_observation = None;
        self.hex.start_recheck_after = Some(Instant::now());
        self.hex.retry_start = self
            .live
            .as_ref()
            .and_then(|live| (live.phase == super::live::Phase::Starting).then_some(message));
        if let Some(live) = &self.live
            && (self.hex.retry_start.is_some() || self.pending_recording_start())
            && (!self.hex.record_busy || self.hex_owns_live_start())
        {
            self.hex
                .stop
                .take_if(|stop| stop.recording == live.recording_id);
            self.hex
                .notes_stop_recording
                .take_if(|id| *id == live.recording_id);
        }
        self.parts_start_failed();
        self.hex.start_failure = Some(message);
        self.hex.error = Some(message);
    }

    fn hex_record_dispatch_failed(&mut self, command: RecordCommand) {
        let native_confirmed = self.native_confirmed_recording();
        // Mirror `hex_done`: release the retained recorder only when no native
        // recording is active, so a failed Stop (or a Start that may have
        // landed) keeps the backend a retry must reach instead of orphaning it.
        if !self.native_recording_active() {
            self.release_native_recorder();
        }
        if let RecordCommand::Start(sequence) = command {
            let Some(command) = self.hex_take_start_command(sequence) else {
                return;
            };
            if let Some(action) = command.action {
                connection::Connection::log_action(action, "completed");
            }
            if !command.retired && command.recording == self.live.as_ref().map(|l| l.recording_id) {
                let message = "Could not start the built-in recording command.";
                if self.hex_confirmed_recording() || native_confirmed {
                    self.hex.error = Some(message);
                } else {
                    self.hex_retire_start(message);
                }
            }
            return;
        }
        self.hex.record_busy = false;
        if let RecordCommand::Stop(recording) = command {
            self.hex.stop = None;
            self.hex.notes_stop_recording = None;
            self.hex.error = Some("Could not stop recording. Try Stop again.");
            if let Some(live) = &mut self.live {
                super::response_time::failed(live.take_notes_timing(recording));
            }
        } else {
            self.hex.error = Some("Could not start the built-in recording command. Try again.");
            if matches!(command, RecordCommand::RecheckStart) {
                self.hex.connection.finish_action();
            }
        }
    }

    /// The current native snapshot: a fresh fold of the retained backend when
    /// one is kept (so a status set without a watcher still reads), else the
    /// last watcher-published snapshot for the chosen backend.
    fn native_poll(&self) -> Option<NativeLive> {
        match &self.hex.native_recorder {
            Some(backend) => fold_native_live(backend, self.hex.native_live.as_ref(), None),
            None if self.hex.recorder_choice == RecorderChoice::Native => {
                self.hex.native_live.clone()
            }
            None => None,
        }
    }

    /// The native live snapshot for the UI, or `None` on the Hex path: the
    /// persisted choice or a retained recorder gates it, so a Hex recording
    /// never reads native state.
    pub(super) fn native_live_snapshot(&self) -> Option<NativeLive> {
        if self.hex.recorder_choice != RecorderChoice::Native && self.hex.native_recorder.is_none()
        {
            return None;
        }
        self.native_poll()
    }

    /// Applies one watcher-published snapshot and re-syncs the live page, as a
    /// Hex status sample does. An idle snapshot after an active one ends the
    /// watcher with the recording that fed it.
    pub(super) fn apply_native_live(&mut self, mut live: NativeLive) {
        // A snapshot queued before its recorder was released (or superseded by
        // a newer watcher) must not resurrect cleared native state.
        if self.hex.native_recorder.is_none()
            || live.generation != self.hex.native_watcher_generation
        {
            return;
        }
        let mut previous_active = false;
        if let Some(previous) = &self.hex.native_live {
            previous_active =
                !matches!(previous.live, sidenote_recorder::watcher::LiveStatus::Idle);
            let (paused_total, paused_since) = native_pause_accounting(
                Some(previous),
                &live.recording_id.clone(),
                live.paused,
                Instant::now(),
            );
            live.paused_total = paused_total;
            live.paused_since = paused_since;
        }
        let idle_after_active = matches!(live.live, sidenote_recorder::watcher::LiveStatus::Idle)
            && (live.saw_active || previous_active);
        self.hex.native_live = Some(live);
        if idle_after_active {
            self.stop_native_watcher();
        }
        self.live_sync();
    }

    /// Starts the native watcher for the retained recorder and its forwarder
    /// to the UI event channel. A second start while one runs is a no-op.
    pub(super) fn start_native_watcher(&mut self) {
        if self.hex.native_watcher.is_some() {
            return;
        }
        let Some(backend) = self.hex.native_recorder.clone() else {
            return;
        };
        self.hex.native_watcher_generation = self.hex.native_watcher_generation.wrapping_add(1);
        let generation = self.hex.native_watcher_generation;
        self.hex.native_live = None;
        let (statuses, statuses_rx) = mpsc::sync_channel(8);
        let shutdown = Arc::new(AtomicBool::new(false));
        let watcher = sidenote_recorder::watcher::spawn_watcher(
            Arc::clone(&backend),
            Duration::from_millis(250),
            Arc::clone(&shutdown),
            statuses,
        );
        let events = self.events_tx.clone();
        let waker = self.waker.clone();
        let forwarder_shutdown = Arc::clone(&shutdown);
        let forwarder = thread::Builder::new()
            .name("native-ui-status".into())
            .spawn(move || {
                let mut last_status = sidenote_recorder::watcher::LiveStatus::Idle;
                let mut last: Option<NativeLive> = None;
                loop {
                    match statuses_rx.recv_timeout(Duration::from_millis(250)) {
                        Ok(status) => {
                            last_status = status;
                            if forwarder_shutdown.load(Ordering::Relaxed) {
                                break;
                            }
                            if let Some(mut live) =
                                fold_native_live(&backend, last.as_ref(), Some(last_status.clone()))
                            {
                                live.generation = generation;
                                if forwarder_shutdown.load(Ordering::Relaxed) {
                                    break;
                                }
                                let _ = events.send(Event::Hex(Msg::NativeLive(live.clone())));
                                if let Some(wake) = &waker {
                                    wake();
                                }
                                last = Some(live);
                            }
                        }
                        Err(RecvTimeoutError::Timeout) => {
                            if forwarder_shutdown.load(Ordering::Relaxed) {
                                break;
                            }
                            if let Some(previous) = &last
                                && !matches!(
                                    previous.live,
                                    sidenote_recorder::watcher::LiveStatus::Idle
                                )
                                && let Some(mut live) = fold_native_live(
                                    &backend,
                                    Some(previous),
                                    Some(last_status.clone()),
                                )
                                && native_levels_changed(previous, &live)
                            {
                                live.generation = generation;
                                if forwarder_shutdown.load(Ordering::Relaxed) {
                                    break;
                                }
                                let _ = events.send(Event::Hex(Msg::NativeLive(live.clone())));
                                if let Some(wake) = &waker {
                                    wake();
                                }
                                last = Some(live);
                            }
                        }
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                }
            });
        match forwarder {
            Ok(handle) => {
                self.hex.native_watcher = Some(NativeWatcher {
                    shutdown,
                    watcher: Some(watcher),
                    forwarder: Some(handle),
                });
            }
            Err(_) => {
                shutdown.store(true, Ordering::Relaxed);
                let _ = watcher.join();
            }
        }
    }

    /// Stops the native watcher threads, joining both before returning.
    pub(super) fn stop_native_watcher(&mut self) {
        if let Some(mut watcher) = self.hex.native_watcher.take() {
            watcher.stop();
        }
    }

    /// Releases the retained recorder after one last fold, stopping its
    /// watcher first so no thread outlives the backend it polled and no
    /// queued forwarder event can overwrite the cleared snapshot.
    pub(super) fn release_native_recorder(&mut self) {
        self.stop_native_watcher();
        self.hex.native_live = None;
        if let Some(backend) = &self.hex.native_recorder
            && let Some(live) = fold_native_live(backend, None, None)
        {
            self.hex.native_live = Some(live);
        }
        self.hex.native_live = None;
        self.hex.native_recorder = None;
    }

    /// Whether the built-in recorder is paused right now.
    pub(super) fn native_paused(&self) -> bool {
        self.native_live_snapshot().is_some_and(|live| live.paused)
    }

    /// Pauses capture of the active built-in recording, scoped to its id.
    pub(super) fn native_pause_recording(&mut self) {
        self.native_set_paused(true);
    }

    /// Resumes capture of the paused built-in recording, scoped to its id.
    pub(super) fn native_resume_recording(&mut self) {
        self.native_set_paused(false);
    }

    fn native_set_paused(&mut self, paused: bool) {
        let Some(snapshot) = self.native_live_snapshot() else {
            self.hex.error = Some("No built-in recording is active.");
            return;
        };
        let Some(id) = snapshot
            .recording_id
            .as_deref()
            .and_then(sidenote_recorder::RecordingId::new)
        else {
            self.hex.error = Some("No built-in recording is active.");
            return;
        };
        let backend = self.recorder_backend();
        let result = if paused {
            backend.pause(&id)
        } else {
            backend.resume(&id)
        };
        match result {
            Ok(()) => {
                if let Some(live) = fold_native_live(&backend, self.hex.native_live.as_ref(), None)
                {
                    self.hex.native_live = Some(live);
                }
                self.hex.error = None;
            }
            Err(sidenote_recorder::RecorderError::Unsupported) => {
                self.hex.error = Some(if paused {
                    "This recorder cannot pause."
                } else {
                    "This recorder cannot resume."
                });
            }
            Err(sidenote_recorder::RecorderError::NotRecording) => {
                self.hex.error = Some("No built-in recording is active.");
            }
            Err(_) => {
                self.hex.error = Some(if paused {
                    "Could not pause the built-in recording."
                } else {
                    "Could not resume the built-in recording."
                });
            }
        }
    }

    /// Whether the retained built-in recorder owns a starting, recording or
    /// finishing recording right now.
    pub(super) fn native_recording_active(&self) -> bool {
        self.hex.native_recorder.is_some()
            && self.native_poll().is_some_and(|live| {
                !matches!(live.live, sidenote_recorder::watcher::LiveStatus::Idle)
            })
    }

    /// Whether the retained built-in recorder confirms a recording is capturing.
    pub(super) fn native_confirmed_recording(&self) -> bool {
        self.hex.native_recorder.is_some()
            && self.native_poll().is_some_and(|live| {
                matches!(
                    live.live,
                    sidenote_recorder::watcher::LiveStatus::Recording { .. }
                )
            })
    }

    /// The active built-in recording's id, from a fresh fold.
    pub(super) fn native_active_recording_id(&self) -> Option<String> {
        self.native_poll()
            .and_then(|live| live.recording_id)
            .filter(|id| !id.is_empty())
    }

    /// Whether a fresh native fold positively reports the backend idle: a
    /// status error folds to `None` and never counts as stopped.
    pub(super) fn native_positive_idle(&self) -> bool {
        self.native_poll()
            .is_some_and(|live| matches!(live.live, sidenote_recorder::watcher::LiveStatus::Idle))
    }

    /// Whether the built-in backend, rather than Hex, owns stop and status:
    /// the persisted choice selects it, or a retained recorder is active.
    pub(super) fn native_backend_owns(&self) -> bool {
        self.hex.recorder_choice == RecorderChoice::Native || self.native_recording_active()
    }

    /// Whether switching recorder choice must wait: some backend is starting,
    /// recording or finishing, or a stop is still pending.
    pub(super) fn recorder_choice_change_blocked(&self) -> bool {
        self.hex_stop_pending()
            || self.hex.start_command.is_some()
            || self.hex_recording()
            || self.hex_has_starting_target()
            || self.native_recording_active()
            || self
                .hex
                .state()
                .is_some_and(|state| !stop::terminal(state) && state.recording.is_some())
    }

    /// The backend that owns live start/stop/status/levels: always the
    /// built-in recorder, reusing the retained instance when one is kept so
    /// stop and status reach the backend holding the active id. The stored
    /// recorder choice never selects a different backend here.
    pub(super) fn recorder_backend(&self) -> Arc<dyn sidenote::recorder::RecorderBackend> {
        self.hex
            .native_recorder
            .clone()
            .unwrap_or_else(sidenote::recorder::native_backend)
    }

    pub(super) fn recorder_status(
        &self,
    ) -> Result<sidenote_recorder::RecorderStatus, sidenote_recorder::RecorderError> {
        self.recorder_backend().status()
    }

    pub fn hex_record_start(&mut self) {
        let native = self.hex.recorder_choice == RecorderChoice::Native
            || self.hex.native_recorder.is_some();
        if self.hex.start_command.is_some() || (!native && self.hex_start_needs_recheck()) {
            self.hex.connection.finish_action();
            return;
        }
        if !super::updates::listener_ready(self)
            || self.hex_record_busy()
            || (!native
                && (self.hex.installation_blocker().is_some()
                    || self.hex.connection.slow(&self.hex.status)
                    || !self.hex.can(Feature::RecordStart)
                    || self.hex.recording().is_some()
                    || self
                        .hex
                        .state()
                        .is_some_and(|state| state.labs.state("meetings") == Some(false))))
        {
            self.hex_retire_start(START_CONFIRMATION_MISSING);
            self.hex.connection.finish_action();
            return;
        }
        let cached = self.hex.caps.clone().unwrap_or_default();
        self.hex.retry_start = None;
        self.hex.start_failure = None;
        self.hex.start_observation = Some(StartObservation {
            requested_at: Instant::now(),
            recording_seen: false,
            resolved: None,
        });
        self.hex.connection.action_stage("request_sent");
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQUENCE: AtomicU64 = AtomicU64::new(1);
        let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        self.hex.start_command = Some(StartCommand {
            sequence,
            action: self.hex.connection.take_action(),
            recording: self.live.as_ref().map(|l| l.recording_id),
            meeting: self.hex_live_meeting_id().map(str::to_owned),
            retired: false,
        });
        if native {
            let backend = self.recorder_backend();
            self.hex.native_recorder = Some(Arc::clone(&backend));
            self.start_native_watcher();
            let request = sidenote_recorder::StartRequest {
                title: None,
                microphone: self.hex.recorder_microphone.clone(),
                system_audio: self.hex.recorder_system_audio,
            };
            self.hex_spawn_record_command(RecordCommand::Start(sequence), move |_engine| {
                Msg::StartDone(sequence, map_native_start(backend.start(&request)))
            });
            return;
        }
        self.hex_spawn_record_command(RecordCommand::Start(sequence), move |engine| {
            Msg::StartDone(sequence, engine.record_start(None, &cached))
        });
    }

    pub fn hex_record_stop(&mut self, displayed_id: Option<String>) {
        self.hex_submit_stop(displayed_id, false);
    }

    pub(super) fn hex_stop_observed(
        &mut self,
        displayed_id: Option<String>,
        start_ms: Option<i64>,
    ) {
        let generate_notes = self.notes_request_problem().is_none();
        self.hex_stop_observed_with_notes(displayed_id, start_ms, generate_notes);
    }

    pub(super) fn hex_pause_observed(
        &mut self,
        displayed_id: Option<String>,
        start_ms: Option<i64>,
    ) {
        self.hex_stop_observed_with_notes(displayed_id, start_ms, false);
    }

    fn hex_stop_observed_with_notes(
        &mut self,
        displayed_id: Option<String>,
        start_ms: Option<i64>,
        generate_notes: bool,
    ) {
        self.hex_submit_stop_with(
            displayed_id,
            None,
            generate_notes,
            move |engine, id, cached| engine.record_stop_observed(id, cached, start_ms),
        );
    }

    pub(super) fn hex_submit_stop(&mut self, displayed_id: Option<String>, generate_notes: bool) {
        self.hex_submit_stop_with(displayed_id, None, generate_notes, HexEngine::record_stop);
    }

    /// Without recorder-scoped Stop a pending Start has no manifest to check against.
    pub(in crate::ui) fn hex_scoped_stop_supported(&self) -> bool {
        self.hex.can(Feature::RecorderScopedStop)
    }

    pub(super) fn hex_submit_scoped_stop(&mut self, part: String, generate_notes: bool) {
        self.hex_submit_stop_with(
            recording_id(self),
            Some(part),
            generate_notes,
            HexEngine::record_stop_scoped,
        );
    }

    fn hex_submit_stop_with(
        &mut self,
        displayed_id: Option<String>,
        target_part: Option<String>,
        generate_notes: bool,
        stop: impl FnOnce(&HexEngine, &str, &Capabilities) -> RecordStopResult + Send + 'static,
    ) {
        if self.native_backend_owns() {
            if target_part
                .as_deref()
                .is_some_and(|part| self.native_active_recording_id().as_deref() != Some(part))
            {
                self.hex.error =
                    Some("The recording changed before Stop was pressed. Stop was not sent.");
                return;
            }
            self.hex_submit_stop_native(displayed_id, generate_notes);
            return;
        }
        if self.hex_stop_pending() {
            return;
        }
        if displayed_id != self.hex.recording().and_then(|r| r.id.clone()) {
            self.hex.error = Some(
                "The recording changed before Stop was pressed. Stop was not sent. Stop it from Hex.",
            );
            return;
        }
        let pressed = Instant::now();
        let pressed_at = chrono::Utc::now().timestamp_millis();
        // Notes typed on the live page reach the folder before the pipeline can start.
        self.live_flush();
        if !self.hex_recording() {
            if self.hex_running() {
                self.live_sync();
            }
            if self
                .live
                .as_ref()
                .is_some_and(|live| live.phase == super::live::Phase::Making)
            {
                self.leave_live();
            }
            self.hex.error = stop_blocked(self);
            return;
        }
        if let Some(reason) = stop_blocked(self) {
            self.hex.error = Some(reason);
            return;
        }
        let expected_id = target_part.or(displayed_id).unwrap_or_default();
        let cached = self.hex.caps.clone().unwrap_or_default();
        self.hex.record_busy = true;
        self.hex.error = None;
        let engine = self.hex.engine.clone();
        let recording = self.live.as_mut().map_or(0, |live| {
            if live.session.is_none() {
                live.notes_response_time =
                    super::Operation::at(super::TimedAction::Notes, pressed).defer();
            }
            live.recording_id
        });
        self.hex_begin_stop(recording, pressed, !expected_id.is_empty());
        self.hex_bind_stop_input(&expected_id, pressed_at, generate_notes);
        let command = RecordCommand::Stop(recording);
        let failure = Msg::RecordDispatchFailed(command);
        let mut guard = super::edit_worker::CompletionGuard::new(self, Event::Hex, failure);
        if self.live_work(move || {
            let completion = command.run(|| {
                let (status, result) = stop(&engine, &expected_id, &cached);
                Msg::Done(
                    Action::Stop(recording, StopReply::boxed(pressed, status)),
                    result,
                )
            });
            guard.finish(completion);
        }) {
            self.hex.notes_stop_recording = generate_notes.then_some(recording);
        }
    }

    /// Built-in stop: the same live tail as Hex stop, over the chosen backend.
    /// Scoped per-part and observed stops have no native equivalent yet, so a
    /// native pause is a plain stop of the active recording.
    fn hex_submit_stop_native(&mut self, displayed_id: Option<String>, generate_notes: bool) {
        if self.hex_stop_pending() {
            return;
        }
        let backend = self.recorder_backend();
        let expected_id = match self.recorder_status() {
            Ok(sidenote_recorder::RecorderStatus::Recording { id, .. })
            | Ok(sidenote_recorder::RecorderStatus::Starting(id))
            | Ok(sidenote_recorder::RecorderStatus::Finishing(id)) => id.as_str().to_owned(),
            _ => {
                self.hex.error = Some("No built-in recording is active.");
                return;
            }
        };
        if displayed_id
            .as_deref()
            .is_some_and(|displayed| displayed != expected_id)
        {
            self.hex.error =
                Some("The recording changed before Stop was pressed. Stop was not sent.");
            return;
        }
        let Some(native_id) = sidenote_recorder::RecordingId::new(expected_id.clone()) else {
            self.hex.error = Some("No built-in recording is active.");
            return;
        };
        let pressed = Instant::now();
        let pressed_at = chrono::Utc::now().timestamp_millis();
        self.live_flush();
        self.hex.record_busy = true;
        self.hex.error = None;
        let recording = self.live.as_mut().map_or(0, |live| {
            if live.session.is_none() {
                live.notes_response_time =
                    super::Operation::at(super::TimedAction::Notes, pressed).defer();
            }
            live.recording_id
        });
        self.hex_begin_stop(recording, pressed, true);
        self.hex_bind_stop_input(&expected_id, pressed_at, generate_notes);
        let command = RecordCommand::Stop(recording);
        let failure = Msg::RecordDispatchFailed(command);
        let mut guard = super::edit_worker::CompletionGuard::new(self, Event::Hex, failure);
        if self.live_work(move || {
            let completion = command.run(|| {
                let (status, result) = map_native_stop(backend.stop(&native_id));
                Msg::Done(
                    Action::Stop(recording, StopReply::boxed(pressed, status)),
                    result,
                )
            });
            guard.finish(completion);
        }) {
            // Keep the retained native recorder until the stop completion is
            // applied in `hex_done`, so a failed stop can be retried against
            // the same backend instance.
            self.hex.notes_stop_recording = generate_notes.then_some(recording);
        }
    }

    /// Sends one setting, and only when the value differs from what Hex reports.
    fn hex_set(&mut self, key: &str, value: String) {
        if !self.hex.can(Feature::SettingsSet) || self.hex.busy_keys.contains(key) {
            return;
        }
        let Some(st) = self.hex.setting(key) else {
            return;
        };
        if !editable(st) || !changed(st, &value) {
            return;
        }
        self.hex.busy_keys.insert(key.to_string());
        self.hex.row_errors.remove(key);
        let key = key.to_string();
        self.hex_spawn(move |e| {
            let r = e.settings_set(&key, &value);
            Msg::Done(Action::Set(key), r)
        });
    }

    fn hex_keep_audio(&mut self, choice: &str) {
        self.hex.select_open = None;
        let value = match choice {
            "Same as meetings" => "none",
            "24 hours" => "day",
            "7 days" => "week",
            "1 month" => "month",
            "Forever" => "forever",
            _ => return,
        };
        let audio = AudioRetention::from_settings(&self.hex.settings);
        if !self.hex.can(Feature::SettingsSet)
            || self.hex.settings_note.is_some()
            || self.hex.busy_keys.contains("meetings.audio_retention")
            || !audio.editable
        {
            return;
        }
        self.hex.busy_keys.insert("meetings.audio_retention".into());
        self.hex.row_errors.remove("meetings.audio_retention");
        self.hex_spawn(move |e| {
            let result = audio.set(&e, value);
            let settings = e.settings_list();
            Msg::AudioSettings(result, settings)
        });
    }

    fn hex_toggle(&mut self, key: &str) {
        let Some(on) = self.hex.setting(key).and_then(|s| s.value.as_bool()) else {
            return;
        };
        self.hex_set(key, (!on).to_string());
    }

    fn hex_choose(&mut self, key: &str, value: &str) {
        self.hex.select_open = None;
        self.hex_set(key, value.to_string());
    }

    fn hex_commit(&mut self, key: &str) {
        let Some(st) = self.hex.setting(key) else {
            return;
        };
        let text = self
            .hex
            .drafts
            .get(key)
            .map(|d| d.text.trim().to_string())
            .unwrap_or_default();
        let valid = match st.kind.as_str() {
            "integer" => text.parse::<i64>().is_ok(),
            "number" => text.parse::<f64>().is_ok_and(f64::is_finite),
            _ => true,
        };
        if !valid {
            self.hex
                .row_errors
                .insert(key.to_string(), "Enter a number.".into());
            return;
        }
        self.hex_set(key, text);
    }

    fn hex_revert(&mut self, key: &str) {
        let text = self
            .hex
            .setting(key)
            .map(|s| setting_text(&s.value))
            .unwrap_or_default();
        self.hex.drafts.insert(key.to_string(), TextEdit::new(text));
        self.hex.row_errors.remove(key);
    }

    fn hex_vocab_add(&mut self) {
        let term = self.hex.term.text.trim().to_string();
        if term.is_empty() || self.hex.vocab_busy || !self.hex.can(Feature::VocabularyAdd) {
            return;
        }
        let sounds: Vec<String> = self
            .hex
            .sounds
            .text
            .split(',')
            .map(|w| w.trim().to_string())
            .filter(|w| !w.is_empty())
            .collect();
        self.hex.vocab_busy = true;
        self.hex.vocab_error = None;
        self.hex_spawn(move |e| {
            let sounds: Vec<&str> = sounds.iter().map(String::as_str).collect();
            let r = e.vocabulary_add(&term, &sounds);
            Msg::Done(Action::Add, r)
        });
        self.hex.term = TextEdit::default();
        self.hex.sounds = TextEdit::default();
    }

    fn hex_vocab_remove(&mut self, term: &str) {
        if self.hex.vocab_busy || !self.hex.can(Feature::VocabularyRemove) {
            return;
        }
        self.hex.vocab_busy = true;
        self.hex.vocab_error = None;
        let term = term.to_string();
        self.hex_spawn(move |e| {
            let r = e.vocabulary_remove(&term);
            Msg::Done(Action::Remove, r)
        });
    }
}

// ---- the status words -----------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui) enum RecorderAction {
    Fix,
    TurnOn,
    Repair,
    Restart,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui) enum RecorderState {
    Ready,
    SettingUp,
    NeedsAttention(RecorderAction),
}

impl RecorderState {
    pub(in crate::ui) const fn label(self) -> &'static str {
        match self {
            Self::Ready => "Ready to record",
            Self::SettingUp => "Setting up recording\u{2026}",
            Self::NeedsAttention(RecorderAction::Fix) => "Recording needs attention",
            Self::NeedsAttention(RecorderAction::TurnOn) => "Turn on meeting recording",
            Self::NeedsAttention(RecorderAction::Repair) => "Recording support needs repair",
            Self::NeedsAttention(RecorderAction::Unavailable) => LINUX_OFF,
            Self::NeedsAttention(RecorderAction::Restart) => "Recording is unavailable",
        }
    }

    pub(in crate::ui) const fn guidance(self) -> &'static str {
        match self {
            Self::Ready => "Start a new meeting.",
            Self::SettingUp => "Wait while recording gets ready.",
            Self::NeedsAttention(RecorderAction::Fix) => {
                "Use recording settings to fix the problem."
            }
            Self::NeedsAttention(RecorderAction::TurnOn) => {
                "Turn on meeting recording in settings."
            }
            Self::NeedsAttention(RecorderAction::Repair) => "Repair recording support in settings.",
            Self::NeedsAttention(RecorderAction::Unavailable) => LINUX_OFF,
            Self::NeedsAttention(RecorderAction::Restart) => "Restart Sidenote to retry.",
        }
    }

    pub(in crate::ui) const fn action_label(self) -> Option<&'static str> {
        match self {
            Self::NeedsAttention(RecorderAction::Fix) => Some("Fix"),
            Self::NeedsAttention(RecorderAction::TurnOn) => Some("Turn on"),
            Self::NeedsAttention(RecorderAction::Repair) => Some("Repair"),
            Self::Ready
            | Self::SettingUp
            | Self::NeedsAttention(RecorderAction::Restart | RecorderAction::Unavailable) => None,
        }
    }
}

fn recorder_state_with_listener(listener: Option<&str>) -> RecorderState {
    recorder_state_for_availability(listener, sidenote::recorder::native_availability())
}

fn recorder_state_for_availability(
    listener: Option<&str>,
    availability: sidenote_recorder::Availability,
) -> RecorderState {
    match listener {
        Some(_) if cfg!(target_os = "linux") => {
            return RecorderState::NeedsAttention(RecorderAction::Unavailable);
        }
        Some(super::updates::LISTENER_DOWN) => {
            return RecorderState::NeedsAttention(RecorderAction::Restart);
        }
        Some(_) => return RecorderState::SettingUp,
        None => {}
    }
    match availability {
        sidenote_recorder::Availability::Ready => RecorderState::Ready,
        sidenote_recorder::Availability::NeedsSetup(_)
        | sidenote_recorder::Availability::Unavailable(_) => {
            if cfg!(target_os = "linux") {
                RecorderState::NeedsAttention(RecorderAction::Unavailable)
            } else {
                RecorderState::NeedsAttention(RecorderAction::Fix)
            }
        }
    }
}

fn hex_recorder_state(s: &State, listener: Option<&str>) -> RecorderState {
    let h = &s.hex;
    match listener {
        Some(_) if cfg!(target_os = "linux") => {
            return RecorderState::NeedsAttention(RecorderAction::Unavailable);
        }
        Some(super::updates::LISTENER_DOWN) => {
            return RecorderState::NeedsAttention(RecorderAction::Restart);
        }
        Some(_) => return RecorderState::SettingUp,
        None => {}
    }
    if !h.running() && matches!(h.install, InstallState::Failed(_)) {
        return RecorderState::NeedsAttention(RecorderAction::Repair);
    }
    let meetings_off = setup::meetings_step(h).is_some();
    if h.connection.expired() {
        return if h.connection.recovery_exhausted() {
            RecorderState::NeedsAttention(RecorderAction::Fix)
        } else {
            RecorderState::SettingUp
        };
    }
    if h.connection.slow(&h.status)
        || h.status.is_none()
        || h.installation == Installation::Checking
        || (!h.running() && h.install_busy())
        || auto_launch_starting(h)
        || (meetings_off && setup::meetings_auto_pending(s))
    {
        return RecorderState::SettingUp;
    }
    if !h.running()
        && matches!(
            h.installation,
            Installation::Missing | Installation::Incomplete
        )
    {
        return RecorderState::NeedsAttention(RecorderAction::Repair);
    }
    if meetings_off {
        return RecorderState::NeedsAttention(RecorderAction::TurnOn);
    }
    if matches!(h.status, Some(Err(_))) {
        return RecorderState::NeedsAttention(RecorderAction::Fix);
    }
    RecorderState::Ready
}

/// The one recorder state behind the indicator, Hex page note, start and stop blockers,
/// and the profile action. For the built-in recorder it keys off the update
/// listener and built-in readiness only; the retained Hex-choice path keeps
/// its existing Hex-derived state until the settings slice removes the
/// preference.
pub(in crate::ui) fn recorder_state(s: &State) -> RecorderState {
    let listener = super::updates::listener_start_blocked(s);
    if s.hex.recorder_choice == RecorderChoice::Native || s.native_backend_owns() {
        recorder_state_with_listener(listener)
    } else {
        hex_recorder_state(s, listener)
    }
}

/// Why nothing on the page can be read or changed right now.
fn page_note(s: &State) -> Option<String> {
    let recorder = recorder_state(s);
    if recorder == RecorderState::Ready {
        return None;
    }
    if !s.hex.connection.expired() && s.hex.connection.slow(&s.hex.status) {
        return Some(s.hex.connection.message());
    }
    if recorder == RecorderState::SettingUp && s.hex.recording().is_some() {
        return None;
    }
    Some(recorder.guidance().into())
}

/// The dot and words for the indicator, from the latest sample.
fn indicator(s: &State, p: Palette) -> (Color, String) {
    if let Some(live) = s.native_live_snapshot() {
        use sidenote_recorder::watcher::LiveStatus;
        match &live.live {
            LiveStatus::Recording { .. } if live.paused => {
                return (
                    p.warn,
                    match live.elapsed_ms() {
                        Some(ms) => format!("Paused {}", clock(ms / 1000)),
                        None => "Paused".into(),
                    },
                );
            }
            LiveStatus::Recording { .. } => {
                return (
                    p.warn,
                    match live.elapsed_ms() {
                        Some(ms) => format!("Recording {}", clock(ms / 1000)),
                        None => "Recording".into(),
                    },
                );
            }
            LiveStatus::Starting => return (p.warn, "Starting".into()),
            LiveStatus::Transcribing => return (p.warn, "Transcribing".into()),
            LiveStatus::Idle => {}
        }
    }
    let recorder = recorder_state(s);
    let expired = s.hex.connection.expired();
    if !expired && s.hex.connection.slow(&s.hex.status) {
        return (p.warn, s.hex.connection.message());
    }
    let color = recorder_color(recorder, p);
    if let Some(Ok(st)) = &s.hex.status
        && !expired
        && st.labs.state("meetings") != Some(false)
    {
        return match (&st.recording, st.dictating) {
            (Some(r), _) => (
                p.warn,
                match elapsed(s, r) {
                    Some(sec) => format!("Recording {}", clock(sec)),
                    None => "Recording".into(),
                },
            ),
            (None, Some(true)) => (p.open, "Dictating".into()),
            (None, _) => (color, recorder.label().into()),
        };
    }
    (color, recorder.label().into())
}

fn recorder_color(recorder: RecorderState, p: Palette) -> Color {
    match recorder {
        RecorderState::Ready => p.ok,
        RecorderState::SettingUp => p.faint,
        RecorderState::NeedsAttention(_) => p.warn,
    }
}

/// The dot and short words for the sidebar's Hex line.
pub fn short_status(s: &State, p: Palette) -> (Color, String) {
    indicator(s, p)
}

/// The id Hex gives the running recording, which is the name of its meeting folder.
/// The built-in backend gives the same id for its recording when it owns the
/// recording; the Hex path is unchanged otherwise.
pub fn recording_id(s: &State) -> Option<String> {
    if let Some(id) = s
        .native_live_snapshot()
        .and_then(|live| live.recording_id.clone())
    {
        return Some(id);
    }
    s.hex.recording().and_then(|r| r.id.clone())
}

pub(super) fn recording_start_ms(s: &State) -> Option<i64> {
    if let Some(started) = s.native_live_snapshot().and_then(|live| live.started_ms()) {
        return Some(started);
    }
    s.hex.recording()?.start_ms()
}

pub(super) fn part_elapsed_ms(s: &State) -> Option<u64> {
    if let Some(elapsed) = s.native_live_snapshot().and_then(|live| live.elapsed_ms()) {
        return Some(elapsed);
    }
    s.hex
        .recording()?
        .elapsed_seconds
        .map(|s| s.saturating_mul(1000))
}

/// The elapsed time of the running recording, as `12:34`.
pub fn recording_clock(s: &State) -> Option<String> {
    if let Some(elapsed) = s.native_live_snapshot().and_then(|live| live.elapsed_ms()) {
        return Some(clock(elapsed / 1000));
    }
    s.hex.recording().and_then(|r| elapsed(s, r)).map(clock)
}

/// When the running recording began, by the wall clock. The flag is true when Hex gave the start
/// itself, and false when it is worked back from the elapsed seconds (which can drift a little).
pub fn recording_start(s: &State) -> Option<(chrono::DateTime<chrono::Local>, bool)> {
    if let Some(started) = s
        .native_live_snapshot()
        .and_then(|live| live.started_ms())
        .and_then(chrono::DateTime::from_timestamp_millis)
    {
        return Some((started.with_timezone(&chrono::Local), true));
    }
    let r = s.hex.recording()?;
    if let Some(t) = r.since {
        return Some((t.into(), true));
    }
    let secs = i64::try_from(r.elapsed_seconds?).ok()?;
    Some((
        chrono::Local::now() - chrono::Duration::seconds(secs),
        false,
    ))
}

const LINUX_OFF: &str = "Recording is not available on Linux yet.";
/// Matches the live page's fact for a recording whose state is not known yet.
const CHECKING_RECORDING: &str = "Checking the recording\u{2026}";
pub(super) const CHECKING: &str = RecorderState::SettingUp.label();
pub(super) const WAIT_FOR_STOP: &str =
    "Check that the built-in recorder has finished the previous recording.";

/// Why a new recording cannot start right now, in words fit for a tooltip.
pub fn start_blocked(s: &State) -> Option<&'static str> {
    let reason = start_block_reason(s);
    s.hex.connection.log_blocked(reason);
    reason
}

fn start_block_reason(s: &State) -> Option<&'static str> {
    if s.hex.recorder_choice == RecorderChoice::Native {
        // The built-in recorder works without Hex: only the update listener
        // and the native backend's own readiness gate a start.
        super::updates::listener_start_blocked(s).or_else(|| recorder_start_block_reason(s))
    } else if cfg!(target_os = "linux") {
        Some(LINUX_OFF)
    } else {
        super::updates::listener_start_blocked(s).or_else(|| recorder_start_block_reason(s))
    }
}

/// Why a built-in start cannot run for the given backend readiness, ignoring
/// every Hex install, capability and status gate.
fn native_start_block_reason(
    s: &State,
    availability: sidenote_recorder::Availability,
) -> Option<&'static str> {
    if s.hex_stop_pending() {
        Some(WAIT_FOR_STOP)
    } else if s.native_recording_active() {
        Some("Already recording")
    } else if s.hex.record_busy {
        Some("Working")
    } else if availability != sidenote_recorder::Availability::Ready {
        Some(NATIVE_UNAVAILABLE)
    } else {
        None
    }
}

pub(in crate::ui) fn recorder_start_block_reason(s: &State) -> Option<&'static str> {
    if s.native_backend_owns() {
        return native_start_block_reason(s, sidenote::recorder::native_availability());
    }
    let h = &s.hex;
    if s.hex_stop_pending() {
        Some(WAIT_FOR_STOP)
    } else if !h.finishing_stops.is_empty() && h.state().is_some_and(stop::transcribing) {
        Some(stop::FINISHING)
    } else if h.installation_blocker().is_some() {
        Some(h.recording().map_or(CHECKING, |_| "Already recording"))
    } else if s.hex_connection_status_unknown() || s.hex_start_needs_recheck() {
        if h.record_busy { Some(CHECKING) } else { None }
    } else if h.connection.slow(&h.status) {
        Some(connection::SLOW)
    } else {
        let recorder = recorder_state(s);
        if recorder != RecorderState::Ready {
            Some(recorder.label())
        } else if h.caps_loading {
            Some(CHECKING)
        } else if h.recording().is_some() {
            Some("Already recording")
        } else if h.record_busy {
            Some("Working")
        } else if h.lacks(Feature::RecordStart) {
            Some("This Hex build cannot record")
        } else if !h.can(Feature::RecordStart) {
            Some(CHECKING)
        } else {
            None
        }
    }
}

/// Why the recording cannot be stopped right now.
pub fn stop_blocked(s: &State) -> Option<&'static str> {
    if s.native_backend_owns() {
        // Exempt the built-in backend from every Hex-derived filter: stop
        // availability keys off the active backend's own status.
        if s.hex_stop_pending() {
            return Some("Stop is already in progress. Check the meeting page.");
        }
        return match s.recorder_status() {
            Ok(
                sidenote_recorder::RecorderStatus::Starting(_)
                | sidenote_recorder::RecorderStatus::Recording { .. }
                | sidenote_recorder::RecorderStatus::Finishing(_),
            ) => None,
            Ok(sidenote_recorder::RecorderStatus::Idle) => Some("No built-in recording is active."),
            Err(_) => Some(CHECKING_RECORDING),
        };
    }
    let h = &s.hex;
    if s.hex_stop_pending() {
        Some("Stop is already in progress. Check the meeting page.")
    } else if h.recording().is_none() {
        let recorder = recorder_state(s);
        Some(if !h.connection.expired() && h.connection.slow(&h.status) {
            connection::SLOW
        } else if h.status.is_none() {
            CHECKING_RECORDING
        } else if recorder != RecorderState::Ready {
            recorder.guidance()
        } else {
            "No meeting is recording, so there is nothing to stop."
        })
    } else if h.record_busy {
        Some("Stop is already in progress.")
    } else if h.caps.as_ref().and_then(|c| c.get(&Feature::RecordStop)) != Some(&Support::Supported)
    {
        Some("This Hex build cannot stop. Stop it from Hex.")
    } else {
        None
    }
}

const START_NOT_CONFIRMED: &str = "Hex didn't start recording.";
const START_CONFIRMATION_MISSING: &str = "Still waiting for Hex to confirm recording.";
const START_SOURCE_MISSING: &str = "Hex recorded, but Sidenote could not identify the meeting.";

/// Why Record or Stop failed, with an action below the title bar.
pub fn error_bar(s: &State, p: Palette) -> Option<El> {
    let receipt_error = s.hex_receipt_error();
    let abandon = receipt_error.is_none() && s.hex_stop_wait_abandonable() && !s.on_live();
    let recheck = s.hex_stop_unconfirmed() && !s.on_live() && !abandon;
    let retirement_error =
        receipt_error.is_none() && !recheck && !abandon && s.parts_has_failed_retirement();
    let note = if let Some(error) = receipt_error {
        error
    } else if abandon {
        stop::STOP_WAIT_MESSAGE
    } else if recheck {
        stop::UNCONFIRMED
    } else if retirement_error {
        "Could not save the end of the failed recording attempt."
    } else if let Some(error) = s.hex.error {
        if error == stop::FINISHING {
            return None;
        }
        error
    } else {
        let meeting = if s.on_live() {
            s.live.as_ref()?.session.as_ref().map(|m| &m.id)
        } else {
            s.selected.as_ref()
        };
        if s.hex.notes_error.as_ref().is_some_and(|(id, error)| {
            meeting == Some(id) && *error == super::live::PART_FINISHING_WAIT
        }) {
            return None;
        }
        [s.hex.notes_error.as_ref(), s.hex.summary_refusal.as_ref()]
            .into_iter()
            .flatten()
            .find_map(|(id, error)| (meeting == Some(id)).then_some(*error))?
    };
    let retry = !recheck
        && !abandon
        && receipt_error.is_none()
        && s.hex.retry_start == Some(note)
        && s.hex.start_command.is_none()
        && !s.hex_recording();
    let action = if abandon {
        stop::STOP_WAIT_ACTION
    } else if recheck || receipt_error.is_some() {
        "Check again"
    } else if retirement_error {
        "Try again"
    } else if retry {
        "Retry"
    } else {
        "Dismiss"
    };
    Some(
        row()
            .key("hex-error")
            .px(24.0)
            .py(8.0)
            .gap(12.0)
            .items_center()
            .fill(p.warnbg)
            .child(
                roles::SMALL
                    .medium()
                    .wrap(note, p.warn)
                    .grow(1.0)
                    .role("alert"),
            )
            .child(
                crate::ui::widgets::action(action, p)
                    .key(if abandon {
                        "hex-stop-abandon"
                    } else if retirement_error {
                        "hex-retirement-retry"
                    } else if retry {
                        "hex-start-retry"
                    } else {
                        "hex-error-dismiss"
                    })
                    .on_press(move |s: &mut State| {
                        if abandon {
                            s.hex_abandon_stop_wait();
                        } else if recheck {
                            s.hex_recheck_stop();
                        } else if receipt_error.is_some() {
                            s.hex_retry_stop_receipts();
                        } else if retirement_error {
                            s.parts_retry_start_retirement();
                        } else if retry {
                            retry_failed_start(s);
                        } else if note == super::ai_notes::SUMMARY_STARTING {
                            s.hex.summary_refusal = None;
                        } else if s.hex.error.take().is_none() {
                            s.hex.notes_error = None;
                        }
                    }),
            ),
    )
}

// ---- the page -------------------------------------------------------------------------------

fn note(text: &str, p: Palette) -> El {
    roles::SMALL
        .medium()
        .wrap(text, p.warn)
        .role("alert")
        .mb(8.0)
}

fn summary_line(s: &State, p: Palette) -> El {
    let (_, status) = indicator(s, p);
    let missing =
        s.hex.stopped() && s.hex.installation == sidenote::hex_install::Installation::Missing;
    settings::setting_row(
        s,
        "hex-status",
        "Recording",
        if s.hex.running() {
            "Recording support is running. Check its status here before recording."
        } else if missing {
            "Needed to record and transcribe meetings."
        } else {
            "Check recording support before recording."
        },
        roles::CONTROL.wrap(status, p.soft),
        false,
        p,
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ModelAction {
    Use,
    Install,
    OpenHex,
}
fn model_action(model: &ModelInfo, can_install: bool) -> Option<ModelAction> {
    if !model.installed {
        Some(if can_install {
            ModelAction::Install
        } else {
            ModelAction::OpenHex
        })
    } else if model.selected {
        None
    } else {
        Some(ModelAction::Use)
    }
}
fn model_section(s: &State, p: Palette) -> El {
    let h = &s.hex;
    let mut sec = col().key("hex-models").w_full();
    // The list below marks the selected model, so this line only stands in when it is empty.
    if let Some(st) = h.state().filter(|_| h.models.is_empty()) {
        let m = &st.model;
        let name = m
            .name
            .clone()
            .or_else(|| m.id.clone())
            .unwrap_or_else(|| "Unknown".into());
        let mut r = row()
            .w_full()
            .gap(8.0)
            .items_center()
            .flex_wrap()
            .py(6.0)
            .child(
                roles::SMALL
                    .medium()
                    .wrap(format!("Selected: {name}"), p.ink),
            );
        r = r.child(match m.installed {
            Some(true) => badge("Installed", p.ok, Some(p.okbg)),
            Some(false) => badge("Not installed", p.warn, Some(p.warnbg)),
            None => badge("Install state unknown", p.soft, Some(p.chip)),
        });
        if m.preparing.is_some() {
            r = r.child(badge("Preparing", p.ink, Some(p.chip)));
        }
        sec = sec.child(r);
    }
    if let Some(n) = h.models_note.filter(|_| h.running()) {
        sec = sec.child(note(n, p));
    }
    for m in &h.models {
        let mut r = row()
            .key(format!("hex-model-{}", m.id))
            .w_full()
            .gap(8.0)
            .py(5.0)
            .items_center()
            .flex_wrap()
            .child(
                if m.selected {
                    roles::NAME.wrap(m.name.clone(), p.ink)
                } else {
                    roles::SMALL.wrap(m.name.clone(), p.ink)
                }
                .w(170.0),
            )
            .child(
                roles::META
                    .wrap(format!("{}  {}", m.languages.join(", "), m.size), p.faint)
                    .w(190.0),
            )
            .child(
                if m.installed {
                    badge("Installed", p.ok, None)
                } else {
                    badge("Not installed", p.faint, None)
                }
                .w(100.0),
            );
        if m.selected {
            r = r.child(roles::CONTROL.line("Selected", p.soft));
        }
        if let Some(action) = model_action(m, h.can(Feature::ModelInstall)) {
            let (label, feature, key) = match action {
                ModelAction::Use => ("Use", Feature::ModelUse, "use"),
                ModelAction::Install => ("Install", Feature::ModelInstall, "install"),
                ModelAction::OpenHex => ("Install in Hex", Feature::WindowShow, "open"),
            };
            let id = m.id.clone();
            let idle = !h.model_busy
                && h.recording().is_none()
                && h.state()
                    .is_some_and(|st| st.dictating == Some(false) && st.model.preparing.is_none());
            r = r.child(
                crate::ui::widgets::button(
                    label,
                    &format!("hex-model-{key}-{}", m.id),
                    crate::ui::widgets::ButtonRole::Secondary,
                    p,
                )
                .disabled(h.installation_blocker().is_some() || !idle || !h.can(feature))
                .on_press(move |s: &mut State| s.hex_change_model(&id, action)),
            );
        }
        sec = sec.child(r);
    }
    sec
}

fn vocabulary_section(s: &State, k: &Kit, p: Palette) -> El {
    let h = &s.hex;
    let can_add = h.can(Feature::VocabularyAdd) && !h.vocab_busy;
    let framed = |e: El, focused: bool| {
        e.border(1.0, if focused { p.accent } else { p.line })
            .radius(8.0)
            .fill(p.card)
    };
    let term = framed(
        TextInput::new(&h.term)
            .plain()
            .placeholder("Word or phrase")
            .label("New vocabulary word")
            .height(36.0)
            .disabled(!can_add)
            .on_edit(|s: &mut State| &mut s.hex.term)
            .on_submit(|s: &mut State, _| s.hex_vocab_add())
            .build(k)
            .key("hex-term"),
        h.term.focused,
    )
    .grow(1.0)
    .min_w(140.0);
    let sounds = framed(
        TextInput::new(&h.sounds)
            .plain()
            .placeholder("Sounds like, optional, comma separated")
            .label("Sounds like")
            .height(36.0)
            .disabled(!can_add)
            .on_edit(|s: &mut State| &mut s.hex.sounds)
            .on_submit(|s: &mut State, _| s.hex_vocab_add())
            .build(k)
            .key("hex-sounds"),
        h.sounds.focused,
    )
    .grow(1.0)
    .min_w(140.0);
    let ready = can_add && !h.term.text.trim().is_empty();
    let mut add = super::widgets::button(
        "Add",
        "hex-vocab-add",
        super::widgets::ButtonRole::Primary,
        p,
    )
    .label("Add the word");
    if ready {
        add = add.on_press(|s: &mut State| s.hex_vocab_add());
    } else {
        add = add.dim(0.5).disabled(true);
    }
    let mut sec = col()
        .key("hex-vocabulary")
        .w_full()
        .child(roles::SMALL.wrap(
            "Sidenote spells these right in transcripts and summaries.",
            p.soft,
        ))
        .child(section_head(
            Section::Vocabulary,
            Some(h.vocabulary.len()),
            p,
        ))
        .child(
            row()
                .w_full()
                .flex_wrap()
                .items_center()
                .gaps(8.0, 8.0)
                .mb(8.0)
                .child(term)
                .child(sounds)
                .child(add),
        );
    if h.lacks(Feature::VocabularyAdd) {
        sec = sec.child(note("This Hex build cannot add words.", p));
    }
    if let Some(n) = h.vocabulary_note.filter(|_| h.running()).or(h.vocab_error) {
        sec = sec.child(note(n, p));
    }
    if h.vocabulary.is_empty() && h.vocabulary_note.is_none() && h.running() {
        sec = sec.child(roles::SMALL.wrap("No words yet.", p.soft));
    }
    let can_remove = h.can(Feature::VocabularyRemove) && !h.vocab_busy;
    for (i, v) in h.vocabulary.iter().enumerate() {
        let mut text = col()
            .grow(1.0)
            .min_w(0.0)
            .child(roles::NAME.line(v.term.clone(), p.ink));
        if !v.sounds_like.is_empty() {
            text = text.child(
                roles::META.line(format!("Sounds like {}", v.sounds_like.join(", ")), p.faint),
            );
        }
        let term = v.term.clone();
        let mut remove = pressable(roles::CONTROL.wrap("Remove", p.soft))
            .key(format!("hex-vocab-rm-{i}"))
            .label(format!("Remove {}", v.term))
            .px(8.0)
            .py(2.0)
            .radius(6.0);
        if can_remove {
            remove = remove
                .hover(p.chip)
                .on_press(move |s: &mut State| s.hex_vocab_remove(&term));
        } else {
            remove = remove.dim(0.5);
        }
        sec = sec
            .child(
                row()
                    .key(format!("hex-vocab-{i}"))
                    .w_full()
                    .py(6.0)
                    .gap(12.0)
                    .items_center()
                    .child(text)
                    .child(remove),
            )
            .child(hairline(p));
    }
    sec
}

// ---- sections ---------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Section {
    Connect,
    ConnectedApps,
    Teams,
    AiNotes,
    Updates,
    MeetingModels,
    Model,
    Vocabulary,
    General,
    Dictation,
    Meetings,
    Shortcuts,
    Advanced,
    Features,
    Experimental,
    Tasks,
    MeetingEngine,
    Identity,
    PromptLibrary,
    Sync,
    HelpersAdvanced,
    Privacy,
    Diagnostics,
}

/// The tabs, left to right. Features comes first: it is the one that shapes the app itself.
const SECTIONS: [Section; 13] = [
    Section::Identity,
    Section::Meetings,
    Section::PromptLibrary,
    Section::Experimental,
    Section::Tasks,
    Section::Dictation,
    Section::Connect,
    Section::ConnectedApps,
    Section::General,
    Section::Sync,
    Section::Privacy,
    Section::Updates,
    Section::Diagnostics,
];

impl Section {
    /// Every tab, in the order the page shows them.
    pub const ALL: [Section; 13] = SECTIONS;

    pub fn name(self) -> &'static str {
        match self {
            Self::Privacy => "Privacy and data",
            Self::Diagnostics => "Diagnostics",
            Self::Identity => "General",
            Self::PromptLibrary => "Prompt library",
            Self::Sync => "Sync",
            Self::HelpersAdvanced => "Models and agents advanced",
            Self::Connect => "Models and agents",
            Self::ConnectedApps => "Connected apps",
            Self::Teams => "People",
            Self::AiNotes => "Meeting summary",
            Self::Updates => "Updates",
            Self::MeetingModels => "Languages",
            Self::Features => "Features",
            Self::Experimental => "Experimental features",
            Self::Tasks => "Tasks",
            Self::MeetingEngine => "Meeting engine",
            Self::Model => "Model",
            Self::Vocabulary => "Names and terms",
            Self::General => "Appearance and startup",
            Self::Dictation => "Hex and dictation",
            Self::Meetings => "Meetings",
            Self::Shortcuts => "Shortcuts",
            Self::Advanced => "Advanced",
        }
    }

    pub fn blurb(self) -> &'static str {
        match self {
            Self::Privacy => "What is sent, connected apps and retained files.",
            Self::Diagnostics => "Agent recovery and Hex diagnostics.",
            Self::Identity => "Your name and setup.",
            Self::PromptLibrary => "Edit Meeting summary instructions.",
            Self::Sync => "This PC and other devices.",
            Self::HelpersAdvanced => "Agent models and language handling.",
            Self::Connect => "Connect an AI app to your local meeting knowledge.",
            Self::ConnectedApps => "Add Sidenote to your installed AI apps.",
            Self::Teams => "Group tasks by the people who own them.",
            Self::AiNotes => {
                "Choose an agent and the instructions it uses to write meeting summaries."
            }
            Self::Updates => "Keep Sidenote up to date from your update folder.",
            Self::MeetingModels => "Choose spoken languages and download meeting models.",
            Self::Features => "Choose what appears on this device. Changes apply right away.",
            Self::Experimental => "Choose which experimental features are enabled.",
            Self::Tasks => "How the Tasks page opens.",
            Self::MeetingEngine => "Models, steps and prompts for turning meetings into notes.",
            Self::Model => "The speech model Hex uses to write down what it hears.",
            Self::Vocabulary => "Names and terms Hex should spell the way you do.",
            Self::General => "How Hex starts and how it sounds.",
            Self::Dictation => "Speaking into any app.",
            Self::Meetings => "How Hex records and saves meetings.",
            Self::Shortcuts => "Keys that start, stop and paste.",
            Self::Advanced => "Experimental and rarely used. The defaults suit most people.",
        }
    }
}

/// Where a setting is listed.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    In(Section),
    /// Under Advanced: experimental features.
    Labs,
    /// Under Advanced: read only, unavailable, hidden, or not one of the everyday kinds.
    Rare,
}

fn place(st: &Setting) -> Place {
    let key = st.key.as_str();
    let head = key.split('.').next().unwrap_or_default();
    if head == "labs" {
        return Place::Labs;
    }
    // Nothing here can be changed, or it is not on offer, so it is not an everyday setting.
    if !st.writable || st.available == Some(false) || st.secret {
        return Place::Rare;
    }
    if st.kind == "shortcut"
        || key.contains("shortcut")
        || key.contains("hotkey")
        || matches!(head, "shortcuts" | "hotkeys")
    {
        return Place::In(Section::Shortcuts);
    }
    match head {
        "dictation" => Place::In(Section::Dictation),
        "meetings" | "meeting" => Place::In(Section::Meetings),
        "general" | "app" | "appearance" | "startup" | "audio" => Place::In(Section::General),
        _ => Place::Rare,
    }
}

/// The name a person would give it: "Launch at login", without the section it sits in.
fn human(st: &Setting, at: Place) -> String {
    if st.key == "meetings.retention" {
        return "Keep whole meetings".into();
    }
    match (at, st.key.split_once('.')) {
        (Place::In(_) | Place::Labs, Some((_, rest))) => pretty(rest),
        _ => pretty(&st.key),
    }
}

/// The first sentence of what Hex says about a setting.
fn one_line(about: &str) -> String {
    match about.split_once(". ") {
        Some((first, _)) => format!("{}.", first.trim_end_matches('.')),
        None => about.to_string(),
    }
}

fn section_head(section: Section, count: Option<usize>, p: Palette) -> El {
    let mut top = row()
        .gap(8.0)
        .items_center()
        .child(roles::SECTION.wrap(section.name(), p.ink));
    if let Some(n) = count {
        top = top.child(roles::count(n, p));
    }
    col()
        .key(format!("hex-head-{}", section.name()))
        .w_full()
        .gap(4.0)
        .mt(28.0)
        .mb(16.0)
        .child(top)
        .child(roles::SMALL.wrap(section.blurb(), p.soft))
}

fn keep_audio_row(s: &State, k: &Kit, p: Palette, layer: &mut Vec<El>) -> El {
    let h = &s.hex;
    let audio = AudioRetention::from_settings(&h.settings);
    let current = audio.current;
    let busy = h.busy_keys.contains("meetings.audio_retention");
    let can = h.can(Feature::SettingsSet) && h.settings_note.is_none() && !busy && audio.editable;
    let mut text = crate::ui::cards::settings_copy("Keep audio", p).child(roles::META.wrap(
        "Sidenote keeps the sound file next to the transcript.",
        p.soft,
    ));
    if let Some(reason) = page_note(s).or_else(|| h.settings_note.map(str::to_owned)) {
        text = text.child(roles::SMALL.wrap(reason, p.soft).wrap_anywhere());
    } else if !can && !busy {
        text = text.child(roles::SMALL.wrap("This Hex build cannot change audio expiry.", p.soft));
    }
    if busy {
        text = text.child(roles::SMALL.wrap("Saving.", p.soft));
    }
    if let Some(error) = h.row_errors.get("meetings.audio_retention") {
        text = text.child(
            roles::SMALL
                .medium()
                .wrap(error.clone(), p.warn)
                .role("alert"),
        );
    }
    if audio.follows_meetings {
        text = text.child(roles::SMALL.wrap("Audio follows Keep whole meetings in Hex.", p.soft));
    }
    let options: Vec<_> = audio.choices().iter().map(|s| s.to_string()).collect();
    let control = Select::new("keep-audio", &options)
        .label("Keep audio")
        .current(if h.running() && h.settings_note.is_none() {
            current
        } else {
            None
        })
        .placeholder("Not read from Hex")
        .appearance(SelectAppearance::Field)
        .width(settings::short_select_width(s, 220.0))
        .disabled(!can)
        .open(can && h.select_open.as_deref() == Some("keep-audio"))
        .on_toggle(|s: &mut State| {
            s.hex.select_open = if s.hex.select_open.as_deref() == Some("keep-audio") {
                None
            } else {
                Some("keep-audio".into())
            };
        })
        .on_close(|s: &mut State| s.hex.select_open = None)
        .on_choose(|s: &mut State, value: &str, _: &mut Tx| s.hex_keep_audio(value))
        .build(&settings::row_field_kit(k, p), layer);
    crate::ui::cards::settings_row(true)
        .child(text)
        .child(control)
}

fn setting_row(
    s: &State,
    k: &Kit,
    st: &Setting,
    _at: Place,
    p: Palette,
    layer: &mut Vec<El>,
) -> El {
    if st.key == "meetings.providers" && !st.secret {
        return readable::providers(s, k, st, p, layer);
    }
    let h = &s.hex;
    let key = st.key.clone();
    let name = settings::setting_name(st);
    let can = editable(st) && h.can(Feature::SettingsSet) && !h.busy_keys.contains(&key);
    let compact = settings::compact_rows(s);
    let help_role = if compact { roles::META } else { roles::SMALL };
    let mut text = if compact {
        crate::ui::cards::settings_copy(&name, p)
    } else {
        col().gap(4.0).grow(1.0).min_w(170.0).child(
            row()
                .items_center()
                .flex_wrap()
                .gap(8.0)
                .child(roles::NAME.wrap(name.clone(), p.ink)),
        )
    };
    if !st.about.is_empty() {
        text = text.child(
            help_role
                .wrap(settings::setting_help(st), p.soft)
                .help_when_truncated(settings::setting_help(st)),
        );
    }
    if st.available == Some(false) {
        text = text.child(help_role.wrap("Not available here.", p.soft));
    } else if !st.writable {
        text = text.child(help_role.wrap("Read only.", p.soft));
    }
    if let Some(e) = h.row_errors.get(&key) {
        text = text.child(help_role.medium().wrap(e.clone(), p.warn).role("alert"));
    }
    if h.busy_keys.contains(&key) {
        text = text.child(help_role.wrap("Saving.", p.soft));
    }
    // A folder or file path needs more room than a short value.
    let width = if st.kind == "path" {
        360.0_f32.min((s.app_w.get() - 64.0).max(220.0))
    } else {
        220.0
    };
    let model_edit_key = format!("model-edit-{}", st.key);
    let model_edit = s.hex.select_open.as_deref() == Some(model_edit_key.as_str());
    let control = if st.kind == "json" || st.value.is_array() || st.value.is_object() {
        roles::SMALL
            .wrap("Structured setting. Open Hex to review or edit it.", p.soft)
            .w(width)
    } else if st.key.contains("model") && st.kind == "text" && !model_edit {
        let edit_key = model_edit_key.clone();
        row()
            .w(width)
            .flex_wrap()
            .gap(8.0)
            .items_center()
            .child(roles::CONTROL.wrap(readable::current_label(st), p.ink))
            .children(editable(st).then(|| {
                crate::ui::widgets::action("Edit model", p)
                    .px(if compact { 10.0 } else { 12.0 })
                    .radius(if compact { 7.0 } else { 8.0 })
                    .key(model_edit_key)
                    .on_press(move |s: &mut State| s.hex.select_open = Some(edit_key.clone()))
            }))
    } else if !editable(st) {
        let shown = readable::current_label(st);
        roles::SMALL
            .line(
                if shown.is_empty() {
                    "Not set".into()
                } else {
                    shown.clone()
                },
                p.soft,
            )
            .w(width)
            .help_when_truncated(shown)
    } else {
        match st.kind.as_str() {
            "bool" => {
                let key = key.clone();
                Switch::new(st.value.as_bool().unwrap_or(false))
                    .label(name)
                    .hide_label()
                    .disabled(!can)
                    .on_toggle(move |s: &mut State| s.hex_toggle(&key))
                    .build(k)
                    .key(format!("hs-sw-{}", st.key))
            }
            "choice" => {
                let choices: Vec<_> = st
                    .choices
                    .iter()
                    .filter(|v| readable::supported_choice(v))
                    .cloned()
                    .collect();
                let options: Vec<String> = choices
                    .iter()
                    .map(|v| readable::value_label(st, v))
                    .collect();
                let current_label = readable::current_label(st);
                let current = Some(current_label.as_str());
                let open = can && h.select_open.as_deref() == Some(key.as_str());
                let (toggle_key, choose_key) = (key.clone(), key.clone());
                let labels = options.clone();
                let field_kit = compact.then(|| settings::row_field_kit(k, p));
                Select::new(format!("hs-sel-{key}"), &options)
                    .label(name)
                    .current(current)
                    .placeholder("Not set")
                    .appearance(SelectAppearance::Field)
                    .width(if compact {
                        settings::short_select_width(s, 220.0)
                    } else {
                        220.0
                    })
                    .disabled(!can)
                    .open(open)
                    .on_toggle(move |s: &mut State| {
                        s.hex.select_open =
                            if s.hex.select_open.as_deref() == Some(toggle_key.as_str()) {
                                None
                            } else {
                                Some(toggle_key.clone())
                            };
                    })
                    .on_close(|s: &mut State| s.hex.select_open = None)
                    .on_choose(move |s: &mut State, v: &str, _: &mut Tx| {
                        if let Some(index) = labels.iter().position(|label| label == v) {
                            s.hex_choose(&choose_key, &setting_text(&choices[index]));
                        }
                    })
                    .build(field_kit.as_ref().unwrap_or(k), layer)
            }
            _ => {
                let empty = TextEdit::default();
                let draft = h.drafts.get(&key).unwrap_or(&empty);
                let dirty = changed(st, draft.text.trim());
                let (submit_key, esc_key, save_key) = (key.clone(), key.clone(), key.clone());
                let input = TextInput::new(draft)
                    .plain()
                    .label(name)
                    .height(if compact { 30.0 } else { 32.0 })
                    .disabled(!can)
                    .on_edit(move |s: &mut State| s.hex.draft_mut(&key))
                    .on_submit(move |s: &mut State, _| s.hex_commit(&submit_key))
                    .on_key(move |s: &mut State, e: &KeyEvent, tx: &mut Tx| {
                        if e.key == Key::Escape {
                            s.hex_revert(&esc_key);
                            tx.blur();
                            return true;
                        }
                        false
                    })
                    .build(k)
                    .key(format!("hs-in-{}", st.key))
                    .border(1.0, if draft.focused { p.accent } else { p.line })
                    .radius(if compact { 7.0 } else { 8.0 })
                    .fill(p.card)
                    .grow(1.0)
                    .min_w(120.0);
                let mut r = row().w(width).gap(6.0).items_center().child(input);
                if dirty && can {
                    r = r.child(
                        crate::ui::widgets::action("Save", p)
                            .px(if compact { 10.0 } else { 12.0 })
                            .radius(if compact { 7.0 } else { 8.0 })
                            .key(format!("hs-save-{}", st.key))
                            .on_press(move |s: &mut State| s.hex_commit(&save_key)),
                    );
                }
                r
            }
        }
    };
    let (shell, control) = if compact {
        let has_help = !st.about.is_empty()
            || !st.writable
            || st.available == Some(false)
            || h.row_errors.contains_key(&st.key)
            || h.busy_keys.contains(&st.key);
        (
            crate::ui::cards::settings_row(has_help),
            settings::row_control(s, control),
        )
    } else {
        (
            crate::ui::cards::row_shell().flex_wrap().px(16.0).py(11.0),
            control,
        )
    };
    shell
        .key(format!("hs-{}", st.key))
        .child(text)
        .child(control)
        .fill(settings::highlight(s, &format!("hs-{}", st.key), p))
}

pub fn pane(
    s: &State,
    k: &Kit,
    p: Palette,
    narrow: bool,
    sidebar_k: &Kit,
    sidebar_p: Palette,
    layer: &mut Vec<El>,
) -> El {
    // Settings hides Ask at the root: no pill, dock, thread or menus mount here. Every other
    // page keeps its existing `ask::overlay` mount untouched.
    settings::pane(s, k, p, narrow, sidebar_k, sidebar_p, layer)
}

pub fn on_key(s: &mut State, e: &KeyEvent, tx: &mut Tx) -> bool {
    settings::on_key(s, e, tx)
}

// ---- render scenes --------------------------------------------------------------------------

#[derive(serde::Deserialize)]
struct Fixture {
    version: String,
    model: ModelState,
    models: Vec<ModelInfo>,
    vocabulary: Vec<VocabularyEntry>,
    settings: Vec<Setting>,
}

/// Fills the Hex state from `hex-fixture.json` in the scene's state folder, which
/// `tools/render_ui.ps1` copies from `tools/ui-fixtures/hex.json`. A headless render starts no
/// watcher, and nothing here calls Hex, so the shot is the same every time.
pub fn scene(s: &mut State, recording: bool) {
    let Some(dir) = sidenote::env_var("SIDENOTE_STATE_DIR") else {
        return;
    };
    let Ok(text) = std::fs::read_to_string(std::path::Path::new(&dir).join("hex-fixture.json"))
    else {
        return;
    };
    let Ok(f) = serde_json::from_str::<Fixture>(&text) else {
        return;
    };
    if s.hex.installation == Installation::Checking {
        s.hex.installation = Installation::Incomplete;
    }
    let caps: Capabilities = [
        Feature::RecordStart,
        Feature::RecordStop,
        Feature::SettingsSet,
        Feature::VocabularyAdd,
        Feature::VocabularyRemove,
        Feature::ModelUse,
        Feature::ModelInstall,
        Feature::WindowShow,
    ]
    .into_iter()
    .map(|feature| (feature, Support::Supported))
    .collect();
    s.hex.caps = Some(caps);
    s.hex.caps_version = Some(f.version.clone());
    s.hex.status = Some(Ok(EngineState {
        running: true,
        version: f.version,
        protocol: 1,
        recording: recording.then(|| Recording {
            id: Some("fixture".into()),
            title: None,
            since: None,
            elapsed_seconds: Some(754),
            started_at_ms: None,
        }),
        meeting_state: if recording { "recording" } else { "idle" }.into(),
        dictating: Some(false),
        capture_state: "ready".into(),
        labs: Box::default(),
        model: f.model,
    }));
    s.hex.was_running = true;
    s.hex.data_dirty = false;
    s.hex.models = f.models;
    let labs: Value =
        serde_json::from_str(include_str!("../../tests/fixtures/hex-labs/settings.json"))
            .expect("synthetic Labs fixture");
    let labs: Vec<Setting> =
        serde_json::from_value(labs["settings"].clone()).expect("synthetic Labs settings");
    s.hex.shell.labs = sidenote::hex_labs::Snapshot::settings(&labs);
    s.hex_set_settings(Ok(f.settings));
    s.hex_set_vocabulary(Ok(f.vocabulary));
}

#[cfg(test)]
mod model_action_tests {
    use super::*;
    #[test]
    fn installed_models_never_offer_download_and_selected_models_are_information() {
        let fixture: Fixture =
            serde_json::from_str(include_str!("../../tools/ui-fixtures/hex.json")).unwrap();
        assert_eq!(model_action(&fixture.models[0], true), None);
        assert_eq!(
            model_action(&fixture.models[1], true),
            Some(ModelAction::Use)
        );
        assert_eq!(
            model_action(&fixture.models[1], false),
            Some(ModelAction::Use)
        );
        assert_eq!(
            model_action(&fixture.models[2], true),
            Some(ModelAction::Install)
        );
        assert_eq!(
            model_action(&fixture.models[2], false),
            Some(ModelAction::OpenHex)
        );
        let mut missing_selected = fixture.models[2].clone();
        missing_selected.selected = true;
        assert_eq!(
            model_action(&missing_selected, true),
            Some(ModelAction::Install)
        );
    }
}

#[cfg(test)]
pub(super) mod notes_stop_tests {
    use super::*;
    use crate::ui::live::Phase;
    use sidenote::core::{self, notes};
    use std::{fs, path::Path, process::Command};

    const PART: &str = "100-1";

    fn recorder_fixture() -> State {
        let mut s = recording_command_state(false);
        s.hex.installation = Installation::Installed {
            version: "test".into(),
            exe: "fixture/hex.exe".into(),
        };
        s
    }

    fn meetings_off() -> EngineState {
        let mut state = status(false);
        state.labs.states.insert("meetings".into(), Some(false));
        state
    }

    fn recorder_input(input: usize, s: &mut State) {
        match input {
            0 | 1 | 10 => {}
            2 => s.hex.status = None,
            3 => s.hex.status = Some(Err(HexError::Timeout)),
            4 => s.hex.connection.expire_for_tests(),
            5 | 6 => {
                s.hex.status = Some(Err(HexError::HexNotRunning));
                s.hex.caps = None;
                if input == 5 {
                    s.hex.install = InstallState::Failed("synthetic");
                } else {
                    s.hex.installation = Installation::Missing;
                }
            }
            7 => s.hex.status = Some(Ok(meetings_off())),
            8 => {
                s.hex.status = Some(Ok(meetings_off()));
                s.hex.busy_keys.insert("meetings.enabled".into());
            }
            _ => {
                s.hex.connection.expire_for_tests();
                s.hex.connection.exhaust_recovery_for_tests();
            }
        }
    }

    #[test]
    fn recoverable_inputs_map_to_one_state_and_label() {
        use RecorderAction::*;
        use RecorderState::*;
        let fix = NeedsAttention(Fix);
        let turn = NeedsAttention(TurnOn);
        let repair = NeedsAttention(Repair);
        let restart = NeedsAttention(Restart);
        let inputs = [
            "ready",
            "listener not ready",
            "no status sample",
            "status timeout",
            "stale status",
            "failed setup",
            "missing setup",
            "meetings off",
            "meetings turning on",
            "stale status, recovery exhausted",
            "listener not ready, heal exhausted",
        ];
        let mut wants = [
            Ready, SettingUp, SettingUp, SettingUp, SettingUp, repair, repair, turn, SettingUp,
            fix, restart,
        ];
        let mut labels = [
            "Ready to record",
            "Recording needs attention",
            "Setting up recording\u{2026}",
            "Recording support needs repair",
            "Turn on meeting recording",
            "Recording is unavailable",
        ];
        if cfg!(target_os = "linux") {
            wants[1] = NeedsAttention(Unavailable);
            wants[10] = NeedsAttention(Unavailable);
            labels[5] = LINUX_OFF;
        }
        let order = [0, 2, 2, 2, 2, 3, 3, 4, 2, 1, 5];
        for input in 0..inputs.len() {
            let mut s = recorder_fixture();
            recorder_input(input, &mut s);
            set_listener_ready(&mut s, !matches!(input, 1 | 10));
            if input == 1 {
                s.updates.arm_listener_heal_for_tests();
            }
            if input == 10 {
                s.updates.spend_listener_heal_for_tests(false);
            }
            let state = recorder_state(&s);
            assert_eq!(state, wants[input], "{}", inputs[input]);
            let want_label = if cfg!(target_os = "linux") && input == 1 {
                LINUX_OFF
            } else {
                labels[order[input]]
            };
            assert_eq!(wants[input].label(), want_label);
            surfaces_agree(&s, state, input, inputs[input]);
        }
    }

    pub(in crate::ui) fn set_listener_ready(s: &mut State, ready: bool) {
        crate::ui::updates::settings_fixture(s);
        s.listener_probed(
            Some(sidenote::updates::ListenerStatus {
                ready,
                preparing: false,
                error: None,
            }),
            None,
        );
    }

    #[test]
    fn listener_down_follows_the_self_heal_budget() {
        use crate::ui::updates::{LISTENER_DOWN, LISTENER_HEAL_STARTING, listener_start_blocked};
        let restart = if cfg!(target_os = "linux") {
            RecorderState::NeedsAttention(RecorderAction::Unavailable)
        } else {
            RecorderState::NeedsAttention(RecorderAction::Restart)
        };
        let healing = if cfg!(target_os = "linux") {
            RecorderState::NeedsAttention(RecorderAction::Unavailable)
        } else {
            RecorderState::SettingUp
        };
        let mut s = recorder_fixture();
        set_listener_ready(&mut s, false);
        assert_eq!(recorder_state(&s), restart, "the heal never started");
        assert_eq!(listener_start_blocked(&s), Some(LISTENER_DOWN));
        s.updates.arm_listener_heal_for_tests();
        assert_eq!(recorder_state(&s), healing, "the heal is armed");
        assert_eq!(listener_start_blocked(&s), Some(LISTENER_HEAL_STARTING));
        s.updates.spend_listener_heal_for_tests(true);
        assert_eq!(
            recorder_state(&s),
            healing,
            "the final automatic retry is still in flight"
        );
        assert_eq!(listener_start_blocked(&s), Some(LISTENER_HEAL_STARTING));
        s.updates.spend_listener_heal_for_tests(false);
        assert_eq!(recorder_state(&s), restart, "the budget is spent");
        assert_eq!(listener_start_blocked(&s), Some(LISTENER_DOWN));
    }

    #[test]
    fn hex_down_with_native_ready_is_ready_to_record() {
        let mut s = recorder_fixture();
        recorder_input(6, &mut s);
        set_listener_ready(&mut s, true);
        assert_eq!(
            recorder_state_for_availability(None, sidenote_recorder::Availability::Ready),
            RecorderState::Ready
        );
        assert_eq!(
            native_start_block_reason(&s, sidenote_recorder::Availability::Ready),
            None
        );
    }

    #[test]
    fn native_missing_worker_or_model_names_the_gap_without_hex() {
        let mut s = recorder_fixture();
        set_listener_ready(&mut s, true);
        let missing = sidenote_recorder::Availability::Unavailable(
            "missing the sidenote-asr speech worker beside the app; missing a downloaded GGUF speech model"
                .into(),
        );
        let want = if cfg!(target_os = "linux") {
            RecorderState::NeedsAttention(RecorderAction::Unavailable)
        } else {
            RecorderState::NeedsAttention(RecorderAction::Fix)
        };
        let state = recorder_state_for_availability(None, missing.clone());
        assert_eq!(state, want);
        assert!(!state.label().contains("Hex"), "{}", state.label());
        assert!(!state.guidance().contains("Hex"), "{}", state.guidance());
        let reason = native_start_block_reason(&s, missing).expect("native gap blocks start");
        assert!(reason.contains("sidenote-asr"), "{reason}");
        assert!(reason.contains("GGUF"), "{reason}");
        assert!(!reason.contains("Hex"), "{reason}");
    }

    #[test]
    fn listener_preparing_and_update_applying_are_setting_up_on_every_surface() {
        let p = crate::ui::theme::palette(false);
        for name in ["listener preparing", "update applying"] {
            let mut s = recorder_fixture();
            set_listener_ready(&mut s, true);
            if name == "listener preparing" {
                s.listener_probed(
                    Some(sidenote::updates::ListenerStatus {
                        ready: false,
                        preparing: true,
                        error: None,
                    }),
                    None,
                );
            } else {
                s.updates.applying = true;
                s.updates.status.phase = sidenote::updates::Phase::Preparing;
            }
            let want = if cfg!(target_os = "linux") {
                RecorderState::NeedsAttention(RecorderAction::Unavailable)
            } else {
                RecorderState::SettingUp
            };
            assert_eq!(recorder_state(&s), want, "{name} state");
            assert_eq!(
                indicator(&s, p),
                (recorder_color(want, p), want.label().into()),
                "{name} indicator"
            );
            assert_eq!(
                page_note(&s).as_deref(),
                Some(want.guidance()),
                "{name} page note"
            );
            let profile_status = short_status(&s, p);
            assert_eq!(
                profile_status,
                (recorder_color(want, p), want.label().into()),
                "{name} profile"
            );
            assert!(
                profile_status.1 == RecorderState::Ready.label()
                    || profile_status.1 == want.label(),
                "{name} profile idle"
            );
        }
    }

    #[test]
    fn page_note_does_not_claim_recording_is_getting_ready_during_recording() {
        let mut s = recording_command_state(true);
        s.hex.installation = Installation::Installed {
            version: "test".into(),
            exe: "fixture/hex.exe".into(),
        };
        set_listener_ready(&mut s, true);
        s.updates.applying = true;
        s.updates.status.phase = sidenote::updates::Phase::Preparing;
        if cfg!(target_os = "linux") {
            assert_eq!(
                recorder_state(&s),
                RecorderState::NeedsAttention(RecorderAction::Unavailable)
            );
            assert_eq!(page_note(&s).as_deref(), Some(LINUX_OFF));
        } else {
            assert_eq!(recorder_state(&s), RecorderState::SettingUp);
            assert_eq!(page_note(&s), None);
        }
    }

    #[test]
    fn page_note_still_guides_fix_during_recording_when_recovery_exhausted() {
        let mut s = recording_command_state(true);
        s.hex.connection.expire_for_tests();
        s.hex.connection.exhaust_recovery_for_tests();
        set_listener_ready(&mut s, true);
        assert_eq!(
            recorder_state(&s),
            RecorderState::NeedsAttention(RecorderAction::Fix)
        );
        assert_eq!(
            page_note(&s).as_deref(),
            Some("Use recording settings to fix the problem.")
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_listener_down_is_unavailable_without_a_restart_action() {
        let p = crate::ui::theme::palette(false);
        let mut s = recorder_fixture();
        set_listener_ready(&mut s, false);
        let state = RecorderState::NeedsAttention(RecorderAction::Unavailable);
        assert_eq!(recorder_state(&s), state);
        assert_eq!(state.label(), LINUX_OFF);
        assert_eq!(state.guidance(), LINUX_OFF);
        assert_eq!(state.action_label(), None);
        assert_eq!(indicator(&s, p), (p.warn, LINUX_OFF.into()));
        assert_eq!(page_note(&s).as_deref(), Some(LINUX_OFF));
        assert_eq!(start_block_reason(&s), Some(LINUX_OFF));
        assert_eq!(stop_blocked(&s), Some(LINUX_OFF));
    }

    fn expect_copy(surface: &str, name: &str, copy: Option<&str>, want: Option<&str>) {
        let slowed = name == "status timeout" && want.is_some();
        let slowed = slowed && copy.is_some_and(|copy| copy.starts_with(connection::SLOW));
        assert!(
            copy == want || slowed,
            "{surface}: {name} got {copy:?}, want {want:?}"
        );
    }

    /// The status-timeout input expects `p.warn` for the dot colour because the slow overlay paints warn while the underlying `SettingUp` state is faint.
    fn surfaces_agree(s: &State, state: RecorderState, input: usize, name: &str) {
        let p = crate::ui::theme::palette(false);
        if matches!(input, 1 | 10) {
            let both = format!("{}. {}", state.label(), state.guidance());
            let want = if cfg!(target_os = "linux") {
                if input == 1 {
                    LINUX_OFF
                } else {
                    state.guidance()
                }
            } else if input == 1 {
                crate::ui::updates::LISTENER_HEAL_STARTING
            } else {
                &both
            };
            assert_eq!(start_block_reason(s), Some(want));
        }
        let (color, indicator) = indicator(s, p);
        if input == 3 {
            assert_eq!(color, p.warn, "{name}");
        } else {
            assert_eq!(color, recorder_color(state, p), "{name}");
        }
        let note = page_note(s);
        let start = recorder_start_block_reason(s);
        let stop = stop_blocked(s);
        let no_meeting = "No meeting is recording, so there is nothing to stop.";
        for (surface, copy, want) in [
            ("indicator", Some(indicator.as_str()), Some(state.label())),
            (
                "page note",
                note.as_deref(),
                (input != 0).then_some(state.guidance()),
            ),
            (
                "start reason",
                start,
                (!matches!(input, 0 | 4 | 9)).then_some(state.label()),
            ),
            (
                "stop reason",
                stop,
                Some(match input {
                    0 => no_meeting,
                    2 => CHECKING_RECORDING,
                    _ => state.guidance(),
                }),
            ),
        ] {
            expect_copy(surface, name, copy, want);
        }
        let copy = format!("{indicator} {note:?} {start:?} {stop:?}");
        assert!(!copy.contains("Hex"), "{name}: {copy}");
        if state == RecorderState::NeedsAttention(RecorderAction::Repair) {
            let asks_start = copy.contains("Start") || copy.contains("start");
            assert!(!asks_start, "repair copy must not ask for Start: {name}");
        }
    }

    #[test]
    fn stale_sample_never_shows_an_old_recording_clock() {
        let p = crate::ui::theme::palette(false);
        let mut s = recording_command_state(true);
        s.hex.connection.expire_for_tests();
        s.hex.connection.exhaust_recovery_for_tests();
        set_listener_ready(&mut s, true);
        let fix = RecorderState::NeedsAttention(RecorderAction::Fix);
        assert_eq!(indicator(&s, p), (p.warn, fix.label().into()));
    }

    #[test]
    fn install_busy_alone_leaves_a_usable_recorder_ready() {
        let mut s = recorder_fixture();
        s.hex.install_check_pending = true;
        set_listener_ready(&mut s, true);
        let p = crate::ui::theme::palette(false);
        assert_eq!(recorder_start_block_reason(&s), None);
        assert_eq!(short_status(&s, p).1, "Ready to record");
    }

    #[test]
    fn stopped_installation_and_unsupported_stop_blocks_use_state_guidance() {
        use RecorderAction::*;
        for (error, installation, action) in [
            (HexError::HexNotRunning, Installation::Incomplete, Repair),
            (
                HexError::unsupported(
                    sidenote::hex_engine::CompatibilityReason::CommandUnavailable,
                ),
                Installation::Installed {
                    version: "test".into(),
                    exe: "fixture/hex.exe".into(),
                },
                Fix,
            ),
        ] {
            let mut s = recorder_fixture();
            s.hex.status = Some(Err(error));
            s.hex.installation = installation;
            set_listener_ready(&mut s, true);
            let stop = stop_blocked(&s);
            assert_eq!(stop, Some(RecorderState::NeedsAttention(action).guidance()));
            let start = recorder_start_block_reason(&s);
            let copy = format!("{start:?} {stop:?} {:?}", page_note(&s));
            assert!(!copy.contains("Hex"), "{copy}");
        }
    }

    #[test]
    fn unsupported_status_reaches_the_bare_stop_fallback() {
        let mut s = recorder_fixture();
        set_listener_ready(&mut s, true);
        s.hex_set_recorder_status_for_tests(Err(HexError::unsupported(
            sidenote::hex_engine::CompatibilityReason::CommandUnavailable,
        )));
        assert_eq!(
            recorder_state(&s),
            RecorderState::NeedsAttention(RecorderAction::Fix)
        );
        assert_eq!(
            stop_blocked(&s),
            Some(RecorderState::NeedsAttention(RecorderAction::Fix).guidance())
        );
    }

    #[test]
    fn recoverable_labels_and_actions_never_name_hex() {
        use RecorderAction::*;
        use RecorderState::*;
        for state in [
            Ready,
            SettingUp,
            NeedsAttention(Fix),
            NeedsAttention(TurnOn),
            NeedsAttention(Repair),
            NeedsAttention(Restart),
            NeedsAttention(Unavailable),
        ] {
            let copy = format!("{} {}", state.label(), state.guidance());
            let copy = format!("{copy} {}", state.action_label().unwrap_or(""));
            assert!(!copy.contains("Hex"), "{copy}");
        }
    }

    #[test]
    fn recording_command_failures_and_late_idle_clear_recording_busy() {
        crate::test_paths::isolate();
        let mut state = State::new();
        assert!(
            !state.hex_queue_record_command(RecordCommand::RecheckStart, |s| {
                assert!(s.hex_record_busy());
                false
            })
        );
        assert!(!state.hex_record_busy());
        assert!(!state.hex_record_busy() && !state.hex_recording());
        state.hex.caps_version = Some("test".into());
        state.live = Some(super::super::live::Live::scene(Phase::Paused, None));
        state.hex_observed_event(sample_status(|| Ok(status(true))));
        assert!(state.hex_recording());
        let now = Instant::now();
        state.hex_begin_stop(0, now, true);
        state.hex_stop_tick(now + Duration::from_secs(31), &mut Tx::default());
        assert!(state.hex_stop_unconfirmed() && state.hex_record_busy());
        state.hex_observed_event(sample_status(|| Ok(status(false))));
        assert!(!state.hex_stop_pending());
        assert!(!state.hex_record_busy() && !state.hex_recording());
    }

    fn recording_command_state(recording: bool) -> State {
        crate::test_paths::isolate();
        let detect = SKIP_INSTALL_DETECT.replace(true);
        let mut state = State::new();
        SKIP_INSTALL_DETECT.set(detect);
        // Keep startup refresh events out of the command fixture's queue.
        (state.events_tx, state.events_rx) = mpsc::channel();
        state.hex.caps = Some(
            [Feature::RecordStart, Feature::RecordStop]
                .into_iter()
                .map(|feature| (feature, Support::Supported))
                .collect(),
        );
        state.hex.caps_version = Some("test".into());
        state.hex.status = Some(Ok(status(recording)));
        state
    }

    #[test]
    fn panicking_record_commands_release_start_and_stop_controls() {
        let mut state = recording_command_state(false);
        for command in [
            RecordCommand::Start(1),
            RecordCommand::RecheckStart,
            RecordCommand::RecheckResume,
        ] {
            if let RecordCommand::Start(sequence) = command {
                state.hex.start_command = Some(StartCommand {
                    sequence,
                    action: None,
                    recording: None,
                    meeting: None,
                    retired: false,
                });
            }
            state.hex_spawn_record_command(command, |_| panic!("synthetic Hex command panic"));
            assert!(recorder_start_block_reason(&state).is_some());
            apply_hex_worker_event(&mut state);
            assert!(!state.hex_record_busy());
            assert!(recorder_start_block_reason(&state).is_none());
        }

        state.hex.status = Some(Ok(status(true)));
        let work = state.capture_live_work();
        state.hex_submit_stop_with(Some(PART.into()), None, true, |_, _, _| {
            panic!("synthetic Hex stop panic");
        });
        assert!(stop_blocked(&state).is_some());
        work.recv_timeout(Duration::from_secs(5)).unwrap()();
        apply_hex_worker_event(&mut state);
        assert!(!state.hex_record_busy());
        assert!(state.hex.notes_stop_recording.is_none());
        assert!(stop_blocked(&state).is_none());
    }

    #[test]
    fn earlier_writer_panic_releases_queued_stop() {
        let mut state = recording_command_state(true);
        let (release, wait) = mpsc::channel();
        assert!(state.live_work(move || {
            wait.recv().unwrap();
            panic!("synthetic notes writer panic");
        }));
        state.hex_submit_stop_with(Some(PART.into()), None, true, |_, _, _| (None, Ok(())));
        assert!(state.hex_record_busy() && state.hex_stop_pending());
        assert!(stop_blocked(&state).is_some());
        release.send(()).unwrap();
        apply_hex_worker_event(&mut state);
        assert!(!state.hex_record_busy() && !state.hex_stop_pending());
        assert!(state.hex.notes_stop_recording.is_none());
        assert!(stop_blocked(&state).is_none());
    }

    fn apply_hex_worker_event(state: &mut State) {
        let event = state
            .events_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        assert!(matches!(event, Event::Hex(Msg::RecordDispatchFailed(_))));
        state.apply_event(event);
    }

    fn fixture(name: &str) -> Option<State> {
        if std::env::var("SIDENOTE_NOTES_STOP_TEST").as_deref() != Ok(name) {
            let parent = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/test-storage");
            fs::create_dir_all(&parent).unwrap();
            let root = tempfile::tempdir_in(parent).unwrap();
            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .args(["--exact", &format!("ui::hex::notes_stop_tests::{name}")])
                .env("SIDENOTE_NOTES_STOP_TEST", name)
                .env("SIDENOTE_DATA_DIR", root.path().join("state"))
                .env("SIDENOTE_STATE_DIR", root.path().join("state"))
                .env("SIDENOTE_HEX_DIR", root.path().join("meetings"))
                .env("SIDENOTE_PEERS_DIR", root.path().join("peers"));
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                command.creation_flags(0x08000000);
            }
            assert!(command.status().unwrap().success());
            return None;
        }
        SKIP_INSTALL_DETECT.set(true);
        let mut state = State::new();
        let part = core::meetings_dir().join(PART);
        fs::create_dir_all(&part).unwrap();
        fs::write(
            part.join("manifest.json"),
            r#"{"status":"recording","duration_ms":1000}"#,
        )
        .unwrap();
        fs::write(
            part.join("transcript.ndjson"),
            r#"{"start_ms":0,"end_ms":1000,"text":"Synthetic part","source":"microphone"}"#,
        )
        .unwrap();
        fs::create_dir_all(core::state_dir()).unwrap();
        fs::write(
            core::state_dir().join("config.json"),
            r#"{"version":1,"features":{"indic_engine":false},"notes":{"engine":"app","auto":false}}"#,
        )
        .unwrap();
        state.hex_apply(Msg::Caps(
            "test".into(),
            Ok(Capabilities::from([(
                Feature::RecordStop,
                Support::Supported,
            )])),
        ));
        state.hex_apply(Msg::ObservedStatus(sample_status(|| Ok(status(true)))));
        state.parts_sync();
        state.parts_paused();
        assert_eq!(state.live.as_ref().unwrap().phase, Phase::Paused);
        assert!(state.hex_recording());
        Some(state)
    }

    pub(in crate::ui) fn status(recording: bool) -> EngineState {
        EngineState {
            running: true,
            version: "test".into(),
            protocol: sidenote::hex_engine::PROTOCOL,
            recording: recording.then(|| Recording {
                id: Some(PART.into()),
                title: None,
                since: None,
                elapsed_seconds: Some(1),
                started_at_ms: None,
            }),
            meeting_state: if recording { "recording" } else { "idle" }.into(),
            dictating: Some(false),
            capture_state: "idle".into(),
            model: serde_json::from_str("{}").unwrap(),
            labs: Default::default(),
        }
    }

    fn stop_reply(state: &mut State, result: Result<(), HexError>) {
        let recording = state.live.as_ref().unwrap().recording_id;
        assert!(state.hex_stop_pending());
        state.hex_apply(Msg::Done(
            Action::Stop(
                recording,
                StopReply::boxed(
                    state.hex.stop.as_ref().unwrap().started,
                    Some(sample_status(|| Ok(status(true)))),
                ),
            ),
            result,
        ));
    }

    fn finish_stop(state: &mut State) {
        stop_reply(state, Ok(()));
        fs::write(
            core::meetings_dir().join(PART).join("manifest.json"),
            r#"{"status":"complete","duration_ms":1000}"#,
        )
        .unwrap();
        let deadline = state.hex.stop.as_ref().unwrap().deadline.unwrap();
        state.hex_apply(Msg::StopStatus(
            deadline,
            sample_status(|| Ok(status(false))),
        ));
        assert!(!state.hex_stop_pending());
    }

    fn pause_without_notes(state: &mut State) {
        let work = state.capture_live_work();
        state.meeting_pause();
        drop(work.try_recv().unwrap());
        finish_stop(state);
        assert_eq!(state.live.as_ref().unwrap().phase, Phase::Paused);
        assert!(matches!(work.try_recv(), Err(TryRecvError::Empty)));
        assert_eq!(notes::status(PART), None);
    }

    #[test]
    fn refused_generate_stop_does_not_start_notes_on_pause() {
        let Some(mut state) = fixture("refused_generate_stop_does_not_start_notes_on_pause") else {
            return;
        };
        let work = state.capture_live_work();
        state.meeting_generate();
        drop(work.try_recv().unwrap());
        assert!(!state.live.as_ref().unwrap().generate_after_pause);
        stop_reply(
            &mut state,
            Err(HexError::Failed {
                code: Some("not-recording".into()),
                stderr_summary: "Synthetic Stop refusal",
            }),
        );
        assert!(!state.hex_stop_pending());
        assert!(
            core::meeting_completion::reopen(&core::state_dir(), PART, PART)
                .unwrap()
                .is_none()
        );
        pause_without_notes(&mut state);
    }

    #[test]
    fn unavailable_generate_stop_does_not_start_notes_on_pause() {
        let Some(mut state) = fixture("unavailable_generate_stop_does_not_start_notes_on_pause")
        else {
            return;
        };
        let caps = state.hex.caps.take();
        state.meeting_generate();
        assert_eq!(
            state.hex.error,
            Some("This Hex build cannot stop. Stop it from Hex.")
        );
        assert!(!state.hex_stop_pending());
        state.hex.caps = caps;
        pause_without_notes(&mut state);
    }

    #[test]
    fn failed_generate_stop_submission_does_not_start_notes_on_pause() {
        let Some(mut state) =
            fixture("failed_generate_stop_submission_does_not_start_notes_on_pause")
        else {
            return;
        };
        (state.events_tx, state.events_rx) = mpsc::channel();
        drop(state.capture_live_work());
        state.meeting_generate();
        apply_hex_worker_event(&mut state);
        let next_event = state.events_rx.try_recv();
        assert_eq!(next_event.err(), Some(TryRecvError::Empty));
        assert_eq!(
            state.hex.error,
            Some("Could not stop recording. Try Stop again.")
        );
        assert!(!state.hex_stop_pending());
        assert!(
            core::meeting_completion::reopen(&core::state_dir(), PART, PART)
                .unwrap()
                .is_none()
        );
        pause_without_notes(&mut state);
    }

    #[test]
    fn accepted_generate_stop_starts_one_notes_job() {
        let Some(mut state) = fixture("accepted_generate_stop_starts_one_notes_job") else {
            return;
        };
        let work = state.capture_live_work();
        state.meeting_generate();
        drop(work.try_recv().unwrap());
        assert_eq!(notes::status(PART), None);
        finish_stop(&mut state);
        assert_eq!(state.live.as_ref().unwrap().phase, Phase::Making);
        work.try_recv().unwrap()();
        state.live_sync();
        assert!(matches!(work.try_recv(), Err(TryRecvError::Empty)));
        assert_eq!(notes::status(PART), Some(notes::JobState::Queued));
    }

    fn summaries_available(state: &mut State) {
        state.ai_notes.settings = Some(notes::NotesSettings {
            helper: Some(notes::Helper::Claude),
            enabled_at_ms: Some(1),
            ..Default::default()
        });
    }

    fn saved_stop_intent() -> core::meeting_completion::NotesIntent {
        core::meeting_completion::reopen(&core::state_dir(), PART, PART)
            .unwrap()
            .expect("acknowledged Stop receipt")
            .notes
    }

    fn saved_meeting() -> core::meeting_parts::Meeting {
        core::meeting_parts::read(&core::state_dir(), PART)
            .unwrap()
            .unwrap()
    }

    #[test]
    fn available_explicit_stop_requests_notes_after_the_transcript_finishes() {
        let Some(mut state) =
            fixture("available_explicit_stop_requests_notes_after_the_transcript_finishes")
        else {
            return;
        };
        summaries_available(&mut state);
        let work = state.capture_live_work();
        state.hex_stop_observed(Some(PART.into()), None);
        drop(work.try_recv().expect("Stop command"));
        finish_stop(&mut state);

        assert_eq!(
            saved_stop_intent(),
            core::meeting_completion::NotesIntent::Generate
        );
        assert_eq!(state.live.as_ref().unwrap().phase, Phase::Making);
        assert_eq!(saved_meeting().requested_parts, 1);
        work.try_recv().expect("automatic notes submission")();
        state.live_sync();
        assert!(matches!(work.try_recv(), Err(TryRecvError::Empty)));
        assert_eq!(notes::status(PART), Some(notes::JobState::Queued));
    }

    #[test]
    fn unavailable_explicit_stop_keeps_pause_behavior() {
        let Some(mut state) = fixture("unavailable_explicit_stop_keeps_pause_behavior") else {
            return;
        };
        state.ai_notes.settings = Some(notes::NotesSettings {
            engine: "off".into(),
            ..Default::default()
        });
        let work = state.capture_live_work();
        state.hex_stop_observed(Some(PART.into()), None);
        drop(work.try_recv().expect("Stop command"));
        finish_stop(&mut state);

        assert_eq!(
            saved_stop_intent(),
            core::meeting_completion::NotesIntent::Pause
        );
        assert_eq!(state.live.as_ref().unwrap().phase, Phase::Paused);
        assert_eq!(saved_meeting().requested_parts, 0);
        assert!(matches!(work.try_recv(), Err(TryRecvError::Empty)));
        assert_eq!(notes::status(PART), None);
    }

    #[test]
    fn available_pause_does_not_request_notes() {
        let Some(mut state) = fixture("available_pause_does_not_request_notes") else {
            return;
        };
        summaries_available(&mut state);
        let work = state.capture_live_work();
        state.meeting_pause();
        drop(work.try_recv().expect("Stop command"));
        finish_stop(&mut state);

        assert_eq!(
            saved_stop_intent(),
            core::meeting_completion::NotesIntent::Pause
        );
        assert_eq!(state.live.as_ref().unwrap().phase, Phase::Paused);
        assert_eq!(saved_meeting().requested_parts, 0);
        assert!(matches!(work.try_recv(), Err(TryRecvError::Empty)));
        assert_eq!(notes::status(PART), None);
    }

    #[test]
    fn available_external_end_does_not_request_notes() {
        let Some(mut state) = fixture("available_external_end_does_not_request_notes") else {
            return;
        };
        summaries_available(&mut state);
        {
            let live = state.live.as_mut().unwrap();
            live.phase = Phase::Recording;
            let meeting = live.session.as_mut().unwrap();
            meeting.phase = core::meeting_parts::Phase::Recording;
            meeting.save(&core::state_dir()).unwrap();
        }
        let work = state.capture_live_work();
        state.hex_apply(Msg::ObservedStatus(sample_status(|| Ok(status(false)))));

        let saved = saved_meeting();
        assert_eq!(saved.phase, core::meeting_parts::Phase::Ended);
        assert_eq!(
            saved.terminal_reason,
            Some(core::meeting_parts::TerminalReason::EndedInHex)
        );
        assert_eq!(saved.requested_parts, 0);
        assert_eq!(state.live.as_ref().unwrap().phase, Phase::Paused);
        assert!(matches!(work.try_recv(), Err(TryRecvError::Empty)));
        assert_eq!(notes::status(PART), None);
    }

    fn busy_notes_job() -> std::path::PathBuf {
        let dir = core::state_dir().join("local/notes-jobs");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{PART}.json"));
        fs::write(&path, r#"{"state":"running","attempts":1,"updated_at":0,"model":"","instructions":"default","message":""}"#).unwrap();
        assert_eq!(notes::status(PART), Some(notes::JobState::Running));
        path
    }

    #[test]
    fn accepted_generate_retries_save_preparation_and_submission() {
        let Some(mut state) = fixture("accepted_generate_retries_save_preparation_and_submission")
        else {
            return;
        };
        let work = state.capture_live_work();
        state.meeting_generate();
        drop(work.try_recv().unwrap());
        let saved = core::state_dir().join(format!("local/meeting-parts/{PART}.json"));
        let original = fs::read(&saved).unwrap();
        fs::write(&saved, "{").unwrap();
        let busy = busy_notes_job();
        finish_stop(&mut state);
        assert_eq!(state.hex.error, Some("Could not save paused meeting."));
        assert!(matches!(work.try_recv(), Err(TryRecvError::Empty)));
        fs::write(saved, original).unwrap();
        state.live_sync();
        assert_eq!(
            state.hex.error,
            Some("Notes are still being written. Update them when they finish.")
        );
        assert!(matches!(work.try_recv(), Err(TryRecvError::Empty)));
        fs::remove_file(busy).unwrap();
        drop(work);
        state.live_sync();
        assert!(state.live.as_ref().unwrap().generate_after_pause);
        assert_eq!(notes::status(PART), None);
        let work = state.capture_live_work();
        state.live_sync();
        work.try_recv().unwrap()();
        state.live_sync();
        assert!(matches!(work.try_recv(), Err(TryRecvError::Empty)));
        assert_eq!(notes::status(PART), Some(notes::JobState::Queued));
    }

    #[test]
    fn refused_resume_preserves_deferred_generate() {
        let Some(mut state) = fixture("refused_resume_preserves_deferred_generate") else {
            return;
        };
        let busy = busy_notes_job();
        let work = state.capture_live_work();
        state.meeting_generate();
        drop(work.try_recv().unwrap());
        finish_stop(&mut state);
        assert!(state.live.as_ref().unwrap().generate_after_pause);
        state.meeting_resume();
        assert!(state.live.as_ref().unwrap().generate_after_pause);
        fs::remove_file(busy).unwrap();
        state.live_sync();
        work.try_recv().expect("retained Generate")();
        assert_eq!(notes::status(PART), Some(notes::JobState::Queued));
    }

    #[test]
    fn replacing_live_session_preserves_deferred_generate() {
        let Some(mut state) = fixture("replacing_live_session_preserves_deferred_generate") else {
            return;
        };
        let busy = busy_notes_job();
        let work = state.capture_live_work();
        state.meeting_generate();
        drop(work.try_recv().unwrap());
        finish_stop(&mut state);
        let live = state.live.as_ref().unwrap();
        assert!(live.generate_after_pause);
        let recording = live.recording_id;
        let root = core::state_dir();
        let mut other = core::meeting_parts::Meeting::begin(&root, "200-2", 200).unwrap();
        other.phase = core::meeting_parts::Phase::Ended;
        other.save(&root).unwrap();
        state.live_writer = None;
        state.selected = Some(other.id);
        state.meeting_generate();
        assert_ne!(state.live.as_ref().unwrap().recording_id, recording);
        fs::remove_file(busy).unwrap();
        let work = state.capture_live_work();
        state.live_sync();
        work.try_recv().expect("Generate for the stopped meeting")();
        state.live_sync();
        assert!(matches!(work.try_recv(), Err(TryRecvError::Empty)));
        assert_eq!(notes::status(PART), Some(notes::JobState::Queued));
        assert_eq!(notes::status("200-2"), None);
    }

    #[test]
    fn native_start_and_stop_map_onto_the_live_outcomes() {
        let id = sidenote_recorder::RecordingId::new("1765262400000-1").unwrap();
        assert!(matches!(
            map_native_start(Ok(id.clone())),
            StartOutcome::AcceptedConfirmed(raw) if raw == "1765262400000-1"
        ));
        assert!(matches!(
            map_native_start(Err(sidenote_recorder::RecorderError::Busy)),
            StartOutcome::Failed {
                kind: StartFailure::Busy,
                ..
            }
        ));
        assert!(matches!(
            map_native_start(Err(sidenote_recorder::RecorderError::Unavailable(
                "missing".into()
            ))),
            StartOutcome::Failed {
                kind: StartFailure::Unavailable,
                error: HexError::Failed {
                    code: Some(code),
                    ..
                },
            } if code == "native-unavailable"
        ));
        let report = sidenote_recorder::StopReport {
            id,
            duration_ms: Some(1000),
        };
        let (sample, result) = map_native_stop(Ok(report));
        assert!(sample.is_none());
        assert_eq!(result, Ok(()));
        let (sample, result) = map_native_stop(Err(sidenote_recorder::RecorderError::NotRecording));
        assert!(sample.is_none());
        assert!(matches!(
            result,
            Err(HexError::Failed {
                code: Some(ref code),
                ..
            }) if code == "native-not-recording"
        ));
    }
}
