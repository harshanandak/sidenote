use super::*;
use crate::ui::{self, live::Phase};
use sidenote::core::{
    self,
    meeting_delete::Eligibility,
    meeting_parts::{self, Meeting, Phase as SavedPhase, TerminalReason},
};
use std::fs;

const FIRST: &str = "100-1";
const NEXT: &str = "200-2";

fn is_parent() -> bool {
    let thread = thread::current();
    isolated_api_test(thread.name().unwrap().split_once("stop_tests::").unwrap().1)
}

fn isolate_poll(state: &mut State) {
    ui::updates::settings_fixture(state);
}

fn fixture() -> (Fixture, State) {
    let (api, mut state, _) = Fixture::start_idle();
    isolate_poll(&mut state);
    (api, state)
}

fn deliver(state: &mut State, event: Event) {
    state.events_tx.send(event).unwrap();
    poll(state);
}
/// Polls, then waits for the progress save it may queue, so tests can use the record's files.
fn poll(state: &mut State) {
    ui::poll(state, 0.0, &mut Tx::default());
    state.finish_progress();
}
fn observe(state: &mut State, sample: StatusSample) {
    state.hex_observed_event(sample);
    poll(state);
}
fn read_status(state: &State) -> StatusSample {
    sample_status(|| state.hex.engine.status_for_command())
}

fn report(api: &Fixture, state: &mut State, phase: &'static str, id: Option<&'static str>) {
    let mut data = api.data.lock().unwrap();
    data.meeting_state = Some(phase);
    data.id = id;
    drop(data);
    let sample = read_status(state);
    observe(state, sample);
}

fn manifest(id: &str, at: i64) {
    let folder = core::meetings_dir().join(id);
    fs::create_dir_all(&folder).unwrap();
    let body = json!({"status":"recording","duration_ms":1000,"created_at_ms":at});
    fs::write(folder.join("manifest.json"), body.to_string()).unwrap();
}

fn confirm(api: &Fixture, state: &mut State, id: &'static str) {
    manifest(id, 100);
    for _ in 0..2 {
        report(api, state, "recording", Some(id));
    }
    assert_recording(state, id);
    state.live.as_mut().unwrap().began -=
        crate::ui::live::START_WAIT + std::time::Duration::from_secs(1);
}

fn record(id: &str) -> Option<Meeting> {
    meeting_parts::read(&core::state_dir(), id).unwrap()
}
fn saved(id: &str) -> Meeting {
    record(id).unwrap()
}
fn draft(id: &str) -> core::Meeting {
    core::Meeting::load_pending(&meeting_parts::inputs(&core::state_dir()).join(id)).unwrap()
}

fn assert_recording(state: &State, id: &str) {
    assert_eq!(state.live.as_ref().unwrap().phase, Phase::Recording);
    let record = saved(id);
    assert_eq!(record.phase, SavedPhase::Recording);
    assert_eq!(record.terminal_reason, None);
}

fn assert_ended(id: &str) -> Meeting {
    let record = saved(id);
    assert_eq!(record.phase, SavedPhase::Ended);
    assert_eq!(record.terminal_reason, Some(TerminalReason::EndedInHex));
    assert_eq!(record.requested_parts, 0);
    assert_eq!(core::notes::status(id), None);
    record
}

#[test]
fn confirm_saves_the_record_with_a_full_poll_queue() {
    if is_parent() {
        return;
    }
    let (api, mut state) = fixture();
    manifest(FIRST, 100);
    report(&api, &mut state, "recording", Some(FIRST));
    for _ in 0..8 {
        state
            .events_tx
            .send(Event::SummaryWorkerProbed(false))
            .unwrap();
    }
    report(&api, &mut state, "recording", Some(FIRST));
    assert_recording(&state, FIRST);
}

#[test]
fn terminal_status_saves_end_and_preserves_linked_parts_and_notes() {
    if is_parent() {
        return;
    }
    for (phase, id, next, replacement) in [
        ("stopping", FIRST, NEXT, None),
        ("finishing", "210-2", "220-2", None),
        ("transcribing", "300-3", "310-3", None),
        ("idle", "400-4", "410-4", None),
        ("stopped", "420-4", "430-4", None),
        ("complete", "440-4", "450-4", None),
        ("finished", "460-4", "470-4", None),
        ("recording", "500-5", "510-5", Some("600-6")),
    ] {
        let (api, mut state) = fixture();
        confirm(&api, &mut state, id);
        let root = core::state_dir();
        let mut pending = saved(id);
        let since = chrono::Utc::now().timestamp_millis();
        pending.pending_start_ms = Some(since);
        pending.save(&root).unwrap();
        state.live.as_mut().unwrap().session = Some(pending);
        manifest(next, since);
        report(&api, &mut state, "recording", Some(next));
        let before = saved(id);
        assert_eq!(before.parts.len(), 2);
        let meeting = draft(id);
        let recording = Some(Eligibility::Recording);
        assert_eq!(state.live_delete_refusal(&meeting), recording);
        let folder = meeting_parts::inputs(&root).join(id);
        let text = "Synthetic notes\r\n";
        core::live::write_notes(&folder, text).unwrap();
        let old_live = state.live.as_ref().unwrap().recording_id;
        report(&api, &mut state, phase, replacement);
        let after = assert_ended(id);
        let live = state.live.as_ref().unwrap();
        if replacement.is_some() {
            assert_eq!(live.phase, Phase::Recording);
            assert_ne!(live.recording_id, old_live);
            assert!(live.session.is_none());
        } else {
            assert_eq!(live.phase, Phase::Paused);
            assert_eq!(live.recording_id, old_live);
        }
        assert_eq!(json!(after.parts), json!(before.parts));
        let notes = fs::read(folder.join(core::live::NOTES_FILE)).unwrap();
        assert_eq!(notes, text.as_bytes());
        assert_eq!(state.live_delete_refusal(&meeting), None);
        if let Some(replacement) = replacement {
            assert_eq!(recording_id(&state).as_deref(), Some(replacement));
            assert!(record(replacement).is_none());
            let blocker = "Stop the recording before installing.";
            assert_eq!(state.install_blocker(), Some(blocker));
        } else if phase == "idle" {
            assert!(state.live_close());
            drop(state);
            assert_reopens(&api, id, text.trim());
        }
        api.assert_stops(0);
    }
}

#[test]
fn inconclusive_samples_keep_the_confirmed_recording() {
    if is_parent() {
        return;
    }
    let (api, mut state) = fixture();
    manifest(FIRST, 100);
    for _ in 0..2 {
        report(&api, &mut state, "starting", Some(FIRST));
    }
    report(&api, &mut state, "idle", None);
    assert!(record(FIRST).is_none());
    confirm(&api, &mut state, FIRST);
    for (phase, id) in [
        ("unknown", None),
        ("paused", None),
        ("starting", Some(NEXT)),
        ("recording", None),
        ("recording", Some("")),
        ("recording", Some(FIRST)),
    ] {
        report(&api, &mut state, phase, id);
        poll(&mut state);
        assert_recording(&state, FIRST);
    }
    for reply in [None, Some(json!({"version": 5, "status": "status"}))] {
        {
            let mut data = api.data.lock().unwrap();
            data.status_timeout = reply.is_none();
            data.status_reply = reply;
            data.meeting_state = Some("idle");
            data.id = None;
        }
        let failed = read_status(&state);
        assert!(failed.1.is_err());
        observe(&mut state, failed);
        assert_recording(&state, FIRST);
    }
    api.data.lock().unwrap().status_reply = None;

    // Accept an otherwise valid reply whose request took longer than the freshness limit.
    state.hex.last_status_request = None;
    let (_, idle) = read_status(&state);
    observe(&mut state, (Instant::now() - Duration::from_secs(11), idle));
    assert!(state.hex_status_unknown());
    assert_recording(&state, FIRST);
    let older = read_status(&state);
    report(&api, &mut state, "recording", Some(FIRST));
    observe(&mut state, older);
    assert_eq!(recording_id(&state).as_deref(), Some(FIRST));
    assert_recording(&state, FIRST);
    api.assert_stops(0);
}

#[test]
fn local_pause_and_in_flight_resume_keep_their_own_outcomes() {
    if is_parent() {
        return;
    }
    let (api, mut state) = fixture();
    confirm(&api, &mut state, FIRST);
    state.meeting_pause();
    let deadline = Instant::now() + Duration::from_secs(5);
    while state.hex_record_busy() {
        let left = deadline.saturating_duration_since(Instant::now());
        let event = state.events_rx.recv_timeout(left).unwrap();
        deliver(&mut state, event);
    }
    let mut paused = saved(FIRST);
    assert_eq!(paused.phase, SavedPhase::Paused);
    assert_eq!(paused.terminal_reason, None);
    let since = chrono::Utc::now().timestamp_millis();
    paused.pending_start_ms = Some(since);
    paused.save(&core::state_dir()).unwrap();
    state.live.as_mut().unwrap().session = Some(paused);
    state.live.as_mut().unwrap().began = Instant::now();
    state.hex.start_observation = Some(StartObservation {
        requested_at: Instant::now(),
        recording_seen: false,
        resolved: None,
    });
    state.hex.record_busy = true;
    state.hex.start_command = Some(StartCommand {
        resume: false,
        sequence: 1,
        action: None,
        meeting: Some(FIRST.into()),
        recording: Some(state.live.as_ref().unwrap().recording_id),
        retired: false,
    });
    report(&api, &mut state, "idle", None);
    assert!(saved(FIRST).pending_start_ms.is_some());
    assert_eq!(saved(FIRST).terminal_reason, None);
    manifest(NEXT, since);
    report(&api, &mut state, "recording", Some(NEXT));
    report(&api, &mut state, "idle", None);
    let pending = saved(FIRST);
    assert_eq!(pending.phase, SavedPhase::Paused);
    assert!(pending.pending_start_ms.is_some());
    assert_eq!(pending.parts.len(), 1);
    deliver(
        &mut state,
        Event::Hex(Msg::StartDone(1, StartOutcome::Accepted)),
    );
    report(&api, &mut state, "recording", Some(NEXT));
    assert_recording(&state, FIRST);
    let result = Msg::StartDone(1, StartOutcome::Accepted);
    deliver(&mut state, Event::Hex(result));
    assert_recording(&state, FIRST);
    assert_eq!(saved(FIRST).parts.last().unwrap().id, NEXT);
    api.assert_stops(1);
}

#[test]
fn failed_save_retains_ownership_and_retries_only_a_matching_record() {
    if is_parent() {
        return;
    }
    for id in [FIRST, NEXT] {
        let (api, mut state) = fixture();
        confirm(&api, &mut state, id);
        let root = core::state_dir();
        let path = root.join("local/meeting-parts").join(format!("{id}.json"));
        let lock = path.with_extension("lock");
        state.finish_progress();
        fs::remove_file(&lock).unwrap();
        fs::create_dir(&lock).unwrap();
        report(&api, &mut state, "idle", None);
        poll(&mut state);
        assert_recording(&state, id);
        let error = "Could not save that the recording ended.";
        assert_eq!(state.hex.error, Some(error));
        fs::remove_dir(lock).unwrap();
        if id == FIRST {
            report(&api, &mut state, "idle", None);
            assert_eq!(state.live.as_ref().unwrap().phase, Phase::Paused);
            let ended = assert_ended(id);
            assert_eq!(state.hex.error, None);
            report(&api, &mut state, "idle", None);
            assert_eq!(json!(saved(id)), json!(ended));
        } else {
            let mut resumed = saved(id);
            resumed.resume(&root, "400-4", 1000).unwrap();
            report(&api, &mut state, "idle", None);
            assert_eq!(json!(saved(id)), json!(resumed));
            fs::remove_file(path).unwrap();
            report(&api, &mut state, "idle", None);
            assert!(record(id).is_none());
        }
        api.assert_stops(0);
    }
}

fn assert_reopens(api: &Fixture, id: &str, notes: &str) {
    let mut state = State::new();
    isolate_poll(&mut state);
    state.hex_apply(Msg::Installation(Installation::Incomplete, None));
    // Avoid a capabilities probe unrelated to the reopen.
    state.hex.caps_version = Some("test".into());
    report(api, &mut state, "idle", None);
    assert!(state.live.is_none());
    let meeting = draft(id);
    assert_eq!(state.live_delete_refusal(&meeting), None);
    assert_eq!(state.install_blocker(), None);
    state.meetings.push(meeting);
    state.select(id, &mut Tx::default());
    state.meeting_ui.tabs = false;
    ui::scene_agents(&mut state, &["codex"]);
    let mut rt = rune::Runtime::new(state, ui::view, (1334.0, 900.0), rune::Env::default());
    rt.settle_all();
    rt.frame(0.0);
    let elements = rt.elements();
    let shows = |text| elements.iter().any(|el| el.text.as_deref() == Some(text));
    assert!(!shows("Ended"));
    assert!(!shows("Recording ended outside Sidenote."));
    assert!(!shows("Writing notes"));
    assert!(rt.find("dock-recording-dot").is_none());
    assert!(rt.find("recording-live-dot").is_none());
    assert!(rt.find("meeting-generate").is_some());
    assert!(rt.state.parts_select());
    rt.state.live_notes = rune::TextEdit::new("Unsaved draft");
    let unsaved = "Save your meeting notes before installing.";
    assert_eq!(rt.state.install_blocker(), Some(unsaved));
    rt.state.live_notes = rune::TextEdit::new(notes);
    deliver(&mut rt.state, Event::SummaryWorkerProbed(true));
    let active = "Waiting for the meeting summary to finish.";
    assert_eq!(rt.state.install_blocker(), Some(active));
}

#[cfg(windows)]
#[test]
fn hex_idle_does_not_end_a_built_in_recording() {
    if is_parent() {
        return;
    }
    let (api, mut state) = fixture();
    confirm(&api, &mut state, FIRST);
    let native = Fixture::use_fake_native(&mut state);
    *native.status.lock().unwrap() = sidenote_recorder::RecorderStatus::Recording {
        id: sidenote_recorder::RecordingId::new(FIRST).unwrap(),
        started_at_ms: 100,
    };
    report(&api, &mut state, "idle", None);
    assert_recording(&state, FIRST);
}

#[cfg(windows)]
#[test]
fn a_built_in_recording_that_ends_itself_pauses_without_hex() {
    if is_parent() {
        return;
    }
    let (api, mut state) = fixture();
    confirm(&api, &mut state, FIRST);
    state.hex.status = None;
    Fixture::use_fake_native(&mut state);
    state.live_sync();
    assert_eq!(state.live.as_ref().unwrap().phase, Phase::Paused);
    let record = saved(FIRST);
    assert_eq!(record.phase, SavedPhase::Paused);
    assert_eq!(record.terminal_reason, None);
}
