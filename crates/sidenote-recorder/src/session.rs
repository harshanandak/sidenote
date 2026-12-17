//! The native recorder: [`crate::RecorderBackend`] over capture sources, track
//! writers, segmentation, transcription, and the meeting folder.
//!
//! Adapted from Hex `src/meeting/capture.rs` 1-523 (MIT) and
//! `src/meeting.rs` 427-954 (MIT); see ADR 0011. Hex-only concerns (app
//! settings, chapters, notes, tray, dictation) are dropped. Capture is polled
//! on one thread that writes both tracks and cuts chunks for a transcription
//! worker over a bounded queue; a source failure keeps the other source
//! recording, and the folder finishes `interrupted` with the audio captured,
//! or `failed` when nothing was captured.

use std::{
    any::Any,
    collections::VecDeque,
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use crate::ASR_SAMPLE_RATE;
use crate::Source;
use crate::asr_client::LOAD_TIMEOUT;
use crate::backend::{
    Availability, BackendKind, Levels, RecorderBackend, RecorderError, RecorderStatus, RecordingId,
    StartRequest, StopReport,
};
use crate::capture::{AudioSource, Packet, SourceEvent};
use crate::chunk_level::{self, TrackLevel};
use crate::dsp::{LevelMeter, Resampler};
use crate::echo::EchoEnvelope;
use crate::folder::{
    MeetingFolder, MeetingManifest, MeetingStatus, SCHEMA_VERSION, TrackManifest, TranscriptEntry,
    coalesce_transcript, new_recording_id,
};
use crate::segment::{FRAME_SAMPLES, PauseSegmenter, SpeechFrames};
use crate::track::TrackWriter;
use crate::transcriber::{Chunk, LanguageHint, TranscribeError, Transcriber};
use crate::warning::{TrackWarning, TrackWarnings};

pub mod retranscribe;

/// Chunks queued for the transcription worker before capture waits.
const CHUNK_QUEUE_CAPACITY: usize = 32;
/// Chunk audio the transcription backlog keeps in memory before it spools to
/// disk (about four minutes of two-track audio).
const BACKLOG_MEMORY_BYTES: usize = 32 * 1024 * 1024;
/// Capture poll timeout per source.
const POLL_INTERVAL: Duration = Duration::from_millis(10);
/// How long a queued chunk waits before the capture thread re-checks the
/// stop flag, so a hung transcription worker cannot deadlock `stop`.
const SEND_POLL_INTERVAL: Duration = Duration::from_millis(10);
/// Default bound on joining the capture and transcription workers at stop.
const DEFAULT_JOIN_TIMEOUT: Duration = Duration::from_secs(5);
/// Consecutive chunk failures after which rolling transcription stops for
/// that track only (Hex `MAX_CONSECUTIVE_CHUNK_FAILURES`, #3662). Isolated
/// failures before the breaker trips are skipped with a warning.
const MAX_CONSECUTIVE_CHUNK_FAILURES: usize = 5;

/// The capture sources for one recording: the microphone track and, when
/// system audio was requested and opened, the system track.
pub struct SourcePair {
    /// The microphone source, when the meeting records the local user.
    pub microphone: Option<Box<dyn AudioSource>>,
    /// The system-output source, when the meeting records remote audio.
    pub system: Option<Box<dyn AudioSource>>,
}

/// Builds the transcriber for one recording. The factory runs on a loader
/// thread owned by the recording's transcription worker, so a slow model load
/// never blocks capture or the caller of [`RecorderBackend::start`].
pub type TranscriberFactory =
    Box<dyn FnMut() -> Result<Box<dyn Transcriber>, RecorderError> + Send>;

/// Opens the capture sources for one recording on the shared capture clock.
pub type SourceFactory =
    Box<dyn FnMut(&StartRequest, Instant) -> Result<SourcePair, RecorderError> + Send>;

/// Reads the shared capture clock in microseconds, the clock sources stamp
/// [`Packet::arrival_us`](crate::capture::Packet) on.
pub type CaptureClock = Arc<dyn Fn() -> u64 + Send + Sync>;

/// Paused time on the capture clock, shared with the capture thread so the
/// tracks leave paused spans out instead of padding them as device gaps.
#[derive(Default)]
struct PauseClock {
    /// When the current pause began.
    started_us: AtomicU64,
    /// Paused time of every finished pause.
    total_us: AtomicU64,
}

/// Live levels shared between the capture thread and [`RecorderBackend::levels`].
#[derive(Default)]
struct LevelShared {
    microphone: AtomicU32,
    system: AtomicU32,
    warnings: TrackWarnings,
}

impl LevelShared {
    fn store(&self, source: Source, level: f32) {
        let bits = level.to_bits();
        match source {
            Source::Microphone => self.microphone.store(bits, Ordering::Relaxed),
            Source::System => self.system.store(bits, Ordering::Relaxed),
        }
    }

    fn levels(&self) -> Levels {
        Levels {
            microphone: f32::from_bits(self.microphone.load(Ordering::Relaxed)),
            system: f32::from_bits(self.system.load(Ordering::Relaxed)),
        }
    }
}

/// One chunk queued for the transcription worker.
struct ChunkJob {
    source: Source,
    start_ms: u64,
    end_ms: u64,
    samples: Vec<f32>,
}

/// A chunk waiting behind the in-memory backlog. Its audio is in the spool
/// file, or `audio` says why it could not be written.
struct SpooledChunk {
    source: Source,
    start_ms: u64,
    end_ms: u64,
    audio: Result<SpoolSpan, String>,
}

/// Where one chunk's little-endian `f32` samples sit in the spool file.
struct SpoolSpan {
    offset: u64,
    bytes: usize,
}

/// A chunk whose audio never reached the transcriber.
struct LostChunk {
    source: Source,
    error: String,
}

/// The transcription FIFO. The oldest chunks stay in memory up to `limit`
/// bytes; everything newer waits in a spool file in the meeting folder, so a
/// transcriber slower than capture costs disk instead of memory.
struct ChunkBacklog {
    memory: VecDeque<ChunkJob>,
    memory_bytes: usize,
    limit: usize,
    spooled: VecDeque<SpooledChunk>,
    folder: PathBuf,
    file: Option<File>,
    file_end: u64,
}

impl ChunkBacklog {
    fn new(folder: &Path, limit: usize) -> Self {
        Self {
            memory: VecDeque::new(),
            memory_bytes: 0,
            limit,
            spooled: VecDeque::new(),
            folder: folder.to_path_buf(),
            file: None,
            file_end: 0,
        }
    }

    fn len(&self) -> usize {
        self.memory.len() + self.spooled.len()
    }

    /// The memory one chunk's audio holds, including unused capacity.
    fn resident_bytes(job: &ChunkJob) -> usize {
        job.samples.capacity() * size_of::<f32>()
    }

    /// Queues `job` last. Once anything is spooled, later chunks follow it to
    /// disk so the order holds.
    fn push_back(&mut self, job: ChunkJob) {
        let bytes = Self::resident_bytes(&job);
        if self.spooled.is_empty() && self.memory_bytes + bytes <= self.limit {
            self.memory_bytes += bytes;
            self.memory.push_back(job);
            return;
        }
        let audio = self
            .spool(&job.samples)
            .map_err(|error| format!("could not spool audio: {error}"));
        self.spooled.push_back(SpooledChunk {
            source: job.source,
            start_ms: job.start_ms,
            end_ms: job.end_ms,
            audio,
        });
    }

    fn pop_front(&mut self) -> Option<Result<ChunkJob, LostChunk>> {
        if let Some(job) = self.memory.pop_front() {
            self.memory_bytes -= Self::resident_bytes(&job);
            return Some(Ok(job));
        }
        let chunk = self.spooled.pop_front()?;
        let samples = chunk.audio.and_then(|span| {
            self.unspool(&span)
                .map_err(|error| format!("could not read spooled audio: {error}"))
        });
        if self.spooled.is_empty() {
            self.file_end = 0;
            if let Some(file) = &self.file {
                let _ = file.set_len(0);
            }
        }
        Some(match samples {
            Ok(samples) => Ok(ChunkJob {
                source: chunk.source,
                start_ms: chunk.start_ms,
                end_ms: chunk.end_ms,
                samples,
            }),
            Err(error) => Err(LostChunk {
                source: chunk.source,
                error,
            }),
        })
    }

    /// Appends `samples`. `file_end` moves only after a full write, so the
    /// next chunk overwrites a torn one.
    fn spool(&mut self, samples: &[f32]) -> io::Result<SpoolSpan> {
        if self.file.is_none() {
            self.file = Some(open_spool(&self.folder)?);
        }
        let file = self.file.as_mut().expect("the spool was just opened");
        let data: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        file.seek(SeekFrom::Start(self.file_end))?;
        file.write_all(&data)?;
        let span = SpoolSpan {
            offset: self.file_end,
            bytes: data.len(),
        };
        self.file_end += data.len() as u64;
        Ok(span)
    }

    fn unspool(&mut self, span: &SpoolSpan) -> io::Result<Vec<f32>> {
        let file = self.file.as_mut().ok_or(io::ErrorKind::NotFound)?;
        let mut data = vec![0_u8; span.bytes];
        file.seek(SeekFrom::Start(span.offset))?;
        file.read_exact(&mut data)?;
        Ok(data
            .as_chunks::<4>()
            .0
            .iter()
            .map(|bytes| f32::from_le_bytes(*bytes))
            .collect())
    }
}

/// Opens the spool so the system removes it when the handle closes, even if
/// the recorder crashes.
fn open_spool(folder: &Path) -> io::Result<File> {
    let path = folder.join("transcription-backlog.tmp");
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
        options.custom_flags(FILE_FLAG_DELETE_ON_CLOSE);
    }
    let file = options.open(&path)?;
    if cfg!(not(windows)) {
        fs::remove_file(&path)?;
    }
    Ok(file)
}

/// What the capture thread hands back when it ends.
struct CaptureOutcome {
    system: TrackManifest,
    microphone: TrackManifest,
    error: Option<String>,
    dropped_chunks: u64,
    envelope: EchoEnvelope,
}

impl CaptureOutcome {
    /// The outcome reported when the capture thread panicked or timed out.
    fn panicked(message: &str) -> Self {
        Self {
            system: TrackManifest {
                file: "system.wav".to_owned(),
                ..TrackManifest::default()
            },
            microphone: TrackManifest {
                file: "microphone.wav".to_owned(),
                ..TrackManifest::default()
            },
            error: Some(message.to_owned()),
            dropped_chunks: 0,
            envelope: EchoEnvelope::default(),
        }
    }
}

/// What the transcription worker hands back when it ends.
struct TranscriptionOutcome {
    entries: Vec<TranscriptEntry>,
    first_error: Option<String>,
    /// Set only when transcription as a whole failed: a fatal engine
    /// failure, or every speech chunk failing. Isolated chunk failures
    /// land in `warnings` instead and never fail the meeting.
    dropped_error: Option<String>,
    /// Non-fatal per-track warnings (skipped or salvaged chunks), carried
    /// into the manifest so a salvaged or partial transcript is never
    /// presented as clean. Adapted from Hex's manifest `warnings` (#3662).
    warnings: Vec<String>,
}

/// The outcome of one finishing attempt, shared with concurrent `stop`
/// callers so they wait for it instead of returning early.
struct FinishingShared {
    outcome: Mutex<Option<Result<StopReport, String>>>,
    ready: Condvar,
}

impl FinishingShared {
    fn new() -> Self {
        Self {
            outcome: Mutex::new(None),
            ready: Condvar::new(),
        }
    }

    fn complete(&self, outcome: &Result<StopReport, RecorderError>) {
        let stored = match outcome {
            Ok(report) => Ok(report.clone()),
            Err(error) => Err(error.to_string()),
        };
        *lock(&self.outcome) = Some(stored);
        self.ready.notify_all();
    }

    fn wait(&self) -> Result<StopReport, RecorderError> {
        let mut guard = lock(&self.outcome);
        loop {
            if let Some(outcome) = &*guard {
                return match outcome {
                    Ok(report) => Ok(report.clone()),
                    Err(message) => Err(RecorderError::Other(message.clone())),
                };
            }
            guard = self
                .ready
                .wait(guard)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }
}

/// Transcription startup progress shared by the transcription worker and
/// `finish`. The worker continuously owns and drains `jobs`; these fields only
/// tell stop when loading finished and whether the startup backlog is making
/// progress.
struct TranscriptionProgress {
    state: Mutex<TranscriptionProgressState>,
    changed: Condvar,
    /// Chunks taken up so far, whatever became of them.
    chunks_taken: AtomicUsize,
}

struct TranscriptionProgressState {
    factory_started_at: Instant,
    factory_finished: bool,
    backlog_total: usize,
    backlog_completed: usize,
    backlog_progress_at: Option<Instant>,
    worker_ended: bool,
}

impl TranscriptionProgress {
    fn new() -> Self {
        Self {
            state: Mutex::new(TranscriptionProgressState {
                factory_started_at: Instant::now(),
                factory_finished: false,
                backlog_total: 0,
                backlog_completed: 0,
                backlog_progress_at: None,
                worker_ended: false,
            }),
            changed: Condvar::new(),
            chunks_taken: AtomicUsize::new(0),
        }
    }

    fn note_factory_started(&self) {
        let mut state = lock(&self.state);
        state.factory_started_at = Instant::now();
        drop(state);
        self.changed.notify_all();
    }

    fn note_factory_done(&self, backlog_total: usize) {
        let mut state = lock(&self.state);
        state.factory_finished = true;
        state.backlog_total = backlog_total;
        if backlog_total > 0 {
            state.backlog_progress_at = Some(Instant::now());
        }
        drop(state);
        self.changed.notify_all();
    }

    fn note_backlog_completed(&self) {
        let mut state = lock(&self.state);
        state.backlog_completed += 1;
        state.backlog_progress_at = Some(Instant::now());
        drop(state);
        self.changed.notify_all();
    }

    fn note_worker_ended(&self) {
        let mut state = lock(&self.state);
        state.worker_ended = true;
        drop(state);
        self.changed.notify_all();
    }

    fn finish_guard(self: &Arc<Self>) -> TranscriptionProgressGuard {
        TranscriptionProgressGuard {
            progress: Arc::clone(self),
        }
    }

    /// Waits for factory completion, bounded by the existing worker Load
    /// timeout, then waits for the startup backlog to drain. The backlog
    /// inactivity clock is the worker's own completion timestamp: it starts
    /// when draining starts after the load and resets whenever a chunk
    /// finishes. The result is false when either bound is consumed, so the
    /// caller does not wait the same bound again.
    fn wait_for_startup(&self, load_timeout: Duration, inactivity_timeout: Duration) -> bool {
        let mut guard = lock(&self.state);
        loop {
            if guard.factory_finished || guard.worker_ended {
                break;
            }
            let elapsed = guard.factory_started_at.elapsed();
            if elapsed >= load_timeout {
                return false;
            }
            let remaining = load_timeout - elapsed;
            let (next, _) = self
                .changed
                .wait_timeout(guard, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard = next;
        }
        loop {
            if guard.worker_ended || guard.backlog_completed >= guard.backlog_total {
                return true;
            }
            let progress_at = guard.backlog_progress_at.unwrap_or_else(Instant::now);
            let inactive = progress_at.elapsed();
            if inactive >= inactivity_timeout {
                return false;
            }
            let remaining = inactivity_timeout - inactive;
            let (next, _) = self
                .changed
                .wait_timeout(guard, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard = next;
        }
    }
}

/// Marks transcription ended even when the worker thread unwinds.
struct TranscriptionProgressGuard {
    progress: Arc<TranscriptionProgress>,
}

impl Drop for TranscriptionProgressGuard {
    fn drop(&mut self) {
        self.progress.note_worker_ended();
    }
}

/// Marks one startup-backlog chunk as attempted when its loop iteration
/// finishes, including every early-continue path.
struct BacklogJobProgress<'a> {
    progress: &'a TranscriptionProgress,
}

impl Drop for BacklogJobProgress<'_> {
    fn drop(&mut self) {
        self.progress.note_backlog_completed();
    }
}

/// The resolved inputs of a finish, kept so a failed finalization can be
/// retried by a repeated `stop` call.
struct PendingFinish {
    id: RecordingId,
    folder: Arc<MeetingFolder>,
    levels: Arc<LevelShared>,
    base: MeetingManifest,
    coalesced: Vec<TranscriptEntry>,
    capture_error: Option<String>,
    transcription_error: Option<String>,
    has_audio: bool,
    interrupted_by_drop: bool,
    transcribing_write_error: Option<String>,
    duration_ms: u64,
    /// Nobody spoke, and no transcription trouble could be hiding speech.
    no_speech: bool,
}

/// Why one finishing attempt did not succeed.
struct FinishFailure {
    pending: Box<PendingFinish>,
    error: RecorderError,
    retryable: bool,
}

/// The outcome of one in-flight start, shared with `stop` callers that
/// arrive while the recorder is `Starting` so they wait for startup to
/// resolve instead of reporting the recording missing.
struct StartingShared {
    outcome: Mutex<Option<Option<String>>>,
    ready: Condvar,
}

impl StartingShared {
    fn new() -> Self {
        Self {
            outcome: Mutex::new(None),
            ready: Condvar::new(),
        }
    }

    fn resolve(&self, failure: Option<String>) {
        let mut guard = lock(&self.outcome);
        if guard.is_none() {
            *guard = Some(failure);
        }
        drop(guard);
        self.ready.notify_all();
    }

    fn wait_outcome(&self) -> Option<String> {
        let mut guard = lock(&self.outcome);
        loop {
            if let Some(outcome) = &*guard {
                return outcome.clone();
            }
            guard = self
                .ready
                .wait(guard)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }
}

/// Restores `Idle` when a start that entered `Starting` unwinds, such as a
/// panicking factory, unless the start already moved on.
struct StartingGuard<'a> {
    state: &'a Mutex<State>,
    id: RecordingId,
    shared: Arc<StartingShared>,
    last_finished: Option<(RecordingId, Option<u64>)>,
    armed: bool,
}

impl Drop for StartingGuard<'_> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let mut state = lock(self.state);
        if let State::Starting { id, .. } = &*state
            && *id == self.id
        {
            *state = State::Idle {
                last_finished: self.last_finished.take(),
            };
            drop(state);
            self.shared
                .resolve(Some("recording failed to start".to_owned()));
        }
    }
}

/// A recording whose threads are still owned by the recorder state.
struct Active {
    id: RecordingId,
    folder: Arc<MeetingFolder>,
    manifest: MeetingManifest,
    clock: Instant,
    stop: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    pause_clock: Arc<PauseClock>,
    _sleep_guard: Option<crate::idle_sleep::PreventSleep>,
    levels: Arc<LevelShared>,
    shared_entries: Arc<Mutex<Vec<TranscriptEntry>>>,
    transcription_progress: Arc<TranscriptionProgress>,
    capture: Option<JoinHandle<CaptureOutcome>>,
    transcribe: Option<JoinHandle<TranscriptionOutcome>>,
}

/// The recorder's lifecycle state.
enum State {
    /// Nothing is recording; remembers the last finished recording so a
    /// repeated stop stays idempotent.
    Idle {
        last_finished: Option<(RecordingId, Option<u64>)>,
    },
    /// A start was accepted and capture is being opened.
    Starting {
        id: RecordingId,
        levels: Arc<LevelShared>,
        shared: Arc<StartingShared>,
    },
    /// Capture and transcription threads are running.
    Recording { active: Box<Active> },
    /// Stop was accepted; the folder is being finalized.
    Finishing {
        id: RecordingId,
        levels: Arc<LevelShared>,
        shared: Arc<FinishingShared>,
    },
    /// Finalization failed and has not yet succeeded; a repeated stop
    /// retries it instead of reporting the recording finished.
    FinishFailed { pending: Box<PendingFinish> },
}

/// The native recorder: [`RecorderBackend`](crate::RecorderBackend) over the
/// capture sources, track writers, segmentation, transcription, and the
/// meeting folder (ADR 0011).
pub struct NativeRecorder {
    meetings_dir: PathBuf,
    make_transcriber: Arc<Mutex<TranscriberFactory>>,
    make_sources: Mutex<SourceFactory>,
    headless_sources: bool,
    availability_probe: Option<Arc<dyn Fn() -> Availability + Send + Sync>>,
    hint: Mutex<LanguageHint>,
    state: Mutex<State>,
    /// How long `finish` waits for the capture thread (and for either
    /// thread during a failed start) before leaving it detached.
    join_timeout: Duration,
    /// How long `finish` waits for the transcription worker; kept apart from
    /// `join_timeout` so a slow transcriber never costs the captured audio.
    transcription_join_timeout: Duration,
    capture_clock: Option<CaptureClock>,
}

impl NativeRecorder {
    /// A recorder whose transcriber is built by the caller, once per meeting:
    /// `transcriber` is handed to the first recording's worker thread, so a
    /// second recording on this recorder preserves its audio while
    /// transcription fails with [`RecorderError::Unavailable`]. Prefer
    /// [`NativeRecorder::with_transcriber_factory`] for a reused recorder.
    /// On Windows the sources are the real microphone and loopback captures;
    /// elsewhere a start fails with [`RecorderError::Unavailable`].
    pub fn new(meetings_dir: impl Into<PathBuf>, transcriber: Box<dyn Transcriber>) -> Self {
        let mut slot = Some(transcriber);
        Self::construct(
            meetings_dir.into(),
            Box::new(move || {
                slot.take().ok_or_else(|| {
                    RecorderError::Unavailable(
                        "this recorder's transcriber was already used; build a new \
                         NativeRecorder or use with_transcriber_factory"
                            .to_owned(),
                    )
                })
            }),
            Box::new(open_default_sources),
            false,
        )
    }

    /// A recorder calling `factory` for a fresh transcriber at every start,
    /// with the real platform capture sources.
    pub fn with_transcriber_factory(
        meetings_dir: impl Into<PathBuf>,
        mut factory: impl FnMut() -> Box<dyn Transcriber> + Send + 'static,
    ) -> Self {
        Self::construct(
            meetings_dir.into(),
            Box::new(move || Ok(factory())),
            Box::new(open_default_sources),
            false,
        )
    }

    /// A recorder with caller-built transcribers and capture sources, for
    /// tests and headless qualification on any platform.
    pub fn with_factories(
        meetings_dir: impl Into<PathBuf>,
        make_transcriber: TranscriberFactory,
        make_sources: SourceFactory,
    ) -> Self {
        Self::construct(meetings_dir.into(), make_transcriber, make_sources, true)
    }

    /// A recorder with caller-built transcribers and capture sources whose
    /// [`RecorderBackend::availability`] is decided by `probe`, so callers
    /// wrapping real factories can report worker/model/platform readiness
    /// accurately instead of the headless default.
    pub fn with_factories_and_availability_probe(
        meetings_dir: impl Into<PathBuf>,
        make_transcriber: TranscriberFactory,
        make_sources: SourceFactory,
        probe: impl Fn() -> Availability + Send + Sync + 'static,
    ) -> Self {
        let mut recorder =
            Self::construct(meetings_dir.into(), make_transcriber, make_sources, true);
        recorder.availability_probe = Some(Arc::new(probe));
        recorder
    }

    fn construct(
        meetings_dir: PathBuf,
        make_transcriber: TranscriberFactory,
        make_sources: SourceFactory,
        headless_sources: bool,
    ) -> Self {
        Self {
            meetings_dir,
            make_transcriber: Arc::new(Mutex::new(make_transcriber)),
            make_sources: Mutex::new(make_sources),
            headless_sources,
            availability_probe: None,
            hint: Mutex::new(LanguageHint::default()),
            state: Mutex::new(State::Idle {
                last_finished: None,
            }),
            join_timeout: DEFAULT_JOIN_TIMEOUT,
            transcription_join_timeout: DEFAULT_JOIN_TIMEOUT,
            capture_clock: None,
        }
    }

    /// Reads pause and resume times from `now_us` instead of the recording's
    /// own capture clock, for headless sources that stamp
    /// [`Packet::arrival_us`](crate::capture::Packet) on a clock of their own.
    #[must_use]
    pub fn with_capture_clock(mut self, now_us: CaptureClock) -> Self {
        self.capture_clock = Some(now_us);
        self
    }

    /// Sets the language hint handed to every chunk of later recordings.
    pub fn set_language_hint(&self, hint: LanguageHint) {
        *lock(&self.hint) = hint;
    }

    /// Sets the paused flag for the active recording `id`; any other id or state is [`RecorderError::NotRecording`], so pause and resume stay scoped to the recording they name.
    /// A resume adds the pause to the paused total before the flag clears, so
    /// capture never sees a resumed recording without its pause.
    fn set_paused(&self, id: &RecordingId, paused: bool) -> Result<(), RecorderError> {
        match &*lock(&self.state) {
            State::Recording { active } if active.id == *id => {
                if active.paused.load(Ordering::Acquire) == paused {
                    return Ok(());
                }
                let now_us = match &self.capture_clock {
                    Some(now_us) => now_us(),
                    None => u64::try_from(active.clock.elapsed().as_micros()).unwrap_or(u64::MAX),
                };
                let pause = &active.pause_clock;
                if paused {
                    pause.started_us.store(now_us, Ordering::Release);
                } else {
                    let started = pause.started_us.load(Ordering::Acquire);
                    pause
                        .total_us
                        .fetch_add(now_us.saturating_sub(started), Ordering::AcqRel);
                }
                active.paused.store(paused, Ordering::Release);
                Ok(())
            }
            _ => Err(RecorderError::NotRecording),
        }
    }

    /// Writes the `failed` manifest for a start or setup that did not record.
    /// Returns the combined error only when that write itself fails, so the
    /// caller can surface it instead of the original error.
    fn fail_setup(
        folder: &MeetingFolder,
        manifest: &mut MeetingManifest,
        clock: Instant,
        error: &RecorderError,
    ) -> Option<RecorderError> {
        manifest.status = MeetingStatus::Failed;
        manifest.error = Some(error.to_string());
        manifest.ended_at_ms = Some(now_ms());
        manifest.duration_ms = Some(elapsed_ms(clock));
        match folder.write_manifest(manifest) {
            Ok(()) => None,
            Err(write_error) => Some(RecorderError::Other(format!(
                "{error}; could not write the failure manifest: {write_error}"
            ))),
        }
    }

    /// Runs one finishing attempt from resolved inputs: finalizes the
    /// transcript and writes the final manifest. A failure of either is
    /// retryable and returns the pending inputs unchanged for a later stop.
    fn attempt_finish(pending: Box<PendingFinish>) -> Result<StopReport, FinishFailure> {
        let PendingFinish {
            id,
            folder,
            levels,
            base,
            coalesced,
            capture_error,
            transcription_error,
            has_audio,
            interrupted_by_drop,
            transcribing_write_error,
            duration_ms,
            no_speech,
        } = *pending;
        let rebuild = |base: MeetingManifest,
                       capture_error: Option<String>,
                       transcription_error: Option<String>,
                       coalesced: Vec<TranscriptEntry>,
                       transcribing_write_error: Option<String>|
         -> Box<PendingFinish> {
            Box::new(PendingFinish {
                id: id.clone(),
                folder: Arc::clone(&folder),
                levels: Arc::clone(&levels),
                base,
                coalesced,
                capture_error,
                transcription_error,
                has_audio,
                interrupted_by_drop,
                transcribing_write_error,
                duration_ms,
                no_speech,
            })
        };
        let mut manifest = base.clone();
        if let Err(error) = folder.finalize_transcript(&coalesced) {
            manifest.status = MeetingStatus::Failed;
            manifest.error = Some(error.to_string());
            let write_error = folder.write_manifest(&manifest).err();
            let returned: RecorderError = match write_error {
                Some(write_error) => RecorderError::Other(format!(
                    "{error}; could not write the failure manifest: {write_error}"
                )),
                None => RecorderError::Io(error),
            };
            return Err(FinishFailure {
                pending: rebuild(
                    base,
                    capture_error,
                    transcription_error,
                    coalesced,
                    transcribing_write_error,
                ),
                error: returned,
                retryable: true,
            });
        }
        if let Some(message) = &transcribing_write_error {
            manifest.extra.insert(
                "transcribing_manifest_error".to_owned(),
                serde_json::Value::String(message.clone()),
            );
        }
        if let Some(error) = &capture_error {
            manifest.status = if has_audio {
                MeetingStatus::Interrupted
            } else {
                MeetingStatus::Failed
            };
            manifest.error = Some(error.clone());
        } else if let Some(error) = &transcription_error {
            manifest.status = if has_audio {
                MeetingStatus::Interrupted
            } else {
                MeetingStatus::Failed
            };
            manifest.error = Some(error.clone());
        } else if !has_audio {
            manifest.status = MeetingStatus::Failed;
            manifest.error = Some("no meeting audio was captured".to_owned());
        } else if interrupted_by_drop {
            manifest.status = MeetingStatus::Interrupted;
            manifest.error = Some("recording ended when the recorder was dropped".to_owned());
        } else {
            manifest.status = MeetingStatus::Complete;
            manifest.error = None;
        }
        if let Err(error) = folder.write_manifest(&manifest) {
            return Err(FinishFailure {
                pending: rebuild(
                    base,
                    capture_error,
                    transcription_error,
                    coalesced,
                    transcribing_write_error,
                ),
                error: RecorderError::Io(error),
                retryable: true,
            });
        }
        Ok(StopReport {
            id: id.clone(),
            duration_ms: Some(duration_ms),
            no_speech: no_speech && manifest.status == MeetingStatus::Complete,
        })
    }

    /// Applies a finishing attempt's outcome to the recorder state and any
    /// concurrent stop callers, then returns the attempt's result.
    fn settle_finish(
        &self,
        attempt: Result<StopReport, FinishFailure>,
        shared: &FinishingShared,
    ) -> Result<StopReport, RecorderError> {
        match attempt {
            Ok(report) => {
                *lock(&self.state) = State::Idle {
                    last_finished: Some((report.id.clone(), report.duration_ms)),
                };
                shared.complete(&Ok(report.clone()));
                Ok(report)
            }
            Err(failure) => {
                let FinishFailure {
                    pending,
                    error,
                    retryable,
                } = failure;
                if retryable {
                    *lock(&self.state) = State::FinishFailed { pending };
                } else {
                    let finished = (pending.id.clone(), Some(pending.duration_ms));
                    *lock(&self.state) = State::Idle {
                        last_finished: Some(finished),
                    };
                }
                let result: Result<StopReport, RecorderError> = Err(error);
                shared.complete(&result);
                result
            }
        }
    }

    /// Runs the stop half of the lifecycle outside the state lock: stops
    /// capture, lets an in-progress bounded factory load and the startup FIFO
    /// drain before the ordinary transcription join, suppresses microphone
    /// echo against the completed envelope, finalizes the transcript, and
    /// writes the final manifest.
    fn finish(
        &self,
        active: Box<Active>,
        shared: Arc<FinishingShared>,
        interrupted_by_drop: bool,
    ) -> Result<StopReport, RecorderError> {
        let Active {
            id,
            folder,
            manifest: template,
            clock,
            stop,
            levels,
            shared_entries,
            transcription_progress,
            capture,
            transcribe,
            _sleep_guard,
            ..
        } = *active;
        stop.store(true, Ordering::Release);
        let capture_outcome =
            match capture.and_then(|handle| bounded_join(handle, self.join_timeout)) {
                Some(Ok(outcome)) => outcome,
                Some(Err(_)) => CaptureOutcome::panicked("capture thread panicked"),
                None => CaptureOutcome::panicked("capture thread timed out"),
            };
        let CaptureOutcome {
            system,
            microphone,
            error: capture_error,
            dropped_chunks,
            envelope,
        } = capture_outcome;
        let ended_at_ms = now_ms();
        let duration_ms = elapsed_ms(clock);
        let mut manifest = template;
        manifest.system = system;
        manifest.microphone = microphone;
        manifest.ended_at_ms = Some(ended_at_ms);
        manifest.duration_ms = Some(duration_ms);
        manifest.status = MeetingStatus::Transcribing;
        manifest.error = None;
        let transcribing_write = folder.write_manifest(&manifest);
        let ordinary_join = if transcription_progress
            .wait_for_startup(LOAD_TIMEOUT, self.transcription_join_timeout)
        {
            self.transcription_join_timeout
        } else {
            Duration::ZERO
        };
        let (mut entries, first_error, mut transcription_error, transcription_warnings) =
            match transcribe.and_then(|handle| bounded_join(handle, ordinary_join)) {
                Some(Ok(outcome)) => {
                    let TranscriptionOutcome {
                        entries,
                        first_error,
                        dropped_error,
                        warnings,
                    } = outcome;
                    (entries, first_error, dropped_error, warnings)
                }
                Some(Err(payload)) => (
                    lock(&shared_entries).clone(),
                    Some("transcription thread panicked".to_owned()),
                    Some(format!(
                        "transcription thread panicked: {}",
                        panic_message(payload.as_ref())
                    )),
                    Vec::new(),
                ),
                None => (
                    lock(&shared_entries).clone(),
                    Some("transcription worker timed out; chunks were dropped".to_owned()),
                    Some("transcription worker timed out; chunks were dropped".to_owned()),
                    Vec::new(),
                ),
            };
        if entries.is_empty() {
            entries = lock(&shared_entries).clone();
        }
        if dropped_chunks > 0 {
            manifest.extra.insert(
                "dropped_chunks".to_owned(),
                serde_json::Value::from(dropped_chunks),
            );
            if transcription_error.is_none() {
                transcription_error = Some(format!(
                    "{dropped_chunks} transcription chunk(s) were dropped"
                ));
            }
        }
        let (coalesced, suppressed) = final_entries(entries, &envelope);
        manifest.extra.insert(
            "echo_suppressed_utterances".to_owned(),
            serde_json::Value::from(suppressed),
        );
        if let Some(warning) = levels.warnings.persisted() {
            manifest
                .extra
                .insert("microphone_warning".to_owned(), serde_json::json!(warning));
        }
        let no_speech = coalesced.is_empty()
            && suppressed == 0
            && first_error.is_none()
            && transcription_warnings.is_empty();
        if let Some(error) = &first_error {
            manifest.extra.insert(
                "live_transcription_error".to_owned(),
                serde_json::Value::String(error.clone()),
            );
        }
        if !transcription_warnings.is_empty() {
            manifest.extra.insert(
                "transcription_warnings".to_owned(),
                serde_json::Value::Array(
                    transcription_warnings
                        .into_iter()
                        .map(serde_json::Value::String)
                        .collect(),
                ),
            );
        }
        let has_audio = manifest.system.samples > 0 || manifest.microphone.samples > 0;
        let pending = Box::new(PendingFinish {
            id,
            folder,
            levels,
            base: manifest,
            coalesced,
            capture_error,
            transcription_error,
            has_audio,
            interrupted_by_drop,
            transcribing_write_error: transcribing_write.err().map(|e| e.to_string()),
            duration_ms,
            no_speech,
        });
        let attempt = Self::attempt_finish(pending);
        self.settle_finish(attempt, &shared)
    }

    /// Retries a failed finalization from its kept inputs.
    fn retry_finish(
        &self,
        pending: Box<PendingFinish>,
        shared: Arc<FinishingShared>,
    ) -> Result<StopReport, RecorderError> {
        let attempt = Self::attempt_finish(pending);
        self.settle_finish(attempt, &shared)
    }
}

/// Device capture availability for a recorder without an explicit probe.
#[cfg(windows)]
fn device_capture_availability() -> Availability {
    Availability::Ready
}

/// Device capture availability for a recorder without an explicit probe.
#[cfg(target_os = "linux")]
fn device_capture_availability() -> Availability {
    if crate::capture::pipewire::pw_record_available() {
        Availability::Ready
    } else {
        Availability::Unavailable(crate::capture::pipewire::missing_pw_record_message())
    }
}

/// Device capture availability for a recorder without an explicit probe.
#[cfg(not(any(windows, target_os = "linux")))]
fn device_capture_availability() -> Availability {
    Availability::Unavailable(
        "native audio capture is only available on Windows and Linux".to_owned(),
    )
}

impl RecorderBackend for NativeRecorder {
    fn kind(&self) -> BackendKind {
        BackendKind::Native
    }

    fn availability(&self) -> Availability {
        if let Some(probe) = &self.availability_probe {
            return probe();
        }
        if self.headless_sources {
            Availability::Ready
        } else {
            device_capture_availability()
        }
    }

    fn start(&self, request: &StartRequest) -> Result<RecordingId, RecorderError> {
        let created_at_ms = now_ms();
        let id = new_recording_id(created_at_ms);
        let levels = Arc::new(LevelShared::default());
        let starting_shared = Arc::new(StartingShared::new());
        let last_finished = {
            let mut state = lock(&self.state);
            match &*state {
                State::Idle { last_finished } => {
                    let previous = last_finished.clone();
                    *state = State::Starting {
                        id: id.clone(),
                        levels: Arc::clone(&levels),
                        shared: Arc::clone(&starting_shared),
                    };
                    previous
                }
                _ => return Err(RecorderError::Busy),
            }
        };
        let restore_idle = |last_finished: Option<(RecordingId, Option<u64>)>,
                            failure: &RecorderError| {
            *lock(&self.state) = State::Idle { last_finished };
            starting_shared.resolve(Some(failure.to_string()));
        };
        let mut starting_guard = StartingGuard {
            state: &self.state,
            id: id.clone(),
            shared: Arc::clone(&starting_shared),
            last_finished: last_finished.clone(),
            armed: true,
        };
        let clock = Instant::now();
        let title = request
            .title
            .as_ref()
            .map(|title| title.trim())
            .filter(|title| !title.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| default_title(created_at_ms));
        let mut manifest = MeetingManifest {
            schema_version: SCHEMA_VERSION,
            id: id.as_str().to_owned(),
            title,
            status: MeetingStatus::Starting,
            created_at_ms,
            ended_at_ms: None,
            duration_ms: None,
            system: TrackManifest {
                file: "system.wav".to_owned(),
                ..TrackManifest::default()
            },
            microphone: TrackManifest {
                file: "microphone.wav".to_owned(),
                ..TrackManifest::default()
            },
            error: None,
            app: None,
            tags: Vec::new(),
            extra: serde_json::Map::new(),
        };
        let folder = match MeetingFolder::create(&self.meetings_dir, &manifest) {
            Ok(folder) => Arc::new(folder),
            Err(error) => {
                let recorder_error = RecorderError::from(error);
                restore_idle(last_finished, &recorder_error);
                return Err(recorder_error);
            }
        };
        let sources = {
            let mut make = lock(&self.make_sources);
            let caught =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (*make)(request, clock)));
            let result = match caught {
                Ok(result) => result,
                Err(payload) => Err(RecorderError::Other(format!(
                    "capture source factory panicked: {}",
                    panic_message(payload.as_ref())
                ))),
            };
            match result {
                Ok(sources) => sources,
                Err(error) => {
                    let surfaced = Self::fail_setup(&folder, &mut manifest, clock, &error);
                    let returned = surfaced.unwrap_or(error);
                    restore_idle(last_finished, &returned);
                    return Err(returned);
                }
            }
        };
        let hint = lock(&self.hint).clone();
        let (job_sender, job_receiver) = mpsc::sync_channel(CHUNK_QUEUE_CAPACITY);
        let shared_entries: Arc<Mutex<Vec<TranscriptEntry>>> = Arc::new(Mutex::new(Vec::new()));
        let transcription_progress = Arc::new(TranscriptionProgress::new());
        let transcriber_factory = Arc::clone(&self.make_transcriber);
        let transcribe_folder = Arc::clone(&folder);
        let transcribe_entries = Arc::clone(&shared_entries);
        let transcribe_progress = Arc::clone(&transcription_progress);
        let transcribe = match thread::Builder::new()
            .name("sidenote-recorder-transcribe".to_owned())
            .spawn(move || {
                run_transcription(
                    transcriber_factory,
                    job_receiver,
                    transcribe_folder,
                    hint,
                    transcribe_entries,
                    transcribe_progress,
                )
            }) {
            Ok(handle) => handle,
            Err(error) => {
                let recorder_error = RecorderError::Other(format!(
                    "could not start the transcription thread: {error}"
                ));
                let surfaced = Self::fail_setup(&folder, &mut manifest, clock, &recorder_error);
                let returned = surfaced.unwrap_or(recorder_error);
                restore_idle(last_finished, &returned);
                return Err(returned);
            }
        };
        let stop = Arc::new(AtomicBool::new(false));
        let paused = Arc::new(AtomicBool::new(false));
        let pause_clock = Arc::new(PauseClock::default());
        let capture_pause_clock = Arc::clone(&pause_clock);
        let capture_folder = folder.path().to_path_buf();
        let capture_stop = Arc::clone(&stop);
        let capture_paused = Arc::clone(&paused);
        let capture_levels = Arc::clone(&levels);
        let capture = match thread::Builder::new()
            .name("sidenote-recorder-capture".to_owned())
            .spawn(move || {
                run_capture(
                    sources,
                    capture_folder,
                    job_sender,
                    capture_stop,
                    capture_paused,
                    capture_pause_clock,
                    capture_levels,
                )
            }) {
            Ok(handle) => handle,
            Err(error) => {
                let recorder_error =
                    RecorderError::Other(format!("could not start the capture thread: {error}"));
                let _ = bounded_join(transcribe, self.join_timeout);
                let surfaced = Self::fail_setup(&folder, &mut manifest, clock, &recorder_error);
                let returned = surfaced.unwrap_or(recorder_error);
                restore_idle(last_finished, &returned);
                return Err(returned);
            }
        };
        manifest.status = MeetingStatus::Recording;
        if let Err(error) = folder.write_manifest(&manifest) {
            stop.store(true, Ordering::Release);
            let _ = bounded_join(capture, self.join_timeout);
            let _ = bounded_join(transcribe, self.join_timeout);
            let recorder_error = RecorderError::from(error);
            let surfaced = Self::fail_setup(&folder, &mut manifest, clock, &recorder_error);
            let returned = surfaced.unwrap_or(recorder_error);
            restore_idle(last_finished, &returned);
            return Err(returned);
        }
        let sleep_guard = crate::idle_sleep::prevent_sleep();
        *lock(&self.state) = State::Recording {
            active: Box::new(Active {
                id: id.clone(),
                folder,
                manifest,
                clock,
                stop,
                paused,
                pause_clock,
                _sleep_guard: sleep_guard,
                levels,
                shared_entries,
                transcription_progress,
                capture: Some(capture),
                transcribe: Some(transcribe),
            }),
        };
        starting_guard.armed = false;
        starting_shared.resolve(None);
        Ok(id)
    }

    fn stop(&self, id: &RecordingId) -> Result<StopReport, RecorderError> {
        enum Action {
            Record(Box<Active>, Arc<FinishingShared>),
            Retry(Box<PendingFinish>, Arc<FinishingShared>),
            AlreadyFinished(Option<u64>),
            Wait(Arc<FinishingShared>),
            WaitStarting(Arc<StartingShared>),
            Missing,
        }
        loop {
            let action = {
                let mut state = lock(&self.state);
                match &*state {
                    State::Idle { last_finished } => match last_finished {
                        Some((last_id, duration)) if last_id == id => {
                            Action::AlreadyFinished(*duration)
                        }
                        _ => Action::Missing,
                    },
                    State::Starting {
                        id: starting_id,
                        shared,
                        ..
                    } => {
                        if starting_id == id {
                            Action::WaitStarting(Arc::clone(shared))
                        } else {
                            Action::Missing
                        }
                    }
                    State::Finishing {
                        id: finishing_id,
                        shared,
                        ..
                    } => {
                        if finishing_id == id {
                            Action::Wait(Arc::clone(shared))
                        } else {
                            Action::Missing
                        }
                    }
                    State::FinishFailed { pending } => {
                        if pending.id == *id {
                            let taken = std::mem::replace(
                                &mut *state,
                                State::Idle {
                                    last_finished: None,
                                },
                            );
                            let State::FinishFailed { pending } = taken else {
                                return Err(RecorderError::Other(
                                    "recorder state changed during stop".to_owned(),
                                ));
                            };
                            let shared = Arc::new(FinishingShared::new());
                            *state = State::Finishing {
                                id: id.clone(),
                                levels: Arc::clone(&pending.levels),
                                shared: Arc::clone(&shared),
                            };
                            Action::Retry(pending, shared)
                        } else {
                            Action::Missing
                        }
                    }
                    State::Recording { active } => {
                        if active.id == *id {
                            let taken = std::mem::replace(
                                &mut *state,
                                State::Idle {
                                    last_finished: None,
                                },
                            );
                            let State::Recording { active } = taken else {
                                return Err(RecorderError::Other(
                                    "recorder state changed during stop".to_owned(),
                                ));
                            };
                            let shared = Arc::new(FinishingShared::new());
                            *state = State::Finishing {
                                id: id.clone(),
                                levels: Arc::clone(&active.levels),
                                shared: Arc::clone(&shared),
                            };
                            Action::Record(active, shared)
                        } else {
                            Action::Missing
                        }
                    }
                }
            };
            match action {
                Action::Record(active, shared) => return self.finish(active, shared, false),
                Action::Retry(pending, shared) => return self.retry_finish(pending, shared),
                Action::Wait(shared) => return shared.wait(),
                Action::WaitStarting(shared) => {
                    if let Some(failure) = shared.wait_outcome() {
                        return Err(RecorderError::Other(failure));
                    }
                    continue;
                }
                Action::AlreadyFinished(duration_ms) => {
                    return Ok(StopReport {
                        id: id.clone(),
                        duration_ms,
                        no_speech: false,
                    });
                }
                Action::Missing => return Err(RecorderError::NotRecording),
            }
        }
    }
    fn pause(&self, id: &RecordingId) -> Result<(), RecorderError> {
        self.set_paused(id, true)
    }

    fn resume(&self, id: &RecordingId) -> Result<(), RecorderError> {
        self.set_paused(id, false)
    }

    fn is_paused(&self, id: &RecordingId) -> bool {
        match &*lock(&self.state) {
            State::Recording { active } => {
                active.id == *id && active.paused.load(Ordering::Acquire)
            }
            _ => false,
        }
    }

    fn status(&self) -> Result<RecorderStatus, RecorderError> {
        Ok(match &*lock(&self.state) {
            State::Idle { .. } => RecorderStatus::Idle,
            State::Starting { id, .. } => RecorderStatus::Starting(id.clone()),
            State::Recording { active } => RecorderStatus::Recording {
                id: active.id.clone(),
                started_at_ms: active.manifest.created_at_ms,
            },
            State::Finishing { id, .. } => RecorderStatus::Finishing(id.clone()),
            State::FinishFailed { pending } => RecorderStatus::Finishing(pending.id.clone()),
        })
    }

    fn levels(&self) -> Result<Option<Levels>, RecorderError> {
        Ok(match &*lock(&self.state) {
            State::Idle { .. } => None,
            State::Starting { levels, .. } | State::Finishing { levels, .. } => {
                Some(levels.levels())
            }
            State::FinishFailed { pending } => Some(pending.levels.levels()),
            State::Recording { active } if active.paused.load(Ordering::Acquire) => {
                Some(Levels::default())
            }
            State::Recording { active } => Some(active.levels.levels()),
        })
    }

    fn warning(&self) -> Option<TrackWarning> {
        match &*lock(&self.state) {
            State::Recording { active } if !active.paused.load(Ordering::Acquire) => {
                active.levels.warnings.live()
            }
            _ => None,
        }
    }
}

impl Drop for NativeRecorder {
    fn drop(&mut self) {
        enum Taken {
            Recording(Box<Active>),
            Failed(Box<PendingFinish>),
            None,
        }
        let taken = {
            let mut state = lock(&self.state);
            match std::mem::replace(
                &mut *state,
                State::Idle {
                    last_finished: None,
                },
            ) {
                State::Recording { active } => Taken::Recording(active),
                State::FinishFailed { pending } => Taken::Failed(pending),
                other => {
                    *state = other;
                    Taken::None
                }
            }
        };
        match taken {
            Taken::Recording(active) => {
                let shared = Arc::new(FinishingShared::new());
                *lock(&self.state) = State::Finishing {
                    id: active.id.clone(),
                    levels: Arc::clone(&active.levels),
                    shared: Arc::clone(&shared),
                };
                let _ = self.finish(active, shared, true);
            }
            Taken::Failed(mut pending) => {
                pending.interrupted_by_drop = true;
                let shared = Arc::new(FinishingShared::new());
                *lock(&self.state) = State::Finishing {
                    id: pending.id.clone(),
                    levels: Arc::clone(&pending.levels),
                    shared: Arc::clone(&shared),
                };
                let _ = self.retry_finish(pending, shared);
            }
            Taken::None => {}
        }
    }
}

/// Opens one microphone capture for the recording's platform.
#[cfg(windows)]
fn open_microphone(
    endpoint_id: Option<&str>,
    clock: Instant,
) -> Result<Box<dyn AudioSource>, RecorderError> {
    crate::capture::wasapi::MicrophoneCapture::open(endpoint_id, clock)
        .map(|capture| Box::new(capture) as Box<dyn AudioSource>)
}

/// Opens one microphone capture for the recording's platform.
#[cfg(target_os = "linux")]
fn open_microphone(
    endpoint_id: Option<&str>,
    clock: Instant,
) -> Result<Box<dyn AudioSource>, RecorderError> {
    crate::capture::pipewire::MicrophoneCapture::open(endpoint_id, clock)
        .map(|capture| Box::new(capture) as Box<dyn AudioSource>)
}

/// Opens one system-audio capture for the recording's platform and source
/// choice. Windows uses WASAPI process loopback for an app; Linux uses
/// PipeWire for both choices.
#[cfg(windows)]
fn open_system(
    choice: &crate::capture::audio_source::SourceChoice,
    clock: Instant,
) -> Result<Box<dyn AudioSource>, RecorderError> {
    match choice {
        crate::capture::audio_source::SourceChoice::All => {
            crate::capture::loopback::SystemCapture::open(clock)
                .map(|capture| Box::new(capture) as Box<dyn AudioSource>)
        }
        crate::capture::audio_source::SourceChoice::App { id, .. } => {
            crate::capture::process_loopback::ProcessLoopbackCapture::open(id, clock)
                .map(|capture| Box::new(capture) as Box<dyn AudioSource>)
        }
    }
}

/// Opens one system-audio capture for the recording's platform and source
/// choice. Windows uses WASAPI process loopback for an app; Linux uses
/// PipeWire for both choices.
#[cfg(target_os = "linux")]
fn open_system(
    choice: &crate::capture::audio_source::SourceChoice,
    clock: Instant,
) -> Result<Box<dyn AudioSource>, RecorderError> {
    crate::capture::pipewire::SystemCapture::open(choice.clone(), clock)
        .map(|capture| Box::new(capture) as Box<dyn AudioSource>)
}

/// Opens and supervises the real captures for one recording.
#[cfg(any(windows, target_os = "linux"))]
pub fn open_device_sources(
    request: &StartRequest,
    clock: Instant,
) -> Result<SourcePair, RecorderError> {
    let microphone_id = request.microphone.clone();
    let reopen_id = microphone_id.clone();
    let microphone = open_microphone(microphone_id.as_deref(), clock)?;
    let microphone = crate::capture::supervisor::Supervised::new(
        microphone,
        move || open_microphone(reopen_id.as_deref(), clock),
        Some(crate::capture::supervisor::STALL_TIMEOUT),
    );
    let system = if request.system_audio {
        let choice = request.system_source.clone();
        let reopen_choice = choice.clone();
        let capture = open_system(&choice, clock)?;
        Some(Box::new(crate::capture::supervisor::Supervised::new(
            capture,
            move || open_system(&reopen_choice, clock),
            None,
        )) as Box<dyn AudioSource>)
    } else {
        None
    };
    Ok(SourcePair {
        microphone: Some(Box::new(microphone)),
        system,
    })
}

/// Opens the real captures, or refuses on targets without native capture.
fn open_default_sources(
    request: &StartRequest,
    clock: Instant,
) -> Result<SourcePair, RecorderError> {
    #[cfg(any(windows, target_os = "linux"))]
    {
        open_device_sources(request, clock)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (request, clock);
        Err(RecorderError::Unavailable(
            "native audio capture is only available on Windows and Linux".to_owned(),
        ))
    }
}

/// Locks `mutex`, recovering a poisoned lock because the guarded values carry
/// no invariant a panic could break.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Joins `handle` with a bound: `Some` carries the join result, `None`
/// means the wait timed out and the worker is left detached.
fn bounded_join<T: Send + 'static>(
    handle: JoinHandle<T>,
    timeout: Duration,
) -> Option<Result<T, Box<dyn Any + Send>>> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let _ = sender.send(handle.join());
    });
    receiver.recv_timeout(timeout).ok()
}

/// Reads a panic payload as a message.
fn panic_message(payload: &(dyn Any + Send)) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_owned()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "unknown panic".to_owned()
    }
}

/// Wall-clock milliseconds since the Unix epoch, saturating.
fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// Milliseconds elapsed on `clock`, saturating.
fn elapsed_ms(clock: Instant) -> u64 {
    u64::try_from(clock.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// The default meeting title: the UTC start clock, as Hex labels a meeting.
fn default_title(created_at_ms: u64) -> String {
    let seconds = (created_at_ms / 1_000) % 86_400;
    format!(
        "Meeting — {:02}:{:02}:{:02}",
        seconds / 3_600,
        (seconds % 3_600) / 60,
        seconds % 60
    )
}

/// Turns the pass's entries into the final transcript: in order, without
/// speaker echo and call announcements, and joined into turns. Also returns
/// how many echoed utterances were dropped.
fn final_entries(
    mut entries: Vec<TranscriptEntry>,
    envelope: &EchoEnvelope,
) -> (Vec<TranscriptEntry>, u64) {
    entries.sort_by_key(|entry| (entry.start_ms, source_order(entry.source)));
    let (kept, suppressed) =
        crate::echo_words::suppress_echo(entries, |start, end| envelope.assess(start, end));
    let kept = kept.into_iter().filter(|entry| {
        !crate::announcements::is_call_announcement(entry.source, entry.start_ms, &entry.text)
    });
    (coalesce_transcript(kept), suppressed)
}

/// Sort order for same-start entries: the remote side first.
fn source_order(source: Source) -> u8 {
    match source {
        Source::System => 0,
        Source::Microphone => 1,
    }
}

/// Milliseconds in `samples` at [`ASR_SAMPLE_RATE`].
fn ms_of(samples: usize) -> u64 {
    samples as u64 * 1_000 / u64::from(ASR_SAMPLE_RATE)
}

/// Records `message` in `slot` when no earlier error was recorded.
fn note_error(slot: &mut Option<String>, message: String) {
    if slot.is_none() {
        *slot = Some(message);
    }
}

/// Whether no later chunk can succeed after `error`. A worker exit carrying
/// its stderr tail is an Engine value because WorkerExited has no detail
/// field, but it still means the worker process died.
fn fatal_transcribe_error(error: &TranscribeError) -> bool {
    matches!(
        error,
        TranscribeError::ModelUnavailable(_) | TranscribeError::WorkerExited
    ) || matches!(
        error,
        TranscribeError::Engine(message) if message.starts_with("ASR worker exited")
    )
}

/// One source's capture pipeline, owned by the capture thread.
struct Pipeline {
    source: Source,
    audio: Option<Box<dyn AudioSource>>,
    path: PathBuf,
    file: &'static str,
    meter: LevelMeter,
    resampler: Option<Resampler>,
    input_rate: Option<u32>,
    writer: Option<TrackWriter>,
    segmenter: PauseSegmenter,
    buffer: Vec<f32>,
    chunk_start: usize,
    fed: usize,
    /// Silence the track writer padded in for device gaps, in ASR samples;
    /// added to `fed` positions so transcript and echo times match the track.
    padded: usize,
    /// When the recording's first track began, once one has.
    origin_us: Option<u64>,
    last_arrival_us: u64,
    flushed: bool,
    ended: bool,
    stop: Arc<AtomicBool>,
    dropped_chunks: u64,
    interrupted: Option<String>,
    /// The resampler's stream was reopened and none of its audio has reached
    /// the track yet.
    pending_resumed: bool,
    /// The stream was reopened, and the resampler still belongs to the old one.
    resampler_stale: bool,
    /// The microphone's recent loudness as captured, which decides whether its
    /// chunks are raised for transcription. System audio is never measured.
    level: TrackLevel,
}

impl Pipeline {
    fn new(
        source: Source,
        audio: Option<Box<dyn AudioSource>>,
        path: PathBuf,
        file: &'static str,
        stop: Arc<AtomicBool>,
    ) -> Self {
        let ended = audio.is_none();
        Self {
            source,
            audio,
            path,
            file,
            meter: LevelMeter::new(),
            resampler: None,
            input_rate: None,
            writer: None,
            segmenter: PauseSegmenter::new(ASR_SAMPLE_RATE),
            buffer: Vec::new(),
            chunk_start: 0,
            fed: 0,
            padded: 0,
            origin_us: None,
            last_arrival_us: 0,
            flushed: false,
            ended,
            stop,
            dropped_chunks: 0,
            interrupted: None,
            pending_resumed: false,
            resampler_stale: false,
            level: TrackLevel::default(),
        }
    }

    /// Feeds resampled audio to the segmenter and queues each finished chunk.
    fn feed_asr(&mut self, samples: &[f32], jobs: &SyncSender<ChunkJob>, open: &mut bool) {
        for slice in samples.chunks(FRAME_SAMPLES) {
            self.buffer.extend_from_slice(slice);
            self.fed += slice.len();
            if self.source == Source::Microphone {
                self.level.hear(slice);
            }
            if let Some(cut) = self.segmenter.push(slice) {
                let take = cut.saturating_sub(self.chunk_start).min(self.buffer.len());
                if take > 0 {
                    let chunk: Vec<f32> = self.buffer.drain(..take).collect();
                    self.send_job(jobs, open, chunk, self.chunk_start, cut);
                }
                self.chunk_start = self.chunk_start.max(cut);
            }
        }
    }

    /// Queues one chunk with a bounded wait that re-checks the stop flag,
    /// counting the chunk as dropped when stopped or when the worker is
    /// gone, so a hung worker can never deadlock capture or stop. A quiet
    /// microphone's chunk is raised here; the track keeps the captured audio.
    fn send_job(
        &mut self,
        jobs: &SyncSender<ChunkJob>,
        open: &mut bool,
        mut samples: Vec<f32>,
        start_samples: usize,
        end_samples: usize,
    ) {
        if samples.is_empty() {
            return;
        }
        if !*open {
            self.dropped_chunks += 1;
            return;
        }
        if self.source == Source::Microphone && !chunk_level::silent(&samples) {
            chunk_level::raise(&mut samples, self.level.gain());
        }
        let mut job = ChunkJob {
            source: self.source,
            start_ms: ms_of(start_samples + self.padded),
            end_ms: ms_of(end_samples + self.padded),
            samples,
        };
        loop {
            match jobs.try_send(job) {
                Ok(()) => return,
                Err(mpsc::TrySendError::Full(returned)) => {
                    job = returned;
                    if self.stop.load(Ordering::Acquire) {
                        self.dropped_chunks += 1;
                        return;
                    }
                    thread::sleep(SEND_POLL_INTERVAL);
                }
                Err(mpsc::TrySendError::Disconnected(_)) => {
                    self.dropped_chunks += 1;
                    *open = false;
                    return;
                }
            }
        }
    }

    /// Writes `packet` to the track and moves the ASR timeline past any gap
    /// the writer padded, queueing the audio before the gap as its own chunk
    /// so no chunk spans a gap; segmenter cuts before that point are ignored.
    fn write_track(
        &mut self,
        packet: &Packet,
        jobs: &SyncSender<ChunkJob>,
        open: &mut bool,
    ) -> std::io::Result<()> {
        let Some(writer) = self.writer.as_mut() else {
            return Ok(());
        };
        if let Some(origin_us) = self.origin_us {
            writer.begin_at(origin_us, packet);
        }
        let before = writer.manifest().samples;
        writer.push(packet)?;
        let written = writer.manifest().samples.saturating_sub(before);
        let gap = usize::try_from(written)
            .unwrap_or(usize::MAX)
            .saturating_sub(packet.samples.len());
        if gap > 0 {
            if !self.buffer.is_empty() {
                let samples = std::mem::take(&mut self.buffer);
                let (start, end) = (self.chunk_start, self.fed);
                self.send_job(jobs, open, samples, start, end);
            }
            self.chunk_start = self.fed;
            self.padded += gap;
            self.level.skip(gap);
        }
        Ok(())
    }

    /// Flushes the resampler tail into the track without closing the chunker.
    fn flush_resampler_into_track(
        &mut self,
        jobs: &SyncSender<ChunkJob>,
        open: &mut bool,
        envelope: &mut EchoEnvelope,
        capture_error: &mut Option<String>,
    ) {
        let Some(mut resampler) = self.resampler.take() else {
            return;
        };
        let mut tail = resampler.push(&[]);
        tail.extend(resampler.flush());
        if tail.is_empty() {
            return;
        }
        if self.writer.is_none()
            && let Err(error) = TrackWriter::create(&self.path, ASR_SAMPLE_RATE).map(|writer| {
                self.writer = Some(writer);
            })
        {
            note_error(capture_error, error.to_string());
        }
        let tail_packet = Packet {
            source: self.source,
            samples: tail.clone(),
            sample_rate: ASR_SAMPLE_RATE,
            pts_us: None,
            arrival_us: self.last_arrival_us,
            resumed: std::mem::take(&mut self.pending_resumed),
        };
        if let Err(error) = self.write_track(&tail_packet, jobs, open) {
            note_error(capture_error, error.to_string());
        }
        envelope.push(
            self.source,
            ms_of(self.fed + self.padded),
            &tail,
            ASR_SAMPLE_RATE,
        );
        self.feed_asr(&tail, jobs, open);
    }

    /// Flushes the resampler tail and queues the remaining audio once.
    fn finish_audio(
        &mut self,
        jobs: &SyncSender<ChunkJob>,
        open: &mut bool,
        envelope: &mut EchoEnvelope,
        capture_error: &mut Option<String>,
    ) {
        if self.flushed {
            self.ended = true;
            return;
        }
        self.flushed = true;
        self.ended = true;
        self.flush_resampler_into_track(jobs, open, envelope, capture_error);
        if !self.buffer.is_empty() {
            let samples = std::mem::take(&mut self.buffer);
            let start = self.chunk_start;
            let end = self.fed;
            self.send_job(jobs, open, samples, start, end);
            self.chunk_start = end;
        }
    }

    /// Stops the source after recording `error`, flushing what was captured.
    fn fail(
        &mut self,
        error: String,
        capture_error: &mut Option<String>,
        jobs: &SyncSender<ChunkJob>,
        open: &mut bool,
        envelope: &mut EchoEnvelope,
    ) {
        note_error(capture_error, error);
        if let Some(audio) = self.audio.as_mut() {
            audio.stop();
        }
        self.finish_audio(jobs, open, envelope, capture_error);
    }

    /// Handles one packet: levels, resampling to the ASR rate, the track
    /// writer, the echo envelope, the segmenter, and the chunk queue.
    fn handle_packet(
        &mut self,
        packet: Packet,
        envelope: &mut EchoEnvelope,
        jobs: &SyncSender<ChunkJob>,
        open: &mut bool,
        levels: &LevelShared,
        capture_error: &mut Option<String>,
    ) {
        self.interrupted = None;
        if packet.resumed {
            self.resampler_stale = true;
        }
        self.meter.push(&packet.samples);
        levels.store(self.source, self.meter.level());
        if self.resampler_stale {
            self.flush_resampler_into_track(jobs, open, envelope, capture_error);
            self.input_rate = None;
            self.resampler_stale = false;
            self.pending_resumed = true;
        }
        if let Some(rate) = self.input_rate
            && rate != packet.sample_rate
        {
            let error = format!(
                "{} sample rate changed from {rate} to {}",
                self.file, packet.sample_rate
            );
            self.fail(error, capture_error, jobs, open, envelope);
            return;
        }
        self.last_arrival_us = packet.arrival_us;
        if self.input_rate.is_none() {
            match Resampler::new(packet.sample_rate) {
                Ok(resampler) => {
                    self.resampler = Some(resampler);
                    self.input_rate = Some(packet.sample_rate);
                }
                Err(error) => {
                    self.fail(error.to_string(), capture_error, jobs, open, envelope);
                    return;
                }
            }
        }
        let (resampled, held_back_us) = match self.resampler.as_mut() {
            Some(resampler) => {
                let resampled = resampler.push(&packet.samples);
                (resampled, resampler.held_back_us())
            }
            None => (Vec::new(), 0),
        };
        if resampled.is_empty() {
            return;
        }
        if self.writer.is_none() {
            match TrackWriter::create(&self.path, ASR_SAMPLE_RATE) {
                Ok(writer) => self.writer = Some(writer),
                Err(error) => {
                    self.fail(error.to_string(), capture_error, jobs, open, envelope);
                    return;
                }
            }
        }
        let track_packet = Packet {
            source: self.source,
            samples: resampled.clone(),
            sample_rate: ASR_SAMPLE_RATE,
            pts_us: packet.pts_us,
            arrival_us: packet.arrival_us.saturating_sub(held_back_us),
            resumed: self.pending_resumed,
        };
        if let Err(error) = self.write_track(&track_packet, jobs, open) {
            self.fail(error.to_string(), capture_error, jobs, open, envelope);
            return;
        }
        self.pending_resumed = false;
        envelope.push(
            self.source,
            ms_of(self.fed + self.padded),
            &resampled,
            ASR_SAMPLE_RATE,
        );
        self.feed_asr(&resampled, jobs, open);
    }

    /// Finishes the track writer, creating an empty track that never received
    /// audio, and returns its manifest summary.
    fn finish_writer(mut self, capture_error: &mut Option<String>) -> TrackManifest {
        if let Some(message) = self.interrupted.take() {
            note_error(capture_error, message);
        }
        match self.writer {
            Some(writer) => {
                let pending = writer.manifest().clone();
                match writer.finish() {
                    Ok(manifest) => manifest,
                    Err(error) => {
                        note_error(capture_error, error.to_string());
                        pending
                    }
                }
            }
            None => match crate::track::write_empty_track(&self.path, ASR_SAMPLE_RATE) {
                Ok(manifest) => manifest,
                Err(error) => {
                    note_error(capture_error, error.to_string());
                    TrackManifest {
                        file: self.file.to_owned(),
                        ..TrackManifest::default()
                    }
                }
            },
        }
    }
}

/// Polls every source until stopped or all sources end, writing both tracks
/// and queueing chunks for the transcription worker. After a stop it reads each
/// source once more, so audio captured just before the stop is kept.
fn run_capture(
    sources: SourcePair,
    directory: PathBuf,
    jobs: SyncSender<ChunkJob>,
    stop: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    pause_clock: Arc<PauseClock>,
    levels: Arc<LevelShared>,
) -> CaptureOutcome {
    let SourcePair { microphone, system } = sources;
    let mut pipelines = [
        Pipeline::new(
            Source::Microphone,
            microphone,
            directory.join("microphone.wav"),
            "microphone.wav",
            Arc::clone(&stop),
        ),
        Pipeline::new(
            Source::System,
            system,
            directory.join("system.wav"),
            "system.wav",
            Arc::clone(&stop),
        ),
    ];
    let mut envelope = EchoEnvelope::default();
    let mut capture_error: Option<String> = None;
    let mut jobs_open = true;
    let mut origin_us = None;
    loop {
        let stopping = stop.load(Ordering::Acquire);
        if pipelines.iter().all(|pipeline| pipeline.ended) {
            break;
        }
        let wait = if stopping {
            Duration::ZERO
        } else {
            POLL_INTERVAL
        };
        for pipeline in &mut pipelines {
            if pipeline.ended {
                continue;
            }
            let event = match pipeline.audio.as_mut() {
                Some(audio) => {
                    let event = audio.recv(wait);
                    if pipeline.source == Source::Microphone {
                        levels.warnings.set(audio.warning());
                    }
                    event
                }
                None => {
                    pipeline.ended = true;
                    continue;
                }
            };
            match event {
                SourceEvent::Packet(mut packet) => {
                    if paused.load(Ordering::Acquire) {
                        levels.store(pipeline.source, 0.0);
                        pipeline.interrupted = None;
                        if packet.resumed {
                            pipeline.resampler_stale = true;
                        }
                        continue;
                    }
                    packet.arrival_us = packet
                        .arrival_us
                        .saturating_sub(pause_clock.total_us.load(Ordering::Acquire));
                    pipeline.origin_us = origin_us;
                    pipeline.handle_packet(
                        packet,
                        &mut envelope,
                        &jobs,
                        &mut jobs_open,
                        &levels,
                        &mut capture_error,
                    );
                    let began = |writer: &TrackWriter| writer.manifest().first_arrival_us;
                    origin_us = origin_us.or(pipeline.writer.as_ref().and_then(began));
                }
                SourceEvent::Timeout => {}
                SourceEvent::Interrupted(message) => {
                    pipeline.interrupted = Some(message);
                    levels.store(pipeline.source, 0.0);
                }
                SourceEvent::Failed(message) => {
                    pipeline.fail(
                        message,
                        &mut capture_error,
                        &jobs,
                        &mut jobs_open,
                        &mut envelope,
                    );
                }
                SourceEvent::Ended => {
                    pipeline.finish_audio(&jobs, &mut jobs_open, &mut envelope, &mut capture_error);
                }
            }
        }
        if stopping {
            break;
        }
    }
    for pipeline in &mut pipelines {
        pipeline.finish_audio(&jobs, &mut jobs_open, &mut envelope, &mut capture_error);
    }
    let dropped_chunks: u64 = pipelines
        .iter()
        .map(|pipeline| pipeline.dropped_chunks)
        .sum();
    let mut system_manifest = TrackManifest {
        file: "system.wav".to_owned(),
        ..TrackManifest::default()
    };
    let mut microphone_manifest = TrackManifest {
        file: "microphone.wav".to_owned(),
        ..TrackManifest::default()
    };
    for pipeline in pipelines {
        let source = pipeline.source;
        let manifest = pipeline.finish_writer(&mut capture_error);
        match source {
            Source::System => system_manifest = manifest,
            Source::Microphone => microphone_manifest = manifest,
        }
    }
    CaptureOutcome {
        system: system_manifest,
        microphone: microphone_manifest,
        error: capture_error,
        dropped_chunks,
        envelope,
    }
}

/// Per-track rolling state: how many chunks in a row failed, and whether
/// the circuit breaker has stopped this track (Hex #3662).
#[derive(Default)]
struct TrackRun {
    consecutive_failures: usize,
    stopped: bool,
}

/// A decoded chunk withheld from the transcript because it ends in a
/// question mark: the next same-source chunk may prove the mark invented,
/// so the seam is decoded again as one clip first (Hex #3724).
struct HeldChunk {
    source: Source,
    start_ms: u64,
    end_ms: u64,
    samples: Vec<f32>,
    text: String,
}

/// Publishes one entry to the shared live transcript and the rolling file.
fn publish_entry(
    folder: &MeetingFolder,
    shared_entries: &Mutex<Vec<TranscriptEntry>>,
    entry: TranscriptEntry,
    first_error: &mut Option<String>,
) {
    lock(shared_entries).push(entry.clone());
    if let Err(error) = folder.append_live(&entry) {
        note_error(first_error, format!("live transcript: {error}"));
    }
}

type FactoryLoad = Result<Box<dyn Transcriber>, RecorderError>;

/// Runs the transcriber factory once, preserving errors and panic text.
fn invoke_transcriber_factory(make_transcriber: Arc<Mutex<TranscriberFactory>>) -> FactoryLoad {
    let mut make = lock(&make_transcriber);
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (*make)()));
    match caught {
        Ok(result) => result,
        Err(payload) => Err(RecorderError::Other(format!(
            "transcriber factory panicked: {}",
            panic_message(payload.as_ref())
        ))),
    }
}

/// Starts the factory on its own thread. The transcription thread stays free
/// to drain capture's bounded queue while a slow model load runs.
fn spawn_transcriber_factory(
    make_transcriber: Arc<Mutex<TranscriberFactory>>,
    progress: Arc<TranscriptionProgress>,
) -> Result<Receiver<FactoryLoad>, RecorderError> {
    let (sender, receiver) = mpsc::channel();
    thread::Builder::new()
        .name("sidenote-recorder-transcriber-load".to_owned())
        .spawn(move || {
            progress.note_factory_started();
            let _ = sender.send(invoke_transcriber_factory(make_transcriber));
        })
        .map(|_| receiver)
        .map_err(|error| {
            RecorderError::Other(format!(
                "could not start the transcription factory thread: {error}"
            ))
        })
}

/// The outcome when the factory thread vanished without reporting.
fn missing_factory_load() -> FactoryLoad {
    Err(RecorderError::Other(
        "transcription factory ended without reporting".to_owned(),
    ))
}

/// Moves every ready chunk out of capture's bounded channel into the
/// session FIFO. Returns true when the channel is closed and empty.
fn drain_ready_jobs(jobs: &Receiver<ChunkJob>, pending: &mut ChunkBacklog) -> bool {
    loop {
        match jobs.try_recv() {
            Ok(job) => pending.push_back(job),
            Err(mpsc::TryRecvError::Disconnected) => return true,
            Err(mpsc::TryRecvError::Empty) => return false,
        }
    }
}

/// The transcription outcome for a factory that never produced an engine.
fn transcription_startup_failure(error: RecorderError) -> TranscriptionOutcome {
    let message = format!("transcription engine failed to start: {error}");
    TranscriptionOutcome {
        entries: Vec::new(),
        first_error: Some(message.clone()),
        dropped_error: Some(message),
        warnings: Vec::new(),
    }
}

/// Transcribes queued chunks until the capture thread drops the queue sender,
/// appending each non-empty reading to the live transcript. Entries are
/// shared as they accumulate and each call is caught, so a panicking or
/// failing transcriber keeps earlier entries. An isolated failing chunk is
/// skipped with a manifest warning instead of failing the meeting;
/// transcription for one track stops only after
/// [`MAX_CONSECUTIVE_CHUNK_FAILURES`] failures in a row, and a fatal engine
/// failure (no model, dead worker) stops everything. The meeting fails
/// transcription only when every speech chunk failed or the failure was
/// fatal. Adapted from Hex's rolling resilience (MIT, #3662).
///
/// This one loop owns `jobs` for the whole session. It moves every ready job
/// into `pending` before each decode and continuously while the factory is
/// loading, so capture's bounded channel always has a consumer; order is the
/// original channel order. Past [`BACKLOG_MEMORY_BYTES`] the backlog waits on
/// disk.
fn run_transcription(
    make_transcriber: Arc<Mutex<TranscriberFactory>>,
    jobs: Receiver<ChunkJob>,
    folder: Arc<MeetingFolder>,
    hint: LanguageHint,
    shared_entries: Arc<Mutex<Vec<TranscriptEntry>>>,
    progress: Arc<TranscriptionProgress>,
) -> TranscriptionOutcome {
    let _progress_done = progress.finish_guard();
    let factory = match spawn_transcriber_factory(make_transcriber, Arc::clone(&progress)) {
        Ok(factory) => factory,
        Err(error) => {
            progress.note_factory_done(0);
            return transcription_startup_failure(error);
        }
    };
    let mut pending = ChunkBacklog::new(folder.path(), BACKLOG_MEMORY_BYTES);
    let mut jobs_closed = false;
    let mut transcriber: Option<Box<dyn Transcriber>> = None;
    let mut startup_backlog_remaining = 0_usize;
    let mut first_error: Option<String> = None;
    let mut fatal_error: Option<String> = None;
    let mut warnings: Vec<String> = Vec::new();
    let mut runs = [TrackRun::default(), TrackRun::default()];
    let mut failed_chunks = [0_usize, 0_usize];
    let mut first_failure: [Option<String>; 2] = [None, None];
    let mut attempted = 0_usize;
    let mut decoded_speech = 0_usize;
    let mut held: Option<HeldChunk> = None;
    loop {
        if drain_ready_jobs(&jobs, &mut pending) {
            jobs_closed = true;
        }

        if transcriber.is_none() {
            let result = match factory.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Disconnected) => Some(missing_factory_load()),
                Err(mpsc::TryRecvError::Empty) if jobs_closed => {
                    Some(factory.recv().unwrap_or_else(|_| missing_factory_load()))
                }
                Err(mpsc::TryRecvError::Empty) => None,
            };
            let Some(result) = result else {
                match jobs.recv_timeout(SEND_POLL_INTERVAL) {
                    Ok(job) => pending.push_back(job),
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => jobs_closed = true,
                }
                continue;
            };
            match result {
                Ok(ready) => {
                    if drain_ready_jobs(&jobs, &mut pending) {
                        jobs_closed = true;
                    }
                    startup_backlog_remaining = pending.len();
                    progress.note_factory_done(startup_backlog_remaining);
                    transcriber = Some(ready);
                }
                Err(error) => {
                    progress.note_factory_done(0);
                    return transcription_startup_failure(error);
                }
            }
            continue;
        }

        let Some(job) = pending.pop_front() else {
            if jobs_closed {
                break;
            }
            match jobs.recv() {
                Ok(job) => pending.push_back(job),
                Err(_) => jobs_closed = true,
            }
            continue;
        };
        progress.chunks_taken.fetch_add(1, Ordering::Release);
        let _backlog_job = if startup_backlog_remaining > 0 {
            startup_backlog_remaining -= 1;
            Some(BacklogJobProgress {
                progress: progress.as_ref(),
            })
        } else {
            None
        };
        let job = match job {
            Ok(job) => job,
            Err(lost) => {
                let index = track_index(lost.source);
                attempted += 1;
                failed_chunks[index] += 1;
                note_error(&mut first_error, lost.error.clone());
                first_failure[index].get_or_insert(lost.error);
                if let Some(held_chunk) = held.take() {
                    publish_entry(
                        &folder,
                        &shared_entries,
                        TranscriptEntry {
                            source: held_chunk.source,
                            start_ms: held_chunk.start_ms,
                            end_ms: held_chunk.end_ms,
                            text: held_chunk.text,
                        },
                        &mut first_error,
                    );
                }
                continue;
            }
        };
        let transcriber = transcriber.as_mut().expect("the factory is ready");
        let index = track_index(job.source);
        if fatal_error.is_some() || runs[index].stopped {
            continue;
        }
        if let Some(held_chunk) = held.take() {
            let mut seam_consumed = false;
            if held_chunk.source == job.source && crate::pause_seams::asks_at_seam(&held_chunk.text)
            {
                let mut combined = held_chunk.samples.clone();
                combined.extend(job.samples.iter().copied());
                let seam_chunk = Chunk {
                    samples: &combined,
                    sample_rate: ASR_SAMPLE_RATE,
                    start_ms: held_chunk.start_ms,
                    source: held_chunk.source,
                };
                if drain_ready_jobs(&jobs, &mut pending) {
                    jobs_closed = true;
                }
                let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    transcriber.transcribe(&seam_chunk, &hint)
                }));
                if let Ok(Ok(transcript)) = caught {
                    runs[index].consecutive_failures = 0;
                    let text = transcript.text.trim().to_owned();
                    let unheard = !speech_level(&combined);
                    let text = crate::silence_phrase::drop_silence_phrase(unheard, text);
                    if !text.is_empty() {
                        if transcript.salvaged {
                            warnings.push(format!(
                                "salvaged a truncated {} chunk at {} ms during \
                                 transcription; its text may be incomplete",
                                source_label(held_chunk.source),
                                held_chunk.start_ms
                            ));
                        }
                        if crate::pause_seams::asks_at_seam(&text) {
                            held = Some(HeldChunk {
                                source: held_chunk.source,
                                start_ms: held_chunk.start_ms,
                                end_ms: job.end_ms.max(held_chunk.start_ms),
                                samples: combined,
                                text,
                            });
                        } else {
                            publish_entry(
                                &folder,
                                &shared_entries,
                                TranscriptEntry {
                                    source: held_chunk.source,
                                    start_ms: held_chunk.start_ms,
                                    end_ms: job.end_ms.max(held_chunk.start_ms),
                                    text,
                                },
                                &mut first_error,
                            );
                        }
                        seam_consumed = true;
                    }
                }
            }
            if seam_consumed {
                continue;
            }
            publish_entry(
                &folder,
                &shared_entries,
                TranscriptEntry {
                    source: held_chunk.source,
                    start_ms: held_chunk.start_ms,
                    end_ms: held_chunk.end_ms,
                    text: held_chunk.text,
                },
                &mut first_error,
            );
        }
        attempted += 1;
        let chunk = Chunk {
            samples: &job.samples,
            sample_rate: ASR_SAMPLE_RATE,
            start_ms: job.start_ms,
            source: job.source,
        };
        if drain_ready_jobs(&jobs, &mut pending) {
            jobs_closed = true;
        }
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            transcriber.transcribe(&chunk, &hint)
        }));
        match caught {
            Err(payload) => {
                let message = format!(
                    "transcription failed (panicked): {}",
                    panic_message(payload.as_ref())
                );
                note_error(&mut first_error, message.clone());
                note_chunk_failure(
                    job.source,
                    &message,
                    &mut runs,
                    &mut failed_chunks,
                    &mut first_failure,
                );
            }
            Ok(Err(error)) => {
                let message = error.to_string();
                note_error(&mut first_error, message.clone());
                if fatal_transcribe_error(&error) {
                    note_error(&mut fatal_error, message);
                    continue;
                }
                note_chunk_failure(
                    job.source,
                    &message,
                    &mut runs,
                    &mut failed_chunks,
                    &mut first_failure,
                );
            }
            Ok(Ok(transcript)) => {
                runs[index].consecutive_failures = 0;
                let text = transcript.text.trim().to_owned();
                let unheard = !speech_level(&job.samples);
                let text = crate::silence_phrase::drop_silence_phrase(unheard, text);
                if text.is_empty() {
                    if transcript.salvaged {
                        warnings.push(format!(
                            "could not transcribe a {} chunk at {} ms; its audio is kept",
                            source_label(job.source),
                            job.start_ms
                        ));
                    }
                    continue;
                }
                if crate::announcements::is_call_announcement(job.source, job.start_ms, &text) {
                    continue;
                }
                if transcript.salvaged {
                    warnings.push(format!(
                        "salvaged a truncated {} chunk at {} ms during transcription; \
                         its text may be incomplete",
                        source_label(job.source),
                        job.start_ms
                    ));
                }
                decoded_speech += 1;
                if crate::pause_seams::asks_at_seam(&text) {
                    held = Some(HeldChunk {
                        source: job.source,
                        start_ms: job.start_ms,
                        end_ms: job.end_ms.max(job.start_ms),
                        samples: job.samples.clone(),
                        text,
                    });
                    continue;
                }
                publish_entry(
                    &folder,
                    &shared_entries,
                    TranscriptEntry {
                        source: job.source,
                        start_ms: job.start_ms,
                        end_ms: job.end_ms.max(job.start_ms),
                        text,
                    },
                    &mut first_error,
                );
            }
        }
    }
    if let Some(held_chunk) = held {
        publish_entry(
            &folder,
            &shared_entries,
            TranscriptEntry {
                source: held_chunk.source,
                start_ms: held_chunk.start_ms,
                end_ms: held_chunk.end_ms,
                text: held_chunk.text,
            },
            &mut first_error,
        );
    }
    let total_failed: usize = failed_chunks.iter().sum();
    for (index, source) in [Source::System, Source::Microphone].into_iter().enumerate() {
        if failed_chunks[index] > 0 {
            let noun = if failed_chunks[index] == 1 {
                "chunk"
            } else {
                "chunks"
            };
            let detail = first_failure[index]
                .as_deref()
                .unwrap_or("transcription failed");
            warnings.push(format!(
                "skipped {} {} audio {} during transcription: {}",
                failed_chunks[index],
                source_label(source),
                noun,
                detail
            ));
        }
    }
    let dropped_error = if let Some(fatal) = fatal_error {
        Some(fatal)
    } else if attempted > 0 && decoded_speech == 0 && total_failed > 0 {
        first_error.clone()
    } else {
        None
    };
    TranscriptionOutcome {
        entries: lock(&shared_entries).clone(),
        first_error,
        dropped_error,
        warnings,
    }
}

/// One failed chunk on `source`: counts it, remembers the first root cause
/// for the warning, and trips the per-track circuit breaker after
/// [`MAX_CONSECUTIVE_CHUNK_FAILURES`] in a row.
fn note_chunk_failure(
    source: Source,
    message: &str,
    runs: &mut [TrackRun; 2],
    failed_chunks: &mut [usize; 2],
    first_failure: &mut [Option<String>; 2],
) {
    let index = track_index(source);
    failed_chunks[index] += 1;
    if first_failure[index].is_none() {
        first_failure[index] = Some(message.to_owned());
    }
    runs[index].consecutive_failures += 1;
    if runs[index].consecutive_failures >= MAX_CONSECUTIVE_CHUNK_FAILURES {
        runs[index].stopped = true;
    }
}

/// Whether any frame of `samples` rises to speech over its own noise
/// floor (the recorder's [`SpeechFrames`] classifier; Hex `speech_level`,
/// MIT, #3502/#3575).
fn speech_level(samples: &[f32]) -> bool {
    let mut frames = SpeechFrames::default();
    samples
        .as_chunks::<FRAME_SAMPLES>()
        .0
        .iter()
        .any(|frame| frames.classify(frame).speech)
}

/// Which rolling slot a source uses.
fn track_index(source: Source) -> usize {
    match source {
        Source::System => 0,
        Source::Microphone => 1,
    }
}

/// The track label Hex's finalize warnings use (`system` / `microphone`).
fn source_label(source: Source) -> &'static str {
    match source {
        Source::System => "system",
        Source::Microphone => "microphone",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::FixtureSource;
    use crate::transcriber::{TranscribeError, Transcript};

    fn backlog_job(index: usize, samples: usize) -> ChunkJob {
        ChunkJob {
            source: [Source::System, Source::Microphone][index % 2],
            start_ms: index as u64 * 1_000,
            end_ms: index as u64 * 1_000 + 500,
            samples: vec![0.25 + index as f32 / 1_024.0; samples],
        }
    }

    /// Capture delivers three chunks for each one transcribed.
    #[test]
    fn backlog_stays_within_its_memory_limit_and_keeps_every_chunk_in_order() {
        let root = tempfile::tempdir().unwrap();
        let limit = 4 * 100 * size_of::<f32>();
        let mut backlog = ChunkBacklog::new(root.path(), limit);
        let mut popped = 0;
        let mut pop = |backlog: &mut ChunkBacklog| {
            let job = backlog.pop_front().unwrap().ok().unwrap();
            let expected = backlog_job(popped, 100);
            assert_eq!(job.source, expected.source);
            assert_eq!(
                (job.start_ms, job.end_ms),
                (expected.start_ms, expected.end_ms)
            );
            assert_eq!(job.samples, expected.samples);
            popped += 1;
        };
        for index in 0..60 {
            backlog.push_back(backlog_job(index, 100));
            let resident: usize = backlog
                .memory
                .iter()
                .map(ChunkBacklog::resident_bytes)
                .sum();
            assert_eq!(resident, backlog.memory_bytes);
            assert!(resident <= limit, "{resident} resident bytes");
            if index % 3 == 2 {
                pop(&mut backlog);
            }
        }
        assert_eq!(backlog.len(), 40);
        assert!(!backlog.spooled.is_empty());
        while backlog.len() > 0 {
            pop(&mut backlog);
        }
        assert_eq!(popped, 60);
        assert!(backlog.pop_front().is_none());
        let file = backlog.file.as_ref().unwrap();
        assert_eq!(
            file.metadata().unwrap().len(),
            0,
            "a drained spool is empty"
        );
        backlog.push_back(backlog_job(60, 100));
        assert!(backlog.spooled.is_empty(), "a drained backlog uses memory");
        drop(backlog);
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_failed_spool_reports_the_lost_chunk_in_order_without_using_memory() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("missing");
        let mut backlog = ChunkBacklog::new(&folder, 100 * size_of::<f32>());
        for index in 0..2 {
            backlog.push_back(backlog_job(index, 100));
        }
        fs::create_dir(&folder).unwrap();
        backlog.push_back(backlog_job(2, 100));
        assert_eq!(backlog.memory.len(), 1);
        assert_eq!(backlog.pop_front().unwrap().ok().unwrap().start_ms, 0);
        let lost = backlog.pop_front().unwrap().err().unwrap();
        assert_eq!(lost.source, Source::Microphone);
        assert!(
            lost.error.starts_with("could not spool audio"),
            "{}",
            lost.error
        );
        assert_eq!(backlog.pop_front().unwrap().ok().unwrap().start_ms, 2_000);
    }

    fn backlog_folder(root: &Path) -> Arc<MeetingFolder> {
        let manifest = MeetingManifest {
            schema_version: SCHEMA_VERSION,
            id: "100-1".to_owned(),
            title: "Backlog".to_owned(),
            status: MeetingStatus::Recording,
            created_at_ms: 100,
            ended_at_ms: None,
            duration_ms: None,
            system: TrackManifest::default(),
            microphone: TrackManifest::default(),
            error: None,
            app: None,
            tags: Vec::new(),
            extra: serde_json::Map::new(),
        };
        Arc::new(MeetingFolder::create(root, &manifest).unwrap())
    }

    /// Asks a question in its first chunk, then unblocks the spool and sends
    /// one more chunk.
    struct UnblocksSpool {
        blocker: PathBuf,
        jobs: Option<SyncSender<ChunkJob>>,
        next: Option<ChunkJob>,
    }

    impl Transcriber for UnblocksSpool {
        fn id(&self) -> &str {
            "unblocks-spool-test"
        }

        fn supports(&self, _language: &str) -> bool {
            true
        }

        fn transcribe(
            &mut self,
            chunk: &Chunk<'_>,
            _hint: &LanguageHint,
        ) -> Result<Transcript, TranscribeError> {
            let text = format!("{} samples", chunk.samples.len());
            let Some(jobs) = self.jobs.take() else {
                return Ok(Transcript {
                    text,
                    ..Transcript::default()
                });
            };
            fs::remove_dir(&self.blocker).unwrap();
            jobs.send(self.next.take().unwrap()).unwrap();
            Ok(Transcript {
                text: format!("{text}?"),
                ..Transcript::default()
            })
        }
    }

    #[test]
    fn a_held_question_is_not_joined_across_a_lost_chunk() {
        let root = tempfile::tempdir().unwrap();
        let folder = backlog_folder(root.path());
        let blocker = folder.path().join("transcription-backlog.tmp");
        fs::create_dir(&blocker).unwrap();
        let (sender, receiver) = mpsc::sync_channel(CHUNK_QUEUE_CAPACITY);
        sender.send(backlog_job(0, 100)).unwrap();
        sender
            .send(backlog_job(2, BACKLOG_MEMORY_BYTES / size_of::<f32>()))
            .unwrap();
        let mut transcriber = Some(UnblocksSpool {
            blocker,
            jobs: Some(sender),
            next: Some(backlog_job(4, 200)),
        });
        let outcome = run_transcription(
            Arc::new(Mutex::new(Box::new(move || {
                Ok(Box::new(transcriber.take().unwrap()) as Box<dyn Transcriber>)
            }))),
            receiver,
            folder,
            LanguageHint::default(),
            Arc::new(Mutex::new(Vec::new())),
            Arc::new(TranscriptionProgress::new()),
        );
        let entries: Vec<_> = outcome
            .entries
            .iter()
            .map(|entry| (entry.start_ms, entry.end_ms, entry.text.as_str()))
            .collect();
        assert_eq!(
            entries,
            [(0, 500, "100 samples?"), (4_000, 4_500, "200 samples")]
        );
        assert_eq!(outcome.warnings.len(), 1, "{:?}", outcome.warnings);
        assert!(outcome.warnings[0].starts_with("skipped 1 system audio chunk"));
    }

    #[test]
    fn transcription_reads_every_chunk_of_a_backlog_past_the_memory_limit() {
        let root = tempfile::tempdir().unwrap();
        let folder = backlog_folder(root.path());
        let samples = BACKLOG_MEMORY_BYTES / size_of::<f32>() / 4;
        let (sender, receiver) = mpsc::sync_channel(CHUNK_QUEUE_CAPACITY);
        for index in 0..6 {
            sender.send(backlog_job(index, samples)).unwrap();
        }
        drop(sender);
        let outcome = run_transcription(
            Arc::new(Mutex::new(Box::new(|| {
                Ok(Box::new(FakeTranscriber) as Box<dyn Transcriber>)
            }))),
            receiver,
            folder,
            LanguageHint::default(),
            Arc::new(Mutex::new(Vec::new())),
            Arc::new(TranscriptionProgress::new()),
        );
        let starts: Vec<u64> = outcome.entries.iter().map(|entry| entry.start_ms).collect();
        assert_eq!(starts, [0, 1_000, 2_000, 3_000, 4_000, 5_000]);
        assert!(outcome.warnings.is_empty(), "{:?}", outcome.warnings);
        assert_eq!(outcome.dropped_error, None);
    }

    fn fake_speech_transcript(chunk: &Chunk<'_>) -> Transcript {
        if chunk.samples.iter().all(|sample| sample.abs() < 0.01) {
            return Transcript::default();
        }
        let source = match chunk.source {
            Source::System => "system",
            Source::Microphone => "microphone",
        };
        let end_ms =
            chunk.start_ms + chunk.samples.len() as u64 * 1_000 / u64::from(ASR_SAMPLE_RATE);
        Transcript {
            text: format!("speech {source} {}-{end_ms}", chunk.start_ms),
            ..Transcript::default()
        }
    }

    /// A transcriber that reads non-silent audio as speech on its own track.
    struct FakeTranscriber;

    impl Transcriber for FakeTranscriber {
        fn id(&self) -> &str {
            "fake-test"
        }

        fn supports(&self, _language: &str) -> bool {
            true
        }

        fn transcribe(
            &mut self,
            chunk: &Chunk<'_>,
            _hint: &LanguageHint,
        ) -> Result<Transcript, TranscribeError> {
            Ok(fake_speech_transcript(chunk))
        }
    }

    /// Packet credits let a test produce exactly one new chunk of audio during
    /// each transcription call, without timing sleeps.
    struct CaptureCredits {
        state: Mutex<CaptureCreditState>,
        changed: Condvar,
        total_packets: usize,
    }

    struct CaptureCreditState {
        credits: usize,
        produced: usize,
        waiting: bool,
    }

    impl CaptureCredits {
        fn new(total_packets: usize) -> Self {
            Self {
                state: Mutex::new(CaptureCreditState {
                    credits: 0,
                    produced: 0,
                    waiting: false,
                }),
                changed: Condvar::new(),
                total_packets,
            }
        }

        fn wait_for_packet_credit(&self) {
            let mut state = lock(&self.state);
            loop {
                if state.credits > 0 {
                    state.credits -= 1;
                    return;
                }
                if !state.waiting {
                    state.waiting = true;
                    self.changed.notify_all();
                }
                state = self
                    .changed
                    .wait(state)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            }
        }

        fn note_packet(&self) {
            let mut state = lock(&self.state);
            state.produced += 1;
            drop(state);
            self.changed.notify_all();
        }

        fn grant_and_wait_for_production(&self, packets: usize) {
            let mut state = lock(&self.state);
            let target = state
                .produced
                .saturating_add(packets)
                .min(self.total_packets);
            state.credits = state.credits.saturating_add(packets);
            self.changed.notify_all();
            while state.produced < target {
                state = self
                    .changed
                    .wait(state)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            }
        }

        fn wait_until_waiting(&self, timeout: Duration) -> bool {
            let deadline = Instant::now() + timeout;
            let mut state = lock(&self.state);
            while !state.waiting {
                let now = Instant::now();
                if now >= deadline {
                    return false;
                }
                let (next, _) = self
                    .changed
                    .wait_timeout(state, deadline - now)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                state = next;
            }
            true
        }
    }

    /// A fixture that plays its first packets freely, then only when the
    /// transcriber grants credit for another packet.
    struct CreditFixtureSource {
        inner: FixtureSource,
        credits: Arc<CaptureCredits>,
        initial_free_packets: usize,
        packets_seen: usize,
        finished: mpsc::Sender<()>,
        announced: bool,
    }

    impl AudioSource for CreditFixtureSource {
        fn source(&self) -> Source {
            self.inner.source()
        }

        fn recv(&mut self, timeout: Duration) -> SourceEvent {
            if self.packets_seen >= self.initial_free_packets
                && self.packets_seen < self.credits.total_packets
            {
                self.credits.wait_for_packet_credit();
            }
            let event = self.inner.recv(timeout);
            match &event {
                SourceEvent::Packet(_) => {
                    self.packets_seen += 1;
                    self.credits.note_packet();
                }
                SourceEvent::Ended if !self.announced => {
                    self.announced = true;
                    let _ = self.finished.send(());
                }
                _ => {}
            }
            event
        }

        fn stop(&mut self) {
            self.inner.stop();
        }
    }

    /// A transcriber whose every call waits while capture produces one more
    /// packet batch, modeling a slow engine whose input keeps arriving.
    struct CreditPacedTranscriber {
        credits: Arc<CaptureCredits>,
        packets_per_chunk: usize,
    }

    impl Transcriber for CreditPacedTranscriber {
        fn id(&self) -> &str {
            "credit-paced-test"
        }

        fn supports(&self, _language: &str) -> bool {
            true
        }

        fn transcribe(
            &mut self,
            chunk: &Chunk<'_>,
            _hint: &LanguageHint,
        ) -> Result<Transcript, TranscribeError> {
            self.credits
                .grant_and_wait_for_production(self.packets_per_chunk);
            Ok(fake_speech_transcript(chunk))
        }
    }

    /// A source that records the moment it delivered its failure.
    struct FailingSource {
        delivered: Arc<AtomicBool>,
        failed: bool,
    }

    impl AudioSource for FailingSource {
        fn source(&self) -> Source {
            Source::Microphone
        }

        fn recv(&mut self, _timeout: Duration) -> SourceEvent {
            if self.failed {
                return SourceEvent::Ended;
            }
            self.failed = true;
            self.delivered.store(true, Ordering::Release);
            SourceEvent::Failed("microphone device died".to_owned())
        }

        fn stop(&mut self) {
            self.failed = true;
        }
    }

    fn fixture_recorder(
        root: &Path,
        microphone: Option<Box<dyn AudioSource>>,
        system: Option<Box<dyn AudioSource>>,
    ) -> NativeRecorder {
        let mut microphone_slot = microphone;
        let mut system_slot = system;
        NativeRecorder::with_factories(
            root.to_path_buf(),
            Box::new(|| Ok(Box::new(FakeTranscriber) as Box<dyn Transcriber>)),
            Box::new(move |_request, _clock| {
                Ok(SourcePair {
                    microphone: microphone_slot.take(),
                    system: system_slot.take(),
                })
            }),
        )
    }

    fn read_manifest(folder: &Path) -> MeetingManifest {
        serde_json::from_str(&fs::read_to_string(folder.join("manifest.json")).unwrap()).unwrap()
    }

    fn wait_until(description: &str, mut condition: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !condition() {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {description}"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn wav_samples(path: &Path) -> u64 {
        match hound::WavReader::open(path) {
            Ok(reader) => u64::from(reader.len()),
            Err(_) => 0,
        }
    }

    #[test]
    fn start_to_stop_writes_a_folder_that_passes_ingest() {
        let root = tempfile::tempdir().unwrap();
        let microphone_audio =
            crate::segment::tests::utterance(&[(4_000, 1_000), (2_000, 0)], -70.0);
        let system_audio = vec![0.2_f32; 32_000];
        let recorder = fixture_recorder(
            root.path(),
            Some(Box::new(FixtureSource::new(
                Source::Microphone,
                ASR_SAMPLE_RATE,
                &microphone_audio,
                1_600,
            ))),
            Some(Box::new(FixtureSource::new(
                Source::System,
                ASR_SAMPLE_RATE,
                &system_audio,
                1_600,
            ))),
        );
        assert_eq!(recorder.availability(), Availability::Ready);
        let request = StartRequest {
            title: Some("Session test".to_owned()),
            microphone: None,
            system_audio: true,
            ..StartRequest::default()
        };
        let id = recorder.start(&request).unwrap();
        assert_eq!(
            recorder.status().unwrap(),
            RecorderStatus::Recording {
                id: id.clone(),
                started_at_ms: read_manifest(&root.path().join(id.as_str())).created_at_ms,
            }
        );
        assert!(recorder.levels().unwrap().is_some());
        let folder = root.path().join(id.as_str());
        wait_until("both fixture tracks to be written", || {
            wav_samples(&folder.join("microphone.wav")) == microphone_audio.len() as u64
                && wav_samples(&folder.join("system.wav")) == system_audio.len() as u64
        });
        let report = recorder.stop(&id).unwrap();
        assert_eq!(report.id, id);
        assert!(report.duration_ms.is_some());
        assert_eq!(recorder.status().unwrap(), RecorderStatus::Idle);
        assert_eq!(recorder.levels().unwrap(), None);
        assert_eq!(
            recorder.stop(&id).unwrap(),
            report,
            "repeated stop is idempotent"
        );
        let unknown = RecordingId::new("999-1").unwrap();
        assert!(matches!(
            recorder.stop(&unknown),
            Err(RecorderError::NotRecording)
        ));

        let manifest = read_manifest(&folder);
        assert_eq!(manifest.id, id.as_str());
        assert_eq!(manifest.title, "Session test");
        assert_eq!(manifest.status, MeetingStatus::Complete);
        assert_eq!(manifest.error, None);
        assert_eq!(manifest.schema_version, SCHEMA_VERSION);
        assert!(manifest.ended_at_ms.is_some());
        assert!(manifest.duration_ms.is_some());
        assert_eq!(manifest.microphone.file, "microphone.wav");
        assert_eq!(manifest.microphone.sample_rate, Some(ASR_SAMPLE_RATE));
        assert_eq!(manifest.microphone.samples, microphone_audio.len() as u64);
        assert_eq!(manifest.system.file, "system.wav");
        assert_eq!(manifest.system.sample_rate, Some(ASR_SAMPLE_RATE));
        assert_eq!(manifest.system.samples, system_audio.len() as u64);

        for file in ["microphone.wav", "system.wav"] {
            let wav = hound::WavReader::open(folder.join(file)).unwrap();
            assert_eq!(wav.spec().sample_rate, ASR_SAMPLE_RATE);
            assert_eq!(wav.spec().channels, 1);
            assert_eq!(wav.spec().bits_per_sample, 16);
        }
        let transcript_text = fs::read_to_string(folder.join("transcript.ndjson")).unwrap();
        let entries: Vec<TranscriptEntry> = transcript_text
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert!(!entries.is_empty());
        assert!(entries.iter().all(|entry| !entry.text.is_empty()));
        assert!(
            entries
                .iter()
                .any(|entry| entry.source == Source::Microphone
                    && entry.text.starts_with("speech microphone"))
        );
        assert!(
            entries
                .iter()
                .any(|entry| entry.source == Source::System
                    && entry.text.starts_with("speech system"))
        );
        let live_text = fs::read_to_string(folder.join("transcript.rolling.ndjson")).unwrap();
        assert!(!live_text.trim().is_empty());
    }

    #[test]
    fn a_microphone_failure_finishes_failed_with_the_error_in_the_manifest() {
        let root = tempfile::tempdir().unwrap();
        let delivered = Arc::new(AtomicBool::new(false));
        let recorder = fixture_recorder(
            root.path(),
            Some(Box::new(FailingSource {
                delivered: Arc::clone(&delivered),
                failed: false,
            })),
            None,
        );
        let id = recorder
            .start(&StartRequest {
                title: Some("Failing mic".to_owned()),
                microphone: None,
                system_audio: false,
                ..StartRequest::default()
            })
            .unwrap();
        wait_until("the microphone failure to be delivered", || {
            delivered.load(Ordering::Acquire)
        });
        recorder.stop(&id).unwrap();
        assert_eq!(recorder.status().unwrap(), RecorderStatus::Idle);

        let folder = root.path().join(id.as_str());
        let manifest = read_manifest(&folder);
        assert_eq!(manifest.status, MeetingStatus::Failed);
        let error = manifest.error.as_deref().unwrap();
        assert!(error.contains("microphone device died"), "{error}");
        assert_eq!(manifest.microphone.samples, 0);
        assert_eq!(manifest.system.samples, 0);
        for file in ["microphone.wav", "system.wav"] {
            let wav = hound::WavReader::open(folder.join(file)).unwrap();
            assert_eq!(wav.len(), 0, "{file}");
        }
        assert!(folder.join("transcript.ndjson").exists());
    }

    /// A transcriber that answers once, then panics on later chunks.
    struct PanickingTranscriber {
        calls: Arc<std::sync::atomic::AtomicU32>,
    }

    impl Transcriber for PanickingTranscriber {
        fn id(&self) -> &str {
            "panicking-test"
        }

        fn supports(&self, _language: &str) -> bool {
            true
        }

        fn transcribe(
            &mut self,
            chunk: &Chunk<'_>,
            _hint: &LanguageHint,
        ) -> Result<Transcript, TranscribeError> {
            if chunk.samples.iter().all(|sample| sample.abs() < 0.01) {
                return Ok(Transcript::default());
            }
            let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            if call > 1 {
                panic!("transcriber exploded");
            }
            Ok(Transcript {
                text: "first speech answer".to_owned(),
                ..Transcript::default()
            })
        }
    }

    /// A transcriber that fails every non-silent chunk.
    struct ErrorTranscriber;

    impl Transcriber for ErrorTranscriber {
        fn id(&self) -> &str {
            "error-test"
        }

        fn supports(&self, _language: &str) -> bool {
            true
        }

        fn transcribe(
            &mut self,
            chunk: &Chunk<'_>,
            _hint: &LanguageHint,
        ) -> Result<Transcript, TranscribeError> {
            if chunk.samples.iter().all(|sample| sample.abs() < 0.01) {
                return Ok(Transcript::default());
            }
            Err(TranscribeError::Engine("boom".to_owned()))
        }
    }

    /// A transcriber scripted by speech-chunk call number: the calls in
    /// `fail_calls` fail with `Engine("boom at the cap")`, every other
    /// non-silent chunk answers `chunk <n>`.
    struct FailCallsTranscriber {
        calls: Arc<std::sync::atomic::AtomicU32>,
        fail_calls: &'static [u32],
    }

    impl Transcriber for FailCallsTranscriber {
        fn id(&self) -> &str {
            "fail-calls-test"
        }

        fn supports(&self, _language: &str) -> bool {
            true
        }

        fn transcribe(
            &mut self,
            chunk: &Chunk<'_>,
            _hint: &LanguageHint,
        ) -> Result<Transcript, TranscribeError> {
            if chunk.samples.iter().all(|sample| sample.abs() < 0.01) {
                return Ok(Transcript::default());
            }
            let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            if self.fail_calls.contains(&call) {
                return Err(TranscribeError::Engine(
                    "transcription failed: output truncated at the 512-token cap".to_owned(),
                ));
            }
            Ok(Transcript {
                text: format!("chunk {call}"),
                ..Transcript::default()
            })
        }
    }

    /// Fails every microphone chunk, answers system chunks, and counts the
    /// microphone calls so the circuit breaker can be observed.
    struct FailMicrophoneTranscriber {
        microphone_calls: Arc<std::sync::atomic::AtomicU32>,
    }

    impl Transcriber for FailMicrophoneTranscriber {
        fn id(&self) -> &str {
            "fail-microphone-test"
        }

        fn supports(&self, _language: &str) -> bool {
            true
        }

        fn transcribe(
            &mut self,
            chunk: &Chunk<'_>,
            _hint: &LanguageHint,
        ) -> Result<Transcript, TranscribeError> {
            if chunk.samples.iter().all(|sample| sample.abs() < 0.01) {
                return Ok(Transcript::default());
            }
            if chunk.source == Source::Microphone {
                self.microphone_calls.fetch_add(1, Ordering::SeqCst);
                return Err(TranscribeError::Engine("boom".to_owned()));
            }
            Ok(Transcript {
                text: "system speech".to_owned(),
                ..Transcript::default()
            })
        }
    }

    /// Answers every non-silent chunk as a salvaged partial with this text.
    struct SalvagingTranscriber(&'static str);

    impl Transcriber for SalvagingTranscriber {
        fn id(&self) -> &str {
            "salvaging-test"
        }

        fn supports(&self, _language: &str) -> bool {
            true
        }

        fn transcribe(
            &mut self,
            chunk: &Chunk<'_>,
            _hint: &LanguageHint,
        ) -> Result<Transcript, TranscribeError> {
            if chunk.samples.iter().all(|sample| sample.abs() < 0.01) {
                return Ok(Transcript::default());
            }
            Ok(Transcript {
                text: self.0.to_owned(),
                salvaged: true,
                ..Transcript::default()
            })
        }
    }

    /// Fails fatally (no model) on the first speech chunk, counting calls.
    struct FatalTranscriber {
        calls: Arc<std::sync::atomic::AtomicU32>,
    }

    impl Transcriber for FatalTranscriber {
        fn id(&self) -> &str {
            "fatal-test"
        }

        fn supports(&self, _language: &str) -> bool {
            true
        }

        fn transcribe(
            &mut self,
            chunk: &Chunk<'_>,
            _hint: &LanguageHint,
        ) -> Result<Transcript, TranscribeError> {
            if chunk.samples.iter().all(|sample| sample.abs() < 0.01) {
                return Ok(Transcript::default());
            }
            self.calls.fetch_add(1, Ordering::SeqCst);
            Err(TranscribeError::ModelUnavailable("no model".to_owned()))
        }
    }

    /// Invents "Thank you." for a digital-silence chunk, like Whisper on
    /// trailing silence; answers real chunks normally.
    struct QuietPhraseTranscriber;

    impl Transcriber for QuietPhraseTranscriber {
        fn id(&self) -> &str {
            "quiet-phrase-test"
        }

        fn supports(&self, _language: &str) -> bool {
            true
        }

        fn transcribe(
            &mut self,
            chunk: &Chunk<'_>,
            _hint: &LanguageHint,
        ) -> Result<Transcript, TranscribeError> {
            if chunk.samples.iter().all(|sample| sample.abs() < 0.01) {
                return Ok(Transcript {
                    text: "Thank you.".to_owned(),
                    ..Transcript::default()
                });
            }
            Ok(Transcript {
                text: "real speech".to_owned(),
                ..Transcript::default()
            })
        }
    }

    /// Scripted seam transcriber: the first speech chunk gains an
    /// invented question mark, the seam re-decode (the combined clip,
    /// longer than any single piece) answers as one sentence, and later
    /// chunks answer `later <n>`.
    struct SeamTranscriber {
        calls: Arc<std::sync::atomic::AtomicU32>,
    }

    impl Transcriber for SeamTranscriber {
        fn id(&self) -> &str {
            "seam-test"
        }

        fn supports(&self, _language: &str) -> bool {
            true
        }

        fn transcribe(
            &mut self,
            chunk: &Chunk<'_>,
            _hint: &LanguageHint,
        ) -> Result<Transcript, TranscribeError> {
            if chunk.samples.iter().all(|sample| sample.abs() < 0.01) {
                return Ok(Transcript::default());
            }
            let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            let text = match call {
                1 => "Can you check whether the backup finished?".to_owned(),
                2 => "Can you check whether the backup finished and then \
                      send me the log."
                    .to_owned(),
                _ => format!("later {call}"),
            };
            Ok(Transcript {
                text,
                ..Transcript::default()
            })
        }
    }

    /// Scripted empty-seam transcriber: the first speech chunk gains an
    /// invented question mark, the combined seam re-decode answers empty,
    /// and the current chunk decoded on its own answers distinctly.
    struct EmptySeamTranscriber {
        calls: Arc<std::sync::atomic::AtomicU32>,
    }

    impl Transcriber for EmptySeamTranscriber {
        fn id(&self) -> &str {
            "empty-seam-test"
        }

        fn supports(&self, _language: &str) -> bool {
            true
        }

        fn transcribe(
            &mut self,
            chunk: &Chunk<'_>,
            _hint: &LanguageHint,
        ) -> Result<Transcript, TranscribeError> {
            if chunk.samples.iter().all(|sample| sample.abs() < 0.01) {
                return Ok(Transcript::default());
            }
            let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            let text = match call {
                1 => "Can you check whether the backup finished?".to_owned(),
                2 => String::new(),
                3 => "the current chunk on its own".to_owned(),
                _ => format!("later {call}"),
            };
            Ok(Transcript {
                text,
                ..Transcript::default()
            })
        }
    }

    /// Answers the first speech chunk with Slack's call-start
    /// announcement, later chunks normally.
    struct AnnouncementTranscriber {
        calls: Arc<std::sync::atomic::AtomicU32>,
    }

    impl Transcriber for AnnouncementTranscriber {
        fn id(&self) -> &str {
            "announcement-test"
        }

        fn supports(&self, _language: &str) -> bool {
            true
        }

        fn transcribe(
            &mut self,
            chunk: &Chunk<'_>,
            _hint: &LanguageHint,
        ) -> Result<Transcript, TranscribeError> {
            if chunk.samples.iter().all(|sample| sample.abs() < 0.01) {
                return Ok(Transcript::default());
            }
            let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            let text = if call == 1 {
                "AI notes and transcription on."
            } else {
                "real speech"
            };
            Ok(Transcript {
                text: text.to_owned(),
                ..Transcript::default()
            })
        }
    }

    /// Gives both tracks the same sentence, so the microphone turn is a
    /// verbatim echo of the system turn.
    struct EchoTranscriber;

    impl Transcriber for EchoTranscriber {
        fn id(&self) -> &str {
            "echo-test"
        }

        fn supports(&self, _language: &str) -> bool {
            true
        }

        fn transcribe(
            &mut self,
            chunk: &Chunk<'_>,
            _hint: &LanguageHint,
        ) -> Result<Transcript, TranscribeError> {
            if chunk.samples.iter().all(|sample| sample.abs() < 0.01) {
                return Ok(Transcript::default());
            }
            Ok(Transcript {
                text: "Please send the revised release checklist tomorrow.".to_owned(),
                ..Transcript::default()
            })
        }
    }

    /// A transcriber that blocks until the test releases it, and reports when
    /// its worker has dropped it (the worker's last act).
    struct BlockingTranscriber {
        release: Arc<(Mutex<bool>, Condvar)>,
        exited: mpsc::Sender<()>,
    }

    impl Drop for BlockingTranscriber {
        fn drop(&mut self) {
            let _ = self.exited.send(());
        }
    }

    /// A rendezvous that lets a test hold a source at its end-of-stream:
    /// the source marks `reached`, then waits for the test to `open` it.
    struct EndGate {
        state: Mutex<(bool, bool)>,
        changed: Condvar,
    }

    impl EndGate {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                state: Mutex::new((false, false)),
                changed: Condvar::new(),
            })
        }

        fn reach_and_wait(&self) {
            let mut state = lock(&self.state);
            state.0 = true;
            self.changed.notify_all();
            while !state.1 {
                state = self
                    .changed
                    .wait(state)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            }
        }

        fn reached(&self) -> bool {
            lock(&self.state).0
        }

        fn open(&self) {
            lock(&self.state).1 = true;
            self.changed.notify_all();
        }
    }

    /// A fixture source that delivers all its audio, then holds its
    /// end-of-stream until the test opens the gate, so the capture thread
    /// cannot finish until the test says so.
    struct HeldEndSource {
        inner: FixtureSource,
        gate: Arc<EndGate>,
    }

    impl AudioSource for HeldEndSource {
        fn source(&self) -> Source {
            self.inner.source()
        }

        fn recv(&mut self, timeout: Duration) -> SourceEvent {
            let event = self.inner.recv(timeout);
            if event == SourceEvent::Ended {
                self.gate.reach_and_wait();
            }
            event
        }

        fn stop(&mut self) {
            self.inner.stop();
        }
    }

    impl Transcriber for BlockingTranscriber {
        fn id(&self) -> &str {
            "blocking-test"
        }

        fn supports(&self, _language: &str) -> bool {
            true
        }

        fn transcribe(
            &mut self,
            _chunk: &Chunk<'_>,
            _hint: &LanguageHint,
        ) -> Result<Transcript, TranscribeError> {
            let (lock, ready) = &*self.release;
            let mut released = lock.lock().unwrap();
            while !*released {
                released = ready.wait(released).unwrap();
            }
            Ok(Transcript::default())
        }
    }

    /// A source that never delivers audio.
    struct BlockingSource;

    impl AudioSource for BlockingSource {
        fn source(&self) -> Source {
            Source::Microphone
        }

        fn recv(&mut self, timeout: Duration) -> SourceEvent {
            thread::sleep(timeout);
            SourceEvent::Timeout
        }

        fn stop(&mut self) {}
    }

    /// A source that delivers one packet, proves the capture thread reached the
    /// poll after it, then waits for the test to let the stream end.
    struct GatedPacketSource {
        sent_packet: bool,
        announced: bool,
        capture_seen: mpsc::Sender<()>,
        release: Arc<(Mutex<bool>, Condvar)>,
    }

    impl GatedPacketSource {
        fn new(capture_seen: mpsc::Sender<()>, release: Arc<(Mutex<bool>, Condvar)>) -> Self {
            Self {
                sent_packet: false,
                announced: false,
                capture_seen,
                release,
            }
        }

        fn wait_for_release(&self) {
            let (mutex, ready) = &*self.release;
            let mut released = lock(mutex);
            while !*released {
                released = ready
                    .wait(released)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            }
        }
    }

    impl AudioSource for GatedPacketSource {
        fn source(&self) -> Source {
            Source::Microphone
        }

        fn recv(&mut self, _timeout: Duration) -> SourceEvent {
            if !self.sent_packet {
                self.sent_packet = true;
                return SourceEvent::Packet(Packet {
                    source: Source::Microphone,
                    samples: vec![0.2; 1_600],
                    sample_rate: ASR_SAMPLE_RATE,
                    pts_us: None,
                    arrival_us: 100_000,
                    resumed: false,
                });
            }
            if !self.announced {
                self.announced = true;
                let _ = self.capture_seen.send(());
            }
            self.wait_for_release();
            SourceEvent::Ended
        }

        fn stop(&mut self) {
            let (mutex, ready) = &*self.release;
            *lock(mutex) = true;
            ready.notify_all();
        }
    }

    /// A fixture source that tells the test when capture has drained every
    /// packet and first observes the end of the stream.
    struct ObservedEndSource {
        inner: FixtureSource,
        ended: mpsc::Sender<()>,
        announced: bool,
    }

    impl ObservedEndSource {
        fn new(inner: FixtureSource, ended: mpsc::Sender<()>) -> Self {
            Self {
                inner,
                ended,
                announced: false,
            }
        }
    }

    impl AudioSource for ObservedEndSource {
        fn source(&self) -> Source {
            self.inner.source()
        }

        fn recv(&mut self, timeout: Duration) -> SourceEvent {
            let event = self.inner.recv(timeout);
            if matches!(&event, SourceEvent::Ended) && !self.announced {
                self.announced = true;
                let _ = self.ended.send(());
            }
            event
        }

        fn stop(&mut self) {
            self.inner.stop();
        }
    }

    /// A fixture source that stays open after its packets, so only Stop can
    /// end capture and flush the segmenter.
    struct HeldOpenFixtureSource {
        inner: FixtureSource,
        exhausted: bool,
        exhausted_sender: Option<mpsc::Sender<()>>,
        dropped_sender: Option<mpsc::Sender<()>>,
    }

    impl HeldOpenFixtureSource {
        fn new(
            inner: FixtureSource,
            exhausted_sender: mpsc::Sender<()>,
            dropped_sender: mpsc::Sender<()>,
        ) -> Self {
            Self {
                inner,
                exhausted: false,
                exhausted_sender: Some(exhausted_sender),
                dropped_sender: Some(dropped_sender),
            }
        }
    }

    impl Drop for HeldOpenFixtureSource {
        fn drop(&mut self) {
            if let Some(sender) = self.dropped_sender.take() {
                let _ = sender.send(());
            }
        }
    }

    impl AudioSource for HeldOpenFixtureSource {
        fn source(&self) -> Source {
            self.inner.source()
        }

        fn recv(&mut self, timeout: Duration) -> SourceEvent {
            if self.exhausted {
                return SourceEvent::Timeout;
            }
            match self.inner.recv(timeout) {
                SourceEvent::Ended => {
                    self.exhausted = true;
                    if let Some(sender) = self.exhausted_sender.take() {
                        let _ = sender.send(());
                    }
                    SourceEvent::Timeout
                }
                event => event,
            }
        }

        fn stop(&mut self) {
            self.inner.stop();
        }
    }

    /// A source that delivers one packet, then fails.
    struct PartialFailSource {
        delivered: Arc<AtomicBool>,
        step: u8,
    }

    impl AudioSource for PartialFailSource {
        fn source(&self) -> Source {
            Source::Microphone
        }

        fn recv(&mut self, _timeout: Duration) -> SourceEvent {
            match self.step {
                0 => {
                    self.step = 1;
                    SourceEvent::Packet(Packet {
                        source: Source::Microphone,
                        samples: vec![0.2; 1_600],
                        sample_rate: ASR_SAMPLE_RATE,
                        pts_us: None,
                        arrival_us: 0,
                        resumed: false,
                    })
                }
                1 => {
                    self.step = 2;
                    self.delivered.store(true, Ordering::Release);
                    SourceEvent::Failed("device unplugged mid-meeting".to_owned())
                }
                _ => SourceEvent::Ended,
            }
        }

        fn stop(&mut self) {
            self.step = 2;
        }
    }

    fn custom_recorder(
        root: &Path,
        microphone: Option<Box<dyn AudioSource>>,
        system: Option<Box<dyn AudioSource>>,
        make_transcriber: TranscriberFactory,
    ) -> NativeRecorder {
        let mut microphone_slot = microphone;
        let mut system_slot = system;
        NativeRecorder::with_factories(
            root.to_path_buf(),
            make_transcriber,
            Box::new(move |_request, _clock| {
                Ok(SourcePair {
                    microphone: microphone_slot.take(),
                    system: system_slot.take(),
                })
            }),
        )
    }

    /// A recorder whose microphone fixture is rebuilt for every start, so a
    /// restart after a failed transcription setup still has audio.
    fn repeating_speech_recorder(
        root: &Path,
        make_transcriber: TranscriberFactory,
    ) -> NativeRecorder {
        let audio = speech_audio();
        NativeRecorder::with_factories(
            root.to_path_buf(),
            make_transcriber,
            Box::new(move |_request, _clock| {
                Ok(SourcePair {
                    microphone: Some(Box::new(FixtureSource::new(
                        Source::Microphone,
                        ASR_SAMPLE_RATE,
                        &audio,
                        1_600,
                    ))),
                    system: None,
                })
            }),
        )
    }

    fn speech_audio() -> Vec<f32> {
        crate::segment::tests::utterance(
            &[
                (4_000, 1_000),
                (2_000, 0),
                (4_000, 1_000),
                (2_000, 0),
                (4_000, 1_000),
                (2_000, 0),
            ],
            -70.0,
        )
    }

    #[test]
    fn failed_finalize_is_retryable_and_not_finished() {
        let root = tempfile::tempdir().unwrap();
        let recorder = fixture_recorder(
            root.path(),
            Some(Box::new(FixtureSource::new(
                Source::Microphone,
                ASR_SAMPLE_RATE,
                &speech_audio(),
                1_600,
            ))),
            None,
        );
        let id = recorder
            .start(&StartRequest {
                title: Some("Retry finish".to_owned()),
                microphone: None,
                system_audio: false,
                ..StartRequest::default()
            })
            .unwrap();
        let folder = root.path().join(id.as_str());
        wait_until("the microphone track to be written", || {
            wav_samples(&folder.join("microphone.wav")) > 0
        });
        fs::create_dir(folder.join("transcript.ndjson.tmp")).unwrap();
        assert!(
            recorder.stop(&id).is_err(),
            "the blocked finalize must fail"
        );
        assert_eq!(
            recorder.status().unwrap(),
            RecorderStatus::Finishing(id.clone()),
            "a failed finish must stay retryable, not finished"
        );
        fs::remove_dir(folder.join("transcript.ndjson.tmp")).unwrap();
        let report = recorder.stop(&id).unwrap();
        assert_eq!(recorder.status().unwrap(), RecorderStatus::Idle);
        assert_eq!(recorder.stop(&id).unwrap(), report);
        let manifest = read_manifest(&folder);
        assert_eq!(manifest.status, MeetingStatus::Complete);
        assert!(folder.join("transcript.ndjson").exists());
    }

    #[test]
    fn panicking_transcriber_skips_failed_chunks_and_completes_with_warnings() {
        let root = tempfile::tempdir().unwrap();
        let calls = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let factory_calls = Arc::clone(&calls);
        let recorder = custom_recorder(
            root.path(),
            Some(Box::new(FixtureSource::new(
                Source::Microphone,
                ASR_SAMPLE_RATE,
                &speech_audio(),
                1_600,
            ))),
            None,
            Box::new(move || {
                Ok(Box::new(PanickingTranscriber {
                    calls: Arc::clone(&factory_calls),
                }) as Box<dyn Transcriber>)
            }),
        );
        let id = recorder
            .start(&StartRequest {
                title: Some("Panicking transcriber".to_owned()),
                microphone: None,
                system_audio: false,
                ..StartRequest::default()
            })
            .unwrap();
        let folder = root.path().join(id.as_str());
        wait_until("the microphone track to be written", || {
            wav_samples(&folder.join("microphone.wav")) > 0
        });
        recorder.stop(&id).unwrap();
        let manifest = read_manifest(&folder);
        assert_eq!(manifest.status, MeetingStatus::Complete);
        assert!(manifest.error.is_none(), "{:?}", manifest.error);
        let live = manifest.extra["live_transcription_error"].as_str().unwrap();
        assert!(live.contains("panicked"), "{live}");
        let warnings = manifest.extra["transcription_warnings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|warning| warning.as_str().unwrap())
            .collect::<Vec<_>>();
        assert!(
            warnings
                .iter()
                .any(|warning| warning.contains("skipped") && warning.contains("panicked")),
            "{warnings:?}"
        );
        assert!(calls.load(Ordering::SeqCst) > 1);
        let transcript = fs::read_to_string(folder.join("transcript.ndjson")).unwrap();
        assert!(
            transcript.contains("first speech answer"),
            "entries before the panic must survive: {transcript}"
        );
    }

    /// A transcription worker that never finishes is abandoned with an
    /// interrupted manifest, and a stop that arrives while the first stop
    /// is still finishing waits for it and returns its report. Nothing here
    /// depends on how long a step takes: the capture thread is held at its
    /// end-of-stream until the concurrent stop is provably waiting, and the
    /// blocked worker can never join, so a zero-length bound always expires.
    #[test]
    fn blocking_transcriber_times_out_stop_and_concurrent_stop_waits() {
        let root = tempfile::tempdir().unwrap();
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let factory_release = Arc::clone(&release);
        let (exited_sender, exited) = mpsc::channel();
        let gate = EndGate::new();
        let mut recorder = custom_recorder(
            root.path(),
            Some(Box::new(HeldEndSource {
                inner: FixtureSource::new(
                    Source::Microphone,
                    ASR_SAMPLE_RATE,
                    &speech_audio(),
                    1_600,
                ),
                gate: Arc::clone(&gate),
            })),
            None,
            Box::new(move || {
                Ok(Box::new(BlockingTranscriber {
                    release: Arc::clone(&factory_release),
                    exited: exited_sender.clone(),
                }) as Box<dyn Transcriber>)
            }),
        );
        recorder.join_timeout = Duration::from_secs(3_600);
        recorder.transcription_join_timeout = Duration::ZERO;
        let recorder = Arc::new(recorder);
        let id = recorder
            .start(&StartRequest {
                title: Some("Blocking transcriber".to_owned()),
                microphone: None,
                system_audio: false,
                ..StartRequest::default()
            })
            .unwrap();
        let folder = root.path().join(id.as_str());
        wait_until("every sample to be delivered", || gate.reached());
        let first = {
            let recorder = Arc::clone(&recorder);
            let id = id.clone();
            thread::spawn(move || recorder.stop(&id))
        };
        wait_until("the recorder to be finishing", || {
            recorder.status().unwrap() == RecorderStatus::Finishing(id.clone())
        });
        let second = {
            let recorder = Arc::clone(&recorder);
            let id = id.clone();
            thread::spawn(move || recorder.stop(&id))
        };
        wait_until("the concurrent stop to be waiting", || {
            matches!(
                &*lock(&recorder.state),
                State::Finishing { shared, .. } if Arc::strong_count(shared) == 3
            )
        });
        gate.open();
        let report = first.join().unwrap().unwrap();
        assert_eq!(second.join().unwrap().unwrap(), report);
        let manifest = read_manifest(&folder);
        assert_eq!(manifest.status, MeetingStatus::Interrupted);
        let error = manifest.error.as_deref().unwrap();
        assert!(error.contains("timed out"), "{error}");
        let (lock, ready) = &*release;
        *lock.lock().unwrap() = true;
        ready.notify_all();
        exited
            .recv_timeout(Duration::from_secs(10))
            .expect("the released transcription worker to exit");
    }

    #[test]
    fn drop_while_recording_writes_an_interrupted_manifest() {
        let root = tempfile::tempdir().unwrap();
        let recorder = fixture_recorder(
            root.path(),
            Some(Box::new(FixtureSource::new(
                Source::Microphone,
                ASR_SAMPLE_RATE,
                &speech_audio(),
                1_600,
            ))),
            None,
        );
        let id = recorder
            .start(&StartRequest {
                title: Some("Dropped recorder".to_owned()),
                microphone: None,
                system_audio: false,
                ..StartRequest::default()
            })
            .unwrap();
        let folder = root.path().join(id.as_str());
        wait_until("a live transcript entry", || {
            fs::read_to_string(folder.join("transcript.rolling.ndjson"))
                .map(|text| !text.trim().is_empty())
                .unwrap_or(false)
        });
        drop(recorder);
        let manifest = read_manifest(&folder);
        assert_eq!(manifest.status, MeetingStatus::Interrupted);
        assert!(folder.join("transcript.ndjson").exists());
        let transcript = fs::read_to_string(folder.join("transcript.ndjson")).unwrap();
        assert!(!transcript.trim().is_empty());
    }

    #[test]
    fn partial_audio_failure_finishes_interrupted_with_audio() {
        let root = tempfile::tempdir().unwrap();
        let delivered = Arc::new(AtomicBool::new(false));
        let recorder = fixture_recorder(
            root.path(),
            Some(Box::new(PartialFailSource {
                delivered: Arc::clone(&delivered),
                step: 0,
            })),
            None,
        );
        let id = recorder
            .start(&StartRequest {
                title: Some("Partial failure".to_owned()),
                microphone: None,
                system_audio: false,
                ..StartRequest::default()
            })
            .unwrap();
        wait_until("the device failure to be delivered", || {
            delivered.load(Ordering::Acquire)
        });
        recorder.stop(&id).unwrap();
        let manifest = read_manifest(&root.path().join(id.as_str()));
        assert_eq!(manifest.status, MeetingStatus::Interrupted);
        assert!(manifest.microphone.samples > 0);
        let error = manifest.error.as_deref().unwrap();
        assert!(error.contains("device unplugged"), "{error}");
    }

    #[test]
    fn second_start_while_recording_is_busy() {
        let root = tempfile::tempdir().unwrap();
        let recorder = fixture_recorder(root.path(), Some(Box::new(BlockingSource)), None);
        let request = StartRequest {
            title: Some("Busy".to_owned()),
            microphone: None,
            system_audio: false,
            ..StartRequest::default()
        };
        let id = recorder.start(&request).unwrap();
        assert!(matches!(recorder.start(&request), Err(RecorderError::Busy)));
        recorder.stop(&id).unwrap();
    }

    /// The factory can represent a multi-minute model load. Starting capture
    /// and returning the recording id must not wait for it.
    #[test]
    fn transcriber_factory_loads_in_background_while_capture_starts() {
        let root = tempfile::tempdir().unwrap();
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let (factory_started_sender, factory_started) = mpsc::channel();
        let (capture_seen_sender, capture_seen) = mpsc::channel();
        let factory_release = Arc::clone(&release);
        let recorder = custom_recorder(
            root.path(),
            Some(Box::new(GatedPacketSource::new(
                capture_seen_sender,
                Arc::clone(&release),
            ))),
            None,
            Box::new(move || {
                let _ = factory_started_sender.send(());
                let (mutex, ready) = &*factory_release;
                let mut released = lock(mutex);
                while !*released {
                    released = ready
                        .wait(released)
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                }
                Ok(Box::new(FakeTranscriber) as Box<dyn Transcriber>)
            }),
        );
        let recorder = Arc::new(recorder);
        let (start_sender, start_done) = mpsc::channel();
        let starter = {
            let recorder = Arc::clone(&recorder);
            thread::spawn(move || {
                let request = StartRequest {
                    title: Some("Background load".to_owned()),
                    microphone: None,
                    system_audio: false,
                    ..StartRequest::default()
                };
                let _ = start_sender.send(recorder.start(&request));
            })
        };
        factory_started
            .recv_timeout(Duration::from_secs(10))
            .expect("the transcription factory to start");
        let id = start_done
            .recv_timeout(Duration::from_secs(10))
            .expect("start to return while the factory is blocked")
            .unwrap();
        capture_seen
            .recv_timeout(Duration::from_secs(10))
            .expect("capture to start while the factory is blocked");
        *lock(&release.0) = true;
        release.1.notify_all();
        starter.join().unwrap();
        recorder.stop(&id).unwrap();
    }

    #[test]
    fn capture_keeps_draining_past_the_queue_while_the_factory_loads() {
        let root = tempfile::tempdir().unwrap();
        let parts = vec![(3_000_usize, 1_000_usize); CHUNK_QUEUE_CAPACITY + 4];
        let audio = crate::segment::tests::utterance(&parts, -70.0);
        let mut segmenter = PauseSegmenter::new(ASR_SAMPLE_RATE);
        let cuts = audio
            .chunks(FRAME_SAMPLES)
            .filter_map(|slice| segmenter.push(slice))
            .count();
        assert!(
            cuts > CHUNK_QUEUE_CAPACITY,
            "the fixture must exceed the transcription queue: {cuts}"
        );

        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let (factory_started_sender, factory_started) = mpsc::channel();
        let (capture_finished_sender, capture_finished) = mpsc::channel();
        let factory_release = Arc::clone(&release);
        let recorder = custom_recorder(
            root.path(),
            Some(Box::new(ObservedEndSource::new(
                FixtureSource::new(Source::Microphone, ASR_SAMPLE_RATE, &audio, 1_600),
                capture_finished_sender,
            ))),
            None,
            Box::new(move || {
                let _ = factory_started_sender.send(());
                let (mutex, ready) = &*factory_release;
                let mut released = lock(mutex);
                while !*released {
                    released = ready
                        .wait(released)
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                }
                Ok(Box::new(FakeTranscriber) as Box<dyn Transcriber>)
            }),
        );
        let id = recorder
            .start(&StartRequest {
                title: Some("Buffer while loading".to_owned()),
                microphone: None,
                system_audio: false,
                ..StartRequest::default()
            })
            .unwrap();
        factory_started
            .recv_timeout(Duration::from_secs(10))
            .expect("the transcription factory to start");
        capture_finished
            .recv_timeout(Duration::from_secs(10))
            .expect("capture to drain the source while the factory is blocked");
        *lock(&release.0) = true;
        release.1.notify_all();
        recorder.stop(&id).unwrap();
    }

    #[test]
    fn capture_keeps_draining_while_a_slow_transcriber_drains_the_backlog() {
        let root = tempfile::tempdir().unwrap();
        let packet_len = 1_600_usize;
        let initial_pieces = CHUNK_QUEUE_CAPACITY + 4;
        let extra_pieces = initial_pieces;
        let total_pieces = initial_pieces + extra_pieces;
        let piece = crate::segment::tests::utterance(&[(3_000, 1_000)], -70.0);
        assert_eq!(
            piece.len() % packet_len,
            0,
            "the fixture piece must align with capture packets"
        );
        let packets_per_piece = piece.len() / packet_len;
        let mut audio = Vec::with_capacity(piece.len() * total_pieces);
        for _ in 0..total_pieces {
            audio.extend_from_slice(&piece);
        }
        let total_packets = audio.len() / packet_len;
        let mut segmenter = PauseSegmenter::new(ASR_SAMPLE_RATE);
        let speech_chunks = audio
            .chunks(FRAME_SAMPLES)
            .filter_map(|frame| segmenter.push(frame))
            .count();
        assert_eq!(
            speech_chunks, total_pieces,
            "every repeated fixture piece must produce one speech chunk"
        );

        let credits = Arc::new(CaptureCredits::new(total_packets));
        let (source_finished_sender, source_finished) = mpsc::channel();
        let source = CreditFixtureSource {
            inner: FixtureSource::new(Source::Microphone, ASR_SAMPLE_RATE, &audio, packet_len),
            credits: Arc::clone(&credits),
            initial_free_packets: initial_pieces * packets_per_piece,
            packets_seen: 0,
            finished: source_finished_sender,
            announced: false,
        };
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let (factory_started_sender, factory_started) = mpsc::channel();
        let factory_release = Arc::clone(&release);
        let transcriber_credits = Arc::clone(&credits);
        let recorder = custom_recorder(
            root.path(),
            Some(Box::new(source)),
            None,
            Box::new(move || {
                let _ = factory_started_sender.send(());
                let (mutex, ready) = &*factory_release;
                let mut released = lock(mutex);
                while !*released {
                    released = ready
                        .wait(released)
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                }
                Ok(Box::new(CreditPacedTranscriber {
                    credits: Arc::clone(&transcriber_credits),
                    packets_per_chunk: packets_per_piece,
                }) as Box<dyn Transcriber>)
            }),
        );
        let id = recorder
            .start(&StartRequest {
                title: Some("Drain while slow".to_owned()),
                microphone: None,
                system_audio: false,
                ..StartRequest::default()
            })
            .unwrap();
        factory_started
            .recv_timeout(Duration::from_secs(10))
            .expect("the transcription factory to start");
        assert!(
            credits.wait_until_waiting(Duration::from_secs(10)),
            "capture must consume the initial free audio and wait for transcription-paced credit"
        );
        *lock(&release.0) = true;
        release.1.notify_all();
        source_finished
            .recv_timeout(Duration::from_secs(10))
            .expect("capture to finish every packet while the slow transcriber drains the backlog");
        recorder.stop(&id).unwrap();

        let folder = root.path().join(id.as_str());
        let manifest = read_manifest(&folder);
        assert_eq!(manifest.status, MeetingStatus::Complete);
        assert_eq!(manifest.error, None);
        let transcript = fs::read_to_string(folder.join("transcript.ndjson")).unwrap();
        assert_eq!(
            transcript.matches("speech microphone ").count(),
            speech_chunks,
            "every paced chunk must be transcribed in order: {transcript}"
        );
    }

    #[test]
    fn stop_after_slow_load_drains_startup_backlog() {
        let root = tempfile::tempdir().unwrap();
        let parts = vec![(3_000_usize, 1_000_usize); 3];
        let full_audio = crate::segment::tests::utterance(&parts, -70.0);
        let mut segmenter = PauseSegmenter::new(ASR_SAMPLE_RATE);
        let mut cuts = Vec::new();
        for slice in full_audio.chunks(FRAME_SAMPLES) {
            if let Some(cut) = segmenter.push(slice) {
                cuts.push(cut);
            }
        }
        assert!(cuts.len() >= 2, "the fixture must produce chunks: {cuts:?}");
        let audio = &full_audio;
        let chunk_count = cuts.len();
        let inactivity_timeout = Duration::from_secs(1);

        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let (factory_started_sender, factory_started) = mpsc::channel();
        let (exhausted_sender, exhausted) = mpsc::channel();
        let (capture_dropped_sender, capture_dropped) = mpsc::channel();
        let factory_release = Arc::clone(&release);
        let mut recorder = custom_recorder(
            root.path(),
            Some(Box::new(HeldOpenFixtureSource::new(
                FixtureSource::new(Source::Microphone, ASR_SAMPLE_RATE, audio, 1_600),
                exhausted_sender,
                capture_dropped_sender,
            ))),
            None,
            Box::new(move || {
                let _ = factory_started_sender.send(());
                let (mutex, ready) = &*factory_release;
                let mut released = lock(mutex);
                while !*released {
                    released = ready
                        .wait(released)
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                }
                Ok(Box::new(FakeTranscriber) as Box<dyn Transcriber>)
            }),
        );
        recorder.transcription_join_timeout = inactivity_timeout;
        let recorder = Arc::new(recorder);
        let id = recorder
            .start(&StartRequest {
                title: Some("Stop during model load".to_owned()),
                microphone: None,
                system_audio: false,
                ..StartRequest::default()
            })
            .unwrap();
        factory_started
            .recv_timeout(Duration::from_secs(10))
            .expect("the transcription factory to start");
        {
            let progress = {
                let state = lock(&recorder.state);
                match &*state {
                    State::Recording { active } => Arc::clone(&active.transcription_progress),
                    _ => panic!("the recording must still be active"),
                }
            };
            let mut progress_state = lock(&progress.state);
            let load_age = inactivity_timeout + Duration::from_secs(1);
            progress_state.factory_started_at = Instant::now()
                .checked_sub(load_age)
                .expect("the test clock must represent a load older than the inactivity budget");
        }
        exhausted
            .recv_timeout(Duration::from_secs(10))
            .expect("capture to deliver every fixture packet while the factory is blocked");

        let (stop_sender, stop_done) = mpsc::channel();
        let stopper = {
            let recorder = Arc::clone(&recorder);
            let id = id.clone();
            thread::spawn(move || {
                let _ = stop_sender.send(recorder.stop(&id));
            })
        };
        capture_dropped
            .recv_timeout(Duration::from_secs(10))
            .expect("stop to end capture while the factory is blocked");
        *lock(&release.0) = true;
        release.1.notify_all();
        let report = stop_done
            .recv_timeout(Duration::from_secs(10))
            .expect("stop to finish after the factory is released")
            .unwrap();
        stopper.join().unwrap();
        assert_eq!(report.id, id);

        let folder = root.path().join(id.as_str());
        let manifest = read_manifest(&folder);
        assert_eq!(manifest.status, MeetingStatus::Complete);
        assert_eq!(manifest.error, None);
        let transcript = fs::read_to_string(folder.join("transcript.ndjson")).unwrap();
        let transcribed_chunks = transcript.matches("speech microphone ").count();
        assert_eq!(
            transcribed_chunks, chunk_count,
            "every startup-backlog chunk must reach the finalized transcript: {transcript}"
        );
    }

    #[test]
    fn transcriber_factory_error_preserves_capture_and_restores_idle() {
        let root = tempfile::tempdir().unwrap();
        let fail_first = Arc::new(AtomicBool::new(true));
        let failing = Arc::clone(&fail_first);
        let recorder = repeating_speech_recorder(
            root.path(),
            Box::new(move || {
                if failing.swap(false, Ordering::SeqCst) {
                    return Err(RecorderError::Device("no model".to_owned()));
                }
                Ok(Box::new(FakeTranscriber) as Box<dyn Transcriber>)
            }),
        );
        let request = StartRequest {
            title: Some("Factory error".to_owned()),
            microphone: None,
            system_audio: false,
            ..StartRequest::default()
        };
        let id = recorder.start(&request).unwrap();
        let folder = root.path().join(id.as_str());
        wait_until("the microphone track to be written", || {
            wav_samples(&folder.join("microphone.wav")) > 0
        });
        recorder.stop(&id).unwrap();
        let manifest = read_manifest(&folder);
        assert_eq!(manifest.status, MeetingStatus::Interrupted);
        let error = manifest.error.as_deref().unwrap();
        assert!(
            error.contains("transcription engine failed to start"),
            "{error}"
        );
        assert!(error.contains("no model"), "{error}");
        assert_eq!(recorder.status().unwrap(), RecorderStatus::Idle);
        let id = recorder.start(&request).unwrap();
        recorder.stop(&id).unwrap();
    }

    #[test]
    fn panicking_transcriber_factory_preserves_capture_and_restores_idle() {
        let root = tempfile::tempdir().unwrap();
        let panic_first = Arc::new(AtomicBool::new(true));
        let panicking = Arc::clone(&panic_first);
        let recorder = repeating_speech_recorder(
            root.path(),
            Box::new(move || {
                if panicking.swap(false, Ordering::SeqCst) {
                    panic!("factory exploded");
                }
                Ok(Box::new(FakeTranscriber) as Box<dyn Transcriber>)
            }),
        );
        let request = StartRequest {
            title: Some("Panicking factory".to_owned()),
            microphone: None,
            system_audio: false,
            ..StartRequest::default()
        };
        let id = recorder.start(&request).unwrap();
        let folder = root.path().join(id.as_str());
        wait_until("the microphone track to be written", || {
            wav_samples(&folder.join("microphone.wav")) > 0
        });
        recorder.stop(&id).unwrap();
        let manifest = read_manifest(&folder);
        assert_eq!(manifest.status, MeetingStatus::Interrupted);
        let error = manifest.error.as_deref().unwrap();
        assert!(
            error.contains("transcription engine failed to start"),
            "{error}"
        );
        assert!(error.contains("factory exploded"), "{error}");
        assert_eq!(recorder.status().unwrap(), RecorderStatus::Idle);
        let id = recorder.start(&request).unwrap();
        recorder.stop(&id).unwrap();
    }

    #[test]
    fn transcriber_error_sets_live_transcription_error() {
        let root = tempfile::tempdir().unwrap();
        let recorder = custom_recorder(
            root.path(),
            Some(Box::new(FixtureSource::new(
                Source::Microphone,
                ASR_SAMPLE_RATE,
                &speech_audio(),
                1_600,
            ))),
            None,
            Box::new(|| Ok(Box::new(ErrorTranscriber) as Box<dyn Transcriber>)),
        );
        let id = recorder
            .start(&StartRequest {
                title: Some("Transcriber error".to_owned()),
                microphone: None,
                system_audio: false,
                ..StartRequest::default()
            })
            .unwrap();
        let folder = root.path().join(id.as_str());
        wait_until("the microphone track to be written", || {
            wav_samples(&folder.join("microphone.wav")) > 0
        });
        recorder.stop(&id).unwrap();
        let manifest = read_manifest(&folder);
        assert_eq!(manifest.status, MeetingStatus::Interrupted);
        let live = manifest.extra["live_transcription_error"].as_str().unwrap();
        assert!(live.contains("boom"), "{live}");
        let error = manifest.error.as_deref().unwrap();
        assert!(error.contains("boom"), "{error}");
    }

    /// Six utterance repeats: enough pause pieces that a circuit breaker
    /// can trip and still leave chunks behind it.
    fn long_speech_audio() -> Vec<f32> {
        crate::segment::tests::utterance(
            &[
                (4_000, 1_000),
                (2_000, 0),
                (4_000, 1_000),
                (2_000, 0),
                (4_000, 1_000),
                (2_000, 0),
                (4_000, 1_000),
                (2_000, 0),
                (4_000, 1_000),
                (2_000, 0),
                (4_000, 1_000),
                (2_000, 0),
            ],
            -70.0,
        )
    }

    fn warnings_text(manifest: &MeetingManifest) -> String {
        manifest.extra["transcription_warnings"]
            .as_array()
            .map(|warnings| {
                warnings
                    .iter()
                    .filter_map(|warning| warning.as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default()
    }

    #[test]
    fn one_failing_chunk_is_skipped_and_the_meeting_completes_with_a_warning() {
        let root = tempfile::tempdir().unwrap();
        let calls = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let factory_calls = Arc::clone(&calls);
        let recorder = custom_recorder(
            root.path(),
            Some(Box::new(FixtureSource::new(
                Source::Microphone,
                ASR_SAMPLE_RATE,
                &speech_audio(),
                1_600,
            ))),
            None,
            Box::new(move || {
                Ok(Box::new(FailCallsTranscriber {
                    calls: Arc::clone(&factory_calls),
                    fail_calls: &[2],
                }) as Box<dyn Transcriber>)
            }),
        );
        let id = recorder
            .start(&StartRequest {
                title: Some("One bad chunk".to_owned()),
                microphone: None,
                system_audio: false,
                ..StartRequest::default()
            })
            .unwrap();
        let folder = root.path().join(id.as_str());
        wait_until("the microphone track to be written", || {
            wav_samples(&folder.join("microphone.wav")) > 0
        });
        recorder.stop(&id).unwrap();
        let manifest = read_manifest(&folder);
        assert_eq!(manifest.status, MeetingStatus::Complete);
        assert!(manifest.error.is_none(), "{:?}", manifest.error);
        let warnings = warnings_text(&manifest);
        assert!(
            warnings.contains("skipped 1 microphone audio chunk")
                && warnings.contains("512-token cap"),
            "{warnings}"
        );
        let transcript = fs::read_to_string(folder.join("transcript.ndjson")).unwrap();
        assert!(transcript.contains("chunk 1"), "{transcript}");
        assert!(!transcript.contains("chunk 2"), "{transcript}");
        assert!(transcript.contains("chunk 3"), "{transcript}");
        assert!(calls.load(Ordering::SeqCst) >= 3);
    }

    #[test]
    fn five_consecutive_failures_stop_one_track_while_the_other_keeps_transcribing() {
        let root = tempfile::tempdir().unwrap();
        let microphone_calls = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let factory_calls = Arc::clone(&microphone_calls);
        let audio = long_speech_audio();
        let recorder = custom_recorder(
            root.path(),
            Some(Box::new(FixtureSource::new(
                Source::Microphone,
                ASR_SAMPLE_RATE,
                &audio,
                1_600,
            ))),
            Some(Box::new(FixtureSource::new(
                Source::System,
                ASR_SAMPLE_RATE,
                &audio,
                1_600,
            ))),
            Box::new(move || {
                Ok(Box::new(FailMicrophoneTranscriber {
                    microphone_calls: Arc::clone(&factory_calls),
                }) as Box<dyn Transcriber>)
            }),
        );
        let id = recorder
            .start(&StartRequest {
                title: Some("Circuit breaker".to_owned()),
                microphone: None,
                system_audio: false,
                ..StartRequest::default()
            })
            .unwrap();
        let folder = root.path().join(id.as_str());
        wait_until("the system track to be written", || {
            wav_samples(&folder.join("system.wav")) > 0
        });
        recorder.stop(&id).unwrap();
        let manifest = read_manifest(&folder);
        assert_eq!(manifest.status, MeetingStatus::Complete);
        assert_eq!(
            microphone_calls.load(Ordering::SeqCst),
            MAX_CONSECUTIVE_CHUNK_FAILURES as u32,
            "the breaker stops decoding the microphone track after 5 in a row"
        );
        let warnings = warnings_text(&manifest);
        assert!(warnings.contains("microphone"), "{warnings}");
        let transcript = fs::read_to_string(folder.join("transcript.ndjson")).unwrap();
        assert!(
            transcript.contains("system speech"),
            "the system track keeps transcribing: {transcript}"
        );
    }

    #[test]
    fn a_salvaged_chunk_is_kept_and_marked_in_the_manifest_warnings() {
        let root = tempfile::tempdir().unwrap();
        let recorder = custom_recorder(
            root.path(),
            Some(Box::new(FixtureSource::new(
                Source::Microphone,
                ASR_SAMPLE_RATE,
                &speech_audio(),
                1_600,
            ))),
            None,
            Box::new(
                || Ok(Box::new(SalvagingTranscriber("partial words")) as Box<dyn Transcriber>),
            ),
        );
        let id = recorder
            .start(&StartRequest {
                title: Some("Salvaged chunk".to_owned()),
                microphone: None,
                system_audio: false,
                ..StartRequest::default()
            })
            .unwrap();
        let folder = root.path().join(id.as_str());
        wait_until("the microphone track to be written", || {
            wav_samples(&folder.join("microphone.wav")) > 0
        });
        recorder.stop(&id).unwrap();
        let manifest = read_manifest(&folder);
        assert_eq!(manifest.status, MeetingStatus::Complete);
        let warnings = warnings_text(&manifest);
        assert!(warnings.contains("salvaged"), "{warnings}");
        let transcript = fs::read_to_string(folder.join("transcript.ndjson")).unwrap();
        assert!(transcript.contains("partial words"), "{transcript}");
    }

    #[test]
    fn audio_the_model_could_not_decode_is_not_reported_as_no_speech() {
        let root = tempfile::tempdir().unwrap();
        let recorder = repeating_speech_recorder(
            root.path(),
            Box::new(|| Ok(Box::new(SalvagingTranscriber("")) as Box<dyn Transcriber>)),
        );
        let id = recorder.start(&StartRequest::default()).unwrap();
        let folder = root.path().join(id.as_str());
        wait_until("the microphone track to be written", || {
            wav_samples(&folder.join("microphone.wav")) > u64::from(ASR_SAMPLE_RATE)
        });
        assert!(!recorder.stop(&id).unwrap().no_speech);
        let manifest = read_manifest(&folder);
        assert_eq!(manifest.status, MeetingStatus::Complete);
        let warnings = warnings_text(&manifest);
        assert!(warnings.contains("could not transcribe"), "{warnings}");
    }

    #[test]
    fn a_fatal_model_failure_still_fails_transcription_and_decodes_no_more() {
        let root = tempfile::tempdir().unwrap();
        let calls = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let factory_calls = Arc::clone(&calls);
        let recorder = custom_recorder(
            root.path(),
            Some(Box::new(FixtureSource::new(
                Source::Microphone,
                ASR_SAMPLE_RATE,
                &speech_audio(),
                1_600,
            ))),
            None,
            Box::new(move || {
                Ok(Box::new(FatalTranscriber {
                    calls: Arc::clone(&factory_calls),
                }) as Box<dyn Transcriber>)
            }),
        );
        let id = recorder
            .start(&StartRequest {
                title: Some("Fatal model".to_owned()),
                microphone: None,
                system_audio: false,
                ..StartRequest::default()
            })
            .unwrap();
        let folder = root.path().join(id.as_str());
        wait_until("the microphone track to be written", || {
            wav_samples(&folder.join("microphone.wav")) > 0
        });
        recorder.stop(&id).unwrap();
        let manifest = read_manifest(&folder);
        assert_eq!(manifest.status, MeetingStatus::Interrupted);
        let error = manifest.error.as_deref().unwrap();
        assert!(error.contains("model unavailable"), "{error}");
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "a fatal failure decodes no further chunks"
        );
    }

    #[test]
    fn invented_phrase_from_a_quiet_tail_piece_is_dropped() {
        let root = tempfile::tempdir().unwrap();
        let mut audio = crate::segment::tests::utterance(&[(4_000, 1_000), (2_000, 0)], -70.0);
        audio.resize(audio.len() + 6 * ASR_SAMPLE_RATE as usize, 0.0);
        let recorder = custom_recorder(
            root.path(),
            Some(Box::new(FixtureSource::new(
                Source::Microphone,
                ASR_SAMPLE_RATE,
                &audio,
                1_600,
            ))),
            None,
            Box::new(|| Ok(Box::new(QuietPhraseTranscriber) as Box<dyn Transcriber>)),
        );
        let id = recorder
            .start(&StartRequest {
                title: Some("Quiet tail".to_owned()),
                microphone: None,
                system_audio: false,
                ..StartRequest::default()
            })
            .unwrap();
        let folder = root.path().join(id.as_str());
        wait_until("the microphone track to be written", || {
            wav_samples(&folder.join("microphone.wav")) > 0
        });
        recorder.stop(&id).unwrap();
        let manifest = read_manifest(&folder);
        assert_eq!(manifest.status, MeetingStatus::Complete);
        let transcript = fs::read_to_string(folder.join("transcript.ndjson")).unwrap();
        assert!(transcript.contains("real speech"), "{transcript}");
        assert!(
            !transcript.contains("Thank you"),
            "a stock phrase from a quiet piece must be dropped: {transcript}"
        );
    }

    #[test]
    fn a_question_mark_seam_is_redecoded_as_one_clip() {
        let root = tempfile::tempdir().unwrap();
        let calls = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let factory_calls = Arc::clone(&calls);
        let recorder = custom_recorder(
            root.path(),
            Some(Box::new(FixtureSource::new(
                Source::Microphone,
                ASR_SAMPLE_RATE,
                &speech_audio(),
                1_600,
            ))),
            None,
            Box::new(move || {
                Ok(Box::new(SeamTranscriber {
                    calls: Arc::clone(&factory_calls),
                }) as Box<dyn Transcriber>)
            }),
        );
        let id = recorder
            .start(&StartRequest {
                title: Some("Seam".to_owned()),
                microphone: None,
                system_audio: false,
                ..StartRequest::default()
            })
            .unwrap();
        let folder = root.path().join(id.as_str());
        wait_until("the microphone track to be written", || {
            wav_samples(&folder.join("microphone.wav")) > 0
        });
        recorder.stop(&id).unwrap();
        let manifest = read_manifest(&folder);
        assert_eq!(manifest.status, MeetingStatus::Complete);
        let transcript = fs::read_to_string(folder.join("transcript.ndjson")).unwrap();
        assert!(
            transcript.contains("finished and then send me the log."),
            "the seam must be re-decoded as one clip: {transcript}"
        );
        assert!(
            !transcript.contains("backup finished?"),
            "the invented question mark must not survive the seam: {transcript}"
        );
        assert!(
            calls.load(Ordering::SeqCst) >= 3,
            "first chunk, seam re-decode, then later chunks"
        );
    }

    #[test]
    fn an_empty_seam_decode_publishes_the_held_chunk_and_decodes_current_on_its_own() {
        let root = tempfile::tempdir().unwrap();
        let calls = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let factory_calls = Arc::clone(&calls);
        let recorder = custom_recorder(
            root.path(),
            Some(Box::new(FixtureSource::new(
                Source::Microphone,
                ASR_SAMPLE_RATE,
                &speech_audio(),
                1_600,
            ))),
            None,
            Box::new(move || {
                Ok(Box::new(EmptySeamTranscriber {
                    calls: Arc::clone(&factory_calls),
                }) as Box<dyn Transcriber>)
            }),
        );
        let id = recorder
            .start(&StartRequest {
                title: Some("Empty seam".to_owned()),
                microphone: None,
                system_audio: false,
                ..StartRequest::default()
            })
            .unwrap();
        let folder = root.path().join(id.as_str());
        wait_until("the microphone track to be written", || {
            wav_samples(&folder.join("microphone.wav")) > 0
        });
        recorder.stop(&id).unwrap();
        let manifest = read_manifest(&folder);
        assert_eq!(manifest.status, MeetingStatus::Complete);
        let transcript = fs::read_to_string(folder.join("transcript.ndjson")).unwrap();
        assert!(
            transcript.contains("Can you check whether the backup finished?"),
            "the held chunk must be published when the seam decode is empty: {transcript}"
        );
        assert!(
            transcript.contains("the current chunk on its own"),
            "the current chunk must be decoded on its own after an empty seam: {transcript}"
        );
        assert!(
            calls.load(Ordering::SeqCst) >= 3,
            "held chunk, empty seam re-decode, current chunk on its own"
        );
    }

    #[test]
    fn a_call_start_announcement_is_not_a_speaker_turn() {
        let root = tempfile::tempdir().unwrap();
        let calls = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let factory_calls = Arc::clone(&calls);
        let recorder = custom_recorder(
            root.path(),
            None,
            Some(Box::new(FixtureSource::new(
                Source::System,
                ASR_SAMPLE_RATE,
                &speech_audio(),
                1_600,
            ))),
            Box::new(move || {
                Ok(Box::new(AnnouncementTranscriber {
                    calls: Arc::clone(&factory_calls),
                }) as Box<dyn Transcriber>)
            }),
        );
        let id = recorder
            .start(&StartRequest {
                title: Some("Announcement".to_owned()),
                microphone: None,
                system_audio: false,
                ..StartRequest::default()
            })
            .unwrap();
        let folder = root.path().join(id.as_str());
        wait_until("the system track to be written", || {
            wav_samples(&folder.join("system.wav")) > 0
        });
        assert!(!recorder.stop(&id).unwrap().no_speech);
        let manifest = read_manifest(&folder);
        assert_eq!(manifest.status, MeetingStatus::Complete);
        let transcript = fs::read_to_string(folder.join("transcript.ndjson")).unwrap();
        assert!(transcript.contains("real speech"), "{transcript}");
        assert!(
            !transcript.contains("AI notes and transcription on"),
            "the call app's announcement is nobody's speech: {transcript}"
        );
    }

    #[test]
    fn a_verbatim_microphone_echo_is_suppressed_at_finish() {
        let root = tempfile::tempdir().unwrap();
        let audio = speech_audio();
        let recorder = custom_recorder(
            root.path(),
            Some(Box::new(FixtureSource::new(
                Source::Microphone,
                ASR_SAMPLE_RATE,
                &audio,
                1_600,
            ))),
            Some(Box::new(FixtureSource::new(
                Source::System,
                ASR_SAMPLE_RATE,
                &audio,
                1_600,
            ))),
            Box::new(|| Ok(Box::new(EchoTranscriber) as Box<dyn Transcriber>)),
        );
        let id = recorder
            .start(&StartRequest {
                title: Some("Echo".to_owned()),
                microphone: None,
                system_audio: false,
                ..StartRequest::default()
            })
            .unwrap();
        let folder = root.path().join(id.as_str());
        wait_until("the system track to be written", || {
            wav_samples(&folder.join("system.wav")) > 0
        });
        assert!(!recorder.stop(&id).unwrap().no_speech);
        let manifest = read_manifest(&folder);
        assert_eq!(manifest.status, MeetingStatus::Complete);
        let suppressed = manifest.extra["echo_suppressed_utterances"]
            .as_u64()
            .unwrap();
        assert!(suppressed >= 1, "echo utterances suppressed: {suppressed}");
        let transcript = fs::read_to_string(folder.join("transcript.ndjson")).unwrap();
        assert_eq!(
            transcript.lines().count(),
            1,
            "only the system turn survives: {transcript}"
        );
        assert!(transcript.contains("\"source\":\"system\""), "{transcript}");
    }

    #[test]
    fn tail_only_audio_still_lands_on_the_track() {
        let root = tempfile::tempdir().unwrap();
        let recorder = fixture_recorder(
            root.path(),
            Some(Box::new(FixtureSource::new(
                Source::Microphone,
                48_000,
                &[0.2_f32; 48],
                48,
            ))),
            None,
        );
        let id = recorder
            .start(&StartRequest {
                title: Some("Tail only".to_owned()),
                microphone: None,
                system_audio: false,
                ..StartRequest::default()
            })
            .unwrap();
        recorder.stop(&id).unwrap();
        let manifest = read_manifest(&root.path().join(id.as_str()));
        assert!(manifest.microphone.samples > 0, "{manifest:?}");
    }

    #[test]
    fn stop_during_starting_waits_for_startup_then_stops() {
        let root = tempfile::tempdir().unwrap();
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let factory_release = Arc::clone(&release);
        let recorder = Arc::new(NativeRecorder::with_factories(
            root.path().to_path_buf(),
            Box::new(|| Ok(Box::new(FakeTranscriber) as Box<dyn Transcriber>)),
            Box::new(move |_request, _clock| {
                let (lock, ready) = &*factory_release;
                let mut released = lock.lock().unwrap();
                while !*released {
                    released = ready.wait(released).unwrap();
                }
                Ok(SourcePair {
                    microphone: Some(Box::new(BlockingSource)),
                    system: None,
                })
            }),
        ));
        let starter = Arc::clone(&recorder);
        let start_handle = thread::spawn(move || {
            starter.start(&StartRequest {
                title: Some("Stop during start".to_owned()),
                microphone: None,
                system_audio: false,
                ..StartRequest::default()
            })
        });
        let mut starting_id = None;
        wait_until("the recorder to be starting", || {
            if let Ok(RecorderStatus::Starting(id)) = recorder.status() {
                starting_id = Some(id);
                true
            } else {
                false
            }
        });
        let id = starting_id.unwrap();
        let stopper = Arc::clone(&recorder);
        let stop_id = id.clone();
        let stop_handle = thread::spawn(move || stopper.stop(&stop_id));
        thread::sleep(Duration::from_millis(150));
        assert!(
            !stop_handle.is_finished(),
            "stop during Starting must wait for startup to resolve"
        );
        let (lock, ready) = &*release;
        *lock.lock().unwrap() = true;
        ready.notify_all();
        let started = start_handle.join().unwrap().unwrap();
        assert_eq!(started, id);
        let report = stop_handle.join().unwrap().unwrap();
        assert_eq!(report.id, id);
        assert_eq!(recorder.status().unwrap(), RecorderStatus::Idle);
    }

    #[test]
    fn a_failed_transcribing_write_does_not_force_a_failed_finish() {
        let root = tempfile::tempdir().unwrap();
        let id = RecordingId::new("1765262400000-9").unwrap();
        let mut base = MeetingManifest {
            schema_version: SCHEMA_VERSION,
            id: id.as_str().to_owned(),
            title: "Transcribing write".to_owned(),
            status: MeetingStatus::Transcribing,
            created_at_ms: 1_765_262_400_000,
            ended_at_ms: Some(1_765_262_401_000),
            duration_ms: Some(1_000),
            system: TrackManifest::default(),
            microphone: TrackManifest::default(),
            error: None,
            app: None,
            tags: Vec::new(),
            extra: serde_json::Map::new(),
        };
        base.system.file = "system.wav".to_owned();
        base.microphone.file = "microphone.wav".to_owned();
        let folder = Arc::new(MeetingFolder::create(root.path(), &base).unwrap());
        let base_for_finish = base.clone();
        let pending = Box::new(PendingFinish {
            id: id.clone(),
            folder: Arc::clone(&folder),
            levels: Arc::new(LevelShared::default()),
            base: base_for_finish,
            coalesced: Vec::new(),
            capture_error: None,
            transcription_error: None,
            has_audio: true,
            interrupted_by_drop: false,
            transcribing_write_error: Some("intermediate write failed".to_owned()),
            duration_ms: 1_000,
            no_speech: true,
        });
        let report = match NativeRecorder::attempt_finish(pending) {
            Ok(report) => report,
            Err(failure) => panic!("finish must succeed: {:?}", failure.error),
        };
        assert_eq!(report.id, id);
        assert!(report.no_speech);
        let manifest = read_manifest(folder.path());
        assert_eq!(manifest.status, MeetingStatus::Complete);
        assert_eq!(manifest.error, None);
    }

    #[test]
    fn a_missing_transcriber_preserves_capture_and_names_the_failure() {
        let root = tempfile::tempdir().unwrap();
        let recorder = repeating_speech_recorder(
            root.path(),
            Box::new(|| Err(RecorderError::Unavailable("no worker or model".to_owned()))),
        );
        let id = recorder.start(&StartRequest::default()).unwrap();
        let folder = root.path().join(id.as_str());
        wait_until("the microphone track to be written", || {
            wav_samples(&folder.join("microphone.wav")) > 0
        });
        assert!(!recorder.stop(&id).unwrap().no_speech);
        assert_eq!(recorder.status().unwrap(), RecorderStatus::Idle);
        let manifest = read_manifest(&folder);
        assert_eq!(manifest.status, MeetingStatus::Interrupted);
        let error = manifest.error.as_deref().unwrap();
        assert!(
            error.contains("transcription engine failed to start"),
            "{error}"
        );
        assert!(error.contains("no worker or model"), "{error}");
    }

    #[test]
    fn availability_probe_overrides_the_headless_default() {
        let root = tempfile::tempdir().unwrap();
        let recorder = NativeRecorder::with_factories_and_availability_probe(
            root.path().to_path_buf(),
            Box::new(|| Ok(Box::new(FakeTranscriber) as Box<dyn Transcriber>)),
            Box::new(|_request, _clock| {
                Ok(SourcePair {
                    microphone: None,
                    system: None,
                })
            }),
            || Availability::Unavailable("test capture unavailable".to_owned()),
        );
        assert!(matches!(
            recorder.availability(),
            Availability::Unavailable(_)
        ));
        let headless = fixture_recorder(root.path(), None, None);
        assert_eq!(headless.availability(), Availability::Ready);
    }

    /// Delivers exactly one packet per release, then ends.
    struct GatedSource {
        release: Arc<AtomicBool>,
        delivered: Arc<std::sync::atomic::AtomicU32>,
        sent: u32,
    }

    impl AudioSource for GatedSource {
        fn source(&self) -> Source {
            Source::Microphone
        }

        fn recv(&mut self, timeout: Duration) -> SourceEvent {
            if self.sent == u32::MAX {
                return SourceEvent::Ended;
            }
            if !self.release.swap(false, Ordering::AcqRel) {
                thread::sleep(timeout);
                return SourceEvent::Timeout;
            }
            self.sent += 1;
            self.delivered
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            SourceEvent::Packet(Packet {
                source: Source::Microphone,
                samples: vec![0.2; 48_000],
                sample_rate: ASR_SAMPLE_RATE,
                pts_us: None,
                arrival_us: 0,
                resumed: false,
            })
        }

        fn stop(&mut self) {
            self.sent = u32::MAX;
        }
    }

    /// A microphone that opened dead: exact zeros, with its warning showing.
    struct DeadMicrophone {
        packets: FixtureSource,
        warned: Arc<AtomicBool>,
    }

    impl AudioSource for DeadMicrophone {
        fn source(&self) -> Source {
            Source::Microphone
        }

        fn recv(&mut self, timeout: Duration) -> SourceEvent {
            match self.packets.recv(timeout) {
                SourceEvent::Ended => {
                    thread::sleep(timeout);
                    SourceEvent::Timeout
                }
                event => event,
            }
        }

        fn stop(&mut self) {}

        fn warning(&self) -> Option<TrackWarning> {
            self.warned
                .load(Ordering::Acquire)
                .then_some(TrackWarning::DigitalSilence)
        }
    }

    #[test]
    fn a_dead_microphone_warns_while_recording_and_finishes_without_speech() {
        let root = tempfile::tempdir().unwrap();
        let warned = Arc::new(AtomicBool::new(true));
        let recorder = custom_recorder(
            root.path(),
            Some(Box::new(DeadMicrophone {
                packets: FixtureSource::new(
                    Source::Microphone,
                    ASR_SAMPLE_RATE,
                    &[0.0; 32_000],
                    1_600,
                ),
                warned: Arc::clone(&warned),
            })),
            None,
            Box::new(|| Ok(Box::new(FakeTranscriber) as Box<dyn Transcriber>)),
        );
        assert_eq!(recorder.warning(), None);
        let id = recorder.start(&StartRequest::default()).unwrap();
        wait_until("the warning to show", || recorder.warning().is_some());
        recorder.pause(&id).unwrap();
        assert_eq!(recorder.warning(), None);
        recorder.resume(&id).unwrap();
        assert!(recorder.warning().is_some());
        warned.store(false, Ordering::Release);
        wait_until("the warning to clear", || recorder.warning().is_none());
        let report = recorder.stop(&id).unwrap();
        assert!(report.no_speech);
        assert!(!recorder.stop(&id).unwrap().no_speech);
        let manifest = read_manifest(&root.path().join(id.as_str()));
        assert_eq!(manifest.status, MeetingStatus::Complete);
        assert_eq!(manifest.extra["microphone_warning"], "digital_silence");
    }

    #[test]
    fn pause_discards_audio_and_stop_is_scoped_to_the_recording() {
        let root = tempfile::tempdir().unwrap();
        let release = Arc::new(AtomicBool::new(false));
        let delivered = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let recorder = custom_recorder(
            root.path(),
            Some(Box::new(GatedSource {
                release: Arc::clone(&release),
                delivered: Arc::clone(&delivered),
                sent: 0,
            })),
            None,
            Box::new(|| Ok(Box::new(FakeTranscriber) as Box<dyn Transcriber>)),
        );
        let id = recorder.start(&StartRequest::default()).unwrap();
        let folder = root.path().join(id.as_str());

        release.store(true, Ordering::Release);
        wait_until("the first packet to reach the track", || {
            recorder
                .levels()
                .ok()
                .flatten()
                .is_some_and(|levels| levels.microphone > 0.0)
        });

        let wrong = RecordingId::new("999-1").unwrap();
        assert!(matches!(
            recorder.pause(&wrong),
            Err(RecorderError::NotRecording)
        ));
        assert!(matches!(
            recorder.stop(&wrong),
            Err(RecorderError::NotRecording)
        ));
        assert!(matches!(
            recorder.status().unwrap(),
            RecorderStatus::Recording { .. }
        ));

        recorder.pause(&id).unwrap();
        assert!(recorder.is_paused(&id));
        assert_eq!(recorder.levels().unwrap(), Some(Levels::default()));
        release.store(true, Ordering::Release);
        wait_until("the paused packet to be delivered", || {
            delivered.load(std::sync::atomic::Ordering::Acquire) == 2
        });
        thread::sleep(Duration::from_millis(200));

        recorder.resume(&id).unwrap();
        assert!(!recorder.is_paused(&id));
        release.store(true, Ordering::Release);
        wait_until("the resumed packet to be delivered", || {
            delivered.load(std::sync::atomic::Ordering::Acquire) == 3
        });
        thread::sleep(Duration::from_millis(200));
        recorder.stop(&id).unwrap();
        let manifest = read_manifest(&folder);
        assert_eq!(manifest.microphone.samples, 96_000);
        assert!(manifest.microphone.gaps.is_empty());
        assert_eq!(manifest.status, MeetingStatus::Complete);
    }

    #[test]
    fn detailed_worker_exits_are_still_fatal() {
        assert!(fatal_transcribe_error(&TranscribeError::Engine(
            "ASR worker exited; ASR worker stderr tail: crash".to_owned()
        )));
        assert!(fatal_transcribe_error(&TranscribeError::WorkerExited));
        assert!(!fatal_transcribe_error(&TranscribeError::Engine(
            "decode failed".to_owned()
        )));
    }

    #[test]
    fn send_job_counts_every_unsent_chunk_including_after_disconnect() {
        let root = tempfile::tempdir().unwrap();
        let mut pipeline = Pipeline::new(
            Source::Microphone,
            None,
            root.path().join("microphone.wav"),
            "microphone.wav",
            Arc::new(AtomicBool::new(false)),
        );
        let (sender, receiver) = mpsc::sync_channel(1);
        let mut open = true;
        drop(receiver);
        pipeline.send_job(&sender, &mut open, vec![0.1; 16], 0, 16);
        assert_eq!(pipeline.dropped_chunks, 1);
        assert!(!open);
        pipeline.send_job(&sender, &mut open, vec![0.1; 16], 16, 32);
        assert_eq!(
            pipeline.dropped_chunks, 2,
            "chunks after the disconnect must still be counted"
        );
        pipeline.send_job(&sender, &mut open, Vec::new(), 32, 32);
        assert_eq!(pipeline.dropped_chunks, 2, "empty chunks are not drops");
    }

    /// Delivers the packets a test queues, with the arrival times it chose.
    #[derive(Clone, Default)]
    struct QueuedSource {
        shared: Arc<Mutex<(VecDeque<Packet>, u32, bool)>>,
    }

    impl QueuedSource {
        fn push(&self, arrival_us: u64, samples: usize) {
            self.push_resumed(arrival_us, samples, false);
        }

        fn push_resumed(&self, arrival_us: u64, samples: usize, resumed: bool) {
            let mut shared = self.shared.lock().unwrap();
            shared.0.push_back(Packet {
                source: Source::Microphone,
                samples: vec![0.2; samples],
                sample_rate: ASR_SAMPLE_RATE,
                pts_us: None,
                arrival_us,
                resumed,
            });
            shared.1 = 0;
        }

        /// Waits until capture has polled again after taking every packet,
        /// so each queued packet has been handled.
        fn wait_handled(&self) {
            wait_until("queued packets to be handled", || {
                let shared = self.shared.lock().unwrap();
                shared.0.is_empty() && shared.1 > 0
            });
        }
    }

    impl AudioSource for QueuedSource {
        fn source(&self) -> Source {
            Source::Microphone
        }

        fn recv(&mut self, timeout: Duration) -> SourceEvent {
            let mut shared = self.shared.lock().unwrap();
            if shared.2 {
                return SourceEvent::Ended;
            }
            if let Some(packet) = shared.0.pop_front() {
                return SourceEvent::Packet(packet);
            }
            shared.1 += 1;
            drop(shared);
            thread::sleep(timeout.min(Duration::from_millis(1)));
            SourceEvent::Timeout
        }

        fn stop(&mut self) {
            self.shared.lock().unwrap().2 = true;
        }
    }

    #[test]
    fn paused_time_is_left_out_of_the_track() {
        let root = tempfile::tempdir().unwrap();
        let source = QueuedSource::default();
        let clock = Arc::new(AtomicU64::new(0));
        let reader = Arc::clone(&clock);
        let recorder = custom_recorder(
            root.path(),
            Some(Box::new(source.clone())),
            None,
            Box::new(|| Ok(Box::new(FakeTranscriber) as Box<dyn Transcriber>)),
        )
        .with_capture_clock(Arc::new(move || reader.load(Ordering::Acquire)));
        let id = recorder.start(&StartRequest::default()).unwrap();
        source.push(1_000_000, 16_000);
        source.wait_handled();
        clock.store(1_000_000, Ordering::Release);
        recorder.pause(&id).unwrap();
        source.push(2_000_000, 16_000);
        source.wait_handled();
        clock.store(3_000_000, Ordering::Release);
        recorder.resume(&id).unwrap();
        source.push(4_000_000, 16_000);
        source.wait_handled();
        recorder.stop(&id).unwrap();
        let manifest = read_manifest(&root.path().join(id.as_str()));
        assert_eq!(manifest.microphone.samples, 32_000, "{manifest:?}");
        assert!(manifest.microphone.gaps.is_empty(), "{manifest:?}");
    }

    /// The system track of a recording whose microphone began at 200 ms.
    fn system_track_after(pause: bool, system_us: &[u64]) -> TrackManifest {
        let root = tempfile::tempdir().unwrap();
        let (microphone, system) = (QueuedSource::default(), QueuedSource::default());
        let clock = Arc::new(AtomicU64::new(0));
        let reader = Arc::clone(&clock);
        let recorder = custom_recorder(
            root.path(),
            Some(Box::new(microphone.clone())),
            Some(Box::new(system.clone())),
            Box::new(|| Ok(Box::new(FakeTranscriber) as Box<dyn Transcriber>)),
        )
        .with_capture_clock(Arc::new(move || reader.load(Ordering::Acquire)));
        let id = recorder.start(&StartRequest::default()).unwrap();
        microphone.push(200_000, 1_600);
        microphone.wait_handled();
        let (last, earlier) = system_us.split_last().unwrap();
        if pause {
            clock.store(10_000_000, Ordering::Release);
            recorder.pause(&id).unwrap();
        }
        for at in earlier {
            system.push(*at, 1_600);
            system.wait_handled();
        }
        if pause {
            clock.store(20_000_000, Ordering::Release);
            recorder.resume(&id).unwrap();
        }
        system.push(*last, 1_600);
        system.wait_handled();
        recorder.stop(&id).unwrap();
        read_manifest(&root.path().join(id.as_str())).system
    }

    #[test]
    fn a_track_that_starts_late_is_padded_from_the_recordings_start() {
        for (arrival_us, samples) in [(30_200_000, 480_000), (1_300_000, 17_600)] {
            let track = system_track_after(false, &[arrival_us]);
            assert_eq!(track.samples, samples, "{track:?}");
            assert_eq!(track.first_arrival_us, Some(200_000));
        }
        let prompt = system_track_after(false, &[400_000]);
        assert_eq!(prompt.samples, 1_600, "{prompt:?}");
        assert_eq!(prompt.first_arrival_us, Some(400_000));
    }

    #[test]
    fn a_track_that_starts_in_a_pause_is_padded_by_the_time_recorded() {
        let track = system_track_after(true, &[15_000_000, 30_200_000]);
        assert_eq!(track.samples, 320_000, "{track:?}");
    }

    #[test]
    fn transcript_times_include_the_padded_gap() {
        let root = tempfile::tempdir().unwrap();
        let source = QueuedSource::default();
        let recorder = custom_recorder(
            root.path(),
            Some(Box::new(source.clone())),
            None,
            Box::new(|| Ok(Box::new(FakeTranscriber) as Box<dyn Transcriber>)),
        );
        let id = recorder.start(&StartRequest::default()).unwrap();
        source.push(1_000_000, 16_000);
        source.push(4_000_000, 16_000);
        source.wait_handled();
        recorder.stop(&id).unwrap();
        let folder = root.path().join(id.as_str());
        let manifest = read_manifest(&folder);
        assert_eq!(manifest.microphone.samples, 48_000, "{manifest:?}");
        let transcript = fs::read_to_string(folder.join("transcript.ndjson")).unwrap();
        assert!(
            transcript.contains("speech microphone 0-1000"),
            "{transcript}"
        );
        assert!(
            transcript.contains("speech microphone 2000-3000"),
            "{transcript}"
        );
    }
    /// Delivers a scripted sequence once, then reports timeouts.
    struct ScriptedCaptureSource {
        events: VecDeque<SourceEvent>,
        delivered: Arc<AtomicU32>,
    }

    impl ScriptedCaptureSource {
        fn boxed(events: Vec<SourceEvent>) -> Box<dyn AudioSource> {
            Self::reporting(events, Arc::new(AtomicU32::new(0)))
        }

        fn reporting(events: Vec<SourceEvent>, delivered: Arc<AtomicU32>) -> Box<dyn AudioSource> {
            Box::new(Self {
                events: events.into(),
                delivered,
            })
        }
    }

    impl AudioSource for ScriptedCaptureSource {
        fn source(&self) -> Source {
            Source::Microphone
        }

        fn recv(&mut self, _timeout: Duration) -> SourceEvent {
            let event = self.events.pop_front().unwrap_or(SourceEvent::Timeout);
            if matches!(event, SourceEvent::Packet(_)) {
                self.delivered.fetch_add(1, Ordering::AcqRel);
            }
            event
        }

        fn stop(&mut self) {}
    }

    /// Reports each packet another source delivers.
    struct ReportingSource {
        inner: Box<dyn AudioSource>,
        delivered: Arc<AtomicU32>,
    }

    impl AudioSource for ReportingSource {
        fn source(&self) -> Source {
            self.inner.source()
        }

        fn recv(&mut self, timeout: Duration) -> SourceEvent {
            let event = self.inner.recv(timeout);
            if matches!(event, SourceEvent::Packet(_)) {
                self.delivered.fetch_add(1, Ordering::AcqRel);
            }
            event
        }

        fn stop(&mut self) {
            self.inner.stop();
        }
    }

    fn scripted_packet(arrival_us: u64, samples: usize) -> SourceEvent {
        SourceEvent::Packet(Packet {
            source: Source::Microphone,
            samples: vec![0.2; samples],
            sample_rate: ASR_SAMPLE_RATE,
            pts_us: None,
            arrival_us,
            resumed: false,
        })
    }

    #[test]
    fn a_reopened_microphone_continues_the_same_track_without_an_error() {
        let root = tempfile::tempdir().unwrap();
        let initial = ScriptedCaptureSource::boxed(vec![
            scripted_packet(100_000, 1_600),
            SourceEvent::Failed("microphone device died".to_owned()),
        ]);
        let reopened_delivered = Arc::new(AtomicU32::new(0));
        let reopened = ScriptedCaptureSource::reporting(
            vec![scripted_packet(200_000, 1_600)],
            Arc::clone(&reopened_delivered),
        );
        let mut slot = Some(reopened);
        let supervised = crate::capture::supervisor::Supervised::new(
            initial,
            move || Ok(slot.take().expect("one reopen")),
            None,
        );
        let recorder = fixture_recorder(root.path(), Some(Box::new(supervised)), None);
        let id = recorder.start(&StartRequest::default()).unwrap();
        let folder = root.path().join(id.as_str());
        wait_until("the reopened microphone packet to be delivered", || {
            reopened_delivered.load(Ordering::Acquire) == 1
        });
        recorder.stop(&id).unwrap();
        let manifest = read_manifest(&folder);
        assert_eq!(manifest.status, MeetingStatus::Complete, "{manifest:?}");
        assert_eq!(manifest.error, None, "{manifest:?}");
        assert_eq!(manifest.microphone.samples, 3_200, "{manifest:?}");
    }

    #[test]
    fn the_other_track_records_during_an_outage_and_stop_names_the_missing_source() {
        let root = tempfile::tempdir().unwrap();
        let initial = ScriptedCaptureSource::boxed(vec![SourceEvent::Failed(
            "microphone device died".to_owned(),
        )]);
        let supervised = crate::capture::supervisor::Supervised::new(
            initial,
            || Err(RecorderError::Device("still missing".to_owned())),
            None,
        );
        let system_audio = vec![0.2_f32; 16_000];
        let system_delivered = Arc::new(AtomicU32::new(0));
        let system = ReportingSource {
            inner: Box::new(FixtureSource::new(
                Source::System,
                ASR_SAMPLE_RATE,
                &system_audio,
                1_600,
            )),
            delivered: Arc::clone(&system_delivered),
        };
        let recorder = fixture_recorder(
            root.path(),
            Some(Box::new(supervised)),
            Some(Box::new(system)),
        );
        let id = recorder.start(&StartRequest::default()).unwrap();
        let folder = root.path().join(id.as_str());
        wait_until("a system packet to be delivered", || {
            system_delivered.load(Ordering::Acquire) >= 1
        });
        recorder.stop(&id).unwrap();
        let manifest = read_manifest(&folder);
        assert_eq!(manifest.status, MeetingStatus::Interrupted, "{manifest:?}");
        assert!(manifest.system.samples >= 1_600, "{manifest:?}");
        assert!(
            manifest
                .error
                .as_deref()
                .is_some_and(|error| error.contains("microphone device died")),
            "{manifest:?}"
        );
    }

    /// Deterministic noise at an RMS level in dBFS.
    fn level_noise(duration_ms: usize, level_db: f32, seed: &mut u32) -> Vec<f32> {
        let amplitude = 10_f32.powf(level_db / 20.0) * 3_f32.sqrt();
        (0..duration_ms * 16)
            .map(|_| {
                *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                amplitude * ((*seed >> 8) as f32 / (1_u32 << 24) as f32 * 2.0 - 1.0)
            })
            .collect()
    }

    /// Everything `source`'s pipeline queues for transcription from `audio`.
    fn queued_audio(source: Source, audio: &[f32]) -> Vec<f32> {
        let mut pipeline = Pipeline::new(
            source,
            None,
            PathBuf::new(),
            "track.wav",
            Arc::new(AtomicBool::new(false)),
        );
        let (jobs, receiver) = mpsc::sync_channel(64);
        let mut open = true;
        pipeline.feed_asr(audio, &jobs, &mut open);
        let rest = std::mem::take(&mut pipeline.buffer);
        pipeline.send_job(&jobs, &mut open, rest, pipeline.chunk_start, pipeline.fed);
        drop(jobs);
        receiver.into_iter().flat_map(|job| job.samples).collect()
    }

    #[test]
    fn only_a_quiet_microphone_is_raised_for_transcription() {
        let mut seed = 11;
        let mut audio = level_noise(1_000, -70.0, &mut seed);
        audio.extend(level_noise(2_000, -48.0, &mut seed));
        let mut loudest = TrackLevel::default();
        for frame in queued_audio(Source::Microphone, &audio).chunks(FRAME_SAMPLES) {
            loudest.hear(frame);
        }
        let raised = loudest.loud_dbfs().unwrap();
        assert!((-24.0..=-18.0).contains(&raised), "{raised}");
        assert_eq!(queued_audio(Source::System, &audio), audio);
    }

    #[test]
    fn a_normal_microphone_is_transcribed_exactly_as_captured() {
        let mut seed = 11;
        let mut audio = level_noise(1_000, -50.0, &mut seed);
        audio.extend(level_noise(300, -20.0, &mut seed));
        audio.extend(level_noise(3_000, -50.0, &mut seed));
        let queued = queued_audio(Source::Microphone, &audio);
        assert_eq!(queued.len(), audio.len());
        assert_eq!(queued[16_000..], audio[16_000..]);
    }

    fn pipeline_packet(sample_rate: u32, samples: usize, arrival_us: u64, resumed: bool) -> Packet {
        Packet {
            source: Source::Microphone,
            samples: vec![0.2; samples],
            sample_rate,
            pts_us: None,
            arrival_us,
            resumed,
        }
    }

    fn drive_pipeline(pipeline: &mut Pipeline, packet: Packet) -> Option<String> {
        let (jobs, _receiver) = mpsc::sync_channel(8);
        let mut open = true;
        let mut envelope = EchoEnvelope::default();
        let levels = LevelShared::default();
        let mut error = None;
        pipeline.handle_packet(packet, &mut envelope, &jobs, &mut open, &levels, &mut error);
        error
    }

    /// The gain after normal speech, a device gap of `gap_s`, then quiet speech.
    fn gain_after_gap(gap_s: u64) -> f32 {
        let root = tempfile::tempdir().unwrap();
        let mut pipeline = Pipeline::new(
            Source::Microphone,
            None,
            root.path().join("microphone.wav"),
            "microphone.wav",
            Arc::new(AtomicBool::new(false)),
        );
        let mut seed = 11;
        for (level_db, arrival_us, resumed) in [
            (-20.0, 1_000_000, false),
            (-48.0, (gap_s + 2) * 1_000_000, true),
        ] {
            let packet = Packet {
                samples: level_noise(1_000, level_db, &mut seed),
                ..pipeline_packet(16_000, 0, arrival_us, resumed)
            };
            assert_eq!(drive_pipeline(&mut pipeline, packet), None);
        }
        pipeline.level.gain()
    }

    #[test]
    fn speech_before_a_long_device_gap_no_longer_counts_as_recent() {
        assert_eq!(gain_after_gap(20), 1.0);
        assert!(gain_after_gap(61) > 10.0);
    }

    #[test]
    fn a_rate_change_on_resume_rebuilds_the_resampler_and_carries_the_marker() {
        let root = tempfile::tempdir().unwrap();
        let mut pipeline = Pipeline::new(
            Source::Microphone,
            None,
            root.path().join("microphone.wav"),
            "microphone.wav",
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(
            drive_pipeline(
                &mut pipeline,
                pipeline_packet(16_000, 1_600, 100_000, false)
            ),
            None
        );
        assert_eq!(
            drive_pipeline(&mut pipeline, pipeline_packet(48_000, 100, 500_000, true)),
            None
        );
        assert!(pipeline.pending_resumed);
        assert_eq!(
            drive_pipeline(
                &mut pipeline,
                pipeline_packet(48_000, 9_600, 700_000, false)
            ),
            None
        );
        assert_eq!(pipeline.input_rate, Some(48_000));
        assert!(!pipeline.pending_resumed);
        let writer = pipeline.writer.as_ref().expect("audio reached the track");
        assert_eq!(writer.manifest().gaps.len(), 1, "{:?}", writer.manifest());
    }

    /// 110 ms at 48 kHz leaves a tail inside the resampler.
    #[test]
    fn a_resume_at_the_same_rate_keeps_the_old_audio_before_the_gap() {
        let root = tempfile::tempdir().unwrap();
        let mut pipeline = Pipeline::new(
            Source::Microphone,
            None,
            root.path().join("microphone.wav"),
            "microphone.wav",
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(
            drive_pipeline(
                &mut pipeline,
                pipeline_packet(48_000, 5_280, 110_000, false)
            ),
            None
        );
        let before = pipeline.writer.as_ref().unwrap().manifest().samples;
        assert!(before < 1_760, "the resampler holds nothing back: {before}");
        assert_eq!(
            drive_pipeline(
                &mut pipeline,
                pipeline_packet(48_000, 9_600, 1_200_000, true)
            ),
            None
        );
        let manifest = pipeline.writer.as_ref().unwrap().manifest();
        assert_eq!(manifest.gaps.len(), 1, "{manifest:?}");
        assert!(
            manifest.gaps[0].start_ms >= 110,
            "the old audio must land before the gap: {manifest:?}"
        );
        assert!(!pipeline.resampler_stale);
    }

    #[test]
    fn a_reopened_tail_that_never_filled_the_resampler_is_still_padded() {
        let root = tempfile::tempdir().unwrap();
        let mut pipeline = Pipeline::new(
            Source::Microphone,
            None,
            root.path().join("microphone.wav"),
            "microphone.wav",
            Arc::new(AtomicBool::new(false)),
        );
        for packet in [
            pipeline_packet(16_000, 1_600, 100_000, false),
            pipeline_packet(48_000, 100, 400_000, true),
            pipeline_packet(48_000, 9_600, 900_000, true),
        ] {
            assert_eq!(drive_pipeline(&mut pipeline, packet), None);
        }
        let manifest = pipeline.writer.as_ref().unwrap().manifest();
        assert_eq!(manifest.gaps.len(), 2, "{manifest:?}");
        assert_eq!(manifest.gaps[0].start_ms, 100, "{manifest:?}");
    }

    /// The outage runs from 100 ms to 500 ms. The gap estimate is short by the
    /// first packet's 100 ms, and never includes audio the resampler holds.
    #[test]
    fn a_resumed_gap_excludes_audio_still_in_the_resampler() {
        let root = tempfile::tempdir().unwrap();
        let mut pipeline = Pipeline::new(
            Source::Microphone,
            None,
            root.path().join("microphone.wav"),
            "microphone.wav",
            Arc::new(AtomicBool::new(false)),
        );
        for packet in [
            pipeline_packet(16_000, 1_600, 100_000, false),
            pipeline_packet(48_000, 9_600, 700_000, true),
        ] {
            assert_eq!(drive_pipeline(&mut pipeline, packet), None);
        }
        assert!(pipeline.resampler.as_ref().unwrap().held_back_us() > 1_000);
        let manifest = pipeline.writer.as_ref().unwrap().manifest();
        assert_eq!(manifest.gaps.len(), 1, "{manifest:?}");
        assert!(
            manifest.gaps[0].duration_ms.abs_diff(300) <= 1,
            "{manifest:?}"
        );
    }

    #[test]
    fn a_rate_change_without_resume_still_fails() {
        let root = tempfile::tempdir().unwrap();
        let mut pipeline = Pipeline::new(
            Source::Microphone,
            None,
            root.path().join("microphone.wav"),
            "microphone.wav",
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(
            drive_pipeline(
                &mut pipeline,
                pipeline_packet(16_000, 1_600, 100_000, false)
            ),
            None
        );
        assert!(
            drive_pipeline(
                &mut pipeline,
                pipeline_packet(48_000, 4_800, 200_000, false)
            )
            .as_deref()
            .is_some_and(|error| error.contains("sample rate changed"))
        );
    }

    #[test]
    fn a_resume_during_pause_marks_the_first_packet_written_after_it() {
        let root = tempfile::tempdir().unwrap();
        let source = QueuedSource::default();
        let clock = Arc::new(AtomicU64::new(0));
        let reader = Arc::clone(&clock);
        let recorder = custom_recorder(
            root.path(),
            Some(Box::new(source.clone())),
            None,
            Box::new(|| Ok(Box::new(FakeTranscriber) as Box<dyn Transcriber>)),
        )
        .with_capture_clock(Arc::new(move || reader.load(Ordering::Acquire)));
        let id = recorder.start(&StartRequest::default()).unwrap();
        source.push(20_000, 320);
        source.wait_handled();
        clock.store(20_000, Ordering::Release);
        recorder.pause(&id).unwrap();
        source.push_resumed(1_000_000, 3_200, true);
        source.wait_handled();
        clock.store(3_000_000, Ordering::Release);
        recorder.resume(&id).unwrap();
        source.push(3_520_000, 3_200);
        source.wait_handled();
        recorder.stop(&id).unwrap();
        let manifest = read_manifest(&root.path().join(id.as_str()));
        assert_eq!(manifest.microphone.samples, 8_320, "{manifest:?}");
        assert_eq!(manifest.microphone.gaps.len(), 1, "{manifest:?}");
        assert_eq!(manifest.microphone.gaps[0].duration_ms, 300, "{manifest:?}");
    }
}
