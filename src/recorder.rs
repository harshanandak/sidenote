//! The app's side of the recorder seam (ADR 0011): the adapters that put the
//! built-in recorder and the ONNX Indic models behind the `sidenote_recorder` traits.
//!
//! The built-in recorder is [`sidenote_recorder::session::NativeRecorder`] over the
//! real Windows or Linux capture sources and a `sidenote-asr` worker transcriber. It is the
//! only recorder; there is no stored backend choice.

pub use sidenote_recorder::{BackendKind, RecorderBackend, Transcriber};

pub mod hex_backend;
#[cfg(feature = "asr-runtime")]
pub mod onnx_transcriber;

use sidenote_recorder::asr_client::WorkerTranscriber;
use sidenote_recorder::backend::RecorderError;
use sidenote_recorder::protocol::{ErrorKind, ModelKind, Request, Response, SpeakersNotRun};
use sidenote_recorder::session::{NativeRecorder, SourcePair, SpeakerPass, SpeakerRuns};
use sidenote_recorder::speaker_client::{NoVoices, label_entries};
use sidenote_recorder::{Availability, StartRequest};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::sync::{
    Arc, LazyLock,
    atomic::{AtomicBool, Ordering},
};
#[cfg(any(windows, test))]
use std::sync::{Mutex, MutexGuard, TryLockError};
use std::time::Duration;
use std::time::Instant;

/// The worker executable's file name beside the app executable.
pub const ASR_WORKER_NAME: &str = if cfg!(windows) {
    "sidenote-asr.exe"
} else {
    "sidenote-asr"
};

#[cfg(any(windows, test))]
const UPDATE_HANDOFF_REFUSAL: &str = "An update is being installed. Try again after restart.";

#[cfg(any(windows, test))]
#[derive(Clone, Default)]
pub(crate) struct HandoffGate {
    committed: Arc<Mutex<bool>>,
}

#[cfg(any(windows, test))]
impl HandoffGate {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    fn recording_permit(&self) -> Result<MutexGuard<'_, bool>, RecorderError> {
        let committed = self
            .committed
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if *committed {
            Err(RecorderError::Unavailable(
                UPDATE_HANDOFF_REFUSAL.to_owned(),
            ))
        } else {
            Ok(committed)
        }
    }

    pub(crate) fn handoff_guard(&self, capturing: impl FnOnce() -> bool) -> Option<HandoffGuard> {
        let mut committed = match self.committed.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::Poisoned(error)) => error.into_inner(),
            Err(TryLockError::WouldBlock) => return None,
        };
        if *committed || capturing() {
            return None;
        }
        *committed = true;
        Some(HandoffGuard {
            committed: Arc::clone(&self.committed),
            clear_on_drop: true,
        })
    }
}

#[cfg(any(windows, test))]
pub(crate) struct HandoffGuard {
    committed: Arc<Mutex<bool>>,
    clear_on_drop: bool,
}

#[cfg(any(windows, test))]
impl HandoffGuard {
    pub(crate) fn keep(mut self) {
        self.clear_on_drop = false;
    }
}

#[cfg(any(windows, test))]
impl Drop for HandoffGuard {
    fn drop(&mut self) {
        if self.clear_on_drop {
            let mut committed = self
                .committed
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            *committed = false;
        }
    }
}

#[cfg(any(windows, test))]
static UPDATE_HANDOFF_GATE: LazyLock<HandoffGate> = LazyLock::new(HandoffGate::new);

#[cfg(any(windows, test))]
pub(crate) fn update_handoff_gate() -> HandoffGate {
    HandoffGate::clone(&UPDATE_HANDOFF_GATE)
}

#[cfg(any(windows, test))]
struct HandoffRecorder {
    inner: Arc<dyn RecorderBackend>,
    gate: HandoffGate,
}

#[cfg(any(windows, test))]
impl HandoffRecorder {
    fn new(inner: Arc<dyn RecorderBackend>, gate: HandoffGate) -> Self {
        Self { inner, gate }
    }
}

#[cfg(any(windows, test))]
impl RecorderBackend for HandoffRecorder {
    fn kind(&self) -> BackendKind {
        self.inner.kind()
    }

    fn availability(&self) -> Availability {
        self.inner.availability()
    }

    fn start(
        &self,
        request: &StartRequest,
    ) -> Result<sidenote_recorder::RecordingId, RecorderError> {
        let _permit = self.gate.recording_permit()?;
        self.inner.start(request)
    }

    fn stop(
        &self,
        id: &sidenote_recorder::RecordingId,
    ) -> Result<sidenote_recorder::StopReport, RecorderError> {
        self.inner.stop(id)
    }

    fn pause(&self, id: &sidenote_recorder::RecordingId) -> Result<(), RecorderError> {
        self.inner.pause(id)
    }

    fn resume(&self, id: &sidenote_recorder::RecordingId) -> Result<(), RecorderError> {
        let _permit = self.gate.recording_permit()?;
        self.inner.resume(id)
    }

    fn is_paused(&self, id: &sidenote_recorder::RecordingId) -> bool {
        self.inner.is_paused(id)
    }

    fn saving_progress(&self, id: &sidenote_recorder::RecordingId) -> Option<(u64, bool)> {
        self.inner.saving_progress(id)
    }

    fn capture_reconnecting(&self, id: &sidenote_recorder::RecordingId) -> bool {
        self.inner.capture_reconnecting(id)
    }

    fn capture_ended(&self, id: &sidenote_recorder::RecordingId) -> bool {
        self.inner.capture_ended(id)
    }

    fn status(&self) -> Result<sidenote_recorder::RecorderStatus, RecorderError> {
        self.inner.status()
    }

    fn levels(&self) -> Result<Option<sidenote_recorder::Levels>, RecorderError> {
        self.inner.levels()
    }

    fn computer_silent(&self, id: &sidenote_recorder::RecordingId) -> bool {
        self.inner.computer_silent(id)
    }

    fn warning(&self) -> Option<sidenote_recorder::warning::TrackWarning> {
        self.inner.warning()
    }
}

/// The built-in recorder over `meetings_dir`, with the worker factory and the
/// real capture sources. Construction never spawns the worker; that happens
/// when a recording starts, through the transcriber factory.
pub fn native_backend_with_dir(meetings_dir: PathBuf) -> Arc<dyn RecorderBackend> {
    let recorder = NativeRecorder::with_factories_and_availability_probe(
        meetings_dir,
        Box::new(worker_transcriber),
        Box::new(open_sources),
        native_availability,
    )
    .with_diagnostic(crate::listener::log_process)
    .with_speaker_pass(
        || speaker_pass(&crate::core::state_dir(), worker_exe()),
        SPEAKER_RUNS.clone(),
    );
    let inner: Arc<dyn RecorderBackend> = Arc::new(recorder);
    #[cfg(any(windows, test))]
    let backend: Arc<dyn RecorderBackend> =
        Arc::new(HandoffRecorder::new(inner, update_handoff_gate()));
    #[cfg(not(any(windows, test)))]
    let backend: Arc<dyn RecorderBackend> = inner;
    #[cfg(windows)]
    register_native_recorder(&backend);
    backend
}

/// The speaker passes of every built-in recorder this process made.
static SPEAKER_RUNS: LazyLock<SpeakerRuns> = LazyLock::new(SpeakerRuns::default);

/// Cancels any speaker pass and waits up to `limit` for its meeting to be saved with the
/// ordinary transcript, for an app about to exit. Returns whether it was.
pub fn cancel_speaker_passes(limit: Duration) -> bool {
    SPEAKER_RUNS.cancel_and_wait(limit)
}

/// The speaker pass for a recording that is finishing now, when the setting is on and the
/// voice model is installed. The pass itself hashes the model, so Stop never waits for that.
fn speaker_pass(root: &Path, worker: Option<PathBuf>) -> Option<SpeakerPass> {
    use crate::core::model_catalog::{ModelStore, VOICE_MODEL};
    use sidenote_recorder::folder::TranscriptEntry;
    let store = ModelStore::new(crate::core::config::Config::speaker_model_state(root)?);
    let worker = worker?;
    let model = store.installed_paths(VOICE_MODEL.id).ok()??.pop()?;
    Some(Arc::new(
        move |system_wav: &Path,
              entries: &[TranscriptEntry],
              delay_ms: i64,
              cancelled: &AtomicBool| {
            if !matches!(store.verify_installed(VOICE_MODEL.id), Ok(true)) {
                return Err(NoVoices::NotRun(SpeakersNotRun::Model));
            }
            label_entries(&worker, &model, system_wav, entries, delay_ms, || {
                cancelled.load(Ordering::Acquire)
            })
        },
    ))
}

#[cfg(windows)]
static ACTIVE_NATIVE_RECORDERS: std::sync::Mutex<Vec<std::sync::Weak<dyn RecorderBackend>>> =
    std::sync::Mutex::new(Vec::new());

#[cfg(windows)]
fn register_native_recorder(backend: &Arc<dyn RecorderBackend>) {
    let mut registry = ACTIVE_NATIVE_RECORDERS
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    registry.retain(|weak| weak.strong_count() > 0);
    registry.push(Arc::downgrade(backend));
}

#[cfg(any(windows, test))]
fn recorder_backend_capturing(backend: &dyn RecorderBackend) -> bool {
    match backend.status() {
        Ok(sidenote_recorder::RecorderStatus::Idle) => false,
        Ok(sidenote_recorder::RecorderStatus::Recording { id, .. }) => !backend.is_paused(&id),
        Ok(
            sidenote_recorder::RecorderStatus::Starting(_)
            | sidenote_recorder::RecorderStatus::Finishing(_),
        ) => true,
        Err(_) => true,
    }
}

#[cfg(windows)]
pub(crate) fn native_recording_capturing() -> bool {
    let backends: Vec<Arc<dyn RecorderBackend>> = {
        let mut registry = ACTIVE_NATIVE_RECORDERS
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut live = Vec::new();
        registry.retain(|weak| match weak.upgrade() {
            Some(backend) => {
                live.push(backend);
                true
            }
            None => false,
        });
        live
    };
    backends
        .iter()
        .any(|backend| recorder_backend_capturing(backend.as_ref()))
}

/// The built-in recorder writing into the app's meetings directory.
pub fn native_backend() -> Arc<dyn RecorderBackend> {
    native_backend_with_dir(crate::core::meetings_dir())
}

/// Opens the real captures for one recording, or refuses elsewhere.
/// Mirrors `NativeRecorder`'s own default sources so the app can reuse them
/// with its fallible transcriber factory.
fn open_sources(request: &StartRequest, clock: Instant) -> Result<SourcePair, RecorderError> {
    #[cfg(any(windows, target_os = "linux"))]
    {
        sidenote_recorder::session::open_device_sources(request, clock)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (request, clock);
        Err(RecorderError::Unavailable(
            "native audio capture is only available on Windows and Linux".to_owned(),
        ))
    }
}

/// The pieces the built-in recorder still needs, in user-safe words.
fn missing_pieces(
    worker: Option<&PathBuf>,
    model: Option<&PathBuf>,
    capture_available: bool,
) -> Vec<String> {
    let mut missing = Vec::new();
    if worker.is_none() {
        missing.push(format!(
            "the {ASR_WORKER_NAME} speech worker beside the app"
        ));
    }
    if model.is_none() {
        missing.push(
            "a downloaded GGUF speech model (Parakeet or Whisper) for the worker; download one under Recording & Audio settings"
                .to_owned(),
        );
    }
    if !capture_available {
        #[cfg(target_os = "linux")]
        missing.push(sidenote_recorder::capture::pipewire::missing_pw_record_message());
        #[cfg(not(target_os = "linux"))]
        missing
            .push("native audio capture, which is only available on Windows and Linux".to_owned());
    }
    missing
}

/// Whether native device capture can open on this installation.
fn capture_available() -> bool {
    #[cfg(windows)]
    {
        true
    }
    #[cfg(target_os = "linux")]
    {
        sidenote_recorder::capture::pipewire::pw_record_available()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        false
    }
}

/// The `sidenote-asr` executable beside the current executable, when present.
pub(crate) fn worker_exe() -> Option<PathBuf> {
    let exe = std::env::current_exe()
        .ok()?
        .with_file_name(ASR_WORKER_NAME);
    exe.is_file().then_some(exe)
}

/// The catalog id of the GGUF model the Recording & Audio settings download offers first.
pub const NATIVE_GGUF_MODEL_ID: &str = "parakeet_v2";

/// The worker kind for catalog `id`, by the family its name carries.
fn model_kind(id: &str) -> ModelKind {
    if id.contains("parakeet") {
        ModelKind::Parakeet
    } else if id.contains("whisper") {
        ModelKind::Whisper
    } else {
        ModelKind::Other
    }
}

/// An installed GGUF model from the app's model catalogue, with its kind.
/// The first usable GGUF entry, skipping entries that are not installed or
/// carry no GGUF file instead of giving up on the whole catalogue. A legacy
/// whisper.cpp `.bin` GGUF (Hindi2Hinglish) counts too.
fn select_gguf_model(
    entries: impl IntoIterator<Item = (String, bool, Option<Vec<PathBuf>>)>,
) -> Option<(PathBuf, ModelKind)> {
    for (id, has_gguf, paths) in entries {
        if !has_gguf {
            continue;
        }
        let Some(paths) = paths else {
            continue;
        };
        let Some(path) = paths.into_iter().find(|path| {
            path.extension()
                .is_some_and(|ext| ext == "gguf" || ext == "bin")
        }) else {
            continue;
        };
        return Some((path, model_kind(&id)));
    }
    None
}

/// The GGUF artifacts Sidenote may reuse from Hex's models folder, in catalog order, with the architecture and variant Hex's pins name when the recorder catalog pins the same file.
fn expected_hex_ggufs() -> Vec<(&'static str, sidenote_recorder::hex_models::ExpectedGguf)> {
    crate::core::model_catalog::catalog()
        .iter()
        .filter(|model| {
            model.runtime == crate::core::model_catalog::Runtime::TranscribeCpp
                && model.role == crate::core::model_catalog::Role::Asr
        })
        .flat_map(|model| {
            model.files.iter().filter_map(move |file| {
                if !file.name.ends_with(".gguf") && !file.name.ends_with(".bin") {
                    return None;
                }
                let profile = sidenote_recorder::models::MODELS
                    .iter()
                    .find_map(|definition| {
                        let sidenote_recorder::models::ModelRuntime::Gguf(artifact) =
                            definition.runtime
                        else {
                            return None;
                        };
                        (artifact.filename == file.name && artifact.sha256 == file.sha256)
                            .then_some((artifact.architecture, artifact.variant))
                    });
                let expected = match profile {
                    Some((architecture, variant)) => {
                        sidenote_recorder::hex_models::ExpectedGguf::with_profile(
                            file.name,
                            file.bytes,
                            file.sha256,
                            architecture,
                            variant,
                        )
                    }
                    None => sidenote_recorder::hex_models::ExpectedGguf::new(
                        file.name,
                        file.bytes,
                        file.sha256,
                    ),
                };
                Some((model.id, expected))
            })
        })
        .collect()
}

/// Every catalog GGUF model available read-only in Hex's models folder, as `(catalog id, path)`.
/// Hex's folder is only read: nothing is copied, linked, written, or deleted there.
pub fn hex_gguf_models() -> Vec<(&'static str, PathBuf)> {
    let dirs = sidenote_recorder::hex_models::hex_models_dirs();
    expected_hex_ggufs()
        .into_iter()
        .filter_map(|(id, expected)| {
            sidenote_recorder::hex_models::find_in_hex_dirs(&dirs, &expected).map(|path| (id, path))
        })
        .collect()
}

/// The first catalog GGUF model available only through Hex's models folder, with its kind.
pub fn hex_gguf_model() -> Option<(PathBuf, ModelKind)> {
    hex_gguf_models()
        .into_iter()
        .next()
        .map(|(id, path)| (path, model_kind(id)))
}

/// Sidenote's own installed model when present, otherwise the Hex-shared one.
fn resolve_gguf_model(
    own: Option<(PathBuf, ModelKind)>,
    hex: Option<(PathBuf, ModelKind)>,
) -> Option<(PathBuf, ModelKind)> {
    sidenote_recorder::hex_models::prefer_own(own, hex)
}

fn own_gguf_model(store: &crate::core::model_catalog::ModelStore) -> Option<(PathBuf, ModelKind)> {
    select_gguf_model(
        crate::core::model_catalog::catalog()
            .iter()
            .map(|model| {
                let has_gguf = model.role == crate::core::model_catalog::Role::Asr
                    && (model.runtime == crate::core::model_catalog::Runtime::TranscribeCpp
                        || model.files.iter().any(|file| file.name.ends_with(".gguf")));
                let paths = store.installed_paths(model.id).ok().flatten();
                (model.id.to_owned(), has_gguf, paths)
            })
            .collect::<Vec<_>>(),
    )
}

fn gguf_model() -> Option<(PathBuf, ModelKind)> {
    let own = own_gguf_model(&crate::core::model_catalog::ModelStore::default());
    resolve_gguf_model(own, hex_gguf_model())
}

thread_local! {
    /// Test-only readiness override, so start-gate tests need no worker beside
    /// the test binary and no downloaded model. Ungated: the library is built
    /// without `cfg(test)` when the binary's tests link it.
    static TEST_NATIVE_READY: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Test-only: force built-in readiness on or off for this thread. Production
/// code never calls it; `None` restores the real probe.
pub fn set_native_ready_for_tests(ready: Option<bool>) {
    TEST_NATIVE_READY.set(ready);
}

struct Recovery {
    running: bool,
    wake: Option<Box<dyn FnOnce() + Send>>,
}

static RECOVERY: std::sync::Mutex<Recovery> = std::sync::Mutex::new(Recovery {
    running: false,
    wake: None,
});

fn recovery() -> std::sync::MutexGuard<'static, Recovery> {
    RECOVERY
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The startup pass over recordings a killed app left open. It ends when this is dropped.
pub struct RecoveryPass(());

impl RecoveryPass {
    pub fn begin() -> Self {
        recovery().running = true;
        Self(())
    }
}

impl Drop for RecoveryPass {
    fn drop(&mut self) {
        let wake = {
            let mut recovery = recovery();
            recovery.running = false;
            recovery.wake.take()
        };
        if let Some(wake) = wake {
            wake();
        }
    }
}

pub fn recovering() -> bool {
    recovery().running
}

/// Calls `wake` once when the running pass ends, in place of any earlier one. False, without
/// keeping it, when no pass is running.
pub fn wake_after_recovery(wake: impl FnOnce() + Send + 'static) -> bool {
    let mut recovery = recovery();
    if recovery.running {
        recovery.wake = Some(Box::new(wake));
    }
    recovery.running
}

/// Whether the built-in recorder can start now, and what is missing if not.
pub fn native_availability() -> Availability {
    if TEST_NATIVE_READY.get() == Some(true) {
        return Availability::Ready;
    }
    let worker = worker_exe();
    let model = gguf_model().map(|(path, _)| path);
    let missing = missing_pieces(worker.as_ref(), model.as_ref(), capture_available());
    if missing.is_empty() {
        Availability::Ready
    } else {
        Availability::Unavailable(format!(
            "Built-in recorder is unavailable: missing {}.",
            missing.join("; ")
        ))
    }
}

/// Writes a transcription-engine startup failure to the app log. The factory
/// now runs after recording starts, so this is the log counterpart of the
/// error the meeting manifest will carry.
fn log_worker_startup_error(error: &RecorderError) {
    crate::listener::log_process(&format!(
        "built-in recorder transcription engine failed to start: {error}"
    ));
}

fn local_detector() -> Option<PathBuf> {
    crate::core::meeting_router::vad::resolve_model(
        &crate::core::model_catalog::ModelStore::default(),
        &sidenote_recorder::hex_models::hex_models_dirs(),
    )
    .ok()
}

/// Builds one worker transcriber for a recording, or fails with
/// [`RecorderError::Unavailable`] naming precisely what is missing.
pub fn worker_transcriber() -> Result<Box<dyn Transcriber>, RecorderError> {
    let worker = worker_exe();
    let model = gguf_model();
    let missing = missing_pieces(
        worker.as_ref(),
        model.as_ref().map(|(path, _)| path),
        capture_available(),
    );
    if !missing.is_empty() {
        let error =
            RecorderError::Unavailable(format!("built-in recorder needs {}", missing.join("; ")));
        log_worker_startup_error(&error);
        return Err(error);
    }
    let (exe, (model_path, kind)) = match (worker, model) {
        (Some(exe), Some(model)) => (exe, model),
        _ => {
            let error = RecorderError::Unavailable(
                "built-in recorder worker or GGUF model is missing".to_owned(),
            );
            log_worker_startup_error(&error);
            return Err(error);
        }
    };
    let state_dir = crate::core::state_dir();
    let allowed_languages = crate::core::config::Config::allowed_languages(&state_dir);
    let vocabulary = crate::core::config::Config::vocabulary(&state_dir);
    match WorkerTranscriber::spawn(&exe, &model_path, kind, vocabulary) {
        Ok(worker) => Ok(Box::new(
            worker
                .with_detector(local_detector())
                .with_allowed_languages(allowed_languages),
        )),
        Err(error) => {
            let error = RecorderError::Unavailable(error.to_string());
            log_worker_startup_error(&error);
            Err(error)
        }
    }
}

/// A factory for one worker that reads saved audio with the catalogue model
/// `id` at `model`. Unlike a recording it captures nothing, so it runs on
/// every platform. Setting `cancel` ends any wait for the worker.
pub(crate) fn saved_audio_transcriber(
    worker: PathBuf,
    model: PathBuf,
    id: &str,
    cancel: Arc<AtomicBool>,
) -> sidenote_recorder::session::TranscriberFactory {
    let kind = model_kind(id);
    Box::new(move || {
        let cancelled = Arc::clone(&cancel);
        let state_dir = crate::core::state_dir();
        let allowed_languages = crate::core::config::Config::allowed_languages(&state_dir);
        let vocabulary = crate::core::config::Config::vocabulary(&state_dir);
        match WorkerTranscriber::spawn_cancellable(&worker, &model, kind, vocabulary, cancelled) {
            Ok(worker) => Ok(Box::new(
                worker
                    .with_detector(local_detector())
                    .with_allowed_languages(allowed_languages),
            )),
            Err(error) => {
                let error = RecorderError::Unavailable(error.to_string());
                if !cancel.load(Ordering::Acquire) {
                    log_worker_startup_error(&error);
                }
                Err(error)
            }
        }
    })
}

/// Lists microphone capture endpoints as `(id, name)`; `None` where they cannot be listed.
pub fn microphone_devices() -> Option<Vec<(String, String)>> {
    #[cfg(windows)]
    {
        sidenote_recorder::capture::wasapi::MicrophoneCapture::devices().ok()
    }
    #[cfg(target_os = "linux")]
    {
        sidenote_recorder::capture::pipewire::microphone_devices().ok()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        None
    }
}

/// Lists the applications playing audio now, for the system-audio source
/// choices. Call off the UI thread.
pub fn playing_audio_apps() -> Vec<sidenote_recorder::capture::audio_source::SourceEntry> {
    sidenote_recorder::capture::audio_source::playing_apps()
}

/// Deadline for one worker probe answer, matching the handshake deadline the
/// transcriber client already uses.
const PROBE_TIMEOUT: Duration = Duration::from_secs(30);

/// The `recorder_choice` string stored in a preferences file, when present.
fn stored_recorder_choice(bytes: &[u8]) -> Option<String> {
    serde_json::from_slice::<serde_json::Value>(bytes)
        .ok()?
        .get("recorder_choice")?
        .as_str()
        .map(str::to_owned)
}

/// Whether an availability message names anything but a built-in prerequisite.
fn availability_names_hex(text: &str) -> bool {
    text.to_ascii_lowercase().contains("hex")
}

/// Kills the probed worker on drop, so a failed probe never leaves it running.
struct WorkerProbeGuard(Option<Child>);

impl Drop for WorkerProbeGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Largest stderr tail kept from one probed worker.
const PROBE_STDERR_TAIL_BYTES: usize = 4 * 1024;

/// How long probe cleanup waits for a worker whose stdout has already closed.
const PROBE_EXIT_STATUS_TIMEOUT: Duration = Duration::from_secs(2);

/// Reads at most the final `capacity` bytes of `input`.
fn read_bounded_tail(mut input: impl Read, capacity: usize) -> Vec<u8> {
    let mut tail = Vec::new();
    let mut chunk = [0_u8; 1024];
    loop {
        match input.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(count) => {
                tail.extend_from_slice(&chunk[..count]);
                if tail.len() > capacity {
                    let excess = tail.len() - capacity;
                    tail.drain(..excess);
                }
            }
        }
    }
    tail
}

/// Formats an exit status with both signed and hexadecimal forms for Windows codes.
fn format_exit_status(status: ExitStatus) -> String {
    match status.code() {
        Some(code) => format!("{status} (code {code}, hex 0x{:08x})", code as u32),
        None => status.to_string(),
    }
}

/// Waits briefly for a worker whose stdout closed, killing it if it stayed alive.
fn wait_for_probe_exit(child: &mut Child) -> Result<(ExitStatus, bool), String> {
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok((status, false)),
            Ok(None) if started.elapsed() < PROBE_EXIT_STATUS_TIMEOUT => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Ok(None) => {
                child
                    .kill()
                    .map_err(|error| format!("killing worker after stdout closed: {error}"))?;
                let status = child
                    .wait()
                    .map_err(|error| format!("waiting for killed worker: {error}"))?;
                return Ok((status, true));
            }
            Err(error) => return Err(format!("reading worker exit status: {error}")),
        }
    }
}

/// Returns the captured stderr tail in a printable, lossy form.
fn probe_stderr_tail(receiver: &mpsc::Receiver<Vec<u8>>) -> String {
    let Ok(bytes) = receiver.recv_timeout(PROBE_EXIT_STATUS_TIMEOUT) else {
        return "<unavailable>".to_owned();
    };
    let text = String::from_utf8_lossy(&bytes);
    let text = text.trim();
    if text.is_empty() {
        "<empty>".to_owned()
    } else {
        text.to_owned()
    }
}

/// Collects exit and stderr evidence for a probe that cannot continue.
fn probe_exit_evidence(
    guard: &mut WorkerProbeGuard,
    stderr_receiver: &mpsc::Receiver<Vec<u8>>,
) -> String {
    let status = match guard.0.as_mut() {
        Some(child) => {
            let outcome = wait_for_probe_exit(child);
            if outcome.is_ok() {
                guard.0.take();
            }
            match outcome {
                Ok((status, false)) => format_exit_status(status),
                Ok((status, true)) => format!(
                    "worker was still running when the probe ended; killed it, then {}",
                    format_exit_status(status)
                ),
                Err(error) => format!("exit status unavailable: {error}"),
            }
        }
        None => "exit status unavailable: worker process was already taken".to_owned(),
    };
    let stderr = probe_stderr_tail(stderr_receiver);
    format!("{status}; stderr tail: {stderr}")
}

/// Describes a worker that closed stdout before sending an expected answer.
fn probe_exit_error(
    stage: &str,
    guard: &mut WorkerProbeGuard,
    stderr_receiver: &mpsc::Receiver<Vec<u8>>,
) -> String {
    format!(
        "worker exited before answering {stage}; {}",
        probe_exit_evidence(guard, stderr_receiver)
    )
}

/// Describes a probe frame write failure with the worker's final evidence.
fn probe_write_error(
    stage: &str,
    error: impl std::fmt::Display,
    guard: &mut WorkerProbeGuard,
    stderr_receiver: &mpsc::Receiver<Vec<u8>>,
) -> String {
    format!(
        "worker {stage} frame: {error}; {}",
        probe_exit_evidence(guard, stderr_receiver)
    )
}

/// Receives the next probe answer, adding process evidence when stdout closes.
fn next_probe_response(
    receiver: &mpsc::Receiver<Result<Option<Response>, String>>,
    stage: &str,
    guard: &mut WorkerProbeGuard,
    stderr_receiver: &mpsc::Receiver<Vec<u8>>,
) -> Result<Response, String> {
    match receiver.recv_timeout(PROBE_TIMEOUT) {
        Ok(Ok(Some(response))) => Ok(response),
        Ok(Ok(None)) => Err(probe_exit_error(stage, guard, stderr_receiver)),
        Ok(Err(error)) => Err(format!(
            "{error}; {}",
            probe_exit_evidence(guard, stderr_receiver)
        )),
        Err(_) => Err("worker probe timed out".to_owned()),
    }
}

/// Launches the worker at `exe`, handshakes, offers one short silent chunk,
/// and shuts it down cleanly. No model is loaded and nothing is downloaded.
fn probe_worker(exe: &std::path::Path) -> Result<(Vec<String>, String), String> {
    let mut command = Command::new(exe);
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("failed to start {}: {error}", exe.display()))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "worker stdin unavailable".to_owned())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "worker stdout unavailable".to_owned())?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "worker stderr unavailable".to_owned())?;
    let mut guard = WorkerProbeGuard(Some(child));
    let (stderr_sender, stderr_receiver) = mpsc::channel();
    std::thread::Builder::new()
        .name("sidenote-asr-probe-stderr".to_owned())
        .spawn(move || {
            let tail = read_bounded_tail(stderr, PROBE_STDERR_TAIL_BYTES);
            let _ = stderr_sender.send(tail);
        })
        .map_err(|error| format!("failed to start probe stderr reader: {error}"))?;
    let (sender, receiver) = mpsc::channel();
    std::thread::Builder::new()
        .name("sidenote-asr-probe".to_owned())
        .spawn(move || {
            let mut stdout = stdout;
            loop {
                match sidenote_recorder::protocol::read_header::<Response>(&mut stdout) {
                    Ok(Some(response)) => {
                        if sender.send(Ok(Some(response))).is_err() {
                            break;
                        }
                    }
                    Ok(None) => {
                        let _ = sender.send(Ok(None));
                        break;
                    }
                    Err(error) => {
                        let _ = sender.send(Err(error.to_string()));
                        break;
                    }
                }
            }
        })
        .map_err(|error| format!("failed to start probe reader: {error}"))?;
    sidenote_recorder::protocol::write_frame(
        &mut stdin,
        &Request::Hello {
            version: sidenote_recorder::protocol::PROTOCOL_VERSION,
        },
        &[],
    )
    .map_err(|error| probe_write_error("hello", error, &mut guard, &stderr_receiver))?;
    let backends =
        match next_probe_response(&receiver, "the hello probe", &mut guard, &stderr_receiver)? {
            Response::Ready { version, backends }
                if version == sidenote_recorder::protocol::PROTOCOL_VERSION
                    && backends.iter().any(|backend| backend == "cpu") =>
            {
                backends
            }
            _ => return Err("worker hello was not a Ready with a cpu backend".to_owned()),
        };
    let samples = vec![0.0_f32; 1_600];
    sidenote_recorder::protocol::write_frame(
        &mut stdin,
        &Request::Transcribe {
            id: 1,
            sample_rate: sidenote_recorder::ASR_SAMPLE_RATE,
            samples: 1_600,
            language: None,
            allowed_languages: Vec::new(),
        },
        &samples,
    )
    .map_err(|error| probe_write_error("transcribe", error, &mut guard, &stderr_receiver))?;
    let transcribe_probe =
        match next_probe_response(&receiver, "the silent chunk", &mut guard, &stderr_receiver)? {
            Response::Error {
                id: Some(1),
                kind: ErrorKind::NotLoaded,
                ..
            } => "not_loaded_no_model",
            _ => return Err("worker answered the silent chunk unexpectedly".to_owned()),
        };
    sidenote_recorder::protocol::write_frame(&mut stdin, &Request::Shutdown, &[])
        .map_err(|error| probe_write_error("shutdown", error, &mut guard, &stderr_receiver))?;
    drop(stdin);
    match receiver.recv_timeout(PROBE_TIMEOUT) {
        Ok(Ok(None)) => {}
        Ok(Ok(Some(_))) => return Err("worker answered after shutdown".to_owned()),
        Ok(Err(error)) => return Err(error),
        Err(_) => return Err("worker did not exit after shutdown".to_owned()),
    }
    let mut child = guard
        .0
        .take()
        .ok_or_else(|| "worker process was already taken".to_owned())?;
    let status = child
        .wait()
        .map_err(|error| format!("waiting for worker: {error}"))?;
    if !status.success() {
        return Err(format!("worker exited with {status}"));
    }
    Ok((backends, transcribe_probe.to_owned()))
}

/// Headless packaged-build recorder check for the release workflow: proves the
/// built-in backend is selected whatever preference is stored, the bundled
/// worker beside the app launches, and readiness names at most a built-in
/// prerequisite. Prints one JSON verdict; zero only when every proof holds.
pub fn self_check_recorder(args: &[std::ffi::OsString]) -> i32 {
    let isolated = args
        .windows(2)
        .any(|pair| pair[0] == "--data-dir" && !pair[1].is_empty())
        || crate::env_var("SIDENOTE_DATA_DIR").is_some_and(|value| !value.is_empty())
        || crate::env_var("SIDENOTE_STATE_DIR").is_some_and(|value| !value.is_empty());
    if !isolated {
        println!(
            "{}",
            serde_json::json!({
                "ok": false,
                "error": "self-check requires --data-dir or SIDENOTE_DATA_DIR",
            })
        );
        return 1;
    }
    let data_root = crate::core::state_dir();
    let stored = std::fs::read(data_root.join("local").join("ui.json"))
        .ok()
        .and_then(|bytes| stored_recorder_choice(&bytes));
    let hex_dirs = sidenote_recorder::hex_models::hex_models_dirs();
    let hex_dirs_absent = hex_dirs.iter().all(|dir| !dir.exists());
    let (recorder_ready, availability) = match native_availability() {
        Availability::Ready => (true, "ready".to_owned()),
        Availability::NeedsSetup(message) | Availability::Unavailable(message) => (false, message),
    };
    let names_hex = availability_names_hex(&availability);
    let backend = native_backend_with_dir(crate::core::meetings_dir());
    let effective_native = backend.kind() == BackendKind::Native;
    let worker = worker_exe();
    let (engine_launched, engine_backends, transcribe_probe, probe_error) = match &worker {
        Some(exe) => match probe_worker(exe) {
            Ok((backends, probe)) => (true, backends, Some(probe), None),
            Err(error) => (false, Vec::new(), None, Some(error)),
        },
        None => (false, Vec::new(), None, Some("worker missing".to_owned())),
    };
    let spawned: Vec<&str> = if worker.is_some() {
        vec![ASR_WORKER_NAME]
    } else {
        Vec::new()
    };
    let ok = effective_native
        && worker.is_some()
        && engine_launched
        && transcribe_probe.as_deref() == Some("not_loaded_no_model")
        && !names_hex
        && hex_dirs_absent;
    println!(
        "{}",
        serde_json::json!({
            "ok": ok,
            "stored_recorder_choice": stored,
            "effective_recorder": "native",
            "backend_kind": "native",
            "recorder_ready": recorder_ready,
            "availability": availability,
            "availability_names_hex": names_hex,
            "worker_present": worker.is_some(),
            "worker_name": ASR_WORKER_NAME,
            "engine_launched": engine_launched,
            "engine_backends": engine_backends,
            "engine_transcribe_probe": transcribe_probe,
            "engine_probe_error": probe_error,
            "spawned_processes": spawned,
            "hex_models_dirs": hex_dirs
                .iter()
                .map(|dir| serde_json::json!({
                    "path": dir.to_string_lossy(),
                    "exists": dir.exists(),
                }))
                .collect::<Vec<_>>(),
            "hex_dirs_absent": hex_dirs_absent,
            "hex_process_started": false,
        })
    );
    i32::from(!ok)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering as TestOrdering};

    #[derive(Default)]
    struct ProbeBackend {
        starts: AtomicUsize,
        stops: AtomicUsize,
        pauses: AtomicUsize,
        resumes: AtomicUsize,
        status: std::sync::Mutex<Option<sidenote_recorder::RecorderStatus>>,
        paused: AtomicBool,
        gate: std::sync::Mutex<Option<HandoffGate>>,
        start_control:
            std::sync::Mutex<Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>>,
    }

    impl RecorderBackend for ProbeBackend {
        fn kind(&self) -> BackendKind {
            BackendKind::Native
        }

        fn availability(&self) -> Availability {
            Availability::NeedsSetup("probe setup".to_owned())
        }

        fn start(
            &self,
            _request: &StartRequest,
        ) -> Result<sidenote_recorder::RecordingId, RecorderError> {
            self.starts.fetch_add(1, TestOrdering::SeqCst);
            let gate = self.gate.lock().unwrap_or_else(|error| error.into_inner());
            if let Some(gate) = &*gate {
                assert!(
                    gate.handoff_guard(|| false).is_none(),
                    "inner start ran without the handoff gate held"
                );
            }
            let control = self
                .start_control
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if let Some((entered, release)) = &*control {
                entered.send(()).unwrap();
                release.recv().unwrap();
            }
            Ok(sidenote_recorder::RecordingId::new("100-1").unwrap())
        }

        fn stop(
            &self,
            id: &sidenote_recorder::RecordingId,
        ) -> Result<sidenote_recorder::StopReport, RecorderError> {
            self.stops.fetch_add(1, TestOrdering::SeqCst);
            Ok(sidenote_recorder::StopReport {
                id: id.clone(),
                duration_ms: Some(5),
                capture_interrupted: false,
                capture_unclosed: false,
                no_speech: true,
            })
        }

        fn pause(&self, _id: &sidenote_recorder::RecordingId) -> Result<(), RecorderError> {
            self.pauses.fetch_add(1, TestOrdering::SeqCst);
            Ok(())
        }

        fn resume(&self, _id: &sidenote_recorder::RecordingId) -> Result<(), RecorderError> {
            self.resumes.fetch_add(1, TestOrdering::SeqCst);
            Ok(())
        }

        fn is_paused(&self, _id: &sidenote_recorder::RecordingId) -> bool {
            self.paused.load(TestOrdering::SeqCst)
        }

        fn status(&self) -> Result<sidenote_recorder::RecorderStatus, RecorderError> {
            let status = self
                .status
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            Ok(status
                .clone()
                .unwrap_or(sidenote_recorder::RecorderStatus::Idle))
        }

        fn levels(&self) -> Result<Option<sidenote_recorder::Levels>, RecorderError> {
            Ok(Some(sidenote_recorder::Levels {
                microphone: 0.25,
                system: 0.5,
            }))
        }

        fn warning(&self) -> Option<sidenote_recorder::warning::TrackWarning> {
            Some(sidenote_recorder::warning::TrackWarning::DigitalSilence)
        }
    }

    fn gated_probe() -> (Arc<ProbeBackend>, HandoffRecorder, HandoffGate) {
        let probe = Arc::new(ProbeBackend::default());
        let gate = HandoffGate::new();
        *probe.gate.lock().unwrap_or_else(|error| error.into_inner()) = Some(gate.clone());
        let inner: Arc<dyn RecorderBackend> = probe.clone();
        let backend = HandoffRecorder::new(inner, gate.clone());
        (probe, backend, gate)
    }

    #[test]
    fn committed_handoff_refuses_start_and_resume_without_calling_inner() {
        let (probe, backend, gate) = gated_probe();
        let id = sidenote_recorder::RecordingId::new("100-1").unwrap();
        let _guard = gate.handoff_guard(|| false).unwrap();

        let start = backend.start(&StartRequest::default()).unwrap_err();
        assert!(
            matches!(start, RecorderError::Unavailable(message) if message == UPDATE_HANDOFF_REFUSAL)
        );
        let resume = backend.resume(&id).unwrap_err();
        assert!(
            matches!(resume, RecorderError::Unavailable(message) if message == UPDATE_HANDOFF_REFUSAL)
        );
        assert_eq!(probe.starts.load(TestOrdering::SeqCst), 0);
        assert_eq!(probe.resumes.load(TestOrdering::SeqCst), 0);
    }

    #[test]
    fn dropped_handoff_guard_lets_start_through() {
        let (probe, backend, gate) = gated_probe();
        drop(gate.handoff_guard(|| false).unwrap());

        assert!(backend.start(&StartRequest::default()).is_ok());
        assert_eq!(probe.starts.load(TestOrdering::SeqCst), 1);
    }

    #[test]
    fn handoff_guard_refuses_capture_and_start_lock_but_admits_idle_or_paused() {
        let gate = HandoffGate::new();
        let probe = ProbeBackend::default();
        let id = sidenote_recorder::RecordingId::new("100-1").unwrap();
        *probe
            .status
            .lock()
            .unwrap_or_else(|error| error.into_inner()) =
            Some(sidenote_recorder::RecorderStatus::Recording {
                id,
                started_at_ms: 100,
            });
        assert!(
            gate.handoff_guard(|| recorder_backend_capturing(&probe))
                .is_none()
        );

        probe.paused.store(true, TestOrdering::SeqCst);
        drop(
            gate.handoff_guard(|| recorder_backend_capturing(&probe))
                .unwrap(),
        );
        *probe
            .status
            .lock()
            .unwrap_or_else(|error| error.into_inner()) =
            Some(sidenote_recorder::RecorderStatus::Idle);
        probe.paused.store(false, TestOrdering::SeqCst);
        drop(
            gate.handoff_guard(|| recorder_backend_capturing(&probe))
                .unwrap(),
        );

        let start_in_progress = gate.recording_permit().unwrap();
        assert!(
            gate.handoff_guard(|| panic!("the gate is already held"))
                .is_none()
        );
        drop(start_in_progress);

        assert!(
            gate.handoff_guard(|| recorder_backend_capturing(&probe))
                .is_some()
        );
    }

    #[test]
    fn handoff_is_refused_while_inner_start_is_running() {
        let (probe, backend, gate) = gated_probe();
        let (entered_send, entered_receive) = std::sync::mpsc::channel();
        let (release_send, release_receive) = std::sync::mpsc::channel();
        *probe
            .start_control
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some((entered_send, release_receive));
        let starting = std::thread::spawn(move || backend.start(&StartRequest::default()));
        entered_receive
            .recv_timeout(Duration::from_secs(5))
            .unwrap();

        let refused = gate.handoff_guard(|| false).is_none();
        let _ = release_send.send(());
        assert!(refused);
        assert!(starting.join().unwrap().is_ok());
    }

    #[test]
    fn kept_handoff_guard_keeps_refusing_recording() {
        let gate = HandoffGate::new();
        gate.handoff_guard(|| false).unwrap().keep();

        assert!(gate.handoff_guard(|| false).is_none());
        assert!(matches!(
            gate.recording_permit(),
            Err(RecorderError::Unavailable(_))
        ));
    }

    #[test]
    fn handoff_wrapper_forwards_every_backend_method() {
        let (probe, backend, _gate) = gated_probe();
        let id = sidenote_recorder::RecordingId::new("100-1").unwrap();

        assert_eq!(backend.kind(), BackendKind::Native);
        assert_eq!(
            backend.availability(),
            Availability::NeedsSetup("probe setup".to_owned())
        );
        assert_eq!(backend.start(&StartRequest::default()).unwrap(), id);
        backend.pause(&id).unwrap();
        backend.resume(&id).unwrap();
        probe.paused.store(true, TestOrdering::SeqCst);
        assert!(backend.is_paused(&id));
        assert_eq!(
            backend.status().unwrap(),
            sidenote_recorder::RecorderStatus::Idle
        );
        assert_eq!(
            backend.levels().unwrap(),
            Some(sidenote_recorder::Levels {
                microphone: 0.25,
                system: 0.5,
            })
        );
        assert_eq!(
            backend.warning(),
            Some(sidenote_recorder::warning::TrackWarning::DigitalSilence)
        );
        let stop = backend.stop(&id).unwrap();
        assert_eq!(stop.id, id);
        assert_eq!(stop.duration_ms, Some(5));
        assert!(stop.no_speech);
        assert_eq!(probe.starts.load(TestOrdering::SeqCst), 1);
        assert_eq!(probe.stops.load(TestOrdering::SeqCst), 1);
        assert_eq!(probe.pauses.load(TestOrdering::SeqCst), 1);
        assert_eq!(probe.resumes.load(TestOrdering::SeqCst), 1);
    }

    #[test]
    fn the_built_in_backend_is_built_without_starting_it() {
        let backend = native_backend_with_dir(PathBuf::from("unused-meetings"));
        assert_eq!(backend.kind(), BackendKind::Native);
    }

    #[test]
    fn a_speaker_pass_needs_the_setting_and_an_undamaged_model() {
        use crate::core::model_catalog::VOICE_MODEL;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let worker = || Some(root.join("no-worker"));
        let save = |on: bool, models: &Path| {
            let config = serde_json::json!({
                "version": 1, "features": {}, "label_speakers": on,
                "pipeline": {"model_state_dir": models},
            });
            std::fs::write(root.join("config.json"), config.to_string()).unwrap();
        };
        let set = |on| save(on, Path::new(""));
        set(true);
        assert!(speaker_pass(root, worker()).is_none());

        let file = &VOICE_MODEL.files[0];
        let dir = root.join("models").join(VOICE_MODEL.id);
        std::fs::create_dir_all(&dir).unwrap();
        let model = std::fs::File::create(dir.join(file.name)).unwrap();
        model.set_len(file.bytes).unwrap();
        drop(model);
        let receipt = serde_json::to_vec(&[(file.name, file.sha256, file.bytes)]).unwrap();
        std::fs::write(dir.join("installed.json"), receipt).unwrap();
        set(false);
        assert!(speaker_pass(root, worker()).is_none());
        set(true);
        assert!(speaker_pass(root, None).is_none());
        let pass = speaker_pass(root, worker()).unwrap();
        assert_eq!(
            pass(&root.join("system.wav"), &[], 0, &AtomicBool::new(false)),
            Err(NoVoices::NotRun(SpeakersNotRun::Model))
        );

        let configured = root.join("configured");
        save(true, &configured);
        assert!(speaker_pass(root, worker()).is_none());
        std::fs::create_dir(&configured).unwrap();
        std::fs::rename(root.join("models"), configured.join("models")).unwrap();
        assert!(speaker_pass(root, worker()).is_some());
        set(true);
        assert!(speaker_pass(root, worker()).is_none());
    }

    #[test]
    fn missing_pieces_name_each_gap() {
        let all = missing_pieces(None, None, false);
        assert_eq!(all.len(), 3);
        assert!(all[0].contains(ASR_WORKER_NAME), "{}", all[0]);
        assert!(all[1].contains("GGUF"), "{}", all[1]);
        if cfg!(target_os = "linux") {
            assert!(all[2].contains("pw-record"), "{}", all[2]);
        } else {
            assert!(all[2].contains("Windows"), "{}", all[2]);
        }
        let none = missing_pieces(
            Some(&PathBuf::from("sidenote-asr.exe")),
            Some(&PathBuf::from("model.gguf")),
            true,
        );
        assert!(none.is_empty());
    }

    #[test]
    fn gguf_selection_skips_unusable_entries() {
        let entries = vec![
            ("onnx-only".to_owned(), false, None),
            ("parakeet-missing".to_owned(), true, None),
            (
                "whisper-model".to_owned(),
                true,
                Some(vec![
                    PathBuf::from("notes.txt"),
                    PathBuf::from("model.gguf"),
                ]),
            ),
        ];
        let (path, kind) = select_gguf_model(entries).unwrap();
        assert_eq!(path, PathBuf::from("model.gguf"));
        assert_eq!(kind, ModelKind::Whisper);
        let entries = vec![
            (
                "parakeet-model".to_owned(),
                true,
                Some(vec![PathBuf::from("a.onnx")]),
            ),
            (
                "parakeet-model".to_owned(),
                true,
                Some(vec![PathBuf::from("b.gguf")]),
            ),
        ];
        let (path, kind) = select_gguf_model(entries).unwrap();
        assert_eq!(path, PathBuf::from("b.gguf"));
        assert_eq!(kind, ModelKind::Parakeet);
    }

    #[test]
    fn catalog_gguf_entries_match_the_ported_hex_artifacts() {
        use sidenote_recorder::models::{ModelRuntime, TranscriptionModelId};
        let pinned = [
            ("parakeet_v2", TranscriptionModelId::ParakeetV2),
            ("parakeet_v3", TranscriptionModelId::ParakeetV3),
            (
                "whisper_large_v3_turbo",
                TranscriptionModelId::WhisperLargeV3Turbo,
            ),
            (
                "whisper_hindi2hinglish_swift",
                TranscriptionModelId::WhisperHindi2HinglishSwift,
            ),
        ];
        for (id, model_id) in pinned {
            let model = crate::core::model_catalog::model(id).unwrap();
            assert_eq!(
                model.runtime,
                crate::core::model_catalog::Runtime::TranscribeCpp,
                "{id}"
            );
            let definition = sidenote_recorder::models::definition(model_id);
            let ModelRuntime::Gguf(artifact) = definition.runtime else {
                panic!("{id} is not a GGUF catalog model in Hex's list");
            };
            assert_eq!(model.files.len(), 1, "{id}");
            let file = &model.files[0];
            assert_eq!(file.name, artifact.filename, "{id}");
            assert_eq!(file.sha256, artifact.sha256, "{id}");
            assert_eq!(file.bytes, artifact.bytes, "{id}");
            assert_eq!(file.url, artifact.download_url(), "{id}");
        }
        let (path, kind) = select_gguf_model(vec![(
            "whisper_hindi2hinglish_swift".to_owned(),
            true,
            Some(vec![PathBuf::from("ggml-hinglish-swift-q5_1.bin")]),
        )])
        .unwrap();
        assert!(path.ends_with("ggml-hinglish-swift-q5_1.bin"));
        assert_eq!(kind, ModelKind::Whisper);
    }

    #[test]
    fn expected_hex_ggufs_exclude_the_vad_model() {
        assert!(
            !expected_hex_ggufs()
                .iter()
                .any(|(id, _)| *id == "silero-vad"),
            "the VAD model was expected as a Hex speech GGUF"
        );
    }

    #[test]
    fn vad_only_install_is_not_selected_as_the_speech_model() {
        let root = tempfile::tempdir().unwrap();
        let store = crate::core::model_catalog::ModelStore::new(root.path().to_owned());
        let model = crate::core::model_catalog::model("silero-vad").unwrap();
        let file = &model.files[0];
        let dir = root.path().join("models").join("silero-vad");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(file.name), vec![0u8; file.bytes as usize]).unwrap();
        let expected: Vec<_> = model
            .files
            .iter()
            .map(|f| (f.name, f.sha256, f.bytes))
            .collect();
        std::fs::write(
            dir.join("installed.json"),
            serde_json::to_vec(&expected).unwrap(),
        )
        .unwrap();
        assert!(
            store.installed_paths("silero-vad").unwrap().is_some(),
            "the temp VAD install was not recognised as installed"
        );
        assert!(
            own_gguf_model(&store)
                .is_none_or(|(path, _)| path.file_name().is_some_and(|name| name != file.name)),
            "the VAD file was selected as the speech model"
        );

        let speech = crate::core::model_catalog::model("parakeet_v2").unwrap();
        let dir = root.path().join("models").join(speech.id);
        std::fs::create_dir_all(&dir).unwrap();
        let receipt: Vec<_> = speech
            .files
            .iter()
            .map(|f| {
                std::fs::File::create(dir.join(f.name))
                    .unwrap()
                    .set_len(f.bytes)
                    .unwrap();
                (f.name, f.sha256, f.bytes)
            })
            .collect();
        std::fs::write(
            dir.join("installed.json"),
            serde_json::to_vec(&receipt).unwrap(),
        )
        .unwrap();
        assert_eq!(
            own_gguf_model(&store),
            Some((dir.join(speech.files[0].name), ModelKind::Parakeet))
        );
    }

    #[test]
    fn own_store_model_wins_over_a_hex_shared_model() {
        let own = Some((PathBuf::from("own/model.gguf"), ModelKind::Parakeet));
        let hex = Some((PathBuf::from("hex/model.gguf"), ModelKind::Whisper));
        assert_eq!(resolve_gguf_model(own.clone(), hex.clone()), own);
        assert_eq!(resolve_gguf_model(None, hex.clone()), hex);
        assert_eq!(resolve_gguf_model(None, None), None);
    }

    #[test]
    fn stored_choice_reads_old_and_new_preference_values() {
        assert_eq!(
            stored_recorder_choice(br#"{"recorder_choice":"hex"}"#).as_deref(),
            Some("hex")
        );
        assert_eq!(
            stored_recorder_choice(br#"{"recorder_choice":"Hex"}"#).as_deref(),
            Some("Hex")
        );
        assert_eq!(
            stored_recorder_choice(br#"{"recorder_choice":"native"}"#).as_deref(),
            Some("native")
        );
        assert_eq!(stored_recorder_choice(b"{}"), None);
        assert_eq!(stored_recorder_choice(b"not json"), None);
    }

    #[test]
    fn availability_hex_check_catches_any_case() {
        assert!(availability_names_hex("Built-in recorder needs Hex"));
        assert!(availability_names_hex("needs HEX"));
        assert!(!availability_names_hex(
            "Built-in recorder is unavailable: missing a downloaded GGUF speech model."
        ));
        assert!(!availability_names_hex("ready"));
    }

    #[test]
    fn the_worker_factory_reports_and_logs_what_is_missing() {
        let path = crate::core::log_path();
        let before = std::fs::read_to_string(&path).unwrap_or_default().len();
        match worker_transcriber() {
            Err(RecorderError::Unavailable(message)) => {
                assert!(message.contains("built-in recorder needs"), "{message}");
            }
            Err(other) => panic!("expected Unavailable, got {other:?}"),
            Ok(_) => panic!("worker spawned without a resolved GGUF model"),
        }
        let log = std::fs::read_to_string(&path).unwrap();
        let added = log.get(before..).unwrap_or(&log);
        assert!(
            added.contains("built-in recorder transcription engine failed to start: recorder unavailable: built-in recorder needs"),
            "{added}"
        );
    }

    #[test]
    fn stderr_tail_reading_keeps_only_the_end() {
        let mut input = vec![b'a'; 10];
        input.extend_from_slice(b"tail");
        assert_eq!(read_bounded_tail(input.as_slice(), 4), b"tail");
    }

    #[test]
    fn recorder_backend_capturing_treats_paused_and_idle_as_not_capturing() {
        struct Probe {
            status: Option<sidenote_recorder::RecorderStatus>,
            paused: bool,
        }

        impl RecorderBackend for Probe {
            fn kind(&self) -> BackendKind {
                BackendKind::Native
            }

            fn availability(&self) -> Availability {
                Availability::Ready
            }

            fn start(
                &self,
                _request: &StartRequest,
            ) -> Result<sidenote_recorder::RecordingId, RecorderError> {
                Err(RecorderError::NotRecording)
            }

            fn stop(
                &self,
                _id: &sidenote_recorder::RecordingId,
            ) -> Result<sidenote_recorder::StopReport, RecorderError> {
                Err(RecorderError::NotRecording)
            }

            fn is_paused(&self, _id: &sidenote_recorder::RecordingId) -> bool {
                self.paused
            }

            fn status(&self) -> Result<sidenote_recorder::RecorderStatus, RecorderError> {
                self.status.clone().ok_or(RecorderError::NotRecording)
            }

            fn levels(&self) -> Result<Option<sidenote_recorder::Levels>, RecorderError> {
                Ok(None)
            }
        }

        let id = sidenote_recorder::RecordingId::new("100-1").unwrap();
        let recording = |paused| Probe {
            status: Some(sidenote_recorder::RecorderStatus::Recording {
                id: id.clone(),
                started_at_ms: 100,
            }),
            paused,
        };
        assert!(!recorder_backend_capturing(&Probe {
            status: Some(sidenote_recorder::RecorderStatus::Idle),
            paused: false,
        }));
        assert!(recorder_backend_capturing(&recording(false)));
        assert!(!recorder_backend_capturing(&recording(true)));
        assert!(recorder_backend_capturing(&Probe {
            status: Some(sidenote_recorder::RecorderStatus::Starting(id.clone())),
            paused: false,
        }));
        assert!(recorder_backend_capturing(&Probe {
            status: Some(sidenote_recorder::RecorderStatus::Finishing(id)),
            paused: false,
        }));
        assert!(recorder_backend_capturing(&Probe {
            status: None,
            paused: false,
        }));
    }

    #[cfg(unix)]
    #[test]
    fn probe_reports_exit_status_and_stderr_tail_when_worker_exits() {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().unwrap();
        let worker = root.path().join("fake-worker");
        let mut hello = Vec::new();
        sidenote_recorder::protocol::write_frame(
            &mut hello,
            &Request::Hello {
                version: sidenote_recorder::protocol::PROTOCOL_VERSION,
            },
            &[],
        )
        .unwrap();
        let script = format!(
            "#!/bin/sh\nhead -c {} >/dev/null 2>/dev/null\necho probe-worker-fatal-line >&2\nexit 42\n",
            hello.len()
        );
        std::fs::write(&worker, script).unwrap();
        let mut permissions = worker.metadata().unwrap().permissions();
        permissions.set_mode(0o700);
        std::fs::set_permissions(&worker, permissions).unwrap();
        let error = probe_worker(&worker).unwrap_err();
        assert!(error.contains("worker exited before answering"), "{error}");
        assert!(error.contains("exit status: 42"), "{error}");
        assert!(error.contains("code 42"), "{error}");
        assert!(error.contains("0x0000002a"), "{error}");
        assert!(error.contains("probe-worker-fatal-line"), "{error}");
    }
}
