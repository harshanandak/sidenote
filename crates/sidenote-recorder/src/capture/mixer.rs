//! A shared sample clock for asynchronously delivered capture streams.
//!
//! Adapted from Hex `src/meeting/capture/mixer.rs` (MIT); see ADR 0011.

use crate::ASR_SAMPLE_RATE;
use std::time::{Duration, Instant};

/// Audio held back so a second stream started shortly after the first can
/// join the mix instead of being padded away: 50 ms.
pub(crate) const MIX_HOLD: usize = ASR_SAMPLE_RATE as usize / 20;
const STALL: Duration = Duration::from_millis(250);

/// Mixes mono 16 kHz streams whose callbacks arrive independently. Emission
/// follows one wall-clock sample clock, so bursty delivery cannot make a
/// recording run ahead of time.
pub(crate) struct Mixer {
    started: Instant,
    advanced: Instant,
    emitted: usize,
}

impl Default for Mixer {
    fn default() -> Self {
        Self::new(Instant::now())
    }
}

impl Mixer {
    pub(crate) fn new(now: Instant) -> Self {
        Self {
            started: now,
            advanced: now,
            emitted: 0,
        }
    }

    /// Mixes up to the currently safe length from `pending`. While one stream
    /// is silent, its absence is tolerated for [`STALL`]; after that the
    /// streams that do have audio advance instead of stopping the track.
    pub(crate) fn mix(&mut self, pending: &mut [&mut Vec<f32>], now: Instant) -> Vec<f32> {
        let available = pending
            .iter()
            .map(|samples| samples.len())
            .min()
            .unwrap_or(0);
        let length = if available > MIX_HOLD {
            available - MIX_HOLD
        } else if self.stalled(now) {
            pending
                .iter()
                .map(|samples| samples.len())
                .max()
                .unwrap_or(0)
                .saturating_sub(MIX_HOLD)
        } else {
            0
        };
        let elapsed = (now.saturating_duration_since(self.started).as_micros()
            * u128::from(ASR_SAMPLE_RATE)
            / 1_000_000) as usize;
        let length = length.min(elapsed.saturating_sub(self.emitted));
        if length == 0 {
            return Vec::new();
        }
        self.emitted += length;
        self.advanced = now;
        drain(pending, length)
    }

    /// Mixes everything left in `pending`, for streams that will send no more.
    pub(crate) fn flush(&mut self, pending: &mut [&mut Vec<f32>], now: Instant) -> Vec<f32> {
        let length = pending
            .iter()
            .map(|samples| samples.len())
            .max()
            .unwrap_or(0);
        if length == 0 {
            return Vec::new();
        }
        self.emitted += length;
        self.advanced = now;
        drain(pending, length)
    }

    /// Whether nothing has been mixed for long enough that audio held back
    /// for another stream should be released.
    pub(crate) fn stalled(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.advanced) >= STALL
    }
}

fn drain(pending: &mut [&mut Vec<f32>], length: usize) -> Vec<f32> {
    let mut mixed = vec![0.0_f32; length];
    for samples in pending {
        let take = samples.len().min(length);
        for (out, sample) in mixed.iter_mut().zip(samples.drain(..take)) {
            *out += sample;
        }
    }
    for sample in &mut mixed {
        *sample = sample.clamp(-1.0, 1.0);
    }
    mixed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staggered_streams_share_one_sample_clock() {
        let start = Instant::now();
        let mut mixer = Mixer::new(start);
        let (mut a, mut b) = (Vec::new(), Vec::new());
        let mut emitted = 0;
        for tick in 1..=100 {
            a.extend(vec![0.25; 1_600]);
            emitted += mixer
                .mix(
                    &mut [&mut a, &mut b],
                    start + Duration::from_millis(tick * 100),
                )
                .len();
            b.extend(vec![0.25; 1_600]);
            emitted += mixer
                .mix(
                    &mut [&mut a, &mut b],
                    start + Duration::from_millis(tick * 100 + 60),
                )
                .len();
        }
        assert_eq!(emitted, 160_000 - MIX_HOLD);
    }

    #[test]
    fn idle_output_advances_only_after_wall_clock_timeout() {
        let start = Instant::now();
        let mut mixer = Mixer::new(start);
        let (mut a, mut b) = (vec![0.25; 4_800], Vec::new());
        assert!(
            mixer
                .mix(&mut [&mut a, &mut b], start + Duration::from_millis(100))
                .is_empty()
        );
        assert_eq!(mixer.mix(&mut [&mut a, &mut b], start + STALL).len(), 4_000);
    }

    #[test]
    fn mixed_audio_is_clamped() {
        let start = Instant::now();
        let mut mixer = Mixer::new(start);
        let (mut a, mut b) = (vec![0.75; 2_000], vec![0.75; 2_000]);
        let mixed = mixer.mix(&mut [&mut a, &mut b], start + Duration::from_secs(1));
        assert!(!mixed.is_empty());
        assert!(mixed.iter().all(|sample| *sample <= 1.0));
        assert!(mixed.contains(&1.0));
    }
}
