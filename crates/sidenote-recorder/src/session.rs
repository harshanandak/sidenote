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
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use crate::ASR_SAMPLE_RATE;
use crate::Source;
use crate::backend::{
    Availability, BackendKind, Levels, RecorderBackend, RecorderError, RecorderStatus, RecordingId,
    StartRequest, StopReport,
};
use crate::capture::{AudioSource, Packet, SourceEvent};
use crate::dsp::{LevelMeter, Resampler};
use crate::echo::{EchoEnvelope, Signal};
use crate::folder::{
    MeetingFolder, MeetingManifest, MeetingStatus, SCHEMA_VERSION, TrackManifest, TranscriptEntry,
    coalesce_transcript, new_recording_id,
};
use crate::segment::{FRAME_SAMPLES, PauseSegmenter};
use crate::track::TrackWriter;
use crate::transcriber::{Chunk, LanguageHint, Transcriber};

/// Chunks queued for the transcription worker before capture waits.
const CHUNK_QUEUE_CAPACITY: usize = 32;
/// Capture poll timeout per source.
const POLL_INTERVAL: Duration = Duration::from_millis(10);

/// The capture sources for one recording: the microphone track and, when
/// system audio was requested and opened, the system track.
pub struct SourcePair {
    /// The microphone source, when the meeting records the local user.
    pub microphone: Option<Box<dyn AudioSource>>,
    /// The system-output source, when the meeting records remote audio.
    pub system: Option<Box<dyn AudioSource>>,
}

/// Builds the transcriber for one recording.
pub type TranscriberFactory =
    Box<dyn FnMut() -> Result<Box<dyn Transcriber>, RecorderError> + Send>;

/// Opens the capture sources for one recording on the shared capture clock.
pub type SourceFactory =
    Box<dyn FnMut(&StartRequest, Instant) -> Result<SourcePair, RecorderError> + Send>;

/// Live levels shared between the capture thread and [`RecorderBackend::levels`].
#[derive(Default)]
struct LevelShared {
    microphone: AtomicU32,
    system: AtomicU32,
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

/// What the capture thread hands back when it ends.
struct CaptureOutcome {
    system: TrackManifest,
    microphone: TrackManifest,
    error: Option<String>,
    envelope: EchoEnvelope,
}

impl CaptureOutcome {
    /// The outcome reported when the capture thread panicked.
    fn panicked() -> Self {
        Self {
            system: TrackManifest {
                file: "system.wav".to_owned(),
                ..TrackManifest::default()
            },
            microphone: TrackManifest {
                file: "microphone.wav".to_owned(),
                ..TrackManifest::default()
            },
            error: Some("capture thread panicked".to_owned()),
            envelope: EchoEnvelope::default(),
        }
    }
}

/// What the transcription worker hands back when it ends.
struct TranscriptionOutcome {
    entries: Vec<TranscriptEntry>,
    first_error: Option<String>,
}

/// A recording whose threads are still owned by the recorder state.
struct Active {
    id: RecordingId,
    folder: Arc<MeetingFolder>,
    manifest: MeetingManifest,
    clock: Instant,
    stop: Arc<AtomicBool>,
    levels: Arc<LevelShared>,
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
        last_finished: Option<(RecordingId, Option<u64>)>,
    },
    /// Capture and transcription threads are running.
    Recording { active: Box<Active> },
    /// Stop was accepted; the folder is being finalized.
    Finishing {
        id: RecordingId,
        levels: Arc<LevelShared>,
        clock: Instant,
    },
}

/// The native recorder: [`RecorderBackend`](crate::RecorderBackend) over the
/// capture sources, track writers, segmentation, transcription, and the
/// meeting folder (ADR 0011).
pub struct NativeRecorder {
    meetings_dir: PathBuf,
    make_transcriber: Mutex<TranscriberFactory>,
    make_sources: Mutex<SourceFactory>,
    headless_sources: bool,
    hint: Mutex<LanguageHint>,
    state: Mutex<State>,
}

impl NativeRecorder {
    /// A recorder whose transcriber is built by the caller, once per meeting:
    /// `transcriber` is handed to the first recording's worker thread, so a
    /// second recording on this recorder fails with
    /// [`RecorderError::Unavailable`]. Prefer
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
    /// with the real Windows capture sources.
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

    fn construct(
        meetings_dir: PathBuf,
        make_transcriber: TranscriberFactory,
        make_sources: SourceFactory,
        headless_sources: bool,
    ) -> Self {
        Self {
            meetings_dir,
            make_transcriber: Mutex::new(make_transcriber),
            make_sources: Mutex::new(make_sources),
            headless_sources,
            hint: Mutex::new(LanguageHint::default()),
            state: Mutex::new(State::Idle {
                last_finished: None,
            }),
        }
    }

    /// Sets the language hint handed to every chunk of later recordings.
    pub fn set_language_hint(&self, hint: LanguageHint) {
        *lock(&self.hint) = hint;
    }

    /// Writes the `failed` manifest for a start or setup that did not record.
    fn fail_setup(
        folder: &MeetingFolder,
        manifest: &mut MeetingManifest,
        clock: Instant,
        error: &RecorderError,
    ) {
        manifest.status = MeetingStatus::Failed;
        manifest.error = Some(error.to_string());
        manifest.ended_at_ms = Some(now_ms());
        manifest.duration_ms = Some(elapsed_ms(clock));
        let _ = folder.write_manifest(manifest);
    }

    /// Runs the stop half of the lifecycle outside the state lock: stops
    /// capture, joins both threads, suppresses microphone echo against the
    /// completed envelope, finalizes the transcript, and writes the final
    /// manifest.
    fn finish(&self, active: Box<Active>) -> Result<StopReport, RecorderError> {
        let Active {
            id,
            folder,
            manifest: template,
            clock,
            stop,
            levels: _,
            capture,
            transcribe,
        } = *active;
        stop.store(true, Ordering::Release);
        let capture_outcome = capture
            .and_then(|handle| handle.join().ok())
            .unwrap_or_else(CaptureOutcome::panicked);
        let CaptureOutcome {
            system,
            microphone,
            error: capture_error,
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
        let transcription =
            transcribe
                .and_then(|handle| handle.join().ok())
                .unwrap_or(TranscriptionOutcome {
                    entries: Vec::new(),
                    first_error: Some("transcription thread panicked".to_owned()),
                });
        let mut entries = transcription.entries;
        entries.sort_by_key(|entry| (entry.start_ms, source_order(entry.source)));
        let mut suppressed: u64 = 0;
        let kept: Vec<TranscriptEntry> = entries
            .into_iter()
            .filter(|entry| {
                if entry.source == Source::Microphone
                    && envelope.assess(entry.start_ms, entry.end_ms) == Some(Signal::Bleed)
                {
                    suppressed += 1;
                    false
                } else {
                    true
                }
            })
            .collect();
        manifest.extra.insert(
            "echo_suppressed_utterances".to_owned(),
            serde_json::Value::from(suppressed),
        );
        if let Some(error) = &transcription.first_error {
            manifest.extra.insert(
                "live_transcription_error".to_owned(),
                serde_json::Value::String(error.clone()),
            );
        }
        let has_audio = manifest.system.samples > 0 || manifest.microphone.samples > 0;
        let mut returned: Option<RecorderError> = None;
        match folder.finalize_transcript(&coalesce_transcript(kept)) {
            Ok(()) => {}
            Err(error) => {
                manifest.status = MeetingStatus::Failed;
                manifest.error = Some(error.to_string());
                returned = Some(error.into());
            }
        }
        if returned.is_none() {
            match &capture_error {
                Some(error) => {
                    manifest.status = if has_audio {
                        MeetingStatus::Interrupted
                    } else {
                        MeetingStatus::Failed
                    };
                    manifest.error = Some(error.clone());
                }
                None if !has_audio => {
                    manifest.status = MeetingStatus::Failed;
                    manifest.error = Some("no meeting audio was captured".to_owned());
                }
                None => {
                    manifest.status = MeetingStatus::Complete;
                    manifest.error = None;
                }
            }
        }
        if let Err(error) = transcribing_write {
            if returned.is_none() {
                let message = error.to_string();
                manifest.status = MeetingStatus::Failed;
                manifest.error = Some(format!("could not write manifest: {message}"));
                returned = Some(error.into());
            }
        }
        if let Err(error) = folder.write_manifest(&manifest)
            && returned.is_none()
        {
            returned = Some(error.into());
        }
        *lock(&self.state) = State::Idle {
            last_finished: Some((id.clone(), Some(duration_ms))),
        };
        match returned {
            Some(error) => Err(error),
            None => Ok(StopReport {
                id,
                duration_ms: Some(duration_ms),
            }),
        }
    }
}

impl RecorderBackend for NativeRecorder {
    fn kind(&self) -> BackendKind {
        BackendKind::Native
    }

    fn availability(&self) -> Availability {
        if self.headless_sources || cfg!(windows) {
            Availability::Ready
        } else {
            Availability::Unavailable(
                "native audio capture is only available on Windows".to_owned(),
            )
        }
    }

    fn start(&self, request: &StartRequest) -> Result<RecordingId, RecorderError> {
        let created_at_ms = now_ms();
        let id = new_recording_id(created_at_ms);
        let levels = Arc::new(LevelShared::default());
        let last_finished = {
            let mut state = lock(&self.state);
            match &*state {
                State::Idle { last_finished } => {
                    let previous = last_finished.clone();
                    *state = State::Starting {
                        id: id.clone(),
                        levels: Arc::clone(&levels),
                        last_finished: previous.clone(),
                    };
                    previous
                }
                _ => return Err(RecorderError::Busy),
            }
        };
        let restore_idle = |last_finished: Option<(RecordingId, Option<u64>)>| {
            *lock(&self.state) = State::Idle { last_finished };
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
            extra: serde_json::Map::new(),
        };
        let folder = match MeetingFolder::create(&self.meetings_dir, &manifest) {
            Ok(folder) => Arc::new(folder),
            Err(error) => {
                restore_idle(last_finished);
                return Err(error.into());
            }
        };
        let sources = {
            let mut make = lock(&self.make_sources);
            match (*make)(request, clock) {
                Ok(sources) => sources,
                Err(error) => {
                    Self::fail_setup(&folder, &mut manifest, clock, &error);
                    restore_idle(last_finished);
                    return Err(error);
                }
            }
        };
        let transcriber = {
            let mut make = lock(&self.make_transcriber);
            match (*make)() {
                Ok(transcriber) => transcriber,
                Err(error) => {
                    Self::fail_setup(&folder, &mut manifest, clock, &error);
                    restore_idle(last_finished);
                    return Err(error);
                }
            }
        };
        let hint = lock(&self.hint).clone();
        let (job_sender, job_receiver) = mpsc::sync_channel(CHUNK_QUEUE_CAPACITY);
        let transcribe_folder = Arc::clone(&folder);
        let transcribe = match thread::Builder::new()
            .name("sidenote-recorder-transcribe".to_owned())
            .spawn(move || run_transcription(transcriber, job_receiver, transcribe_folder, hint))
        {
            Ok(handle) => handle,
            Err(error) => {
                let recorder_error = RecorderError::Other(format!(
                    "could not start the transcription thread: {error}"
                ));
                Self::fail_setup(&folder, &mut manifest, clock, &recorder_error);
                restore_idle(last_finished);
                return Err(recorder_error);
            }
        };
        let stop = Arc::new(AtomicBool::new(false));
        let capture_folder = folder.path().to_path_buf();
        let capture_stop = Arc::clone(&stop);
        let capture_levels = Arc::clone(&levels);
        let capture = match thread::Builder::new()
            .name("sidenote-recorder-capture".to_owned())
            .spawn(move || {
                run_capture(
                    sources,
                    capture_folder,
                    job_sender,
                    capture_stop,
                    capture_levels,
                )
            }) {
            Ok(handle) => handle,
            Err(error) => {
                let recorder_error =
                    RecorderError::Other(format!("could not start the capture thread: {error}"));
                let _ = transcribe.join();
                Self::fail_setup(&folder, &mut manifest, clock, &recorder_error);
                restore_idle(last_finished);
                return Err(recorder_error);
            }
        };
        manifest.status = MeetingStatus::Recording;
        if let Err(error) = folder.write_manifest(&manifest) {
            stop.store(true, Ordering::Release);
            let _ = capture.join();
            let _ = transcribe.join();
            let recorder_error = RecorderError::from(error);
            Self::fail_setup(&folder, &mut manifest, clock, &recorder_error);
            restore_idle(last_finished);
            return Err(recorder_error);
        }
        *lock(&self.state) = State::Recording {
            active: Box::new(Active {
                id: id.clone(),
                folder,
                manifest,
                clock,
                stop,
                levels,
                capture: Some(capture),
                transcribe: Some(transcribe),
            }),
        };
        Ok(id)
    }

    fn stop(&self, id: &RecordingId) -> Result<StopReport, RecorderError> {
        enum Action {
            Record,
            AlreadyFinished(Option<u64>),
            Finishing(u64),
            Missing,
        }
        let mut state = lock(&self.state);
        let action = match &*state {
            State::Idle { last_finished } => match last_finished {
                Some((last_id, duration)) if last_id == id => Action::AlreadyFinished(*duration),
                _ => Action::Missing,
            },
            State::Starting { .. } => Action::Missing,
            State::Finishing {
                id: finishing_id,
                clock,
                ..
            } => {
                if finishing_id == id {
                    Action::Finishing(elapsed_ms(*clock))
                } else {
                    Action::Missing
                }
            }
            State::Recording { active } => {
                if active.id == *id {
                    Action::Record
                } else {
                    Action::Missing
                }
            }
        };
        match action {
            Action::Record => {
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
                *state = State::Finishing {
                    id: id.clone(),
                    levels: Arc::clone(&active.levels),
                    clock: active.clock,
                };
                drop(state);
                self.finish(active)
            }
            Action::AlreadyFinished(duration_ms) => Ok(StopReport {
                id: id.clone(),
                duration_ms,
            }),
            Action::Finishing(duration_ms) => Ok(StopReport {
                id: id.clone(),
                duration_ms: Some(duration_ms),
            }),
            Action::Missing => Err(RecorderError::NotRecording),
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
        })
    }

    fn levels(&self) -> Result<Option<Levels>, RecorderError> {
        Ok(match &*lock(&self.state) {
            State::Idle { .. } => None,
            State::Starting { levels, .. } | State::Finishing { levels, .. } => {
                Some(levels.levels())
            }
            State::Recording { active } => Some(active.levels.levels()),
        })
    }
}

impl Drop for NativeRecorder {
    fn drop(&mut self) {
        let active = {
            let mut state = lock(&self.state);
            match std::mem::replace(
                &mut *state,
                State::Idle {
                    last_finished: None,
                },
            ) {
                State::Recording { active } => Some(active),
                other => {
                    *state = other;
                    None
                }
            }
        };
        if let Some(mut active) = active {
            active.stop.store(true, Ordering::Release);
            if let Some(handle) = active.capture.take() {
                let _ = handle.join();
            }
            if let Some(handle) = active.transcribe.take() {
                let _ = handle.join();
            }
        }
    }
}

/// Opens the real Windows captures, or refuses on other targets.
fn open_default_sources(
    request: &StartRequest,
    clock: Instant,
) -> Result<SourcePair, RecorderError> {
    #[cfg(windows)]
    {
        let microphone =
            crate::capture::wasapi::MicrophoneCapture::open(request.microphone.as_deref(), clock)?;
        let system = if request.system_audio {
            Some(
                Box::new(crate::capture::loopback::SystemCapture::open(clock)?)
                    as Box<dyn AudioSource>,
            )
        } else {
            None
        };
        return Ok(SourcePair {
            microphone: Some(Box::new(microphone)),
            system,
        });
    }
    #[cfg(not(windows))]
    {
        let _ = (request, clock);
        return Err(RecorderError::Unavailable(
            "native audio capture is only available on Windows".to_owned(),
        ));
    }
}

/// Locks `mutex`, recovering a poisoned lock because the guarded values carry
/// no invariant a panic could break.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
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
    last_arrival_us: u64,
    flushed: bool,
    ended: bool,
}

impl Pipeline {
    fn new(
        source: Source,
        audio: Option<Box<dyn AudioSource>>,
        path: PathBuf,
        file: &'static str,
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
            last_arrival_us: 0,
            flushed: false,
            ended,
        }
    }

    /// Feeds resampled audio to the segmenter and queues each finished chunk.
    fn feed_asr(&mut self, samples: &[f32], jobs: &SyncSender<ChunkJob>, open: &mut bool) {
        for slice in samples.chunks(FRAME_SAMPLES) {
            self.buffer.extend_from_slice(slice);
            self.fed += slice.len();
            if let Some(cut) = self.segmenter.push(slice) {
                let take = cut.saturating_sub(self.chunk_start).min(self.buffer.len());
                if take > 0 {
                    let chunk: Vec<f32> = self.buffer.drain(..take).collect();
                    self.send_job(jobs, open, chunk, self.chunk_start, cut);
                }
                self.chunk_start = cut;
            }
        }
    }

    /// Queues one chunk, marking the queue closed once the worker is gone.
    fn send_job(
        &self,
        jobs: &SyncSender<ChunkJob>,
        open: &mut bool,
        samples: Vec<f32>,
        start_samples: usize,
        end_samples: usize,
    ) {
        if !*open || samples.is_empty() {
            return;
        }
        let job = ChunkJob {
            source: self.source,
            start_ms: ms_of(start_samples),
            end_ms: ms_of(end_samples),
            samples,
        };
        if jobs.send(job).is_err() {
            *open = false;
        }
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
        if let Some(mut resampler) = self.resampler.take() {
            let mut tail = resampler.push(&[]);
            tail.extend(resampler.flush());
            if !tail.is_empty() {
                if let Some(writer) = self.writer.as_mut() {
                    let tail_packet = Packet {
                        source: self.source,
                        samples: tail.clone(),
                        sample_rate: ASR_SAMPLE_RATE,
                        pts_us: None,
                        arrival_us: self.last_arrival_us,
                    };
                    if let Err(error) = writer.push(&tail_packet) {
                        note_error(capture_error, error.to_string());
                    }
                }
                envelope.push(self.source, ms_of(self.fed), &tail, ASR_SAMPLE_RATE);
                self.feed_asr(&tail, jobs, open);
            }
        }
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
        self.last_arrival_us = packet.arrival_us;
        self.meter.push(&packet.samples);
        levels.store(self.source, self.meter.level());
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
        let resampled = match self.resampler.as_mut() {
            Some(resampler) => resampler.push(&packet.samples),
            None => Vec::new(),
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
            arrival_us: packet.arrival_us,
        };
        let push_error = match self.writer.as_mut() {
            Some(writer) => writer.push(&track_packet).err(),
            None => None,
        };
        if let Some(error) = push_error {
            self.fail(error.to_string(), capture_error, jobs, open, envelope);
            return;
        }
        envelope.push(self.source, ms_of(self.fed), &resampled, ASR_SAMPLE_RATE);
        self.feed_asr(&resampled, jobs, open);
    }

    /// Finishes the track writer, creating an empty track that never received
    /// audio, and returns its manifest summary.
    fn finish_writer(self, capture_error: &mut Option<String>) -> TrackManifest {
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
            None => match TrackWriter::create(&self.path, ASR_SAMPLE_RATE)
                .and_then(|writer| writer.finish())
            {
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
/// and queueing chunks for the transcription worker.
fn run_capture(
    sources: SourcePair,
    directory: PathBuf,
    jobs: SyncSender<ChunkJob>,
    stop: Arc<AtomicBool>,
    levels: Arc<LevelShared>,
) -> CaptureOutcome {
    let SourcePair { microphone, system } = sources;
    let mut pipelines = [
        Pipeline::new(
            Source::Microphone,
            microphone,
            directory.join("microphone.wav"),
            "microphone.wav",
        ),
        Pipeline::new(
            Source::System,
            system,
            directory.join("system.wav"),
            "system.wav",
        ),
    ];
    let mut envelope = EchoEnvelope::default();
    let mut capture_error: Option<String> = None;
    let mut jobs_open = true;
    loop {
        if stop.load(Ordering::Acquire) || pipelines.iter().all(|pipeline| pipeline.ended) {
            break;
        }
        for pipeline in &mut pipelines {
            if pipeline.ended {
                continue;
            }
            let event = match pipeline.audio.as_mut() {
                Some(audio) => audio.recv(POLL_INTERVAL),
                None => {
                    pipeline.ended = true;
                    continue;
                }
            };
            match event {
                SourceEvent::Packet(packet) => {
                    pipeline.handle_packet(
                        packet,
                        &mut envelope,
                        &jobs,
                        &mut jobs_open,
                        &levels,
                        &mut capture_error,
                    );
                }
                SourceEvent::Timeout => {}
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
    }
    for pipeline in &mut pipelines {
        pipeline.finish_audio(&jobs, &mut jobs_open, &mut envelope, &mut capture_error);
    }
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
        envelope,
    }
}

/// Transcribes queued chunks until the capture thread drops the queue sender,
/// appending each non-empty reading to the live transcript.
fn run_transcription(
    mut transcriber: Box<dyn Transcriber>,
    jobs: Receiver<ChunkJob>,
    folder: Arc<MeetingFolder>,
    hint: LanguageHint,
) -> TranscriptionOutcome {
    let mut entries = Vec::new();
    let mut first_error: Option<String> = None;
    while let Ok(job) = jobs.recv() {
        let chunk = Chunk {
            samples: &job.samples,
            sample_rate: ASR_SAMPLE_RATE,
            start_ms: job.start_ms,
            source: job.source,
        };
        match transcriber.transcribe(&chunk, &hint) {
            Ok(transcript) => {
                let text = transcript.text.trim().to_owned();
                if text.is_empty() {
                    continue;
                }
                let entry = TranscriptEntry {
                    source: job.source,
                    start_ms: job.start_ms,
                    end_ms: job.end_ms.max(job.start_ms),
                    text,
                };
                if let Err(error) = folder.append_live(&entry)
                    && first_error.is_none()
                {
                    first_error = Some(format!("live transcript: {error}"));
                }
                entries.push(entry);
            }
            Err(error) => {
                if first_error.is_none() {
                    first_error = Some(error.to_string());
                }
            }
        }
    }
    TranscriptionOutcome {
        entries,
        first_error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::FixtureSource;
    use crate::transcriber::{TranscribeError, Transcript};
    use std::fs;
    use std::path::Path;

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
            if chunk.samples.iter().all(|sample| sample.abs() < 0.01) {
                return Ok(Transcript::default());
            }
            let source = match chunk.source {
                Source::System => "system",
                Source::Microphone => "microphone",
            };
            let end_ms =
                chunk.start_ms + chunk.samples.len() as u64 * 1_000 / u64::from(ASR_SAMPLE_RATE);
            Ok(Transcript {
                text: format!("speech {source} {}-{end_ms}", chunk.start_ms),
                ..Transcript::default()
            })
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
}
