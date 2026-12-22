//! Pause detection over meeting audio, so rolling transcription cuts
//! chunks at natural pauses.
//!
//! Wave 1 slice W2. Adapted from Hex `src/transcription/pause_segmenter.rs`
//! (MIT); see ADR 0011.
//!
//! Speech is any 20 ms frame at least 12 dB above an adaptive noise floor and
//! never quieter than -55 dBFS. The floor starts at the first frame, falls
//! immediately, and rises slowly, so speech between word gaps cannot drag it
//! up to the speech level. A piece ends in the middle of a pause, leaving both
//! neighbours some silence as padding.

use std::time::Duration;

const SAMPLE_RATE: usize = crate::ASR_SAMPLE_RATE as usize;

/// Samples in one 20 ms frame at [`crate::ASR_SAMPLE_RATE`].
pub const FRAME_SAMPLES: usize = SAMPLE_RATE / 50;
const SPEECH_MARGIN_DB: f32 = 12.0;

/// How far above the floor a frame may sit and still count as quiet.
const QUIET_MARGIN_DB: f32 = 4.0;
const MINIMUM_SPEECH_DB: f32 = -55.0;

/// Below this a frame is quiet whatever the floor. Lower than
/// `MINIMUM_SPEECH_DB`: a quiet built-in microphone can carry whole
/// dictations under -55 dBFS (#841).
const QUIET_MINIMUM_DB: f32 = -70.0;
const LOWEST_FLOOR_DB: f32 = -90.0;

/// About 3 dB per second at 50 frames per second.
const FLOOR_RISE_DB_PER_FRAME: f32 = 0.06;
const MINIMUM_PIECE: Duration = Duration::from_secs(3);
const PAUSE: Duration = Duration::from_millis(600);
const LONG_PIECE: Duration = Duration::from_secs(8);
const LONG_PIECE_PAUSE: Duration = Duration::from_millis(300);

/// A piece this long is cut without a pause. It fits one 30 s model run, so
/// its words are not held back until the speaker stops, and it stays far below
/// the worker's [`crate::protocol::MAX_SAMPLES`].
const MAXIMUM_PIECE: Duration = Duration::from_secs(28);

/// How much of the end of a maximum-length piece is searched for its quietest
/// [`DIP_FRAMES`], where a cut is least likely to split a word.
const CUT_SEARCH: Duration = Duration::from_secs(5);

/// Frames a dip is measured over: 100 ms.
const DIP_FRAMES: usize = 5;

/// One frame against the noise floor. A frame can be neither quiet nor
/// speech, but never both.
pub struct FrameLevel {
    /// The frame sits at the noise floor (within `QUIET_MARGIN_DB`) or below
    /// `QUIET_MINIMUM_DB`. Stricter than "not speech": speech only a few dB
    /// above steady room noise, or from a quiet microphone, is not quiet, so
    /// audio that is dropped as quiet is never quiet speech the speech
    /// margin missed.
    pub quiet: bool,
    /// The frame sits at least `SPEECH_MARGIN_DB` above the noise floor and
    /// never below `MINIMUM_SPEECH_DB`.
    pub speech: bool,
}

/// Classifies consecutive 20 ms frames of audio as speech or not against the
/// adaptive noise floor described in the module documentation.
#[derive(Default)]
pub struct SpeechFrames {
    floor_db: Option<f32>,
}

impl SpeechFrames {
    /// DC-removed frame energy in dBFS, independent of the adaptive streaming floor.
    pub(crate) fn level_db(frame: &[f32]) -> f32 {
        if frame.is_empty() {
            return f32::NEG_INFINITY;
        }
        let count = frame.len() as f32;
        let mean = frame.iter().sum::<f32>() / count;
        let energy = frame
            .iter()
            .map(|sample| (sample - mean) * (sample - mean))
            .sum::<f32>()
            / count;
        if energy.is_finite() {
            10.0 * energy.max(1e-18).log10()
        } else {
            0.0
        }
    }

    /// Whether `frame`, the next frame of samples, is speech.
    pub fn is_speech(&mut self, frame: &[f32]) -> bool {
        self.classify(frame).speech
    }

    /// How `frame`, the next frame of samples, sits against the noise floor.
    pub fn classify(&mut self, frame: &[f32]) -> FrameLevel {
        let (level_db, floor_db) = self.measure(frame);
        FrameLevel {
            quiet: level_db <= (floor_db + QUIET_MARGIN_DB).max(QUIET_MINIMUM_DB),
            speech: Self::speech_at(level_db, floor_db),
        }
    }

    fn speech_at(level_db: f32, floor_db: f32) -> bool {
        level_db > (floor_db + SPEECH_MARGIN_DB).max(MINIMUM_SPEECH_DB)
    }

    /// The frame's DC-removed level and the noise floor after it, both in
    /// dBFS. Some microphones (a Ryzen built-in digital microphone, #841)
    /// carry a DC offset far louder than the speech on it; counted as level,
    /// it pins every frame to the floor and the whole dictation reads as a
    /// pause. The dictation silence gate removes DC the same way.
    fn measure(&mut self, frame: &[f32]) -> (f32, f32) {
        if frame.is_empty() {
            return (f32::NEG_INFINITY, self.floor_db.unwrap_or(LOWEST_FLOOR_DB));
        }
        let level_db = Self::level_db(frame);
        let floor_db = match self.floor_db {
            Some(floor_db) if level_db >= floor_db => floor_db + FLOOR_RISE_DB_PER_FRAME,
            _ => level_db.max(LOWEST_FLOOR_DB),
        };
        self.floor_db = Some(floor_db);
        (level_db, floor_db)
    }
}

/// The quietest [`DIP_FRAMES`] near the end of a long piece.
struct Dip {
    /// Its middle, as an absolute sample offset.
    at: usize,
    /// The level of its loudest frame.
    level_db: f32,
    /// Whether speech came after it, so the next piece already holds some.
    speech_after: bool,
}

/// Cuts contiguous audio into pieces at natural pauses, with a hard minimum
/// piece length and a shorter pause sufficing for long pieces. Audio with no
/// pause is cut at its quietest point once a piece is [`MAXIMUM_PIECE`] long.
pub struct PauseSegmenter {
    speech: SpeechFrames,
    frame: Vec<f32>,
    frame_samples: usize,
    sample_rate: usize,
    position: usize,
    piece_start: usize,
    silent_frames: usize,
    heard_speech: bool,
    /// Levels of the last [`DIP_FRAMES`] frames, as a ring.
    levels: [f32; DIP_FRAMES],
    dip: Option<Dip>,
}

impl Default for PauseSegmenter {
    /// A segmenter at [`crate::ASR_SAMPLE_RATE`], as Hex's default was.
    fn default() -> Self {
        Self::new(crate::ASR_SAMPLE_RATE)
    }
}

impl PauseSegmenter {
    /// A segmenter for audio at `sample_rate`; frames are 20 ms of it.
    /// A zero rate falls back to [`crate::ASR_SAMPLE_RATE`].
    pub fn new(sample_rate: u32) -> Self {
        let sample_rate = if sample_rate == 0 {
            crate::ASR_SAMPLE_RATE
        } else {
            sample_rate
        } as usize;
        let frame_samples = (sample_rate / 50).max(1);
        Self {
            speech: SpeechFrames::default(),
            frame: Vec::with_capacity(frame_samples),
            frame_samples,
            sample_rate,
            position: 0,
            piece_start: 0,
            silent_frames: 0,
            heard_speech: false,
            levels: [f32::INFINITY; DIP_FRAMES],
            dip: None,
        }
    }

    /// Consumes contiguous samples and returns the last cut found within them,
    /// as an absolute sample offset from the first sample ever pushed.
    pub fn push(&mut self, mut samples: &[f32]) -> Option<usize> {
        let mut cut = None;
        while !samples.is_empty() {
            let take = samples.len().min(self.frame_samples - self.frame.len());
            self.frame.extend_from_slice(&samples[..take]);
            samples = &samples[take..];
            if self.frame.len() == self.frame_samples {
                cut = self.complete_frame().or(cut);
                self.frame.clear();
            }
        }
        cut
    }

    fn complete_frame(&mut self) -> Option<usize> {
        self.position += self.frame_samples;
        let (level_db, floor_db) = self.speech.measure(&self.frame);
        let speech = SpeechFrames::speech_at(level_db, floor_db);
        self.note_dip(level_db, speech);
        if speech {
            self.silent_frames = 0;
            self.heard_speech = true;
        } else {
            self.silent_frames += 1;
            if let Some(cut) = self.pause_cut() {
                return Some(cut);
            }
        }
        self.maximum_cut()
    }

    /// Remembers the quietest point once the piece nears [`MAXIMUM_PIECE`].
    fn note_dip(&mut self, level_db: f32, speech: bool) {
        self.levels[self.position / self.frame_samples % DIP_FRAMES] = level_db;
        if self.position - self.piece_start < self.samples(MAXIMUM_PIECE - CUT_SEARCH) {
            return;
        }
        let loudest = self
            .levels
            .iter()
            .copied()
            .fold(f32::NEG_INFINITY, f32::max);
        match &mut self.dip {
            Some(dip) if loudest > dip.level_db => dip.speech_after |= speech,
            dip => {
                *dip = Some(Dip {
                    at: self.position - DIP_FRAMES * self.frame_samples / 2,
                    level_db: loudest,
                    speech_after: speech,
                });
            }
        }
    }

    /// The cut in a piece that reached [`MAXIMUM_PIECE`] without a pause.
    fn maximum_cut(&mut self) -> Option<usize> {
        if self.position - self.piece_start < self.samples(MAXIMUM_PIECE) {
            return None;
        }
        let dip = self.dip.take()?;
        self.piece_start = dip.at;
        self.silent_frames = self
            .silent_frames
            .min((self.position - dip.at) / self.frame_samples);
        self.heard_speech = dip.speech_after;
        Some(dip.at)
    }

    fn pause_cut(&mut self) -> Option<usize> {
        let piece = self.position - self.piece_start;
        let pause = if piece >= self.samples(LONG_PIECE) {
            LONG_PIECE_PAUSE
        } else {
            PAUSE
        };
        if !self.heard_speech
            || piece < self.samples(MINIMUM_PIECE)
            || self.silent_frames * self.frame_samples < self.samples(pause)
        {
            return None;
        }
        let cut = self.position - self.silent_frames * self.frame_samples / 2;
        self.piece_start = cut;
        self.silent_frames = 0;
        self.heard_speech = false;
        self.dip = None;
        Some(cut)
    }

    /// Samples in `duration` at this segmenter's rate.
    fn samples(&self, duration: Duration) -> usize {
        duration.as_millis() as usize * self.sample_rate / 1_000
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Deterministic noise at a target RMS level in dBFS.
    pub(crate) fn noise(duration_ms: usize, level_db: f32, seed: &mut u32) -> Vec<f32> {
        let amplitude = 10f32.powf(level_db / 20.0) * 3f32.sqrt();
        (0..duration_ms * SAMPLE_RATE / 1_000)
            .map(|_| {
                *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                amplitude * ((*seed >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0)
            })
            .collect()
    }

    /// Alternating speech and pauses: `(speech_ms, pause_ms)`. Speech is
    /// syllable-like bursts separated by 60 ms dips to the room level.
    pub(crate) fn utterance(parts: &[(usize, usize)], floor_db: f32) -> Vec<f32> {
        let mut seed = 7;
        let mut audio = Vec::new();
        let room = |audio: &mut Vec<f32>, duration_ms: usize, seed: &mut u32| {
            if floor_db.is_finite() {
                audio.extend(noise(duration_ms, floor_db, seed));
            } else {
                audio.resize(audio.len() + duration_ms * SAMPLE_RATE / 1_000, 0.0);
            }
        };
        for &(speech, pause) in parts {
            let mut remaining = speech;
            while remaining > 0 {
                let burst = if remaining <= 360 { remaining } else { 240 };
                audio.extend(noise(burst, -20.0, &mut seed));
                remaining -= burst;
                if remaining > 0 {
                    room(&mut audio, 60, &mut seed);
                    remaining -= 60;
                }
            }
            room(&mut audio, pause, &mut seed);
        }
        audio
    }

    fn cuts(audio: &[f32], chunk: usize) -> Vec<usize> {
        let mut segmenter = PauseSegmenter::new(SAMPLE_RATE as u32);
        audio
            .chunks(chunk)
            .filter_map(|chunk| segmenter.push(chunk))
            .collect()
    }

    fn ms(samples: usize) -> usize {
        samples * 1_000 / SAMPLE_RATE
    }

    #[test]
    fn cuts_in_the_middle_of_a_pause_after_a_long_enough_piece() {
        let audio = utterance(&[(4_000, 1_000), (2_000, 0)], -70.0);
        let found = cuts(&audio, 147);
        assert_eq!(found.len(), 1);
        assert_eq!(ms(found[0]), 4_300);
    }

    #[test]
    fn short_pieces_wait_for_a_later_pause() {
        let audio = utterance(&[(800, 650), (800, 650), (2_000, 800), (500, 0)], -70.0);
        let found = cuts(&audio, 320);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(ms(found[0]), 5_200);
    }

    #[test]
    fn short_pauses_split_only_long_pieces() {
        let audio = utterance(&[(5_000, 400), (4_000, 400), (1_000, 0)], -70.0);
        let found = cuts(&audio, 480);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(ms(found[0]), 9_550);
    }

    #[test]
    fn noise_floor_adapts_to_room_noise() {
        let audio = utterance(&[(4_000, 1_000), (4_000, 1_000), (500, 0)], -40.0);
        assert_eq!(cuts(&audio, 320).len(), 2);
        let mut seed = 3;
        assert!(cuts(&noise(20_000, -40.0, &mut seed), 320).is_empty());
    }

    #[test]
    fn digital_silence_counts_as_a_pause_and_speech_still_registers_after_it() {
        let audio = utterance(
            &[(4_000, 1_000), (4_000, 2_000), (4_000, 1_000), (500, 0)],
            f32::NEG_INFINITY,
        );
        let found = cuts(&audio, 512);
        assert_eq!(found.len(), 3, "{found:?}");
        assert_eq!(ms(found[0]), 4_300);
        assert_eq!(ms(found[1]), 9_300);
    }

    #[test]
    fn leading_silence_alone_never_cuts() {
        let mut audio = vec![0.0; SAMPLE_RATE * 5];
        audio.extend(utterance(&[(2_000, 0)], -70.0));
        assert!(cuts(&audio, 320).is_empty());
    }

    /// The pieces `audio` falls into, the unfinished last one included.
    fn pieces(audio: &[f32]) -> Vec<usize> {
        let mut start = 0;
        let mut lengths = Vec::new();
        for cut in cuts(audio, FRAME_SAMPLES).into_iter().chain([audio.len()]) {
            lengths.push(ms(cut - start));
            start = cut;
        }
        lengths
    }

    /// The 60 ms dips between bursts are never long enough to be a pause.
    #[test]
    fn speech_without_a_pause_is_cut_before_the_maximum() {
        let found = pieces(&utterance(&[(150_000, 0)], -70.0));
        assert!(found.len() >= 6, "{found:?}");
        assert!(found.iter().all(|piece| *piece <= 28_000), "{found:?}");
        let (_, cut) = found.split_last().unwrap();
        assert!(cut.iter().all(|piece| *piece >= 22_900), "{found:?}");
    }

    #[test]
    fn a_maximum_cut_lands_in_the_quietest_part_of_the_search_region() {
        let mut seed = 5;
        let mut audio = noise(25_000, -20.0, &mut seed);
        audio.extend(noise(200, -26.0, &mut seed));
        audio.extend(noise(4_000, -20.0, &mut seed));
        let found = cuts(&audio, FRAME_SAMPLES);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!((25_000..=25_200).contains(&ms(found[0])), "{found:?}");
    }

    /// The last piece already holds silence, so a long piece's 300 ms pause ends it.
    #[test]
    fn long_silence_is_cut_below_the_workers_limit_and_later_speech_still_pauses() {
        let mut audio = vec![0.0; SAMPLE_RATE * 130];
        audio.extend(utterance(&[(4_000, 1_000), (500, 0)], -70.0));
        assert!(audio.len() > crate::protocol::MAX_SAMPLES as usize);
        let lengths = pieces(&audio);
        assert!(lengths.iter().all(|piece| *piece <= 28_000), "{lengths:?}");
        let found = cuts(&audio, FRAME_SAMPLES);
        assert_eq!(ms(*found.last().unwrap()), 134_150, "{found:?}");
    }

    #[test]
    fn an_empty_frame_is_not_speech_and_does_not_set_the_floor() {
        let mut frames = SpeechFrames::default();
        assert!(!frames.is_speech(&[]));
        assert!(frames.classify(&[]).quiet);
        let mut seed = 1;
        let room = noise(20, -70.0, &mut seed);
        assert!(!frames.is_speech(&room));
        let speech = noise(200, -20.0, &mut seed);
        let frame = &speech[..FRAME_SAMPLES];
        assert!(frames.is_speech(frame));
    }

    #[test]
    fn a_dc_offset_does_not_hide_speech_or_pauses() {
        let mut audio = utterance(&[(4_000, 1_000), (2_000, 0)], -70.0);
        for sample in &mut audio {
            *sample += 0.5;
        }
        let found = cuts(&audio, 320);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(ms(found[0]), 4_300);
    }

    #[test]
    fn a_zero_rate_falls_back_to_the_asr_rate() {
        let audio = utterance(&[(4_000, 1_000), (2_000, 0)], -70.0);
        let mut segmenter = PauseSegmenter::new(0);
        let found: Vec<usize> = audio
            .chunks(320)
            .filter_map(|chunk| segmenter.push(chunk))
            .collect();
        assert_eq!(found.len(), 1);
        assert_eq!(ms(found[0]), 4_300);
    }
}
