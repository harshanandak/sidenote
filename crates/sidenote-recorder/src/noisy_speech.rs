//! Speech the speech detector misses in steady background noise (#4284).
//!
//! The detector can hear nothing in speech only a few dB above a fan or
//! heater, and the pause segmenter's 12 dB speech margin over its adaptive
//! floor never reaches either. Such audio was skipped though the decoder
//! transcribes it.
//!
//! This check applies only to audio with a raised steady background: its
//! floor (the quietest tenth of 100 ms windows) sits at or above
//! [`RAISED_FLOOR_DB`]. A quiet room keeps the existing checks, so typing or
//! a brief knock there never counts (#4097). Over a raised floor, a voiced
//! run is 300 ms of windows clearly above it in which most 20 ms frames are
//! themselves above it, so a burst of key clicks one window average can lift
//! does not count either.
//!
//! Adapted from Hex `src/transcription/noisy_speech.rs` (MIT, #4285).

use std::time::Duration;

use crate::segment::{FRAME_SAMPLES, SpeechFrames};

/// Frames averaged into one window (100 ms), so the frame-to-frame flutter
/// of noise averages out before it is compared with the floor.
const WINDOW_FRAMES: usize = 5;
/// How far a window and its frames must sit over the steady floor.
const MARGIN_DB: f32 = 4.0;
/// The steady floor this check needs: well above a quiet room (about -60
/// dBFS), below the reported fan at -27 dBFS.
const RAISED_FLOOR_DB: f32 = -45.0;
/// Consecutive voiced windows (300 ms) that make one voiced run.
const RUN_FRAMES: usize = 15;
/// Share of a run's frames that must themselves sit over the threshold. A
/// 40 ms click every 100 ms lifts every window but fills at most 60% of the
/// frames.
const LOUD_FRAME_SHARE: f32 = 0.75;
/// The floor is this fraction of the way up the sorted window levels.
const FLOOR_PERCENTILE: f32 = 0.1;

/// Voiced audio a pause chunk or release tail needs to be decoded.
pub const PIECE: Duration = Duration::from_millis(300);
/// Voiced audio a whole clip, or one chunk of a long clip, needs to be kept.
pub const CLIP: Duration = Duration::from_secs(1);

/// Whether 16 kHz `samples` hold at least `at_least` of voiced runs over a
/// raised steady floor.
pub fn voiced(samples: &[f32], at_least: Duration) -> bool {
    voiced_frames(samples) * 20 >= at_least.as_millis() as usize
}

/// Frames of `samples` in voiced runs.
fn voiced_frames(samples: &[f32]) -> usize {
    let levels: Vec<f32> = samples
        .as_chunks::<FRAME_SAMPLES>()
        .0
        .iter()
        .map(|frame| SpeechFrames::level_db(frame))
        .collect();
    if levels.len() < RUN_FRAMES + WINDOW_FRAMES {
        return 0;
    }
    let windows: Vec<f32> = levels
        .windows(WINDOW_FRAMES)
        .map(|window| {
            let energy = window.iter().map(|db| 10f32.powf(db / 10.0)).sum::<f32>();
            10.0 * (energy / WINDOW_FRAMES as f32).log10()
        })
        .collect();
    let mut sorted = windows.clone();
    sorted.sort_by(f32::total_cmp);
    let floor = sorted[((sorted.len() - 1) as f32 * FLOOR_PERCENTILE) as usize];
    if floor < RAISED_FLOOR_DB {
        return 0;
    }
    let threshold = floor + MARGIN_DB;
    let mut total = 0;
    let mut start = 0;
    for (index, level) in windows
        .iter()
        .chain(std::iter::once(&f32::NEG_INFINITY))
        .enumerate()
    {
        if *level >= threshold {
            continue;
        }
        let run = index - start;
        if run >= RUN_FRAMES {
            let frames = &levels[start..index + WINDOW_FRAMES - 1];
            let loud = frames.iter().filter(|db| **db >= threshold).count();
            if loud as f32 >= frames.len() as f32 * LOUD_FRAME_SHARE {
                total += run;
            }
        }
        start = index + 1;
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::segment::tests::noise;

    /// A fan at -27 dBFS with a phrase 5 dB over it.
    fn phrase_over_fan(seed: &mut u32) -> Vec<f32> {
        let mut audio = noise(1_000, -27.0, seed);
        for _ in 0..3 {
            audio.extend(noise(400, -22.0, seed));
            audio.extend(noise(80, -27.0, seed));
        }
        audio.extend(noise(1_500, -27.0, seed));
        audio
    }

    /// `count` 40 ms clicks at -10 dBFS, `every_ms` apart, over `floor_db`.
    fn clicks(floor_db: f32, every_ms: usize, count: usize, seed: &mut u32) -> Vec<f32> {
        let mut audio = noise(500, floor_db, seed);
        for _ in 0..count {
            audio.extend(noise(40, -10.0, seed));
            audio.extend(noise(every_ms - 40, floor_db, seed));
        }
        audio.extend(noise(500, floor_db, seed));
        audio
    }

    /// A steady mains hum at 120 Hz and `level_db` dBFS.
    fn hum(duration_ms: usize, level_db: f32) -> Vec<f32> {
        let amplitude = 10f32.powf(level_db / 20.0) * 2f32.sqrt();
        (0..duration_ms * 16)
            .map(|index| {
                amplitude * (index as f32 * 120.0 * std::f32::consts::TAU / 16_000.0).sin()
            })
            .collect()
    }

    #[test]
    fn steady_noise_hum_and_silence_are_not_voiced() {
        let mut seed = 3;
        assert!(!voiced(&noise(60_000, -27.0, &mut seed), PIECE));
        assert!(!voiced(&noise(5_000, -60.0, &mut seed), PIECE));
        assert!(!voiced(&hum(5_000, -27.0), PIECE));
        let silence = vec![0.0; 5_000 * 16];
        assert!(!voiced(&silence, PIECE));
    }

    #[test]
    fn speech_a_few_db_over_steady_noise_is_voiced() {
        let mut seed = 11;
        assert!(voiced(&phrase_over_fan(&mut seed), PIECE));
    }

    #[test]
    fn dense_key_clicks_are_not_voiced_in_a_noisy_or_a_quiet_room() {
        let mut seed = 5;
        for every_ms in [100, 120, 150] {
            for floor_db in [-27.0, -60.0] {
                let audio = clicks(floor_db, every_ms, 30, &mut seed);
                assert!(!voiced(&audio, PIECE), "{every_ms} ms over {floor_db}");
            }
        }
    }

    #[test]
    fn brief_loud_sounds_in_a_quiet_room_are_left_to_the_other_checks() {
        let mut seed = 13;
        let mut audio = noise(1_000, -62.0, &mut seed);
        audio.extend(noise(150, -15.0, &mut seed));
        audio.extend(noise(800, -62.0, &mut seed));
        audio.extend(noise(600, -20.0, &mut seed));
        audio.extend(noise(1_000, -62.0, &mut seed));
        assert!(!voiced(&audio, PIECE));
    }
}
