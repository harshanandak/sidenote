//! Adapted from Hex `src/transcription/speech_detector.rs` (MIT).
//!
//! Silero voice activity detection through transcribe.cpp, loaded on the CPU
//! from the file a `Load` request names. Hex's background download, prewarm
//! thread and process-global state are dropped: the worker loads explicitly,
//! once, and owns the session.

use std::path::Path;

use sidenote_recorder::ASR_SAMPLE_RATE;
use transcribe_cpp::{Backend, Error, Model, ModelOptions, VadOptions, VadSession};

use crate::engine;

/// Speech shorter than this is ignored. Silero's default of 250 ms drops a
/// short "Ok" or "Ciao"; 160 ms keeps those and still rejects clicks, keys
/// and room noise.
const MIN_SPEECH_MS: i32 = 160;

/// Speech probability that counts as speech. Silero's default of 0.5 misses
/// a whisper at -43 dBFS, which the level gate deliberately keeps; 0.4 hears
/// it and still rejects the silence in a recorded meeting.
pub(crate) const THRESHOLD: f64 = 0.4;

/// Converts raw segment samples to clamped, sorted, merged millisecond spans
/// relative to the clip start. Non-positive spans are dropped.
fn spans_ms(segments: &[(i64, i64)], sample_rate: u32) -> Vec<(u64, u64)> {
    let rate = i64::from(sample_rate.max(1));
    let mut spans: Vec<(u64, u64)> = segments
        .iter()
        .filter_map(|&(start, end)| {
            let start_ms = (start.max(0).saturating_mul(1_000) / rate) as u64;
            let end_ms = (end.max(start.max(0)).saturating_mul(1_000) / rate) as u64;
            (end_ms > start_ms).then_some((start_ms, end_ms))
        })
        .collect();
    spans.sort_unstable();
    let mut merged: Vec<(u64, u64)> = Vec::with_capacity(spans.len());
    for (start_ms, end_ms) in spans {
        match merged.last_mut() {
            Some(last) if start_ms <= last.1 => {
                if end_ms > last.1 {
                    last.1 = end_ms;
                }
            }
            _ => merged.push((start_ms, end_ms)),
        }
    }
    merged
}

/// Owns the loaded Silero detector for this worker process.
pub(crate) struct SpeechDetector {
    session: VadSession,
    model_path: String,
}

impl SpeechDetector {
    /// Loads the detector on the CPU: it loads in tens of milliseconds there,
    /// while a first GPU start can take seconds.
    pub(crate) fn load(model_path: &str) -> Result<Self, Error> {
        engine::ensure_backends()?;
        let model = Model::load_with(
            Path::new(model_path),
            &ModelOptions {
                backend: Backend::Cpu,
                ..Default::default()
            },
        )?;
        Ok(Self {
            session: model.vad_session()?,
            model_path: model_path.to_string(),
        })
    }

    /// Whether this detector is the file a repeated `Load` names, so loading
    /// it again in the same process is a no-op.
    pub(crate) fn matches_path(&self, model_path: &str) -> bool {
        self.model_path == model_path
    }

    /// Whether 16 kHz mono `samples` contain speech, or `None` when detection
    /// fails and the caller should keep its current behavior.
    pub(crate) fn contains_speech(&mut self, samples: &[f32]) -> Option<bool> {
        match self.detect(samples) {
            Ok(spans) => Some(!spans.is_empty()),
            Err(_) => None,
        }
    }

    /// Speech spans in `samples`, in milliseconds from its start, sorted and
    /// non-overlapping. Empty audio is no speech. Callers pass 16 kHz audio;
    /// the worker refuses any other rate before detection.
    pub(crate) fn detect(&mut self, samples: &[f32]) -> Result<Vec<(u64, u64)>, Error> {
        if samples.is_empty() {
            return Ok(Vec::new());
        }
        let options = VadOptions {
            threshold: THRESHOLD,
            min_speech_ms: MIN_SPEECH_MS,
            ..VadOptions::default()
        };
        let result = self.session.run(samples, &options)?;
        let segments: Vec<(i64, i64)> = result
            .segments
            .iter()
            .map(|segment| (segment.start_sample, segment.end_sample))
            .collect();
        Ok(spans_ms(&segments, ASR_SAMPLE_RATE))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_convert_clamp_sort_and_merge() {
        let spans = spans_ms(
            &[
                (16_000, 32_000),
                (8_000, 24_000),
                (-4_000, 8_000),
                (64_000, 64_000),
                (48_000, 40_000),
            ],
            16_000,
        );
        assert_eq!(spans, vec![(0, 2_000)]);
    }

    #[test]
    fn a_missing_detector_file_is_not_loaded() {
        let loaded = SpeechDetector::load("sidenote-asr-no-such-silero-vad.gguf");
        assert!(loaded.is_err());
    }
}
