use super::{
    tests::{
        apply_recycle_event, hex_replies, hex_status, in_parent, next_recycle_event, runtime, tap,
        wait_recycle, write,
    },
    *,
};
use crate::ui::{hex::Msg, live, updates};
use rune::{Runtime, TextEdit};
use serde_json::{Value, json};
use sidenote::{
    core::meeting_parts,
    hex_engine::{Capabilities, Feature, HexEngine, HexError, PROTOCOL, Support, sample_status},
};
use std::{fs, sync::Arc, time::Instant};

const PART: &str = "100-1";
const DRAFT: &str = "Synthetic agenda with the latest edit.";

fn status(state: &str, id: Option<&str>) -> Value {
    json!({"version": PROTOCOL, "status": "status", "app_version": "fixture", "model": {},
        "capture": {"state": "idle"}, "meeting": {"state": state, "id": id, "elapsed_seconds": 60}})
}

fn receive_until(state: &mut State, ready: impl Fn(&State) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while !ready(state) {
        let event = state
            .events_rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("fake recorder reply");
        state.apply_event(event);
    }
}

struct PausedBackend {
    status: std::sync::Mutex<sidenote_recorder::RecorderStatus>,
}

impl PausedBackend {
    fn lock(&self) -> std::sync::MutexGuard<'_, sidenote_recorder::RecorderStatus> {
        self.status
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }
}

impl sidenote_recorder::RecorderBackend for PausedBackend {
    fn kind(&self) -> sidenote_recorder::BackendKind {
        sidenote_recorder::BackendKind::Native
    }

    fn availability(&self) -> sidenote_recorder::Availability {
        sidenote_recorder::Availability::Ready
    }

    fn start(
        &self,
        _request: &sidenote_recorder::StartRequest,
    ) -> Result<sidenote_recorder::RecordingId, sidenote_recorder::RecorderError> {
        let id = sidenote_recorder::RecordingId::new(PART).unwrap();
        *self.lock() = sidenote_recorder::RecorderStatus::Recording {
            id: id.clone(),
            started_at_ms: 100,
        };
        Ok(id)
    }

    fn stop(
        &self,
        id: &sidenote_recorder::RecordingId,
    ) -> Result<sidenote_recorder::StopReport, sidenote_recorder::RecorderError> {
        *self.lock() = sidenote_recorder::RecorderStatus::Idle;
        Ok(sidenote_recorder::StopReport {
            id: id.clone(),
            duration_ms: Some(60_000),
        })
    }

    fn status(
        &self,
    ) -> Result<sidenote_recorder::RecorderStatus, sidenote_recorder::RecorderError> {
        Ok(self.lock().clone())
    }

    fn levels(
        &self,
    ) -> Result<Option<sidenote_recorder::Levels>, sidenote_recorder::RecorderError> {
        Ok(None)
    }
}

fn paused() -> (Runtime<State>, meeting_parts::Meeting) {
    crate::test_paths::isolate();
    crate::ui::hex::SKIP_INSTALL_DETECT.set(true);
    write(
        &core::meetings_dir().join(PART).join("manifest.json"),
        json!({"status":"complete","created_at_ms":100,"duration_ms":60000}),
    );
    let mut state = State::new();
    updates::settings_fixture(&mut state);
    state.listener_probed(
        Some(sidenote::updates::ListenerStatus {
            ready: true,
            ..Default::default()
        }),
        None,
    );
    state.hex_apply(Msg::Caps(
        "fixture".into(),
        Ok(Capabilities::from([
            (Feature::RecordStart, Support::Supported),
            (Feature::RecordStop, Support::Supported),
        ])),
    ));
    state.hex.native_recorder = Some(Arc::new(PausedBackend {
        status: std::sync::Mutex::new(sidenote_recorder::RecorderStatus::Recording {
            id: sidenote_recorder::RecordingId::new(PART).unwrap(),
            started_at_ms: 100,
        }),
    }));
    state.hex_apply(Msg::ObservedStatus((
        Instant::now(),
        Ok(crate::ui::hex::notes_stop_tests::status(false)),
    )));
    state.hex_record_start();
    receive_until(&mut state, |s| !s.hex_record_busy());
    state.hex_apply(Msg::ObservedStatus((
        Instant::now(),
        Ok(crate::ui::hex::notes_stop_tests::status(true)),
    )));
    receive_until(&mut state, State::hex_recording);
    state.parts_sync();
    state.hex_submit_scoped_stop(PART.into(), false);
    assert!(state.hex_stop_pending(), "{:?}", state.hex.error);
    state.hex_apply(Msg::ObservedStatus((
        Instant::now(),
        Ok(crate::ui::hex::notes_stop_tests::status(false)),
    )));
    receive_until(&mut state, |s| {
        s.live.as_ref().unwrap().phase == live::Phase::Paused
    });
    let meeting = state.live.as_ref().unwrap().session.clone().unwrap();
    let mut rt = runtime(state);
    rt.update(|s, _| s.open_live());
    rt.settle_all();
    rt.frame(0.0);
    (rt, meeting)
}

fn ask(rt: &mut Runtime<State>, id: &str) {
    tap(rt, &format!("more-live-{id}-button"));
    tap(rt, "delete-meeting");
}

fn making_with_job(rt: &mut Runtime<State>, id: &str, state: sidenote::core::notes::JobState) {
    let mut job = sidenote::core::notes::StatusDetail::queued();
    job.state = state;
    rt.state.ai_notes.jobs.insert(id.to_owned(), job);
    rt.update(|s, _| s.live.as_mut().unwrap().phase = live::Phase::Making);
    rt.settle_all();
    rt.frame(0.0);
}

#[test]
fn paused_page_saves_before_recycle_and_undo_restores_session() {
    if in_parent("paused_page_saves_before_recycle_and_undo_restores_session") {
        return;
    }
    let (mut rt, meeting) = paused();
    let id = &meeting.id;
    let root = core::state_dir();
    let file = meeting_parts::inputs(&root).join(id).join("notes.md");
    rt.state.live_notes = TextEdit::new(DRAFT);
    ask(&mut rt, id);
    tap(&mut rt, "delete-cancel");
    assert!(rt.state.on_live());
    assert_eq!(rt.state.live_notes.text, DRAFT);
    assert!(meeting_parts::read(&root, id).unwrap().is_some());

    fs::create_dir(&file).unwrap();
    ask(&mut rt, id);
    tap(&mut rt, "delete-confirm");
    assert!(rt.find("meeting-delete-error").is_some());
    assert!(rt.state.delete_ui.pending.is_none());
    assert_eq!(rt.state.live_notes.text, DRAFT);
    tests::assert_refusal_log(
        id,
        &[("ui", "unsaved_notes", "paused_notes_flush", "target")],
    );
    fs::remove_dir(&file).unwrap();

    let active = hex_status("recording", PART);
    tap(&mut rt, "delete-confirm");
    wait_recycle(&mut rt);
    active.join().unwrap();
    assert!(rt.state.on_live());
    assert!(rt.find("meeting-delete-error").is_some());
    assert_eq!(fs::read_to_string(&file).unwrap(), DRAFT);

    rt.state.live_notes.insert(" Keep this too.");
    let latest = rt.state.live_notes.text.clone();
    rt.state.live_flush();
    let idle = hex_status("idle", PART);
    tap(&mut rt, "delete-confirm");
    wait_recycle(&mut rt);
    idle.join().unwrap();
    assert!(rt.state.live.is_none());
    assert!(rt.state.live_notes.text.is_empty());
    assert!(rt.find("meeting-resume").is_none());
    assert!(meeting_parts::read(&root, id).unwrap().is_none());

    let recorder = hex_replies([("status", status("recording", Some(PART)))], || {});
    let late = sample_status(|| HexEngine::new().status());
    recorder.join().unwrap();
    rt.state.hex_apply(Msg::ObservedStatus(late));
    rt.state.open_live();
    assert!(rt.state.live.is_none());
    let mut reopened = State::new();
    reopened.parts_sync();
    assert!(reopened.live.is_none());

    tap(&mut rt, "delete-undo");
    wait_recycle(&mut rt);
    let restored = meeting_parts::read(&root, id).unwrap().unwrap();
    assert_eq!(restored.phase, meeting_parts::Phase::Paused);
    assert_eq!(restored.start_ms(), meeting.start_ms());
    assert_eq!(restored.parts[0].id, PART);
    assert_eq!(fs::read_to_string(file).unwrap(), latest);
    reopened = State::new();
    reopened.parts_sync();
    assert!(reopened.on_live());
    assert_eq!(reopened.live_notes.text, latest);
}

#[test]
fn list_delete_after_switch_keeps_the_other_paused_meeting() {
    if in_parent("list_delete_after_switch_keeps_the_other_paused_meeting") {
        return;
    }
    let (mut rt, meeting) = paused();
    let root = core::state_dir();
    let start = meeting.start_ms().unwrap() - 60_000;
    let mut other = meeting_parts::Meeting::begin(&root, "200-2", start).unwrap();
    other.pause(&root).unwrap();
    let other_notes = "Synthetic notes from the other meeting.";
    let inputs = meeting_parts::inputs(&root);
    fs::write(inputs.join(&other.id).join("notes.md"), other_notes).unwrap();
    rt.state.meetings = core::scan_catalog(&root, &core::meetings_dir(), &core::peers_dir()).0;
    rt.state.live_notes = TextEdit::new(DRAFT);
    rt.update(|s, _| s.go_meetings());
    rt.settle_all();
    rt.frame(0.0);
    tap(&mut rt, &format!("more-row-{}-button", meeting.id));
    tap(&mut rt, "delete-meeting");

    // These summary submissions have finished their work and still have UI replies pending.
    let request = Arc::new(());
    rt.state
        .pending_notes_submissions
        .insert(meeting.id.clone(), (request.clone(), 1));
    rt.state
        .pending_notes_submissions
        .insert(other.id.clone(), (Arc::new(()), 1));
    let api = hex_status("idle", PART);
    tap(&mut rt, "delete-confirm");
    assert!(rt.state.delete_ui.pending.is_some());
    // Wait for the real completion, then switch pages before letting the UI apply it.
    let completed = next_recycle_event(&mut rt.state);
    api.join().unwrap();
    let Event::MeetingRecycle {
        result: RecycleResult::Deleted(transaction),
        ..
    } = &completed
    else {
        panic!("list deletion did not recycle the paused meeting");
    };
    let transaction = transaction.clone();
    rt.update(|s, tx| {
        s.select(&other.id, tx);
        assert!(s.parts_select());
        s.open_live();
    });
    apply_recycle_event(&mut rt, completed);

    assert!(!rt.state.pending_notes_submissions.contains_key(&meeting.id));
    rt.state.apply_event(Event::Hex(Msg::NotesRequested {
        id: meeting.id.clone(),
        request,
        result: Err(HexError::Timeout),
    }));
    assert!(rt.state.pending_notes_submissions.contains_key(&other.id));
    assert!(meeting_parts::read(&root, &meeting.id).unwrap().is_none());
    let live = rt.state.live.as_ref().unwrap();
    assert_eq!(live.session.as_ref().unwrap().id, other.id);
    assert_eq!(live.phase, live::Phase::Paused);
    assert_eq!(rt.state.live_notes.text, other_notes);
    assert!(rt.state.on_live());
    assert!(rt.find("meeting-resume").is_none());
    assert!(rt.find("meeting-generate").is_none());

    rt.update(|s, _| s.restore_deleted(&transaction));
    wait_recycle(&mut rt);
    assert_eq!(
        fs::read_to_string(inputs.join(&meeting.id).join("notes.md")).unwrap(),
        DRAFT
    );
}

#[test]
fn failed_making_page_shows_delete_menu_and_delete_closes_live_page() {
    if in_parent("failed_making_page_shows_delete_menu_and_delete_closes_live_page") {
        return;
    }
    let (mut rt, meeting) = paused();
    let id = meeting.id.clone();
    making_with_job(
        &mut rt,
        &id,
        sidenote::core::notes::JobState::BackendError {
            next_try_ms: None,
            exit: None,
        },
    );
    assert_eq!(rt.state.paused_delete_id(), Some(id.as_str()));
    assert!(rt.find(&format!("more-live-{id}-button")).is_some());

    ask(&mut rt, &id);
    let idle = hex_status("idle", PART);
    tap(&mut rt, "delete-confirm");
    wait_recycle(&mut rt);
    idle.join().unwrap();

    assert!(rt.state.live.is_none());
    assert!(!rt.state.on_live());
    assert!(rt.state.live_notes.text.is_empty());
    assert!(rt.find("live").is_none());
    assert!(rt.find(&format!("more-live-{id}-button")).is_none());
    assert!(
        meeting_parts::read(&core::state_dir(), &id)
            .unwrap()
            .is_none()
    );
}

#[test]
fn making_page_hides_delete_menu_while_notes_are_being_written() {
    if in_parent("making_page_hides_delete_menu_while_notes_are_being_written") {
        return;
    }
    let (mut rt, meeting) = paused();
    let id = meeting.id.clone();
    making_with_job(&mut rt, &id, sidenote::core::notes::JobState::Running);
    assert_eq!(rt.state.paused_delete_id(), None);
    assert!(rt.find(&format!("more-live-{id}-button")).is_none());
    assert!(rt.state.on_live());
}
