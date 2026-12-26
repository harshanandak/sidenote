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
use std::ops::Range;
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use sidenote_recorder::ASR_SAMPLE_RATE;
use sidenote_recorder::noisy_speech;
use sidenote_recorder::segment::{FRAME_SAMPLES, SpeechFrames};
use transcribe_cpp::{
    Backend, Capabilities, DeviceType, Error, Feature, Model, ModelOptions,
    ParakeetVocabularyOptions, RunExtension, RunOptions, SessionOptions, TimestampKind,
};

use crate::vad::SpeechDetector;

/// Samples in 1.5 s of silence: what loading runs to warm a model.
const PREWARM_SAMPLES: usize = 24_000;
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

/// A discrete GPU can power itself down well inside [`RECENT_RUN`]: NVIDIA's
/// Runtime D3 suspends a hybrid laptop's GPU after about 8 s idle, and its
/// next run pays about 2 s to resume (Hex #4046). On one, only a run this
/// recent skips a prewarm.
const DISCRETE_GPU_RECENT_RUN: Duration = Duration::from_secs(4);

/// How often an active recording asks the engine to prewarm a discrete GPU.
/// Together with [`DISCRETE_GPU_RECENT_RUN`], the GPU runs at least every 6 s
/// while audio is arriving and stays awake through pauses.
pub(crate) const PREWARM_RESEND: Duration = Duration::from_secs(2);

/// Whether a recording that last requested a prewarm at `last_sent` sends
/// another at `now`: the first at once, then every [`PREWARM_RESEND`].
pub(crate) fn prewarm_due(last_sent: Option<Instant>, now: Instant) -> bool {
    last_sent.is_none_or(|sent| now.saturating_duration_since(sent) >= PREWARM_RESEND)
}

/// How recent a run must be to skip a prewarm, on a discrete GPU or not.
fn recent_run_window(discrete_gpu: bool) -> Duration {
    if discrete_gpu {
        DISCRETE_GPU_RECENT_RUN
    } else {
        RECENT_RUN
    }
}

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

/// Whether the automatic backend set may start. On x64 Windows with Vulkan
/// compiled in, a loader that lists no usable GPU makes ggml's device
/// enumeration retry forever (Hex #4173), so the worker must choose the CPU
/// before registering or enumerating backends.
#[cfg(all(target_os = "windows", target_arch = "x86_64", feature = "vulkan"))]
fn vulkan_gpu_probe() -> bool {
    crate::vulkan::lists_a_gpu()
}

/// Non-Windows builds and builds without Vulkan have no Vulkan probe to make.
#[cfg(not(all(target_os = "windows", target_arch = "x86_64", feature = "vulkan")))]
fn vulkan_gpu_probe() -> bool {
    true
}

/// Registers the automatic backend set and enumerates its devices, unless the
/// platform probe already rules GPU use out. The boolean is `false` only for
/// that probe; backend registration errors remain errors.
fn init_auto_backend_with<E>(
    vulkan_gpu: impl FnOnce() -> bool,
    init_default: impl FnOnce() -> Result<(), E>,
    enumerate_devices: impl FnOnce(),
) -> Result<bool, E> {
    if !vulkan_gpu() {
        return Ok(false);
    }
    init_default()?;
    enumerate_devices();
    Ok(true)
}

fn init_cpu_backend() -> Result<(), Error> {
    transcribe_cpp::init_backends_with(
        None::<&Path>,
        transcribe_cpp::BackendMask::for_backend(Backend::Cpu),
    )
}

/// Resolves the backend after automatic initialization. Any automatic failure
/// or negative GPU probe falls back to the CPU alone, as Hex does.
fn backend_after_auto<E>(
    auto: Result<bool, E>,
    init_cpu: impl FnOnce() -> Result<(), E>,
) -> Result<Backend, E> {
    match auto {
        Ok(true) => Ok(Backend::Auto),
        Ok(false) | Err(_) => {
            init_cpu()?;
            Ok(Backend::Cpu)
        }
    }
}

/// Registers transcribe.cpp's backends once per process, adapted from Hex's
/// `init_backends`: probe a Windows Vulkan loader before it can hang ggml,
/// register everything and enumerate the devices so every backend starts now;
/// if either step fails or no usable GPU exists, register the CPU alone.
/// Unlike Hex the worker has no settings-driven CPU choice or crash marker,
/// and the `gpu` flag on each load selects the requested backend afterwards.
pub(crate) fn ensure_backends() -> Result<Backend, Error> {
    if let Some(backend) = BACKEND.get() {
        return Ok(*backend);
    }
    transcribe_cpp::init_logging();
    let auto = init_auto_backend_with(
        vulkan_gpu_probe,
        transcribe_cpp::init_backends_default,
        || drop(transcribe_cpp::devices()),
    );
    let backend = backend_after_auto(auto, init_cpu_backend)?;
    Ok(*BACKEND.get_or_init(|| backend))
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

/// Allowed primary subtags for one run: `None` when a forced language is set or no requested
/// code is supported by the loaded model.
fn allowed_languages_for(
    model_languages: &[String],
    forced: Option<&str>,
    requested: &[String],
) -> Option<Vec<String>> {
    if forced.is_some() {
        return None;
    }
    let mut kept = Vec::new();
    for tag in requested {
        let primary = primary_subtag(tag);
        if primary.is_empty() || primary == "auto" {
            continue;
        }
        if supports_language(model_languages, &primary) && !kept.contains(&primary) {
            kept.push(primary);
        }
    }
    (!kept.is_empty()).then_some(kept)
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

/// Whether a completed decode counts as a recent model run for warmup gating.
/// A generation-capped silence warmup still executed the full graph on the
/// device, so [`AsrEngine::warm_on_silence`] accepts it and `last_run` should
/// advance; other warmup errors stay retryable.
fn run_counts_as_recent(result: &Result<transcribe_cpp::Transcript, Error>, kind: RunKind) -> bool {
    result.is_ok()
        || (kind == RunKind::Warmup && matches!(result, Err(Error::OutputTruncated { .. })))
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

    /// Whether a run completed within [`recent_run_window`]: [`RECENT_RUN`],
    /// or [`DISCRETE_GPU_RECENT_RUN`] on a discrete GPU (Hex #4046).
    fn ran_recently(&self, discrete_gpu: bool) -> bool {
        ran_within(
            self.last_run,
            Instant::now(),
            recent_run_window(discrete_gpu),
        )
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
        if run_counts_as_recent(&result, kind) {
            self.last_run = Some(Instant::now());
        }
        (result, salvaged)
    }

    /// Creates the next run's session, so that run does not wait for it. A
    /// failure leaves the slot empty and [`Self::run`] tries again.
    fn prepare_session(&mut self) {
        if self.session.is_none() {
            self.session = self.model.session_with(&self.options).ok();
        }
    }

    /// Transcribes `samples` in runs the model takes whole, offsetting word
    /// times to the start of `samples`. A part the loaded detector heard
    /// nothing in is decoded only when a voiced run rises to speech level, and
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
        let ranges = chunk_ranges(samples, chunk);
        let at_least = if ranges.len() > 1 {
            noisy_speech::CLIP
        } else {
            noisy_speech::PIECE
        };
        let mut timed = ChunkedTranscript::default();
        let mut texts = Vec::new();
        let mut confidence_sum = 0.0_f32;
        let mut confidence_count = 0.0_f32;
        for range in ranges {
            let offset_ms = sample_offset_ms(range.start);
            let part = &samples[range];
            if job_cancel().is_some_and(|cancel| cancel.is_cancelled()) {
                return Err(Error::Aborted {
                    message: "transcription was cancelled".into(),
                    partial: None,
                });
            }
            let unheard = detector_heard_nothing(part, vad.as_deref_mut());
            if !worth_decoding(unheard, part, at_least) {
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
            let mut transcript = match run_result {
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
            if sidenote_recorder::silence_phrase::discard_decoded_part(unheard, &transcript.text) {
                continue;
            }
            drop_subtitle_credit(&mut transcript);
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

/// On missing or failed detection reuse the recorder's -60 dBFS gate per
/// part. A single 20 ms frame above the floor preserves a quiet syllable.
fn chunk_may_hold_speech(samples: &[f32], vad: Option<&mut SpeechDetector>) -> bool {
    vad.and_then(|detector| detector.contains_speech(samples))
        .unwrap_or_else(|| !sidenote_recorder::asr_client::silent(samples))
}

/// Whether the detector or fallback found no speech in `samples`, so the
/// piece reaches the decoder only by its level ([`worth_decoding`]).
/// Adapted from Hex `detector_heard_nothing` (MIT, #3502).
fn detector_heard_nothing(samples: &[f32], vad: Option<&mut SpeechDetector>) -> bool {
    !chunk_may_hold_speech(samples, vad)
}

/// Whether a chunk or the tail after the last one goes to the decoder.
/// The speech detector alone misses short, soft last words ("they can't
/// be", "way too token heavy") on a few hundred milliseconds of audio, and a
/// skipped tail drops them from the transcript. Audio with a voiced run at
/// speech level ([`VOICED_RUN_FRAMES`]) is decoded; only a piece that is quiet
/// by both measures is skipped. A key click in a quiet room lasts a frame or
/// two, and decoding it alone lets a model invent text. Speech only a few dB
/// over steady background noise reaches neither measure, so a piece with a
/// voiced run over its own raised steady floor is decoded too (#4284):
/// `at_least` is [`noisy_speech::PIECE`] for a pause piece and
/// [`noisy_speech::CLIP`] for one chunk of a long clip, as upstream gates
/// pause chunks and long-clip chunks.
/// Adapted from Hex `worth_decoding` (MIT, #3502, #4098, #4285); `unheard` is
/// [`detector_heard_nothing`] for the same samples.
fn worth_decoding(unheard: bool, samples: &[f32], at_least: Duration) -> bool {
    !unheard || speech_level(samples) || noisy_speech::voiced(samples, at_least)
}

/// Consecutive 20 ms speech-level frames (100 ms) a piece the detector heard
/// nothing in needs before it is decoded: shorter than a spoken syllable,
/// longer than a key click.
const VOICED_RUN_FRAMES: usize = 5;

/// Whether a run of [`VOICED_RUN_FRAMES`] frames rises to speech over the
/// piece's own noise floor. Adapted from Hex `speech_level` (MIT, #3502,
/// #4098), over the recorder's `SpeechFrames` classifier.
fn speech_level(samples: &[f32]) -> bool {
    let mut frames = SpeechFrames::default();
    let mut run = 0;
    samples.as_chunks::<FRAME_SAMPLES>().0.iter().any(|frame| {
        run = if frames.classify(frame).speech {
            run + 1
        } else {
            0
        };
        run >= VOICED_RUN_FRAMES
    })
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

/// 100 ms at 16 kHz: the span a long clip is cut through.
const QUIET_SPAN_SAMPLES: usize = 1_600;
/// How far back from a window's end the quietest span is looked for.
const QUIET_SEARCH_SAMPLES: usize = 5 * 16_000;

/// Splits a clip into consecutive ranges of at most `max_samples`, cutting
/// each window at the middle of the quietest 100 ms in its last five seconds
/// (or half the window, when that is shorter), adapted from Cohere's reference
/// processor (Hex `chunk_ranges`, MIT, #1729). An exact sample cut lands
/// mid-word, and each slice starts a fresh sentence.
///
/// Every sample is covered exactly once by a non-empty range. Ties pick the
/// latest span, so the ranges are deterministic. The search is energy-based,
/// so continuous speech with no quieter stretch there still cuts at its
/// quietest point, which can land inside a word.
fn chunk_ranges(samples: &[f32], max_samples: usize) -> Vec<Range<usize>> {
    let max_samples = max_samples.max(1);
    let mut ranges = Vec::new();
    let mut start = 0;
    while start < samples.len() {
        if samples.len() - start <= max_samples {
            ranges.push(start..samples.len());
            break;
        }
        let end = start + max_samples;
        let search = QUIET_SEARCH_SAMPLES.min(max_samples / 2).max(1);
        let span = QUIET_SPAN_SAMPLES.min(search);
        let quiet = end - search + quietest_span(&samples[end - search..end], span);
        let cut = quiet.max(start + 1);
        ranges.push(start..cut);
        start = cut;
    }
    ranges
}

/// The midpoint of the quietest `span` samples, the latest one on a tie.
fn quietest_span(samples: &[f32], span: usize) -> usize {
    if samples.is_empty() {
        return 0;
    }
    let span = span.clamp(1, samples.len());

    let sample_energy = |sample: f32| f64::from(sample) * f64::from(sample);
    let mut energy = samples[..span]
        .iter()
        .copied()
        .map(sample_energy)
        .sum::<f64>();
    let mut quietest = energy;
    let mut quietest_start = 0;
    for next in 1..=samples.len() - span {
        let leaving = sample_energy(samples[next - 1]);
        let entering = sample_energy(samples[next + span - 1]);
        energy += entering - leaving;
        if energy <= quietest {
            quietest = energy;
            quietest_start = next;
        }
    }
    quietest_start + span / 2
}

/// Where `sample` sits in the requested clip, in whole milliseconds.
fn sample_offset_ms(sample: usize) -> u64 {
    sample as u64 / u64::from(ASR_SAMPLE_RATE / 1_000)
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

/// Removes a subtitle credit the model appended to the end of the clip
/// (`silence_phrase`, Hex #1141) from the text, the last segments, and their
/// words. The credit is found in the whole text, so one split across segments
/// goes too.
fn drop_subtitle_credit(transcript: &mut transcribe_cpp::Transcript) {
    use sidenote_recorder::silence_phrase::{strip, token_count, without_last_tokens};
    let Some((text, mut removed)) = strip(&transcript.text) else {
        return;
    };
    transcript.text = text;
    while removed > 0
        && let Some(segment) = transcript.segments.last_mut()
    {
        let tokens = token_count(&segment.text);
        if tokens > removed {
            segment.text = without_last_tokens(&segment.text, removed);
            break;
        }
        removed -= tokens;
        let first = (segment.first_word.max(0) as usize).min(transcript.words.len());
        transcript.words.truncate(first);
        transcript.segments.pop();
    }
    if transcript.segments.is_empty() && transcript.text.is_empty() {
        transcript.words.clear();
        return;
    }
    let last_segment = transcript.segments.last_mut();
    let floor = last_segment
        .as_ref()
        .map_or(0, |segment| segment.first_word.max(0) as usize);
    let mut popped = 0;
    while removed > 0 && transcript.words.len() > floor {
        let Some(word) = transcript.words.last_mut() else {
            break;
        };
        let tokens = token_count(&word.text);
        if tokens > removed {
            word.text = without_last_tokens(&word.text, removed);
            break;
        }
        removed -= tokens;
        transcript.words.pop();
        popped += 1;
    }
    if let Some(segment) = last_segment {
        segment.n_words = (segment.n_words - popped).max(0);
    }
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
    discrete_gpu: bool,
    last_prewarm_check: Option<Instant>,
    base_options: RunOptions,
    finest_timestamps: TimestampKind,
    max_audio_samples: Option<usize>,
    languages: Vec<String>,
}

impl AsrEngine {
    /// Loads `model_path` on the GPU when `gpu` asks for it, falling back to
    /// the CPU when the GPU load or its warm-up run fails, as Hex falls back.
    /// A successful GPU load and warm-up keeps the GPU; recording startup never
    /// loads a second CPU copy to benchmark against it.
    pub(crate) fn load(
        kind: sidenote_recorder::protocol::ModelKind,
        model_path: &str,
        vocabulary: Vec<String>,
        gpu: bool,
    ) -> Result<Self, Error> {
        ensure_backends()?;
        if gpu {
            match Self::load_on(kind, model_path, &vocabulary, Backend::Auto, true) {
                Ok(engine) => Ok(engine),
                Err(_) => Self::load_on(kind, model_path, &vocabulary, Backend::Cpu, true),
            }
        } else {
            Self::load_on(kind, model_path, &vocabulary, Backend::Cpu, false)
        }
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
        let device = model.device().ok();
        let discrete_gpu = device
            .as_ref()
            .is_some_and(|device| matches!(device.device_type, DeviceType::Gpu));
        let backend_label = match device.as_ref() {
            Some(device) if device.kind == "vulkan" => "vulkan".to_string(),
            Some(device) if device.device_type == DeviceType::Cpu => "cpu".to_string(),
            Some(device) if !device.kind.is_empty() => device.kind.clone(),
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
            discrete_gpu,
            last_prewarm_check: None,
            base_options: RunOptions {
                timestamps,
                ..Default::default()
            },
            finest_timestamps,
            max_audio_samples,
            languages,
        };
        engine.warm_on_silence()?;
        engine.last_prewarm_check = Some(Instant::now());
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
        let options = self.base_options.clone();
        let warmed = self
            .session
            .run(&vec![0.0; PREWARM_SAMPLES], &options, RunKind::Warmup)
            .0;
        self.session.prepare_session();
        match warmed {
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

    /// Brings an idle model's weights back before audio arrives, as loading
    /// does; a model that ran recently is already warm. On a discrete GPU
    /// "recently" is [`DISCRETE_GPU_RECENT_RUN`], since the GPU itself may
    /// have suspended (Hex #4046).
    pub(crate) fn prewarm(&mut self) {
        if self.session.ran_recently(self.discrete_gpu) {
            return;
        }
        let _ = self.warm_on_silence();
    }

    /// How long the worker loop should wait before checking whether a
    /// runtime-suspending discrete GPU needs another warm-up, or `None` on
    /// CPU / integrated GPUs where idle keep-warm is never needed.
    pub(crate) fn discrete_gpu_keepwarm_wait(&self, now: Instant) -> Option<Duration> {
        if !self.discrete_gpu {
            return None;
        }
        Some(match self.last_prewarm_check {
            None => Duration::ZERO,
            Some(sent) => PREWARM_RESEND.saturating_sub(now.saturating_duration_since(sent)),
        })
    }

    /// Re-warms a runtime-suspending discrete GPU at most once every
    /// [`PREWARM_RESEND`] while this ASR worker process is alive between
    /// transcription chunks. CPU and integrated GPUs are no-ops here so they
    /// stay idle between chunks.
    pub(crate) fn keep_discrete_gpu_warm(&mut self, now: Instant) {
        if !self.discrete_gpu || !prewarm_due(self.last_prewarm_check, now) {
            return;
        }
        self.last_prewarm_check = Some(now);
        self.prewarm();
    }

    /// Readies the session for the next request. The worker calls this once a
    /// response is sent, so a transcript never waits for it.
    pub(crate) fn prepare_next_run(&mut self) {
        self.session.prepare_session();
    }

    /// Transcribes 16 kHz mono `samples`; word times are relative to their
    /// start. An idle model is not warmed first: the run itself brings the
    /// weights back, and a silent run before it would only delay the result.
    pub(crate) fn transcribe(
        &mut self,
        samples: &[f32],
        language: Option<&str>,
        allowed_languages: &[String],
        vad: Option<&mut SpeechDetector>,
    ) -> Result<ChunkedTranscript, TranscribeFailure> {
        let hint = self.language_hint(language)?;
        let allowed = allowed_languages_for(&self.languages, hint.as_deref(), allowed_languages);
        let options = RunOptions {
            timestamps: self.finest_timestamps,
            language: hint,
            allowed_languages: allowed,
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
    fn cpu_fallback_probes_vulkan_before_backend_work() {
        use std::cell::RefCell;

        let steps = RefCell::new(Vec::new());
        let auto = init_auto_backend_with(
            || {
                steps.borrow_mut().push("probe");
                false
            },
            || {
                steps.borrow_mut().push("register");
                Ok::<(), &'static str>(())
            },
            || steps.borrow_mut().push("enumerate"),
        );
        let backend = backend_after_auto(auto, || {
            steps.borrow_mut().push("cpu");
            Ok::<(), &'static str>(())
        })
        .unwrap();
        assert_eq!(backend, Backend::Cpu);
        assert_eq!(
            steps.borrow().as_slice(),
            ["probe", "cpu"].as_slice(),
            "GPU registration and device enumeration must not run once the probe rules them out"
        );
    }

    #[test]
    fn automatic_backend_registration_enumerates_after_registering() {
        use std::cell::RefCell;

        let steps = RefCell::new(Vec::new());
        let auto = init_auto_backend_with(
            || {
                steps.borrow_mut().push("probe");
                true
            },
            || {
                steps.borrow_mut().push("register");
                Ok::<(), &'static str>(())
            },
            || steps.borrow_mut().push("enumerate"),
        );
        let backend = backend_after_auto(auto, || {
            steps.borrow_mut().push("cpu");
            Ok::<(), &'static str>(())
        })
        .unwrap();
        assert_eq!(backend, Backend::Auto);
        assert_eq!(
            steps.borrow().as_slice(),
            ["probe", "register", "enumerate"].as_slice()
        );
    }

    #[test]
    fn cpu_fallback_follows_failed_automatic_registration() {
        use std::cell::RefCell;

        let steps = RefCell::new(Vec::new());
        let auto = init_auto_backend_with(
            || {
                steps.borrow_mut().push("probe");
                true
            },
            || {
                steps.borrow_mut().push("register");
                Err::<(), &'static str>("registration failed")
            },
            || steps.borrow_mut().push("enumerate"),
        );
        let backend = backend_after_auto(auto, || {
            steps.borrow_mut().push("cpu");
            Ok::<(), &'static str>(())
        })
        .unwrap();
        assert_eq!(backend, Backend::Cpu);
        assert_eq!(
            steps.borrow().as_slice(),
            ["probe", "register", "cpu"].as_slice()
        );
    }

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
    fn a_discrete_gpu_prewarms_after_a_few_idle_seconds() {
        let discrete = recent_run_window(true);
        assert!(discrete < Duration::from_secs(8), "{discrete:?}");
        assert_eq!(recent_run_window(false), RECENT_RUN);
        let now = Instant::now();
        assert!(!ran_within(
            Some(now - Duration::from_secs(10)),
            now,
            discrete
        ));
    }

    #[test]
    fn a_recording_rewarms_a_discrete_gpu_before_it_can_suspend() {
        let start = Instant::now();
        assert!(prewarm_due(None, start), "the first prewarm goes at once");
        assert!(!prewarm_due(
            Some(start),
            start + Duration::from_millis(1_999)
        ));
        assert!(prewarm_due(Some(start), start + PREWARM_RESEND));

        let mut last_run = start - Duration::from_millis(3_900);
        let mut last_sent = None;
        let mut longest_gap = Duration::ZERO;
        let mut now = start;
        while now < start + Duration::from_secs(30) {
            if prewarm_due(last_sent, now) {
                last_sent = Some(now);
                if !ran_within(Some(last_run), now, recent_run_window(true)) {
                    last_run = now;
                }
            }
            longest_gap = longest_gap.max(now - last_run);
            now += Duration::from_millis(20);
        }
        assert!(
            longest_gap < Duration::from_secs(8),
            "the GPU went {longest_gap:?} without a run"
        );
        assert!(ran_within(
            Some(start),
            start + Duration::from_secs(30),
            recent_run_window(false)
        ));
    }

    #[test]
    fn generation_capped_warmup_counts_as_recent_while_other_errors_do_not() {
        let ok = Ok(transcribe_cpp::Transcript::default());
        assert!(run_counts_as_recent(&ok, RunKind::Transcript));
        assert!(run_counts_as_recent(&ok, RunKind::Warmup));

        let truncated = Err(Error::OutputTruncated {
            message: "512-token cap".into(),
            partial: None,
        });
        assert!(run_counts_as_recent(&truncated, RunKind::Warmup));
        assert!(!run_counts_as_recent(&truncated, RunKind::Transcript));

        let aborted = Err(Error::Aborted {
            message: "cancelled".into(),
            partial: None,
        });
        assert!(!run_counts_as_recent(&aborted, RunKind::Warmup));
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
    fn a_trailing_subtitle_credit_is_dropped_from_text_segments_and_words() {
        let mut own = transcript(&["On se voit demain.", "Sous-titrage Société Radio-Canada"]);
        drop_subtitle_credit(&mut own);
        assert_eq!(own.text, "On se voit demain.");
        assert_eq!(own.segments.len(), 1);
        assert_eq!(words(&own), ["On", "se", "voit", "demain."]);

        let mut joined = transcript(&["On se voit demain. Sous-titrage Société Radio-Canada"]);
        drop_subtitle_credit(&mut joined);
        assert_eq!(joined.text, "On se voit demain.");
        assert_eq!(joined.segments[0].text, "On se voit demain.");
        assert_eq!(joined.segments[0].n_words, 4);
        assert_eq!(words(&joined), ["On", "se", "voit", "demain."]);

        let mut split = transcript(&["On se voit demain. Sous-titrage", "Société Radio-Canada"]);
        drop_subtitle_credit(&mut split);
        assert_eq!(split.text, "On se voit demain.");
        assert_eq!(split.segments.len(), 1);
        assert_eq!(split.segments[0].text, "On se voit demain.");
        assert_eq!(split.segments[0].n_words, 4);
        assert_eq!(words(&split), ["On", "se", "voit", "demain."]);

        let mut spaceless = transcript(&["会议改到明天。谢谢观看。"]);
        drop_subtitle_credit(&mut spaceless);
        assert_eq!(spaceless.text, "会议改到明天。");
        assert_eq!(spaceless.segments[0].text, "会议改到明天。");
        assert_eq!(spaceless.segments[0].n_words, 1);
        assert_eq!(words(&spaceless), ["会议改到明天。"]);

        let mut speech = transcript(&["Sous-titrage Société Radio-Canada, c'est la fin."]);
        let before = speech.clone();
        drop_subtitle_credit(&mut speech);
        assert_eq!(speech, before);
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
    fn range_offsets_land_on_the_request_timeline() {
        assert_eq!(sample_offset_ms(0), 0);
        assert_eq!(sample_offset_ms(2 * 30 * 16_000), 60_000);
        assert_eq!(sample_offset_ms(1_600), 100);
    }

    #[test]
    fn long_clip_ranges_cover_every_sample_once_within_the_limit() {
        let samples = vec![0.2_f32; 3 * 16_000 + 123];
        let max_samples = 16_000;
        let ranges = chunk_ranges(&samples, max_samples);
        assert_eq!(ranges.first().map(|range| range.start), Some(0));
        assert_eq!(ranges.last().map(|range| range.end), Some(samples.len()));
        for pair in ranges.windows(2) {
            assert_eq!(pair[0].end, pair[1].start, "the ranges are contiguous");
        }
        for range in &ranges {
            assert!(!range.is_empty(), "{range:?}");
            assert!(range.len() <= max_samples, "{range:?}");
        }
        assert_eq!(
            ranges.iter().map(|range| range.len()).sum::<usize>(),
            samples.len()
        );
    }

    /// Cohere's 35 s window, and a silent second inside the 5 s a cut is
    /// searched for at the end of the first window.
    #[test]
    fn a_long_clip_is_cut_inside_a_silence_near_the_window_end() {
        let max_samples = 35 * 16_000;
        let mut samples = vec![0.25_f32; 44 * 16_000];
        let gap = 31 * 16_000..32 * 16_000;
        samples[gap.clone()].fill(0.0);
        let ranges = chunk_ranges(&samples, max_samples);
        assert_eq!(ranges.len(), 2);
        let cut = ranges[0].end;
        assert!(gap.contains(&cut), "cut at {cut} is outside {gap:?}");
        assert_eq!(ranges[1].start, cut);
    }

    #[test]
    fn a_clip_without_silence_still_cuts_in_the_search_region() {
        let max_samples = 35 * 16_000;
        let samples = vec![0.25_f32; 40 * 16_000];
        let ranges = chunk_ranges(&samples, max_samples);
        assert_eq!(ranges.len(), 2);
        let cut = ranges[0].end;
        assert!(
            (max_samples - QUIET_SEARCH_SAMPLES..max_samples).contains(&cut),
            "cut at {cut} is outside the last 5 s of the first window"
        );
        assert_eq!(
            cut,
            max_samples - QUIET_SPAN_SAMPLES / 2,
            "every span is equally quiet, so the latest one wins"
        );
        assert!(ranges[1].len() <= max_samples);
    }

    #[test]
    fn a_clip_that_fits_one_window_is_not_cut() {
        let samples = vec![0.1_f32; 16_000];
        assert_eq!(chunk_ranges(&samples, 30 * 16_000), vec![0..16_000]);
        assert_eq!(chunk_ranges(&samples, 16_000), vec![0..16_000]);
        assert!(chunk_ranges(&[], 16_000).is_empty());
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
    fn missing_detector_skips_silent_and_low_noise_parts() {
        for part in [vec![0.0; 16_000], noise(1000, -68.0, &mut 7)] {
            let unheard = detector_heard_nothing(&part, None);
            assert!(!worth_decoding(unheard, &part, noisy_speech::PIECE));
        }
    }

    #[test]
    fn noise_above_the_fallback_floor_requires_thanks_in_every_language() {
        let part = noise(1000, -48.0, &mut 7);
        let unheard = detector_heard_nothing(&part, None);
        assert!(!unheard);
        assert!(worth_decoding(unheard, &part, noisy_speech::PIECE));
        let discard = |segments: &[&str]| {
            sidenote_recorder::silence_phrase::discard_decoded_part(
                unheard,
                &transcript(segments).text,
            )
        };
        assert!(discard(&["Thank you.", "Gracias.", "Спасибо."]));
        assert!(discard(&["Thank you. Thank you. Спасибо. Gracias."]));
        assert!(!discard(&["Thank you. Thank you. Thank you."]));
        assert!(!discard(&["Okay.", "Thank you.", "Bye."]));
        assert!(!discard(&["Gracias.", "Thank you.", "Bye bye."]));
        assert!(!discard(&["Thank you."]));
        assert!(!discard(&["Thank you very much.", "Bye bye."]));
        assert!(!discard(&["Thank you. Gracias. Спасибо for the update."]));
    }

    #[test]
    fn quiet_syllables_preserve_spoken_thanks_without_a_detector() {
        let mut part = noise(500, -72.0, &mut 7);
        part.extend(hum(120, -54.0));
        part.extend(noise(100, -72.0, &mut 8));
        part.extend(hum(160, -56.0));
        let unheard = detector_heard_nothing(&part, None);
        assert!(worth_decoding(unheard, &part, noisy_speech::PIECE));
        assert_eq!(
            sidenote_recorder::silence_phrase::drop_silence_phrase(unheard, "Thank you".into()),
            "Thank you"
        );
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

    #[test]
    fn a_last_word_the_detector_misses_is_still_decoded() {
        let mut seed = 5;
        let mut tail = noise(300, -60.0, &mut seed);
        tail.extend(noise(250, -30.0, &mut seed));
        tail.extend(noise(200, -60.0, &mut seed));
        assert!(speech_level(&tail));
        assert!(worth_decoding(true, &tail, noisy_speech::PIECE));
        assert!(!speech_level(&noise(800, -60.0, &mut seed)));
        assert!(!worth_decoding(
            true,
            &noise(800, -60.0, &mut seed),
            noisy_speech::PIECE
        ));
        let mut clicks = noise(300, -60.0, &mut seed);
        for _ in 0..3 {
            clicks.extend(noise(40, -30.0, &mut seed));
            clicks.extend(noise(100, -60.0, &mut seed));
        }
        assert!(
            !worth_decoding(true, &clicks, noisy_speech::PIECE),
            "key clicks are not speech"
        );
        assert!(worth_decoding(
            false,
            &noise(800, -60.0, &mut seed),
            noisy_speech::PIECE
        ));
    }

    #[test]
    fn a_last_phrase_a_few_db_over_steady_noise_is_still_decoded() {
        let mut seed = 9;
        let mut tail = noise(800, -27.0, &mut seed);
        tail.extend(noise(600, -22.0, &mut seed));
        tail.extend(noise(1_500, -27.0, &mut seed));
        assert!(worth_decoding(true, &tail, noisy_speech::PIECE));
    }

    #[test]
    fn steady_noise_hum_key_clicks_and_silence_stay_skipped() {
        let mut seed = 21;
        assert!(!worth_decoding(
            true,
            &noise(4_000, -27.0, &mut seed),
            noisy_speech::PIECE
        ));
        assert!(!worth_decoding(
            true,
            &hum(4_000, -27.0),
            noisy_speech::PIECE
        ));
        assert!(!worth_decoding(
            true,
            &clicks(-27.0, 100, 30, &mut seed),
            noisy_speech::PIECE
        ));
        let silence = vec![0.0; 4_000 * 16];
        assert!(!worth_decoding(true, &silence, noisy_speech::PIECE));
    }

    #[test]
    fn a_chunk_of_a_long_clip_needs_a_second_of_voiced_audio() {
        let mut seed = 17;
        let mut short = noise(800, -27.0, &mut seed);
        short.extend(noise(500, -22.0, &mut seed));
        short.extend(noise(1_500, -27.0, &mut seed));
        assert!(worth_decoding(true, &short, noisy_speech::PIECE));
        assert!(!worth_decoding(true, &short, noisy_speech::CLIP));
        let mut long = noise(800, -27.0, &mut seed);
        long.extend(noise(1_200, -22.0, &mut seed));
        long.extend(noise(1_500, -27.0, &mut seed));
        assert!(worth_decoding(true, &long, noisy_speech::PIECE));
        assert!(worth_decoding(true, &long, noisy_speech::CLIP));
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

    #[test]
    fn allowed_languages_filter_to_supported_and_yield_to_forced() {
        let model = vec!["en".into(), "hi".into(), "te".into()];
        let requested = vec![
            "EN-us".into(),
            "fr".into(),
            "hi_IN".into(),
            "en".into(),
            "auto".into(),
            "".into(),
        ];
        assert_eq!(
            allowed_languages_for(&model, None, &requested),
            Some(vec!["en".into(), "hi".into()])
        );
        assert_eq!(
            allowed_languages_for(&model, None, &["fr".into(), "de".into()]),
            None
        );
        assert_eq!(allowed_languages_for(&model, Some("te"), &requested), None);
        assert_eq!(allowed_languages_for(&model, None, &[]), None);
        assert_eq!(
            allowed_languages_for(&[], None, &["en-GB".into(), "te".into()]),
            Some(vec!["en".into(), "te".into()])
        );
    }
}
