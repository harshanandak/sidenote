//! The ONNX Indic models (`crate::core::asr::IndicConformer`) as a
//! [`super::Transcriber`], so ADR 0009 per-chunk routing can choose them beside the
//! `sidenote-asr` worker and cloud ASR.
//!
//! Wave 1 slice W7; see ADR 0011.

use crate::core::asr::{IndicConformer, IndicError, Reading, SpeechEngine};
use sidenote_recorder::{
    ASR_SAMPLE_RATE, Chunk, LanguageHint, TranscribeError, Transcriber, Transcript, Word,
};

/// [`Transcriber`] over one loaded IndicConformer model.
///
/// The model removes its loaded language from reach (`IndicConformer` exposes no
/// accessor), so the caller states which language pack was loaded; [`Self::new`]
/// records it for `supports` and for the exact language the engine demands.
pub struct IndicTranscriber {
    engine: IndicConformer,
    language: String,
}

impl IndicTranscriber {
    /// Wraps a loaded model. `language` is the BCP 47 tag the model was loaded for,
    /// such as `"hi"` or `"te"`.
    pub fn new(engine: IndicConformer, language: impl Into<String>) -> Self {
        Self {
            engine,
            language: language.into(),
        }
    }

    /// The loaded model's language tag.
    pub fn language(&self) -> &str {
        &self.language
    }
}

impl Transcriber for IndicTranscriber {
    fn id(&self) -> &str {
        "indic-conformer"
    }

    fn supports(&self, language: &str) -> bool {
        let tag = base_language(language);
        !tag.is_empty() && tag.eq_ignore_ascii_case(base_language(&self.language))
    }

    fn transcribe(
        &mut self,
        chunk: &Chunk<'_>,
        hint: &LanguageHint,
    ) -> Result<Transcript, TranscribeError> {
        if chunk.sample_rate != ASR_SAMPLE_RATE {
            return Err(TranscribeError::InvalidAudio(format!(
                "expected {ASR_SAMPLE_RATE} Hz audio, got {} Hz",
                chunk.sample_rate
            )));
        }
        let forced = hint.forced.as_deref();
        if let Some(tag) = forced
            && !self.supports(tag)
        {
            return Err(TranscribeError::UnsupportedLanguage(tag.to_owned()));
        }
        let reading = self
            .engine
            .transcribe(chunk.samples, chunk.sample_rate, &self.language)
            .map_err(|error| map_indic_error(error, &self.language))?;
        Ok(map_reading(chunk, reading, self.language.clone()))
    }
}

/// The primary language subtag of a BCP 47 tag (`"hi-IN"` becomes `"hi"`).
fn base_language(tag: &str) -> &str {
    tag.trim()
        .split(['-', '_'])
        .next()
        .unwrap_or_default()
        .trim()
}

/// Maps an IndicConformer reading onto the meeting timeline. Token `seconds` are
/// offsets from the chunk start; each word ends where the next begins, and the last
/// word ends at the chunk end.
fn map_reading(chunk: &Chunk<'_>, reading: Reading, language: String) -> Transcript {
    let chunk_ms = if chunk.sample_rate > 0 {
        (chunk.samples.len() as u64).saturating_mul(1000) / u64::from(chunk.sample_rate)
    } else {
        0
    };
    let starts: Vec<u64> = reading
        .tokens
        .iter()
        .map(|token| token_offset_ms(token.seconds, chunk_ms))
        .collect();
    let words = reading
        .tokens
        .into_iter()
        .enumerate()
        .map(|(index, token)| {
            let start = chunk.start_ms.saturating_add(starts[index]);
            let end_offset = match starts.get(index + 1) {
                Some(next) => *next,
                None => chunk_ms,
            };
            let end = chunk.start_ms.saturating_add(end_offset).max(start);
            Word {
                text: token.text.trim().to_owned(),
                start_ms: start,
                end_ms: end,
            }
        })
        .collect();
    Transcript {
        text: reading.text,
        words,
        confidence: reading.confidence,
        language: Some(language),
        salvaged: false,
    }
}

fn token_offset_ms(seconds: f64, chunk_ms: u64) -> u64 {
    if !seconds.is_finite() || seconds <= 0.0 {
        return 0;
    }
    let offset = (seconds * 1000.0).round() as u64;
    offset.min(chunk_ms)
}

fn map_indic_error(
    error: Box<dyn std::error::Error + Send + Sync>,
    language: &str,
) -> TranscribeError {
    let message = error.to_string();
    match error.downcast_ref::<IndicError>() {
        Some(IndicError::Language) => TranscribeError::UnsupportedLanguage(language.to_owned()),
        Some(IndicError::InvalidSampleRate(_) | IndicError::Audio) => {
            TranscribeError::InvalidAudio(message)
        }
        Some(
            IndicError::ModelHash
            | IndicError::Tokens
            | IndicError::Metadata
            | IndicError::RuntimeUnavailable,
        ) => TranscribeError::ModelUnavailable(message),
        Some(IndicError::OutputShape) => TranscribeError::Engine(message),
        None => TranscribeError::Engine(message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::asr::Token;
    use sidenote_recorder::Source;

    #[test]
    fn tokens_become_timed_words() {
        let samples = vec![0.0f32; 16_000];
        let chunk = Chunk {
            samples: &samples,
            sample_rate: ASR_SAMPLE_RATE,
            start_ms: 5_000,
            source: Source::Microphone,
        };
        let reading = Reading {
            text: "hello world".to_owned(),
            tokens: vec![
                Token {
                    text: "hello".to_owned(),
                    seconds: 0.25,
                },
                Token {
                    text: " world".to_owned(),
                    seconds: 0.8,
                },
            ],
            confidence: Some(0.9),
        };
        let transcript = map_reading(&chunk, reading, "hi".to_owned());
        assert_eq!(transcript.text, "hello world");
        assert_eq!(transcript.confidence, Some(0.9));
        assert_eq!(transcript.language.as_deref(), Some("hi"));
        assert_eq!(transcript.words.len(), 2);
        assert_eq!(transcript.words[0].start_ms, 5_250);
        assert_eq!(transcript.words[0].end_ms, 5_800);
        assert_eq!(transcript.words[1].start_ms, 5_800);
        assert_eq!(transcript.words[1].end_ms, 6_000);
        assert_eq!(transcript.words[1].text, "world");
    }

    #[test]
    fn base_languages_match_regional_tags() {
        assert_eq!(base_language("hi-IN"), "hi");
        assert_eq!(base_language("hi_IN"), "hi");
        assert_eq!(base_language(" hi_IN "), "hi");
        assert_eq!(base_language("te"), "te");
        assert_eq!(base_language(""), "");
        assert_eq!(token_offset_ms(0.1234, 10_000), 123);
        assert_eq!(token_offset_ms(-1.0, 10_000), 0);
        assert_eq!(token_offset_ms(99.0, 10_000), 10_000);
    }
}
