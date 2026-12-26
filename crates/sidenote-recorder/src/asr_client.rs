//! A [`crate::Transcriber`] backed by the `sidenote-asr` worker process: spawns it
//! hidden, speaks [`crate::protocol`], restarts it after a crash.
//!
//! Wave 1 slice W7. New code; see ADR 0011.

use crate::ASR_SAMPLE_RATE;
pub use crate::chunk_level::silent;
use crate::protocol::{self, ErrorKind, ModelKind, Request, Response};
use crate::transcriber::{Chunk, LanguageHint, TranscribeError, Transcriber, Transcript, Word};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, Sender},
};
use std::time::{Duration, Instant};

/// How long the worker may take to answer the Hello handshake.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);

/// How long the worker may take to load a model after Load.
pub(crate) const LOAD_TIMEOUT: Duration = Duration::from_secs(120);

/// How soon a wait for the worker notices that it was cancelled.
const CANCEL_POLL: Duration = Duration::from_millis(50);

/// Largest stderr tail kept from one worker.
const WORKER_STDERR_TAIL_BYTES: usize = 4 * 1024;

/// How long collecting a finished worker's stderr tail may wait.
const STDERR_TAIL_TIMEOUT: Duration = Duration::from_secs(2);

/// Floor under every transcribe deadline, however short the chunk.
const TRANSCRIBE_FLOOR_SECS: u64 = 60;

/// Seconds of transcribe deadline granted per second of chunk audio.
const TRANSCRIBE_SECS_PER_AUDIO_SECS: u64 = 6;

/// Floor under every speech-detect deadline, however short the chunk.
const DETECT_FLOOR_SECS: u64 = 30;

/// Seconds of detect deadline granted per second of chunk audio.
const DETECT_SECS_PER_AUDIO_SECS: u64 = 2;

/// One encoded frame for the writer thread, answered on its ack channel.
struct WriterJob {
    frame: Vec<u8>,
    ack: Sender<io::Result<()>>,
}

/// A deadline generous for the chunk: a floor plus a multiple of its length.
fn proportional_timeout(samples_len: usize, floor_secs: u64, secs_per_audio_secs: u64) -> Duration {
    let audio_secs = (samples_len as u64).div_ceil(u64::from(ASR_SAMPLE_RATE));
    Duration::from_secs(floor_secs.saturating_add(audio_secs.saturating_mul(secs_per_audio_secs)))
}

/// How long a transcribe of `samples_len` samples may take, writes included.
fn transcribe_timeout(samples_len: usize) -> Duration {
    proportional_timeout(
        samples_len,
        TRANSCRIBE_FLOOR_SECS,
        TRANSCRIBE_SECS_PER_AUDIO_SECS,
    )
}

/// The single deadline spanning a request's write ack and its response.
fn deadline_after(timeout: Duration) -> Instant {
    Instant::now() + timeout
}

/// Time left until `deadline`, or zero once it has passed.
fn remaining_until(deadline: Instant) -> Duration {
    deadline.saturating_duration_since(Instant::now())
}

/// The worker at `exe`, ready to start without a window and with its input, output
/// and errors piped.
pub(crate) fn hidden_worker(exe: &Path) -> Command {
    let mut command = Command::new(exe);
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    command
}

/// The worker's next answer, or `None` once it is gone, late or no longer wanted.
pub(crate) fn wait_for<T>(
    receiver: &Receiver<T>,
    deadline: Instant,
    cancelled: impl Fn() -> bool,
) -> Option<T> {
    while !cancelled() {
        let left = remaining_until(deadline);
        match receiver.recv_timeout(left.min(CANCEL_POLL)) {
            Ok(answer) => return Some(answer),
            Err(mpsc::RecvTimeoutError::Timeout) if left > CANCEL_POLL => {}
            Err(_) => return None,
        }
    }
    None
}

/// How long a speech detect of `samples_len` samples may take.
fn detect_timeout(samples_len: usize) -> Duration {
    proportional_timeout(samples_len, DETECT_FLOOR_SECS, DETECT_SECS_PER_AUDIO_SECS)
}

/// Reads at most the final `capacity` bytes of `input`.
fn read_bounded_tail(mut input: impl Read, capacity: usize) -> Vec<u8> {
    let mut tail = Vec::new();
    let mut chunk = [0_u8; 1024];
    loop {
        match input.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(count) => {
                tail.extend_from_slice(&chunk[..count]);
                if tail.len() > capacity {
                    let excess = tail.len() - capacity;
                    tail.drain(..excess);
                }
            }
        }
    }
    tail
}

/// Adds the worker's non-empty stderr tail to a startup failure.
fn error_with_stderr_tail(error: TranscribeError, tail: Option<String>) -> TranscribeError {
    let Some(tail) = tail.filter(|tail| !tail.is_empty()) else {
        return error;
    };
    let suffix = format!("; ASR worker stderr tail: {tail}");
    match error {
        TranscribeError::ModelUnavailable(message) => {
            TranscribeError::ModelUnavailable(format!("{message}{suffix}"))
        }
        TranscribeError::UnsupportedLanguage(message) => {
            TranscribeError::UnsupportedLanguage(format!("{message}{suffix}"))
        }
        TranscribeError::InvalidAudio(message) => {
            TranscribeError::InvalidAudio(format!("{message}{suffix}"))
        }
        TranscribeError::Engine(message) => TranscribeError::Engine(format!("{message}{suffix}")),
        TranscribeError::WorkerExited => {
            TranscribeError::Engine(format!("ASR worker exited{suffix}"))
        }
    }
}

/// A [`Transcriber`] over the `sidenote-asr` worker (transcribe.cpp, out of process).
///
/// One worker process is loaded with one model. If the worker exits (a crash, a driver
/// fault, an out-of-memory abort), the next [`Transcriber::transcribe`] call restarts it
/// and retries the chunk once; a second failure is reported to the caller.
pub struct WorkerTranscriber {
    exe: PathBuf,
    model: PathBuf,
    detector: Option<PathBuf>,
    detector_attempted: bool,
    kind: ModelKind,
    vocabulary: Vec<String>,
    allowed_languages: Vec<String>,
    gpu: bool,
    child: Option<Child>,
    writer: Option<Sender<WriterJob>>,
    reader: Option<Receiver<io::Result<Option<Response>>>>,
    stderr_tail: Option<Receiver<Vec<u8>>>,
    next_id: u64,
    engine_id: String,
    backends: Vec<String>,
    cancel: Arc<AtomicBool>,
}

impl WorkerTranscriber {
    /// Spawns the worker at `exe`, loads `model` (a GGUF file), and runs the
    /// Hello and Load handshake.
    pub fn spawn(
        exe: &Path,
        model: &Path,
        kind: ModelKind,
        vocabulary: Vec<String>,
    ) -> Result<Self, TranscribeError> {
        Self::spawn_cancellable(exe, model, kind, vocabulary, Arc::default())
    }

    /// Like [`Self::spawn`]. Setting `cancel` ends any wait for the worker, the model load
    /// included, and the worker has exited before the call that was waiting fails.
    pub fn spawn_cancellable(
        exe: &Path,
        model: &Path,
        kind: ModelKind,
        vocabulary: Vec<String>,
        cancel: Arc<AtomicBool>,
    ) -> Result<Self, TranscribeError> {
        if !exe.is_file() {
            return Err(TranscribeError::Engine(format!(
                "ASR worker executable not found: {}",
                exe.display()
            )));
        }
        let model = std::fs::canonicalize(model).map_err(|error| {
            TranscribeError::ModelUnavailable(format!("model {}: {error}", model.display()))
        })?;
        let mut worker = Self {
            exe: exe.to_path_buf(),
            model,
            kind,
            vocabulary,
            detector: None,
            detector_attempted: false,
            allowed_languages: Vec::new(),
            gpu: true,
            child: None,
            writer: None,
            reader: None,
            stderr_tail: None,
            next_id: 1,
            engine_id: format!("sidenote-asr:{}", kind_name(kind)),
            backends: Vec::new(),
            cancel,
        };
        worker.start_worker()?;
        Ok(worker)
    }

    /// Restricts automatic language detection to these BCP 47 tags; empty leaves it unrestricted.
    pub fn with_allowed_languages(mut self, allowed_languages: Vec<String>) -> Self {
        self.allowed_languages = allowed_languages;
        self
    }

    /// Load the verified local detector alongside ASR on first use and after restarts.
    pub fn with_detector(mut self, detector: Option<PathBuf>) -> Self {
        self.detector = detector;
        self
    }

    fn load_detector(&mut self) -> Result<(), TranscribeError> {
        if self.detector_attempted {
            return Ok(());
        }
        let Some(path) = &self.detector else {
            return Ok(());
        };
        let request = Request::Load {
            model_path: path.to_string_lossy().into_owned(),
            kind: ModelKind::SileroVad,
            vocabulary: Vec::new(),
            gpu: false,
        };
        self.detector_attempted = true;
        let deadline = deadline_after(LOAD_TIMEOUT);
        self.write_request(&request, deadline)?;
        match self.read_response(deadline)? {
            Response::Loaded {
                kind: ModelKind::SileroVad,
                ..
            } => Ok(()),
            Response::Error {
                kind: ErrorKind::Model,
                ..
            } => {
                eprintln!("Silero unavailable, using the audio level gate");
                Ok(())
            }
            _ => {
                self.kill();
                Err(protocol_mismatch())
            }
        }
    }

    /// Compute backends the worker reported at handshake, such as `"vulkan"` and `"cpu"`.
    pub fn backends(&self) -> &[String] {
        &self.backends
    }

    /// Finds speech spans in `samples`, relative to the chunk start, in milliseconds.
    ///
    /// Needs a loaded Silero VAD model; spans come back sorted and non-overlapping.
    pub fn detect(
        &mut self,
        samples: &[f32],
        sample_rate: u32,
    ) -> Result<Vec<(u64, u64)>, TranscribeError> {
        match self.detect_once(samples, sample_rate) {
            Err(TranscribeError::WorkerExited) => {
                self.start_worker()?;
                self.detect_once(samples, sample_rate)
            }
            result => result,
        }
    }

    fn detect_once(
        &mut self,
        samples: &[f32],
        sample_rate: u32,
    ) -> Result<Vec<(u64, u64)>, TranscribeError> {
        validate_audio(samples, sample_rate)?;
        self.ensure_running()?;
        let id = self.take_id();
        let count = sample_count(samples.len())?;
        let deadline = deadline_after(detect_timeout(samples.len()));
        self.write_audio(
            &Request::Detect {
                id,
                sample_rate,
                samples: count,
            },
            samples,
            deadline,
        )?;
        match self.read_response(deadline)? {
            Response::Speech {
                id: reply_id,
                spans,
            } if reply_id == id => Ok(spans),
            Response::Error {
                id: error_id,
                kind,
                message,
            } => {
                if error_id.is_some_and(|value| value != id) {
                    self.kill();
                    return Err(protocol_mismatch());
                }
                Err(map_worker_error(kind, message, None))
            }
            _ => {
                self.kill();
                Err(protocol_mismatch())
            }
        }
    }

    fn transcribe_once(
        &mut self,
        chunk: &Chunk<'_>,
        hint: &LanguageHint,
    ) -> Result<Transcript, TranscribeError> {
        self.ensure_running()?;
        self.load_detector()?;
        let id = self.take_id();
        let count = sample_count(chunk.samples.len())?;
        let deadline = deadline_after(transcribe_timeout(chunk.samples.len()));
        self.write_audio(
            &Request::Transcribe {
                id,
                sample_rate: chunk.sample_rate,
                samples: count,
                language: hint.forced.clone(),
                allowed_languages: self.allowed_languages.clone(),
            },
            chunk.samples,
            deadline,
        )?;
        match self.read_response(deadline)? {
            Response::Transcript {
                id: reply_id,
                text,
                words,
                confidence,
                language,
                salvaged,
            } if reply_id == id => Ok(transcript_from_wire(
                chunk.start_ms,
                text,
                words,
                confidence,
                language,
                salvaged,
            )),
            Response::Error {
                id: error_id,
                kind,
                message,
            } => {
                if error_id.is_some_and(|value| value != id) {
                    self.kill();
                    return Err(protocol_mismatch());
                }
                Err(map_worker_error(kind, message, hint.forced.as_deref()))
            }
            _ => {
                self.kill();
                Err(protocol_mismatch())
            }
        }
    }

    fn take_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        if self.next_id == 0 {
            self.next_id = 1;
        }
        id
    }

    fn ensure_running(&mut self) -> Result<(), TranscribeError> {
        let exited = match self.child.as_mut() {
            None => true,
            Some(child) => child
                .try_wait()
                .map_err(|error| TranscribeError::Engine(format!("ASR worker status: {error}")))?
                .is_some(),
        };
        if exited {
            self.start_worker()?;
        }
        Ok(())
    }

    fn start_worker(&mut self) -> Result<(), TranscribeError> {
        match self.start_worker_inner() {
            Ok(()) => Ok(()),
            Err(error) => {
                self.kill();
                let tail = self.take_stderr_tail();
                Err(error_with_stderr_tail(error, tail))
            }
        }
    }

    fn start_worker_inner(&mut self) -> Result<(), TranscribeError> {
        self.kill();
        self.detector_attempted = false;
        self.stderr_tail = None;
        if self.cancel.load(Ordering::Acquire) {
            return Err(TranscribeError::WorkerExited);
        }
        let mut child = hidden_worker(&self.exe).spawn().map_err(|error| {
            TranscribeError::Engine(format!(
                "failed to start ASR worker {}: {error}",
                self.exe.display()
            ))
        })?;
        let stdin = child.stdin.take().ok_or_else(|| {
            let _ = child.kill();
            let _ = child.wait();
            TranscribeError::Engine("ASR worker stdin unavailable".to_owned())
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            let _ = child.kill();
            let _ = child.wait();
            TranscribeError::Engine("ASR worker stdout unavailable".to_owned())
        })?;
        let stderr = child.stderr.take().ok_or_else(|| {
            let _ = child.kill();
            let _ = child.wait();
            TranscribeError::Engine("ASR worker stderr unavailable".to_owned())
        })?;
        let (stderr_sender, stderr_receiver) = mpsc::channel();
        if let Err(error) = std::thread::Builder::new()
            .name("sidenote-asr-stderr".into())
            .spawn(move || {
                let tail = read_bounded_tail(stderr, WORKER_STDERR_TAIL_BYTES);
                let _ = stderr_sender.send(tail);
            })
        {
            let _ = child.kill();
            let _ = child.wait();
            return Err(TranscribeError::Engine(format!(
                "failed to start ASR worker stderr reader: {error}"
            )));
        }
        let (writer_tx, writer_rx) = mpsc::channel::<WriterJob>();
        let _ = std::thread::Builder::new()
            .name("sidenote-asr-writer".into())
            .spawn(move || {
                use std::io::Write;
                let mut stdin = stdin;
                while let Ok(job) = writer_rx.recv() {
                    let result = stdin.write_all(&job.frame).and_then(|()| stdin.flush());
                    let _ = job.ack.send(result);
                }
            });
        let (reader_tx, reader_rx) = mpsc::channel::<io::Result<Option<Response>>>();
        let _ = std::thread::Builder::new()
            .name("sidenote-asr-reader".into())
            .spawn(move || {
                let mut stdout = stdout;
                loop {
                    match protocol::read_header::<Response>(&mut stdout) {
                        Ok(Some(response)) => {
                            if reader_tx.send(Ok(Some(response))).is_err() {
                                break;
                            }
                        }
                        Ok(None) => {
                            let _ = reader_tx.send(Ok(None));
                            break;
                        }
                        Err(error) => {
                            let _ = reader_tx.send(Err(error));
                            break;
                        }
                    }
                }
            });
        self.child = Some(child);
        self.writer = Some(writer_tx);
        self.reader = Some(reader_rx);
        self.stderr_tail = Some(stderr_receiver);
        let handshake_deadline = deadline_after(HANDSHAKE_TIMEOUT);
        self.write_request(
            &Request::Hello {
                version: protocol::PROTOCOL_VERSION,
            },
            handshake_deadline,
        )?;
        let ready_backends = match self.read_response(handshake_deadline)? {
            Response::Ready { version, backends } => {
                if version != protocol::PROTOCOL_VERSION {
                    self.kill();
                    return Err(TranscribeError::Engine(format!(
                        "ASR worker protocol version {version}, expected {}",
                        protocol::PROTOCOL_VERSION
                    )));
                }
                backends
            }
            Response::Error { kind, message, .. } => {
                let error = map_worker_error(kind, message, None);
                self.kill();
                return Err(error);
            }
            _ => {
                self.kill();
                return Err(protocol_mismatch());
            }
        };
        let load_deadline = deadline_after(LOAD_TIMEOUT);
        self.write_request(
            &Request::Load {
                model_path: self.model.to_string_lossy().into_owned(),
                kind: self.kind,
                vocabulary: self.vocabulary.clone(),
                gpu: self.gpu,
            },
            load_deadline,
        )?;
        match self.read_response(load_deadline)? {
            Response::Loaded { backend, .. } => {
                self.backends = ready_backends;
                self.engine_id = format!("sidenote-asr:{}:{backend}", kind_name(self.kind));
                Ok(())
            }
            Response::Error { kind, message, .. } => {
                let error = map_worker_error(kind, message, None);
                self.kill();
                Err(error)
            }
            _ => {
                self.kill();
                Err(protocol_mismatch())
            }
        }
    }

    fn write_request(
        &mut self,
        request: &Request,
        deadline: Instant,
    ) -> Result<(), TranscribeError> {
        self.write_frame(request, &[], deadline)
    }

    fn write_audio(
        &mut self,
        request: &Request,
        samples: &[f32],
        deadline: Instant,
    ) -> Result<(), TranscribeError> {
        self.write_frame(request, samples, deadline)
    }

    fn write_frame(
        &mut self,
        request: &Request,
        samples: &[f32],
        deadline: Instant,
    ) -> Result<(), TranscribeError> {
        let mut frame = Vec::new();
        protocol::write_frame(&mut frame, request, samples)
            .map_err(|error| TranscribeError::Engine(format!("ASR worker frame: {error}")))?;
        let Some(writer) = self.writer.clone() else {
            return Err(TranscribeError::WorkerExited);
        };
        let (ack_tx, ack_rx) = mpsc::channel();
        if writer.send(WriterJob { frame, ack: ack_tx }).is_err() {
            self.kill();
            return Err(TranscribeError::WorkerExited);
        }
        match wait_for(&ack_rx, deadline, || self.cancel.load(Ordering::Acquire)) {
            Some(Ok(())) => Ok(()),
            Some(Err(_)) | None => {
                self.kill();
                Err(TranscribeError::WorkerExited)
            }
        }
    }

    fn read_response(&mut self, deadline: Instant) -> Result<Response, TranscribeError> {
        let Some(reader) = self.reader.as_ref() else {
            return Err(TranscribeError::WorkerExited);
        };
        match wait_for(reader, deadline, || self.cancel.load(Ordering::Acquire)) {
            Some(Ok(Some(response))) => Ok(response),
            Some(Ok(None)) | None => {
                self.kill();
                Err(TranscribeError::WorkerExited)
            }
            Some(Err(error)) if error.kind() == io::ErrorKind::UnexpectedEof => {
                self.kill();
                Err(TranscribeError::WorkerExited)
            }
            Some(Err(error)) => {
                self.kill();
                Err(TranscribeError::Engine(format!(
                    "ASR worker frame: {error}"
                )))
            }
        }
    }

    /// Takes the finished worker's bounded stderr tail, when its reader had one.
    fn take_stderr_tail(&mut self) -> Option<String> {
        let receiver = self.stderr_tail.take()?;
        let bytes = receiver.recv_timeout(STDERR_TAIL_TIMEOUT).ok()?;
        let text = String::from_utf8_lossy(&bytes).trim().to_owned();
        (!text.is_empty()).then_some(text)
    }

    fn kill(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.writer.take();
        self.reader.take();
    }
}

impl Drop for WorkerTranscriber {
    fn drop(&mut self) {
        self.kill();
    }
}

impl Transcriber for WorkerTranscriber {
    fn id(&self) -> &str {
        &self.engine_id
    }

    fn supports(&self, language: &str) -> bool {
        match self.kind {
            ModelKind::SileroVad => false,
            ModelKind::Parakeet | ModelKind::Whisper | ModelKind::Other => {
                !language.trim().is_empty()
            }
        }
    }

    /// Silence never reaches the worker: it costs a full model run and can come
    /// back as invented words.
    fn transcribe(
        &mut self,
        chunk: &Chunk<'_>,
        hint: &LanguageHint,
    ) -> Result<Transcript, TranscribeError> {
        validate_audio(chunk.samples, chunk.sample_rate)?;
        if crate::chunk_level::silent(chunk.samples) {
            return Ok(Transcript::default());
        }
        match self.transcribe_once(chunk, hint) {
            Err(TranscribeError::WorkerExited) => {
                self.start_worker()?;
                self.transcribe_once(chunk, hint)
            }
            result => result,
        }
    }
}

/// The worker model kind as a short lowercase label for engine identity strings.
fn kind_name(kind: ModelKind) -> &'static str {
    match kind {
        ModelKind::Parakeet => "parakeet",
        ModelKind::Whisper => "whisper",
        ModelKind::SileroVad => "silero-vad",
        ModelKind::Other => "other",
    }
}

fn protocol_mismatch() -> TranscribeError {
    TranscribeError::Engine("ASR worker sent an unexpected response".to_owned())
}

/// Rejects audio the worker cannot accept, before any bytes reach its stdin.
fn validate_audio(samples: &[f32], sample_rate: u32) -> Result<(), TranscribeError> {
    if sample_rate != ASR_SAMPLE_RATE {
        return Err(TranscribeError::InvalidAudio(format!(
            "expected {ASR_SAMPLE_RATE} Hz audio, got {sample_rate} Hz"
        )));
    }
    if samples.len() as u64 > u64::from(protocol::MAX_SAMPLES) {
        return Err(TranscribeError::InvalidAudio(
            "audio chunk exceeds the worker limit".to_owned(),
        ));
    }
    if samples.iter().any(|sample| !sample.is_finite()) {
        return Err(TranscribeError::InvalidAudio(
            "audio contains a non-finite sample".to_owned(),
        ));
    }
    Ok(())
}

fn sample_count(len: usize) -> Result<u32, TranscribeError> {
    u32::try_from(len)
        .map_err(|_| TranscribeError::InvalidAudio("audio chunk is too large".to_owned()))
}

/// Builds a [`Transcript`] from a worker response, keeping its `salvaged`
/// mark so the session's manifest warning fires for salvaged partials.
fn transcript_from_wire(
    start_ms: u64,
    text: String,
    words: Vec<protocol::WireWord>,
    confidence: Option<f32>,
    language: Option<String>,
    salvaged: bool,
) -> Transcript {
    Transcript {
        text,
        words: map_words(start_ms, &words),
        confidence,
        language,
        salvaged,
    }
}

/// Maps worker-relative word offsets onto the meeting timeline.
fn map_words(start_ms: u64, words: &[protocol::WireWord]) -> Vec<Word> {
    words
        .iter()
        .map(|word| {
            let start = start_ms.saturating_add(word.start_ms);
            let end = start_ms.saturating_add(word.end_ms).max(start);
            Word {
                text: word.text.clone(),
                start_ms: start,
                end_ms: end,
            }
        })
        .collect()
}

fn map_worker_error(kind: ErrorKind, message: String, language: Option<&str>) -> TranscribeError {
    match kind {
        ErrorKind::Version | ErrorKind::Protocol => {
            TranscribeError::Engine(format!("ASR worker protocol: {message}"))
        }
        ErrorKind::Model => TranscribeError::ModelUnavailable(message),
        ErrorKind::NotLoaded => {
            TranscribeError::Engine(format!("ASR worker model not loaded: {message}"))
        }
        ErrorKind::Language => TranscribeError::UnsupportedLanguage(
            language.map_or(message.clone(), |tag| format!("{tag}: {message}")),
        ),
        ErrorKind::Engine => TranscribeError::Engine(message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Source;

    fn test_worker(kind: ModelKind) -> WorkerTranscriber {
        WorkerTranscriber {
            exe: PathBuf::from("sidenote-asr"),
            model: PathBuf::from("model.gguf"),
            kind,
            vocabulary: Vec::new(),
            detector: None,
            detector_attempted: false,
            allowed_languages: Vec::new(),
            gpu: true,
            child: None,
            writer: None,
            reader: None,
            stderr_tail: None,
            next_id: 1,
            engine_id: format!("sidenote-asr:{}", kind_name(kind)),
            backends: Vec::new(),
            cancel: Arc::default(),
        }
    }

    #[test]
    fn support_follows_model_kind() {
        assert!(test_worker(ModelKind::Parakeet).supports("en"));
        assert!(test_worker(ModelKind::Whisper).supports("hi"));
        assert!(!test_worker(ModelKind::SileroVad).supports("en"));
        assert!(!test_worker(ModelKind::Parakeet).supports(""));
    }

    #[test]
    fn words_land_on_chunk_timeline() {
        let wire = vec![
            protocol::WireWord {
                text: "hello".to_owned(),
                start_ms: 120,
                end_ms: 480,
            },
            protocol::WireWord {
                text: "world".to_owned(),
                start_ms: 500,
                end_ms: 900,
            },
        ];
        let words = map_words(60_000, &wire);
        assert_eq!(words.len(), 2);
        assert_eq!(words[0].start_ms, 60_120);
        assert_eq!(words[0].end_ms, 60_480);
        assert_eq!(words[1].text, "world");
        assert_eq!(words[1].start_ms, 60_500);
    }

    #[test]
    fn detector_load_failure_leaves_asr_available_without_repeated_loads() {
        let mut worker = test_worker(ModelKind::Whisper).with_detector(Some("vad.gguf".into()));
        let (writer, requests) = mpsc::channel::<WriterJob>();
        let (responses, reader) = mpsc::channel();
        worker.writer = Some(writer);
        worker.reader = Some(reader);
        let peer = std::thread::spawn(move || {
            let job = requests.recv().unwrap();
            let request = protocol::read_header::<Request>(&job.frame[..]).unwrap();
            assert!(matches!(
                request,
                Some(Request::Load {
                    kind: ModelKind::SileroVad,
                    ..
                })
            ));
            job.ack.send(Ok(())).unwrap();
            responses
                .send(Ok(Some(Response::Error {
                    id: None,
                    kind: ErrorKind::Model,
                    message: "missing".into(),
                })))
                .unwrap();
        });
        worker.load_detector().unwrap();
        peer.join().unwrap();
        worker.load_detector().unwrap();
        assert_eq!(worker.kind, ModelKind::Whisper);
    }

    #[test]
    fn invalid_audio_is_refused_before_spawn() {
        let mut worker = test_worker(ModelKind::Parakeet);
        let chunk = Chunk {
            samples: &[0.0, 0.5],
            sample_rate: 44_100,
            start_ms: 0,
            source: Source::Microphone,
        };
        let result = worker.transcribe(&chunk, &LanguageHint::default());
        assert!(matches!(result, Err(TranscribeError::InvalidAudio(_))));
    }

    /// One frame at -54 dBFS, as quiet as a whisper, still needs the worker.
    #[test]
    fn silence_is_an_empty_transcript_without_a_worker() {
        let mut worker = test_worker(ModelKind::Parakeet);
        worker.exe = PathBuf::from("no-such-worker");
        let mut transcribe = |samples: &[f32]| {
            worker.transcribe(
                &Chunk {
                    samples,
                    sample_rate: crate::ASR_SAMPLE_RATE,
                    start_ms: 0,
                    source: Source::System,
                },
                &LanguageHint::default(),
            )
        };
        let mut samples = vec![0.0_f32; 16_000];
        assert_eq!(transcribe(&samples).unwrap(), Transcript::default());
        samples[..320].fill(0.002);
        assert!(transcribe(&samples).is_err());
    }

    #[test]
    fn worker_errors_map_to_transcribe_errors() {
        assert!(matches!(
            map_worker_error(ErrorKind::Model, "missing".to_owned(), None),
            TranscribeError::ModelUnavailable(_)
        ));
        assert!(matches!(
            map_worker_error(ErrorKind::Language, "nope".to_owned(), Some("hi")),
            TranscribeError::UnsupportedLanguage(_)
        ));
        assert!(matches!(
            map_worker_error(ErrorKind::Engine, "boom".to_owned(), None),
            TranscribeError::Engine(_)
        ));
    }

    #[test]
    fn stderr_tail_reading_keeps_only_the_end() {
        let mut input = vec![b'a'; 10];
        input.extend_from_slice(b"tail");
        assert_eq!(read_bounded_tail(input.as_slice(), 4), b"tail");
    }

    #[test]
    fn stderr_tail_is_appended_to_startup_errors() {
        let error = error_with_stderr_tail(
            TranscribeError::Engine("load failed".to_owned()),
            Some("model stderr".to_owned()),
        );
        assert_eq!(
            error.to_string(),
            "engine: load failed; ASR worker stderr tail: model stderr"
        );
        assert!(matches!(
            error_with_stderr_tail(TranscribeError::WorkerExited, Some("crash".to_owned())),
            TranscribeError::Engine(_)
        ));
        assert!(matches!(
            error_with_stderr_tail(TranscribeError::WorkerExited, None),
            TranscribeError::WorkerExited
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_worker_that_exits_during_startup_reports_its_bounded_stderr_tail() {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().unwrap();
        let model = root.path().join("model.gguf");
        std::fs::write(&model, []).unwrap();
        let stderr_payload = root.path().join("stderr-payload");
        let mut payload = vec![b'x'; WORKER_STDERR_TAIL_BYTES + 100];
        payload.extend_from_slice(b"tail-marker");
        std::fs::write(&stderr_payload, payload).unwrap();
        let worker = root.path().join("fake-worker");
        let mut hello = Vec::new();
        protocol::write_frame(
            &mut hello,
            &Request::Hello {
                version: protocol::PROTOCOL_VERSION,
            },
            &[],
        )
        .unwrap();
        let script = format!(
            "#!/bin/sh\nhead -c {} >/dev/null 2>/dev/null\ncat '{}' >&2\nexit 42\n",
            hello.len(),
            stderr_payload.display()
        );
        std::fs::write(&worker, script).unwrap();
        let mut permissions = worker.metadata().unwrap().permissions();
        permissions.set_mode(0o700);
        std::fs::set_permissions(&worker, permissions).unwrap();

        let error = match WorkerTranscriber::spawn(&worker, &model, ModelKind::Whisper, Vec::new())
        {
            Err(error) => error,
            Ok(_) => panic!("fake worker unexpectedly loaded"),
        };
        let message = error.to_string();
        assert!(message.contains("ASR worker stderr tail:"), "{message}");
        assert!(message.contains("tail-marker"), "{message}");
        let tail = message.rsplit("ASR worker stderr tail: ").next().unwrap();
        assert!(tail.len() <= WORKER_STDERR_TAIL_BYTES, "{}", tail.len());
    }

    #[test]
    fn deadlines_have_a_floor_and_grow_with_the_chunk() {
        assert_eq!(HANDSHAKE_TIMEOUT, Duration::from_secs(30));
        assert_eq!(LOAD_TIMEOUT, Duration::from_secs(120));
        assert_eq!(transcribe_timeout(0), Duration::from_secs(60));
        assert_eq!(transcribe_timeout(16_000), Duration::from_secs(66));
        assert_eq!(
            transcribe_timeout(16_000 * 30),
            Duration::from_secs(60 + 180)
        );
        assert!(transcribe_timeout(16_000 * 120) > transcribe_timeout(16_000 * 30));
        assert_eq!(detect_timeout(0), Duration::from_secs(30));
        assert_eq!(detect_timeout(16_000 * 30), Duration::from_secs(30 + 60));
    }

    #[test]
    fn a_shared_deadline_leaves_only_the_remaining_time() {
        assert_eq!(remaining_until(Instant::now()), Duration::ZERO);
        let deadline = deadline_after(Duration::from_secs(30));
        let remaining = remaining_until(deadline);
        assert!(remaining > Duration::ZERO && remaining <= Duration::from_secs(30));
        assert_eq!(
            remaining_until(deadline_after(Duration::ZERO)),
            Duration::ZERO
        );
    }

    #[test]
    fn a_salvaged_wire_response_maps_to_a_salvaged_transcript() {
        let transcript =
            transcript_from_wire(1_000, "partial".to_owned(), Vec::new(), None, None, true);
        assert!(transcript.salvaged);
        assert!(
            !transcript_from_wire(0, "clean".to_owned(), Vec::new(), None, None, false).salvaged
        );
    }

    #[test]
    fn request_ids_never_wrap_to_zero() {
        let mut worker = test_worker(ModelKind::Other);
        worker.next_id = u64::MAX;
        assert_eq!(worker.take_id(), u64::MAX);
        assert_eq!(worker.take_id(), 1);
    }

    #[test]
    fn allowed_languages_default_empty_and_can_be_set() {
        assert!(test_worker(ModelKind::Whisper).allowed_languages.is_empty());
        let worker =
            test_worker(ModelKind::Whisper).with_allowed_languages(vec!["en".into(), "hi".into()]);
        assert_eq!(worker.allowed_languages, vec!["en", "hi"]);
    }
}
