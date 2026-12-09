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

/// Logs UI changes for the timing trace. An unknown Hex status colours `shown`
/// only once recording-related UI is up (a shown live meeting, a pending start
/// or a Hex recording), through `recording_status`; on its own, an idle
/// connection expiring and recovering must not toggle `shown` between Unknown
/// and none every stale window.
pub(super) fn observe_ui(s: &mut State) {
    let live = s.live.as_ref();
    let session = live.and_then(|live| live.session.as_ref()).map(|m| m.phase);
    let live = live.map(|live| live.phase);
    let shown = (nav::shown_live(s).is_some() || s.pending_recording_start() || s.hex_recording())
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

/// Builds a state whose timing lines are captured instead of written to the log.
#[cfg(test)]
fn timing_state(status: EngineState) -> State {
    let mut state = State::new();
    state.apply_event(super::Event::Hex(super::hex::Msg::Caps(
        status.version.clone(),
        Ok(std::collections::BTreeMap::new()),
    )));
    state.hex.status = Some(Ok(status));
    state.recording_timing.deferred = Some(Vec::new());
    state
}

/// The captured `timing ui` lines, in emission order.
#[cfg(test)]
fn ui_lines(state: &State) -> Vec<String> {
    state
        .recording_timing
        .deferred
        .as_deref()
        .unwrap_or_default()
        .iter()
        .filter(|line| line.starts_with("timing ui "))
        .cloned()
        .collect()
}

/// Applies a fresh Hex answer, as a finished recovery probe would.
#[cfg(test)]
fn apply_fresh(state: &mut State, status: EngineState) {
    state.apply_event(super::Event::Hex(super::hex::Msg::ObservedStatus((
        Instant::now(),
        Ok(status),
    ))));
}

/// What Hex reports while it is up and not recording.
#[cfg(test)]
fn idle_status() -> EngineState {
    let mut status = super::ask_switch_tests::hex_engine_recording();
    status.recording = None;
    status.meeting_state = "idle".into();
    status
}

#[test]
fn idle_expiry_and_recovery_do_not_flap_shown() {
    let mut state = timing_state(idle_status());
    observe_ui(&mut state);
    for _ in 0..3 {
        state.hex.connection.expire_for_tests();
        assert!(state.hex_status_unknown());
        observe_ui(&mut state);
        apply_fresh(&mut state, idle_status());
        assert!(!state.hex_status_unknown());
        observe_ui(&mut state);
    }
    let lines = ui_lines(&state);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("shown=none "), "{}", lines[0]);
    assert!(!lines.iter().any(|line| line.contains("shown=Unknown")));
}

#[test]
fn recording_expiry_still_shows_unknown() {
    let mut state = timing_state(super::ask_switch_tests::hex_engine_recording());
    observe_ui(&mut state);
    state.hex.connection.expire_for_tests();
    assert!(state.hex_recording());
    assert!(state.hex_status_unknown());
    observe_ui(&mut state);
    let lines = ui_lines(&state);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].contains("shown=Recording "), "{}", lines[0]);
    assert!(lines[1].contains("shown=Unknown "), "{}", lines[1]);
}
