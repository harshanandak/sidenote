use super::{State, hex, live::Phase};
use sidenote::{core::meeting_parts::Phase as SessionPhase, listener::log};
use std::time::Instant;

#[derive(Default)]
pub(super) struct Last {
    hex: Option<HexSample>,
    ui: Option<Ui>,
}

#[derive(Clone, Copy)]
struct HexSample {
    state: &'static str,
    has_id: bool,
    sent_ms: i64,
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
        let age_ms =
            i64::try_from(observed.saturating_duration_since(sent).as_millis()).unwrap_or(i64::MAX);
        let sent_ms = at_ms.saturating_sub(age_ms);
        let previous = s.recording_timing.hex.replace(HexSample {
            state,
            has_id,
            sent_ms,
        });
        if previous.is_none_or(|sample| sample.state != state || sample.has_id != has_id) {
            let elapsed_s = recording.and_then(|r| r.elapsed_seconds).unwrap_or(0);
            let prev_sent_ms = previous.map_or_else(|| "none".into(), |p| p.sent_ms.to_string());
            let prev_state = previous.map_or("none", |p| p.state);
            log(&format!(
                "timing hex at_ms={at_ms} sent_ms={sent_ms} state={state} has_id={has_id} elapsed_s={elapsed_s} visible={visible} prev_sent_ms={prev_sent_ms} prev_state={prev_state}"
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
