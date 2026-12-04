use super::{State, hex, live::Phase};
use sidenote::{core::meeting_parts::Phase as SessionPhase, listener::log};
use std::time::Instant;

#[derive(Default)]
pub(super) struct Last {
    hex: Option<(&'static str, bool)>,
    ui: Option<Ui>,
}

#[derive(PartialEq, Eq)]
struct Ui {
    shown: &'static str,
    live: Option<Phase>,
    session: Option<SessionPhase>,
    visible: bool,
}

pub(super) fn observe(s: &mut State, sent: Option<Instant>) {
    let observed = Instant::now();
    let at_ms = chrono::Utc::now().timestamp_millis();
    let visible = hex::window_shown();
    if let Some(sent) = sent.filter(|sent| Some(*sent) == s.hex.last_status_request)
        && let Some(Ok(status)) = &s.hex.status
    {
        // The wire state is a free-form string. Only log protocol vocabulary.
        let state = match status.meeting_state.as_str() {
            "starting" => "starting",
            "recording" => "recording",
            "paused" => "paused",
            "stopping" => "stopping",
            "finishing" => "finishing",
            "transcribing" => "transcribing",
            "idle" => "idle",
            "stopped" => "stopped",
            "complete" => "complete",
            "finished" => "finished",
            _ => "unknown",
        };
        let recording = status.recording.as_ref();
        let has_id = recording.is_some_and(|r| r.id.is_some());
        if s.recording_timing.hex != Some((state, has_id)) {
            s.recording_timing.hex = Some((state, has_id));
            let age_ms = i64::try_from(observed.saturating_duration_since(sent).as_millis())
                .unwrap_or(i64::MAX);
            let sent_ms = at_ms.saturating_sub(age_ms);
            let elapsed_s = recording.and_then(|r| r.elapsed_seconds).unwrap_or(0);
            log(&format!(
                "timing hex at_ms={at_ms} sent_ms={sent_ms} state={state} has_id={has_id} elapsed_s={elapsed_s} visible={visible}"
            ));
        }
    }

    let live = s.live.as_ref().map(|live| live.phase);
    let session = s
        .live
        .as_ref()
        .and_then(|live| live.session.as_ref())
        .map(|m| m.phase);
    let shown = match (live, session) {
        (_, Some(SessionPhase::Ended)) => "Ended",
        (Some(Phase::Making), _) => "Making",
        (Some(Phase::Paused), _) => "Paused",
        (Some(Phase::Starting), _) => "Starting",
        _ if s.pending_recording_start() && !s.hex_start_recording_observed() => "Starting",
        _ if s.hex_status_unknown() => "Unknown",
        _ if live == Some(Phase::Recording) || s.hex_recording() => "Recording",
        _ => "none",
    };
    let ui = Ui {
        shown,
        live,
        session,
        visible,
    };
    if s.recording_timing.ui.as_ref() != Some(&ui) {
        s.recording_timing.ui = Some(ui);
        let live = live.map_or_else(|| "none".into(), |phase| format!("{phase:?}"));
        let session = session.map_or_else(|| "none".into(), |phase| format!("{phase:?}"));
        log(&format!(
            "timing ui at_ms={at_ms} shown={shown} live={live} session={session} visible={visible}"
        ));
    }
}
