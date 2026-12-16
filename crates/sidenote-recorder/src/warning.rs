//! Ported from Hex `src/meeting/warning.rs` (@007218615, MIT; see `THIRD_PARTY_NOTICES.md` at the repository root).
//! Hex keeps retrying after its warning when the call app releases the microphone; Sidenote has no such signal, so it retries on a timer instead, and manual recordings are covered too.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// A problem with one captured track that the user should know about.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackWarning {
    /// The microphone stream has delivered only exact zeros since it opened, as a stale or dead endpoint does.
    DigitalSilence,
}

/// Exact-zero audio from a newly opened stream that means it is dead rather than a quiet room.
const SILENCE_TIMEOUT: Duration = Duration::from_secs(15);
/// How many times a silent episode reopens the microphone before warning.
const QUICK_REOPENS: u8 = 2;
/// How much more exact-zero audio passes between reopens once the warning shows.
const WARNED_RETRY: Duration = Duration::from_secs(60);
/// How many times a silent episode reopens the microphone after warning.
const WARNED_REOPENS: u8 = 3;

/// The microphone's warning, shared by the capture thread with the recorder that shows the live one and persists the final one.
///
/// The live warning clears when audio returns. The sticky flag keeps that the microphone was silent at some point, which is what the finished meeting records.
#[derive(Debug, Default)]
pub struct TrackWarnings {
    live: AtomicBool,
    sticky: AtomicBool,
}

impl TrackWarnings {
    /// The warning to show right now.
    pub fn live(&self) -> Option<TrackWarning> {
        self.live
            .load(Ordering::Relaxed)
            .then_some(TrackWarning::DigitalSilence)
    }

    /// The warning for the final manifest.
    pub fn persisted(&self) -> Option<TrackWarning> {
        self.sticky
            .load(Ordering::Relaxed)
            .then_some(TrackWarning::DigitalSilence)
    }

    /// Replaces the live warning; a raised one also sticks.
    pub fn set(&self, warning: Option<TrackWarning>) {
        if warning.is_some() {
            self.sticky.store(true, Ordering::Relaxed);
        }
        self.live.store(warning.is_some(), Ordering::Relaxed);
    }
}

/// Decides when a microphone that delivers only exact zeros is reopened and when the user is warned.
///
/// One policy lives as long as the recording, across reopened streams. A stream that has been audible once is proven: later exact zeros are a hardware mute or noise gate, so they never reopen it or warn. Any reopened stream starts unproven again.
#[derive(Debug, Default)]
pub struct SilencePolicy {
    rate: u32,
    zeros: u64,
    seen_audible: bool,
    reopens: u8,
    warning: bool,
}

impl SilencePolicy {
    /// The warning the last chunk left showing.
    pub fn warning(&self) -> Option<TrackWarning> {
        self.warning.then_some(TrackWarning::DigitalSilence)
    }

    /// Starts over for a newly opened stream, keeping the episode's warning and spent reopens until audio returns.
    pub fn stream_opened(&mut self) {
        self.zeros = 0;
        self.seen_audible = false;
    }

    /// Counts one chunk; true means reopen the stream now.
    pub fn observe(&mut self, samples: &[f32], rate: u32) -> bool {
        if samples.iter().any(|&sample| sample != 0.0) {
            *self = Self {
                rate,
                seen_audible: true,
                ..Self::default()
            };
            return false;
        }
        if self.seen_audible || rate == 0 {
            return false;
        }
        if self.rate != rate {
            self.rate = rate;
            self.zeros = 0;
        }
        self.zeros += samples.len() as u64;
        let limit = if self.warning {
            WARNED_RETRY
        } else {
            SILENCE_TIMEOUT
        };
        if self.zeros < u64::from(rate).saturating_mul(limit.as_secs()) {
            return false;
        }
        self.zeros = 0;
        if !self.warning && self.reopens >= QUICK_REOPENS {
            self.warning = true;
            return false;
        }
        if self.reopens >= QUICK_REOPENS + WARNED_REOPENS {
            return false;
        }
        self.reopens += 1;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 100;

    /// Feeds `seconds` of exact zeros one second at a time and counts the reopens.
    fn silence(policy: &mut SilencePolicy, seconds: usize) -> usize {
        (0..seconds)
            .filter(|_| {
                let reopen = policy.observe(&[0.0; RATE as usize], RATE);
                if reopen {
                    policy.stream_opened();
                }
                reopen
            })
            .count()
    }

    #[test]
    fn a_silent_stream_reopens_twice_then_warns_and_keeps_trying_three_times() {
        let mut policy = SilencePolicy::default();
        assert_eq!(silence(&mut policy, 14), 0);
        assert_eq!(silence(&mut policy, 1), 1);
        assert_eq!(silence(&mut policy, 15), 1);
        assert_eq!(policy.warning(), None);
        assert_eq!(silence(&mut policy, 15), 0);
        assert_eq!(policy.warning(), Some(TrackWarning::DigitalSilence));
        assert_eq!(silence(&mut policy, 59), 0);
        assert_eq!(silence(&mut policy, 1), 1);
        assert_eq!(silence(&mut policy, 600), 2);
        assert_eq!(policy.warning(), Some(TrackWarning::DigitalSilence));
    }

    #[test]
    fn audible_audio_clears_the_warning_and_restores_the_reopens() {
        let mut policy = SilencePolicy::default();
        silence(&mut policy, 45);
        assert!(policy.warning().is_some());
        assert!(!policy.observe(&[0.0, 0.25], RATE));
        assert_eq!(policy.warning(), None);
        policy.stream_opened();
        assert_eq!(silence(&mut policy, 45), 2);
        assert!(policy.warning().is_some());
    }

    #[test]
    fn a_muted_microphone_that_was_audible_is_left_alone() {
        let mut policy = SilencePolicy::default();
        assert!(!policy.observe(&[0.25], RATE));
        assert_eq!(silence(&mut policy, 3_600), 0);
        assert_eq!(policy.warning(), None);
    }

    #[test]
    fn a_new_sample_rate_restarts_the_count() {
        let mut policy = SilencePolicy::default();
        assert_eq!(silence(&mut policy, 14), 0);
        assert!(!policy.observe(&[0.0; 200], RATE * 2));
        assert_eq!(policy.zeros, 200);
        assert!(!policy.observe(&[], 0));
    }

    #[test]
    fn a_sticky_warning_survives_its_live_one_clearing() {
        let warnings = TrackWarnings::default();
        warnings.set(None);
        assert_eq!(warnings.persisted(), None);
        warnings.set(Some(TrackWarning::DigitalSilence));
        assert_eq!(warnings.live(), Some(TrackWarning::DigitalSilence));
        warnings.set(None);
        assert_eq!(warnings.live(), None);
        assert_eq!(warnings.persisted(), Some(TrackWarning::DigitalSilence));
    }
}
