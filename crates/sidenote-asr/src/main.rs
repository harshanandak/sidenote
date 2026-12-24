//! `sidenote-asr`: reads `sidenote_recorder::protocol` frames on stdin and answers on
//! stdout. One process serves one app; it exits at end of input or on `Shutdown`.
//!
//! The model engine (`engine.rs`) is adapted from Hex
//! `src/transcription/gguf_session.rs` and `local_transcriber.rs`, and the
//! speech detector (`vad.rs`) from Hex `src/transcription/speech_detector.rs`
//! (MIT); see ADR 0011. A model loads once per role per process: a repeated
//! `Load` naming the loaded model is answered from the cache, and a `Load`
//! naming another replaces it only after the new model loads successfully.
//!
//! Started with [`SPEAKERS_ARG`](sidenote_recorder::protocol::SPEAKERS_ARG) it
//! instead answers one speaker request and exits (`speakers.rs`).

mod engine;
mod speakers;
mod vad;
#[cfg(all(target_os = "windows", target_arch = "x86_64", feature = "vulkan"))]
mod vulkan;

use sidenote_recorder::ASR_SAMPLE_RATE;
use sidenote_recorder::protocol::{
    ErrorKind, ModelKind, PROTOCOL_VERSION, Request, Response, WireWord, WorkerMode, read_header,
    read_samples, write_frame,
};
use std::io::{self, BufReader, BufWriter, Write};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use engine::{AsrEngine, TranscribeFailure};
use vad::SpeechDetector;

/// The models loaded in this process: at most one ASR model and the detector.
#[derive(Default)]
struct Worker {
    asr: Option<AsrEngine>,
    vad: Option<SpeechDetector>,
}

/// Replaces non-finite samples with silence and clamps the rest to the range
/// the engine accepts, so bad audio can never panic or poison a run.
fn sanitize(samples: &mut [f32]) {
    for sample in samples.iter_mut() {
        *sample = if sample.is_finite() {
            sample.clamp(-1.0, 1.0)
        } else {
            0.0
        };
    }
}

fn error(id: Option<u64>, kind: ErrorKind, message: String) -> Response {
    Response::Error { id, kind, message }
}

/// Maps a transcribe.cpp run failure to its protocol error kind.
fn engine_error_kind(kind: transcribe_cpp::ErrorKind) -> ErrorKind {
    match kind {
        transcribe_cpp::ErrorKind::Unsupported => ErrorKind::Language,
        transcribe_cpp::ErrorKind::InvalidArgument => ErrorKind::Protocol,
        _ => ErrorKind::Engine,
    }
}

impl Worker {
    fn handle_load(
        &mut self,
        model_path: String,
        kind: ModelKind,
        vocabulary: Vec<String>,
        gpu: bool,
    ) -> Response {
        if model_path.trim().is_empty() {
            return error(None, ErrorKind::Model, "model path is empty".to_string());
        }
        if kind == ModelKind::SileroVad {
            if self
                .vad
                .as_ref()
                .is_some_and(|vad| vad.matches_path(&model_path))
            {
                return Response::Loaded {
                    kind,
                    backend: "cpu".to_string(),
                };
            }
            return match SpeechDetector::load(&model_path) {
                Ok(detector) => {
                    self.vad = Some(detector);
                    Response::Loaded {
                        kind,
                        backend: "cpu".to_string(),
                    }
                }
                Err(load_error) => error(None, ErrorKind::Model, load_error.to_string()),
            };
        }
        if let Some(asr) = self.asr.as_mut()
            && asr.matches(kind, &model_path, &vocabulary, gpu)
        {
            asr.prewarm();
            let backend = asr.backend_label().to_string();
            return Response::Loaded { kind, backend };
        }
        match AsrEngine::load(kind, &model_path, vocabulary, gpu) {
            Ok(loaded) => {
                let backend = loaded.backend_label().to_string();
                self.asr = Some(loaded);
                Response::Loaded { kind, backend }
            }
            Err(load_error) => error(None, ErrorKind::Model, load_error.to_string()),
        }
    }

    fn handle_transcribe(
        &mut self,
        id: u64,
        sample_rate: u32,
        samples: &[f32],
        language: Option<String>,
        allowed_languages: Vec<String>,
    ) -> Response {
        if sample_rate != ASR_SAMPLE_RATE {
            return error(
                Some(id),
                ErrorKind::Protocol,
                format!("expected {ASR_SAMPLE_RATE} Hz audio, got {sample_rate} Hz"),
            );
        }
        if self.asr.is_none() {
            return error(Some(id), ErrorKind::NotLoaded, "no model loaded".into());
        }
        if samples.is_empty() {
            return Response::Transcript {
                id,
                text: String::new(),
                words: Vec::new(),
                confidence: None,
                language,
                salvaged: false,
            };
        }
        let vad = self.vad.as_mut();
        let result = match self.asr.as_mut() {
            Some(asr) => asr.transcribe(samples, language.as_deref(), &allowed_languages, vad),
            None => {
                return error(Some(id), ErrorKind::NotLoaded, "no model loaded".into());
            }
        };
        match result {
            Ok(transcript) if transcript.salvaged => {
                eprintln!(
                    "sidenote-asr: request {id} returned a salvaged partial transcript; \
                     it is incomplete by contract"
                );
                Response::Transcript {
                    id,
                    text: transcript.text,
                    words: transcript
                        .words
                        .into_iter()
                        .map(|word| WireWord {
                            text: word.text,
                            start_ms: word.start_ms,
                            end_ms: word.end_ms,
                        })
                        .collect(),
                    confidence: transcript.confidence,
                    language: transcript.language.or(language),
                    salvaged: true,
                }
            }
            Ok(transcript) => Response::Transcript {
                id,
                text: transcript.text,
                words: transcript
                    .words
                    .into_iter()
                    .map(|word| WireWord {
                        text: word.text,
                        start_ms: word.start_ms,
                        end_ms: word.end_ms,
                    })
                    .collect(),
                confidence: transcript.confidence,
                language: transcript.language.or(language),
                salvaged: false,
            },
            Err(TranscribeFailure::Language(message)) => {
                error(Some(id), ErrorKind::Language, message)
            }
            Err(TranscribeFailure::Engine(engine_error)) => {
                let kind = engine_error_kind(engine_error.kind());
                error(Some(id), kind, engine_error.to_string())
            }
        }
    }

    fn handle_detect(&mut self, id: u64, sample_rate: u32, samples: &[f32]) -> Response {
        if sample_rate != ASR_SAMPLE_RATE {
            return error(
                Some(id),
                ErrorKind::Protocol,
                format!("expected {ASR_SAMPLE_RATE} Hz audio, got {sample_rate} Hz"),
            );
        }
        match self.vad.as_mut() {
            Some(detector) => match detector.detect(samples) {
                Ok(spans) => Response::Speech { id, spans },
                Err(detect_error) => {
                    let kind = engine_error_kind(detect_error.kind());
                    error(Some(id), kind, detect_error.to_string())
                }
            },
            None => error(
                Some(id),
                ErrorKind::NotLoaded,
                "no speech detector loaded".into(),
            ),
        }
    }

    /// Answers one request; `None` means `Shutdown`, ending the process.
    fn handle(&mut self, request: Request, mut audio: Vec<f32>) -> Option<Response> {
        sanitize(&mut audio);
        let response = match request {
            Request::Hello { version } if version == PROTOCOL_VERSION => Response::Ready {
                version: PROTOCOL_VERSION,
                backends: engine::available_backends(),
            },
            Request::Hello { version } => error(
                None,
                ErrorKind::Version,
                format!("worker speaks {PROTOCOL_VERSION}, app sent {version}"),
            ),
            Request::Shutdown => return None,
            Request::Load {
                model_path,
                kind,
                vocabulary,
                gpu,
            } => self.handle_load(model_path, kind, vocabulary, gpu),
            Request::Transcribe {
                id,
                sample_rate,
                language,
                allowed_languages,
                ..
            } => self.handle_transcribe(id, sample_rate, &audio, language, allowed_languages),
            Request::Detect {
                id, sample_rate, ..
            } => self.handle_detect(id, sample_rate, &audio),
        };
        Some(response)
    }

    fn discrete_gpu_keepwarm_wait(&self, now: Instant) -> Option<Duration> {
        self.asr
            .as_ref()
            .and_then(|asr| asr.discrete_gpu_keepwarm_wait(now))
    }

    fn keep_discrete_gpu_warm(&mut self, now: Instant) {
        if let Some(asr) = self.asr.as_mut() {
            asr.keep_discrete_gpu_warm(now);
        }
    }

    fn prepare_next_run(&mut self) {
        if let Some(asr) = self.asr.as_mut() {
            asr.prepare_next_run();
        }
    }
}

enum Incoming {
    Frame(Request, Vec<f32>),
    Eof,
    IoError(io::Error),
}

fn spawn_stdin_reader() -> io::Result<Receiver<Incoming>> {
    let (tx, rx) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("sidenote-asr-stdin".into())
        .spawn(move || {
            let mut input = BufReader::new(io::stdin().lock());
            loop {
                match read_header::<Request>(&mut input) {
                    Ok(Some(request)) => {
                        match read_samples(&mut input, request.payload_samples()) {
                            Ok(audio) => {
                                if tx.send(Incoming::Frame(request, audio)).is_err() {
                                    break;
                                }
                            }
                            Err(error) => {
                                let _ = tx.send(Incoming::IoError(error));
                                break;
                            }
                        }
                    }
                    Ok(None) => {
                        let _ = tx.send(Incoming::Eof);
                        break;
                    }
                    Err(error) => {
                        let _ = tx.send(Incoming::IoError(error));
                        break;
                    }
                }
            }
        })?;
    Ok(rx)
}

fn run_loop<W>(
    rx: &Receiver<Incoming>,
    output: &mut impl Write,
    worker: &mut W,
    mut keepwarm_wait: impl FnMut(&W, Instant) -> Option<Duration>,
    mut on_keepwarm: impl FnMut(&mut W, Instant),
    mut handle: impl FnMut(&mut W, Request, Vec<f32>) -> Option<Response>,
    mut after_response: impl FnMut(&mut W),
) -> io::Result<()> {
    loop {
        let now = Instant::now();
        let next = match keepwarm_wait(worker, now) {
            Some(wait) if wait.is_zero() => {
                on_keepwarm(worker, now);
                continue;
            }
            Some(wait) => match rx.recv_timeout(wait) {
                Ok(message) => message,
                Err(RecvTimeoutError::Timeout) => {
                    on_keepwarm(worker, Instant::now());
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => break,
            },
            None => match rx.recv() {
                Ok(message) => message,
                Err(_) => break,
            },
        };
        match next {
            Incoming::Frame(request, audio) => {
                let Some(response) = handle(worker, request, audio) else {
                    break;
                };
                write_frame(&mut *output, &response, &[])?;
                after_response(worker);
            }
            Incoming::Eof => break,
            Incoming::IoError(error) => return Err(error),
        }
    }
    Ok(())
}

fn avx2_missing_message() -> &'static str {
    "this CPU lacks AVX2, required by the built-in speech engine"
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
fn cpu_supports_required_isa() -> bool {
    std::arch::is_x86_feature_detected!("avx2")
}

#[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
fn cpu_supports_required_isa() -> bool {
    true
}

fn main() -> io::Result<()> {
    match WorkerMode::from_args(std::env::args_os().skip(1)) {
        Some(WorkerMode::Speech) => serve_speech(),
        Some(WorkerMode::Speakers) => speakers::serve(),
        None => {
            eprintln!("sidenote-asr: unknown arguments");
            std::process::exit(2);
        }
    }
}

fn serve_speech() -> io::Result<()> {
    let mut output = BufWriter::new(io::stdout().lock());
    if !cpu_supports_required_isa() {
        let message = avx2_missing_message().to_string();
        eprintln!("sidenote-asr: {message}");
        write_frame(&mut output, &error(None, ErrorKind::Engine, message), &[])?;
        std::process::exit(1);
    }
    let rx = spawn_stdin_reader()?;
    let mut worker = Worker::default();
    run_loop(
        &rx,
        &mut output,
        &mut worker,
        Worker::discrete_gpu_keepwarm_wait,
        Worker::keep_discrete_gpu_warm,
        Worker::handle,
        Worker::prepare_next_run,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn avx2_missing_message_is_clear() {
        assert_eq!(
            avx2_missing_message(),
            "this CPU lacks AVX2, required by the built-in speech engine"
        );
    }

    #[test]
    fn sanitize_replaces_non_finite_and_clamps() {
        let mut samples = vec![f32::NAN, f32::INFINITY, 2.0, -2.0, 0.25];
        sanitize(&mut samples);
        assert_eq!(samples, [0.0, 0.0, 1.0, -1.0, 0.25]);
    }

    #[test]
    fn hello_answers_ready_and_a_wrong_version_is_an_error() {
        let mut worker = Worker::default();
        let ready = worker
            .handle(
                Request::Hello {
                    version: PROTOCOL_VERSION,
                },
                Vec::new(),
            )
            .unwrap();
        match ready {
            Response::Ready { version, backends } => {
                assert_eq!(version, PROTOCOL_VERSION);
                assert!(backends.iter().any(|backend| backend == "cpu"));
                assert!(
                    backends
                        .iter()
                        .all(|backend| backend == "cpu" || backend == "vulkan"),
                    "unexpected backend reported: {backends:?}"
                );
            }
            other => panic!("expected Ready, got {other:?}"),
        }
        let refused = worker.handle(Request::Hello { version: 999 }, Vec::new());
        assert!(matches!(
            refused,
            Some(Response::Error {
                kind: ErrorKind::Version,
                ..
            })
        ));
    }

    #[test]
    fn transcribe_and_detect_without_a_model_are_not_loaded() {
        let mut worker = Worker::default();
        let audio = vec![0.0; 1_600];
        let transcribed = worker.handle(
            Request::Transcribe {
                id: 3,
                sample_rate: ASR_SAMPLE_RATE,
                samples: audio.len() as u32,
                language: None,
                allowed_languages: Vec::new(),
            },
            audio.clone(),
        );
        assert!(matches!(
            transcribed,
            Some(Response::Error {
                id: Some(3),
                kind: ErrorKind::NotLoaded,
                ..
            })
        ));
        let detected = worker.handle(
            Request::Detect {
                id: 4,
                sample_rate: ASR_SAMPLE_RATE,
                samples: audio.len() as u32,
            },
            audio,
        );
        assert!(matches!(
            detected,
            Some(Response::Error {
                id: Some(4),
                kind: ErrorKind::NotLoaded,
                ..
            })
        ));
    }

    #[test]
    fn a_wrong_sample_rate_is_a_protocol_error_and_an_empty_load_is_a_model_error() {
        let mut worker = Worker::default();
        let transcribed = worker.handle(
            Request::Transcribe {
                id: 5,
                sample_rate: 48_000,
                samples: 3,
                language: None,
                allowed_languages: Vec::new(),
            },
            vec![0.0; 3],
        );
        assert!(matches!(
            transcribed,
            Some(Response::Error {
                id: Some(5),
                kind: ErrorKind::Protocol,
                ..
            })
        ));
        let loaded = worker.handle(
            Request::Load {
                model_path: String::new(),
                kind: ModelKind::Parakeet,
                vocabulary: Vec::new(),
                gpu: false,
            },
            Vec::new(),
        );
        assert!(matches!(
            loaded,
            Some(Response::Error {
                kind: ErrorKind::Model,
                ..
            })
        ));
        assert!(worker.handle(Request::Shutdown, Vec::new()).is_none());
    }

    #[test]
    fn requests_round_trip_through_the_wire_helpers() {
        let request = Request::Transcribe {
            id: 7,
            sample_rate: ASR_SAMPLE_RATE,
            samples: 3,
            language: Some("hi".into()),
            allowed_languages: Vec::new(),
        };
        let mut wire = Vec::new();
        write_frame(&mut wire, &request, &[0.5, -0.25, 0.0]).unwrap();
        let mut input = wire.as_slice();
        let header: Request = read_header(&mut input).unwrap().unwrap();
        assert_eq!(header, request);
        let samples = read_samples(&mut input, header.payload_samples()).unwrap();
        let mut worker = Worker::default();
        let response = worker.handle(header, samples).unwrap();
        assert!(matches!(
            response,
            Response::Error {
                id: Some(7),
                kind: ErrorKind::NotLoaded,
                ..
            }
        ));
    }

    #[test]
    fn idle_loop_warms_a_discrete_gpu_worker_between_requests() {
        let (tx, rx) = mpsc::sync_channel(1);
        let (warmed_tx, warmed_rx) = mpsc::sync_channel(1);
        let sender = std::thread::spawn(move || {
            warmed_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("expected idle keep-warm callback before Hello");
            tx.send(Incoming::Frame(
                Request::Hello {
                    version: PROTOCOL_VERSION,
                },
                Vec::new(),
            ))
            .unwrap();
            tx.send(Incoming::Frame(Request::Shutdown, Vec::new()))
                .unwrap();
        });
        let mut wire = Vec::new();
        let mut warmups = 0usize;
        let mut worker = Worker::default();
        run_loop(
            &rx,
            &mut wire,
            &mut worker,
            |_, _| Some(Duration::from_millis(15)),
            |_, _| {
                warmups += 1;
                let _ = warmed_tx.try_send(());
            },
            Worker::handle,
            Worker::prepare_next_run,
        )
        .unwrap();
        sender.join().unwrap();
        assert!(warmups >= 1, "expected idle keep-warm before Hello");
        let mut cursor = wire.as_slice();
        let response: Response = read_header(&mut cursor).unwrap().unwrap();
        assert!(matches!(response, Response::Ready { .. }));
    }

    #[test]
    fn idle_loop_services_due_keepwarm_even_when_frames_are_queued() {
        let (tx, rx) = mpsc::sync_channel(2);
        tx.send(Incoming::Frame(
            Request::Hello {
                version: PROTOCOL_VERSION,
            },
            Vec::new(),
        ))
        .unwrap();
        tx.send(Incoming::Eof).unwrap();
        let mut wire = Vec::new();
        let mut warmups = 0usize;
        let mut state = (Worker::default(), true);
        run_loop(
            &rx,
            &mut wire,
            &mut state,
            |(_, due), _| {
                if *due {
                    Some(Duration::ZERO)
                } else {
                    Some(Duration::from_secs(2))
                }
            },
            |(_, due), _| {
                *due = false;
                warmups += 1;
            },
            |(worker, _), request, audio| worker.handle(request, audio),
            |_| {},
        )
        .unwrap();
        assert_eq!(warmups, 1);
    }

    #[test]
    fn idle_loop_skips_keepwarm_when_no_discrete_gpu_is_loaded() {
        let (tx, rx) = mpsc::sync_channel(2);
        tx.send(Incoming::Frame(
            Request::Hello {
                version: PROTOCOL_VERSION,
            },
            Vec::new(),
        ))
        .unwrap();
        tx.send(Incoming::Eof).unwrap();
        let mut wire = Vec::new();
        let mut warmups = 0usize;
        let mut worker = Worker::default();
        run_loop(
            &rx,
            &mut wire,
            &mut worker,
            Worker::discrete_gpu_keepwarm_wait,
            |_, _| warmups += 1,
            Worker::handle,
            Worker::prepare_next_run,
        )
        .unwrap();
        assert_eq!(warmups, 0);
    }

    #[test]
    fn a_response_is_sent_before_the_next_run_is_prepared() {
        use std::{cell::RefCell, rc::Rc};

        #[derive(Clone, Default)]
        struct Wire(Rc<RefCell<(Vec<u8>, bool)>>);
        impl Write for Wire {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                let mut wire = self.0.borrow_mut();
                wire.0.extend_from_slice(bytes);
                wire.1 = false;
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                self.0.borrow_mut().1 = true;
                Ok(())
            }
        }

        let (tx, rx) = mpsc::sync_channel(2);
        tx.send(Incoming::Frame(
            Request::Hello {
                version: PROTOCOL_VERSION,
            },
            Vec::new(),
        ))
        .unwrap();
        tx.send(Incoming::Eof).unwrap();
        let wire = Wire::default();
        let mut prepared = 0;
        run_loop(
            &rx,
            &mut wire.clone(),
            &mut Worker::default(),
            |_, _| None,
            |_, _| {},
            Worker::handle,
            |_| {
                prepared += 1;
                let wire = wire.0.borrow();
                assert!(wire.1, "the response must be flushed first");
                let response: Response = read_header(&mut wire.0.as_slice()).unwrap().unwrap();
                assert!(matches!(response, Response::Ready { .. }));
            },
        )
        .unwrap();
        assert_eq!(prepared, 1);
    }
}
