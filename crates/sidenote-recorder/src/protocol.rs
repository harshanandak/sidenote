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

use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};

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

/// Writes one frame. `samples` must be empty unless the header carries audio, and
/// then its length must match the header's sample count.
pub fn write_frame<T: Serialize>(
    mut out: impl Write,
    header: &T,
    samples: &[f32],
) -> io::Result<()> {
    let json = serde_json::to_vec(header).map_err(io::Error::other)?;
    let len = u32::try_from(json.len())
        .ok()
        .filter(|len| *len <= MAX_HEADER_BYTES)
        .ok_or_else(|| invalid("frame header too large"))?;
    out.write_all(&len.to_le_bytes())?;
    out.write_all(&json)?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip_with_audio() {
        let request = Request::Transcribe {
            id: 7,
            sample_rate: 16_000,
            samples: 3,
            language: Some("hi".into()),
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
        // An old worker omits `salvaged`; it must default to false.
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
    fn oversized_frames_are_refused() {
        let mut wire = (MAX_HEADER_BYTES + 1).to_le_bytes().to_vec();
        wire.extend_from_slice(b"{}");
        assert!(read_header::<Response>(wire.as_slice()).is_err());
        assert!(read_samples([].as_slice(), MAX_SAMPLES + 1).is_err());
    }
}
