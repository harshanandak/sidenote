//! A meeting track's recent loudness, and the gain a microphone chunk gets.
//!
//! When another call app holds the built-in microphone with voice processing,
//! our own microphone track can be recorded tens of dB quiet: live, but too
//! quiet for the speech detector and the models. The decision is the track's,
//! not the chunk's. Within a minute of normal-level speech a microphone is
//! transcribed exactly as captured, so a quiet word between louder ones, and
//! a chunk between words, are never raised. Before its first word, and after
//! more than a minute without one, a normal microphone's background and
//! speaker leakage can be raised by up to [`MAX_GAIN_DB`]: the speech detector
//! still checks every chunk, and echo classification uses the captured audio.
//!
//! Each one-second block of the window keeps the level two of its 20 ms
//! frames reached, so one click cannot make a quiet microphone look normal
//! while a short word, many frames long, still does.
//!
//! The recording, the pause segmenter and the echo envelopes keep the
//! captured audio. The raise happens when a chunk is made, and it does not
//! change the -60 dB silence gate's decision: a chunk the gate would skip is
//! left as captured. It is there so the speech detector and the model hear
//! the words.
//!
//! Adapted from Hex `src/meeting/chunk_level.rs` (MIT, #1876).

use std::collections::VecDeque;

/// The frame a level is measured over: 20 ms at 16 kHz, the same frame the
/// pause segmenter uses.
const FRAME: usize = 320;

/// One second of 16 kHz samples: the block the window remembers.
const BLOCK: usize = 16_000;

/// Blocks remembered: the track's last minute.
const WINDOW: usize = 60;

/// Where a quiet track's loud level is raised to, in dBFS.
const TARGET_DBFS: f32 = -20.0;

/// A track whose loud level reached this anywhere in the window is normal and
/// is never raised. A microphone no other app holds records speech above it.
const NORMAL_DBFS: f32 = -35.0;

/// A track quieter than this throughout the window is only room noise or
/// digital silence; raising it would hand the speech detector amplified noise.
const FLOOR_DBFS: f32 = -60.0;

/// The most a track is raised.
const MAX_GAIN_DB: f32 = 30.0;

/// The loudest a raised chunk's sample may be: -1 dBFS, so nothing clips.
const MAX_CHUNK_PEAK: f32 = 0.891;

/// 20 ms of digital silence reported as a level, in dBFS: an energy of 1e-12.
const SILENT_FRAME: f32 = -120.0;

/// A chunk with no 20 ms frame this loud is silence and is not transcribed.
const SILENT_DB: f32 = -60.0;

/// Whether every 20 ms frame of `samples` is below [`SILENT_DB`]: the one rule
/// the silence gate and the raise share, so a chunk the gate will skip is
/// never raised into audio.
pub(crate) fn silent(samples: &[f32]) -> bool {
    let threshold = 10_f32.powf(SILENT_DB / 10.0);
    samples.chunks(FRAME).all(|frame| {
        frame.iter().map(|sample| sample * sample).sum::<f32>() / (frame.len() as f32) < threshold
    })
}

/// Two loudest 20 ms frames of one second, in dBFS.
#[derive(Clone, Copy)]
struct Block {
    loudest: f32,
    second: f32,
}

impl Default for Block {
    fn default() -> Self {
        Self {
            loudest: f32::NEG_INFINITY,
            second: f32::NEG_INFINITY,
        }
    }
}

impl Block {
    fn hear(&mut self, dbfs: f32) {
        if dbfs > self.loudest {
            self.second = self.loudest;
            self.loudest = dbfs;
        } else if dbfs > self.second {
            self.second = dbfs;
        }
    }

    /// The loudest level at least two of its frames reached, so a single
    /// click's frame is not a level the track carries.
    fn level(&self) -> f32 {
        self.second
    }
}

/// The loudness of a track's recent speech, a second at a time.
#[derive(Default)]
pub(crate) struct TrackLevel {
    blocks: VecDeque<Block>,
    current: Block,
    samples: usize,
    /// Samples of a 20 ms frame that the next call completes.
    partial: Vec<f32>,
}

impl TrackLevel {
    /// Takes the next samples of the track's own, captured audio. Only whole
    /// 20 ms frames are measured, so a click split between two packets is
    /// still one frame.
    pub(crate) fn hear(&mut self, mut samples: &[f32]) {
        while !samples.is_empty() {
            let take = (FRAME - self.partial.len()).min(samples.len());
            self.partial.extend_from_slice(&samples[..take]);
            samples = &samples[take..];
            if self.partial.len() == FRAME {
                self.current.hear(frame_dbfs(&self.partial));
                self.partial.clear();
                self.advance(FRAME);
            }
        }
    }

    /// Moves the window past `gap` samples the device did not deliver.
    pub(crate) fn skip(&mut self, gap: usize) {
        self.partial.clear();
        self.advance(gap);
    }

    fn advance(&mut self, samples: usize) {
        self.samples += samples;
        let finished = self.samples / BLOCK;
        self.samples %= BLOCK;
        for _ in 0..finished.min(WINDOW + 1) {
            if self.blocks.len() == WINDOW {
                self.blocks.pop_front();
            }
            self.blocks.push_back(std::mem::take(&mut self.current));
        }
    }

    /// The loudest level the track's speech reached in the window, the block
    /// still filling included, or `None` before two frames were heard.
    pub(crate) fn loud_dbfs(&self) -> Option<f32> {
        self.blocks
            .iter()
            .chain(std::iter::once(&self.current))
            .map(Block::level)
            .filter(|dbfs| dbfs.is_finite())
            .reduce(f32::max)
    }

    /// The gain a chunk of this track gets: one when the track is normal, near
    /// silence, or not heard yet; otherwise up to [`MAX_GAIN_DB`], which is
    /// always a raise.
    pub(crate) fn gain(&self) -> f32 {
        let Some(loud) = self.loud_dbfs() else {
            return 1.0;
        };
        if loud >= NORMAL_DBFS || loud < FLOOR_DBFS {
            return 1.0;
        }
        let db = (TARGET_DBFS - loud).min(MAX_GAIN_DB);
        10_f32.powf(db / 20.0)
    }
}

/// Raises `samples` by `gain`, limited so the chunk's own peak stays at
/// [`MAX_CHUNK_PEAK`]. A chunk that already peaks louder is left alone, so a
/// chunk is never attenuated; the clamp is only a safety net.
pub(crate) fn raise(samples: &mut [f32], gain: f32) {
    let peak = samples
        .iter()
        .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
    let gain = if peak > 0.0 {
        gain.min(MAX_CHUNK_PEAK / peak)
    } else {
        gain
    };
    if gain <= 1.0 {
        return;
    }
    for sample in samples.iter_mut() {
        *sample = (*sample * gain).clamp(-1.0, 1.0);
    }
}

/// The level of `frame` around its own mean, so a microphone's constant offset
/// is not counted as loudness; digital silence counts as -120 dBFS.
fn frame_dbfs(frame: &[f32]) -> f32 {
    let count = frame.len() as f32;
    let mean = frame.iter().sum::<f32>() / count;
    let energy = frame
        .iter()
        .map(|sample| (sample - mean) * (sample - mean))
        .sum::<f32>()
        / count;
    (10.0 * energy.max(1e-12).log10()).max(SILENT_FRAME)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic noise whose 20 ms frames all sit at `dbfs` RMS.
    fn noise(dbfs: f32, samples: usize) -> Vec<f32> {
        let amplitude = 10_f32.powf(dbfs / 20.0) * 3f32.sqrt();
        let mut seed = 7u32;
        (0..samples)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                amplitude * ((seed >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0)
            })
            .collect()
    }

    fn feed(level: &mut TrackLevel, seconds: f32, dbfs: f32) {
        for frame in noise(dbfs, (seconds * BLOCK as f32) as usize).chunks(FRAME) {
            level.hear(frame);
        }
    }

    fn gain_db(gain: f32) -> f32 {
        20.0 * gain.log10()
    }

    /// The loud level of `samples`, measured as the track measures it.
    fn loud(samples: &[f32]) -> f32 {
        let mut level = TrackLevel::default();
        for frame in samples.chunks(FRAME) {
            level.hear(frame);
        }
        level.loud_dbfs().unwrap()
    }

    #[test]
    fn a_normal_track_is_left_alone() {
        let mut level = TrackLevel::default();
        feed(&mut level, 4.0, -50.0);
        feed(&mut level, 0.3, -20.0);
        feed(&mut level, 5.7, -50.0);
        assert_eq!(level.gain(), 1.0);
    }

    #[test]
    fn background_after_a_normal_word_stays_alone() {
        let mut level = TrackLevel::default();
        feed(&mut level, 4.0, -50.0);
        feed(&mut level, 0.3, -20.0);
        feed(&mut level, 30.0, -50.0);
        assert_eq!(level.gain(), 1.0);
    }

    #[test]
    fn a_loud_word_leaves_the_window_after_a_minute() {
        let mut level = TrackLevel::default();
        feed(&mut level, 4.0, -50.0);
        feed(&mut level, 0.3, -20.0);
        feed(&mut level, 61.0, -50.0);
        assert!(gain_db(level.gain()) > 25.0, "{}", gain_db(level.gain()));
    }

    #[test]
    fn a_quiet_track_is_raised_to_the_target() {
        let mut level = TrackLevel::default();
        feed(&mut level, 10.0, -48.0);
        let gain = level.gain();
        assert!((gain_db(gain) - 28.0).abs() < 1.0, "{}", gain_db(gain));
        let mut samples = noise(-48.0, BLOCK);
        raise(&mut samples, gain);
        assert!(
            (loud(&samples) - TARGET_DBFS).abs() < 1.0,
            "{}",
            loud(&samples)
        );
    }

    #[test]
    fn a_constant_offset_does_not_hide_a_quiet_track() {
        let mut level = TrackLevel::default();
        for frame in noise(-48.0, 10 * BLOCK).chunks(FRAME) {
            let shifted: Vec<f32> = frame.iter().map(|sample| sample + 0.02).collect();
            level.hear(&shifted);
        }
        let gain = gain_db(level.gain());
        assert!((gain - 28.0).abs() < 1.0, "{gain}");
    }

    #[test]
    fn a_near_silent_track_is_left_bit_identical() {
        let mut level = TrackLevel::default();
        feed(&mut level, 10.0, -70.0);
        assert_eq!(level.gain(), 1.0);
        let original = noise(-70.0, BLOCK);
        let mut samples = original.clone();
        raise(&mut samples, level.gain());
        assert_eq!(samples, original);
    }

    #[test]
    fn the_raise_stops_at_thirty_db() {
        let mut level = TrackLevel::default();
        feed(&mut level, 10.0, -56.0);
        assert!((gain_db(level.gain()) - MAX_GAIN_DB).abs() < 0.5);
    }

    #[test]
    fn a_single_click_does_not_make_a_quiet_track_normal() {
        let quiet = noise(-48.0, 10 * BLOCK);
        let mut clicked = quiet.clone();
        clicked[FRAME * 3 + 7] = 0.9;
        let decision = |samples: &[f32]| {
            let mut level = TrackLevel::default();
            for frame in samples.chunks(FRAME) {
                level.hear(frame);
            }
            gain_db(level.gain())
        };
        let (without, with) = (decision(&quiet), decision(&clicked));
        assert!(with > 25.0, "{with}");
        assert!((with - without).abs() < 1.0, "{without} {with}");
    }

    #[test]
    fn a_click_split_between_two_packets_is_still_one_click() {
        let mut samples = noise(-48.0, 10 * BLOCK);
        let boundary = FRAME * 3 + FRAME / 2;
        samples[boundary - 1] = 0.3;
        samples[boundary] = 0.3;
        let mut level = TrackLevel::default();
        for packet in samples.chunks(FRAME / 2) {
            level.hear(packet);
        }
        assert!(gain_db(level.gain()) > 25.0, "{}", gain_db(level.gain()));
    }

    #[test]
    fn a_chunk_peak_stays_under_minus_one_dbfs() {
        let mut level = TrackLevel::default();
        feed(&mut level, 10.0, -48.0);
        let mut samples = noise(-48.0, BLOCK / 2);
        samples[3] = 0.3;
        raise(&mut samples, level.gain());
        let peak = samples
            .iter()
            .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
        assert!((peak - MAX_CHUNK_PEAK).abs() < 1e-4, "{peak}");
        assert_eq!(samples[3], peak);
    }

    #[test]
    fn an_already_loud_chunk_is_not_attenuated() {
        let original = [0.95_f32, -0.95];
        let mut samples = original;
        raise(&mut samples, 10.0);
        assert_eq!(samples, original);
    }
}
