//! Hooks for reconciling a Sidenote recording that ends in Hex.

use super::State;
use sidenote::{
    core::{self, meeting_parts},
    hex_engine::PROTOCOL,
};
use std::time::Instant;

const SAVE_ERROR: &str = "Could not save that the recording ended in Hex.";

fn confirmed_part(state: &State) -> Option<(&str, &str)> {
    let live = state.live.as_ref()?;
    let meeting = live.session.as_ref()?;
    let part = meeting.parts.last().filter(|part| !part.id.is_empty())?;
    (live.phase == super::live::Phase::Recording
        && !live.start_failed
        && meeting.phase == meeting_parts::Phase::Recording
        && meeting.pending_start_ms.is_none())
    .then_some((meeting.id.as_str(), part.id.as_str()))
}

/// Scans have no terminal authority for an established recording.
pub(super) fn owns_recording(state: &State) -> bool {
    confirmed_part(state).is_some()
}

/// The status pipeline checks ordering and records freshness using the request time.
pub(super) fn reconcile_accepted_status(state: &mut State, sent: Instant) {
    if state.hex_status_unknown() || state.hex_record_busy() || state.hex_start_unresolved(None) {
        return;
    }
    let Some(live) = state.live.as_ref() else {
        return;
    };
    if sent < live.began + super::live::START_WAIT {
        return;
    }
    let (Some((id, part)), Some(Ok(status))) = (confirmed_part(state), &state.hex.status) else {
        return;
    };
    let ended = match status.meeting_state.as_str() {
        "stopping" | "finishing" | "transcribing" | "idle" | "stopped" | "complete"
        | "finished" => true,
        "recording" => status
            .recording
            .as_ref()
            .and_then(|recording| recording.id.as_deref())
            .is_some_and(|observed| !observed.is_empty() && observed != part),
        _ => false,
    };
    if !ended || status.protocol != PROTOCOL {
        return;
    }
    match meeting_parts::end_in_hex(&core::state_dir(), id, part) {
        Ok(Some(saved)) => {
            state.apply_hex_recording_end(saved);
            state.hex.error.take_if(|error| *error == SAVE_ERROR);
        }
        Ok(None) => {}
        Err(_) => state.hex.error = Some(SAVE_ERROR),
    }
}
