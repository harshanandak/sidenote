//! Hex as an opt-in [`super::RecorderBackend`]: maps the trait onto
//! `crate::hex_engine::HexEngine` without changing Hex's behaviour.
//!
//! Wave 1 slice W7; see ADR 0011.
//!
//! Hex's own settings choose the microphone and whether system audio is captured, so
//! [`sidenote_recorder::StartRequest::microphone`] and
//! [`sidenote_recorder::StartRequest::system_audio`] have no effect here; the title
//! passes through. Live levels are best-effort telemetry: a failed read surfaces as
//! `None` while `status` still reports errors.

use crate::hex_engine::{
    Capabilities, EngineState, Feature, HexEngine, HexError, LevelsRead, MeetingLevelsReader,
    Recording, StartFailure, StartOutcome, Support,
};
use sidenote_recorder::{
    Availability, BackendKind, Levels, RecorderBackend, RecorderError, RecorderStatus, RecordingId,
    StartRequest, StopReport,
};
use std::time::Duration;

/// Attempts to read back the recording Hex accepted, before giving up on its ID.
const START_ID_ATTEMPTS: u32 = 10;

/// How long to wait between start ID read-backs.
const START_ID_DELAY: Duration = Duration::from_millis(100);

/// [`RecorderBackend`] over Hex, running as its own process.
pub struct HexBackend(HexEngine);

impl Default for HexBackend {
    fn default() -> Self {
        Self(HexEngine::new())
    }
}

impl HexBackend {
    /// Wraps an existing engine handle.
    pub fn new(engine: HexEngine) -> Self {
        Self(engine)
    }

    /// The wrapped engine.
    pub fn engine(&self) -> &HexEngine {
        &self.0
    }

    fn capabilities(&self) -> Result<Capabilities, RecorderError> {
        self.0
            .capabilities()
            .map_err(|error| RecorderError::Unavailable(hex_message(&error)))
    }

    fn confirmed_id_after_start(&self) -> Result<RecordingId, RecorderError> {
        for _ in 0..START_ID_ATTEMPTS {
            if let Ok(state) = self.0.status()
                && let Some(id) = active_id(&state)
            {
                return Ok(id);
            }
            std::thread::sleep(START_ID_DELAY);
        }
        Err(RecorderError::Other(
            "Hex accepted the recording but reported no recording id".to_owned(),
        ))
    }
}

impl RecorderBackend for HexBackend {
    fn kind(&self) -> BackendKind {
        BackendKind::Hex
    }

    fn availability(&self) -> Availability {
        match self.0.status() {
            Err(error) => Availability::Unavailable(hex_message(&error)),
            Ok(state) if !state.running => {
                Availability::Unavailable("Hex is not running".to_owned())
            }
            Ok(state) if state.recording.is_some() => {
                Availability::Unavailable("a Hex recording is already active".to_owned())
            }
            Ok(_) => match self.capabilities() {
                Ok(caps) if caps.get(&Feature::RecordStart) == Some(&Support::Supported) => {
                    Availability::Ready
                }
                Ok(_) => Availability::Unavailable(
                    "this Hex build does not support meeting recording".to_owned(),
                ),
                Err(error) => match error {
                    RecorderError::Unavailable(message) => Availability::Unavailable(message),
                    other => Availability::Unavailable(other.to_string()),
                },
            },
        }
    }

    fn start(&self, request: &StartRequest) -> Result<RecordingId, RecorderError> {
        let caps = self.capabilities()?;
        match self.0.record_start(request.title.as_deref(), &caps) {
            StartOutcome::AcceptedConfirmed(raw) => recording_id(&raw),
            StartOutcome::Accepted | StartOutcome::Unchanged => self.confirmed_id_after_start(),
            StartOutcome::Failed { kind, error } => Err(map_start_failure(kind, &error)),
        }
    }

    fn stop(&self, id: &RecordingId) -> Result<StopReport, RecorderError> {
        let caps = self.capabilities()?;
        let (observed, result) = self.0.record_stop(id.as_str(), &caps);
        match result {
            Ok(()) => {
                let duration_ms = observed
                    .and_then(|(_, sample)| sample.ok())
                    .and_then(|state| state.recording)
                    .and_then(|recording| duration_ms(&recording));
                Ok(StopReport {
                    id: id.clone(),
                    duration_ms,
                })
            }
            Err(error) => Err(map_stop_error(&error)),
        }
    }

    fn status(&self) -> Result<RecorderStatus, RecorderError> {
        match self.0.status() {
            Ok(state) => to_recorder_status(&state),
            Err(error) => Err(RecorderError::Unavailable(hex_message(&error))),
        }
    }

    fn levels(&self) -> Result<Option<Levels>, RecorderError> {
        let state = match self.0.status() {
            Ok(state) => state,
            Err(_) => return Ok(None),
        };
        let Some(raw) = state.recording.and_then(|recording| recording.id) else {
            return Ok(None);
        };
        let mut reader = MeetingLevelsReader::default();
        match reader.read(Some(&raw)) {
            Ok(LevelsRead::Snapshot(snapshot)) => Ok(Some(Levels {
                microphone: snapshot.microphone_rms.clamp(0.0, 1.0),
                system: snapshot.system_rms.clamp(0.0, 1.0),
            })),
            Ok(LevelsRead::Idle | LevelsRead::Unavailable) | Err(_) => Ok(None),
        }
    }
}

fn recording_id(raw: &str) -> Result<RecordingId, RecorderError> {
    RecordingId::new(raw.to_owned())
        .ok_or_else(|| RecorderError::Other("Hex returned an invalid recording id".to_owned()))
}

fn active_id(state: &EngineState) -> Option<RecordingId> {
    state
        .recording
        .as_ref()
        .and_then(|recording| recording.id.clone())
        .and_then(RecordingId::new)
}

fn to_recorder_status(state: &EngineState) -> Result<RecorderStatus, RecorderError> {
    let Some(recording) = &state.recording else {
        return Ok(RecorderStatus::Idle);
    };
    let Some(raw) = &recording.id else {
        return Ok(RecorderStatus::Idle);
    };
    let id = recording_id(raw)?;
    Ok(match state.meeting_state.as_str() {
        "starting" => RecorderStatus::Starting(id),
        "stopping" | "finishing" | "transcribing" => RecorderStatus::Finishing(id),
        _ => RecorderStatus::Recording {
            started_at_ms: recording
                .start_ms()
                .and_then(|value| u64::try_from(value).ok())
                .unwrap_or(0),
            id,
        },
    })
}

fn duration_ms(recording: &Recording) -> Option<u64> {
    if let Some(seconds) = recording.elapsed_seconds {
        return Some(seconds.saturating_mul(1000));
    }
    let start = recording.start_ms()?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    u64::try_from(now.as_millis())
        .ok()
        .and_then(|now_ms| now_ms.checked_sub(u64::try_from(start).ok()?))
}

fn hex_message(error: &HexError) -> String {
    match error {
        HexError::HexNotRunning => "Hex is not running".to_owned(),
        HexError::Unsupported(detail) => detail.message(),
        HexError::Timeout => "Hex did not answer in time".to_owned(),
        HexError::Failed { stderr_summary, .. } => (*stderr_summary).to_owned(),
    }
}

fn map_start_failure(kind: StartFailure, error: &HexError) -> RecorderError {
    match kind {
        StartFailure::Busy => RecorderError::Busy,
        StartFailure::FeatureOff | StartFailure::Unavailable | StartFailure::ProtocolMismatch => {
            RecorderError::Unavailable(hex_message(error))
        }
        StartFailure::Http(_)
        | StartFailure::Timeout
        | StartFailure::Malformed
        | StartFailure::Transport
        | StartFailure::OtherRefusal => RecorderError::Other(hex_message(error)),
    }
}

fn map_stop_error(error: &HexError) -> RecorderError {
    match error {
        HexError::Failed {
            code: Some(code), ..
        } if code == "not-recording" => RecorderError::NotRecording,
        HexError::HexNotRunning => RecorderError::Unavailable(hex_message(error)),
        HexError::Unsupported(_) => RecorderError::Unavailable(hex_message(error)),
        _ => RecorderError::Other(hex_message(error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_errors_become_user_messages() {
        assert_eq!(hex_message(&HexError::HexNotRunning), "Hex is not running");
        assert_eq!(
            hex_message(&HexError::Timeout),
            "Hex did not answer in time"
        );
    }

    #[test]
    fn busy_starts_map_to_busy() {
        assert!(matches!(
            map_start_failure(StartFailure::Busy, &HexError::HexNotRunning),
            RecorderError::Busy
        ));
    }

    #[test]
    fn recording_ids_are_validated() {
        assert!(recording_id("1765262400000-1").is_ok());
        assert!(recording_id("not-an-id").is_err());
    }
}
