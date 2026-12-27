//! Silero speech spans for meeting routing, from the GGUF detector.
//!
//! source: Hex `src/transcription/speech_detector.rs` @
//! 68f866e9c77bfd86b2b4b6d32f6a9fc207768a78 (MIT; see
//! `THIRD_PARTY_NOTICES.md`). Hex loads `silero-vad-v6.2-F32.gguf` through
//! transcribe.cpp and segments with threshold 0.4 and a 160 ms minimum
//! speech length; Sidenote runs that same detector out of process in the
//! `sidenote-asr` worker (ADR 0011 D3, `crates/sidenote-asr/src/vad.rs`), so
//! meeting VAD never loads onnxruntime. The worker is spawned lazily on the
//! first detected window, never at app startup.
//!
//! Segmentation stays windowed and checkpointable: audio is buffered in
//! 30 s windows (with 1 s of look-behind context fed to the detector so its
//! recurrent state is warm at each seam), spans are clipped to their window,
//! and only spans longer than the S45 minimum of 4000 samples (250 ms) are
//! kept. Padding and joining of the resulting spans belong to the next
//! pipeline stage.
use super::super::model_catalog;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const MODEL_ID: &str = "silero-vad";

/// Audio buffered before one detector run: 30 s at 16 kHz.
const WINDOW_SAMPLES: usize = 480_000;
/// Look-behind fed with each window so the detector's state is warm at the seam.
const CONTEXT_SAMPLES: usize = 16_000;
/// S45 minimum kept speech span, in samples (250 ms at 16 kHz). Spans of at
/// most this length are dropped, as the former frame-level boundary rule did.
const MIN_SPAN_SAMPLES: u64 = 4000;

#[derive(Debug, PartialEq, Eq)]
pub struct Unavailable;
#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    InvalidSampleRate(u32),
    Unavailable,
}
pub type Span = (u64, u64);

#[cfg(all(test, windows, feature = "asr-runtime"))]
thread_local! {
    pub(crate) static TEST_PROBABILITY: std::cell::Cell<Option<f32>> = const { std::cell::Cell::new(None) };
}

/// Streaming state for one `(job, track)` identity. Persist with the piece
/// receipt; create a fresh checkpoint for independent runs. The buffered
/// audio is bounded by one window plus the look-behind context, so a
/// checkpoint restored in a new process detects the same windows as one
/// that never stopped.
#[derive(Default, Serialize, Deserialize)]
pub struct Checkpoint {
    identity: (String, String),
    consumed: u64,
    /// Audio not yet detected, starting at `buffer_start`.
    #[serde(default)]
    buffer: Vec<f32>,
    #[serde(default)]
    buffer_start: u64,
    /// Up to [`CONTEXT_SAMPLES`] samples immediately before `buffer_start`.
    #[serde(default)]
    context: Vec<f32>,
    #[serde(default)]
    finished: bool,
    #[serde(default)]
    edge: Option<Span>,
}
impl Checkpoint {
    /// Buffers `audio` and detects every completed window (and the tail when
    /// `last`). `detect` receives context-plus-window samples and returns
    /// speech spans in samples relative to the first sample it was given;
    /// spans are clipped to the window they belong to and short ones dropped.
    fn push(
        &mut self,
        identity: (&str, &str),
        start: u64,
        sample_rate: u32,
        audio: &[f32],
        last: bool,
        mut detect: impl FnMut(&[f32]) -> Result<Vec<Span>, Unavailable>,
    ) -> Result<Vec<Span>, Error> {
        if sample_rate != 16000 {
            return Err(Error::InvalidSampleRate(sample_rate));
        }
        if self.identity != (identity.0.into(), identity.1.into()) {
            if start != 0 {
                return Err(Error::Unavailable);
            }
            *self = Self {
                identity: (identity.0.into(), identity.1.into()),
                ..Self::default()
            };
        }
        if start != self.consumed || self.finished || audio.iter().any(|v| !v.is_finite()) {
            return Err(Error::Unavailable);
        }
        let end = start
            .checked_add(audio.len() as u64)
            .ok_or(Error::Unavailable)?;
        self.buffer.extend_from_slice(audio);
        self.consumed = end;
        let mut spans = Vec::new();
        while self.buffer.len() >= WINDOW_SAMPLES || (last && !self.buffer.is_empty()) {
            let take = WINDOW_SAMPLES.min(self.buffer.len());
            let window_end = self.buffer_start + take as u64;
            let mut input = Vec::with_capacity(self.context.len() + take);
            input.extend_from_slice(&self.context);
            input.extend_from_slice(&self.buffer[..take]);
            let detected = detect(&input).map_err(|_| Error::Unavailable)?;
            let base = self.buffer_start - self.context.len() as u64;
            let mut previous = self.edge.take();
            for (span_start, span_end) in detected {
                let mut clipped = (
                    (base + span_start).max(self.buffer_start),
                    (base + span_end).min(window_end),
                );
                if clipped.1 <= clipped.0 {
                    continue;
                }
                if let Some(left) = previous.take() {
                    if left.1 == clipped.0
                        && (left.1 - left.0 <= MIN_SPAN_SAMPLES
                            || clipped.1 - clipped.0 <= MIN_SPAN_SAMPLES)
                    {
                        clipped.0 = left.0;
                    } else if left.1 - left.0 > MIN_SPAN_SAMPLES {
                        spans.push(left);
                    }
                }
                if clipped.1 == window_end {
                    self.edge = Some(clipped);
                } else if clipped.1 - clipped.0 > MIN_SPAN_SAMPLES {
                    spans.push(clipped);
                }
            }
            spans.extend(previous.filter(|(start, end)| end - start > MIN_SPAN_SAMPLES));
            let keep = CONTEXT_SAMPLES.min(input.len());
            self.context = input[input.len() - keep..].to_vec();
            self.buffer.drain(..take);
            self.buffer_start = window_end;
        }
        if last {
            spans.extend(
                self.edge
                    .take()
                    .filter(|(start, end)| end - start > MIN_SPAN_SAMPLES),
            );
            self.finished = true;
        }
        Ok(spans)
    }
}

/// Where the GGUF pack comes from: Sidenote's own verified store first, then
/// a read-only validated copy in Hex's models folder. Anything else is
/// unavailable; the caller keeps its baseline coverage.
pub(crate) fn resolve_model(
    store: &model_catalog::ModelStore,
    hex_dirs: &[PathBuf],
) -> Result<PathBuf, Unavailable> {
    use sha2::{Digest, Sha256};
    let expected = &model_catalog::model(MODEL_ID)
        .map_err(|_| Unavailable)?
        .files[0];
    if let Ok(Some(paths)) = store.installed_paths(MODEL_ID)
        && let Some(path) = paths.first()
    {
        let bytes =
            crate::core::store_io::read_bounded(path, expected.bytes).map_err(|_| Unavailable)?;
        if bytes.len() as u64 != expected.bytes
            || hex::encode(Sha256::digest(&bytes)) != expected.sha256
        {
            return Err(Unavailable);
        }
        return Ok(path.clone());
    }
    let artifact = sidenote_recorder::models::SPEECH_DETECTOR_ARTIFACT;
    let expected_gguf = sidenote_recorder::hex_models::ExpectedGguf::with_profile(
        artifact.filename,
        artifact.bytes,
        artifact.sha256,
        artifact.architecture,
        artifact.variant,
    );
    sidenote_recorder::hex_models::find_first_in_hex_dirs(hex_dirs, &[expected_gguf])
        .ok_or(Unavailable)
}

enum Backend {
    /// Pack verified at load; the worker spawns on the first detected window.
    Pending {
        model: PathBuf,
        exe: Option<PathBuf>,
    },
    Worker(Box<sidenote_recorder::asr_client::WorkerTranscriber>),
    /// Windows tests only: a fixed speech probability, no model or worker.
    #[cfg(all(test, windows, feature = "asr-runtime"))]
    Synthetic,
}

pub struct Silero {
    backend: Backend,
}

impl Silero {
    /// Resolves and hash-verifies the installed GGUF pack (or a validated
    /// Hex copy). The `sidenote-asr` worker spawns lazily on first use, so
    /// loading never touches onnxruntime and never starts a process.
    pub fn load(store: &model_catalog::ModelStore) -> Result<Self, Unavailable> {
        Self::load_with(
            store,
            Self::default_exe(),
            &sidenote_recorder::hex_models::hex_models_dirs(),
        )
    }

    fn default_exe() -> Option<PathBuf> {
        if let Some(exe) = std::env::var_os("SIDENOTE_ASR_EXE").filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(exe));
        }
        crate::recorder::worker_exe()
    }

    pub(crate) fn load_with(
        store: &model_catalog::ModelStore,
        exe: Option<PathBuf>,
        hex_dirs: &[PathBuf],
    ) -> Result<Self, Unavailable> {
        #[cfg(all(test, windows, feature = "asr-runtime"))]
        if TEST_PROBABILITY.with(|p| p.get().is_some()) || super::production::proof::active() {
            return Ok(Self {
                backend: Backend::Synthetic,
            });
        }
        let model = resolve_model(store, hex_dirs)?;
        Ok(Self {
            backend: Backend::Pending { model, exe },
        })
    }

    fn detect_window(&mut self, input: &[f32]) -> Result<Vec<Span>, Unavailable> {
        #[cfg(all(test, windows, feature = "asr-runtime"))]
        if matches!(self.backend, Backend::Synthetic) {
            let probability = TEST_PROBABILITY.with(|p| p.get()).unwrap_or(1.0);
            return Ok(if probability >= 0.5 && !input.is_empty() {
                vec![(0, input.len() as u64)]
            } else {
                Vec::new()
            });
        }
        if let Backend::Pending { model, exe } = &self.backend {
            let (model, exe) = (model.clone(), exe.clone().ok_or(Unavailable)?);
            let worker = sidenote_recorder::asr_client::WorkerTranscriber::spawn(
                &exe,
                &model,
                sidenote_recorder::protocol::ModelKind::SileroVad,
                Vec::new(),
            )
            .map_err(|_| Unavailable)?;
            self.backend = Backend::Worker(Box::new(worker));
        }
        let Backend::Worker(worker) = &mut self.backend else {
            return Err(Unavailable);
        };
        let spans_ms = worker.detect(input, 16000).map_err(|_| Unavailable)?;
        Ok(spans_ms
            .into_iter()
            .map(|(start_ms, end_ms)| (start_ms.saturating_mul(16), end_ms.saturating_mul(16)))
            .collect())
    }

    /// On failure discard this checkpoint. Never commit a partial piece receipt.
    pub fn push(
        &mut self,
        state: &mut Checkpoint,
        identity: (&str, &str),
        start: u64,
        sample_rate: u32,
        audio: &[f32],
        last: bool,
    ) -> Result<Vec<Span>, Error> {
        #[cfg(target_os = "linux")]
        if crate::core::speech_jobs::STOP.load(std::sync::atomic::Ordering::Acquire) {
            return Err(Error::Unavailable);
        }
        state.push(identity, start, sample_rate, audio, last, |input| {
            self.detect_window(input)
        })
    }
}

#[cfg(all(test, target_os = "linux", feature = "asr-runtime"))]
mod linux_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// Fake detector: speech is any run of samples above 0.4 in magnitude.
    fn runs_above(input: &[f32]) -> Result<Vec<Span>, Unavailable> {
        let mut spans = Vec::new();
        let mut start: Option<u64> = None;
        for (index, sample) in input.iter().enumerate() {
            if sample.abs() > 0.4 {
                start.get_or_insert(index as u64);
            } else if let Some(open) = start.take() {
                spans.push((open, index as u64));
            }
        }
        if let Some(open) = start {
            spans.push((open, input.len() as u64));
        }
        Ok(spans)
    }

    #[test]
    fn synthetic_boundaries_and_resume() {
        let mut audio = vec![0.0; 512 * 30 + 71];
        audio[1024..6144].fill(0.8);
        let run = |state: &mut Checkpoint, start, audio: &[f32], last| {
            state.push(("job", "mic"), start, 16000, audio, last, runs_above)
        };
        let whole = run(&mut Checkpoint::default(), 0, &audio, true).unwrap();
        assert_eq!(whole, vec![(1024, 6144)]);
        for seam in [1000, 4096, 6201, audio.len() - 1] {
            let mut state = Checkpoint::default();
            let mut spans = run(&mut state, 0, &audio[..seam], false).unwrap();
            let mut restored =
                serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
            spans.extend(run(&mut restored, seam as u64, &audio[seam..], true).unwrap());
            assert_eq!(spans, whole, "seam {seam}");
        }
    }

    #[test]
    fn sample_rate_rejected_before_inference() {
        let mut state = Checkpoint::default();
        let mut audio = vec![0.0; 512 * 30 + 71];
        audio[1024..6144].fill(0.8);
        for rate in [8000, 48000] {
            let result = state.push(("job", "mic"), 0, rate, &audio, true, |_| {
                panic!("invalid sample rate reached inference")
            });
            assert_eq!(result, Err(Error::InvalidSampleRate(rate)));
        }
        let spans = state.push(("job", "mic"), 0, 16000, &audio, true, runs_above);
        assert_eq!(spans.unwrap(), vec![(1024, 6144)]);
    }

    #[test]
    fn short_blips_are_dropped_like_the_s45_minimum() {
        let mut audio = vec![0.0; 512 * 30];
        audio[1024..2024].fill(0.8);
        let spans = Checkpoint::default()
            .push(("job", "mic"), 0, 16000, &audio, true, runs_above)
            .unwrap();
        assert!(spans.is_empty(), "1000-sample blip kept: {spans:?}");
    }

    #[test]
    fn windows_flush_at_fixed_boundaries_across_a_cold_seam() {
        let mut audio = vec![0.0; WINDOW_SAMPLES + 20_000];
        audio[WINDOW_SAMPLES - 10_000..WINDOW_SAMPLES + 5_000].fill(0.8);
        let whole = Checkpoint::default()
            .push(("job", "mic"), 0, 16000, &audio, true, runs_above)
            .unwrap();
        let seam = WINDOW_SAMPLES + 123;
        let mut state = Checkpoint::default();
        let mut resumed = state
            .push(("job", "mic"), 0, 16000, &audio[..seam], false, runs_above)
            .unwrap();
        let mut restored: Checkpoint =
            serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
        resumed.extend(
            restored
                .push(
                    ("job", "mic"),
                    seam as u64,
                    16000,
                    &audio[seam..],
                    true,
                    runs_above,
                )
                .unwrap(),
        );
        assert_eq!(resumed, whole, "cold seam at the window boundary");
        assert_eq!(
            whole,
            vec![
                (WINDOW_SAMPLES as u64 - 10_000, WINDOW_SAMPLES as u64),
                (WINDOW_SAMPLES as u64, WINDOW_SAMPLES as u64 + 5_000),
            ]
        );
    }

    #[test]
    fn join_short_edges_before_filtering_across_a_checkpoint() {
        for (left, right) in [
            (3000, 3000),
            (4000, 6000),
            (6000, 4000),
            (2000, 2000),
            (6000, 0),
        ] {
            let mut audio = vec![0.0; WINDOW_SAMPLES + 8000];
            let start = WINDOW_SAMPLES - left;
            let end = WINDOW_SAMPLES + right;
            audio[start..end].fill(0.8);
            audio[100..4100].fill(0.8);
            let mut state = Checkpoint::default();
            let mut spans = state
                .push(
                    ("job", "mic"),
                    0,
                    16000,
                    &audio[..WINDOW_SAMPLES],
                    false,
                    runs_above,
                )
                .unwrap();
            let mut restored: Checkpoint =
                serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
            spans.extend(
                restored
                    .push(
                        ("job", "mic"),
                        WINDOW_SAMPLES as u64,
                        16000,
                        &audio[WINDOW_SAMPLES..],
                        true,
                        runs_above,
                    )
                    .unwrap(),
            );
            let expected = (left + right > 4000).then_some((start as u64, end as u64));
            assert_eq!(spans, expected.into_iter().collect::<Vec<_>>());
        }
    }

    #[test]
    fn absent_model_unavailable() {
        let temp = tempfile::tempdir().unwrap();
        let store = model_catalog::ModelStore::new(temp.path().into());
        assert!(Silero::load_with(&store, None, &[] as &[PathBuf]).is_err());
    }
}
