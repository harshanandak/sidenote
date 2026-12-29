//! The recording seam. Sidenote's UI and listener talk to a [`RecorderBackend`],
//! never to a concrete engine. The native recorder (`session::NativeRecorder`) and
//! the opt-in Hex adapter (`src/recorder/hex_backend.rs` in the app) both implement it.
//!
//! Frozen during Wave 1 (ADR 0011): changing this file needs the lead.

use crate::warning::TrackWarning;
use std::{fmt, io};

use crate::capture::audio_source::SourceChoice;

/// Which engine records.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum BackendKind {
    /// Sidenote's in-process recorder from this crate.
    Native,
    /// Hex, running as its own process; opt-in only.
    Hex,
}

/// Whether a backend can start a recording right now.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Availability {
    /// Ready to record.
    Ready,
    /// Usable after the user finishes setup, such as installing a model.
    NeedsSetup(String),
    /// Not usable on this device or in this state.
    Unavailable(String),
}

/// A recording's identity, in Hex's format so Sidenote's folder ingest accepts it:
/// 1 to 100 bytes, ASCII digits and `-` only, at least one digit.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct RecordingId(String);

impl RecordingId {
    /// Returns `None` when `id` is not in Hex's recording ID format.
    pub fn new(id: impl Into<String>) -> Option<Self> {
        let id = id.into();
        let valid = !id.is_empty()
            && id.len() <= 100
            && id.bytes().any(|b| b.is_ascii_digit())
            && id.bytes().all(|b| b.is_ascii_digit() || b == b'-');
        valid.then_some(Self(id))
    }

    /// The ID as written in the folder name and `manifest.json`.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for RecordingId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// What to record.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct StartRequest {
    /// Overrides the default title.
    pub title: Option<String>,
    /// Endpoint ID of the microphone; `None` follows the system default.
    pub microphone: Option<String>,
    /// Record the other side of the call from the system output.
    pub system_audio: bool,
    /// Which system audio to record when `system_audio` is on.
    pub system_source: SourceChoice,
}

/// The backend's current state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RecorderStatus {
    /// Nothing is recording.
    Idle,
    /// A start was accepted; audio has not arrived yet.
    Starting(RecordingId),
    /// Capturing audio.
    Recording {
        /// The active recording.
        id: RecordingId,
        /// Wall-clock start, Unix milliseconds.
        started_at_ms: u64,
    },
    /// Stopped; final transcription and the manifest are still being written.
    Finishing(RecordingId),
}

/// Live input levels for the recording UI, each linear in `0.0..=1.0`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Levels {
    /// Microphone level.
    pub microphone: f32,
    /// System output level.
    pub system: f32,
}

/// The result of a stop the backend accepted.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StopReport {
    /// The recording that stopped.
    pub id: RecordingId,
    /// Recorded length, when the backend knows it.
    pub duration_ms: Option<u64>,
    /// The meeting completed cleanly and nobody spoke in it, so it holds nothing
    /// worth keeping. False whenever the backend cannot be sure.
    pub no_speech: bool,
    /// Capture ended with an error even though Stop saved the manifest.
    pub capture_interrupted: bool,
    /// Capture timed out or a source did not close, so a device may still be in use.
    /// Only ever set with `capture_interrupted`.
    pub capture_unclosed: bool,
}

/// Why a backend call failed.
#[derive(Debug, thiserror::Error)]
pub enum RecorderError {
    /// The backend cannot run here; the message is for the user.
    #[error("recorder unavailable: {0}")]
    Unavailable(String),
    /// Another recording is active.
    #[error("a recording is already active")]
    Busy,
    /// Stop or levels asked for a recording that is not active.
    #[error("no such active recording")]
    NotRecording,
    /// An audio device failed to open or stopped delivering.
    #[error("audio device: {0}")]
    Device(String),
    /// Reading or writing the meeting folder failed.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// The backend does not offer this operation.
    #[error("not supported by this recorder")]
    Unsupported,
    /// Any other backend failure.
    #[error("{0}")]
    Other(String),
}

/// One recording engine. Implementations must be cheap to call from the UI thread's
/// spawned workers and must never block longer than a device or process call needs.
pub trait RecorderBackend: Send + Sync {
    /// Which engine this is.
    fn kind(&self) -> BackendKind;
    /// Whether [`RecorderBackend::start`] can succeed now.
    fn availability(&self) -> Availability;
    /// Starts a recording and returns its ID. Fails with [`RecorderError::Busy`] while
    /// another recording is active.
    fn start(&self, request: &StartRequest) -> Result<RecordingId, RecorderError>;
    /// Stops `id`. The meeting folder reaches `status: "complete"` afterwards, possibly
    /// after this call returns. Scoped: stopping any other id fails with
    /// [`RecorderError::NotRecording`] and leaves the active recording running.
    fn stop(&self, id: &RecordingId) -> Result<StopReport, RecorderError>;
    /// Pauses capture for `id`: audio arriving while paused is discarded, not written or transcribed. The default is [`RecorderError::Unsupported`] for backends without pause.
    fn pause(&self, _id: &RecordingId) -> Result<(), RecorderError> {
        Err(RecorderError::Unsupported)
    }
    /// Resumes capture for `id` after [`RecorderBackend::pause`]. The default is [`RecorderError::Unsupported`] for backends without pause.
    fn resume(&self, _id: &RecordingId) -> Result<(), RecorderError> {
        Err(RecorderError::Unsupported)
    }
    /// Whether capture for `id` is paused. The default is `false`.
    fn is_paused(&self, _id: &RecordingId) -> bool {
        false
    }
    /// Successful track time in milliseconds and whether saving has failed.
    fn saving_progress(&self, _id: &RecordingId) -> Option<(u64, bool)> {
        None
    }
    /// Every remaining source is waiting to reconnect.
    fn capture_reconnecting(&self, _id: &RecordingId) -> bool {
        false
    }
    /// All capture sources ended before the caller requested Stop.
    fn capture_ended(&self, _id: &RecordingId) -> bool {
        false
    }
    /// The current state.
    fn status(&self) -> Result<RecorderStatus, RecorderError>;
    /// Live levels of the active recording; `None` while idle.
    fn levels(&self) -> Result<Option<Levels>, RecorderError>;
    /// Whether the active computer track has never had sound in five recorded minutes.
    fn computer_silent(&self, _id: &RecordingId) -> bool {
        false
    }
    /// A problem with the active recording's microphone, while it lasts.
    fn warning(&self) -> Option<TrackWarning> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::RecordingId;

    #[test]
    fn recording_ids_follow_hex_format() {
        assert!(RecordingId::new("1765262400000-1").is_some());
        assert!(RecordingId::new("").is_none());
        assert!(RecordingId::new("---").is_none());
        assert!(RecordingId::new("12a").is_none());
        assert!(RecordingId::new("1".repeat(101)).is_none());
    }
}
