//! Adapted from Hex `src/transcription/gguf_session.rs` and the `init_backends`
//! function in Hex `src/transcription/local_transcriber.rs` (MIT).
//!
//! The worker owns one ASR model per process. A session is recreated around
//! every run so retained scheduler scratch never outlives the inference that
//! sized it. Streaming, the model catalog, downloads, dictation settings and
//! the GPU-health history are not ported: the protocol is offline, one model
//! at a time, with a CPU retry when a GPU load or warm-up fails.

use std::borrow::Cow;
use std::cell::RefCell;
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use sidenote_recorder::ASR_SAMPLE_RATE;
use sidenote_recorder::segment::{FRAME_SAMPLES, SpeechFrames};
use transcribe_cpp::{
    Backend, Capabilities, DeviceType, Error, Feature, Model, ModelOptions,
    ParakeetVocabularyOptions, RunExtension, RunOptions, SessionOptions, TimestampKind,
};

use crate::vad::SpeechDetector;

/// Samples in 1.5 s of silence: what loading runs to warm a model.
const PREWARM_SAMPLES: usize = 24_000;
/// 8 s of silence: what Auto times the GPU and the CPU on before it picks the
/// CPU. On a 1.5 s run a GPU's fixed cost per run can outweigh the work, so a
/// GPU that ran real transcription faster lost by 12 ms and was marked slow
/// (Hex #3503, adapted from hex 45ae4612f).
const COMPARE_SAMPLES: usize = 8 * 16_000;
/// Longest clip one model run takes whole; longer audio is chunked here and
/// the word times are offset back to the request's chunk start.
const RUN_CHUNK_SAMPLES: usize = 30 * 16_000;
/// Most terms one Parakeet run biases toward, first in list order.
const MAX_BIASED_TERMS: usize = 64;
/// Parakeet vocabulary boost in nats, Hex's normal setting, kept as a constant
/// because the protocol carries plain terms with no boost choice.
const VOCABULARY_BOOST_NATS: f32 = 2.5;
/// A run this recent leaves the weights resident, so a prewarm after it would
/// only repeat work.
const RECENT_RUN: Duration = Duration::from_secs(60);

thread_local! {
    static JOB_CANCEL: RefCell<Option<transcribe_cpp::CancelToken>> = const { RefCell::new(None) };
}

/// Runs `work` with `cancel` installed on every offline run it makes on this
/// thread, so cancelling aborts the model between decode steps and between
/// chunks. Following Hex, the previous token is restored when the scope ends,
/// including on a panic.
pub(crate) fn with_job_cancel<R>(
    cancel: &transcribe_cpp::CancelToken,
    work: impl FnOnce() -> R,
) -> R {
    struct Restore(Option<transcribe_cpp::CancelToken>);
    impl Drop for Restore {
        fn drop(&mut self) {
            JOB_CANCEL.with(|slot| *slot.borrow_mut() = self.0.take());
        }
    }
    let _restore = Restore(JOB_CANCEL.with(|slot| slot.borrow_mut().replace(cancel.clone())));
    work()
}

fn job_cancel() -> Option<transcribe_cpp::CancelToken> {
    JOB_CANCEL.with(|slot| slot.borrow().clone())
}

/// Backend chosen when transcribe.cpp's backends were first registered.
static BACKEND: OnceLock<Backend> = OnceLock::new();

/// Registers transcribe.cpp's backends once per process, adapted from Hex's
/// `init_backends`: register everything and enumerate the devices so every
/// backend starts now; if that fails, register the CPU alone. Unlike Hex the
/// worker has no settings-driven CPU choice or crash marker, and the `gpu`
/// flag on each load selects the requested backend afterwards.
pub(crate) fn ensure_backends() -> Result<Backend, Error> {
    if let Some(backend) = BACKEND.get() {
        return Ok(*backend);
    }
    transcribe_cpp::init_logging();
    match transcribe_cpp::init_backends_default() {
        Ok(()) => {
            drop(transcribe_cpp::devices());
            Ok(*BACKEND.get_or_init(|| Backend::Auto))
        }
        Err(_) => {
            transcribe_cpp::init_backends_with(
                None::<&Path>,
                transcribe_cpp::BackendMask::for_backend(Backend::Cpu),
            )?;
            Ok(*BACKEND.get_or_init(|| Backend::Cpu))
        }
    }
}

/// Compute backends to report on `Ready`: `"vulkan"` only when a Vulkan device
/// initialised, with `"cpu"` always present as the fallback.
pub(crate) fn available_backends() -> Vec<String> {
    let vulkan = ensure_backends().is_ok()
        && transcribe_cpp::devices()
            .iter()
            .any(|device| device.kind == "vulkan");
    if vulkan {
        vec!["vulkan".into(), "cpu".into()]
    } else {
        vec!["cpu".into()]
    }
}

/// On GPU devices only the per-token decoder runs on CPU; extra spin-waiting
/// ggml workers stall it under load, so keep it on the calling thread.
fn session_options(device_type: DeviceType) -> SessionOptions {
    match device_type {
        DeviceType::Gpu | DeviceType::Igpu => SessionOptions {
            n_threads: 1,
            ..Default::default()
        },
        _ => SessionOptions::default(),
    }
}

/// How many prompt characters a model architecture reads the vocabulary over,
/// or `None` for one without a prompt slot.
fn prompt_chars(architecture: &str) -> Option<usize> {
    match architecture {
        "whisper" => Some(500),
        "qwen3_asr" => Some(1_000),
        _ => None,
    }
}

/// How much of the vocabulary fits `max_chars` joined by `", "`.
fn prompt_terms(terms: &[String], max_chars: usize) -> usize {
    let mut chars = 0;
    for (index, term) in terms.iter().enumerate() {
        let separator = if index == 0 { 0 } else { 2 };
        chars += separator + term.chars().count();
        if chars > max_chars {
            return index;
        }
    }
    terms.len()
}

/// The vocabulary as a context prompt: the first terms in list order that fit,
/// comma-separated so the echo filter can recognise the list.
fn prompt_for(terms: &[String], max_chars: usize) -> Option<String> {
    let terms = &terms[..prompt_terms(terms, max_chars)];
    (!terms.is_empty()).then(|| terms.join(", "))
}

/// Longest audio, in samples, one run of this model takes whole. Cohere
/// Transcribe (v1 and v2) chunks cap at 35 s, as Hex caps them.
fn max_audio_chunk_samples(arch: &str, max_audio_ms: i64) -> Option<usize> {
    let maximum_ms = usize::try_from(max_audio_ms).ok().filter(|ms| *ms > 0)?;
    let maximum_ms = match arch {
        "cohere_asr" | "cohere_v2" => maximum_ms.min(35_000),
        _ => maximum_ms,
    };
    maximum_ms.checked_mul(usize::try_from(ASR_SAMPLE_RATE / 1_000).ok()?)
}

/// The Auto comparison on an 8 s run: the CPU wins only when it was
/// actually faster, so a tie keeps the GPU (Hex #3504).
fn auto_choose_cpu(gpu_ms: u128, cpu_ms: u128) -> bool {
    cpu_ms < gpu_ms
}

/// The comparison length capped at the longest clip one run takes whole.
fn capped_compare_samples(max_audio_samples: Option<usize>, samples: usize) -> usize {
    max_audio_samples.map_or(samples, |max| samples.min(max))
}

/// Whether `languages` (empty meaning language-agnostic) covers `primary`.
fn supports_language(languages: &[String], primary: &str) -> bool {
    languages.is_empty()
        || languages
            .iter()
            .any(|language| language == "*" || primary_subtag(language) == primary)
}

/// The primary subtag of a BCP 47 tag, lowercased: `hi-IN` reads as `hi`.
fn primary_subtag(tag: &str) -> String {
    let trimmed = tag.trim();
    let end = match trimmed.find(['-', '_']) {
        Some(index) => index,
        None => trimmed.len(),
    };
    trimmed[..end].to_ascii_lowercase()
}

/// How a session feeds its model the vocabulary handed to `Load`.
#[derive(Clone, Copy)]
enum VocabularySlot {
    /// Parakeet's transducer heads, as a run extension.
    Bias,
    /// The context prompt (Whisper), bounded to this many characters.
    Prompt(usize),
    None,
}

impl VocabularySlot {
    fn of(model: &Model) -> Self {
        let architecture = model.arch();
        if architecture == "parakeet"
            && model.accepts_ext(
                transcribe_cpp::ExtSlot::Run,
                transcribe_cpp::sys::TRANSCRIBE_EXT_KIND_PARAKEET_VOCABULARY,
            )
        {
            return Self::Bias;
        }
        if !model.supports(Feature::ContextPrompt) {
            return Self::None;
        }
        prompt_chars(&architecture).map_or(Self::None, Self::Prompt)
    }
}

fn ran_within(last_run: Option<Instant>, now: Instant, window: Duration) -> bool {
    last_run.is_some_and(|last_run| now.saturating_duration_since(last_run) < window)
}

/// One timed word, relative to the start of the requested chunk.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TimedWord {
    /// The word text.
    pub text: String,
    /// Start from the chunk start, in milliseconds.
    pub start_ms: u64,
    /// End from the chunk start, in milliseconds.
    pub end_ms: u64,
}

/// A chunked transcription: joined text, words offset to the chunk start, and
/// the mean finite token confidence when the model reports any.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ChunkedTranscript {
    /// The full text.
    pub text: String,
    /// Timed words from the chunk start.
    pub words: Vec<TimedWord>,
    /// Mean token confidence in `0.0..=1.0`, if reported.
    pub confidence: Option<f32>,
    /// Language transcribed in, if the model detected one.
    pub language: Option<String>,
    /// Whether any part of `text` was salvaged from a decode the model
    /// stopped early (repetition or the generation cap) or from a partial
    /// an error carried. Salvaged text is incomplete by contract and must
    /// never be presented as a clean decode.
    pub salvaged: bool,
}

/// Why a transcription failed, kept apart so the worker maps it to the right
/// protocol error kind.
#[derive(Debug)]
pub(crate) enum TranscribeFailure {
    /// The requested language is not one the model accepts.
    Language(String),
    /// transcribe.cpp failed.
    Engine(Error),
}

impl std::fmt::Display for TranscribeFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Language(language) => write!(f, "unsupported language: {language}"),
            Self::Engine(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for TranscribeFailure {}

/// The offline session owner adapted from Hex's `OfflineGgufSession`, minus
/// streaming: sessions rotate around every run, and the vocabulary comes from
/// the `Load` request instead of Hex settings.
struct OfflineGgufSession {
    model: Model,
    session: Option<transcribe_cpp::Session>,
    options: SessionOptions,
    /// When the last run completed; `None` until the first.
    last_run: Option<Instant>,
    /// Whether this model is a Parakeet, whose clips pad to a minimum length.
    parakeet: bool,
    /// How runs take the vocabulary.
    vocabulary_slot: VocabularySlot,
    /// Terms handed to `Load`, in list order.
    vocabulary: Vec<String>,
}

impl OfflineGgufSession {
    fn new(model: Model, vocabulary: Vec<String>) -> Result<Self, Error> {
        let options = session_options(model.device()?.device_type);
        let session = model.session_with(&options)?;
        let parakeet = model.arch() == "parakeet";
        let vocabulary_slot = VocabularySlot::of(&model);
        Ok(Self {
            model,
            session: Some(session),
            options,
            last_run: None,
            parakeet,
            vocabulary_slot,
            vocabulary,
        })
    }

    /// `options` with the vocabulary added. Parakeet biases toward the first
    /// [`MAX_BIASED_TERMS`] terms; a prompt model reads the terms that fit its
    /// character budget as its context prompt.
    fn with_vocabulary<'a>(&self, options: &'a RunOptions) -> Cow<'a, RunOptions> {
        match self.vocabulary_slot {
            VocabularySlot::Bias if options.family.is_none() && !self.vocabulary.is_empty() => {
                let terms: Vec<String> = self
                    .vocabulary
                    .iter()
                    .take(MAX_BIASED_TERMS)
                    .cloned()
                    .collect();
                Cow::Owned(RunOptions {
                    vocabulary: terms,
                    family: Some(RunExtension::ParakeetVocabulary(
                        ParakeetVocabularyOptions {
                            boost: Some(VOCABULARY_BOOST_NATS),
                            sounds_like: Vec::new(),
                            // transcribe.cpp 0.6.0 adds contextual terms (indices
                            // corroborated by foreground context); the protocol
                            // carries plain terms, so none are corroborated.
                            contextual_terms: Vec::new(),
                        },
                    )),
                    ..options.clone()
                })
            }
            VocabularySlot::Prompt(max_chars) if options.prompt.is_none() => {
                match prompt_for(&self.vocabulary, max_chars) {
                    Some(prompt) => Cow::Owned(RunOptions {
                        prompt: Some(prompt),
                        ..options.clone()
                    }),
                    None => Cow::Borrowed(options),
                }
            }
            _ => Cow::Borrowed(options),
        }
    }

    /// Whether a run completed within [`RECENT_RUN`].
    fn ran_recently(&self) -> bool {
        ran_within(self.last_run, Instant::now(), RECENT_RUN)
    }

    fn run(
        &mut self,
        samples: &[f32],
        options: &RunOptions,
        kind: RunKind,
    ) -> (Result<transcribe_cpp::Transcript, Error>, bool) {
        let mut session = match self.session.take() {
            Some(session) => session,
            None => match self.model.session_with(&self.options) {
                Ok(session) => session,
                Err(error) => return (Err(error), false),
            },
        };
        if let Some(cancel) = job_cancel() {
            session.set_cancel_token(&cancel);
        }
        let options = self.with_vocabulary(options);
        let (salvaged_result, salvaged) =
            salvage_recoverable_outcome(session.run(samples, &options), kind);
        let result = apply_prompt_echo(salvaged_result, options.prompt.as_deref());
        drop(session);
        if result.is_ok() {
            self.last_run = Some(Instant::now());
        }
        let recreated = self.model.session_with(&self.options);
        (
            keep_result_after_session_recovery(result, recreated, &mut self.session),
            salvaged,
        )
    }

    /// Transcribes `samples` in runs the model takes whole, offsetting word
    /// times to the start of `samples`. A part the loaded detector heard
    /// nothing in is decoded only when a frame rises to speech level, and
    /// a stock phrase from such a part is dropped (Hex #3502/#3575).
    fn transcribe_chunked(
        &mut self,
        samples: &[f32],
        options: &RunOptions,
        max_audio_samples: Option<usize>,
        mut vad: Option<&mut SpeechDetector>,
    ) -> Result<ChunkedTranscript, Error> {
        let chunk = max_audio_samples
            .map_or(RUN_CHUNK_SAMPLES, |max| max.min(RUN_CHUNK_SAMPLES))
            .max(1);
        let mut timed = ChunkedTranscript::default();
        let mut texts = Vec::new();
        let mut confidence_sum = 0.0_f32;
        let mut confidence_count = 0.0_f32;
        for (index, part) in samples.chunks(chunk).enumerate() {
            if job_cancel().is_some_and(|cancel| cancel.is_cancelled()) {
                return Err(Error::Aborted {
                    message: "transcription was cancelled".into(),
                    partial: None,
                });
            }
            let unheard = detector_heard_nothing(part, vad.as_deref_mut());
            if !worth_decoding(unheard, part) {
                continue;
            }
            let padded: Cow<[f32]> = if self.parakeet && part.len() < PREWARM_SAMPLES {
                let mut owned = part.to_vec();
                owned.resize(PREWARM_SAMPLES, 0.0);
                Cow::Owned(owned)
            } else {
                Cow::Borrowed(part)
            };
            let (run_result, part_salvaged) = self.run(&padded, options, RunKind::Transcript);
            let transcript = match run_result {
                Ok(transcript) => transcript,
                Err(error) => match error.partial() {
                    Some(partial) => {
                        timed.salvaged = true;
                        partial.clone()
                    }
                    None => return Err(error),
                },
            };
            timed.salvaged |= part_salvaged;
            // A stock phrase ("Thank you.", "Okay.") decoded from a piece
            // the detector heard nothing in is invented speech for
            // silence (Hex #3575); drop the whole part.
            if unheard && sidenote_recorder::silence_phrase::is_silence_phrase(&transcript.text) {
                continue;
            }
            if timed.language.is_none() {
                timed.language = transcript.language.clone();
            }
            for token in &transcript.tokens {
                if token.p.is_finite() && (0.0..=1.0).contains(&token.p) {
                    confidence_sum += token.p;
                    confidence_count += 1.0;
                }
            }
            let text = transcript.text.trim();
            if !text.is_empty() {
                texts.push(text.to_owned());
            }
            let offset_ms = chunk_offset_ms(index, chunk);
            let spans: Vec<(i64, i64, &str)> = if transcript.words.is_empty() {
                transcript
                    .segments
                    .iter()
                    .map(|segment| (segment.t0_ms, segment.t1_ms, segment.text.as_str()))
                    .collect()
            } else {
                transcript
                    .words
                    .iter()
                    .map(|word| (word.t0_ms, word.t1_ms, word.text.as_str()))
                    .collect()
            };
            for (t0_ms, t1_ms, text) in spans {
                let text = text.trim();
                if text.is_empty() {
                    continue;
                }
                timed.words.push(TimedWord {
                    text: text.to_owned(),
                    start_ms: offset_ms + t0_ms.max(0) as u64,
                    end_ms: offset_ms + t1_ms.max(t0_ms).max(0) as u64,
                });
            }
        }
        timed.text = texts.join(" ");
        if confidence_count > 0.0 {
            timed.confidence = Some(confidence_sum / confidence_count);
        }
        Ok(timed)
    }
}

/// Whether one chunk of a long clip goes to the model. Without a detector
/// every chunk runs.
fn chunk_may_hold_speech(samples: &[f32], vad: Option<&mut SpeechDetector>) -> bool {
    match vad {
        Some(detector) => detector.contains_speech(samples) != Some(false),
        None => true,
    }
}

/// Whether the speech detector ran and heard no speech in `samples`, so the
/// piece reaches the decoder only by its level ([`worth_decoding`]).
/// Adapted from Hex `detector_heard_nothing` (MIT, #3502).
fn detector_heard_nothing(samples: &[f32], vad: Option<&mut SpeechDetector>) -> bool {
    !chunk_may_hold_speech(samples, vad)
}

/// Whether a chunk or the tail after the last one goes to the decoder.
/// The speech detector alone misses short, soft last words ("they can't
/// be", "way too token heavy") on a few hundred milliseconds of audio, and a
/// skipped tail drops them from the transcript. Audio with any frame at
/// speech level is decoded; only a piece that is quiet by both measures is
/// skipped. Adapted from Hex `worth_decoding` (MIT, #3502); `unheard` is
/// [`detector_heard_nothing`] for the same samples.
fn worth_decoding(unheard: bool, samples: &[f32]) -> bool {
    !unheard || speech_level(samples)
}

/// Whether any frame rises to speech over the piece's own noise floor.
/// Adapted from Hex `speech_level` (MIT, #3502), over the recorder's
/// `SpeechFrames` classifier.
fn speech_level(samples: &[f32]) -> bool {
    let mut frames = SpeechFrames::default();
    samples
        .as_chunks::<FRAME_SAMPLES>()
        .0
        .iter()
        .any(|frame| frames.classify(frame).speech)
}

/// Keeps the run's own result whatever recreating the next session did: a
/// failed recreation leaves the slot empty for the lazy recreation at the
/// next run, and never discards a transcript that already succeeded.
fn keep_result_after_session_recovery<R, S>(
    result: Result<R, Error>,
    recreated: Result<S, Error>,
    slot: &mut Option<S>,
) -> Result<R, Error> {
    match recreated {
        Ok(session) => {
            *slot = Some(session);
            result
        }
        Err(_) => {
            *slot = None;
            result
        }
    }
}

/// Drops prompt echo from a successful transcript and from the partial a
/// truncated, aborted, or repeating run carries, so a caller salvaging the
/// partial never sees the vocabulary prompt read back verbatim.
fn apply_prompt_echo(
    mut result: Result<transcribe_cpp::Transcript, Error>,
    prompt: Option<&str>,
) -> Result<transcribe_cpp::Transcript, Error> {
    if let Some(prompt) = prompt {
        match &mut result {
            Ok(transcript) => drop_prompt_echo(transcript, prompt),
            Err(Error::OutputTruncated {
                partial: Some(partial),
                ..
            })
            | Err(Error::OutputRepetition {
                partial: Some(partial),
                ..
            })
            | Err(Error::Aborted {
                partial: Some(partial),
                ..
            }) => drop_prompt_echo(partial, prompt),
            Err(_) => {}
        }
    }
    result
}

/// The start of chunk `index` of `chunk_samples` samples, in milliseconds
/// from the start of the requested clip.
fn chunk_offset_ms(index: usize, chunk_samples: usize) -> u64 {
    (index as u64).saturating_mul(chunk_samples as u64) / u64::from(ASR_SAMPLE_RATE / 1_000)
}

/// Why a run is happening, adapted from Hex's `RunKind` in
/// `src/transcription/gguf_session.rs` (MIT): only real transcript runs
/// salvage generation-cap partials.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RunKind {
    /// A run whose text the caller keeps.
    Transcript,
    /// A silence warm-up: a truncated decode still counts as a warm model,
    /// but its text is never kept as a transcript.
    Warmup,
}

/// Salvages partial transcripts from decodes stopped for repeating
/// (transcribe-cpp 0.4+) or hitting the generation cap on real transcripts
/// (for example Cohere Transcribe 2 looping on trailing silence to its
/// 512-token cap), and treats tiny chunks rejected as too short as empty
/// transcripts instead of failing the run. Warm-up runs keep
/// `OutputTruncated` so callers log their own silence warm-up note.
/// Adapted from Hex `salvage_recoverable_outcome` (MIT); the second return
/// marks a salvaged outcome so it is never presented as a clean decode.
fn salvage_recoverable_outcome(
    result: Result<transcribe_cpp::Transcript, Error>,
    kind: RunKind,
) -> (Result<transcribe_cpp::Transcript, Error>, bool) {
    match result {
        Err(Error::OutputRepetition {
            partial: Some(partial),
            ..
        }) => (Ok(*partial), true),
        Err(Error::OutputTruncated {
            message,
            partial: Some(partial),
        }) if matches!(kind, RunKind::Transcript) => {
            eprintln!(
                "sidenote-asr: transcription output hit the generation cap ({message}); \
                 salvaging partial transcript"
            );
            (Ok(*partial), true)
        }
        Err(Error::InputTooShort(message)) => {
            eprintln!(
                "sidenote-asr: audio chunk was too short for the model ({message}); \
                 returning an empty transcript"
            );
            (Ok(transcribe_cpp::Transcript::default()), true)
        }
        result => (result, false),
    }
}

fn normalize_spoken(text: &str) -> String {
    text.split_whitespace()
        .filter_map(|word| {
            let word = word.trim_matches(|character: char| character.is_ascii_punctuation());
            if word.is_empty() {
                return None;
            }
            let word = word.to_ascii_lowercase();
            Some(match word.as_str() {
                "zero" => "0".to_string(),
                "one" => "1".to_string(),
                "two" => "2".to_string(),
                "three" => "3".to_string(),
                "four" => "4".to_string(),
                "five" => "5".to_string(),
                "six" => "6".to_string(),
                "seven" => "7".to_string(),
                "eight" => "8".to_string(),
                "nine" => "9".to_string(),
                _ => word,
            })
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Drops segments that only repeat the vocabulary prompt. A prompt model can
/// return its context prompt verbatim on silence or noise. Speech that merely
/// contains a term is kept, and so is a single term.
fn drop_prompt_echo(transcript: &mut transcribe_cpp::Transcript, prompt: &str) {
    let is_separator = |character: char| matches!(character, ',' | ';' | '\n');
    let hints = prompt
        .split(is_separator)
        .filter(|hint| !hint.trim().is_empty())
        .count();
    if hints < 2 {
        return;
    }
    let normalize = |text: &str| normalize_spoken(&text.replace(is_separator, " "));
    let prompt = normalize(prompt);
    let echoes = |text: &str| normalize(text) == prompt;
    if transcript.segments.is_empty() {
        if echoes(&transcript.text) {
            transcript.text.clear();
            transcript.words.clear();
        }
        return;
    }
    if !transcript
        .segments
        .iter()
        .any(|segment| echoes(&segment.text))
    {
        return;
    }
    let words = std::mem::take(&mut transcript.words);
    let mut segments = Vec::new();
    for mut segment in std::mem::take(&mut transcript.segments) {
        if echoes(&segment.text) {
            continue;
        }
        let first = (segment.first_word.max(0) as usize).min(words.len());
        let last = (first + segment.n_words.max(0) as usize).min(words.len());
        segment.first_word = transcript.words.len() as i32;
        let index = segments.len() as i32;
        transcript
            .words
            .extend(words[first..last].iter().cloned().map(|mut word| {
                word.seg_index = index;
                word
            }));
        segments.push(segment);
    }
    transcript.text = segments
        .iter()
        .map(|segment| segment.text.trim())
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    transcript.segments = segments;
}

/// The one ASR model a worker process holds, loaded for a `Load` request and
/// replaced only by a later `Load` naming the same role.
pub(crate) struct AsrEngine {
    session: OfflineGgufSession,
    kind: sidenote_recorder::protocol::ModelKind,
    model_path: String,
    gpu: bool,
    vocabulary: Vec<String>,
    backend_label: String,
    base_options: RunOptions,
    finest_timestamps: TimestampKind,
    max_audio_samples: Option<usize>,
    languages: Vec<String>,
}

impl AsrEngine {
    /// Loads `model_path` on the GPU when `gpu` asks for it, falling back to
    /// the CPU when the GPU load or its warm-up run fails, as Hex falls back.
    /// A GPU load that lands on the GPU is then timed against the CPU on an
    /// 8 s run ([`Self::or_faster_cpu`]); Sidenote keeps no GPU-health marker,
    /// so the choice applies to this load only.
    pub(crate) fn load(
        kind: sidenote_recorder::protocol::ModelKind,
        model_path: &str,
        vocabulary: Vec<String>,
        gpu: bool,
    ) -> Result<Self, Error> {
        ensure_backends()?;
        if gpu {
            match Self::load_on(kind, model_path, &vocabulary, Backend::Auto, true) {
                Ok(engine) => Ok(engine.or_faster_cpu(kind, model_path, &vocabulary)),
                Err(_) => Self::load_on(kind, model_path, &vocabulary, Backend::Cpu, true),
            }
        } else {
            Self::load_on(kind, model_path, &vocabulary, Backend::Cpu, false)
        }
    }

    /// Times this GPU engine and a CPU copy of the same model on
    /// [`COMPARE_SAMPLES`] of silence and keeps the faster one. Any failure
    /// to time keeps the GPU engine, as Hex keeps it. An Auto load that
    /// already landed on the CPU has nothing to compare.
    fn or_faster_cpu(
        self,
        kind: sidenote_recorder::protocol::ModelKind,
        model_path: &str,
        vocabulary: &[String],
    ) -> Self {
        if self.backend_label == "cpu" {
            return self;
        }
        let mut gpu = self;
        let Ok(gpu_ms) = gpu.time_silence(COMPARE_SAMPLES) else {
            return gpu;
        };
        let mut cpu = match Self::load_on(kind, model_path, vocabulary, Backend::Cpu, true) {
            Ok(cpu) => cpu,
            Err(_) => return gpu,
        };
        let Ok(cpu_ms) = cpu.time_silence(COMPARE_SAMPLES) else {
            return gpu;
        };
        eprintln!(
            "sidenote-asr: timed a warm 8 s run on the GPU ({gpu_ms} ms) and the CPU ({cpu_ms} ms)"
        );
        if auto_choose_cpu(gpu_ms, cpu_ms) {
            cpu
        } else {
            gpu
        }
    }

    /// Times `samples` of silence through the warm model, in milliseconds,
    /// capped at the longest clip the model takes in one run.
    fn time_silence(&mut self, samples: usize) -> Result<u128, Error> {
        let samples = capped_compare_samples(self.max_audio_samples, samples);
        let started = Instant::now();
        self.warm_on_silence_for(samples)?;
        Ok(started.elapsed().as_millis())
    }

    fn load_on(
        kind: sidenote_recorder::protocol::ModelKind,
        model_path: &str,
        vocabulary: &[String],
        backend: Backend,
        gpu: bool,
    ) -> Result<Self, Error> {
        let path = Path::new(model_path);
        let model = Model::load_with(
            path,
            &ModelOptions {
                backend,
                device: None,
                ..Default::default()
            },
        )?;
        let backend_label = match model.device() {
            Ok(device) if device.kind == "vulkan" => "vulkan".to_string(),
            Ok(device) if device.device_type == DeviceType::Cpu => "cpu".to_string(),
            Ok(device) if !device.kind.is_empty() => device.kind.clone(),
            _ => {
                let reported = model.backend();
                if reported.is_empty() {
                    "cpu".to_string()
                } else {
                    reported
                }
            }
        };
        let capabilities: Option<Capabilities> = model.capabilities().ok();
        let architecture = model.arch();
        let max_audio_samples = capabilities
            .as_ref()
            .and_then(|caps| max_audio_chunk_samples(&architecture, caps.max_audio_ms));
        let languages = capabilities
            .as_ref()
            .map_or_else(Vec::new, |caps| caps.languages.clone());
        let timestamps = match capabilities.as_ref().map(|caps| caps.max_timestamp_kind) {
            Some(TimestampKind::None) | None => TimestampKind::None,
            Some(_) => TimestampKind::Segment,
        };
        let finest_timestamps = match capabilities.as_ref().map(|caps| caps.max_timestamp_kind) {
            Some(TimestampKind::Word | TimestampKind::Token) => TimestampKind::Word,
            Some(kind) => kind,
            None => TimestampKind::Segment,
        };
        let session = OfflineGgufSession::new(model, vocabulary.to_vec())?;
        let mut engine = Self {
            session,
            kind,
            model_path: model_path.to_string(),
            gpu,
            vocabulary: vocabulary.to_vec(),
            backend_label,
            base_options: RunOptions {
                timestamps,
                ..Default::default()
            },
            finest_timestamps,
            max_audio_samples,
            languages,
        };
        engine.warm_on_silence()?;
        Ok(engine)
    }

    /// Whether this engine is the model a repeated `Load` names, so loading it
    /// again in the same process is a no-op.
    pub(crate) fn matches(
        &self,
        kind: sidenote_recorder::protocol::ModelKind,
        model_path: &str,
        vocabulary: &[String],
        gpu: bool,
    ) -> bool {
        self.kind == kind
            && self.model_path == model_path
            && self.vocabulary == vocabulary
            && self.gpu == gpu
    }

    /// The backend this model runs on, as reported on `Loaded`.
    pub(crate) fn backend_label(&self) -> &str {
        &self.backend_label
    }

    /// Runs 1.5 s of silence through the model. A decoder that runs to its
    /// generation cap on silence still ran the whole graph, so that counts as
    /// a warm model, not a failed device.
    fn warm_on_silence(&mut self) -> Result<(), Error> {
        self.warm_on_silence_for(PREWARM_SAMPLES)
    }

    /// [`Self::warm_on_silence`] with `samples` of silence, for the 8 s
    /// Auto comparison run.
    fn warm_on_silence_for(&mut self, samples: usize) -> Result<(), Error> {
        let options = self.base_options.clone();
        match self
            .session
            .run(&vec![0.0; samples], &options, RunKind::Warmup)
            .0
        {
            Ok(_) => Ok(()),
            Err(Error::OutputTruncated { .. }) => Ok(()),
            Err(error) => Err(error),
        }
    }

    /// The language hint for one request: the primary subtag of the requested
    /// tag, or `None` for autodetect. An unsupported tag is an error, never a
    /// model run.
    fn language_hint(&self, language: Option<&str>) -> Result<Option<String>, TranscribeFailure> {
        let Some(requested) = language else {
            return Ok(None);
        };
        let primary = primary_subtag(requested);
        if primary.is_empty() || primary == "auto" {
            return Ok(None);
        }
        if !supports_language(&self.languages, &primary) {
            return Err(TranscribeFailure::Language(requested.to_string()));
        }
        Ok(Some(primary))
    }

    /// Transcribes 16 kHz mono `samples`; word times are relative to their
    /// start. A model idle past [`RECENT_RUN`] is warmed first.
    pub(crate) fn transcribe(
        &mut self,
        samples: &[f32],
        language: Option<&str>,
        vad: Option<&mut SpeechDetector>,
    ) -> Result<ChunkedTranscript, TranscribeFailure> {
        let hint = self.language_hint(language)?;
        if !self.session.ran_recently() {
            match self.warm_on_silence() {
                Ok(()) | Err(_) => {}
            }
        }
        let options = RunOptions {
            timestamps: self.finest_timestamps,
            language: hint,
            ..self.base_options.clone()
        };
        let cancel = transcribe_cpp::CancelToken::new();
        let max_audio_samples = self.max_audio_samples;
        with_job_cancel(&cancel, || {
            self.session
                .transcribe_chunked(samples, &options, max_audio_samples, vad)
        })
        .map_err(TranscribeFailure::Engine)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_sessions_bound_decoder_threads_and_cpu_sessions_keep_library_default() {
        assert_eq!(session_options(DeviceType::Gpu).n_threads, 1);
        assert_eq!(session_options(DeviceType::Igpu).n_threads, 1);
        assert_eq!(session_options(DeviceType::Cpu).n_threads, 0);
        assert_eq!(session_options(DeviceType::Accel).n_threads, 0);
    }

    #[test]
    fn only_a_completed_run_inside_the_window_counts_as_recent() {
        let now = Instant::now();
        let window = Duration::from_secs(60);
        assert!(!ran_within(None, now, window), "a fresh load has not run");
        assert!(ran_within(Some(now), now, window));
        assert!(ran_within(Some(now - Duration::from_secs(59)), now, window));
        assert!(!ran_within(
            Some(now - Duration::from_secs(60)),
            now,
            window
        ));
    }

    #[test]
    fn recoverable_decode_outcomes_salvage_partials_and_short_chunks() {
        let transcript = |text: &str| {
            Some(Box::new(transcribe_cpp::Transcript {
                text: text.into(),
                ..Default::default()
            }))
        };
        let (repeated, salvaged) = salvage_recoverable_outcome(
            Err(Error::OutputRepetition {
                message: "loop".into(),
                partial: transcript("send it now"),
            }),
            RunKind::Transcript,
        );
        assert_eq!(repeated.unwrap().text, "send it now");
        assert!(salvaged, "a salvaged partial must be marked as salvaged");

        let (truncated, salvaged) = salvage_recoverable_outcome(
            Err(Error::OutputTruncated {
                message: "512-token cap".into(),
                partial: transcript("send it"),
            }),
            RunKind::Transcript,
        );
        assert_eq!(truncated.unwrap().text, "send it");
        assert!(salvaged);

        let (truncated_without_partial, salvaged) = salvage_recoverable_outcome(
            Err(Error::OutputTruncated {
                message: "512-token cap".into(),
                partial: None,
            }),
            RunKind::Transcript,
        );
        assert!(matches!(
            truncated_without_partial,
            Err(Error::OutputTruncated { .. })
        ));
        assert!(!salvaged);

        let (warmup_truncated, salvaged) = salvage_recoverable_outcome(
            Err(Error::OutputTruncated {
                message: "budget".into(),
                partial: transcript("echo"),
            }),
            RunKind::Warmup,
        );
        assert!(matches!(
            warmup_truncated,
            Err(Error::OutputTruncated { .. })
        ));
        assert!(!salvaged, "warm-up runs never salvage");

        let (too_short, salvaged) = salvage_recoverable_outcome(
            Err(Error::InputTooShort("12 ms".into())),
            RunKind::Transcript,
        );
        assert!(too_short.unwrap().text.is_empty());
        assert!(salvaged);

        let (backend, salvaged) = salvage_recoverable_outcome(
            Err(Error::Backend("device lost".into())),
            RunKind::Transcript,
        );
        assert!(matches!(backend, Err(Error::Backend(_))));
        assert!(!salvaged);
    }

    #[test]
    fn normalizes_spoken_numbers_and_punctuation() {
        assert_eq!(normalize_spoken("Move LEFT, three!"), "move left 3");
        assert_eq!(normalize_spoken("Ä ä A a ONE one"), "Ä ä a a 1 1");
    }

    fn segment(text: &str, first_word: i32, n_words: i32) -> transcribe_cpp::Segment {
        transcribe_cpp::Segment {
            text: text.into(),
            first_word,
            n_words,
            ..Default::default()
        }
    }

    fn transcript(segments: &[&str]) -> transcribe_cpp::Transcript {
        let mut transcript = transcribe_cpp::Transcript::default();
        let mut first_word = 0;
        for text in segments {
            let n_words = text.split_whitespace().count() as i32;
            transcript.segments.push(segment(text, first_word, n_words));
            for word in text.split_whitespace() {
                transcript.words.push(transcribe_cpp::Word {
                    text: word.into(),
                    ..Default::default()
                });
            }
            first_word += n_words;
        }
        transcript.text = segments.join(" ");
        transcript
    }

    fn words(transcript: &transcribe_cpp::Transcript) -> Vec<&str> {
        transcript
            .words
            .iter()
            .map(|word| word.text.as_str())
            .collect()
    }

    #[test]
    fn prompt_echo_is_dropped() {
        let mut echo = transcript(&["T3 Code, Ottobit."]);
        drop_prompt_echo(&mut echo, "t3 code, ottobit");
        assert_eq!(echo.text, "");
        assert!(echo.segments.is_empty());
        assert!(echo.words.is_empty());

        let mut unsegmented = transcribe_cpp::Transcript {
            text: " T3 Code, Ottobit. ".into(),
            ..Default::default()
        };
        drop_prompt_echo(&mut unsegmented, "T3 Code, Ottobit");
        assert_eq!(unsegmented.text, "");
    }

    #[test]
    fn only_the_echo_segment_is_removed() {
        let mut mixed = transcript(&["Let's ship it.", "T3 Code, Ottobit."]);
        drop_prompt_echo(&mut mixed, "T3 Code, Ottobit");
        assert_eq!(mixed.text, "Let's ship it.");
        assert_eq!(mixed.segments.len(), 1);
        assert_eq!(words(&mixed), ["Let's", "ship", "it."]);
    }

    #[test]
    fn speech_containing_the_hints_is_kept() {
        let mut speech = transcript(&["We shipped T3 Code today"]);
        let before = speech.clone();
        drop_prompt_echo(&mut speech, "T3 Code");
        assert_eq!(speech, before);
    }

    #[test]
    fn a_job_cancel_token_is_installed_only_inside_its_scope() {
        let outer = transcribe_cpp::CancelToken::new();
        let inner = transcribe_cpp::CancelToken::new();
        assert!(job_cancel().is_none());
        with_job_cancel(&outer, || {
            with_job_cancel(&inner, || {
                inner.cancel();
                assert!(job_cancel().unwrap().is_cancelled());
            });
            assert!(
                !job_cancel().unwrap().is_cancelled(),
                "the outer job is restored"
            );
        });
        assert!(job_cancel().is_none());
    }

    #[test]
    fn prompt_budget_keeps_the_first_terms_that_fit() {
        let terms = vec!["alpha".to_string(), "beta".to_string(), "gamma".to_string()];
        assert_eq!(prompt_for(&terms, 500).unwrap(), "alpha, beta, gamma");
        assert_eq!(prompt_for(&terms, 11).unwrap(), "alpha, beta");
        assert_eq!(prompt_for(&terms, 4), None);
        assert_eq!(max_audio_chunk_samples("whisper", 0), None);
        assert_eq!(max_audio_chunk_samples("parakeet", 60_000), Some(960_000));
        assert_eq!(max_audio_chunk_samples("cohere_v2", 400_000), Some(560_000));
        assert_eq!(max_audio_chunk_samples("cohere_v2", 10_000), Some(160_000));
        assert_eq!(
            max_audio_chunk_samples("cohere_asr", 400_000),
            Some(560_000)
        );
    }

    /// Auto's GPU-or-CPU choice (hex 45ae4612f, #3504): timed on 8 s, the
    /// CPU wins only when actually faster; a tie keeps the GPU.
    #[test]
    fn auto_comparison_times_eight_seconds_and_keeps_the_gpu_on_a_tie() {
        assert_eq!(COMPARE_SAMPLES, 8 * 16_000);
        assert!(auto_choose_cpu(300, 299));
        assert!(!auto_choose_cpu(300, 300));
        assert!(!auto_choose_cpu(300, 301));
        assert_eq!(capped_compare_samples(None, COMPARE_SAMPLES), 128_000);
        assert_eq!(
            capped_compare_samples(Some(60_000), COMPARE_SAMPLES),
            60_000
        );
        assert_eq!(
            capped_compare_samples(Some(200_000), COMPARE_SAMPLES),
            COMPARE_SAMPLES
        );
    }

    #[test]
    fn prompt_echo_is_dropped_from_a_truncated_partial() {
        let echo = transcript(&["T3 Code, Ottobit."]);
        let result = apply_prompt_echo(
            Err(Error::OutputTruncated {
                message: "budget".into(),
                partial: Some(Box::new(echo)),
            }),
            Some("t3 code, ottobit"),
        );
        let error = result.unwrap_err();
        assert!(matches!(error, Error::OutputTruncated { .. }));
        assert_eq!(error.partial().unwrap().text, "");
        assert!(error.partial().unwrap().segments.is_empty());

        let mixed = transcript(&["Let's ship it.", "T3 Code, Ottobit."]);
        let result = apply_prompt_echo(
            Err(Error::OutputTruncated {
                message: "budget".into(),
                partial: Some(Box::new(mixed)),
            }),
            Some("T3 Code, Ottobit"),
        );
        assert_eq!(
            result.unwrap_err().partial().unwrap().text,
            "Let's ship it."
        );
    }

    #[test]
    fn failed_session_recreation_never_discards_a_result() {
        let mut slot = Some("stale".to_string());
        let kept = keep_result_after_session_recovery(
            Ok("send it".to_string()),
            Err::<String, Error>(Error::Other("no session".into())),
            &mut slot,
        );
        assert_eq!(kept.unwrap(), "send it");
        assert!(slot.is_none());

        let mut slot = Some("stale".to_string());
        let kept = keep_result_after_session_recovery(
            Err::<String, Error>(Error::Other("run failed".into())),
            Ok("fresh".to_string()),
            &mut slot,
        );
        assert!(matches!(kept, Err(Error::Other(_))));
        assert_eq!(slot.as_deref(), Some("fresh"));
    }

    #[test]
    fn chunk_offsets_land_on_the_request_timeline() {
        assert_eq!(chunk_offset_ms(0, 480_000), 0);
        assert_eq!(chunk_offset_ms(1, 480_000), 30_000);
        assert_eq!(chunk_offset_ms(2, 480_000), 60_000);
        assert_eq!(chunk_offset_ms(3, 16_000), 3_000);
        assert_eq!(chunk_offset_ms(1, 0), 0);
    }

    /// Deterministic noise at a target RMS level in dBFS (the recorder
    /// segment tests' generator, duplicated for this crate).
    fn noise(duration_ms: usize, level_db: f32, seed: &mut u32) -> Vec<f32> {
        let amplitude = 10f32.powf(level_db / 20.0) * 3f32.sqrt();
        (0..duration_ms * 16)
            .map(|_| {
                *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                amplitude * ((*seed >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0)
            })
            .collect()
    }

    #[test]
    fn a_last_word_the_detector_misses_is_still_decoded() {
        // The pause the cut sat in, then a short soft word, then the tail:
        // the level hears it even though the detector did not.
        let mut seed = 5;
        let mut tail = noise(300, -60.0, &mut seed);
        tail.extend(noise(250, -30.0, &mut seed));
        tail.extend(noise(200, -60.0, &mut seed));
        assert!(speech_level(&tail));
        assert!(worth_decoding(true, &tail));
        // Room noise alone the detector hears nothing in stays skipped.
        assert!(!speech_level(&noise(800, -60.0, &mut seed)));
        assert!(!worth_decoding(true, &noise(800, -60.0, &mut seed)));
        // A piece the detector did hear always goes to the decoder.
        assert!(worth_decoding(false, &noise(800, -60.0, &mut seed)));
    }

    #[test]
    fn language_tags_reduce_to_their_primary_subtag() {
        assert_eq!(primary_subtag("hi-IN"), "hi");
        assert_eq!(primary_subtag("EN_us"), "en");
        assert!(supports_language(&[], "hi"));
        assert!(supports_language(&["en".into(), "hi".into()], "hi"));
        assert!(supports_language(&["*".into()], "hi"));
        assert!(!supports_language(&["en".into()], "hi"));
    }
}
