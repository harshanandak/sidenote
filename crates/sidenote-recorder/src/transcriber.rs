//! The speech-to-text seam. Every engine Sidenote can route a chunk to implements
//! [`Transcriber`]: the `sidenote-asr` worker (transcribe.cpp: Parakeet, Whisper,
//! Hinglish), the app's ONNX Indic models (`ort`), and cloud ASR. Per-chunk language
//! routing (ADR 0009) picks one implementation per chunk; it never depends on which.
//!
//! Frozen during Wave 1 (ADR 0011): changing this file needs the lead.

use crate::Source;

/// One mono chunk of audio to transcribe.
#[derive(Clone, Copy, Debug)]
pub struct Chunk<'a> {
    /// Mono samples in `-1.0..=1.0`.
    pub samples: &'a [f32],
    /// Sample rate of `samples`; engines may require [`crate::ASR_SAMPLE_RATE`].
    pub sample_rate: u32,
    /// Where the chunk starts on the meeting timeline, in milliseconds.
    pub start_ms: u64,
    /// Which track the chunk came from.
    pub source: Source,
}

/// What the caller knows about the chunk's language.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct LanguageHint {
    /// Languages the user declared for this meeting, as BCP 47 tags (`en`, `hi`).
    pub declared: Vec<String>,
    /// A language identification already chose this tag; engines must use it.
    pub forced: Option<String>,
}

/// One timed word or token.
#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    /// The text, as the engine produced it.
    pub text: String,
    /// Start on the meeting timeline, in milliseconds.
    pub start_ms: u64,
    /// End on the meeting timeline, in milliseconds.
    pub end_ms: u64,
}

/// An engine's reading of one chunk.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Transcript {
    /// The full text; empty when the chunk held no speech.
    pub text: String,
    /// Timed words, when the engine reports them.
    pub words: Vec<Word>,
    /// Engine confidence in `0.0..=1.0`, when reported.
    pub confidence: Option<f32>,
    /// The language the engine transcribed in, as a BCP 47 tag.
    pub language: Option<String>,
    /// Whether `text` was salvaged from a decode the engine stopped early
    /// (repetition or the generation cap). Salvaged text is incomplete by
    /// contract: callers keep it, but must mark it as salvaged (a warning),
    /// never present it as a clean decode. Engines behind protocol v1
    /// cannot report it and leave this `false`.
    pub salvaged: bool,
}

/// Why a chunk was not transcribed.
#[derive(Debug, thiserror::Error)]
pub enum TranscribeError {
    /// The engine's model is not installed or failed to load.
    #[error("model unavailable: {0}")]
    ModelUnavailable(String),
    /// The engine cannot transcribe this language.
    #[error("unsupported language: {0}")]
    UnsupportedLanguage(String),
    /// The audio is not in a form the engine accepts.
    #[error("invalid audio: {0}")]
    InvalidAudio(String),
    /// The engine failed.
    #[error("engine: {0}")]
    Engine(String),
    /// The out-of-process worker exited; callers may restart it and retry.
    #[error("ASR worker exited")]
    WorkerExited,
}

/// A speech-to-text engine. Construct once per meeting; never load a model per chunk.
pub trait Transcriber: Send {
    /// Stable engine and model identity, recorded with each transcript.
    fn id(&self) -> &str;
    /// Whether this engine can transcribe `language` (a BCP 47 tag).
    fn supports(&self, language: &str) -> bool;
    /// Transcribes one chunk.
    fn transcribe(
        &mut self,
        chunk: &Chunk<'_>,
        hint: &LanguageHint,
    ) -> Result<Transcript, TranscribeError>;
}
