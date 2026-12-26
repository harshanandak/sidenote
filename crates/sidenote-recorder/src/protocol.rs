//! The wire protocol between the app and the `sidenote-asr` worker process.
//!
//! The worker runs transcribe.cpp out of process: it is built for
//! `x86_64-pc-windows-msvc` with a static CRT and a delay-loaded Vulkan loader (the
//! toolchain Hex ships with), while the app stays on `x86_64-pc-windows-gnu`. A GPU
//! driver fault or out-of-memory abort kills only the worker; the recorder keeps
//! writing WAV and the final pass retranscribes.
//!
//! Each frame on stdin or stdout is: a little-endian `u32` header length, that many
//! bytes of JSON ([`Request`] or [`Response`]), then, for requests that carry audio,
//! `samples * 4` bytes of little-endian `f32`.
//!
//! Frozen during Wave 1 (ADR 0011): changing this file needs the lead.

use crate::Source;
use serde::de::{Error as _, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use std::ffi::OsString;
use std::fmt;
use std::io::{self, Read, Write};
use std::marker::PhantomData;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Bumped on any incompatible change; the worker refuses other versions.
pub const PROTOCOL_VERSION: u32 = 1;

/// Largest JSON header either side accepts.
pub const MAX_HEADER_BYTES: u32 = 1024 * 1024;

/// Largest audio payload per request: 120 s of 16 kHz mono.
pub const MAX_SAMPLES: u32 = 120 * crate::ASR_SAMPLE_RATE;

/// The model families the worker loads.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelKind {
    /// NVIDIA Parakeet TDT (v2 English, v3 multilingual).
    Parakeet,
    /// Whisper, including large-v3-turbo and Hindi2Hinglish.
    Whisper,
    /// Silero VAD.
    SileroVad,
    /// Any other GGUF model transcribe.cpp recognises.
    Other,
}

/// App to worker.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    /// First frame; the worker answers [`Response::Ready`] or an error.
    Hello {
        /// The app's [`PROTOCOL_VERSION`].
        version: u32,
    },
    /// Loads a GGUF model, replacing any model of the same role.
    Load {
        /// Absolute path of the `.gguf` file.
        model_path: String,
        /// The model family.
        kind: ModelKind,
        /// Terms to bias decoding toward (Parakeet vocabulary rescoring).
        vocabulary: Vec<String>,
        /// Prefer the GPU (Vulkan); the worker falls back to CPU when it cannot.
        gpu: bool,
    },
    /// Transcribes the `samples` that follow the header.
    Transcribe {
        /// Echoed in the matching response.
        id: u64,
        /// Sample rate of the payload.
        sample_rate: u32,
        /// Number of `f32` samples that follow.
        samples: u32,
        /// Forced language as a BCP 47 tag, if any.
        language: Option<String>,
        /// Languages automatic detection may pick from as BCP 47 tags; empty means unrestricted.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        allowed_languages: Vec<String>,
    },
    /// Finds speech in the `samples` that follow the header (needs a loaded VAD).
    Detect {
        /// Echoed in the matching response.
        id: u64,
        /// Sample rate of the payload.
        sample_rate: u32,
        /// Number of `f32` samples that follow.
        samples: u32,
    },
    /// Ends the worker after in-flight work.
    Shutdown,
}

impl Request {
    /// How many `f32` samples follow this header on the wire.
    pub fn payload_samples(&self) -> u32 {
        match self {
            Self::Transcribe { samples, .. } | Self::Detect { samples, .. } => *samples,
            _ => 0,
        }
    }
}

/// One timed word as the worker reports it, relative to the chunk start.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct WireWord {
    /// The word text.
    pub text: String,
    /// Start from the chunk start, in milliseconds.
    pub start_ms: u64,
    /// End from the chunk start, in milliseconds.
    pub end_ms: u64,
}

/// Machine-readable failure classes.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    /// The app's protocol version is not this worker's.
    Version,
    /// A frame was malformed or over a limit.
    Protocol,
    /// The model file is missing, unreadable, or not a model transcribe.cpp loads.
    Model,
    /// A request needed a model that is not loaded.
    NotLoaded,
    /// The language is not supported by the loaded model.
    Language,
    /// transcribe.cpp failed.
    Engine,
}

/// Worker to app.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    /// Answer to [`Request::Hello`].
    Ready {
        /// The worker's [`PROTOCOL_VERSION`].
        version: u32,
        /// Compute backends available, such as `"vulkan"` and `"cpu"`.
        backends: Vec<String>,
    },
    /// A model finished loading.
    Loaded {
        /// The loaded model's family.
        kind: ModelKind,
        /// The backend it runs on.
        backend: String,
    },
    /// Answer to [`Request::Transcribe`].
    Transcript {
        /// The request's `id`.
        id: u64,
        /// The full text.
        text: String,
        /// Timed words, relative to the chunk start.
        words: Vec<WireWord>,
        /// Confidence in `0.0..=1.0`, if the model reports it.
        confidence: Option<f32>,
        /// Language transcribed in, as a BCP 47 tag.
        language: Option<String>,
        /// Whether `text` was salvaged from a decode the engine stopped
        /// early (a truncated chunk); callers must mark it as such (a
        /// manifest warning), never present it as a clean decode. Old
        /// workers omit the field; it then defaults to `false`.
        #[serde(default)]
        salvaged: bool,
    },
    /// Answer to [`Request::Detect`]: speech spans relative to the chunk start, in
    /// milliseconds, sorted and non-overlapping.
    Speech {
        /// The request's `id`.
        id: u64,
        /// `(start_ms, end_ms)` pairs.
        spans: Vec<(u64, u64)>,
    },
    /// A request failed; `id` is set when it answers a numbered request.
    Error {
        /// The failed request's `id`, if it had one.
        id: Option<u64>,
        /// The failure class.
        kind: ErrorKind,
        /// Detail for logs, never shown verbatim to users.
        message: String,
    },
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_owned())
}

/// Writes `value` as JSON of at most `max` bytes, after its length.
fn write_json(mut out: impl Write, value: &impl Serialize, max: u32) -> io::Result<()> {
    let json = serde_json::to_vec(value).map_err(io::Error::other)?;
    let len = u32::try_from(json.len())
        .ok()
        .filter(|len| *len <= max)
        .ok_or_else(|| invalid("frame header too large"))?;
    out.write_all(&len.to_le_bytes())?;
    out.write_all(&json)
}

/// Writes one frame. `samples` must be empty unless the header carries audio, and
/// then its length must match the header's sample count.
pub fn write_frame<T: Serialize>(
    mut out: impl Write,
    header: &T,
    samples: &[f32],
) -> io::Result<()> {
    write_json(&mut out, header, MAX_HEADER_BYTES)?;
    let mut bytes = Vec::with_capacity(samples.len() * 4);
    for sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    out.write_all(&bytes)?;
    out.flush()
}

/// Reads one frame's JSON header. Returns `None` at a clean end of stream.
pub fn read_header<T: for<'de> Deserialize<'de>>(mut input: impl Read) -> io::Result<Option<T>> {
    let mut len = [0; 4];
    match input.read_exact(&mut len) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let len = u32::from_le_bytes(len);
    if len > MAX_HEADER_BYTES {
        return Err(invalid("frame header too large"));
    }
    let mut json = vec![0; len as usize];
    input.read_exact(&mut json)?;
    serde_json::from_slice(&json)
        .map(Some)
        .map_err(|_| invalid("malformed frame header"))
}

/// Reads the `count` samples that follow a header.
pub fn read_samples(mut input: impl Read, count: u32) -> io::Result<Vec<f32>> {
    if count > MAX_SAMPLES {
        return Err(invalid("audio payload too large"));
    }
    let mut bytes = vec![0; count as usize * 4];
    input.read_exact(&mut bytes)?;
    Ok(bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect())
}

/// The one argument that starts the worker in its one-shot speaker mode: it reads
/// one speaker request, writes one [`SpeakerAnswer`] and exits, and never loads the
/// speech engine. Hold its standard input open and silent until the answer arrives:
/// closing it, or sending anything more, cancels the pass.
pub const SPEAKERS_ARG: &str = "--label-speakers";

/// Largest speaker request or answer, in bytes of JSON.
pub const MAX_SPEAKER_BYTES: u32 = 4 * 1024 * 1024;

/// Most turns in one speaker request.
pub const MAX_SPEAKER_TURNS: usize = 50_000;

/// Longest a speaker pass may run, whatever the request asks for.
pub const MAX_SPEAKER_PASS: Duration = Duration::from_secs(42);

/// Most voices an answer may number.
pub const MAX_VOICES: usize = 12;

/// What a `sidenote-asr` process was started to do.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WorkerMode {
    /// Answer [`Request`]s until the end of input.
    Speech,
    /// Answer one speaker request, then exit.
    Speakers,
}

impl WorkerMode {
    /// The mode for the arguments after the program name, or `None` when they are
    /// not ones this worker knows.
    pub fn from_args(args: impl IntoIterator<Item = OsString>) -> Option<Self> {
        let mut args = args.into_iter();
        match (args.next(), args.next()) {
            (None, _) => Some(Self::Speech),
            (Some(only), None) if only == SPEAKERS_ARG => Some(Self::Speakers),
            _ => None,
        }
    }
}

/// When one transcript entry was spoken, in milliseconds from the start of the
/// recording. Not `Debug`, so its times cannot reach a log.
#[derive(Clone, Copy, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SpeakerTurn {
    /// The track it was heard on.
    pub source: Source,
    /// When it starts.
    pub start_ms: u64,
    /// When it ends.
    pub end_ms: u64,
}

/// Asks which remote voice spoke each turn. Carries no words, names or titles, and
/// is not `Debug`, so its paths cannot reach a log.
#[derive(Clone, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SpeakerRequest {
    /// Absolute path of the speaker model.
    pub model_path: PathBuf,
    /// Absolute path of the recording of everyone else on the call.
    pub system_wav: PathBuf,
    /// How long the pass may run once the request is read; more than
    /// [`MAX_SPEAKER_PASS`] counts as that.
    pub limit_ms: u64,
    /// The turns in order of start time, at most [`MAX_SPEAKER_TURNS`].
    #[serde(deserialize_with = "one_per_turn")]
    pub turns: Vec<SpeakerTurn>,
}

impl SpeakerRequest {
    fn check(&self) -> io::Result<()> {
        if self.turns.len() > MAX_SPEAKER_TURNS {
            return Err(invalid("too many speaker turns"));
        }
        if self.turns.iter().any(|turn| turn.end_ms < turn.start_ms) {
            return Err(invalid("a speaker turn ends before it starts"));
        }
        if !self.turns.is_sorted_by_key(|turn| turn.start_ms) {
            return Err(invalid("speaker turns are out of order"));
        }
        Ok(())
    }

    fn limit(&self) -> Duration {
        Duration::from_millis(self.limit_ms).min(MAX_SPEAKER_PASS)
    }
}

/// Why a speaker pass has no result.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SpeakersNotRun {
    /// The request was malformed, cut off or over a limit.
    BadRequest,
    /// The speaker model is missing, damaged or not one the worker can run.
    Model,
    /// The recording is missing, damaged or in a format the worker refuses.
    Audio,
    /// The time limit passed first.
    Deadline,
    /// The app closed the worker's input or sent something more.
    Cancelled,
}

/// The one answer to a [`SpeakerRequest`]. Not `Debug`, like the request.
#[derive(Clone, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SpeakerAnswer {
    /// The pass ran: the number of the voice that spoke each turn, in the order of
    /// the turns, or `None` where it is unsure. All `None` means nobody could be
    /// told apart.
    Voices(#[serde(deserialize_with = "one_per_turn")] Vec<Option<usize>>),
    /// The pass did not run to its end.
    NotRun(SpeakersNotRun),
}

/// Reads a list, stopping at the first item past [`MAX_SPEAKER_TURNS`].
fn one_per_turn<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct Bounded<T>(PhantomData<T>);

    impl<'de, T: Deserialize<'de>> Visitor<'de> for Bounded<T> {
        type Value = Vec<T>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(formatter, "at most {MAX_SPEAKER_TURNS} items")
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<T>, A::Error> {
            let mut items = Vec::new();
            while let Some(item) = seq.next_element()? {
                if items.len() == MAX_SPEAKER_TURNS {
                    return Err(A::Error::custom("too many items"));
                }
                items.push(item);
            }
            Ok(items)
        }
    }

    deserializer.deserialize_seq(Bounded(PhantomData))
}

/// Reads one speaker message. Memory grows with the bytes that arrive, not with the
/// length they claim, and an error never repeats what was read.
fn read_speaker_json<T: for<'de> Deserialize<'de>>(mut input: impl Read) -> io::Result<T> {
    let mut len = [0; 4];
    input.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len);
    if len > MAX_SPEAKER_BYTES {
        return Err(invalid("speaker message too large"));
    }
    let mut json = Vec::new();
    input.take(u64::from(len)).read_to_end(&mut json)?;
    if json.len() != len as usize {
        return Err(invalid("speaker message cut off"));
    }
    serde_json::from_slice(&json).map_err(|_| invalid("malformed speaker message"))
}

fn write_speaker_json(mut out: impl Write, message: &impl Serialize) -> io::Result<()> {
    write_json(&mut out, message, MAX_SPEAKER_BYTES)?;
    out.flush()
}

/// Writes a speaker request, refusing one the worker would refuse.
pub fn write_speaker_request(out: impl Write, request: &SpeakerRequest) -> io::Result<()> {
    request.check()?;
    write_speaker_json(out, request)
}

/// Reads and checks the answer to a request that held `turns`.
pub fn read_speaker_answer(input: impl Read, turns: &[SpeakerTurn]) -> io::Result<SpeakerAnswer> {
    let answer = read_speaker_json(input)?;
    if let SpeakerAnswer::Voices(voices) = &answer {
        let fits = voices.len() == turns.len()
            && voices.iter().zip(turns).all(|(voice, turn)| {
                voice.is_none_or(|voice| voice < MAX_VOICES && turn.source == Source::System)
            });
        if !fits {
            return Err(invalid("speaker answer does not match the turns"));
        }
    }
    Ok(answer)
}

/// The worker's whole speaker mode: reads one request, runs `pass` on it and writes
/// one answer. `pass` gets its deadline and a check that turns true for good once
/// `input` ends or holds anything after the request. A result that comes after
/// either stop is dropped, and if `pass` panics nothing is written.
///
/// # Errors
///
/// When the answer cannot be written or `input` cannot be watched.
pub fn serve_speaker_request(
    mut input: impl Read + Send + 'static,
    output: impl Write,
    pass: impl FnOnce(
        &SpeakerRequest,
        Instant,
        &dyn Fn() -> bool,
    ) -> Result<Vec<Option<usize>>, SpeakersNotRun>,
) -> io::Result<()> {
    let request = read_speaker_json::<SpeakerRequest>(&mut input)
        .and_then(|request| request.check().map(|()| request));
    let Ok(request) = request else {
        let answer = SpeakerAnswer::NotRun(SpeakersNotRun::BadRequest);
        return write_speaker_json(output, &answer);
    };
    let deadline = Instant::now() + request.limit();
    let stopped = Arc::new(AtomicBool::new(false));
    let stop = Arc::clone(&stopped);
    std::thread::Builder::new()
        .name("sidenote-asr-cancel".into())
        .spawn(move || {
            let _ = input.read_exact(&mut [0]);
            stop.store(true, Ordering::Release);
        })?;
    let cancelled = || stopped.load(Ordering::Acquire);
    let answer = match pass(&request, deadline, &cancelled) {
        Err(reason) => SpeakerAnswer::NotRun(reason),
        Ok(_) if cancelled() => SpeakerAnswer::NotRun(SpeakersNotRun::Cancelled),
        Ok(_) if Instant::now() >= deadline => SpeakerAnswer::NotRun(SpeakersNotRun::Deadline),
        Ok(voices) => SpeakerAnswer::Voices(voices),
    };
    write_speaker_json(output, &answer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn frames_round_trip_with_audio() {
        let request = Request::Transcribe {
            id: 7,
            sample_rate: 16_000,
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
        assert_eq!(samples, [0.5, -0.25, 0.0]);
        assert!(read_header::<Request>(&mut input).unwrap().is_none());
    }

    #[test]
    fn transcript_without_salvaged_field_still_deserializes() {
        let old: Response = serde_json::from_str(
            r#"{"type":"transcript","id":7,"text":"hi","words":[],"confidence":null,"language":null}"#,
        )
        .unwrap();
        assert!(matches!(
            old,
            Response::Transcript {
                salvaged: false,
                ..
            }
        ));
        let new: Response = serde_json::from_str(
            r#"{"type":"transcript","id":7,"text":"hi","words":[],"confidence":null,"language":null,"salvaged":true}"#,
        )
        .unwrap();
        assert!(matches!(new, Response::Transcript { salvaged: true, .. }));
    }

    #[test]
    fn transcribe_allowed_languages_round_trips_and_defaults_empty() {
        let old: Request = serde_json::from_str(
            r#"{"type":"transcribe","id":7,"sample_rate":16000,"samples":0,"language":null}"#,
        )
        .unwrap();
        assert!(matches!(
            old,
            Request::Transcribe {
                allowed_languages,
                ..
            } if allowed_languages.is_empty()
        ));
        let with_list = Request::Transcribe {
            id: 7,
            sample_rate: 16_000,
            samples: 0,
            language: None,
            allowed_languages: vec!["en".into(), "hi".into(), "te".into()],
        };
        let mut wire = Vec::new();
        write_frame(&mut wire, &with_list, &[]).unwrap();
        let decoded: Request = read_header(&mut wire.as_slice()).unwrap().unwrap();
        assert_eq!(decoded, with_list);
        let json = String::from_utf8(wire[4..].to_vec()).unwrap();
        assert!(json.contains(r#""allowed_languages":["en","hi","te"]"#));
    }

    #[test]
    fn oversized_frames_are_refused() {
        let mut wire = (MAX_HEADER_BYTES + 1).to_le_bytes().to_vec();
        wire.extend_from_slice(b"{}");
        assert!(read_header::<Response>(wire.as_slice()).is_err());
        assert!(read_samples([].as_slice(), MAX_SAMPLES + 1).is_err());
    }

    #[test]
    fn the_speech_messages_keep_their_exact_bytes() {
        fn json(message: &impl Serialize) -> String {
            let mut wire = Vec::new();
            write_frame(&mut wire, message, &[]).unwrap();
            let (len, json) = wire.split_first_chunk::<4>().unwrap();
            assert_eq!(u32::from_le_bytes(*len) as usize, json.len());
            String::from_utf8(json.to_vec()).unwrap()
        }

        assert_eq!(PROTOCOL_VERSION, 1);
        let load = Request::Load {
            model_path: "m.gguf".into(),
            kind: ModelKind::SileroVad,
            vocabulary: vec!["a".into()],
            gpu: true,
        };
        let transcribe = Request::Transcribe {
            id: 7,
            sample_rate: 16_000,
            samples: 0,
            language: None,
            allowed_languages: Vec::new(),
        };
        let detect = Request::Detect {
            id: 8,
            sample_rate: 16_000,
            samples: 0,
        };
        for (request, expected) in [
            (
                Request::Hello { version: 1 },
                r#"{"type":"hello","version":1}"#,
            ),
            (
                load,
                r#"{"type":"load","model_path":"m.gguf","kind":"silero_vad","vocabulary":["a"],"gpu":true}"#,
            ),
            (
                transcribe,
                r#"{"type":"transcribe","id":7,"sample_rate":16000,"samples":0,"language":null}"#,
            ),
            (
                detect,
                r#"{"type":"detect","id":8,"sample_rate":16000,"samples":0}"#,
            ),
            (Request::Shutdown, r#"{"type":"shutdown"}"#),
        ] {
            assert_eq!(json(&request), expected);
        }
        let ready = Response::Ready {
            version: 1,
            backends: vec!["cpu".into()],
        };
        let loaded = Response::Loaded {
            kind: ModelKind::Parakeet,
            backend: "cpu".into(),
        };
        let transcript = Response::Transcript {
            id: 7,
            text: "hi".into(),
            words: vec![WireWord {
                text: "hi".into(),
                start_ms: 1,
                end_ms: 2,
            }],
            confidence: Some(0.5),
            language: None,
            salvaged: false,
        };
        let speech = Response::Speech {
            id: 8,
            spans: vec![(1, 2)],
        };
        let error = Response::Error {
            id: None,
            kind: ErrorKind::NotLoaded,
            message: "m".into(),
        };
        for (response, expected) in [
            (ready, r#"{"type":"ready","version":1,"backends":["cpu"]}"#),
            (
                loaded,
                r#"{"type":"loaded","kind":"parakeet","backend":"cpu"}"#,
            ),
            (
                transcript,
                r#"{"type":"transcript","id":7,"text":"hi","words":[{"text":"hi","start_ms":1,"end_ms":2}],"confidence":0.5,"language":null,"salvaged":false}"#,
            ),
            (speech, r#"{"type":"speech","id":8,"spans":[[1,2]]}"#),
            (
                error,
                r#"{"type":"error","id":null,"kind":"not_loaded","message":"m"}"#,
            ),
        ] {
            assert_eq!(json(&response), expected);
        }
    }

    #[test]
    fn only_the_exact_argument_starts_the_speaker_mode() {
        let mode = |args: &[&str]| WorkerMode::from_args(args.iter().map(OsString::from));
        assert_eq!(mode(&[]), Some(WorkerMode::Speech));
        assert_eq!(mode(&[SPEAKERS_ARG]), Some(WorkerMode::Speakers));
        for args in [
            &["--label-speaker"][..],
            &["--LABEL-SPEAKERS"],
            &[""],
            &[SPEAKERS_ARG, "x"],
            &["x", SPEAKERS_ARG],
        ] {
            assert_eq!(mode(args), None);
        }
    }

    /// Input that stays open and silent until its sender is dropped.
    struct Held(mpsc::Receiver<()>);

    impl Read for Held {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            let _ = self.0.recv();
            Ok(0)
        }
    }

    type Pass = Result<Vec<Option<usize>>, SpeakersNotRun>;

    fn turn(source: Source, start_ms: u64, end_ms: u64) -> SpeakerTurn {
        SpeakerTurn {
            source,
            start_ms,
            end_ms,
        }
    }

    fn request(turns: Vec<SpeakerTurn>) -> SpeakerRequest {
        SpeakerRequest {
            model_path: "speaker.onnx".into(),
            system_wav: "system.wav".into(),
            limit_ms: 30_000,
            turns,
        }
    }

    fn two_turns() -> Vec<SpeakerTurn> {
        vec![
            turn(Source::Microphone, 0, 900),
            turn(Source::System, 900, 2_000),
        ]
    }

    /// The bytes of a request, without the checks its writer makes.
    fn wire(request: &SpeakerRequest) -> Vec<u8> {
        let mut wire = Vec::new();
        write_json(&mut wire, request, u32::MAX).unwrap();
        wire
    }

    fn framed(json: &str) -> Vec<u8> {
        let mut wire = (json.len() as u32).to_le_bytes().to_vec();
        wire.extend_from_slice(json.as_bytes());
        wire
    }

    fn refused(wire: Vec<u8>) -> bool {
        let mut output = Vec::new();
        serve_speaker_request(io::Cursor::new(wire), &mut output, |_, _, _| {
            panic!("a bad request must not start a pass")
        })
        .unwrap();
        output == framed(r#"{"not_run":"bad_request"}"#)
    }

    fn wait_for_cancel(cancelled: &dyn Fn() -> bool) {
        let give_up = Instant::now() + Duration::from_secs(10);
        while !cancelled() {
            assert!(Instant::now() < give_up, "the pass was never cancelled");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn a_speaker_request_and_its_answers_round_trip() {
        let sent = request(two_turns());
        let mut wire = Vec::new();
        write_speaker_request(&mut wire, &sent).unwrap();
        assert_eq!(
            wire,
            framed(
                r#"{"model_path":"speaker.onnx","system_wav":"system.wav","limit_ms":30000,"turns":[{"source":"microphone","start_ms":0,"end_ms":900},{"source":"system","start_ms":900,"end_ms":2000}]}"#
            )
        );
        let results: [(Pass, &str); 5] = [
            (Ok(vec![None, Some(0)]), r#"{"voices":[null,0]}"#),
            (Ok(vec![None, None]), r#"{"voices":[null,null]}"#),
            (Err(SpeakersNotRun::Model), r#"{"not_run":"model"}"#),
            (Err(SpeakersNotRun::Audio), r#"{"not_run":"audio"}"#),
            (Err(SpeakersNotRun::Deadline), r#"{"not_run":"deadline"}"#),
        ];
        for (result, expected) in results {
            let (open, held) = mpsc::channel();
            let input = io::Cursor::new(wire.clone()).chain(Held(held));
            let mut output = Vec::new();
            serve_speaker_request(input, &mut output, |got, _, cancelled| {
                assert!(*got == sent, "the pass must get the request as sent");
                assert!(!cancelled());
                result.clone()
            })
            .unwrap();
            drop(open);
            assert_eq!(output, framed(expected));
            let answer = read_speaker_answer(output.as_slice(), &sent.turns).unwrap();
            let same = match (answer, result) {
                (SpeakerAnswer::Voices(got), Ok(voices)) => got == voices,
                (SpeakerAnswer::NotRun(got), Err(reason)) => got == reason,
                _ => false,
            };
            assert!(same, "{expected} must read back as it was");
        }
    }

    #[test]
    fn turns_up_to_the_limit_are_taken_and_one_more_is_refused() {
        let turns = |count| vec![turn(Source::Microphone, 86_400_000, 86_400_000); count];
        let most = request(turns(MAX_SPEAKER_TURNS));
        let mut sent = Vec::new();
        write_speaker_request(&mut sent, &most).unwrap();
        assert!(read_speaker_json::<SpeakerRequest>(sent.as_slice()).unwrap() == most);

        let over = request(turns(MAX_SPEAKER_TURNS + 1));
        assert!(write_speaker_request(io::sink(), &over).is_err());
        let sent = wire(&over);
        assert!(sent.len() < MAX_SPEAKER_BYTES as usize);
        assert!(refused(sent));
    }

    #[test]
    fn requests_with_too_many_bytes_or_a_false_length_are_refused() {
        let mut long = request(two_turns());
        long.model_path = "x".repeat(MAX_SPEAKER_BYTES as usize).into();
        assert!(write_speaker_request(io::sink(), &long).is_err());
        assert!(refused(wire(&long)));

        let good = wire(&request(two_turns()));
        let len = (good.len() - 4) as u32;
        for claim in [0, len - 1, len + 1, MAX_SPEAKER_BYTES, u32::MAX] {
            let mut lying = good.clone();
            lying[..4].copy_from_slice(&claim.to_le_bytes());
            assert!(refused(lying), "a claim of {claim} bytes");
        }
    }

    #[test]
    fn a_request_cut_off_anywhere_is_refused() {
        let good = wire(&request(two_turns()));
        for len in 0..good.len() {
            assert!(refused(good[..len].to_vec()), "cut after {len} bytes");
        }
    }

    #[test]
    fn malformed_turns_are_refused() {
        for turns in [
            vec![turn(Source::System, 5, 6), turn(Source::System, 4, 9)],
            vec![turn(Source::System, 5, 4)],
        ] {
            let bad = request(turns);
            assert!(write_speaker_request(io::sink(), &bad).is_err());
            assert!(refused(wire(&bad)));
        }
        for turn in [
            r#"{"source":"phone","start_ms":0,"end_ms":1}"#,
            r#"{"source":"system","start_ms":-1,"end_ms":1}"#,
            r#"{"source":"system","start_ms":0,"end_ms":1,"text":"hi"}"#,
        ] {
            let json =
                format!(r#"{{"model_path":"m","system_wav":"s","limit_ms":1,"turns":[{turn}]}}"#);
            assert!(refused(framed(&json)), "{turn}");
        }
    }

    #[test]
    fn an_answer_that_does_not_fit_the_turns_is_refused() {
        let turns = two_turns();
        let read = |json: &str| read_speaker_answer(framed(json).as_slice(), &turns);
        assert!(read(r#"{"voices":[null,11]}"#).is_ok());
        for json in [
            r#"{"voices":[]}"#,
            r#"{"voices":[null]}"#,
            r#"{"voices":[null,0,1]}"#,
            r#"{"voices":[null,12]}"#,
            r#"{"voices":[0,null]}"#,
            r#"{"voices":[null,-1]}"#,
            r#"{"not_run":"tired"}"#,
            "{}",
        ] {
            assert!(read(json).is_err(), "{json}");
        }
        let cut = framed(r#"{"voices":[null,0]}"#);
        assert!(read_speaker_answer(&cut[..cut.len() - 1], &turns).is_err());
    }

    #[test]
    fn a_limit_above_the_most_is_cut_to_it() {
        for (limit_ms, expected) in [
            (0, Duration::ZERO),
            (30_000, Duration::from_secs(30)),
            (42_001, MAX_SPEAKER_PASS),
            (u64::MAX, MAX_SPEAKER_PASS),
        ] {
            let mut asked = request(two_turns());
            asked.limit_ms = limit_ms;
            assert_eq!(asked.limit(), expected);
            let input = io::Cursor::new(wire(&asked));
            serve_speaker_request(input, io::sink(), |_, deadline, _| {
                assert!(deadline <= Instant::now() + expected);
                Ok(Vec::new())
            })
            .unwrap();
        }
    }

    #[test]
    fn closing_the_input_or_sending_more_drops_the_result() {
        for more in [&b""[..], b"x"] {
            let (open, held) = mpsc::channel();
            let mut open = Some(open);
            let mut sent = wire(&request(two_turns()));
            sent.extend_from_slice(more);
            let input = io::Cursor::new(sent).chain(Held(held));
            let mut output = Vec::new();
            serve_speaker_request(input, &mut output, |_, _, cancelled| {
                if more.is_empty() {
                    assert!(!cancelled());
                    drop(open.take());
                }
                wait_for_cancel(cancelled);
                Ok(vec![None, Some(0)])
            })
            .unwrap();
            assert_eq!(output, framed(r#"{"not_run":"cancelled"}"#));
        }
    }

    #[test]
    fn a_result_after_the_deadline_is_dropped_and_a_panic_writes_nothing() {
        let mut late = request(two_turns());
        late.limit_ms = 0;
        let (_open, held) = mpsc::channel();
        let input = io::Cursor::new(wire(&late)).chain(Held(held));
        let mut output = Vec::new();
        serve_speaker_request(input, &mut output, |_, _, _| Ok(vec![None, Some(0)])).unwrap();
        assert_eq!(output, framed(r#"{"not_run":"deadline"}"#));

        output.clear();
        let input = io::Cursor::new(wire(&late));
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            serve_speaker_request(input, &mut output, |_, _, _| panic!("synthetic"))
        }));
        assert!(caught.is_err());
        assert!(output.is_empty());
    }
}
