//! The recorder's lifecycle state and what its threads and `stop` callers share.
//! Sidenote's own; Hex has no counterpart.

use std::{
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    thread::JoinHandle,
    time::Instant,
};

use super::speakers::Labels;
use super::{CaptureProgress, TranscriptionOutcome, TranscriptionProgress, lock};
use crate::Source;
use crate::backend::{Levels, RecorderError, RecordingId, StopReport};
use crate::capture::Packet;
use crate::folder::{MeetingFolder, MeetingManifest, TranscriptEntry};
use crate::warning::TrackWarnings;

#[derive(Default)]
struct PauseSpans {
    current: Option<u64>,
    finished: Vec<(u64, u64)>,
}

/// Paused spans on the capture clock, shared with the capture thread so tracks
/// leave paused spans out and drop delayed audio captured during a pause.
#[derive(Default)]
pub(super) struct PauseClock {
    has_pauses: AtomicBool,
    spans: Mutex<PauseSpans>,
}

impl PauseClock {
    pub(super) fn pause(&self, now_us: u64) {
        lock(&self.spans).current = Some(now_us);
        self.has_pauses.store(true, Ordering::Release);
    }

    pub(super) fn resume(&self, now_us: u64) {
        let mut spans = lock(&self.spans);
        if let Some(started) = spans.current.take()
            && now_us > started
        {
            spans.finished.push((started, now_us));
        }
    }

    /// Drops samples captured inside a pause span and shifts `packet.arrival_us`
    /// back by paused time before its last kept sample. Returns `false` if the
    /// whole packet was captured while paused.
    pub(super) fn exclude_paused(&self, packet: &mut Packet) -> bool {
        if !self.has_pauses.load(Ordering::Acquire)
            || packet.arrival_us == 0
            || packet.samples.is_empty()
            || packet.sample_rate == 0
        {
            return true;
        }
        let spans = lock(&self.spans);
        let rate = u128::from(packet.sample_rate);
        let end_us = packet.arrival_us;
        let dur_us = (u128::from(packet.samples.len() as u64) * 1_000_000 / rate) as u64;
        let start_us = end_us.saturating_sub(dur_us);
        let paused = |s: u64, e: u64| {
            spans
                .finished
                .iter()
                .copied()
                .chain(spans.current.map(|started| (started, u64::MAX)))
                .any(|(ps, pe)| s < pe && e > ps)
        };
        let paused_before = |at: u64| -> u64 {
            spans
                .finished
                .iter()
                .map(|&(ps, pe)| pe.min(at).saturating_sub(ps.min(at)))
                .sum()
        };
        if !paused(start_us, end_us) {
            packet.arrival_us = end_us.saturating_sub(paused_before(end_us));
            return true;
        }
        let mut kept = Vec::with_capacity(packet.samples.len());
        let mut last_end = start_us;
        for (i, &sample) in packet.samples.iter().enumerate() {
            let s = start_us + (u128::from(i as u64) * 1_000_000 / rate) as u64;
            let e = start_us + (u128::from(i as u64 + 1) * 1_000_000 / rate) as u64;
            if !paused(s, e) {
                kept.push(sample);
                last_end = e.min(end_us);
            }
        }
        if kept.is_empty() {
            return false;
        }
        packet.samples = kept;
        packet.arrival_us = last_end.saturating_sub(paused_before(last_end));
        true
    }
}

/// Live levels shared between the capture thread and [`RecorderBackend::levels`].
#[derive(Default)]
pub(super) struct LevelShared {
    microphone: AtomicU32,
    system: AtomicU32,
    pub(super) recording_system: AtomicBool,
    heard_system: AtomicBool,
    pub(super) warnings: TrackWarnings,
}

impl LevelShared {
    pub(super) fn observe_system(&self, samples: &[f32]) {
        if !self.heard_system.load(Ordering::Relaxed) && samples.iter().any(|&sample| sample != 0.0)
        {
            self.heard_system.store(true, Ordering::Release);
        }
    }

    pub(super) fn computer_silent(&self, pauses: &PauseClock, now_us: u64) -> bool {
        const FIVE_MINUTES_US: u64 = 300_000_000;
        if now_us < FIVE_MINUTES_US
            || !self.recording_system.load(Ordering::Acquire)
            || self.heard_system.load(Ordering::Acquire)
        {
            return false;
        }
        let spans = lock(&pauses.spans);
        spans.current.is_none()
            && spans
                .finished
                .iter()
                .fold(now_us, |remaining, &(start, end)| {
                    remaining.saturating_sub(end - start)
                })
                >= FIVE_MINUTES_US
    }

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
    /// The voice numbers, or what is still needed to look for them.
    pub(super) labels: Labels,
    pub(super) capture_error: Option<String>,
    /// The capture thread timed out or a source did not close.
    pub(super) capture_unclosed: bool,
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

#[cfg(test)]
mod computer_sound_tests {
    use super::*;

    const SECOND: u64 = 1_000_000;

    fn recording() -> LevelShared {
        LevelShared {
            recording_system: AtomicBool::new(true),
            ..LevelShared::default()
        }
    }

    #[test]
    fn five_minutes_without_packets() {
        let levels = recording();
        let pauses = PauseClock::default();
        assert!(!levels.computer_silent(&pauses, 300 * SECOND - 1));
        assert!(levels.computer_silent(&pauses, 300 * SECOND));
    }

    #[test]
    fn five_minutes_of_zeros() {
        let levels = recording();
        let pauses = PauseClock::default();
        for second in 1..=300 {
            levels.observe_system(&[0.0, -0.0]);
            assert_eq!(
                levels.computer_silent(&pauses, second * SECOND),
                second == 300
            );
        }
    }

    #[test]
    fn sound_at_four_fifty_nine_prevents_the_note() {
        let levels = recording();
        let pauses = PauseClock::default();
        assert!(!levels.computer_silent(&pauses, 299 * SECOND));
        levels.observe_system(&[0.0, -0.00001]);
        levels.observe_system(&[0.0]);
        assert!(!levels.computer_silent(&pauses, 600 * SECOND));
    }

    #[test]
    fn sound_clears_the_note_for_good() {
        let levels = recording();
        let pauses = PauseClock::default();
        assert!(levels.computer_silent(&pauses, 300 * SECOND));
        levels.observe_system(&[0.1]);
        assert!(!levels.computer_silent(&pauses, 300 * SECOND));
        levels.observe_system(&[0.0]);
        assert!(!levels.computer_silent(&pauses, 900 * SECOND));
    }

    #[test]
    fn paused_minutes_do_not_count() {
        let levels = recording();
        let pauses = PauseClock::default();
        pauses.pause(150 * SECOND);
        assert!(!levels.computer_silent(&pauses, 450 * SECOND));
        pauses.resume(450 * SECOND);
        assert!(!levels.computer_silent(&pauses, 600 * SECOND - 1));
        assert!(levels.computer_silent(&pauses, 600 * SECOND));
    }

    #[test]
    fn unrecorded_computer_track_never_warns() {
        assert!(!LevelShared::default().computer_silent(&PauseClock::default(), 900 * SECOND));
    }
}
