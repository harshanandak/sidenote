//! [`NativeRecorder`]'s construction, controls and [`RecorderBackend`] surface.
//! Sidenote's own; starting, capturing, transcribing and finishing a recording
//! stay in the parent module beside the Hex code they follow.

use std::{
    path::PathBuf,
    sync::{Arc, Mutex, atomic::Ordering},
    time::Duration,
};

use super::lock;
use super::sources::{SourceFactory, device_capture_availability, open_default_sources};
use super::speakers::{ChoosePass, SpeakerPass, SpeakerRuns};
use super::state::{Active, FinishFailure, FinishingShared, PendingFinish, StartingShared, State};
use crate::backend::{
    Availability, BackendKind, Levels, RecorderBackend, RecorderError, RecorderStatus, RecordingId,
    StartRequest, StopReport,
};
use crate::transcriber::{LanguageHint, Transcriber};
use crate::warning::TrackWarning;

/// Default bound on joining the capture and transcription workers at stop.
const DEFAULT_JOIN_TIMEOUT: Duration = Duration::from_secs(5);

/// Builds the transcriber for one recording. The factory runs on a loader
/// thread owned by the recording's transcription worker, so a slow model load
/// never blocks capture or the caller of [`RecorderBackend::start`].
pub type TranscriberFactory =
    Box<dyn FnMut() -> Result<Box<dyn Transcriber>, RecorderError> + Send>;

/// Reads the shared capture clock in microseconds, the clock sources stamp
/// [`Packet::arrival_us`](crate::capture::Packet) on.
pub type CaptureClock = Arc<dyn Fn() -> u64 + Send + Sync>;

/// The native recorder: [`RecorderBackend`](crate::RecorderBackend) over the
/// capture sources, track writers, segmentation, transcription, and the
/// meeting folder (ADR 0011).
pub struct NativeRecorder {
    pub(super) meetings_dir: PathBuf,
    pub(super) make_transcriber: Arc<Mutex<TranscriberFactory>>,
    pub(super) make_sources: Mutex<SourceFactory>,
    pub(super) headless_sources: bool,
    pub(super) availability_probe: Option<Arc<dyn Fn() -> Availability + Send + Sync>>,
    pub(super) hint: Mutex<LanguageHint>,
    pub(super) state: Mutex<State>,
    /// How long `finish` waits for the capture thread (and for either
    /// thread during a failed start) before leaving it detached.
    pub(super) join_timeout: Duration,
    /// How long `finish` waits for the transcription worker; kept apart from
    /// `join_timeout` so a slow transcriber never costs the captured audio.
    pub(super) transcription_join_timeout: Duration,
    pub(super) capture_clock: Option<CaptureClock>,
    pub(super) diagnostic: fn(&str),
    pub(super) speaker_pass: Option<ChoosePass>,
    pub(super) speaker_runs: SpeakerRuns,
}

impl NativeRecorder {
    /// Receives content-free recording failure diagnostics.
    #[must_use]
    pub fn with_diagnostic(mut self, diagnostic: fn(&str)) -> Self {
        self.diagnostic = diagnostic;
        self
    }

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
            diagnostic: |_| {},
            speaker_pass: None,
            speaker_runs: SpeakerRuns::default(),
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

    /// Numbers the remote voices of later recordings with the pass `choose` returns.
    /// `choose` is asked as each recording finishes, inside [`RecorderBackend::stop`], so
    /// it must be quick. Without a pass, `stop` completes the recording itself and saves
    /// the whole remote side as one speaker.
    ///
    /// With one, `stop` saves the ordinary transcript and returns while the recording is
    /// still [`MeetingStatus::Transcribing`](crate::folder::MeetingStatus). The pass then
    /// runs at most once, on its own thread, and the recording completes when it ends,
    /// without numbers if it failed or was cancelled. Dropping the recorder does not stop
    /// it. A start on any recorder sharing `runs` cancels it, and so can the owner of `runs`.
    #[must_use]
    pub fn with_speaker_pass(
        mut self,
        choose: impl Fn() -> Option<SpeakerPass> + Send + Sync + 'static,
        runs: SpeakerRuns,
    ) -> Self {
        self.speaker_pass = Some(Arc::new(choose));
        self.speaker_runs = runs;
        self
    }

    /// Sets the language hint handed to every chunk of later recordings.
    pub fn set_language_hint(&self, hint: LanguageHint) {
        *lock(&self.hint) = hint;
    }

    fn capture_time_us(&self, active: &Active) -> u64 {
        match &self.capture_clock {
            Some(now_us) => now_us(),
            None => u64::try_from(active.clock.elapsed().as_micros()).unwrap_or(u64::MAX),
        }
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
                let now_us = self.capture_time_us(active);
                let pause = &active.pause_clock;
                if paused {
                    pause.pause(now_us);
                } else {
                    pause.resume(now_us);
                }
                active.paused.store(paused, Ordering::Release);
                Ok(())
            }
            _ => Err(RecorderError::NotRecording),
        }
    }

    /// Applies a finishing attempt's outcome to the recorder state and any
    /// concurrent stop callers, then returns the attempt's result.
    pub(super) fn settle_finish(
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

    /// Retries a failed finalization from its kept inputs.
    pub(super) fn retry_finish(
        &self,
        pending: Box<PendingFinish>,
        shared: Arc<FinishingShared>,
    ) -> Result<StopReport, RecorderError> {
        let attempt = Self::attempt_finish(pending);
        self.settle_finish(attempt, &shared)
    }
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
        self.start_recording(request)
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
                        capture_interrupted: false,
                        capture_unclosed: false,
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

    fn saving_progress(&self, id: &RecordingId) -> Option<(u64, bool)> {
        match &*lock(&self.state) {
            State::Recording { active } if active.id == *id => {
                let progress = &active.capture_progress;
                Some((
                    progress.displayed_ms(),
                    progress.failed.load(Ordering::Acquire),
                ))
            }
            _ => None,
        }
    }

    fn capture_reconnecting(&self, id: &RecordingId) -> bool {
        matches!(&*lock(&self.state), State::Recording { active }
            if active.id == *id && active.capture_progress.reconnecting.load(Ordering::Acquire))
    }

    fn capture_ended(&self, id: &RecordingId) -> bool {
        matches!(&*lock(&self.state), State::Recording { active }
            if active.id == *id && lock(&active.capture_progress.state).stage != super::CaptureStage::Capturing)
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

    fn computer_silent(&self, id: &RecordingId) -> bool {
        let state = lock(&self.state);
        let State::Recording { active } = &*state else {
            return false;
        };
        if active.id != *id || active.paused.load(Ordering::Acquire) {
            return false;
        }
        let now_us = self.capture_time_us(active);
        active.levels.computer_silent(&active.pause_clock, now_us)
    }

    fn warning(&self) -> Option<TrackWarning> {
        match &*lock(&self.state) {
            State::Recording { active } if !active.paused.load(Ordering::Acquire) => {
                if active.capture_progress.mic_stalled.load(Ordering::Acquire) {
                    Some(TrackWarning::DigitalSilence)
                } else {
                    active.levels.warnings.live()
                }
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
