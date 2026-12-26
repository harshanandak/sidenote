//! Sidenote's native meeting recorder (ADR 0011).
//!
//! The recorder writes the same meeting folder Hex writes (`manifest.json`,
//! `transcript.ndjson`, `system.wav`, `microphone.wav`) into Sidenote's meetings
//! directory, so the existing listener and meeting router ingest it unchanged.
//!
//! Two seams keep implementations swappable:
//! - [`RecorderBackend`]: who records (the native recorder, or Hex as an opt-in backend).
//! - [`Transcriber`]: who turns speech into text (the `sidenote-asr` worker running
//!   transcribe.cpp, Sidenote's ONNX Indic models, or a cloud service).
//!
//! Parts of this crate are adapted from Hex (<https://github.com/anomalyco/hex>, MIT);
//! see `THIRD_PARTY_NOTICES.md` at the repository root.

pub mod announcements;
pub mod artifacts;
pub mod asr_client;
pub mod backend;
pub mod call_apps;
pub mod capture;
mod chunk_level;
pub mod delta;
pub mod detection;
pub mod downmix;
pub mod dsp;
pub mod echo;
pub(crate) mod echo_words;
pub mod folder;
pub mod found_models;
pub mod gguf_header;
pub mod hex_models;
pub mod idle_sleep;
pub mod languages;
pub mod model_details;
pub mod models;
pub mod noisy_speech;
pub mod pause_seams;
pub mod protocol;
pub mod retention;
pub mod segment;
pub mod session;
pub mod silence_phrase;
pub mod speaker_client;
pub mod tags;
pub mod track;
pub mod transcriber;
pub mod vocabulary;
pub mod warning;
pub mod watcher;

pub use backend::{
    Availability, BackendKind, Levels, RecorderBackend, RecorderError, RecorderStatus, RecordingId,
    StartRequest, StopReport,
};
pub use transcriber::{Chunk, LanguageHint, TranscribeError, Transcriber, Transcript, Word};

use serde::{Deserialize, Serialize};

/// Sample rate every transcriber receives and every Sidenote pipeline stage expects.
pub const ASR_SAMPLE_RATE: u32 = 16_000;

/// Which side of the call a track or transcript line came from.
///
/// Serialises exactly as Hex's `MeetingSource` (`"system"`, `"microphone"`), because
/// `transcript.ndjson` lines carry it and Sidenote reads them as Hex wrote them.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// Other participants, captured from the system output (WASAPI loopback).
    System,
    /// The local user, captured from the selected microphone.
    Microphone,
}

impl Source {
    /// The speaker label Hex shows for this source.
    pub fn label(self) -> &'static str {
        match self {
            Self::System => "Them",
            Self::Microphone => "You",
        }
    }
}
