//! Adapted from Hex `src/transcription/speech_detector.rs`
//! @ 68f866e9c77bfd86b2b4b6d32f6a9fc207768a78 (MIT).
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

    /// Speech spans (sample offsets) recorded from the former ONNX Silero
    /// detector on the public 60 s `test_silero_vad.wav` clip.
    const ONNX_EXPECTED_SAMPLES: &[(i64, i64)] = &[
        (512, 32256),
        (43008, 74752),
        (79872, 109568),
        (149504, 212992),
        (217088, 241152),
        (245760, 253440),
        (261120, 286208),
        (294400, 313344),
        (325632, 521216),
        (523776, 569344),
        (572416, 601600),
        (607744, 622592),
        (638464, 692224),
        (698368, 713728),
        (720896, 748544),
        (781824, 799232),
        (817664, 867328),
        (871936, 918016),
        (920576, 952832),
    ];

    #[test]
    #[ignore = "requires HEX_VAD_MODEL (silero-vad-v6.2-F32.gguf) and HEX_VAD_WAV (16 kHz mono PCM16)"]
    fn gguf_detector_matches_onnx_spans_within_a_second() {
        let mut detector = SpeechDetector::load(&std::env::var("HEX_VAD_MODEL").unwrap()).unwrap();
        let mut reader = hound::WavReader::open(std::env::var("HEX_VAD_WAV").unwrap()).unwrap();
        assert_eq!(reader.spec().sample_rate, 16_000);
        assert_eq!(reader.spec().channels, 1);
        let samples: Vec<f32> = reader
            .samples::<i16>()
            .map(|sample| f32::from(sample.unwrap()) / 32768.0)
            .collect();
        let spans = detector.detect(&samples).unwrap();
        let expected: Vec<(u64, u64)> = ONNX_EXPECTED_SAMPLES
            .iter()
            .map(|&(start, end)| ((start * 1000 / 16_000) as u64, (end * 1000 / 16_000) as u64))
            .collect();
        // Coverage parity within 1 s: the GGUF detector may merge spans the
        // ONNX boundary rule split at a brief dip, so compare covered speech
        // rather than span-for-span identity.
        let covered = |span: (u64, u64), others: &[(u64, u64)]| -> u64 {
            let mut total = 0;
            let mut cursor = span.0;
            for &(start, end) in others {
                let start = start.max(span.0);
                let end = end.min(span.1);
                if end > start.max(cursor) {
                    total += end - start.max(cursor);
                    cursor = end;
                }
            }
            total
        };
        for want in &expected {
            let allowance = ((want.1 - want.0) / 4).min(1_000);
            let got = covered(*want, &spans);
            assert!(
                want.1 - want.0 - got <= allowance,
                "expected span {want:?} only {got} samples covered (allowance {allowance}); \
                 actual: {spans:?}"
            );
        }
        for got_span in &spans {
            let allowance = ((got_span.1 - got_span.0) / 4).min(1_000);
            let got = covered(*got_span, &expected);
            assert!(
                got_span.1 - got_span.0 - got <= allowance,
                "actual span {got_span:?} only {got} samples covered by ONNX spans \
                 (allowance {allowance}); expected: {expected:?}"
            );
        }
    }

    #[test]
    fn a_missing_detector_file_is_not_loaded() {
        let loaded = SpeechDetector::load("sidenote-asr-no-such-silero-vad.gguf");
        assert!(loaded.is_err());
    }
}
