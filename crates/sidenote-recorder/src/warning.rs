//! Ported from Hex `src/meeting/warning.rs` (@007218615, MIT; see `THIRD_PARTY_NOTICES.md` at the repository root).
//! Adapted to Sidenote types; Hex-default behaviour is preserved. Hex sent live warnings over its recording-update channel and persisted `manifest.microphone.warning`; Sidenote's track manifest has no warning field, so this port keeps the live/sticky policy and leaves persistence to the app.

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// A problem with one captured track that the user should know about.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackWarning {
    /// The microphone stream delivered only exact zeros, as a call app holding the device with voice processing does.
    DigitalSilence,
}

/// Exact-zero samples that mean the microphone stream is digitally silent rather than a quiet room.
const SILENCE_TIMEOUT: Duration = Duration::from_secs(3);
/// How many times one recording reopens a digitally silent microphone before keeping the stream open and warning instead.
const SILENCE_REOPENS: u8 = 2;

/// The microphone's warning, shared by each reopened source with the recorder that persists the final one.
///
/// The live warning clears when audio returns, so the capsule and menu bar stop saying the microphone is silent. The sticky flag keeps that it was silent at some point, which is what the finished meeting records.
#[derive(Clone, Default)]
pub struct TrackWarnings {
    live: Arc<Mutex<Option<TrackWarning>>>,
    sticky: Arc<AtomicBool>,
}

impl TrackWarnings {
    /// A fresh warning state with nothing showing and nothing stuck.
    pub fn new() -> Self {
        Self::default()
    }

    /// The warning the controller shows right now.
    pub fn live(&self) -> Option<TrackWarning> {
        *self.live.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// The warning for the final manifest: the microphone was digitally silent at some point during the recording.
    pub fn persisted(&self) -> Option<TrackWarning> {
        self.sticky
            .load(Ordering::Relaxed)
            .then_some(TrackWarning::DigitalSilence)
    }

    /// Shows the warning and keeps it for the manifest.
    pub fn warn(&self) -> bool {
        self.sticky.store(true, Ordering::Relaxed);
        self.set(Some(TrackWarning::DigitalSilence))
    }

    /// Clears the live warning, keeping the sticky one.
    pub fn clear(&self) -> bool {
        self.set(None)
    }

    fn set(&self, warning: Option<TrackWarning>) -> bool {
        let mut live = self.live.lock().unwrap_or_else(|error| error.into_inner());
        *live = warning;
        true
    }
}

/// What one microphone chunk means for its stream.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SilenceAction {
    /// The chunk changes nothing.
    Nothing,
    /// The stream is digitally silent but the call app does not report recording from this input; logged once per episode, never acted on.
    Gated,
    /// The stream is digitally silent and this recording has a reopen left.
    Reopen,
    /// The stream is digitally silent and every reopen is spent: warn.
    Warn,
    /// Audible audio ended a digitally silent episode: clear the warning.
    Clear,
}

/// Counts consecutive exact-zero samples from the microphone so a stream that keeps delivering digital silence while its chunks keep arriving, as a call app holding the device with voice processing does, is noticed.
#[derive(Clone, Debug)]
struct SilenceWatch {
    rate: u32,
    zeros: u64,
}

impl SilenceWatch {
    fn new(rate: u32) -> Self {
        Self { rate, zeros: 0 }
    }

    /// Starts a fresh count for a newly opened input device or sample rate.
    fn reset(&mut self, rate: u32) {
        self.rate = rate;
        self.zeros = 0;
    }

    /// Counts `samples`, then reports whether the stream is digitally silent.
    fn observe(&mut self, samples: &[f32]) -> bool {
        for &sample in samples {
            if sample == 0.0 {
                self.zeros += 1;
            } else {
                self.zeros = 0;
            }
        }
        self.is_silent()
    }

    fn is_silent(&self) -> bool {
        self.rate > 0
            && self.zeros >= u64::from(self.rate).saturating_mul(SILENCE_TIMEOUT.as_secs())
    }
}

/// The per-chunk digital silence decision, kept by each opened source but sharing one reopen budget and one sticky warning per recording.
pub struct SilencePolicy {
    watch: SilenceWatch,
    reopens: Arc<AtomicU8>,
    /// The live warning is showing; cached so no chunk locks the mutex.
    warning: bool,
    /// This silent episode was already reported as gated by the call app.
    gated: bool,
}

impl SilencePolicy {
    /// `warning` is whether the live warning is already showing, which a source reopened after a supervisor restart inherits.
    pub fn new(rate: u32, reopens: Arc<AtomicU8>, warning: bool) -> Self {
        Self {
            watch: SilenceWatch::new(rate),
            reopens,
            warning,
            gated: false,
        }
    }

    /// Starts a fresh zero count for a newly opened device, keeping the warning until audible audio clears it.
    pub fn reset(&mut self, rate: u32) {
        self.watch.reset(rate);
    }

    /// Decides one chunk. The reopen and warn decisions are taken only while the call app records from this input, so a microphone a call app leaves digitally silent between user speech is not mistaken for a broken stream; a manual recording never reopens or warns.
    pub fn observe(&mut self, samples: &[f32], call_app_holds_device: bool) -> SilenceAction {
        let silent = self.watch.observe(samples);
        if !silent {
            self.gated = false;
            let audible = samples.iter().any(|&sample| sample != 0.0);
            return if audible && self.warning {
                SilenceAction::Clear
            } else {
                SilenceAction::Nothing
            };
        }
        if !call_app_holds_device {
            if self.gated {
                return SilenceAction::Nothing;
            }
            self.gated = true;
            return SilenceAction::Gated;
        }
        if self.warning {
            return SilenceAction::Nothing;
        }
        if claim_silence_reopen(&self.reopens) {
            SilenceAction::Reopen
        } else {
            SilenceAction::Warn
        }
    }

    /// Records that `action` reached the controller, so a warning whose update was dropped is offered again by the next chunk.
    pub fn applied(&mut self, action: SilenceAction) {
        match action {
            SilenceAction::Warn => self.warning = true,
            SilenceAction::Clear => self.warning = false,
            SilenceAction::Nothing | SilenceAction::Gated | SilenceAction::Reopen => {}
        }
    }
}

/// Claims one of the recording's silence reopens; false once they are spent.
fn claim_silence_reopen(reopens: &AtomicU8) -> bool {
    reopens
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
            (used < SILENCE_REOPENS).then_some(used + 1)
        })
        .is_ok()
}

/// A fresh reopen budget shared by every source reopened during one recording.
pub fn silence_reopen_budget() -> Arc<AtomicU8> {
    Arc::new(AtomicU8::new(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_silence_budget_is_shared_across_reopened_streams() {
        let reopens = Arc::new(AtomicU8::new(0));
        let mut first = SilencePolicy::new(1_000, reopens.clone(), false);
        assert_eq!(first.observe(&[0.0; 3_000], true), SilenceAction::Reopen);
        let mut second = SilencePolicy::new(1_000, reopens.clone(), false);
        assert_eq!(second.observe(&[0.0; 3_000], true), SilenceAction::Reopen);
        let mut third = SilencePolicy::new(1_000, reopens.clone(), false);
        assert_eq!(third.observe(&[0.0; 3_000], true), SilenceAction::Warn);
        assert_eq!(third.observe(&[0.0; 100], true), SilenceAction::Warn);
        third.applied(SilenceAction::Warn);
        assert_eq!(third.observe(&[0.0; 100], true), SilenceAction::Nothing);
    }

    #[test]
    fn audible_audio_clears_a_warning_a_reopened_stream_inherited() {
        let warnings = TrackWarnings::new();
        assert!(warnings.warn());
        let mut policy = SilencePolicy::new(
            1_000,
            Arc::new(AtomicU8::new(SILENCE_REOPENS)),
            warnings.live().is_some(),
        );
        assert_eq!(
            policy.observe(&[0.0, 0.25], true),
            SilenceAction::Clear,
            "a fresh stream must clear a warning it did not raise"
        );
        policy.applied(SilenceAction::Clear);
        assert_eq!(policy.observe(&[0.0, 0.25], true), SilenceAction::Nothing);
    }

    #[test]
    fn a_microphone_the_call_app_does_not_hold_is_never_reopened_or_warned() {
        let mut policy = SilencePolicy::new(1_000, Arc::new(AtomicU8::new(0)), false);
        assert_eq!(policy.observe(&[0.0; 3_000], false), SilenceAction::Gated);
        assert_eq!(policy.observe(&[0.0; 3_000], false), SilenceAction::Nothing);
        assert_eq!(policy.observe(&[0.25], false), SilenceAction::Nothing);
        assert_eq!(policy.observe(&[0.0; 3_000], false), SilenceAction::Gated);
    }

    #[test]
    fn a_sticky_warning_survives_its_live_one_clearing() {
        let warnings = TrackWarnings::new();
        assert!(warnings.warn());
        assert_eq!(warnings.live(), Some(TrackWarning::DigitalSilence));
        assert!(warnings.clear());
        assert_eq!(warnings.live(), None);
        assert_eq!(warnings.persisted(), Some(TrackWarning::DigitalSilence));
    }
}
