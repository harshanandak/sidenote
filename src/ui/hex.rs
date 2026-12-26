//! The Hex engine in the Sidenote window: the status the sidebar and the top right show, and a
//! Hex page with the model, the vocabulary and the settings in sections. Starting and stopping a
//! recording is the New meeting flow in `nav` and `live`.
//!
//! No call here runs on the UI thread. Status comes from the engine's `StatusWatcher`, which a
//! forwarder thread owns. Every other call runs on a short thread and comes back as a `Msg`.
use super::{
    Event, State, roles,
    theme::Palette,
    widgets::{hairline, pressable, scroll},
};
mod connection;
mod meeting_languages;
mod readable;
pub(super) mod settings;
mod setup;
#[path = "hex/connection/stop.rs"]
pub(super) mod stop;
use crate::ui::kit::line_input::LineInput;
use rune::{Color, El, Key, KeyEvent, TextEdit, Tx, Waker, col, row};
use rune_kit::{Kit, Select, SelectAppearance, Switch, TextInput};
use serde_json::Value;
pub use settings::{
    nav_docked, nav_open, sidebar as settings_sidebar, tick as settings_tick, toggle_nav,
};
use sidenote::core::meeting_parts::{Meeting, PendingStartRecovery};
use sidenote::hex_engine::{
    AudioRetention, Capabilities, EngineState, Feature, HexEngine, HexError, ModelInfo, ModelState,
    RecordStopResult, Recording, Setting, StartFailure, StartOutcome, StatusSample, Support,
    VocabularyEntry, sample_status,
};
use sidenote::hex_install::{Installation, State as InstallState};
use sidenote_recorder::detection::OfferId;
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

/// The error-bar Retry after a failed start: record into the open failed note
/// with the built-in recorder, or begin a new meeting if none is open.
pub(super) fn retry_failed_start(s: &mut State) {
    s.retry_failed_start()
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

const MICROPHONE_SILENT: &str = "Microphone is silent. Check that it is connected and not muted.";
const MICROPHONE_SILENT_FOR: Duration = Duration::from_secs(8);

// ---- messages from worker threads -----------------------------------------------------------

pub enum Action {
    Start,
    Stop(u64, Box<StopReply>),
    Set(String),
    Add { term: String, sounds: String },
    Remove,
}

#[derive(Clone, Copy, Debug)]
pub(in crate::ui) enum StopSource {
    Pill,
    Page,
    #[cfg(windows)]
    Shortcut,
    Automatic,
}

impl StopSource {
    pub(in crate::ui) fn trace(self, event: &'static str) {
        sidenote::listener::log(&format!("recorder stop source={self:?} {event}"));
    }

    pub(in crate::ui) fn reject(self, reason: &'static str) {
        self.trace("received");
        self.trace(reason);
    }
}

pub struct StopReply {
    started: Instant,
    finished: Instant,
    sample: Option<StatusSample>,
    /// The recorder finished the meeting and nobody spoke in it.
    no_speech: bool,
    capture_interrupted: bool,
    /// Capture timed out or a source did not close, so the microphone may still be on.
    capture_unclosed: bool,
}

impl StopReply {
    fn boxed(started: Instant, sample: Option<StatusSample>) -> Box<Self> {
        Box::new(Self {
            started,
            finished: Instant::now(),
            sample,
            no_speech: false,
            capture_interrupted: false,
            capture_unclosed: false,
        })
    }
}

#[derive(Clone, Copy)]
pub enum RecordCommand {
    Start(u64),
    Stop(u64),
}

struct StartCommand {
    resume: bool,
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
    RecordingApps(Vec<sidenote_recorder::capture::audio_source::SourceEntry>),
    /// The microphones as `(id, name)`, or `None` when they could not be listed.
    RecordingMicrophones(Option<Vec<(String, String)>>),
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
    /// Hex's status, read for one call offer.
    CallOffer(OfferId, Result<EngineState, HexError>),
    SettingsStatus(StatusSample),
    Caps(String, Result<Capabilities, HexError>),
    Data {
        settings: Result<Vec<Setting>, HexError>,
        vocabulary: Result<Vec<VocabularyEntry>, HexError>,
        models: Result<Vec<ModelInfo>, HexError>,
    },
    Settings(Result<Vec<Setting>, HexError>),
    AudioSettings(Result<(), HexError>, Result<Vec<Setting>, HexError>),
    Vocabulary(Result<Vec<VocabularyEntry>, HexError>),
    Done(Action, Result<(), HexError>),
    IndicatorChecked(bool),
}

/// Why a built-in start cannot run, without naming a missing piece: the
/// precise detail stays in Settings, Recording and Audio.
pub(super) const NATIVE_UNAVAILABLE: &str = "Built-in recorder is unavailable. The sidenote-asr worker or a GGUF model may be missing: see Settings, Meetings, Recording and Audio.";

/// Whether Hex is sure not to ask about calls itself: it is not running, or its
/// Meetings are off. Any other answer counts as no, so nobody is asked twice.
fn leaves_calls_to_sidenote(status: &Result<EngineState, HexError>) -> bool {
    match status {
        Ok(state) => state.labs.state("meetings") == Some(false),
        Err(error) => matches!(error, HexError::HexNotRunning),
    }
}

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
            Some("stop-not-sent") => "Could not verify the recording. Stop was not sent.",
            Some("stop-unconfirmed") => {
                "Could not confirm this recording. Stop was not confirmed. Stop it from Hex."
            }
            Some("not-recording") => "Hex says no meeting is recording.",
            Some("native-busy") => "A recording is already active.",
            Some("native-unavailable") => NATIVE_UNAVAILABLE,
            Some("native-not-recording") => "No built-in recording is active.",
            _ => "Hex could not do that.",
        },
    }
}

/// Maps a built-in recorder start onto the outcome the live flow already handles.
/// The precise `RecorderError` goes to sidenote.log; the live flow's error words
/// are static, so they name the likely cause.
fn map_native_start(
    result: Result<sidenote_recorder::RecordingId, sidenote_recorder::RecorderError>,
) -> StartOutcome {
    if let Err(error) = &result {
        sidenote::listener::log_process(&format!("built-in recorder start failed: {error}"));
    }
    native_start_outcome(result)
}

pub(in crate::ui) fn log_resume(stage: &'static str) {
    sidenote::listener::log(&format!("recorder resume stage={stage}"));
}

fn native_start_outcome(
    result: Result<sidenote_recorder::RecordingId, sidenote_recorder::RecorderError>,
) -> StartOutcome {
    match result {
        Ok(id) => StartOutcome::AcceptedConfirmed(id.as_str().to_owned()),
        Err(error) => {
            if matches!(error, sidenote_recorder::RecorderError::Busy) {
                StartOutcome::Failed {
                    kind: StartFailure::Busy,
                    error: HexError::Failed {
                        code: Some("native-busy".into()),
                        stderr_summary: "A recording is already active.",
                    },
                }
            } else {
                StartOutcome::Failed {
                    kind: StartFailure::Unavailable,
                    error: HexError::Failed {
                        code: Some("native-unavailable".into()),
                        stderr_summary: "Built-in recorder is unavailable.",
                    },
                }
            }
        }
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
    reconnecting: bool,
    pub(super) saved_ms: Option<u64>,
    pub(super) saving_failed: bool,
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
        if self.saved_ms.is_some() {
            return self.saved_ms;
        }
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
    match (previous.paused || previous.reconnecting, paused) {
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
    let mut status = backend.status().ok()?;
    let saving = match &status {
        sidenote_recorder::RecorderStatus::Recording { id, .. } => backend.saving_progress(id),
        _ => None,
    };

    if let sidenote_recorder::RecorderStatus::Recording { id, .. } = &status
        && backend.capture_ended(id)
    {
        status = sidenote_recorder::RecorderStatus::Finishing(id.clone());
    }
    let saving_failed = matches!(&status, sidenote_recorder::RecorderStatus::Recording { .. })
        && saving.is_some_and(|(_, failed)| failed);
    let mut live = status_hint
        .or_else(|| previous.map(|previous| previous.live.clone()))
        .unwrap_or_default();
    live.apply(&status);
    live.source_warning(backend.warning());
    let (recording_id, started_at_ms) = match &status {
        sidenote_recorder::RecorderStatus::Starting(id) => (Some(id.as_str().to_owned()), None),
        sidenote_recorder::RecorderStatus::Recording { id, started_at_ms } => {
            (Some(id.as_str().to_owned()), Some(*started_at_ms))
        }
        sidenote_recorder::RecorderStatus::Finishing(id) => (Some(id.as_str().to_owned()), None),
        sidenote_recorder::RecorderStatus::Idle => (None, None),
    };
    let paused = matches!(&status, sidenote_recorder::RecorderStatus::Recording { id, .. } if backend.is_paused(id));
    let reconnecting = matches!(&status, sidenote_recorder::RecorderStatus::Recording { id, .. } if backend.capture_reconnecting(id));
    let levels = backend.levels().ok().flatten();
    let saw_active = match &status {
        sidenote_recorder::RecorderStatus::Idle => {
            previous.is_some_and(|previous| previous.saw_active && previous.live != live)
        }
        _ => true,
    };
    let (paused_total, paused_since) = native_pause_accounting(
        previous,
        &recording_id,
        paused || reconnecting,
        Instant::now(),
    );
    Some(NativeLive {
        live,
        recording_id,
        started_at_ms,
        paused,
        reconnecting,
        saved_ms: saving.map(|(ms, _)| ms).or_else(|| match &status {
            sidenote_recorder::RecorderStatus::Finishing(id) => previous
                .filter(|last| last.recording_id.as_deref() == Some(id.as_str()))
                .and_then(|last| last.saved_ms),
            _ => None,
        }),
        saving_failed,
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
    step(a.levels) != step(b.levels)
        || a.paused != b.paused
        || a.reconnecting != b.reconnecting
        || a.saving_failed != b.saving_failed
        || a.saved_ms.map(|ms| ms / 1000) != b.saved_ms.map(|ms| ms / 1000)
        || a.live != b.live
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
    pub(super) repair_deferred: bool,
    pub(super) parts_restore_checked: bool,
    /// The saved Stops could not be read, so the next sync reads them again.
    pub(super) stops_restore_failed: bool,
    /// A watcher that was started has ended, so the connection tick replaces it.
    watcher_stopped: bool,
    meetings_setup_checked: bool,
    pub(super) meetings_auto_lease: Option<(u64, String)>,
    pub(super) meetings_auto_failures: u32,
    pub(super) meetings_auto_failure_lease: Option<(u64, String)>,
    pub(super) meetings_auto_retry_at: Option<Instant>,
    pub(super) installation: Installation,
    install_check_pending: bool,
    install_recheck: Option<setup::InstallVerifier>,
    pub(super) setup_on_missing: bool,
    install: InstallState,
    engine: HexEngine,
    /// Microphone endpoint for the built-in recorder; `None` is the system default.
    pub(super) recorder_microphone: Option<String>,
    /// Whether the built-in recorder also captures system audio.
    pub(super) recorder_system_audio: bool,
    /// Whether a recording in which nobody spoke moves to Deleted notes on Stop.
    pub(super) recorder_discard_no_speech: bool,
    /// The recording whose silent microphone was already announced.
    warned_recording: Option<String>,
    /// Which system audio the built-in recorder captures.
    pub(super) recorder_system_source: sidenote_recorder::capture::audio_source::SourceChoice,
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
    pub(super) part_recovery_sample: Option<(
        Instant,
        String,
        [Option<sidenote::core::live::RecoveryAudioSample>; 2],
        bool,
    )>,
    pub(super) restored_pending_starts: Vec<(String, i64)>,
    pub(super) restored_start_retry_at: Option<Instant>,
    pub(super) pending_recovery_in_flight: bool,
    pub(super) connection: connection::Connection,
    was_running: bool,
    pub(super) settings_status_pending: bool,
    pub(super) annotation_probe_pending: bool,
    settings_status_at: Option<Instant>,
    caps: Option<Capabilities>,
    caps_version: Option<String>,
    caps_loading: bool,
    caps_retry_at: Option<Instant>,
    indicator_checked: bool,
    #[cfg(test)]
    pub(super) indicator_test_armed: bool,
    #[cfg(test)]
    vocab_add_capture: Option<Sender<(String, Vec<String>)>>,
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
    pub(super) notes_error: HashMap<String, &'static str>,
    pub(super) parts_unusable: bool,
    /// A notes message that carries a part's saved reason, so it cannot be `'static`.
    pub(super) parts_notice: Option<(String, String)>,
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
    /// When to look again at whether a stopped recording is complete. `None` waits for none.
    finishing_check: Option<Instant>,
    notes_stop_recording: Option<u64>,
    /// New meeting was pressed while the recorder still held a paused meeting: Generate
    /// notes stops it first, and the new meeting starts once that Stop has finished.
    pub(super) new_meeting_after_generate: bool,
    vocab_busy: bool,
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
thread_local! { static CHECK_INSTALLATION: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }

#[cfg(test)]
fn with_install_detection<T>(run: impl FnOnce() -> T) -> T {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            CHECK_INSTALLATION.set(self.0);
        }
    }
    let _restore = Restore(CHECK_INSTALLATION.replace(true));
    run()
}

impl Default for HexState {
    fn default() -> Self {
        let installation = Installation::Checking;
        #[cfg(test)]
        let installation = if CHECK_INSTALLATION.get() {
            installation
        } else {
            Installation::Incomplete
        };
        Self {
            repair_deferred: false,
            parts_restore_checked: false,
            stops_restore_failed: false,
            watcher_stopped: false,
            meetings_setup_checked: false,
            meetings_auto_lease: None,
            meetings_auto_failures: 0,
            meetings_auto_failure_lease: None,
            meetings_auto_retry_at: None,
            installation,
            install_check_pending: false,
            install_recheck: None,
            setup_on_missing: true,
            install: InstallState::default(),
            engine: HexEngine::new(),
            recorder_microphone: None,
            recorder_system_audio: true,
            recorder_discard_no_speech: true,
            warned_recording: None,
            recorder_system_source: sidenote_recorder::capture::audio_source::SourceChoice::All,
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
            restored_start_retry_at: None,
            pending_recovery_in_flight: false,
            connection: connection::Connection::default(),
            was_running: false,
            settings_status_pending: false,
            annotation_probe_pending: false,
            settings_status_at: None,
            caps: None,
            caps_version: None,
            caps_loading: false,
            caps_retry_at: None,
            indicator_checked: false,
            #[cfg(test)]
            indicator_test_armed: false,
            #[cfg(test)]
            vocab_add_capture: None,
            settings: Vec::new(),
            vocabulary: Vec::new(),
            models: Vec::new(),
            settings_note: None,
            vocabulary_note: None,
            models_note: None,
            data_dirty: true,
            data_loading: false,
            error: None,
            notes_error: HashMap::new(),
            parts_unusable: false,
            parts_notice: None,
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
            finishing_check: None,
            notes_stop_recording: None,
            new_meeting_after_generate: false,
            vocab_busy: false,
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

    fn needs_install_sample(&self, sample: &Result<EngineState, HexError>) -> bool {
        fn version(result: &Result<EngineState, HexError>) -> Option<&str> {
            result.as_ref().ok().map(|state| state.version.as_str())
        }
        !self.install_check_pending || self.status.as_ref().map(version) != Some(version(sample))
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
        settings::remember_back(self);
        if !self.on_hex() {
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

    /// Finds out whether Hex is installed, which installing an update waits for. Sidenote
    /// records on its own, so a launch does not poll Hex; its settings page asks once when opened.
    pub(super) fn hex_boot(&mut self) {
        self.hex_refresh_installation();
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
            self.hex.watcher_stopped = false;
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
            Msg::RecordingMicrophones(devices) => {
                settings::show_recorder_microphones(self, devices);
            }
            Msg::RecordingApps(apps) => {
                self.hex.shell.recorder_apps = apps;
                self.hex.shell.recorder_apps_loaded = true;
                self.hex.shell.recorder_apps_loading = false;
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
            Msg::WatcherStopped => {
                self.hex.visibility = None;
                self.hex.watcher_stopped = true;
            }
            Msg::NativeLive(live) => self.apply_native_live(live),
            Msg::StopStatus(deadline, r) => self.hex_stop_status(deadline, r),
            Msg::CallOffer(id, status) => {
                let enabling = self.hex.busy_keys.contains("meetings.enabled");
                self.hex_answered_offer(id, !enabling && leaves_calls_to_sidenote(&status));
            }
            Msg::SettingsStatus(result) => {
                self.hex.settings_status_pending = false;
                self.hex.settings_status_at = Some(Instant::now());
                self.hex_observed_event(result);
                if self.should_follow_up_annotation_probe() {
                    self.probe_annotation_recording();
                }
            }
            Msg::NotesRequested {
                id,
                request,
                result,
            } => {
                let refused = self
                    .hex
                    .summary_refusal
                    .as_ref()
                    .is_some_and(|(meeting, _)| meeting == &id);
                self.parts_notes_requested(&id, &request, result);
                if refused && !self.pending_notes_submissions.contains_key(&id) {
                    self.notice
                        .take_if(|notice| notice == super::ai_notes::SUMMARY_STARTING);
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
                if command.resume {
                    log_resume(outcome.stage());
                }
                connection::Connection::finish_start(command.action, &outcome, status);
                if command.retired
                    || command.recording != self.live.as_ref().map(|l| l.recording_id)
                {
                    return;
                }
                if let StartOutcome::AcceptedConfirmed(id) = &outcome {
                    self.hex_bind_confirmed_start(&command, id);
                    self.call_detection.start_confirmed(sequence, id);
                    if self.native_recording_active() {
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
        let refresh = self.waker.is_some() && self.hex.needs_install_sample(&r);
        self.hex.status = Some(r);
        if refresh {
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
            && !self.call_detection.started_one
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
        if self.hex.last_status_request == Some(now) && self.interrupted_start_recorder_idle() {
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
        let (sample, notes_requested, no_speech) = match &mut action {
            Action::Stop(recording, reply) => {
                if !self.hex_stop_command_finished(*recording, reply.started, reply.finished) {
                    return;
                }
                self.notice
                    .take_if(|notice| notice == "Stopping recording…");
                (
                    reply.sample.take(),
                    self.hex.notes_stop_recording.take() == Some(*recording),
                    reply.no_speech,
                )
            }
            _ => (None, false, false),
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
                        if let Action::Stop(recording, reply) = action {
                            let discard = notes_requested
                                && no_speech
                                && self.request_no_speech_discard(recording);
                            if discard {
                                self.hex_cancel_stop_notes();
                            }
                            self.hex_acknowledge_stop(confirmed_part.as_deref());
                            if notes_requested
                                && !discard
                                && let Some(live) = &mut self.live
                                && live.recording_id == recording
                            {
                                live.generate_after_pause = true;
                            }
                            if reply.capture_interrupted {
                                self.release_native_recorder();
                                self.hex_complete_stop(recording);
                                self.notice = Some(if reply.capture_unclosed {
                                    "The recording was cut short. Audio saved up to that point is kept. If the microphone stays on, restart Sidenote.".into()
                                } else {
                                    "Part of the recording may be missing. The saved audio is kept."
                                        .into()
                                });
                            } else {
                                self.hex_check_stop();
                                self.release_native_recorder();
                            }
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
                                "recording-changed"
                                    | "stop-unconfirmed"
                                    | "stop-not-sent"
                                    | "not-recording"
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
            Action::Add { term, sounds } => {
                self.hex.vocab_busy = false;
                match r {
                    Ok(()) => {
                        if self.hex.term.text == term {
                            self.hex.term = TextEdit::default();
                        }
                        if self.hex.sounds.text == sounds {
                            self.hex.sounds = TextEdit::default();
                        }
                        self.hex.shell.saved = Some(Instant::now() + Duration::from_secs(2));
                        self.hex.vocab_error = None;
                        self.hex_spawn(|e| Msg::Vocabulary(e.vocabulary_list()));
                    }
                    Err(e) => self.hex.vocab_error = Some(plain(&e)),
                }
            }
            Action::Remove => {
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

    pub(super) fn hex_check_settings(&mut self) {
        if self.hex.settings_status_pending {
            return;
        }
        self.hex.settings_status_pending = self
            .hex_spawn(|engine| Msg::SettingsStatus(sample_status(|| engine.status_for_command())));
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
        if self.hex.parts_restore_checked
            && !self.hex.restored_pending_starts.is_empty()
            && rune::tooling::headless_run().is_none()
        {
            let wait = super::live::START_WAIT.as_millis() as i64;
            let mut oldest = i64::MAX;
            for (_, since) in &self.hex.restored_pending_starts {
                oldest = oldest.min(*since);
            }
            let now_ms = chrono::Utc::now().timestamp_millis();
            let left = oldest.saturating_add(wait + 1).saturating_sub(now_ms);
            if left > 0 {
                tx.wake_after(Duration::from_millis(left as u64));
            } else if let Some(retry) = self.hex.restored_start_retry_at.filter(|at| *at > now) {
                tx.wake_after(retry.saturating_duration_since(now));
            } else if self.interrupted_start_recorder_idle() {
                self.hex.restored_start_retry_at = Some(now + Duration::from_secs(30));
                self.parts_recover_interrupted_starts(now);
            }
        }
        if self.hex.visibility.is_some() && !self.hex_connection_status_unknown() {
            self.hex.connection.reset_recovery_backoff();
        } else if cfg!(windows)
            && (self.hex.visibility.is_some() || self.hex.watcher_stopped)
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
        expired
            | self.hex.connection.tick(tx, now)
            | self.hex_stop_tick(now, tx)
            | self.hex_finishing_tick(now, tx)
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

    pub(super) fn hex_owns_live_start(&self) -> bool {
        self.hex.start_command.as_ref().is_some_and(|command| {
            !command.retired
                && command.recording.is_some()
                && command.recording == self.live.as_ref().map(|l| l.recording_id)
        })
    }

    pub(super) fn hex_detach_start_command(&mut self) {
        if self.hex_owns_live_start() {
            let command = self.hex.start_command.as_mut().unwrap();
            command.retired = true;
            if std::mem::take(&mut command.resume) {
                log_resume("command_failed:no_reply");
            }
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
            if self.hex.error == Some(START_CONFIRMATION_MISSING) && self.hex.retry_start.is_none()
            {
                self.hex.error = None;
            }
        } else {
            self.hex.record_busy = false;
        }
        Some(command)
    }

    /// Binds a confirmed Start reply id to the attempt that sent it. Only the
    /// matching active or persisted pending Start may claim the physical part;
    /// a retired or superseded completion never reaches here.
    fn hex_bind_confirmed_start(&mut self, command: &StartCommand, id: &str) {
        if command.retired
            || command.recording != self.live.as_ref().map(|live| live.recording_id)
            || !sidenote::hex_engine::HexEngine::valid_recording_id(id)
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

    fn native_start_recovery_idle(&self) -> bool {
        self.native_positive_idle()
            || self.hex.native_recorder.is_none() && self.hex.native_live.is_none()
    }

    pub(super) fn interrupted_start_recorder_idle(&self) -> bool {
        self.hex.start_observation.is_none()
            && self.hex.start_command.is_none()
            && !self.hex_record_busy()
            && !self.hex.pending_recovery_in_flight
            && self.native_start_recovery_idle()
            && !matches!(&self.hex.status, Some(Ok(state)) if !stop::terminal(state))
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

    /// The start command under way, unless it was given up on.
    pub(super) fn hex_start_sequence(&self) -> Option<u64> {
        let command = self.hex.start_command.as_ref()?;
        (!command.retired).then_some(command.sequence)
    }

    /// Reads Hex's status once for the call offer `id`. Only that offer sees the
    /// answer: an observed status can turn on Hex's Meetings and open its page.
    pub(super) fn hex_ask_about_offer(&self, id: OfferId) -> bool {
        self.hex_spawn(move |engine| Msg::CallOffer(id, engine.status_for_command()))
    }

    pub(in crate::ui) fn hex_start_refused(&mut self) -> bool {
        if !self.hex_start_unresolved(None) {
            return false;
        }
        self.hex
            .connection
            .log_blocked(Some(START_CONFIRMATION_MISSING));
        self.hex.error = Some(START_CONFIRMATION_MISSING);
        true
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
        if !self.native_recording_active() {
            self.release_native_recorder();
        }
        if let RecordCommand::Start(sequence) = command {
            let Some(command) = self.hex_take_start_command(sequence) else {
                return;
            };
            if command.resume {
                log_resume("command_failed:dispatch");
            }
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
            self.clear_abandoned_pending_stop();
            self.hex.notes_stop_recording = None;
            self.hex.error = Some("Could not stop recording. Try Stop again.");
            if let Some(live) = &mut self.live {
                super::response_time::failed(live.take_notes_timing(recording));
            }
        } else {
            self.hex.error = Some("Could not start the built-in recording command. Try again.");
        }
    }

    /// The current native snapshot: a fresh fold of the retained backend when
    /// one is kept (so a status set without a watcher still reads), else the
    /// last watcher-published snapshot for the chosen backend.
    fn native_poll(&self) -> Option<NativeLive> {
        match &self.hex.native_recorder {
            Some(backend) => fold_native_live(backend, self.hex.native_live.as_ref(), None),
            None => self.hex.native_live.clone(),
        }
    }

    /// The native live snapshot for the UI. The built-in recorder is the only
    /// recorder Sidenote starts, so its snapshot is always the live one; a
    /// recording begun in Hex itself has no native snapshot.
    pub(super) fn native_live_snapshot(&self) -> Option<NativeLive> {
        self.native_poll()
    }

    /// Applies one watcher-published snapshot and re-syncs the live page, as a
    /// Hex status sample does. An idle snapshot after an active one ends the
    /// watcher with the recording that fed it.
    pub(super) fn apply_native_live(&mut self, mut live: NativeLive) {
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
                live.paused || live.reconnecting,
                Instant::now(),
            );
            live.paused_total = paused_total;
            live.paused_since = paused_since;
        }
        let idle_after_active = matches!(live.live, sidenote_recorder::watcher::LiveStatus::Idle)
            && (live.saw_active || previous_active);
        const RETRYING: &str = "Audio capture interrupted. Trying to reconnect.";
        const FAILED: &str = "Audio is not being saved. Stop and start a new recording.";
        if live.saving_failed {
            self.notice = Some(FAILED.into());
        } else if live.reconnecting {
            self.notice = Some(RETRYING.into());
        } else {
            self.notice
                .take_if(|notice| notice == RETRYING || notice == FAILED);
        }
        let ended = live.recording_id.clone().filter(|id| {
            matches!(
                live.live,
                sidenote_recorder::watcher::LiveStatus::Transcribing
            ) && !self.hex_stop_pending()
                && sidenote_recorder::RecordingId::new(id.clone())
                    .is_some_and(|id| self.recorder_backend().capture_ended(&id))
        });
        self.hex.native_live = Some(live);
        if let Some(id) = ended {
            sidenote::listener::log_process("built-in recorder: capture ended before Stop");
            self.hex_submit_stop_native(Some(id), false, StopSource::Automatic);
            self.notice = Some("Recording stopped unexpectedly. Check the saved audio.".into());
        }
        if idle_after_active {
            self.stop_native_watcher();
        }
        self.live_sync();
    }

    /// Whether the built-in recording's microphone is delivering only silence.
    pub(super) fn microphone_silent(&self) -> bool {
        self.hex.native_live.as_ref().is_some_and(|live| {
            matches!(
                live.live,
                sidenote_recorder::watcher::LiveStatus::Recording {
                    warning: Some(_),
                    ..
                }
            )
        })
    }

    /// Announces a silent microphone once per recording; the status text stays up.
    pub(super) fn warn_silent_microphone(&mut self, tx: &mut Tx) -> bool {
        if !self.microphone_silent() {
            return false;
        }
        let recording = self
            .hex
            .native_live
            .as_ref()
            .and_then(|live| live.recording_id.as_ref());
        if self.hex.warned_recording.as_ref() == recording {
            return false;
        }
        self.hex.warned_recording = recording.cloned();
        self.show_toast_for(MICROPHONE_SILENT, MICROPHONE_SILENT_FOR, tx);
        tx.announce(MICROPHONE_SILENT, rune::LiveRegion::Assertive);
        true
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
        self.finish_progress();
        let Some(snapshot) = self.native_live_snapshot() else {
            self.hex.error = Some("No built-in recording is active.");
            if !paused {
                log_resume("command_refused:inactive");
            }
            return;
        };
        let Some(id) = snapshot
            .recording_id
            .as_deref()
            .and_then(sidenote_recorder::RecordingId::new)
        else {
            self.hex.error = Some("No built-in recording is active.");
            if !paused {
                log_resume("command_refused:inactive");
            }
            return;
        };
        let backend = self.recorder_backend();
        let result = if paused {
            backend.pause(&id)
        } else {
            use sidenote_recorder::RecorderError;
            let result = backend.resume(&id);
            log_resume(match &result {
                Ok(()) => "command_accepted",
                Err(RecorderError::Unsupported) => "command_refused:unsupported",
                Err(RecorderError::NotRecording) => "command_refused:inactive",
                Err(RecorderError::Busy) => "command_refused:busy",
                Err(RecorderError::Unavailable(_)) => "command_refused:unavailable",
                Err(RecorderError::Device(_)) => "command_failed:device",
                Err(RecorderError::Io(_)) => "command_failed:io",
                Err(RecorderError::Other(_)) => "command_failed:backend",
            });
            result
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

    /// Whether the built-in backend currently owns an active recording. The
    /// stored recorder choice never selects a backend: Sidenote always
    /// records with the built-in recorder.
    pub(super) fn native_backend_owns(&self) -> bool {
        self.native_recording_active()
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
        self.hex_start_part(false);
    }

    pub(in crate::ui) fn hex_start_part(&mut self, resume: bool) {
        if self.hex.start_command.is_some() {
            if resume {
                log_resume("command_refused:pending");
            }
            self.hex.connection.finish_action();
            return;
        }
        if !super::updates::listener_ready(self) || self.hex_record_busy() {
            if resume {
                log_resume("command_refused:not_ready");
            }
            self.hex_retire_start(START_CONFIRMATION_MISSING);
            self.hex.connection.finish_action();
            return;
        }
        if let Some(live) = self.live.as_mut()
            && let Some(meeting) = live.session.as_mut()
            && let Some(pending_ms) = meeting.pending_start_ms
        {
            let _ = meeting.record_pending_start_pid(
                &sidenote::core::state_dir(),
                pending_ms,
                std::process::id(),
            );
        }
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
            resume,
            sequence,
            action: self.hex.connection.take_action(),
            recording: self.live.as_ref().map(|l| l.recording_id),
            meeting: self.hex_live_meeting_id().map(str::to_owned),
            retired: false,
        });
        let backend = self.recorder_backend();
        self.hex.native_recorder = Some(Arc::clone(&backend));
        self.start_native_watcher();
        let request = sidenote_recorder::StartRequest {
            title: None,
            microphone: self.hex.recorder_microphone.clone(),
            system_audio: self.hex.recorder_system_audio,
            system_source: self.hex.recorder_system_source.clone(),
        };
        self.hex_spawn_record_command(RecordCommand::Start(sequence), move |_engine| {
            let result = backend.start(&request);
            let outcome = if resume {
                native_start_outcome(result)
            } else {
                map_native_start(result)
            };
            Msg::StartDone(sequence, outcome)
        });
    }

    pub fn hex_record_stop(&mut self, displayed_id: Option<String>) {
        if let Some(live) = &self.live
            && live.phase == super::live::Phase::Paused
            && let Some(part) = live.session.as_ref().and_then(|m| m.parts.last())
            && displayed_id.as_ref() == Some(&part.id)
        {
            let started_ms = part.started_ms;
            self.hex_submit_stop_with(displayed_id, None, false, move |engine, id, cached| {
                engine.record_stop_restored(id, cached, started_ms)
            });
            return;
        }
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
        self.hex_scoped_stop_from(part, generate_notes, StopSource::Page);
    }

    pub(in crate::ui) fn hex_scoped_stop_from(
        &mut self,
        part: String,
        generate_notes: bool,
        source: StopSource,
    ) {
        if self.hex.native_recorder.is_some() {
            if recording_id(self).is_some_and(|shown| shown != part) {
                source.reject("refused reason=changed");
                self.hex.error =
                    Some("The recording changed before Stop was pressed. Stop was not sent.");
                return;
            }
            self.hex_submit_stop_native(Some(part), generate_notes, source);
            return;
        }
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
        if self.hex.native_recorder.is_some() {
            self.hex_submit_stop_native(
                target_part.or(displayed_id),
                generate_notes,
                StopSource::Page,
            );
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
    fn hex_submit_stop_native(
        &mut self,
        displayed_id: Option<String>,
        generate_notes: bool,
        source: StopSource,
    ) {
        source.trace("received");
        let pressed = Instant::now();
        if self.hex_stop_pending() {
            source.trace("refused reason=pending");
            self.notice = Some("Stopping recording…".into());
            return;
        }
        let backend = self.recorder_backend();
        let expected_id = match self.recorder_status() {
            Ok(sidenote_recorder::RecorderStatus::Recording { id, .. })
            | Ok(sidenote_recorder::RecorderStatus::Starting(id))
            | Ok(sidenote_recorder::RecorderStatus::Finishing(id)) => id.as_str().to_owned(),
            _ => {
                source.trace("refused reason=inactive");
                self.hex.error = Some("No built-in recording is active.");
                return;
            }
        };
        if displayed_id
            .as_deref()
            .is_some_and(|displayed| displayed != expected_id)
        {
            source.trace("refused reason=changed");
            self.hex.error =
                Some("The recording changed before Stop was pressed. Stop was not sent.");
            return;
        }
        let Some(native_id) = sidenote_recorder::RecordingId::new(expected_id.clone()) else {
            source.trace("refused reason=inactive");
            self.hex.error = Some("No built-in recording is active.");
            return;
        };
        let pressed_at = chrono::Utc::now().timestamp_millis();
        if let Some(snapshot) = self.native_poll().filter(|live| live.saved_ms.is_some()) {
            self.hex.native_live = Some(snapshot);
        }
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
        if std::thread::Builder::new()
            .name("native-stop".into())
            .spawn(move || {
                let completion = command.run(|| {
                    source.trace("sent");
                    let stopped = backend.stop(&native_id);
                    let interrupted = stopped
                        .as_ref()
                        .is_ok_and(|report| report.capture_interrupted);
                    let unclosed = stopped.as_ref().is_ok_and(|report| report.capture_unclosed);
                    if interrupted {
                        source.trace("capture-interrupted");
                    } else if stopped.is_err() {
                        source.trace("refused reason=backend");
                    }
                    let no_speech = stopped.as_ref().is_ok_and(|report| report.no_speech);
                    let (status, result) = map_native_stop(stopped);
                    let mut reply = StopReply::boxed(pressed, status);
                    reply.no_speech = no_speech;
                    reply.capture_interrupted = interrupted;
                    reply.capture_unclosed = unclosed;
                    Msg::Done(Action::Stop(recording, reply), result)
                });
                sidenote::listener::log(&format!(
                    "recorder stop source={source:?} finished elapsed_ms={}",
                    pressed.elapsed().as_millis()
                ));
                guard.finish(completion);
            })
            .is_ok()
        {
            self.hex.notes_stop_recording = generate_notes.then_some(recording);
            if generate_notes {
                self.hex_persist_pending_stop();
            }
        } else {
            source.trace("refused reason=dispatch");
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
        let submitted_term = self.hex.term.text.clone();
        let term = submitted_term.trim().to_string();
        if term.is_empty() || self.hex.vocab_busy || !self.hex.can(Feature::VocabularyAdd) {
            return;
        }
        let submitted_sounds = self.hex.sounds.text.clone();
        let sounds: Vec<String> = submitted_sounds
            .split(',')
            .map(|w| w.trim().to_string())
            .filter(|w| !w.is_empty())
            .collect();
        #[cfg(test)]
        if let Some(capture) = &self.hex.vocab_add_capture {
            let _ = capture.send((term, sounds));
            self.hex.vocab_error = None;
            self.hex.vocab_busy = true;
            return;
        }
        self.hex.vocab_error = None;
        self.hex.vocab_busy = self.hex_spawn(move |e| {
            let sounds: Vec<&str> = sounds.iter().map(String::as_str).collect();
            let r = e.vocabulary_add(&term, &sounds);
            Msg::Done(
                Action::Add {
                    term: submitted_term,
                    sounds: submitted_sounds,
                },
                r,
            )
        });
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
            Self::NeedsAttention(RecorderAction::Unavailable) => LINUX_OFF,
            Self::NeedsAttention(RecorderAction::Restart) => "Restart Sidenote to retry.",
        }
    }

    pub(in crate::ui) const fn action_label(self) -> Option<&'static str> {
        match self {
            Self::NeedsAttention(RecorderAction::Fix) => Some("Fix"),
            Self::NeedsAttention(RecorderAction::TurnOn) => Some("Turn on"),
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

/// The one recorder state behind the indicator, Hex page note, start and stop blockers,
/// and the profile action. It keys off the update listener and built-in
/// readiness only: Hex install state, the pin, the connection, "Meetings in
/// Hex" and auto-launch never gate recording, whatever preference is stored.
pub(in crate::ui) fn recorder_state(s: &State) -> RecorderState {
    let listener = super::updates::listener_start_blocked(s);
    recorder_state_with_listener(listener)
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
            LiveStatus::Recording {
                warning: Some(_), ..
            } => return (p.warn, "Microphone is silent".into()),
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
        .recording()
        .and_then(|r| elapsed(s, r))
        .map(|s| s.saturating_mul(1000))
}

/// The elapsed time of the running recording, as `12:34`.
#[cfg(test)]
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

const LINUX_OFF: &str = super::updates::LISTENER_UNSUPPORTED_LINUX;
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

/// Like [`start_blocked`], except New meeting may generate and close a paused native meeting.
pub(in crate::ui) fn new_meeting_blocked(s: &State) -> Option<&'static str> {
    let allow_paused_native = s.native_paused() && super::live::paused_live_id(s).is_some();
    let reason = super::updates::listener_start_blocked(s).or_else(|| {
        native_start_block_reason_with(
            s,
            sidenote::recorder::native_availability(),
            allow_paused_native,
        )
    });
    s.hex.connection.log_blocked(reason);
    reason
}

fn start_block_reason(s: &State) -> Option<&'static str> {
    super::updates::listener_start_blocked(s).or_else(|| recorder_start_block_reason(s))
}

/// Why a built-in start cannot run for the given backend readiness, ignoring
/// every Hex install, capability and status gate.
fn native_start_block_reason(
    s: &State,
    availability: sidenote_recorder::Availability,
) -> Option<&'static str> {
    native_start_block_reason_with(s, availability, false)
}

fn native_start_block_reason_with(
    s: &State,
    availability: sidenote_recorder::Availability,
    allow_paused_native: bool,
) -> Option<&'static str> {
    if s.hex_stop_pending() {
        Some(WAIT_FOR_STOP)
    } else if s.native_recording_active() && !allow_paused_native {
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
    native_start_block_reason(s, sidenote::recorder::native_availability())
}

/// Why the recording cannot be stopped right now.
pub fn stop_blocked(s: &State) -> Option<&'static str> {
    if s.hex.native_recorder.is_some() {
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

const START_NOT_CONFIRMED: &str = "The recording did not start.";
const START_CONFIRMATION_MISSING: &str = "Still starting the recording.";
const START_SOURCE_MISSING: &str =
    "The recording started, but Sidenote could not identify the meeting.";

/// Why Record or Stop failed, with an action below the title bar.
pub fn error_bar(s: &State, p: Palette) -> Option<El> {
    let receipt_error = s.hex_receipt_error();
    let abandon = receipt_error.is_none() && s.hex_stop_wait_abandonable() && !s.on_live();
    let recheck = s.hex_stop_unconfirmed() && !s.on_live() && !abandon;
    let retirement_error =
        receipt_error.is_none() && !recheck && !abandon && s.parts_has_failed_retirement();
    let mut warning_id = None;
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
        let id = meeting?;
        if let Some(&message) = s.hex.notes_error.get(id) {
            if message == super::live::PART_FINISHING_WAIT
                || (matches!(
                    message,
                    sidenote::core::notes::queue::MISSING_TEXT
                        | sidenote::core::notes::queue::MISSING_AUDIO
                ) && !s.on_live()
                    && s.current()
                        .and_then(|m| super::meeting::transcribe_again::missing_reason(s, m))
                        == Some(message))
            {
                return None;
            }
            warning_id = Some(id.clone());
            message
        } else {
            s.hex
                .summary_refusal
                .as_ref()
                .filter(|(owner, _)| owner == id)
                .map(|(_, message)| *message as &str)
                .or_else(|| {
                    let (id, text) = s.hex.parts_notice.as_ref()?;
                    (meeting == Some(id)).then_some(text.as_str())
                })?
        }
    };
    let summary_starting = note == super::ai_notes::SUMMARY_STARTING;
    if note == START_CONFIRMATION_MISSING
        && super::live::RecordingStatus::for_live(s, s.live.as_ref())
            == super::live::RecordingStatus::Starting
    {
        return None;
    }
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
                        } else if let Some(id) = &warning_id {
                            s.hex.notes_error.remove(id);
                        } else if summary_starting {
                            s.hex.summary_refusal = None;
                        } else if s.hex.error.take().is_none() {
                            s.hex.parts_notice = None;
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
            .on_line_edit(|s: &mut State| &mut s.hex.term)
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
            .on_list_edit(|s: &mut State| &mut s.hex.sounds)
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
    Colours,
    TextAndShape,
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
            Self::Colours => "Colours",
            Self::TextAndShape => "Text and shape",
            Self::Dictation => "Recording",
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
            Self::Colours => "Change the colours of My theme.",
            Self::TextAndShape => "Choose fonts, text size and icons.",
            Self::Dictation => "Microphone, system audio and built-in speech model.",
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

fn plain_row_shell() -> El {
    crate::ui::cards::row_shell()
        .flex_wrap()
        .px(16.0)
        .py(crate::ui::kit::tokens::row_height(2.0 * 11.0) / 2.0)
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
        (plain_row_shell(), control)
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
    sidebar_k: &Kit,
    sidebar_p: Palette,
    system_dark: bool,
    layer: &mut Vec<El>,
) -> El {
    // Settings hides Ask at the root: no pill, dock, thread or menus mount here. Every other
    // page keeps its existing `ask::overlay` mount untouched.
    settings::pane(s, k, p, sidebar_k, sidebar_p, system_dark, layer)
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
    s.hex_set_settings(Ok(f.settings));
    s.hex_set_vocabulary(Ok(f.vocabulary));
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

    #[test]
    fn listener_and_availability_map_to_one_state_and_label() {
        use RecorderAction::*;
        use RecorderState::*;
        let missing_want = if cfg!(target_os = "linux") {
            NeedsAttention(Unavailable)
        } else {
            NeedsAttention(Fix)
        };
        let restart = if cfg!(target_os = "linux") {
            NeedsAttention(Unavailable)
        } else {
            NeedsAttention(Restart)
        };
        let setting_up = if cfg!(target_os = "linux") {
            NeedsAttention(Unavailable)
        } else {
            SettingUp
        };
        let missing = sidenote_recorder::Availability::Unavailable("missing".into());
        for (name, listener, availability, want) in [
            ("ready", None, sidenote_recorder::Availability::Ready, Ready),
            (
                "missing worker or model",
                None,
                missing.clone(),
                missing_want,
            ),
            (
                "listener down",
                Some(crate::ui::updates::LISTENER_DOWN),
                sidenote_recorder::Availability::Ready,
                restart,
            ),
            (
                "listener healing",
                Some(crate::ui::updates::LISTENER_HEAL_STARTING),
                sidenote_recorder::Availability::Ready,
                setting_up,
            ),
        ] {
            let state = recorder_state_for_availability(listener, availability);
            assert_eq!(state, want, "{name}");
            let copy = format!("{} {}", state.label(), state.guidance());
            assert!(!copy.contains("Hex"), "{name}: {copy}");
        }
        let p = crate::ui::theme::palette(false);
        let mut s = recorder_fixture();
        s.hex.installation = Installation::Missing;
        s.hex.status = Some(Err(HexError::HexNotRunning));
        set_listener_ready(&mut s, false);
        s.updates.spend_listener_heal_for_tests(false);
        assert_eq!(
            recorder_state(&s),
            restart,
            "Hex down must not change the listener-down state"
        );
        assert_eq!(
            indicator(&s, p),
            (recorder_color(restart, p), restart.label().into())
        );
        assert_eq!(page_note(&s).as_deref(), Some(restart.guidance()));
        let start_reason = if cfg!(target_os = "linux") {
            LINUX_OFF
        } else {
            crate::ui::updates::LISTENER_DOWN
        };
        assert_eq!(start_block_reason(&s), Some(start_reason));
        assert_eq!(stop_blocked(&s), Some(restart.guidance()));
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
        use crate::ui::updates::{
            LISTENER_DOWN, LISTENER_HEAL_STARTING, listener_start_blocked_for_platform,
        };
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
        assert_eq!(
            listener_start_blocked_for_platform(&s, false),
            Some(LISTENER_DOWN)
        );
        s.updates.arm_listener_heal_for_tests();
        assert_eq!(recorder_state(&s), healing, "the heal is armed");
        assert_eq!(
            listener_start_blocked_for_platform(&s, false),
            Some(LISTENER_HEAL_STARTING)
        );
        s.updates.spend_listener_heal_for_tests(true);
        assert_eq!(
            recorder_state(&s),
            healing,
            "the final automatic retry is still in flight"
        );
        assert_eq!(
            listener_start_blocked_for_platform(&s, false),
            Some(LISTENER_HEAL_STARTING)
        );
        s.updates.spend_listener_heal_for_tests(false);
        assert_eq!(recorder_state(&s), restart, "the budget is spent");
        assert_eq!(
            listener_start_blocked_for_platform(&s, false),
            Some(LISTENER_DOWN)
        );
    }

    #[test]
    fn hex_down_with_native_ready_is_ready_to_record() {
        let mut s = recorder_fixture();
        s.hex.status = Some(Err(HexError::HexNotRunning));
        s.hex.caps = None;
        s.hex.installation = Installation::Missing;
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

    #[test]
    fn stale_sample_never_shows_an_old_recording_clock() {
        let p = crate::ui::theme::palette(false);
        let mut s = recording_command_state(true);
        s.hex.connection.expire_for_tests();
        s.hex.connection.exhaust_recovery_for_tests();
        set_listener_ready(&mut s, true);
        let want = recorder_state_for_availability(None, sidenote::recorder::native_availability());
        assert_eq!(indicator(&s, p), (p.warn, want.label().into()));
    }

    #[test]
    fn install_busy_alone_never_gates_the_builtin_recorder() {
        let mut s = recorder_fixture();
        s.hex.install_check_pending = true;
        set_listener_ready(&mut s, true);
        let p = crate::ui::theme::palette(false);
        assert_eq!(
            recorder_start_block_reason(&s),
            native_start_block_reason(&s, sidenote::recorder::native_availability())
        );
        assert_ne!(recorder_start_block_reason(&s), Some(CHECKING));
        assert_eq!(short_status(&s, p).1, recorder_state(&s).label());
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
            !state.hex_queue_record_command(RecordCommand::Stop(9), |s| {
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
        let mut state = State::new();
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
        {
            let command = RecordCommand::Start(1);
            if let RecordCommand::Start(sequence) = command {
                state.hex.start_command = Some(StartCommand {
                    resume: false,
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
            assert_eq!(
                recorder_start_block_reason(&state),
                native_start_block_reason(&state, sidenote::recorder::native_availability())
            );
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
        let thread = std::thread::current();
        let test = thread.name().unwrap();
        let suffix = test
            .strip_prefix("ui::hex::notes_stop_tests::")
            .unwrap_or(test);
        assert_eq!(name, suffix, "isolated notes-stop test name does not match");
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

    fn save_part(status: &str) {
        fs::write(
            core::meetings_dir().join(PART).join("manifest.json"),
            format!(r#"{{"status":"{status}","duration_ms":1000}}"#),
        )
        .unwrap();
    }

    fn finish_stop(state: &mut State) {
        finish_stop_as(state, "complete");
    }

    fn finish_stop_as(state: &mut State, status_saved: &str) {
        stop_reply(state, Ok(()));
        save_part(status_saved);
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

    type Work = Box<dyn FnOnce() + Send>;

    /// Generate notes was pressed and the recorder is idle again, but the recording is still
    /// `transcribing` while its voices are told apart.
    fn waiting_for_voices(name: &str) -> Option<(State, mpsc::Receiver<Work>)> {
        let mut state = fixture(name)?;
        let work = state.capture_live_work();
        state.meeting_generate();
        drop(work.try_recv().expect("Stop command"));
        finish_stop_as(&mut state, "transcribing");
        assert!(state.hex_has_finishing(PART));
        Some((state, work))
    }

    fn leave_page_and_hide_window(state: &mut State) {
        state.go_meetings();
        state.live = None;
        state.live_open = false;
        TEST_WINDOW_SHOWN.set(Some(false));
    }

    /// The wakes one check at `at` asks for.
    fn check_finishing(state: &mut State, at: Instant) -> String {
        let mut tx = Tx::default();
        state.hex_finishing_tick(at, &mut tx);
        format!("{tx:?}")
    }

    fn assert_still_waiting(state: &mut State, work: &mpsc::Receiver<Work>) -> Instant {
        let mut again = Tx::default();
        again.wake_after(stop::FINISHING_RECHECK);
        let mut at = Instant::now();
        for _ in 0..3 {
            assert_eq!(check_finishing(state, at), format!("{again:?}"));
            assert!(matches!(work.try_recv(), Err(TryRecvError::Empty)));
            at += stop::FINISHING_RECHECK;
        }
        at
    }

    fn assert_nothing_runs(state: &mut State, work: &mpsc::Receiver<Work>, at: Instant) {
        for later in 1..4 {
            let at = at + stop::FINISHING_RECHECK * later;
            assert_eq!(check_finishing(state, at), format!("{:?}", Tx::default()));
        }
        assert!(state.hex.finishing_check.is_none());
        assert!(matches!(work.try_recv(), Err(TryRecvError::Empty)));
    }

    #[test]
    fn notes_start_after_the_voices_with_the_page_left_and_the_window_hidden() {
        let Some((mut state, work)) = waiting_for_voices(
            "notes_start_after_the_voices_with_the_page_left_and_the_window_hidden",
        ) else {
            return;
        };
        leave_page_and_hide_window(&mut state);
        let at = assert_still_waiting(&mut state, &work);
        save_part("complete");
        state.hex.finishing_check = Some(Instant::now());
        state.hex_connection_tick(&mut Tx::default());
        work.try_recv().expect("queued notes")();
        assert_nothing_runs(&mut state, &work, at);
        assert_eq!(saved_meeting().requested_parts, 1);
        assert_eq!(notes::status(PART), Some(notes::JobState::Queued));
    }

    #[test]
    fn notes_start_once_after_the_voices_with_the_page_open() {
        let Some((mut state, work)) =
            waiting_for_voices("notes_start_once_after_the_voices_with_the_page_open")
        else {
            return;
        };
        let at = assert_still_waiting(&mut state, &work);
        state.live_sync();
        assert!(matches!(work.try_recv(), Err(TryRecvError::Empty)));
        save_part("complete");
        state.live_sync();
        work.try_recv().expect("queued notes")();
        assert_eq!(state.live.as_ref().unwrap().phase, Phase::Making);
        assert_nothing_runs(&mut state, &work, at);
        state.live_sync();
        assert!(matches!(work.try_recv(), Err(TryRecvError::Empty)));
        assert_eq!(notes::status(PART), Some(notes::JobState::Queued));
    }

    #[test]
    fn a_recording_that_fails_after_stop_starts_no_notes() {
        let Some((mut state, work)) =
            waiting_for_voices("a_recording_that_fails_after_stop_starts_no_notes")
        else {
            return;
        };
        leave_page_and_hide_window(&mut state);
        let at = assert_still_waiting(&mut state, &work);
        save_part("failed");
        assert_nothing_runs(&mut state, &work, at);
        assert_eq!(notes::status(PART), None);
    }

    #[test]
    fn a_meeting_deleted_after_stop_starts_no_notes() {
        let Some((mut state, work)) =
            waiting_for_voices("a_meeting_deleted_after_stop_starts_no_notes")
        else {
            return;
        };
        leave_page_and_hide_window(&mut state);
        let at = assert_still_waiting(&mut state, &work);
        fs::remove_dir_all(core::meetings_dir().join(PART)).unwrap();
        fs::remove_file(core::state_dir().join(format!("local/meeting-parts/{PART}.json")))
            .unwrap();
        assert_nothing_runs(&mut state, &work, at);
        assert!(!state.hex_has_finishing(PART));
        assert_eq!(notes::status(PART), None);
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
            live.began -= crate::ui::live::START_WAIT + Duration::from_secs(1);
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

    #[test]
    fn fresh_recording_survives_first_idle_sample() {
        let Some(mut state) = fixture("fresh_recording_survives_first_idle_sample") else {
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
        state.hex_apply(Msg::ObservedStatus(sample_status(|| Ok(status(false)))));
        assert_eq!(state.live.as_ref().unwrap().phase, Phase::Recording);
        assert_eq!(saved_meeting().phase, core::meeting_parts::Phase::Recording);
        assert_eq!(saved_meeting().terminal_reason, None);

        state.live.as_mut().unwrap().began -= crate::ui::live::START_WAIT + Duration::from_secs(1);
        state.hex_apply(Msg::ObservedStatus(sample_status(|| Ok(status(false)))));
        assert_eq!(state.live.as_ref().unwrap().phase, Phase::Paused);
        assert_eq!(saved_meeting().phase, core::meeting_parts::Phase::Ended);
        assert_eq!(
            saved_meeting().terminal_reason,
            Some(core::meeting_parts::TerminalReason::EndedInHex)
        );
    }

    fn busy_notes_job() -> (std::path::PathBuf, fs::File) {
        let dir = core::state_dir().join("local/notes-jobs");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{PART}.json"));
        fs::write(&path, r#"{"state":"running","attempts":1,"updated_at":0,"model":"","instructions":"default","message":""}"#).unwrap();
        let claim = fs::File::create(dir.join(format!("{PART}.lock"))).unwrap();
        claim.lock().unwrap();
        assert_eq!(notes::status(PART), Some(notes::JobState::Running));
        (path, claim)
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
        let (busy, claim) = busy_notes_job();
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
        drop(claim);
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
        let (busy, claim) = busy_notes_job();
        let work = state.capture_live_work();
        state.meeting_generate();
        drop(work.try_recv().unwrap());
        finish_stop(&mut state);
        assert!(state.live.as_ref().unwrap().generate_after_pause);
        state.meeting_resume();
        assert!(state.live.as_ref().unwrap().generate_after_pause);
        drop(claim);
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
        let (busy, claim) = busy_notes_job();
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
        drop(claim);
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
    fn native_start_failure_logs_the_real_recorder_error() {
        let marker = "native-start-marker-7f3a";
        let path = core::log_path();
        let before = fs::read_to_string(&path).unwrap_or_default().len();
        assert!(matches!(
            map_native_start(Err(sidenote_recorder::RecorderError::Device(
                marker.to_owned()
            ))),
            StartOutcome::Failed {
                kind: StartFailure::Unavailable,
                ..
            }
        ));
        let log = fs::read_to_string(&path).unwrap();
        let added = log.get(before..).unwrap_or(&log);
        assert!(
            added.contains(&format!(
                "built-in recorder start failed: audio device: {marker}"
            )),
            "{added}"
        );
    }

    #[test]
    fn native_start_and_stop_map_onto_the_live_outcomes() {
        let id = sidenote_recorder::RecordingId::new("1765262400000-1").unwrap();
        assert!(matches!(
            map_native_start(Ok(id.clone())),
            StartOutcome::AcceptedConfirmed(raw) if raw == "1765262400000-1"
        ));
        let busy = map_native_start(Err(sidenote_recorder::RecorderError::Busy));
        let StartOutcome::Failed { kind, error } = busy else {
            panic!("busy start must fail");
        };
        assert_eq!(kind, StartFailure::Busy);
        assert!(matches!(
            &error,
            HexError::Failed {
                code: Some(code),
                ..
            } if code == "native-busy"
        ));
        assert_eq!(plain(&error), "A recording is already active.");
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
            capture_interrupted: false,
            capture_unclosed: false,
            no_speech: false,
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

#[cfg(test)]
mod row_height_tests {
    use super::plain_row_shell;
    use crate::ui::kit::tokens::set_shape_prefs;
    use rune::{Cx, Env, Runtime, col, el};
    use sidenote::core::{DEFAULT_CORNERS, RowHeight};

    #[test]
    fn a_plain_settings_row_grows_at_roomy_and_keeps_its_default_height() {
        for (choice, padding) in [
            (RowHeight::Compact, 9.0),
            (RowHeight::Normal, 11.0),
            (RowHeight::Roomy, 14.0),
        ] {
            set_shape_prefs(DEFAULT_CORNERS, choice);
            let view = |_: &(), _: &mut Cx<()>| {
                col().child(
                    plain_row_shell()
                        .key("plain-row")
                        .child(el().size(20.0, 36.0).grow(1.0)),
                )
            };
            let mut rt = Runtime::new((), view, (320.0, 100.0), Env::default());
            rt.frame(0.0);
            let row = rt.presented("plain-row").expect("row").0;
            assert_eq!(row[3], 36.0 + 2.0 * padding, "{choice:?}");
        }
        set_shape_prefs(DEFAULT_CORNERS, RowHeight::Normal);
    }
}

#[cfg(test)]
mod vocab_paste_tests {
    use super::*;
    use rune::{Env, Runtime, text::TextSystem};

    fn tap(rt: &mut Runtime<State>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.settle_all();
        rt.frame(0.0);
        rt.frame(0.25);
        rt.settle_all();
        rt.frame(0.0);
    }

    fn vocab_runtime(capture: Option<Sender<(String, Vec<String>)>>) -> Runtime<State> {
        let mut state = State::new();
        state.open_hex();
        settings::navigate(&mut state, settings::Page::Hex, 0);
        state.hex.settings_status_pending = false;
        state.hex.data_dirty = false;
        state.hex.status = Some(Ok(notes_stop_tests::status(false)));
        state.hex.caps = Some(Capabilities::from([
            (Feature::VocabularyAdd, Support::Supported),
            (Feature::VocabularyRemove, Support::Supported),
        ]));
        state.hex.vocab_add_capture = capture;
        (state.events_tx, state.events_rx) = mpsc::channel();

        let mut rt = Runtime::with_text(
            state,
            crate::ui::view,
            (1280.0, 6000.0),
            Env::default(),
            TextSystem::new(
                crate::ui::theme::fonts(),
                (crate::ui::theme::SANS, "Inter Variable"),
            ),
        );
        rt.settle_all();
        rt.frame(0.0);
        rt
    }

    fn wait_hex_event(rt: &Runtime<State>, mut want: impl FnMut(&Msg) -> bool) -> Msg {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let event = rt.state.events_rx.recv_timeout(left).expect("hex event");
            if let Event::Hex(msg) = event
                && want(&msg)
            {
                return msg;
            }
        }
    }

    #[test]
    fn pasted_sounds_like_entries_save_separately() {
        let _scoped = crate::test_paths::scoped();
        for (pasted, shown, want) in [
            (
                "north wind\nnorth-wind\nnorthwyn",
                "north wind, north-wind, northwyn",
                ["north wind", "north-wind", "northwyn"].as_slice(),
            ),
            (
                "north wind\r\nnorth-wind\r\nnorthwyn",
                "north wind, north-wind, northwyn",
                ["north wind", "north-wind", "northwyn"].as_slice(),
            ),
            (
                "fabri cam, fab cam",
                "fabri cam, fab cam",
                ["fabri cam", "fab cam"].as_slice(),
            ),
        ] {
            let (saved_tx, saved_rx) = mpsc::channel();
            let mut rt = vocab_runtime(Some(saved_tx));

            tap(&mut rt, "vocabulary-edit");
            rt.update(|s, _| s.hex.term = TextEdit::new("Northwind"));
            rt.frame(0.0);

            tap(&mut rt, "hex-sounds");
            assert!(rt.state.hex.sounds.focused);
            rt.paste(pasted);
            rt.settle_all();
            rt.frame(0.0);
            assert_eq!(rt.state.hex.sounds.text, shown);

            tap(&mut rt, "hex-vocab-add");
            let (term, sounds) = saved_rx.try_recv().unwrap();
            assert_eq!(term, "Northwind");
            assert_eq!(sounds, want);
            assert!(rt.state.hex.vocab_busy);
            assert_eq!(rt.state.hex.term.text, "Northwind");
            assert_eq!(rt.state.hex.sounds.text, shown);

            rt.update(|s, _| {
                s.hex_apply(Msg::Done(
                    Action::Add {
                        term: "Northwind".into(),
                        sounds: shown.into(),
                    },
                    Ok(()),
                ));
            });
            let _ = wait_hex_event(&rt, |msg| matches!(msg, Msg::Vocabulary(_)));
            assert!(!rt.state.hex.vocab_busy);
            assert!(rt.state.hex.term.text.is_empty());
            assert!(rt.state.hex.sounds.text.is_empty());
        }
    }

    #[test]
    fn failed_vocab_add_keeps_typed_text_and_retry_clears_it() {
        let _scoped = crate::test_paths::scoped();
        let mut rt = vocab_runtime(None);

        tap(&mut rt, "vocabulary-edit");
        rt.update(|s, _| {
            s.hex.term = TextEdit::new("  Northwind  ");
            s.hex.sounds = TextEdit::new("north wind, northwyn");
        });
        rt.frame(0.0);

        tap(&mut rt, "hex-vocab-add");
        assert!(rt.state.hex.vocab_busy);
        assert_eq!(rt.state.hex.term.text, "  Northwind  ");
        assert_eq!(rt.state.hex.sounds.text, "north wind, northwyn");

        let failed = wait_hex_event(&rt, |msg| matches!(msg, Msg::Done(Action::Add { .. }, _)));
        assert!(matches!(
            &failed,
            Msg::Done(
                Action::Add { term, sounds },
                Err(HexError::HexNotRunning)
            ) if term == "  Northwind  " && sounds == "north wind, northwyn"
        ));
        rt.update(|s, _| s.hex_apply(failed));
        rt.settle_all();
        rt.frame(0.0);

        assert!(!rt.state.hex.vocab_busy);
        assert_eq!(rt.state.hex.term.text, "  Northwind  ");
        assert_eq!(rt.state.hex.sounds.text, "north wind, northwyn");
        assert_eq!(rt.state.hex.vocab_error, Some("Hex is not running."));
        assert!(
            rt.elements()
                .iter()
                .any(|e| !e.exiting && e.text.as_deref() == Some("Hex is not running."))
        );

        tap(&mut rt, "hex-vocab-add");
        assert!(rt.state.hex.vocab_busy);
        let timed_out = wait_hex_event(&rt, |msg| matches!(msg, Msg::Done(Action::Add { .. }, _)));
        let Msg::Done(timeout_action @ Action::Add { .. }, _) = timed_out else {
            panic!("expected vocabulary add reply");
        };
        rt.update(|s, _| s.hex_apply(Msg::Done(timeout_action, Err(HexError::Timeout))));
        rt.settle_all();
        rt.frame(0.0);

        assert!(!rt.state.hex.vocab_busy);
        assert_eq!(rt.state.hex.term.text, "  Northwind  ");
        assert_eq!(rt.state.hex.sounds.text, "north wind, northwyn");
        assert_eq!(
            rt.state.hex.vocab_error,
            Some("Hex did not answer in time.")
        );
        assert!(
            rt.elements()
                .iter()
                .any(|e| !e.exiting && e.text.as_deref() == Some("Hex did not answer in time."))
        );

        tap(&mut rt, "hex-vocab-add");
        assert!(rt.state.hex.vocab_busy);
        assert_eq!(rt.state.hex.vocab_error, None);
        let retry = wait_hex_event(&rt, |msg| matches!(msg, Msg::Done(Action::Add { .. }, _)));
        let Msg::Done(retry_action @ Action::Add { .. }, _) = retry else {
            panic!("expected vocabulary add reply");
        };
        rt.update(|s, _| s.hex_apply(Msg::Done(retry_action, Ok(()))));
        let _ = wait_hex_event(&rt, |msg| matches!(msg, Msg::Vocabulary(_)));
        rt.settle_all();
        rt.frame(0.0);

        assert!(!rt.state.hex.vocab_busy);
        assert_eq!(rt.state.hex.vocab_error, None);
        assert!(rt.state.hex.term.text.is_empty());
        assert!(rt.state.hex.sounds.text.is_empty());
        assert!(rt.elements().iter().all(|e| {
            e.exiting
                || !matches!(
                    e.text.as_deref(),
                    Some("Hex is not running." | "Hex did not answer in time.")
                )
        }));
    }

    #[test]
    fn vocab_remove_leaves_typed_boxes_alone() {
        let _scoped = crate::test_paths::scoped();
        let mut rt = vocab_runtime(None);

        rt.update(|s, _| {
            s.hex.vocabulary = vec![VocabularyEntry {
                term: "Fabrikam".into(),
                sounds_like: vec!["fabri cam".into()],
            }];
            s.hex.term = TextEdit::new("Northwind");
            s.hex.sounds = TextEdit::new("north wind");
        });
        rt.frame(0.0);
        tap(&mut rt, "vocabulary-edit");

        tap(&mut rt, "hex-vocab-rm-0");
        assert!(rt.state.hex.vocab_busy);
        let removed = wait_hex_event(&rt, |msg| matches!(msg, Msg::Done(Action::Remove, _)));
        assert!(matches!(removed, Msg::Done(Action::Remove, _)));
        rt.update(|s, _| s.hex_apply(Msg::Done(Action::Remove, Ok(()))));
        let _ = wait_hex_event(&rt, |msg| matches!(msg, Msg::Vocabulary(_)));
        rt.settle_all();
        rt.frame(0.0);

        assert!(!rt.state.hex.vocab_busy);
        assert_eq!(rt.state.hex.term.text, "Northwind");
        assert_eq!(rt.state.hex.sounds.text, "north wind");

        tap(&mut rt, "hex-vocab-rm-0");
        assert!(rt.state.hex.vocab_busy);
        let failed = wait_hex_event(&rt, |msg| matches!(msg, Msg::Done(Action::Remove, _)));
        assert!(matches!(failed, Msg::Done(Action::Remove, _)));
        rt.update(|s, _| s.hex_apply(Msg::Done(Action::Remove, Err(HexError::Timeout))));
        rt.settle_all();
        rt.frame(0.0);

        assert!(!rt.state.hex.vocab_busy);
        assert_eq!(rt.state.hex.term.text, "Northwind");
        assert_eq!(rt.state.hex.sounds.text, "north wind");
        assert_eq!(
            rt.state.hex.vocab_error,
            Some("Hex did not answer in time.")
        );
    }

    #[test]
    fn vocab_add_success_keeps_text_typed_while_add_was_running() {
        let _scoped = crate::test_paths::scoped();
        for (new_term, new_sounds, want_term, want_sounds) in [
            (Some("Contoso"), Some("con toso"), "Contoso", "con toso"),
            (Some("Contoso"), None, "Contoso", ""),
            (None, Some("north wyn"), "", "north wyn"),
        ] {
            let mut rt = vocab_runtime(None);
            tap(&mut rt, "vocabulary-edit");
            rt.update(|s, _| {
                s.hex.term = TextEdit::new("Northwind");
                s.hex.sounds = TextEdit::new("north wind");
            });
            rt.frame(0.0);

            tap(&mut rt, "hex-vocab-add");
            assert!(rt.state.hex.vocab_busy);
            let reply = wait_hex_event(&rt, |msg| matches!(msg, Msg::Done(Action::Add { .. }, _)));
            let Msg::Done(action @ Action::Add { .. }, _) = reply else {
                panic!("expected vocabulary add reply");
            };

            rt.update(|s, _| {
                if let Some(term) = new_term {
                    s.hex.term = TextEdit::new(term);
                }
                if let Some(sounds) = new_sounds {
                    s.hex.sounds = TextEdit::new(sounds);
                }
                s.hex_apply(Msg::Done(action, Ok(())));
            });
            let _ = wait_hex_event(&rt, |msg| matches!(msg, Msg::Vocabulary(_)));

            assert!(!rt.state.hex.vocab_busy);
            assert_eq!(rt.state.hex.term.text, want_term);
            assert_eq!(rt.state.hex.sounds.text, want_sounds);
        }
    }
}
