use super::{
    tests::{hex_replies, hex_status, in_parent, runtime, tap, wait_recycle, write},
    *,
};
use crate::ui::{hex::Msg, live, updates};
use rune::{Runtime, TextEdit};
use serde_json::{Value, json};
use sidenote::{
    core::meeting_parts,
    hex_engine::{Capabilities, Feature, HexEngine, PROTOCOL, Support, sample_status},
};
use std::{fs, time::Instant};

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
    let done = json!({"version": PROTOCOL, "status": "done", "changed": true});
    let api = hex_replies(
        [
            ("status", status("idle", None)),
            ("meeting-record", done.clone()),
            ("status", status("recording", Some(PART))),
            ("status", status("recording", Some(PART))),
            ("meeting-stop", done),
            ("status", status("idle", None)),
        ],
        || {},
    );
    let idle = sample_status(|| HexEngine::new().status());
    state.hex_apply(Msg::ObservedStatus(idle));
    state.hex_record_start();
    receive_until(&mut state, State::hex_recording);
    state.meeting_pause();
    assert!(state.hex_stop_pending(), "{:?}", state.hex.error);
    receive_until(&mut state, |s| {
        s.live.as_ref().unwrap().phase == live::Phase::Paused
    });
    api.join().unwrap();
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
