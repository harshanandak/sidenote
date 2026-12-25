use super::{
    tests::{
        apply_recycle_event, hex_replies, hex_status, in_parent, next_recycle_event, runtime, tap,
        wait_recycle, write,
    },
    *,
};
use crate::ui::{hex::Msg, live, theme, updates};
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
    /// A dead microphone: it warns while recording and stops without speech.
    no_speech: bool,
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
            capture_interrupted: false,
            no_speech: self.no_speech,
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

    fn warning(&self) -> Option<sidenote_recorder::warning::TrackWarning> {
        let recording = matches!(
            *self.lock(),
            sidenote_recorder::RecorderStatus::Recording { .. }
        );
        (self.no_speech && recording)
            .then_some(sidenote_recorder::warning::TrackWarning::DigitalSilence)
    }
}

fn paused() -> (Runtime<State>, meeting_parts::Meeting) {
    let mut state = recording(false);
    state.hex_submit_scoped_stop(PART.into(), false);
    let mut rt = stopped(state);
    let meeting = rt.state.live.as_ref().unwrap().session.clone().unwrap();
    rt.update(|s, _| s.open_live());
    rt.settle_all();
    rt.frame(0.0);
    (rt, meeting)
}

/// Waits for a submitted Stop to settle into the paused session.
fn stopped(mut state: State) -> Runtime<State> {
    assert!(state.hex_stop_pending(), "{:?}", state.hex.error);
    state.hex_apply(Msg::ObservedStatus((
        Instant::now(),
        Ok(crate::ui::hex::notes_stop_tests::status(false)),
    )));
    receive_until(&mut state, |s| {
        s.live.as_ref().unwrap().phase == live::Phase::Paused
    });
    runtime(state)
}

/// A built-in recording in progress whose Stop reports `no_speech`.
fn recording(no_speech: bool) -> State {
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
        no_speech,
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
    state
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
fn end_keeps_parts_audio_and_notes_before_confirmed_delete() {
    {
        let _scoped = crate::test_paths::scoped();
        if in_parent("end_keeps_parts_audio_and_notes_before_confirmed_delete") {
            return;
        }
    }
    let (mut rt, meeting) = paused();
    let id = &meeting.id;
    let root = core::state_dir();
    let audio = core::meetings_dir().join(PART).join("audio.wav");
    fs::write(&audio, b"sample").unwrap();
    rt.state.live_notes = TextEdit::new(DRAFT);
    tap(&mut rt, &format!("more-live-{id}-button"));
    tap(&mut rt, "end-meeting");
    let saved = meeting_parts::read(&root, id).unwrap().unwrap();
    assert_eq!(saved.phase, meeting_parts::Phase::Ended);
    assert_eq!(saved.parts, meeting.parts);
    assert_eq!(fs::read(&audio).unwrap(), b"sample");
    assert_eq!(
        fs::read_to_string(meeting_parts::inputs(&root).join(id).join("notes.md")).unwrap(),
        DRAFT
    );
    ask(&mut rt, id);
    let release = tests::hold_recycle(&mut rt);
    tap(&mut rt, "delete-confirm");
    rt.state.filter = nav::Filter::Short;
    let active = hex_status("recording", PART);
    release.send(()).unwrap();
    wait_recycle(&mut rt);
    active.join().unwrap();
    assert!(rt.find("meeting-delete-error").is_some());
    assert!(rt.find("delete-confirm").is_some());
    assert!(meeting_parts::read(&root, id).unwrap().is_some());
    let idle = hex_status("idle", PART);
    tap(&mut rt, "delete-confirm");
    wait_recycle(&mut rt);
    idle.join().unwrap();
    assert!(meeting_parts::read(&root, id).unwrap().is_none());
    assert_eq!(fs::read(audio).unwrap(), b"sample");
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

    let recorder = hex_replies([("status", status("recording", Some(PART)))]);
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
    assert_eq!(rt.state.paused_delete_id(), Some(id.as_str()));
    assert!(rt.find(&format!("more-live-{id}-button")).is_some());
    assert!(rt.state.on_live());
}

fn toast(rt: &Runtime<State>) -> Option<&str> {
    rt.state.toast.as_ref().map(|(text, _)| text.as_str())
}

#[test]
fn a_recording_with_no_speech_moves_to_deleted_notes_with_undo() {
    if in_parent("a_recording_with_no_speech_moves_to_deleted_notes_with_undo") {
        return;
    }
    let mut state = recording(true);
    state.enable_delete_for_tests();
    state.hex_submit_scoped_stop(PART.into(), true);
    let mut rt = stopped(state);
    let root = core::state_dir();
    let id = rt
        .state
        .delete_ui
        .no_speech
        .clone()
        .expect("queued discard");
    assert!(!rt.state.live.as_ref().unwrap().generate_after_pause);

    let idle = hex_status("idle", PART);
    rt.update(|s, tx| assert!(s.discard_no_speech(tx)));
    assert_eq!(rt.state.deleting_meeting(), Some(id.as_str()));
    wait_recycle(&mut rt);
    idle.join().unwrap();
    assert_eq!(toast(&rt), Some(NO_SPEECH_DISCARDED));
    assert!(rt.state.live.is_none());
    assert!(meeting_parts::read(&root, &id).unwrap().is_none());

    tap(&mut rt, "delete-undo");
    wait_recycle(&mut rt);
    let restored = meeting_parts::read(&root, &id).unwrap().unwrap();
    assert_eq!(restored.parts[0].id, PART);
}

#[test]
fn a_discarded_recording_never_saves_a_request_for_notes() {
    if in_parent("a_discarded_recording_never_saves_a_request_for_notes") {
        return;
    }
    let mut state = recording(true);
    state.enable_delete_for_tests();
    state.hex_apply(Msg::Caps(
        "fixture".into(),
        Ok(Capabilities::from([
            (Feature::RecordStart, Support::Supported),
            (Feature::RecordStop, Support::Supported),
            (Feature::RecorderScopedStop, Support::Supported),
        ])),
    ));
    state.hex_submit_scoped_stop(PART.into(), true);
    receive_until(&mut state, |s| s.delete_ui.no_speech.is_some());
    let id = state.delete_ui.no_speech.clone().unwrap();
    let saved = core::meeting_completion::reopen(&core::state_dir(), &id, PART)
        .unwrap()
        .expect("scoped Stop saves a receipt");
    assert_eq!(saved.notes, core::meeting_completion::NotesIntent::Pause);
    assert!(!state.live.as_ref().unwrap().generate_after_pause);
}

#[test]
fn a_recording_with_no_speech_is_kept_when_it_may_matter() {
    if in_parent("a_recording_with_no_speech_is_kept_when_it_may_matter") {
        return;
    }
    let mut state = recording(true);
    state.enable_delete_for_tests();
    let recording = state.live.as_ref().unwrap().recording_id;
    assert!(state.request_no_speech_discard(recording));
    assert!(!state.request_no_speech_discard(recording + 1));

    state.hex.recorder_discard_no_speech = false;
    assert!(!state.request_no_speech_discard(recording));
    state.hex.recorder_discard_no_speech = true;

    state.live_notes = TextEdit::new(DRAFT);
    assert!(!state.request_no_speech_discard(recording));
    state.live_notes = TextEdit::default();

    let session = state.live.as_mut().unwrap().session.as_mut().unwrap();
    let part = session.parts[0].clone();
    session.parts.push(part);
    assert!(!state.request_no_speech_discard(recording));
    assert_eq!(state.delete_ui.no_speech, None);
}

#[test]
fn notes_typed_while_a_silent_recording_settles_keep_it() {
    if in_parent("notes_typed_while_a_silent_recording_settles_keep_it") {
        return;
    }
    let mut state = recording(true);
    state.enable_delete_for_tests();
    state.hex_submit_scoped_stop(PART.into(), true);
    let mut rt = stopped(state);
    assert!(rt.state.delete_ui.no_speech.is_some());
    rt.state.live_notes = TextEdit::new(DRAFT);
    rt.update(|s, tx| assert!(s.discard_no_speech(tx)));
    assert_eq!(rt.state.deleting_meeting(), None);
    assert_eq!(toast(&rt), Some(NO_SPEECH_KEPT));
    assert!(rt.state.live.is_some());
}

#[test]
fn a_silent_microphone_toasts_once_and_stays_in_the_status() {
    if in_parent("a_silent_microphone_toasts_once_and_stays_in_the_status") {
        return;
    }
    let mut rt = runtime(recording(true));
    rt.state.hex.native_live = rt.state.native_live_snapshot();
    rt.update(|s, tx| {
        assert!(s.warn_silent_microphone(tx));
        assert!(!s.warn_silent_microphone(tx));
    });
    assert!(toast(&rt).unwrap().starts_with("Microphone is silent"));
    let palette = theme::palette(false);
    assert_eq!(
        crate::ui::hex::short_status(&rt.state, palette),
        (palette.warn, "Microphone is silent".into())
    );
}
