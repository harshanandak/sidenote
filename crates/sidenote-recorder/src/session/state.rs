//! The recorder's lifecycle state and what its threads and `stop` callers share.
//! Sidenote's own; Hex has no counterpart.

use std::{
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::Instant,
};

use super::{CaptureProgress, TranscriptionOutcome, TranscriptionProgress, lock};
use crate::Source;
use crate::backend::{Levels, RecorderError, RecordingId, StopReport};
use crate::folder::{MeetingFolder, MeetingManifest, TranscriptEntry};
use crate::warning::TrackWarnings;

/// Paused time on the capture clock, shared with the capture thread so the
/// tracks leave paused spans out instead of padding them as device gaps.
#[derive(Default)]
pub(super) struct PauseClock {
    /// When the current pause began.
    pub(super) started_us: AtomicU64,
    /// Paused time of every finished pause.
    pub(super) total_us: AtomicU64,
}

/// Live levels shared between the capture thread and [`RecorderBackend::levels`].
#[derive(Default)]
pub(super) struct LevelShared {
    microphone: AtomicU32,
    system: AtomicU32,
    pub(super) warnings: TrackWarnings,
}

impl LevelShared {
    pub(super) fn store(&self, source: Source, level: f32) {
        let bits = level.to_bits();
        match source {
            Source::Microphone => self.microphone.store(bits, Ordering::Relaxed),
            Source::System => self.system.store(bits, Ordering::Relaxed),
        }
    }

    pub(super) fn levels(&self) -> Levels {
        Levels {
            microphone: f32::from_bits(self.microphone.load(Ordering::Relaxed)),
            system: f32::from_bits(self.system.load(Ordering::Relaxed)),
        }
    }
}

/// The outcome of one finishing attempt, shared with concurrent `stop`
/// callers so they wait for it instead of returning early.
pub(super) struct FinishingShared {
    outcome: Mutex<Option<Result<StopReport, String>>>,
    ready: Condvar,
}

impl FinishingShared {
    pub(super) fn new() -> Self {
        Self {
            outcome: Mutex::new(None),
            ready: Condvar::new(),
        }
    }

    pub(super) fn complete(&self, outcome: &Result<StopReport, RecorderError>) {
        let stored = match outcome {
            Ok(report) => Ok(report.clone()),
            Err(error) => Err(error.to_string()),
        };
        *lock(&self.outcome) = Some(stored);
        self.ready.notify_all();
    }

    pub(super) fn wait(&self) -> Result<StopReport, RecorderError> {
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

/// The resolved inputs of a finish, kept so a failed finalization can be
/// retried by a repeated `stop` call.
pub(super) struct PendingFinish {
    pub(super) id: RecordingId,
    pub(super) folder: Arc<MeetingFolder>,
    pub(super) levels: Arc<LevelShared>,
    pub(super) base: MeetingManifest,
    pub(super) coalesced: Vec<TranscriptEntry>,
    pub(super) capture_error: Option<String>,
    pub(super) transcription_error: Option<String>,
    pub(super) has_audio: bool,
    pub(super) interrupted_by_drop: bool,
    pub(super) transcribing_write_error: Option<String>,
    pub(super) duration_ms: u64,
    /// Nobody spoke, and no transcription trouble could be hiding speech.
    pub(super) no_speech: bool,
}

/// Why one finishing attempt did not succeed.
pub(super) struct FinishFailure {
    pub(super) pending: Box<PendingFinish>,
    pub(super) error: RecorderError,
    pub(super) retryable: bool,
}

/// The outcome of one in-flight start, shared with `stop` callers that
/// arrive while the recorder is `Starting` so they wait for startup to
/// resolve instead of reporting the recording missing.
pub(super) struct StartingShared {
    outcome: Mutex<Option<Option<String>>>,
    ready: Condvar,
}

impl StartingShared {
    pub(super) fn new() -> Self {
        Self {
            outcome: Mutex::new(None),
            ready: Condvar::new(),
        }
    }

    pub(super) fn resolve(&self, failure: Option<String>) {
        let mut guard = lock(&self.outcome);
        if guard.is_none() {
            *guard = Some(failure);
        }
        drop(guard);
        self.ready.notify_all();
    }

    pub(super) fn wait_outcome(&self) -> Option<String> {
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
pub(super) struct StartingGuard<'a> {
    pub(super) state: &'a Mutex<State>,
    pub(super) id: RecordingId,
    pub(super) shared: Arc<StartingShared>,
    pub(super) last_finished: Option<(RecordingId, Option<u64>)>,
    pub(super) armed: bool,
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
pub(super) struct Active {
    pub(super) id: RecordingId,
    pub(super) folder: Arc<MeetingFolder>,
    pub(super) manifest: MeetingManifest,
    pub(super) clock: Instant,
    pub(super) stop: Arc<AtomicBool>,
    pub(super) paused: Arc<AtomicBool>,
    pub(super) pause_clock: Arc<PauseClock>,
    pub(super) _sleep_guard: Option<crate::idle_sleep::PreventSleep>,
    pub(super) levels: Arc<LevelShared>,
    pub(super) shared_entries: Arc<Mutex<Vec<TranscriptEntry>>>,
    pub(super) capture_progress: Arc<CaptureProgress>,
    pub(super) transcription_progress: Arc<TranscriptionProgress>,
    pub(super) capture: Option<JoinHandle<()>>,
    pub(super) transcribe: Option<JoinHandle<TranscriptionOutcome>>,
}

/// The recorder's lifecycle state.
pub(super) enum State {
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
