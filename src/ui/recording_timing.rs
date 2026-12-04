use super::{
    State, hex,
    live::{Phase, RecordingStatus},
    nav,
};
use sidenote::{
    core::meeting_parts::Phase as SessionPhase, hex_engine::EngineState, listener::log,
};
use std::time::Instant;

#[derive(Default)]
pub(super) struct Last {
    origin: Option<Instant>,
    hex: Option<HexSample>,
    ui: Option<Ui>,
    pub(super) deferred: Option<Vec<String>>,
}

#[derive(Clone, Copy)]
struct HexSample {
    state: &'static str,
    has_id: bool,
    sent_ms: i128,
}

#[derive(PartialEq, Eq)]
struct Ui {
    shown: Option<RecordingStatus>,
    live: Option<Phase>,
    session: Option<SessionPhase>,
    visible: bool,
}

impl Last {
    // A request already in flight when logging starts can precede the reference.
    fn ms(&mut self, at: Instant) -> i128 {
        let origin = *self.origin.get_or_insert(at);
        at.saturating_duration_since(origin).as_millis() as i128
            - origin.saturating_duration_since(at).as_millis() as i128
    }

    pub(super) fn observe_hex(&mut self, status: &EngineState, sent: Instant) {
        let observed = (Instant::now(), chrono::Utc::now().timestamp_millis());
        if let Some(line) = self.hex_line(status, sent, observed) {
            self.emit(line);
        }
    }

    fn emit(&mut self, line: String) {
        if let Some(deferred) = &mut self.deferred {
            deferred.push(line);
        } else {
            log(&line);
        }
    }

    pub(super) fn flush(&mut self) {
        for line in self.deferred.take().into_iter().flatten() {
            log(&line);
        }
    }

    fn hex_line(
        &mut self,
        status: &EngineState,
        sent: Instant,
        (observed, at_ms): (Instant, i64),
    ) -> Option<String> {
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
        let sent_ms = self.ms(sent);
        let previous = self.hex.replace(HexSample {
            state,
            has_id,
            sent_ms,
        });
        if previous.is_some_and(|sample| sample.state == state && sample.has_id == has_id) {
            return None;
        }
        let elapsed_s = recording.and_then(|r| r.elapsed_seconds).unwrap_or(0);
        let prev_sent_ms = previous.map_or_else(|| "none".into(), |p| p.sent_ms.to_string());
        let prev_state = previous.map_or("none", |p| p.state);
        let mono_ms = self.ms(observed);
        let visible = hex::window_shown();
        Some(format!(
            "timing hex at_ms={at_ms} mono_ms={mono_ms} sent_ms={sent_ms} state={state} has_id={has_id} elapsed_s={elapsed_s} visible={visible} prev_sent_ms={prev_sent_ms} prev_state={prev_state}"
        ))
    }
}

pub(super) fn observe_ui(s: &mut State) {
    let live = s.live.as_ref();
    let session = live.and_then(|live| live.session.as_ref()).map(|m| m.phase);
    let live = live.map(|live| live.phase);
    let shown = (nav::shown_live(s).is_some()
        || s.pending_recording_start()
        || s.hex_recording()
        || s.hex_status_unknown())
    .then(|| nav::recording_status(s));
    let visible = hex::window_shown();
    let ui = Ui {
        shown,
        live,
        session,
        visible,
    };
    if s.recording_timing.ui.as_ref() != Some(&ui) {
        s.recording_timing.ui = Some(ui);
        let mono_ms = s.recording_timing.ms(Instant::now());
        let at_ms = chrono::Utc::now().timestamp_millis();
        let shown = shown.map_or_else(|| "none".into(), |status| format!("{status:?}"));
        let live = live.map_or_else(|| "none".into(), |phase| format!("{phase:?}"));
        let session = session.map_or_else(|| "none".into(), |phase| format!("{phase:?}"));
        s.recording_timing.emit(format!(
            "timing ui at_ms={at_ms} mono_ms={mono_ms} shown={shown} live={live} session={session} visible={visible}"
        ));
    }
}

#[test]
fn timing_bracket_survives_wall_clock_rollback() {
    use std::time::Duration;
    let mut last = Last::default();
    let mut status = super::ask_switch_tests::hex_engine_recording();
    let sent = Instant::now();
    let delay = Duration::from_millis(20);
    let first = last.hex_line(&status, sent, (sent + delay, 1000)).unwrap();
    status.meeting_state = "stopping".into();
    let stop = sent + Duration::from_millis(100);
    let line = last.hex_line(&status, stop, (stop + delay, 900)).unwrap();
    assert!(first.contains("at_ms=1000 mono_ms=20 sent_ms=0 "));
    assert!(line.contains("at_ms=900 mono_ms=120 sent_ms=100 "));
    assert!(line.ends_with("prev_sent_ms=0 prev_state=recording"));
}
