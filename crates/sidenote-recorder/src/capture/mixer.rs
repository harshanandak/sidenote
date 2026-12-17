//! Mixes one application's separately captured streams by capture time.
//!
//! Adapted from Hex `src/meeting/capture/mixer.rs` (MIT); see ADR 0011. Hex
//! mixes whatever has arrived; Sidenote places each buffer on one clock by
//! when it was captured, so a stream that pauses resumes where it belongs.

use crate::ASR_SAMPLE_RATE;
use std::time::{Duration, Instant};

/// How much of the newest audio is held back, so a stream whose buffers
/// arrive a little later still joins the mix: 50 ms.
const MIX_HOLD: u64 = ASR_SAMPLE_RATE as u64 / 20;
/// How long the others wait for a stream that sends nothing.
const STALL: Duration = Duration::from_millis(250);
/// The shortest silence between two buffers of one stream that counts as a
/// pause. Arrival jitter and clock drift stay below it: 100 ms.
const PAUSE: u64 = ASR_SAMPLE_RATE as u64 / 10;
/// A silence of every stream at least this long is left out of the mix, for
/// the track writer to pad and record as a gap.
const GAP: u64 = ASR_SAMPLE_RATE as u64;

/// One stream's mono 16 kHz audio that has not been mixed yet.
#[derive(Default)]
pub(crate) struct Lane {
    /// Where `samples` begins on the mixer's sample clock.
    start: u64,
    samples: Vec<f32>,
    /// Where the stream last resumed, and how much silence was put before it.
    resumed: u64,
    silence: u64,
}

impl Lane {
    fn end(&self) -> u64 {
        self.start + self.samples.len() as u64
    }

    /// Adds `samples` right after the earlier audio, for a stream nothing is
    /// mixed with.
    #[cfg(target_os = "linux")]
    pub(crate) fn append(&mut self, samples: &[f32]) {
        self.samples.extend_from_slice(samples);
    }

    /// Takes everything out without mixing it.
    #[cfg(target_os = "linux")]
    pub(crate) fn take(&mut self) -> Vec<f32> {
        std::mem::take(&mut self.samples)
    }

    /// Takes back up to `early` samples of the silence before the last
    /// resume, as far as it has not been mixed.
    fn shorten_silence(&mut self, early: u64, mixed_to: u64) {
        let early = early
            .min(self.silence)
            .min(self.resumed.saturating_sub(mixed_to));
        if early == 0 {
            return;
        }
        if self.start == self.resumed {
            self.start -= early;
        } else {
            let end = (self.resumed - self.start) as usize;
            self.samples.drain(end - early as usize..end);
        }
        self.resumed -= early;
        self.silence -= early;
    }

    /// Whether everything placed here has been mixed.
    pub(crate) fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }
}

/// Mixed audio and when its last sample was captured.
#[derive(Debug, PartialEq)]
pub(crate) struct Mixed {
    pub(crate) samples: Vec<f32>,
    /// Microseconds on the clock the mixer was given.
    pub(crate) finished_us: u64,
}

/// Mixes lanes on one sample clock that starts at `clock`.
pub(crate) struct Mixer {
    clock: Instant,
    /// Where the next mixed sample goes; 0 until something was mixed.
    mixed_to: u64,
}

impl Mixer {
    pub(crate) fn new(clock: Instant) -> Self {
        Self { clock, mixed_to: 0 }
    }

    fn position(&self, at: Instant) -> u64 {
        let elapsed = at.saturating_duration_since(self.clock).as_micros();
        u64::try_from(elapsed * u128::from(ASR_SAMPLE_RATE) / 1_000_000).unwrap_or(u64::MAX)
    }

    /// Puts `samples`, whose capture finished at `finished`, on `lane`: right
    /// after its earlier audio, or later when the stream had paused. Audio
    /// older than what is already mixed is moved up to it, never dropped.
    ///
    /// A buffer read late looks like a pause. The ones read right after it
    /// show the real time, and shorten the silence again.
    pub(crate) fn place(&self, lane: &mut Lane, finished: Instant, samples: &[f32]) {
        if samples.is_empty() {
            return;
        }
        let captured = self.position(finished).saturating_sub(samples.len() as u64);
        if lane.is_empty() {
            lane.start = lane.start.max(self.mixed_to);
        }
        let next = lane.end();
        if captured > next + PAUSE {
            lane.resumed = captured;
            lane.silence = captured - next;
            if lane.is_empty() {
                lane.start = captured;
            } else {
                let length = lane.samples.len() + lane.silence as usize;
                lane.samples.resize(length, 0.0);
            }
        } else if captured < next {
            lane.shorten_silence(next - captured, self.mixed_to);
        }
        lane.samples.extend_from_slice(samples);
    }

    /// Mixes as far as every lane has audio. A lane that sends nothing holds
    /// the others back for at most [`STALL`].
    pub(crate) fn mix(&mut self, lanes: &mut [&mut Lane], now: Instant) -> Option<Mixed> {
        let waited = self.position(now.checked_sub(STALL).unwrap_or(self.clock));
        let ready = lanes
            .iter()
            .map(|lane| lane.end().saturating_sub(MIX_HOLD).max(waited))
            .min()?;
        self.mix_to(lanes, ready)
    }

    /// Mixes everything left, for lanes that will get no more.
    pub(crate) fn flush(&mut self, lanes: &mut [&mut Lane]) -> Option<Mixed> {
        self.mix_to(lanes, u64::MAX)
    }

    fn mix_to(&mut self, lanes: &mut [&mut Lane], ready: u64) -> Option<Mixed> {
        let waiting = || lanes.iter().filter(|lane| !lane.is_empty());
        let first = waiting().map(|lane| lane.start).min()?;
        let end = waiting().map(|lane| lane.end()).max()?.min(ready);
        let start = if self.mixed_to == 0 || first >= self.mixed_to + GAP {
            first
        } else {
            self.mixed_to
        };
        if end <= first {
            return None;
        }
        let mut samples = vec![0.0_f32; (end - start) as usize];
        for lane in lanes {
            if lane.is_empty() || lane.start >= end {
                continue;
            }
            let take = lane.samples.len().min((end - lane.start) as usize);
            let offset = (lane.start - start) as usize;
            for (out, sample) in samples[offset..].iter_mut().zip(lane.samples.drain(..take)) {
                *out += sample;
            }
            lane.start += take as u64;
        }
        for sample in &mut samples {
            *sample = sample.clamp(-1.0, 1.0);
        }
        self.mixed_to = end;
        Some(Mixed {
            samples,
            finished_us: end * 1_000_000 / u64::from(ASR_SAMPLE_RATE),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHUNK: usize = 1_600;

    /// The mixed track with everything at its position on the clock.
    #[derive(Default)]
    struct Track(Vec<f32>);

    impl Track {
        fn add(&mut self, mixed: Option<Mixed>) {
            let Some(mixed) = mixed else { return };
            let end = (mixed.finished_us * 16 / 1_000) as usize;
            let start = end - mixed.samples.len();
            assert!(start >= self.0.len(), "the mix went back in time");
            self.0.resize(start, 0.0);
            self.0.extend(mixed.samples);
        }

        /// Where audio louder than one stream first appears, in ms.
        fn both_from_ms(&self) -> usize {
            self.0.iter().position(|sample| *sample > 0.3).unwrap() / 16
        }
    }

    fn ms(clock: Instant, ms: u64) -> Instant {
        clock + Duration::from_millis(ms)
    }

    #[test]
    fn a_stream_that_resumes_lands_when_it_was_captured() {
        for phase in (0..100).step_by(5) {
            let clock = Instant::now();
            let mut mixer = Mixer::new(clock);
            let (mut steady, mut paused) = (Lane::default(), Lane::default());
            let mut track = Track::default();
            for tick in 1..=120 {
                let at = ms(clock, tick * 100);
                mixer.place(&mut steady, at, &[0.25; CHUNK]);
                track.add(mixer.mix(&mut [&mut steady, &mut paused], at));
                if tick <= 20 || tick > 80 {
                    let at = ms(clock, tick * 100 + phase);
                    mixer.place(&mut paused, at, &[0.25; CHUNK]);
                    track.add(mixer.mix(&mut [&mut steady, &mut paused], at));
                }
            }
            track.add(mixer.flush(&mut [&mut steady, &mut paused]));
            track.0.drain(..4_000 * 16);
            let landed = track.both_from_ms() as u64 + 4_000;
            assert_eq!(landed, 8_000 + phase);
        }
    }

    #[test]
    fn a_resumed_stream_is_not_moved_to_the_start_of_a_stalled_queue() {
        let clock = Instant::now();
        let mut mixer = Mixer::new(clock);
        let (mut steady, mut resumed) = (Lane::default(), Lane::default());
        for tick in 1..=100 {
            mixer.place(&mut steady, ms(clock, tick * 100), &[0.25; CHUNK]);
        }
        for tick in 81..=100 {
            mixer.place(&mut resumed, ms(clock, tick * 100), &[0.25; CHUNK]);
        }
        let mut track = Track::default();
        let lanes = &mut [&mut steady, &mut resumed];
        track.add(mixer.mix(lanes, ms(clock, 10_000)));
        track.add(mixer.flush(lanes));
        assert_eq!(track.both_from_ms(), 8_000);
        assert_eq!(track.0.len(), 160_000);
    }

    #[test]
    fn jitter_is_not_a_pause() {
        let clock = Instant::now();
        let mut mixer = Mixer::new(clock);
        let mut lane = Lane::default();
        for (tick, late) in [0, 60, 10, 90, 0].into_iter().enumerate() {
            let at = ms(clock, (tick as u64 + 1) * 100 + late);
            mixer.place(&mut lane, at, &[0.25; CHUNK]);
        }
        let mixed = mixer.flush(&mut [&mut lane]).unwrap();
        assert_eq!(mixed.samples, vec![0.25; 5 * CHUNK]);
    }

    #[test]
    fn buffers_read_late_in_a_burst_are_not_moved_later() {
        for playing in [false, true] {
            let clock = Instant::now();
            let mut mixer = Mixer::new(clock);
            let mut lane = Lane::default();
            mixer.place(&mut lane, ms(clock, 100), &[0.25; CHUNK]);
            if !playing {
                mixer.flush(&mut [&mut lane]).unwrap();
            }
            for late in [600, 600, 600, 600, 600, 700] {
                mixer.place(&mut lane, ms(clock, late), &[0.25; CHUNK]);
            }
            let mixed = mixer.flush(&mut [&mut lane]).unwrap();
            assert_eq!(mixed.finished_us, 700_000);
            assert!(mixed.samples.iter().all(|sample| *sample == 0.25));
        }
    }

    #[test]
    fn a_long_silence_of_every_stream_is_left_for_the_track_writer() {
        let clock = Instant::now();
        let mut mixer = Mixer::new(clock);
        let mut lane = Lane::default();
        let mut lengths = Vec::new();
        for at in [500, 1_000, 5_000] {
            mixer.place(&mut lane, ms(clock, at), &[0.25; CHUNK]);
            let mixed = mixer.flush(&mut [&mut lane]).unwrap();
            assert_eq!(mixed.finished_us, at * 1_000);
            lengths.push(mixed.samples.len());
        }
        assert_eq!(lengths, [CHUNK, 5 * CHUNK, CHUNK], "0.4 s of silence kept");
    }

    #[test]
    fn a_silent_stream_holds_the_others_back_only_briefly() {
        let clock = Instant::now();
        let mut mixer = Mixer::new(clock);
        let (mut playing, mut silent) = (Lane::default(), Lane::default());
        mixer.place(&mut playing, ms(clock, 300), &[0.25; 3 * CHUNK]);
        let lanes = &mut [&mut playing, &mut silent];
        assert_eq!(mixer.mix(lanes, ms(clock, 250)), None);
        let mixed = mixer.mix(lanes, ms(clock, 500)).unwrap();
        assert_eq!(mixed.samples.len(), 4_000);
        assert_eq!(mixed.finished_us, 250_000);
        let mixed = mixer.mix(lanes, ms(clock, 600)).unwrap();
        assert_eq!(mixed.samples, [0.25; 800]);
        assert_eq!(mixed.finished_us, 300_000);
    }

    #[test]
    fn mixed_audio_is_clamped() {
        let clock = Instant::now();
        let mut mixer = Mixer::new(clock);
        let (mut a, mut b) = (Lane::default(), Lane::default());
        mixer.place(&mut a, ms(clock, 200), &[0.75; 2_000]);
        mixer.place(&mut b, ms(clock, 200), &[0.75; 2_000]);
        let mixed = mixer.flush(&mut [&mut a, &mut b]).unwrap();
        assert_eq!(mixed.samples, vec![1.0; 2_000]);
    }
}
