use super::*;
use crate::ui::{live::Phase, theme, view};
use rune::{Env, Key, KeyEvent, Runtime, text::TextSystem};
use sidenote::{core::meeting_parts, updates::ListenerStatus};
#[path = "paused_lifecycle.rs"]
mod paused_lifecycle;
#[path = "start_outcome.rs"]
mod start_outcome;

const WIDE: (f32, f32) = (1334.0, 900.0);
const PHONE: (f32, f32) = (390.0, 844.0);
fn runtime(state: State, size: (f32, f32), dark: bool) -> Runtime<State> {
    let mut rt = Runtime::with_text(
        state,
        view,
        size,
        Env::default(),
        TextSystem::new(theme::fonts(), (theme::SANS, "Inter")),
    );
    rt.set_system_dark(dark);
    rt.settle_all();
    rt.frame(0.0);
    rt
}
fn tap(rt: &mut Runtime<State>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.2);
}
fn element(rt: &Runtime<State>, key: &str) -> rune::ElementInfo {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("missing {key}"))
}
fn type_text(rt: &mut Runtime<State>, text: &str) {
    rt.key(KeyEvent {
        key: Key::Text(text.into()),
        mods: rune::Mods::default(),
    });
    rt.frame(0.2);
}
fn click_new(rt: &mut Runtime<State>) {
    tap(rt, crate::ui::nav::TITLEBAR_NEW_MEETING);
}
fn dismiss_new_notice(rt: &mut Runtime<State>) {
    assert!(rt.find("titlebar-listener-error-popover-content").is_some());
    rt.on_key = crate::ui::spec().on_key;
    rt.key(Key::Escape.into());
    rt.frame(0.2);
    assert!(rt.find("titlebar-listener-error-popover-content").is_none());
    assert!(!rt.state.drawer_open.get());
    tap(rt, "recording-open");
}
fn fixture_runtime() -> (Fixture, Runtime<State>) {
    fixture_runtime_at(WIDE, false)
}

#[test]
fn titlebar_new_meeting_and_annotation_are_reachable_at_390() {
    if isolated_api_test("start::titlebar_new_meeting_and_annotation_are_reachable_at_390") {
        return;
    }
    let (api, mut rt) = fixture_runtime_at(PHONE, false);
    rt.update(|s, _| {
        s.config.features.annotations = true;
        crate::ui::annotations::scene(s, "annotations-empty");
    });
    rt.frame(0.2);
    let (x, y) = rt.find("new-annotation").unwrap();
    rt.pointer_move(x, y);
    assert_eq!(rt.cursor(), rune::Cursor::Pointer);
    assert!(element(&rt, "new-annotation").focusable);
    assert!(element(&rt, crate::ui::nav::TITLEBAR_NEW_MEETING).focusable);
    click_new(&mut rt);
    wait_starts(&api, 1);
    finish_busy(&mut rt);
}
fn fixture_runtime_at(size: (f32, f32), dark: bool) -> (Fixture, Runtime<State>) {
    let (api, mut state, _) = Fixture::start_idle();
    crate::ui::updates::settings_fixture(&mut state);
    state.listener_probed(
        Some(ListenerStatus {
            ready: true,
            ..Default::default()
        }),
        None,
    );
    let idle = command_status_sample(&state);
    state.hex_apply(Msg::ObservedStatus(idle));
    (api, runtime(state, size, dark))
}

#[test]
fn held_blocked_home_new_does_not_start_on_release() {
    if isolated_api_test("start::held_blocked_home_new_does_not_start_on_release") {
        return;
    }
    check_held_blocked_new(State::go_home, PHONE);
}

#[test]
fn held_blocked_meetings_list_new_does_not_start_on_release() {
    if isolated_api_test("start::held_blocked_meetings_list_new_does_not_start_on_release") {
        return;
    }
    check_held_blocked_new(State::go_meetings, WIDE);
}

fn check_held_blocked_new(go_to_page: fn(&mut State), size: (f32, f32)) {
    let (api, mut rt) = fixture_runtime_at(size, false);
    api.data.lock().unwrap().start_records = false;
    let key = crate::ui::nav::TITLEBAR_NEW_MEETING;
    rt.update(|s, _| {
        go_to_page(s);
        s.listener_probed(
            Some(ListenerStatus {
                preparing: true,
                ..Default::default()
            }),
            None,
        );
    });
    rt.frame(0.0);
    assert_eq!(
        element(&rt, key).help.as_deref(),
        Some("Checking the meeting listener")
    );
    let (x, y) = rt.find(key).unwrap();
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    assert_eq!(rt.take_titlebar_action(), None);

    rt.update(|s, _| s.listener_finished(Ok(())));
    rt.frame(0.0);
    assert_eq!(element(&rt, key).label.as_deref(), Some("New meeting"));
    let (x, y) = rt.find(key).unwrap();
    rt.pointer_up(x, y);
    rt.frame(0.2);
    assert!(
        !rt.state.hex_record_busy(),
        "releasing a press begun on blocked New queued a recording command"
    );
    assert_eq!(api.data.lock().unwrap().starts, 0);

    click_new(&mut rt);
    assert_eq!(rt.take_titlebar_action(), None);
    wait_starts(&api, 1);
    assert_eq!(api.data.lock().unwrap().starts, 1);
}

fn finish_busy(rt: &mut Runtime<State>) {
    let until = Instant::now() + Duration::from_secs(15);
    while rt.state.hex_record_busy() {
        let event = rt
            .state
            .events_rx
            .recv_timeout(until.saturating_duration_since(Instant::now()))
            .expect("Hex command completion");
        rt.update(|s, _| s.apply_event(event));
    }
    rt.frame(0.2);
}
fn observed(rt: &mut Runtime<State>) {
    let until = Instant::now() + Duration::from_secs(15);
    loop {
        let event = rt
            .state
            .events_rx
            .recv_timeout(until.saturating_duration_since(Instant::now()))
            .expect("Hex status after the command reply");
        let hit = matches!(&event, Event::Hex(Msg::ObservedStatus(_)));
        rt.update(|s, _| s.apply_event(event));
        if hit {
            break;
        }
    }
    rt.frame(0.2);
}
fn deliver_status(rt: &mut Runtime<State>) {
    let sample = command_status_sample(&rt.state);
    rt.update(|s, _| s.hex_apply(Msg::ObservedStatus(sample)));
    rt.frame(0.2);
}
fn begin_idle(rt: &mut Runtime<State>) {
    click_new(rt);
    finish_busy(rt);
    observed(rt);
    deliver_status(rt);
}

fn miss_poll(api: &Fixture, rt: &mut Runtime<State>) {
    api.data.lock().unwrap().status_timeout = true;
    let sample = sample_status(|| rt.state.hex.engine.status_for_command());
    api.data.lock().unwrap().status_timeout = false;
    assert!(matches!(sample.1, Err(HexError::Timeout)));
    rt.update(|s, _| s.hex_apply(Msg::ObservedStatus(sample)));
    rt.frame(0.2);
}
fn write_notes(rt: &mut Runtime<State>, text: &str) {
    tap(rt, "live-notes-input");
    type_text(rt, text);
    assert_eq!(rt.state.live_notes.text, text);
}
fn no_running_controls(rt: &Runtime<State>) {
    for key in [
        "meeting-pause",
        "meeting-resume",
        "meeting-generate",
        "hex-pause",
        "hex-stop",
    ] {
        assert!(rt.find(key).is_none(), "{key} shown before ownership");
    }
}
fn start_fixture(api: &Fixture, state: &'static str, id: Option<&'static str>) {
    let mut data = api.data.lock().unwrap();
    data.start_records = false;
    data.meeting_state = Some(state);
    data.id = id;
}
fn session(rt: &Runtime<State>) -> meeting_parts::Meeting {
    rt.state
        .live
        .as_ref()
        .and_then(|live| live.session.clone())
        .expect("meeting session")
}
fn expire_pending(rt: &mut Runtime<State>) {
    rt.update(|s, _| {
        let m = s
            .live
            .as_mut()
            .and_then(|live| live.session.as_mut())
            .unwrap();
        m.pending_start_ms = Some(chrono::Utc::now().timestamp_millis() - 26_000);
        let root = sidenote::core::state_dir();
        m.save(&root).unwrap();
        if m.parts.is_empty() {
            m.write_view(&root).unwrap();
        }
    });
}

#[test]
fn recording_without_id_keeps_safety_stop() {
    if isolated_api_test("start::recording_without_id_keeps_safety_stop") {
        return;
    }
    let (api, mut rt) = fixture_runtime();
    start_fixture(&api, "idle", None);
    begin_idle(&mut rt);
    let first = session(&rt).id;
    rt.update(|s, _| s.new_meeting());
    finish_busy(&mut rt);
    assert_eq!(api.data.lock().unwrap().starts, 1);
    assert_eq!(session(&rt).id, first);
    rt.update(|s, _| s.go_meetings());
    rt.frame(0.2);
    assert!(element(&rt, "recording-open").focusable);
    assert!(rt.find("hex-stop").is_none());
    tap(&mut rt, "recording-open");
    write_notes(&mut rt, "notes before an idless recording");
    start_fixture(&api, "starting", None);
    deliver_status(&mut rt);
    assert_eq!(rt.state.live.as_ref().unwrap().phase, Phase::Starting);
    no_running_controls(&rt);
    start_fixture(&api, "recording", None);
    deliver_status(&mut rt);
    assert_eq!(session(&rt).id, first);
    assert!(session(&rt).pending_start_ms.is_some());
    assert_eq!(
        element(&rt, "recording-open").label.as_deref(),
        Some("Recording 0:01. Open the live meeting")
    );
    assert!(rt.find("recording-live-dot").is_some());
    assert!(element(&rt, "hex-stop").focusable);
    expire_pending(&mut rt);
    deliver_status(&mut rt);
    assert!(session(&rt).pending_start_ms.is_some());
    assert!(!rt.state.hex_status_unknown() && rt.find("hex-error").is_none());
    assert!(rt.state.hex_recording());
    miss_poll(&api, &mut rt);
    assert!(session(&rt).pending_start_ms.is_some());
    start_fixture(&api, "idle", None);
    deliver_status(&mut rt);
    assert_eq!(
        rt.state.hex.error,
        Some("Hex recorded, but Sidenote could not identify the meeting.")
    );
    let root = sidenote::core::state_dir();
    let notes = meeting_parts::inputs(&root).join(&first).join("notes.md");
    wait_for_retirement(&mut rt, &notes);
    let saved = meeting_parts::read(&root, &first).unwrap().unwrap();
    assert!(saved.pending_start_ms.is_none() && saved.parts.is_empty());
    assert_eq!(
        std::fs::read_to_string(notes).unwrap(),
        "notes before an idless recording"
    );
    start_fixture(&api, "recording", None);
    deliver_status(&mut rt);
    assert!(!rt.state.hex_status_unknown() && rt.find("hex-error").is_none());
    assert!(element(&rt, "hex-stop").focusable);
    tap(&mut rt, "hex-stop");
    finish_busy(&mut rt);
    api.assert_stops(1);
    assert!(rt.state.live.is_none());
    assert_no_finish_words(&rt);
}
#[test]
fn confirmed_recording_without_timing_attaches_after_invalid_id() {
    if isolated_api_test("start::confirmed_recording_without_timing_attaches_after_invalid_id") {
        return;
    }
    let (api, mut rt) = fixture_runtime();
    start_fixture(&api, "idle", None);
    begin_idle(&mut rt);
    write_notes(&mut rt, "exact notes without recorder timing");
    let before = session(&rt);
    let pending = before.pending_start_ms.unwrap();
    {
        let mut data = api.data.lock().unwrap();
        data.meeting_state = Some("recording");
        data.id = Some("bad");
        data.omit_elapsed = true;
    }
    deliver_status(&mut rt);
    assert!(session(&rt).pending_start_ms.is_some());
    assert!(session(&rt).parts.is_empty());
    assert!(element(&rt, "hex-stop").focusable);
    hex_complete("300-3", pending, 1000);
    api.data.lock().unwrap().id = Some("300-3");
    deliver_status(&mut rt);
    let after = session(&rt);
    assert_eq!(after.id, before.id);
    assert_eq!(after.pending_start_ms, None);
    assert_eq!(after.parts.len(), 1);
    assert_eq!(
        (after.parts[0].id.as_str(), after.parts[0].started_ms),
        ("300-3", pending)
    );
    assert_eq!(
        rt.state.live_notes.text,
        "exact notes without recorder timing"
    );
    assert_eq!(rt.state.live.as_ref().unwrap().phase, Phase::Recording);
    assert!(element(&rt, "meeting-pause").focusable);
    rt.update(|s, _| s.go_meetings());
    rt.frame(0.2);
    assert!(element(&rt, "hex-pause").focusable);
    assert!(rt.find("hex-stop").is_none());
}
#[test]
fn pending_resume_expires_after_fresh_idle() {
    if isolated_api_test("start::pending_resume_expires_after_fresh_idle") {
        return;
    }
    let (api, mut rt) = fixture_runtime();
    api.data.lock().unwrap().start_records = false;
    let root = sidenote::core::state_dir();
    let now = chrono::Utc::now().timestamp_millis();
    let mut saved = meeting_parts::Meeting::pending(&root, now - 60_000).unwrap();
    saved.resume(&root, "100-1", now - 60_000).unwrap();
    saved.pause(&root).unwrap();
    let folder = meeting_parts::inputs(&root).join(&saved.id);
    sidenote::core::live::write_notes(&folder, "old exact notes").unwrap();
    let meeting_id = saved.id.clone();
    rt.update(|s, _| {
        s.selected = Some(meeting_id.clone());
        s.meeting_resume();
        s.open_live();
    });
    finish_busy(&mut rt);
    observed(&mut rt);
    deliver_status(&mut rt);
    assert!(session(&rt).pending_start_ms.is_some());
    expire_pending(&mut rt);
    deliver_status(&mut rt);
    let after = session(&rt);
    assert_eq!(after.id, meeting_id);
    assert_eq!(after.pending_start_ms, None);
    assert_eq!(after.parts.len(), 1);
    assert_eq!(after.parts[0].id, "100-1");
    assert_eq!(rt.state.live_notes.text, "old exact notes");
    assert_eq!(rt.state.live.as_ref().unwrap().phase, Phase::Paused);
    assert!(element(&rt, "meeting-resume").focusable);
    assert!(element(&rt, "meeting-generate").focusable);
    assert_eq!(api.data.lock().unwrap().starts, 1);
}

#[test]
fn failed_resume_retirement_keeps_the_saved_marker_until_retry() {
    if isolated_api_test("start::failed_resume_retirement_keeps_the_saved_marker_until_retry") {
        return;
    }
    let (api, mut rt) = fixture_runtime();
    let id = restore_paused(&mut rt);
    let release = hold_start(&api, true, false, "idle");
    tap(&mut rt, "meeting-resume");
    let pending = session(&rt).pending_start_ms.unwrap();
    let root = sidenote::core::state_dir();
    let lock = root.join("local/meeting-parts").join(format!("{id}.lock"));
    std::fs::remove_file(&lock).unwrap();
    std::fs::create_dir(&lock).unwrap();
    release.send(()).unwrap();
    finish_busy(&mut rt);
    assert_eq!(session(&rt).pending_start_ms, Some(pending));
    assert_eq!(
        meeting_parts::read(&root, &id)
            .unwrap()
            .unwrap()
            .pending_start_ms,
        Some(pending)
    );
    assert_eq!(rt.state.live.as_ref().unwrap().phase, Phase::Paused);
    assert!(rt.find("hex-retirement-retry").is_some());

    std::fs::remove_dir(&lock).unwrap();
    tap(&mut rt, "hex-retirement-retry");
    let saved = meeting_parts::read(&root, &id).unwrap().unwrap();
    assert_eq!(saved.pending_start_ms, None);
    assert_eq!(
        (saved.parts.len(), saved.parts[0].id.as_str()),
        (1, "100-1")
    );
    assert_eq!(session(&rt).pending_start_ms, None);
    assert_eq!(rt.state.live_notes.text, "matrix old notes");
    assert!(rt.find("hex-retirement-retry").is_none());
    assert_eq!(api.data.lock().unwrap().starts, 1);
}
#[test]
fn late_start_error_preserves_attached_recording_and_notes() {
    if isolated_api_test("start::late_start_error_preserves_attached_recording_and_notes") {
        return;
    }
    let (api, mut rt) = fixture_runtime();
    let release = hold_start(&api, false, false, "starting");
    {
        let mut data = api.data.lock().unwrap();
        data.start_reply = Some((504, String::new()));
        data.id = Some("300-3");
    }
    click_new(&mut rt);
    deliver_status(&mut rt);
    write_notes(&mut rt, "notes before the late error");
    let before = session(&rt).id;
    hex_complete("300-3", session(&rt).pending_start_ms.unwrap(), 1000);
    api.data.lock().unwrap().meeting_state = Some("recording");
    deliver_status(&mut rt);
    release.send(()).unwrap();
    finish_busy(&mut rt);
    assert_eq!(rt.state.hex.error, Some("Hex did not answer in time."));
    deliver_status(&mut rt);
    let after = session(&rt);
    assert_eq!(after.id, before);
    assert_eq!(after.parts.len(), 1);
    assert_eq!(after.parts[0].id, "300-3");
    assert_eq!(rt.state.live_notes.text, "notes before the late error");
    assert!(element(&rt, "meeting-pause").focusable);
}

fn meetings_pointer(rt: &mut Runtime<State>) {
    if rt.find("nav-meetings").is_none() {
        tap(rt, "sidebar-toggle");
    }
    tap(rt, "nav-meetings");
}

fn assert_editor_notes(rt: &mut Runtime<State>, text: &str) {
    assert_eq!(rt.state.live_notes.text, text);
    tap(rt, "live-notes-input");
    let editor = element(rt, "live-notes-input");
    assert!(editor.focusable && editor.focused);
    assert!(rt.find("ask-pill").is_some());
}

fn assert_ask_usable(rt: &mut Runtime<State>) {
    let [x, y, w, h] = element(rt, "ask-pill").rect;
    let [left, top, width, height] = element(rt, "ask-overlay").rect;
    assert!(w > 0.0 && h > 0.0 && x >= left && y >= top);
    assert!(x + w <= left + width + 0.5 && y + h <= top + height + 0.5);
    tap(rt, "ask-input");
    let textbox = element(rt, "ask-input");
    let editor = rt
        .elements()
        .into_iter()
        .find(|e| e.path.starts_with(&textbox.path) && e.key.as_deref() == Some("input"))
        .expect("Ask editor");
    assert!(editor.focused);
}

#[cfg(debug_assertions)]
#[test]
fn recorded_hex_reply_adopts_live_notes_and_ask() {
    use sidenote::core;

    if isolated_api_test("start::recorded_hex_reply_adopts_live_notes_and_ask") {
        return;
    }
    crate::test_paths::isolate();
    *core::ask_session::STAND_IN.lock().unwrap() = Some(|_, prompt, _| Ok(prompt.into()));
    let root = core::state_dir();
    // A different Ask target exists without a second Hex manifest.
    meeting_parts::Meeting {
        id: "1700000000000-9".into(),
        phase: meeting_parts::Phase::Ended,
        ..Default::default()
    }
    .save(&root)
    .unwrap();
    for variant in ["omitted", "present", "null"] {
        check_recorded_hex_reply(variant);
    }
}

#[cfg(debug_assertions)]
fn check_recorded_hex_reply(variant: &str) {
    use sidenote::core;

    const NOTES: &str = "Synthetic notes from the new meeting";
    const TRANSCRIPT: &str = "The synthetic recording chose Tuesday for the rehearsal.";
    let (api, mut rt) = fixture_runtime();
    rt.update(|s, _| crate::ui::scene_agents(s, crate::ui::ALL_AGENTS));
    start_fixture(&api, "idle", None);
    begin_idle(&mut rt);
    assert!(rt.state.on_live());
    let pending = session(&rt);
    assert!(pending.parts.is_empty());
    let started_ms = pending.pending_start_ms.unwrap();
    write_notes(&mut rt, NOTES);

    let part_id = format!("{started_ms}-3");
    let meetings_dir = core::meetings_dir();
    std::fs::create_dir_all(&meetings_dir).unwrap();
    let part = tempfile::Builder::new()
        .prefix(part_id.as_str())
        .rand_bytes(0)
        .tempdir_in(meetings_dir)
        .unwrap();
    write_pause_manifest(&part_id, started_ms);
    let transcript = json!({"source": "microphone", "start_ms": 0, "text": TRANSCRIPT});
    std::fs::write(
        part.path().join("transcript.rolling.ndjson"),
        format!("{transcript}\n"),
    )
    .unwrap();
    let mut meeting = json!({"state": "recording", "elapsed_seconds": 1});
    let version = match variant {
        "omitted" => "0.0.0-dev-1770",
        "present" => {
            meeting["id"] = json!(part_id);
            "0.0.0-dev-1947"
        }
        "null" => {
            meeting["id"] = serde_json::Value::Null;
            "0.0.0-dev-1947"
        }
        _ => panic!("unknown Hex reply variant {variant}"),
    };
    api.data.lock().unwrap().status_reply = Some(json!({
        "version": 6, "status": "status", "app_version": version,
        "model": {}, "capture": {"state": "idle"}, "capabilities": {"meetings": true},
        "features": {"meetings": true}, "meeting": meeting,
    }));
    deliver_status(&mut rt);
    assert_eq!(
        crate::ui::hex::recording_id(&rt.state).as_deref(),
        (variant == "present").then_some(part_id.as_str())
    );

    let root = core::state_dir();
    let live = session(&rt);
    let saved = meeting_parts::read(&root, &pending.id).unwrap().unwrap();
    for adopted in [&live, &saved] {
        assert_eq!(adopted.id, pending.id);
        assert_eq!(
            adopted.parts.len(),
            1,
            "ID {variant}: recording was not adopted"
        );
        assert_eq!(adopted.pending_start_ms, None);
        assert_eq!(adopted.parts[0].id, part_id);
        assert_eq!(adopted.parts[0].started_ms, started_ms);
    }
    assert_eq!(rt.state.live.as_ref().unwrap().phase, Phase::Recording);

    rt.update(|s, _| s.meetings = crate::ui::refresh::Data::read(s.refresh_options()).meetings);
    meetings_pointer(&mut rt);
    assert!(!rt.state.on_live());
    tap(&mut rt, &format!("meeting-{}", pending.id));
    assert_eq!(rt.state.selected.as_deref(), Some(pending.id.as_str()));
    assert_eq!(rt.state.ask_meeting_id(), Some(pending.id.as_str()));
    if rt.state.sidebar_is_open() {
        tap(&mut rt, "nav-collapse");
    }
    tap(&mut rt, "rail-recording");
    assert!(rt.state.on_live());
    assert_eq!(session(&rt).id, pending.id);
    assert_editor_notes(&mut rt, NOTES);

    assert!(rt.state.ask_current_live());
    assert_ask_usable(&mut rt);
    let scope = rt.state.ask_key();
    type_text(&mut rt, "What did this meeting decide?");
    tap(&mut rt, "ask-send");
    assert!(rt.state.asks.contains_key(&scope), "Ask did not start");
    let deadline = Instant::now() + Duration::from_secs(15);
    while rt.state.asks.contains_key(&scope) {
        let event = rt
            .state
            .events_rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("Ask completion");
        rt.update(|s, _| s.apply_event(event));
    }
    let answer = rt
        .state
        .saved
        .messages
        .last()
        .expect("Ask prompt echoed by stand-in");
    assert_eq!(answer.role, "assistant");
    assert!(answer.text.contains(NOTES));
    assert!(
        answer.text.contains(TRANSCRIPT),
        "Ask did not use the adopted part"
    );
    assert_eq!(api.data.lock().unwrap().starts, 1);
    api.assert_stops(0);

    // Retire the saved fixture before the next case, with no recorder command.
    meeting_parts::end_in_hex(&root, &pending.id, &part_id)
        .unwrap()
        .unwrap();
    drop(rt);
    part.close().unwrap();
}

fn reopen_pending(rt: &mut Runtime<State>, meeting_id: &str, notes: &str) {
    meetings_pointer(rt);
    assert!(!rt.state.on_live());
    assert!(element(rt, "recording-open").focusable);
    no_running_controls(rt);
    tap(rt, "recording-open");
    assert!(rt.state.on_live());
    let resumed = session(rt);
    assert_eq!(resumed.id, meeting_id);
    assert!(resumed.pending_start_ms.is_some());
    assert_editor_notes(rt, notes);
}

fn pending_idle_navigation(api: &Fixture, rt: &mut Runtime<State>) {
    const NOTES: &str = "Notes across both pending idle returns";
    rt.update(|s, _| crate::ui::scene_agents(s, crate::ui::ALL_AGENTS));
    rt.frame(0.2);
    let release = hold_start(api, false, false, "idle");
    click_new(rt);
    wait_starts(api, 1);
    let meeting_id = session(rt).id;
    write_notes(rt, NOTES);
    reopen_pending(rt, &meeting_id, NOTES);
    assert!(rt.state.hex.record_busy && !rt.state.hex_recording());
    assert_ask_usable(rt);

    release.send(()).unwrap();
    finish_busy(rt);
    observed(rt);
    assert!(rt.state.hex_stop_confirmed());
    reopen_pending(rt, &meeting_id, NOTES);
    assert_ask_usable(rt);
    assert_editor_notes(rt, NOTES);

    meetings_pointer(rt);
    click_new(rt);
    finish_busy(rt);
    dismiss_new_notice(rt);
    assert_eq!(api.data.lock().unwrap().starts, 1);
    assert_eq!(session(rt).id, meeting_id);
}

fn expire_recording_status(rt: &mut Runtime<State>) {
    let last_good = rt.state.hex.status.clone().unwrap().unwrap();
    let now = Instant::now();
    rt.update(|s, _| {
        s.hex_status_at(Ok(last_good), now - Duration::from_secs(11));
        s.hex_status_at(Err(HexError::Timeout), now);
    });
    rt.frame(0.2);
    assert!(matches!(rt.state.hex.status, Some(Err(HexError::Timeout))));
    assert!(rt.state.hex_status_unknown());
}

fn no_id_variant(api: &Fixture, rt: &mut Runtime<State>, id: Option<&'static str>, omit: bool) {
    start_fixture(api, "idle", None);
    begin_idle(rt);
    let first = session(rt).id;
    tap(rt, "nav-search");
    tap(rt, "finder-row-0");
    meetings_pointer(rt);
    click_new(rt);
    finish_busy(rt);
    assert_eq!(api.data.lock().unwrap().starts, 1);
    assert_eq!(session(rt).id, first);
    dismiss_new_notice(rt);
    write_notes(rt, "matrix no-id notes");
    start_fixture(api, "starting", None);
    deliver_status(rt);
    no_running_controls(rt);
    start_fixture(api, "recording", id);
    api.data.lock().unwrap().omit_id = omit;
    deliver_status(rt);
    assert!(session(rt).pending_start_ms.is_some());
    assert!(element(rt, "hex-stop").focusable);
    expire_recording_status(rt);
    assert!(session(rt).pending_start_ms.is_some());
    assert!(element(rt, "hex-stop").focusable);
    meetings_pointer(rt);
    assert!(element(rt, "hex-stop").focusable);
    tap(rt, "hex-stop");
    finish_busy(rt);
    api.assert_stops(1);
    assert!(rt.state.hex_stop_confirmed());
    assert!(rt.state.live.is_some());
    assert_eq!(rt.state.live_notes.text, "matrix no-id notes");
}

fn timing_matrix(api: &Fixture, rt: &mut Runtime<State>) {
    start_fixture(api, "idle", None);
    begin_idle(rt);
    write_notes(rt, "matrix timing notes");
    let before = session(rt);
    let pending = before.pending_start_ms.unwrap();
    {
        let mut data = api.data.lock().unwrap();
        data.meeting_state = Some("recording");
        data.id = Some("bad");
        data.omit_elapsed = true;
    }
    deliver_status(rt);
    assert!(session(rt).parts.is_empty());
    assert!(element(rt, "hex-stop").focusable);
    hex_complete("300-3", pending, 1000);
    api.data.lock().unwrap().id = Some("300-3");
    deliver_status(rt);
    let after = session(rt);
    assert_eq!(after.id, before.id);
    assert_eq!(after.pending_start_ms, None);
    assert_eq!(
        (after.parts[0].id.as_str(), after.parts[0].started_ms),
        ("300-3", pending)
    );
    assert_editor_notes(rt, "matrix timing notes");
    assert!(element(rt, "meeting-pause").focusable);
    meetings_pointer(rt);
    assert!(element(rt, "hex-pause").focusable);
    tap(rt, "hex-pause");
    tap(rt, "recording-open");
    finish_busy(rt);
    api.assert_stops(1);
    assert!(rt.state.hex_stop_confirmed());
    assert_eq!(rt.state.live.as_ref().unwrap().phase, Phase::Paused);
    let paused = session(rt);
    assert_eq!(paused.id, before.id);
    assert_eq!(paused.parts.len(), 1);
    assert_eq!(paused.parts[0].id, "300-3");
    assert_editor_notes(rt, "matrix timing notes");
    assert!(element(rt, "meeting-resume").focusable);
    assert!(element(rt, "meeting-generate").focusable);
}

fn restore_paused(rt: &mut Runtime<State>) -> String {
    let root = sidenote::core::state_dir();
    let now = chrono::Utc::now().timestamp_millis();
    let mut saved = meeting_parts::Meeting::pending(&root, now - 60_000).unwrap();
    saved.resume(&root, "100-1", now - 60_000).unwrap();
    saved.pause(&root).unwrap();
    sidenote::core::live::write_notes(
        &meeting_parts::inputs(&root).join(&saved.id),
        "matrix old notes",
    )
    .unwrap();
    let hex_part = sidenote::core::meetings_dir().join("100-1");
    std::fs::create_dir_all(&hex_part).unwrap();
    std::fs::write(
        hex_part.join("manifest.json"),
        r#"{"status":"complete","duration_ms":1000}"#,
    )
    .unwrap();
    rt.update(|s, _| {
        s.hex.parts_restore_checked = false;
        s.live_sync();
    });
    rt.frame(0.2);
    assert_editor_notes(rt, "matrix old notes");
    assert_eq!(rt.state.live.as_ref().unwrap().phase, Phase::Paused);
    assert_eq!(session(rt).id, saved.id);
    saved.id
}

fn scan_restore(rt: &mut Runtime<State>) {
    rt.state.hex.parts_restore_checked = false;
    rt.update(|s, _| s.live_sync());
    rt.frame(0.2);
}
fn no_restored_page(rt: &Runtime<State>) {
    assert!(rt.state.live.is_none());
    assert!(rt.find("live-title").is_none());
    assert!(rt.find("recording-open").is_none());
}
fn empty_paused(root: &std::path::Path, started: i64) -> meeting_parts::Meeting {
    let mut saved = meeting_parts::Meeting::pending(root, started).unwrap();
    saved.pending_start_ms = None;
    saved.pause(root).unwrap();
    saved
}
fn hex_complete(id: &str, at: i64, ms: u64) {
    let folder = sidenote::core::meetings_dir().join(id);
    std::fs::create_dir_all(&folder).unwrap();
    let manifest = serde_json::json!({"status":"complete","created_at_ms":at,"duration_ms":ms});
    std::fs::write(folder.join("manifest.json"), manifest.to_string()).unwrap();
}
fn lock_path(root: &std::path::Path, id: &str) -> std::path::PathBuf {
    root.join("local/meeting-parts").join(format!("{id}.lock"))
}
fn title_at(ms: i64) -> String {
    let at = chrono::DateTime::from_timestamp_millis(ms).unwrap();
    format!(
        "Meeting at {}",
        at.with_timezone(&chrono::Local).format("%H:%M")
    )
}
fn paused_part(root: &std::path::Path, part: &str, started: i64) -> meeting_parts::Meeting {
    let mut saved = meeting_parts::Meeting::pending(root, started - 1).unwrap();
    saved.resume(root, part, started).unwrap();
    saved.pause(root).unwrap();
    hex_complete(part, started, 1000);
    saved
}
macro_rules! restore_test {
    ($name:ident, $body:block) => {
        #[test]
        fn $name() {
            if isolated_api_test(concat!("start::", stringify!($name))) {
                return;
            }
            $body
        }
    };
}
restore_test!(restoring_an_empty_paused_session_removes_it, {
    let (_api, mut rt) = fixture_runtime();
    let root = sidenote::core::state_dir();
    let saved = empty_paused(&root, chrono::Utc::now().timestamp_millis() - 60_000);
    let id = saved.id.clone();
    let folder = meeting_parts::inputs(&root).join(&id);
    let lock = lock_path(&root, &id);
    assert!(folder.join("manifest.json").is_file() && lock.is_file());
    for _ in 0..2 {
        scan_restore(&mut rt);
        no_restored_page(&rt);
        assert!(meeting_parts::read(&root, &id).unwrap().is_none());
    }
    assert!(!folder.exists() && lock.is_file());
});
restore_test!(restoring_a_paused_session_uses_its_own_start_time, {
    let (_api, mut rt) = fixture_runtime();
    let root = sidenote::core::state_dir();
    let started = chrono::Utc::now().timestamp_millis() - 2 * 86_400_000 - 5 * 3_600_000;
    let saved = paused_part(&root, "100-1", started);
    let _newer =
        meeting_parts::Meeting::pending(&root, chrono::Utc::now().timestamp_millis()).unwrap();
    scan_restore(&mut rt);
    assert_eq!(session(&rt).id, saved.id);
    assert!(rt.state.live.as_ref().unwrap().exact);
    let expected = title_at(started);
    assert_eq!(
        element(&rt, "live-title").text.as_deref(),
        Some(expected.as_str())
    );
    assert!(meeting_parts::read(&root, &saved.id).unwrap().is_some());
});
restore_test!(restoring_empty_sessions_preserves_folder_content, {
    let (_api, mut rt) = fixture_runtime();
    let root = sidenote::core::state_dir();
    let now = chrono::Utc::now().timestamp_millis();
    let cases = [
        ("manifest.json", r#"{"status":"complete","duration_ms":1}"#),
        ("notes.md", "personal notes"),
        ("english-summary.json", r#"{"title":"generated"}"#),
        ("english-transcript.md", "joined transcript"),
        ("sidenote-parts.json", "[]"),
        ("unknown-entry", "unknown bytes"),
    ];
    let mut expected = Vec::new();
    for (index, (name, bytes)) in cases.into_iter().enumerate() {
        let saved = empty_paused(&root, now - 60_000 - index as i64);
        let path = meeting_parts::inputs(&root).join(&saved.id).join(name);
        std::fs::write(&path, bytes).unwrap();
        if index == 2 {
            let record = lock_path(&root, &saved.id).with_extension("json");
            std::fs::write(record, format!(r#"{{"id":"{}"}}"#, saved.id)).unwrap();
        }
        expected.push((saved.id.clone(), path, bytes));
    }
    scan_restore(&mut rt);
    no_restored_page(&rt);
    scan_restore(&mut rt);
    no_restored_page(&rt);
    for (id, path, bytes) in expected {
        let record = meeting_parts::read(&root, &id).unwrap().unwrap();
        assert_eq!(record.phase, meeting_parts::Phase::Ended);
        assert_eq!(std::fs::read_to_string(path).unwrap(), bytes);
    }
});
restore_test!(restoring_an_unmatched_pending_start_keeps_its_marker, {
    let (api, mut rt) = fixture_runtime();
    let root = sidenote::core::state_dir();
    let hex = sidenote::core::meetings_dir();
    let started = chrono::Utc::now().timestamp_millis() - 60_000;
    let saved = meeting_parts::Meeting::pending(&root, started).unwrap();
    hex_complete("900-9", started + 26_000, 1000);
    let direct = meeting_parts::read(&root, &saved.id)
        .unwrap()
        .unwrap()
        .restore(&root, &hex)
        .unwrap();
    assert!(direct.parts.is_empty());
    assert_eq!(direct.pending_start_ms, Some(started));
    start_fixture(&api, "recording", Some("900-9"));
    deliver_status(&mut rt);
    scan_restore(&mut rt);
    assert_eq!(session(&rt).id, saved.id);
    assert_eq!(session(&rt).pending_start_ms, Some(started));
    assert!(!meeting_parts::held_in(&root, &hex, "900-9").unwrap());
    api.assert_stops(0);
    let timed_out = meeting_parts::Meeting::pending(&root, started + 1).unwrap();
    rt.update(|s, _| s.hex_status_at(Err(HexError::Timeout), Instant::now()));
    scan_restore(&mut rt);
    assert_eq!(
        meeting_parts::read(&root, &timed_out.id)
            .unwrap()
            .unwrap()
            .pending_start_ms,
        Some(started + 1)
    );
    api.assert_stops(0);
});
fn broken_lock_empty(root: &std::path::Path, started: i64) -> meeting_parts::Meeting {
    let saved = empty_paused(root, started);
    let lock = lock_path(root, &saved.id);
    std::fs::remove_file(&lock).unwrap();
    std::fs::create_dir(&lock).unwrap();
    saved
}
restore_test!(
    empty_restore_cleanup_failure_does_not_block_a_recorded_session,
    {
        let (_api, mut rt) = fixture_runtime();
        let root = sidenote::core::state_dir();
        let now = chrono::Utc::now().timestamp_millis();
        let first = broken_lock_empty(&root, now - 121_000);
        scan_restore(&mut rt);
        no_restored_page(&rt);
        assert!(rt.state.hex.error.is_some());
        assert!(meeting_parts::read(&root, &first.id).unwrap().is_some());
        let valid = paused_part(&root, "100-1", now - 120_000);
        let second = broken_lock_empty(&root, now - 60_000);
        scan_restore(&mut rt);
        assert_eq!(session(&rt).id, valid.id);
        assert!(rt.state.hex.error.is_some());
        for saved in [&first, &second] {
            assert!(meeting_parts::read(&root, &saved.id).unwrap().is_some());
            std::fs::remove_dir(lock_path(&root, &saved.id)).unwrap();
        }
        rt.state.live = None;
        rt.state.live_open = false;
        scan_restore(&mut rt);
        for saved in [&first, &second] {
            assert!(meeting_parts::read(&root, &saved.id).unwrap().is_none());
        }
    }
);

fn first_attached_part_title(listener: bool) {
    let (api, mut rt) = fixture_runtime();
    let root = sidenote::core::state_dir();
    let now = chrono::Utc::now().timestamp_millis();
    let before_boundary = now / 60_000 * 60_000 - 1;
    let mut saved = meeting_parts::Meeting::pending(&root, before_boundary).unwrap();
    saved.pending_start_ms = None;
    saved.requested_parts = 1;
    saved.pause(&root).unwrap();
    sidenote::core::live::write_notes(
        &meeting_parts::inputs(&root).join(&saved.id),
        "notes keep this draft",
    )
    .unwrap();
    scan_restore(&mut rt);
    assert_eq!(session(&rt).id, saved.id);
    assert!(!rt.state.live.as_ref().unwrap().exact);
    let fallback_title = element(&rt, "live-title").text.unwrap();
    assert_eq!(fallback_title, title_at(before_boundary));

    let release = hold_start(&api, false, false, "idle");
    tap(&mut rt, "meeting-resume");
    wait_starts(&api, 1);
    let pending = session(&rt).pending_start_ms.unwrap();
    hex_complete("400-4", pending, 1000);
    if listener {
        assert!(meeting_parts::held_in(&root, &sidenote::core::meetings_dir(), "400-4").unwrap());
    }
    release.send(()).unwrap();
    finish_busy(&mut rt);
    if listener {
        rt.update(|s, _| s.live_sync());
        rt.frame(0.2);
    } else {
        {
            let mut data = api.data.lock().unwrap();
            data.meeting_state = Some("recording");
            data.id = Some("400-4");
            data.omit_elapsed = true;
        }
        deliver_status(&mut rt);
    }

    assert!(rt.state.live.as_ref().unwrap().exact);
    let expected = title_at(pending);
    assert_eq!(
        element(&rt, "live-title").text.as_deref(),
        Some(expected.as_str())
    );
    assert_ne!(fallback_title, expected);
    assert_eq!(session(&rt).parts[0].id, "400-4");
}
restore_test!(first_attached_part_replaces_an_approximate_session_title, {
    first_attached_part_title(true);
});
restore_test!(
    first_attached_part_replaces_an_approximate_session_title_through_status,
    {
        first_attached_part_title(false);
    }
);

fn resume_matrix(api: &Fixture, rt: &mut Runtime<State>) {
    let meeting_id = restore_paused(rt);
    let release = hold_start(api, false, false, "idle");
    tap(rt, "meeting-resume");
    wait_starts(api, 1);
    assert!(session(rt).pending_start_ms.is_some());
    release.send(()).unwrap();
    finish_busy(rt);
    observed(rt);
    deliver_status(rt);
    expire_pending(rt);
    deliver_status(rt);
    let after = session(rt);
    assert_eq!(
        (after.id.as_str(), after.pending_start_ms, after.parts.len()),
        (meeting_id.as_str(), None, 1)
    );
    assert_eq!(after.parts[0].id, "100-1");
    assert_editor_notes(rt, "matrix old notes");
    assert!(element(rt, "meeting-resume").focusable);
    assert!(element(rt, "meeting-generate").focusable);
    assert_eq!(api.data.lock().unwrap().starts, 1);
}

fn resume_attaches_new_part(api: &Fixture, rt: &mut Runtime<State>) {
    let meeting_id = restore_paused(rt);
    let release = hold_start(api, false, false, "idle");
    tap(rt, "meeting-resume");
    wait_starts(api, 1);
    start_fixture(api, "starting", Some("300-3"));
    deliver_status(rt);
    assert!(rt.state.hex.record_busy);
    assert_eq!(session(rt).parts.len(), 1);
    no_running_controls(rt);
    reopen_pending(rt, &meeting_id, "matrix old notes");
    no_running_controls(rt);

    hex_complete("300-3", session(rt).pending_start_ms.unwrap(), 1000);
    start_fixture(api, "recording", Some("300-3"));
    deliver_status(rt);
    assert!(rt.state.hex.record_busy);
    assert!(session(rt).pending_start_ms.is_some());
    assert_eq!(session(rt).parts.len(), 1);

    release.send(()).unwrap();
    finish_busy(rt);
    observed(rt);
    let attached = session(rt);
    assert_eq!(attached.id, meeting_id);
    assert_eq!(attached.pending_start_ms, None);
    assert_eq!(attached.parts.len(), 2);
    assert_eq!(attached.parts[0].id, "100-1");
    assert_eq!(attached.parts[1].id, "300-3");

    assert_eq!(api.data.lock().unwrap().starts, 1);
    assert_eq!(rt.state.live.as_ref().unwrap().phase, Phase::Recording);
    assert_editor_notes(rt, "matrix old notes");
    assert!(element(rt, "meeting-pause").focusable);
    meetings_pointer(rt);
    assert!(element(rt, "hex-pause").focusable);
    assert!(rt.find("hex-stop").is_none());
}

fn late_error_matrix(api: &Fixture, rt: &mut Runtime<State>, recording_before_error: bool) {
    let release_tx = hold_start(api, true, true, "starting");
    {
        let mut data = api.data.lock().unwrap();
        data.id = Some("300-3");
        if recording_before_error {
            data.start_reply = Some((504, String::new()));
        }
    }
    click_new(rt);
    wait_starts(api, 1);
    deliver_status(rt);
    write_notes(rt, "matrix late-error notes");
    let before = session(rt).id;
    if recording_before_error {
        hex_complete("300-3", session(rt).pending_start_ms.unwrap(), 1000);
        start_fixture(api, "recording", Some("300-3"));
        deliver_status(rt);
    }
    release_tx.send(()).unwrap();
    finish_busy(rt);
    assert!(rt.state.hex.error.is_some());
    deliver_status(rt);
    if !recording_before_error {
        assert_eq!(session(rt).id, before);
        assert_editor_notes(rt, "matrix late-error notes");
        assert!(!rt.state.pending_recording_start());
        no_running_controls(rt);
        assert_no_finish_words(rt);
        let root = sidenote::core::state_dir();
        let notes = meeting_parts::inputs(&root).join(&before).join("notes.md");
        wait_for_retirement(rt, &notes);
        let saved = meeting_parts::read(&root, &before).unwrap().unwrap();
        assert!(saved.pending_start_ms.is_none() && saved.parts.is_empty());
        assert_eq!(
            std::fs::read_to_string(notes).unwrap(),
            "matrix late-error notes"
        );
        start_fixture(api, "recording", Some("300-3"));
        deliver_status(rt);
        let active = rt.state.live.as_ref().unwrap();
        assert_eq!(active.phase, Phase::Recording);
        assert_ne!(
            active.session.as_ref().map(|m| m.id.as_str()),
            Some(before.as_str())
        );
        return;
    }
    let after = session(rt);
    assert_eq!(
        (
            after.id.as_str(),
            after.parts.len(),
            after.parts[0].id.as_str()
        ),
        (before.as_str(), 1, "300-3")
    );
    assert_eq!(after.pending_start_ms, None);
    assert_editor_notes(rt, "matrix late-error notes");
    assert!(element(rt, "meeting-pause").focusable);
    rt.update(|s, _| s.live_flush());
    let root = sidenote::core::state_dir();
    let notes = meeting_parts::inputs(&root)
        .join(&after.id)
        .join("notes.md");
    let deadline = Instant::now() + Duration::from_secs(2);
    while std::fs::read_to_string(&notes).ok().as_deref() != Some("matrix late-error notes") {
        assert!(Instant::now() < deadline, "late-error notes were not saved");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait_starts(api: &Fixture, expected: usize) {
    let until = Instant::now() + Duration::from_secs(2);
    while api.data.lock().unwrap().starts < expected {
        assert!(Instant::now() < until, "meeting-record did not arrive");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait_for_retirement(rt: &mut Runtime<State>, path: &std::path::Path) {
    let until = Instant::now() + Duration::from_secs(2);
    while rt.state.live.is_some() {
        assert!(
            Instant::now() < until,
            "failed draft with notes at {path:?} was not retired"
        );
        rt.update_if(|s, _| s.live_tick());
        std::thread::sleep(Duration::from_millis(10));
    }
    rt.frame(0.2);
}

fn assert_no_finish_words(rt: &Runtime<State>) {
    for element in rt.elements() {
        for value in [element.key, element.text, element.label, element.help]
            .into_iter()
            .flatten()
        {
            assert!(!value.contains("Finish"));
        }
    }
}

fn assert_starting(rt: &Runtime<State>) {
    assert_eq!(rt.state.live.as_ref().unwrap().phase, Phase::Starting);
    assert!(rt.find("live-notes-input").is_some());
    assert!(
        rt.elements().iter().any(
            |e| e.text.as_deref() == Some("Starting the recording. You can start writing now.")
        ),
        "current Starting copy is missing"
    );
    no_running_controls(rt);
    assert_no_finish_words(rt);
}

fn hold_start(
    api: &Fixture,
    failure: bool,
    records: bool,
    state: &'static str,
) -> mpsc::Sender<()> {
    let (release, wait) = mpsc::channel();
    let mut data = api.data.lock().unwrap();
    data.start_failure = failure;
    data.start_records = records;
    data.meeting_state = Some(state);
    data.start_release = Some(wait);
    release
}

fn record_new_meeting_waits_for_running_status(api: &Fixture, rt: &mut Runtime<State>) {
    rt.update(|s, _| s.hex.installation = Installation::Checking);
    rt.frame(0.0);
    let button = element(rt, crate::ui::nav::TITLEBAR_NEW_MEETING);
    assert_eq!(button.help.as_deref(), Some(CHECKING));
    rt.update(|s, _| s.hex_check_installation(|| (Installation::Incomplete, None)));
    let result = take_hex_event(rt, |event| {
        matches!(event, Event::Hex(Msg::Installation(..)))
    });
    rt.update(|s, _| s.apply_event(result));
    rt.frame(0.0);
    let release = hold_start(api, false, true, "starting");
    click_new(rt);
    wait_starts(api, 1);
    assert_starting(rt);
    write_notes(rt, "Notes before confirmation");
    release.send(()).unwrap();
    finish_busy(rt);
    observed(rt);
    assert_starting(rt);
    meetings_pointer(rt);
    click_new(rt);
    finish_busy(rt);
    assert_eq!(api.data.lock().unwrap().starts, 1);
    dismiss_new_notice(rt);
    hex_complete("300-3", session(rt).pending_start_ms.unwrap(), 1000);
    api.data.lock().unwrap().meeting_state = Some("recording");
    deliver_status(rt);
    assert_eq!(rt.state.live.as_ref().unwrap().phase, Phase::Recording);
    assert!(rt.find("meeting-pause").is_some());
    tap(rt, "meeting-pause");
    finish_busy(rt);
    assert_eq!(api.data.lock().unwrap().stops, 1);
}

fn starting_titlebar_controls(api: &Fixture, rt: &mut Runtime<State>) {
    let release = hold_start(api, false, false, "idle");
    click_new(rt);
    wait_starts(api, 1);
    release.send(()).unwrap();
    finish_busy(rt);
    observed(rt);
    assert_starting(rt);
    {
        let mut data = api.data.lock().unwrap();
        data.id = Some("300-3");
        data.meeting_state = Some("starting");
    }
    deliver_status(rt);
    assert_starting(rt);
    meetings_pointer(rt);
    assert!(rt.find("recording-open").is_some(), "live link missing");
    assert!(rt.find("hex-pause").is_none(), "starting offers Pause");
    assert!(rt.find("hex-stop").is_none());
    assert_no_finish_words(rt);
    tap(rt, "recording-open");
    assert!(rt.find("live-notes-input").is_some(), "live did not reopen");
    hex_complete("300-3", session(rt).pending_start_ms.unwrap(), 1000);
    api.data.lock().unwrap().meeting_state = Some("recording");
    deliver_status(rt);
    assert_eq!(rt.state.live.as_ref().unwrap().phase, Phase::Recording);
    meetings_pointer(rt);
    assert!(rt.find("hex-pause").is_some());
    assert!(rt.find("hex-stop").is_none(), "owned recording shows Stop");
    api.data.lock().unwrap().id = Some("400-4");
    deliver_status(rt);
    assert!(rt.find("hex-pause").is_none());
    assert!(rt.find("hex-stop").is_some());
}

fn error_idle_matrix(api: &Fixture, rt: &mut Runtime<State>) {
    let release = hold_start(api, true, false, "idle");
    click_new(rt);
    wait_starts(api, 1);
    tap(rt, "live-notes-input");
    type_text(rt, "Notes kept after a failed start");
    let first = session(rt).id;
    let root = sidenote::core::state_dir();
    let notes = meeting_parts::inputs(&root).join(&first).join("notes.md");
    assert!(rt.state.live_close());
    std::fs::remove_file(&notes).unwrap();
    release.send(()).unwrap();
    finish_busy(rt);
    assert!(rt.state.hex.error.is_some());
    assert!(rt.find("hex-retirement-retry").is_some());
    deliver_status(rt);
    assert_eq!(rt.state.live_notes.text, "Notes kept after a failed start");
    no_running_controls(rt);
    assert_no_finish_words(rt);
    rt.state.live.as_mut().unwrap().age_past_notes_autosave();
    wait_for_retirement(rt, &notes);
    assert_eq!(
        std::fs::read_to_string(&notes).unwrap(),
        "Notes kept after a failed start"
    );
    assert!(rt.state.live.is_none(), "failed unstarted meeting remains");
    assert!(
        meeting_parts::list(&root)
            .unwrap()
            .iter()
            .all(|m| m.pending_start_ms.is_none()),
        "a duplicate pending session remains"
    );
    assert_eq!(api.data.lock().unwrap().starts, 1);
}

fn failed_start_retry_keeps_controls(api: &Fixture, rt: &mut Runtime<State>) {
    error_idle_matrix(api, rt);
    {
        let mut data = api.data.lock().unwrap();
        data.start_failure = false;
        data.start_records = true;
        data.meeting_state = None;
    }
    assert!(!rt.state.hex_start_needs_recheck());
    click_new(rt);
    hex_complete("300-3", session(rt).pending_start_ms.unwrap(), 1000);
    wait_starts(api, 2);
    finish_busy(rt);
    observed(rt);
    assert_eq!(rt.state.live.as_ref().unwrap().phase, Phase::Recording);
    let attached = session(rt);
    assert_eq!(attached.pending_start_ms, None);
    assert_eq!(attached.parts[0].id, "300-3");
    assert!(rt.find("meeting-pause").is_some());
    expire_recording_status(rt);
    assert!(rt.find("meeting-pause").is_some());
    meetings_pointer(rt);
    assert!(rt.find("hex-pause").is_some());
    tap(rt, "recording-open");
    assert!(rt.find("meeting-pause").is_some(), "live did not reopen");
    tap(rt, "meeting-pause");
    finish_busy(rt);
    assert!(!rt.state.hex_stop_pending());
    assert!(!rt.state.hex_recording());
    assert_eq!(rt.state.live.as_ref().unwrap().phase, Phase::Paused);
    assert!(rt.find("meeting-resume").is_some());
    let session = rt.state.live.as_ref().unwrap().session.as_ref().unwrap();
    assert!(!session.parts.is_empty(), "pause erased existing parts");
}

#[test]
fn unconfirmed_starts_retire_and_retry_rejects_a_late_reply() {
    if isolated_api_test("start::unconfirmed_starts_retire_and_retry_rejects_a_late_reply") {
        return;
    }
    let refusal = |code| json!({"version":6,"status":"error","code":code}).to_string();
    let done = |changed| json!({"version":6,"status":"done","changed":changed}).to_string();
    let expired = "Hex didn't start recording.";
    let missing = "Still waiting for Hex to confirm recording.";
    let cases = [
        (200, refusal("busy"), "Hex is busy.", false),
        (200, refusal("unavailable"), "Hex is unavailable.", false),
        (200, done(false), expired, false),
        (504, String::new(), "Hex did not answer in time.", false),
        (200, done(true), missing, true),
    ];
    for (http, reply, message, wait) in cases {
        let (api, mut rt) = fixture_runtime();
        api.data.lock().unwrap().start_reply = Some((http, reply));
        click_new(&mut rt);
        let id = session(&rt).id;
        let sequence = rt.state.hex.start_command.as_ref().unwrap().sequence;
        finish_busy(&mut rt);
        if message == expired {
            assert_starting(&rt);
            observed(&mut rt);
        }
        if wait {
            assert_starting(&rt);
            api.data.lock().unwrap().status_timeout = true;
            let sample = sample_status(|| rt.state.hex.engine.status_for_command());
            assert!(sample.1.is_err());
            rt.update(|s, _| s.hex_apply(Msg::ObservedStatus(sample)));
            assert_starting(&rt);
            expire_pending(&mut rt);
            rt.update(|s, tx| {
                s.hex_connection_tick(tx);
            });
            rt.frame(0.2);
        }
        let root = sidenote::core::state_dir();
        assert!(meeting_parts::read(&root, &id).unwrap().is_none());
        assert!(rt.state.live.is_none());
        assert_eq!(rt.state.hex.error, Some(message));
        assert!(rt.find("hex-start-retry").is_some());
        assert_no_finish_words(&rt);
        assert_eq!(rt.state.install_blocker(), None);
        let folder = sidenote::core::meetings_dir().join("200-2");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("manifest.json"), r#"{"status":"complete"}"#).unwrap();
        let other = sidenote::core::Meeting::load_pending(&folder).unwrap();
        assert_eq!(rt.state.live_delete_refusal(&other), None);
        let mut restarted = State::new();
        restarted.parts_sync();
        assert!(restarted.live.is_none());

        if wait {
            api.data.lock().unwrap().status_timeout = false;
            start_fixture(&api, "starting", Some("300-3"));
            deliver_status(&mut rt);
            assert!(rt.state.live.is_none());
            assert!(rt.state.hex_status_unknown());
            assert!(rt.find("hex-start-retry").is_none());
            assert!(rt.find("hex-error-dismiss").is_some());
            start_fixture(&api, "recording", None);
            deliver_status(&mut rt);
            assert!(rt.state.live.is_none());
            assert!(!rt.state.hex_status_unknown() && rt.find("hex-start-retry").is_none());
            assert!(rt.find("hex-stop").is_some());
            api.data.lock().unwrap().status_timeout = true;
            let sample = sample_status(|| rt.state.hex.engine.status_for_command());
            assert!(matches!(sample.1, Err(HexError::Timeout)));
            rt.update(|s, _| s.hex_apply(Msg::ObservedStatus(sample)));
            rt.frame(0.2);
            assert_eq!(
                element(&rt, "recording-open").label.as_deref(),
                Some("Checking the recording\u{2026}. Open the live meeting")
            );
            assert!(element(&rt, "hex-stop").focusable);
        }

        if message == "Hex is busy." {
            let release = hold_start(&api, false, false, "idle");
            tap(&mut rt, "hex-start-retry");
            apply_start_recheck(&mut rt);
            let newer = session(&rt).id;
            let command_sequence = rt.state.hex.start_command.as_ref().unwrap().sequence;
            assert_ne!(command_sequence, sequence);
            rt.update(|s, _| s.hex_apply(Msg::StartDone(sequence, StartOutcome::Unchanged)));
            assert!(rt.state.hex_record_busy());
            assert_eq!(session(&rt).id, newer);
            assert!(session(&rt).pending_start_ms.is_some());
            rt.update(|s, tx| {
                let live = s.live.as_mut().unwrap();
                live.age_past_start_timeout();
                let recording = live.recording_id;
                s.hex_begin_stop(recording, Instant::now(), true);
                s.hex_connection_tick(tx);
            });
            assert!(meeting_parts::read(&root, &newer).unwrap().is_none());
            assert!(!rt.state.hex_stop_pending());
            assert_eq!(rt.state.install_blocker(), INSTALL_WAIT);
            rt.frame(0.2);
            assert!(rt.find("hex-start-retry").is_none());
            assert!(rt.find("hex-error-dismiss").is_some());
            release.send(()).unwrap();
            apply_result_for_start(&mut rt, command_sequence);
            assert_eq!(rt.state.hex.error, Some(missing));
            assert_eq!(rt.state.install_blocker(), None);
        }
    }
}

fn apply_start_recheck(rt: &mut Runtime<State>) {
    let idle = take_hex_event(rt, |event| {
        matches!(event, Event::Hex(Msg::RecheckStart(_)))
    });
    rt.update(|s, _| s.apply_event(idle));
    rt.frame(0.2);
}

fn take_hex_event(rt: &mut Runtime<State>, wanted: impl Fn(&Event) -> bool) -> Event {
    let until = Instant::now() + Duration::from_secs(2);
    loop {
        let event = rt
            .state
            .events_rx
            .recv_timeout(until.saturating_duration_since(Instant::now()))
            .expect("Hex command event");
        if wanted(&event) {
            return event;
        }
        rt.update(|s, _| s.apply_event(event));
    }
}

fn apply_result_for_start(rt: &mut Runtime<State>, sequence: u64) {
    let event = take_hex_event(
        rt,
        |event| matches!(event, Event::Hex(Msg::StartDone(id, _)) if *id == sequence),
    );
    rt.update(|s, _| s.apply_event(event));
    rt.frame(0.2);
}

const INSTALL_WAIT: Option<&str> = Some("Waiting for the Hex recording command.");

restore_test!(post_click_recording_does_not_override_refusal, {
    for (code, message) in [
        ("busy", "Hex is busy."),
        ("feature-off", "That feature is off in Hex."),
        ("unavailable", "Hex is unavailable."),
        ("not-ready", "Hex is not ready yet."),
    ] {
        assert_refused_start_retires(code, message);
    }
});

fn assert_refused_start_retires(code: &str, message: &str) {
    let (api, mut rt) = fixture_runtime();
    api.data.lock().unwrap().start_reply = Some((
        200,
        json!({"version":6,"status":"error","code":code}).to_string(),
    ));
    click_new(&mut rt);
    let id = session(&rt).id;
    start_fixture(&api, "recording", None);
    deliver_status(&mut rt);
    assert!(rt.state.hex_fresh_recording());
    finish_busy(&mut rt);
    assert_eq!(rt.state.hex.error, Some(message));
    let root = sidenote::core::state_dir();
    let retired = || meeting_parts::read(&root, &id).unwrap().is_none();
    assert!(retired());
    start_fixture(&api, "recording", Some("300-3"));
    deliver_status(&mut rt);
    assert!(retired());
}

restore_test!(resume_keeps_its_pending_part_through_a_missed_poll, {
    let (api, mut rt) = fixture_runtime();
    let id = restore_paused(&mut rt);
    start_fixture(&api, "idle", None);
    tap(&mut rt, "meeting-resume");
    finish_busy(&mut rt);
    observed(&mut rt);
    start_fixture(&api, "recording", None);
    deliver_status(&mut rt);
    expire_pending(&mut rt);
    miss_poll(&api, &mut rt);
    assert!(session(&rt).pending_start_ms.is_some());
    hex_complete("300-3", session(&rt).pending_start_ms.unwrap(), 1000);
    start_fixture(&api, "recording", Some("300-3"));
    deliver_status(&mut rt);
    let resumed = session(&rt);
    assert_eq!(resumed.id, id);
    assert_eq!(resumed.parts[1].id, "300-3");
});

restore_test!(out_of_order_recording_reply_counts_as_evidence_only, {
    let (api, mut rt) = fixture_runtime();
    start_fixture(&api, "idle", None);
    begin_idle(&mut rt);
    start_fixture(&api, "recording", None);
    let older = command_status_sample(&rt.state);
    start_fixture(&api, "idle", None);
    deliver_status(&mut rt);
    rt.update(|s, _| s.hex_apply(Msg::ObservedStatus(older)));
    assert!(!rt.state.hex_recording());
    expire_pending(&mut rt);
    deliver_status(&mut rt);
    assert_eq!(
        rt.state.hex.error,
        Some("Hex recorded, but Sidenote could not identify the meeting.")
    );
});

restore_test!(stop_completion_retires_an_empty_unchanged_start, {
    let (api, mut rt) = fixture_runtime();
    api.data.lock().unwrap().start_reply = Some((
        200,
        r#"{"version":6,"status":"done","changed":false}"#.into(),
    ));
    start_fixture(&api, "recording", None);
    begin_idle(&mut rt);
    let id = session(&rt).id;
    let (arrived, release) = api.hold_stop();
    tap(&mut rt, "hex-stop");
    arrived.recv_timeout(Duration::from_secs(2)).unwrap();
    deliver_status(&mut rt);
    assert!(rt.state.hex_stop_pending());
    release.send(()).unwrap();
    finish_busy(&mut rt);
    api.assert_stops(1);
    assert!(rt.state.live.is_none());
    assert!(
        meeting_parts::read(&sidenote::core::state_dir(), &id)
            .unwrap()
            .is_none()
    );
});

restore_test!(
    status_requested_before_start_cannot_keep_a_refused_attempt_open,
    {
        let (api, mut rt) = fixture_runtime();
        start_fixture(&api, "recording", None);
        api.data.lock().unwrap().start_reply = Some((
            200,
            json!({"version":6,"status":"error","code":"busy"}).to_string(),
        ));
        let before_click = command_status_sample(&rt.state);
        click_new(&mut rt);
        let id = session(&rt).id;
        rt.update(|s, _| s.hex_apply(Msg::ObservedStatus(before_click)));
        rt.frame(0.2);
        assert!(rt.state.hex_fresh_recording());
        assert_eq!(
            element(&rt, "recording-open").label.as_deref(),
            Some("Starting. Open the live meeting")
        );
        assert!(rt.find("recording-live-dot").is_none());
        finish_busy(&mut rt);
        let root = sidenote::core::state_dir();
        assert!(meeting_parts::read(&root, &id).unwrap().is_none());
        assert_eq!(rt.state.hex.error, Some("Hex is busy."));
        assert!(rt.find("hex-start-retry").is_none());
        start_fixture(&api, "recording", Some("300-3"));
        deliver_status(&mut rt);
        assert!(meeting_parts::read(&root, &id).unwrap().is_none());
        assert_eq!(api.data.lock().unwrap().starts, 1);
    }
);

restore_test!(unchanged_start_outcome_cannot_retire_a_later_resume, {
    let (api, mut rt) = fixture_runtime();
    click_new(&mut rt);
    let first_sequence = rt.state.hex.start_command.as_ref().unwrap().sequence;
    hex_complete("300-3", session(&rt).pending_start_ms.unwrap(), 1000);
    start_fixture(&api, "recording", Some("300-3"));
    finish_busy(&mut rt);
    observed(&mut rt);
    let first = session(&rt);
    assert_eq!(first.parts[0].id, "300-3");
    tap(&mut rt, "meeting-pause");
    finish_busy(&mut rt);
    assert_eq!(rt.state.live.as_ref().unwrap().phase, Phase::Paused);
    let resume = hold_start(&api, false, false, "idle");
    tap(&mut rt, "meeting-resume");
    wait_starts(&api, 2);
    rt.update(|s, _| s.hex_apply(Msg::StartDone(first_sequence, StartOutcome::Unchanged)));
    deliver_status(&mut rt);
    let pending = session(&rt);
    assert_eq!(pending.id, first.id);
    assert!(pending.pending_start_ms.is_some());
    assert!(rt.state.hex_owns_live_start());
    resume.send(()).unwrap();
    finish_busy(&mut rt);
});

restore_test!(unchanged_start_does_not_attach_after_a_fresh_status, {
    let (api, mut rt) = fixture_runtime();
    api.data.lock().unwrap().start_reply = Some((
        200,
        json!({"version":6,"status":"done","changed":false}).to_string(),
    ));
    click_new(&mut rt);
    let pending = session(&rt);
    hex_complete("300-3", pending.pending_start_ms.unwrap(), 1000);
    start_fixture(&api, "recording", Some("300-3"));
    finish_busy(&mut rt);
    deliver_status(&mut rt);
    assert!(rt.state.hex_fresh_recording());
    let after = session(&rt);
    assert_eq!(after.id, pending.id);
    assert_eq!(after.pending_start_ms, pending.pending_start_ms);
    assert!(after.pending_start_ms.is_some());
    assert!(after.parts.is_empty());
});

#[test]
fn retired_start_requires_a_fresh_recheck_and_cannot_release_a_newer_command() {
    if isolated_api_test(
        "start::retired_start_requires_a_fresh_recheck_and_cannot_release_a_newer_command",
    ) {
        return;
    }
    let (api, mut rt) = fixture_runtime();
    let release_old = hold_start(&api, false, false, "idle");
    click_new(&mut rt);
    wait_starts(&api, 1);
    let command = rt.state.hex.start_command.as_ref().unwrap();
    let old = command.sequence;
    let trace = command.action.unwrap();
    rt.update(|s, _| s.live.as_mut().unwrap().age_past_start_timeout());
    deliver_status(&mut rt);
    assert!(rt.state.live.is_none());
    assert!(!rt.state.hex_record_busy());
    assert_eq!(rt.state.install_blocker(), INSTALL_WAIT);
    assert!(rt.state.hex.start_command.as_ref().unwrap().retired);

    click_new(&mut rt);
    finish_busy(&mut rt);
    assert_eq!(api.data.lock().unwrap().starts, 1);
    assert_eq!(
        rt.state.hex.error,
        Some("Hex has not answered the previous recording request. Try again.")
    );

    click_new(&mut rt);
    let early_recheck = take_hex_event(&mut rt, |event| {
        matches!(event, Event::Hex(Msg::RecheckStart(_)))
    });
    release_old.send(()).unwrap();
    apply_result_for_start(&mut rt, old);
    assert!(rt.state.hex_record_busy());
    rt.update(|s, _| s.apply_event(early_recheck));
    assert!(!rt.state.hex_record_busy());
    assert_eq!(rt.state.install_blocker(), None);
    assert!(rt.state.hex_start_needs_recheck());
    assert_eq!(api.data.lock().unwrap().starts, 1);
    let log = std::fs::read_to_string(sidenote::core::log_path()).unwrap();
    let terminal = format!("seq={trace} stage=command_accepted ");
    assert_eq!(
        log.lines().filter(|line| line.contains(&terminal)).count(),
        1
    );

    api.data.lock().unwrap().status_timeout = true;
    click_new(&mut rt);
    finish_busy(&mut rt);
    assert_eq!(api.data.lock().unwrap().starts, 1);
    assert!(rt.state.live.is_none() && rt.state.hex_start_needs_recheck());

    api.data.lock().unwrap().status_timeout = false;
    for meeting in [json!({}), json!({"state": "unexpected"})] {
        api.data.lock().unwrap().status_reply = Some(json!({
            "version": 6, "status": "status", "app_version": "test", "model": {},
            "features": {"meetings": true}, "meeting": meeting
        }));
        click_new(&mut rt);
        finish_busy(&mut rt);
        assert!(rt.state.hex.status.as_ref().is_some_and(Result::is_ok));
        assert_eq!(api.data.lock().unwrap().starts, 1);
        assert!(rt.state.live.is_none() && rt.state.hex_start_needs_recheck());
    }
    api.data.lock().unwrap().status_reply = None;
    let release_new = hold_start(&api, false, false, "idle");
    click_new(&mut rt);
    let recheck = take_hex_event(&mut rt, |event| {
        matches!(event, Event::Hex(Msg::RecheckStart(_)))
    });
    rt.update(|s, _| s.apply_event(recheck));
    let new = rt.state.hex.start_command.as_ref().unwrap().sequence;
    let meeting = session(&rt).id;
    assert_ne!(new, old);
    rt.update(|s, _| s.hex_apply(Msg::StartDone(old, StartOutcome::Unchanged)));
    assert!(rt.state.hex_record_busy());
    assert_eq!(rt.state.hex.start_command.as_ref().unwrap().sequence, new);
    assert_eq!(session(&rt).id, meeting);
    assert!(session(&rt).pending_start_ms.is_some());
    release_new.send(()).unwrap();
    finish_busy(&mut rt);
    assert_eq!(api.data.lock().unwrap().starts, 2);
}

#[test]
fn retired_resume_blocks_then_rechecks_its_meeting() {
    if isolated_api_test("start::retired_resume_blocks_then_rechecks_its_meeting") {
        return;
    }
    let (api, mut rt) = fixture_runtime();
    let id = restore_paused(&mut rt);
    let release = hold_start(&api, true, false, "idle");
    tap(&mut rt, "meeting-resume");
    wait_starts(&api, 1);
    let sequence = rt.state.hex.start_command.as_ref().unwrap().sequence;
    expire_pending(&mut rt);
    deliver_status(&mut rt);
    let saved = session(&rt);
    assert_eq!(saved.id, id);
    assert_eq!(saved.pending_start_ms, None);
    assert_eq!(saved.parts.len(), 1);
    assert_eq!(rt.state.live_notes.text, "matrix old notes");
    let root = sidenote::core::state_dir();
    let meeting =
        sidenote::core::Meeting::load_pending(&meeting_parts::inputs(&root).join(&id)).unwrap();
    let mut other = meeting_parts::Meeting::begin(&root, "200-2", 200).unwrap();
    other.pause(&root).unwrap();
    let other_view =
        sidenote::core::Meeting::load_pending(&meeting_parts::inputs(&root).join(&other.id))
            .unwrap();
    let recording = sidenote::core::meeting_delete::Eligibility::Recording;
    assert_eq!(rt.state.live_delete_refusal(&meeting), Some(recording));
    assert_eq!(rt.state.live_delete_refusal(&other_view), None);
    assert_eq!(rt.state.install_blocker(), INSTALL_WAIT);
    assert!(rt.state.hex.start_command.as_ref().unwrap().retired);
    release.send(()).unwrap();
    apply_result_for_start(&mut rt, sequence);
    assert_eq!(session(&rt).pending_start_ms, None);
    assert!(rt.state.hex_start_needs_recheck());
    assert_eq!(rt.state.live_delete_refusal(&meeting), None);
    assert_eq!(rt.state.install_blocker(), None);

    api.data.lock().unwrap().status_timeout = true;
    tap(&mut rt, "meeting-resume");
    finish_busy(&mut rt);
    assert_eq!(api.data.lock().unwrap().starts, 1);
    assert!(rt.state.hex_start_needs_recheck());
    api.data.lock().unwrap().status_timeout = false;

    tap(&mut rt, "meeting-resume");
    let recheck = take_hex_event(&mut rt, |event| {
        matches!(event, Event::Hex(Msg::RecheckResume(..)))
    });
    rt.update(|s, tx| s.select(&other.id, tx));
    rt.update(|s, _| s.apply_event(recheck));
    assert!(!rt.state.hex_record_busy());
    let saved_other = meeting_parts::read(&root, &other.id).unwrap().unwrap();
    assert!(saved_other.pending_start_ms.is_none());
    assert_eq!(api.data.lock().unwrap().starts, 1);
    assert!(!rt.state.hex_start_needs_recheck());

    let release = hold_start(&api, false, false, "idle");
    rt.update(|s, tx| {
        s.select(&id, tx);
        s.meeting_resume();
    });
    wait_starts(&api, 2);
    assert_eq!(session(&rt).id, id);
    assert!(session(&rt).pending_start_ms.is_some());
    release.send(()).unwrap();
    finish_busy(&mut rt);
    assert_eq!(api.data.lock().unwrap().starts, 2);
}

macro_rules! matrix_case {
    ($module:ident, $name:ident, $size:expr, $dark:expr, $body:ident $(, $arg:expr)*) => {
        #[test]
        fn $name() {
            if isolated_api_test(concat!("start::", stringify!($module), "::", stringify!($name))) {
                return;
            }
            let (api, mut rt) = fixture_runtime_at($size, $dark);
            super::$body(&api, &mut rt $(, $arg)*);
        }
    };
}

macro_rules! matrix_cases {
    ($module:ident, $body:ident $(, $arg:expr)*) => {
        mod $module {
            use super::*;
            matrix_case!($module, wide_light, WIDE, false, $body $(, $arg)*);
            matrix_case!($module, wide_dark, WIDE, true, $body $(, $arg)*);
            matrix_case!($module, phone_light, PHONE, false, $body $(, $arg)*);
            matrix_case!($module, phone_dark, PHONE, true, $body $(, $arg)*);
        }
    };
}

matrix_cases!(no_id_null, no_id_variant, None, false);
matrix_cases!(no_id_omitted, no_id_variant, None, true);
matrix_cases!(no_id_empty, no_id_variant, Some(""), false);
matrix_cases!(timing, timing_matrix);
matrix_cases!(resume, resume_matrix);
matrix_cases!(resume_attaches, resume_attaches_new_part);
matrix_cases!(pending_idle, pending_idle_navigation);
matrix_cases!(recording_then_error, late_error_matrix, true);
matrix_cases!(starting_then_error, late_error_matrix, false);
matrix_cases!(error_idle, error_idle_matrix);
matrix_cases!(record_new, record_new_meeting_waits_for_running_status);
matrix_cases!(starting_status, starting_titlebar_controls);
matrix_cases!(failed_start_and_resume, failed_start_retry_keeps_controls);

restore_test!(restart_keeps_pending_resume_until_one_fresh_candidate, {
    let (api, mut rt) = fixture_runtime();
    let id = restore_paused(&mut rt);
    let mut pending = session(&rt);
    let since = chrono::Utc::now().timestamp_millis() - 2_000;
    pending.pending_start_ms = Some(since);
    pending.save(&sidenote::core::state_dir()).unwrap();
    rt.state.live = None;
    scan_restore(&mut rt);
    let waiting = || {
        let m = meeting_parts::read(&sidenote::core::state_dir(), &id)
            .unwrap()
            .unwrap();
        assert_eq!(m.pending_start_ms, Some(since));
        assert_eq!(m.parts.len(), 1);
    };
    waiting(); // startup idle is an observation, not retirement
    start_fixture(&api, "recording", Some("300-3"));
    deliver_status(&mut rt); // ID precedes its manifest
    waiting();
    hex_complete("500-5", since + 60_000, 1000);
    start_fixture(&api, "recording", Some("500-5"));
    deliver_status(&mut rt);
    waiting();
    assert!(
        meeting_parts::owner(&sidenote::core::state_dir(), "500-5")
            .unwrap()
            .is_none()
    );
    start_fixture(&api, "recording", Some("300-3"));
    hex_complete("300-3", since + 1000, 1000);
    let hex = sidenote::core::meetings_dir();
    let bad = hex.join("400-4/manifest.json");
    std::fs::create_dir_all(&bad).unwrap();
    deliver_status(&mut rt);
    waiting(); // an unreadable candidate must not make the scan look unique
    meetings_pointer(&mut rt);
    tap(&mut rt, "recording-open");
    assert_eq!(session(&rt).id, id);
    assert!(rt.state.on_live());
    std::fs::remove_dir(&bad).unwrap();
    std::fs::remove_dir(bad.parent().unwrap()).unwrap();
    deliver_status(&mut rt);
    let resumed = session(&rt);
    assert_eq!(resumed.id, id);
    assert_eq!(resumed.parts[1].id, "300-3");
    assert_eq!(resumed.pending_start_ms, None);
});

restore_test!(accepted_start_does_not_use_a_preacceptance_sample, {
    let (api, mut rt) = fixture_runtime();
    let release = hold_start(&api, false, false, "idle");
    click_new(&mut rt);
    let since = session(&rt).pending_start_ms.unwrap();
    hex_complete("400-4", since, 1000);
    let mut cached = rt.state.hex.status.clone().unwrap().unwrap();
    cached.meeting_state = "recording".into();
    cached.recording = Some(sidenote::hex_engine::Recording {
        id: Some("400-4".into()),
        title: None,
        since: None,
        elapsed_seconds: Some(1),
    });
    rt.update(|s, _| s.hex_apply(Msg::ObservedStatus((Instant::now(), Ok(cached)))));
    release.send(()).unwrap();
    finish_busy(&mut rt);
    rt.update(|s, _| s.parts_sync());
    assert_eq!(session(&rt).pending_start_ms, Some(since));
    assert!(session(&rt).parts.is_empty());

    start_fixture(&api, "recording", Some("400-4"));
    deliver_status(&mut rt);
    rt.update(|s, _| s.parts_sync());
    let attached = session(&rt);
    assert_eq!(attached.pending_start_ms, None);
    assert_eq!(attached.parts.len(), 1);
    assert_eq!(attached.parts[0].id, "400-4");
});

restore_test!(timed_out_start_attaches_only_after_a_fresh_status, {
    let (api, mut rt) = fixture_runtime();
    api.data.lock().unwrap().start_reply = Some((504, String::new()));
    click_new(&mut rt);
    let pending = session(&rt);
    let since = pending.pending_start_ms.unwrap();
    hex_complete("400-4", since, 1000);
    start_fixture(&api, "recording", Some("400-4"));
    deliver_status(&mut rt);
    assert!(rt.state.hex_fresh_recording());
    finish_busy(&mut rt);
    assert_eq!(rt.state.hex.error, Some("Hex did not answer in time."));
    rt.update(|s, _| s.parts_sync());
    assert_eq!(session(&rt).pending_start_ms, Some(since));
    assert!(session(&rt).parts.is_empty());

    deliver_status(&mut rt);
    rt.update(|s, _| s.parts_sync());
    let attached = session(&rt);
    assert_eq!(attached.id, pending.id);
    assert_eq!(attached.pending_start_ms, None);
    assert_eq!(attached.parts.len(), 1);
    assert_eq!(attached.parts[0].id, "400-4");
});

fn pause_manifest(elapsed_seconds: i64, pid: u32) -> &'static str {
    let at = chrono::Utc::now().timestamp_millis() - elapsed_seconds * 1000;
    let id = format!("{at}-{pid}").leak();
    write_pause_manifest(id, at);
    id
}

fn write_pause_manifest(id: &str, at: i64) {
    let folder = sidenote::core::meetings_dir().join(id);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("manifest.json"),
        json!({"id":id,"status":"recording","created_at_ms":at}).to_string(),
    )
    .unwrap();
}

restore_test!(
    saved_meeting_pause_cannot_stop_the_different_live_meeting,
    {
        let (api, mut rt) = fixture_runtime();
        let root = sidenote::core::state_dir();
        let saved = meeting_parts::Meeting::begin(&root, "100-1", 100).unwrap();
        let active = meeting_parts::Meeting::begin(&root, "200-2", 200).unwrap();
        let active_id = active.id.clone();
        rt.update(|s, _| {
            let mut live = crate::ui::live::Live::scene(Phase::Recording, None);
            live.session = Some(active);
            s.live = Some(live);
            s.meetings = crate::ui::refresh::Data::read(s.refresh_options()).meetings;
            s.selected = Some(saved.id);
        });
        start_fixture(&api, "recording", Some("200-2"));
        deliver_status(&mut rt);
        tap(&mut rt, "meeting-pause");
        if rt.state.hex.record_busy {
            finish_busy(&mut rt);
        }
        api.assert_stops(0);
        assert_eq!(session(&rt).id, active_id);
        assert_eq!(
            rt.state.hex.error,
            Some("This meeting is not the live recording.")
        );
    }
);

restore_test!(scoped_pause_checks_an_unchanged_idless_recording, {
    let (api, mut rt) = fixture_runtime();
    let part = pause_manifest(1, 3);
    start_fixture(&api, "recording", Some(part));
    deliver_status(&mut rt);
    deliver_status(&mut rt);
    assert_eq!(session(&rt).parts[0].id, part);
    std::fs::create_dir_all(sidenote::core::meetings_dir().join("100-1")).unwrap();
    start_fixture(&api, "recording", None);
    deliver_status(&mut rt);
    let status_checks = |api: &Fixture| {
        api.data
            .lock()
            .unwrap()
            .commands
            .iter()
            .filter(|command| command.as_str() == "status")
            .count()
    };
    let before = status_checks(&api);
    tap(&mut rt, "recording-open");
    tap(&mut rt, "meeting-pause");
    finish_busy(&mut rt);
    assert!(status_checks(&api) > before);
    api.assert_stops(1);
});

restore_test!(pause_checks_ownership_acquired_during_the_click, {
    let (api, mut rt) = fixture_runtime();
    let part = pause_manifest(1, 3);
    std::fs::remove_dir_all(sidenote::core::meetings_dir().join(part)).unwrap();
    start_fixture(&api, "recording", Some(part));
    deliver_status(&mut rt);
    tap(&mut rt, "recording-open");
    assert!(rt.state.live.as_ref().unwrap().session.is_none());
    let (at, _) = part.split_once('-').unwrap();
    write_pause_manifest(part, at.parse().unwrap());
    pause_manifest(1, 4);
    start_fixture(&api, "recording", None);
    tap(&mut rt, "meeting-pause");
    finish_busy(&mut rt);
    assert_eq!(session(&rt).parts[0].id, part);
    api.assert_stops(0);
});

restore_test!(
    scoped_pause_refuses_an_idless_replacement_without_a_folder,
    {
        let (api, mut rt) = fixture_runtime();
        let part = pause_manifest(31, 3);
        start_fixture(&api, "recording", Some(part));
        api.data.lock().unwrap().elapsed_seconds = 31;
        deliver_status(&mut rt);
        tap(&mut rt, "recording-open");
        deliver_status(&mut rt);
        assert_eq!(session(&rt).parts[0].id, part);
        start_fixture(&api, "recording", None);
        api.data.lock().unwrap().elapsed_seconds = 1;
        tap(&mut rt, "meeting-pause");
        finish_busy(&mut rt);
        api.assert_stops(0);
    }
);

fn titlebar_stop_after_id_disappears(elapsed_before_click: u64, stops: usize) {
    let (api, mut rt) = fixture_runtime();
    start_fixture(&api, "recording", Some("300-3"));
    api.data.lock().unwrap().elapsed_seconds = elapsed_before_click;
    deliver_status(&mut rt);
    assert!(
        rt.state
            .live
            .as_ref()
            .is_none_or(|live| live.session.is_none())
    );
    start_fixture(&api, "recording", None);
    api.data.lock().unwrap().elapsed_seconds = 1;
    tap(&mut rt, "hex-stop");
    finish_busy(&mut rt);
    api.assert_stops(stops);
}

restore_test!(titlebar_stop_refuses_an_idless_replacement, {
    titlebar_stop_after_id_disappears(31, 0);
});

restore_test!(titlebar_stop_accepts_the_same_start_without_an_id, {
    titlebar_stop_after_id_disappears(1, 1);
});

#[test]
fn scoped_stop_waits_for_receipt_when_hex_disappears() {
    use sidenote::hex_engine::{Capabilities, EngineState, Feature, HexError, Support};
    use std::time::{Duration, Instant};

    crate::test_paths::isolate();
    let mut state = State::new();
    state.hex.caps = Some(Capabilities::from([
        (Feature::RecordStart, Support::Supported),
        (Feature::RecordStop, Support::Supported),
        (Feature::RecorderScopedStop, Support::Supported),
    ]));
    let rec = 7;
    let now = Instant::now();
    state.hex_begin_stop(rec, now, true);
    let finished = now + Duration::from_millis(1);
    assert!(state.hex_stop_command_finished(rec, now, finished));
    let sent = finished + Duration::from_millis(1);
    let gone: Result<EngineState, HexError> = Err(HexError::HexNotRunning);
    assert_eq!(state.hex_observed_stop(sent, &gone, true), None);
    assert!(state.hex.stop.is_some());

    let mut live = crate::ui::live::Live::scene(Phase::Recording, None);
    live.session = Some(meeting_parts::Meeting {
        id: "100-1".into(),
        phase: meeting_parts::Phase::Recording,
        parts: vec![meeting_parts::Part {
            id: "100-1".into(),
            started_ms: 100,
            duration_ms: 1000,
        }],
        ..Default::default()
    });
    state.live = Some(live);
    state.hex_bind_stop_input("100-1", 0, false);
    state.hex_acknowledge_stop(None);
    let resent = sent + Duration::from_millis(1);
    assert_eq!(state.hex_observed_stop(resent, &gone, true), Some(rec));

    let mut legacy = State::new();
    legacy.hex.caps = Some(Capabilities::from([
        (Feature::RecordStart, Support::Supported),
        (Feature::RecordStop, Support::Supported),
    ]));
    let legacy_now = Instant::now();
    legacy.hex_begin_stop(rec, legacy_now, true);
    assert!(legacy.hex_stop_command_finished(
        rec,
        legacy_now,
        legacy_now + Duration::from_millis(1)
    ));
    let legacy_sent = legacy_now + Duration::from_millis(2);
    assert_eq!(
        legacy.hex_observed_stop(legacy_sent, &gone, true),
        Some(rec)
    );
    assert!(legacy.hex.stop.is_some());
}

#[test]
fn scoped_stop_offers_a_way_out_when_hex_stays_down() {
    use sidenote::hex_engine::{EngineState, HexError};
    use std::time::{Duration, Instant};

    fn scoped_pending() -> State {
        use sidenote::hex_engine::{Capabilities, Feature, HexError, Support};
        use std::time::{Duration, Instant};

        crate::test_paths::isolate();
        let mut state = State::new();
        state.hex.caps = Some(Capabilities::from([
            (Feature::RecordStart, Support::Supported),
            (Feature::RecordStop, Support::Supported),
            (Feature::RecorderScopedStop, Support::Supported),
        ]));
        let rec = 7;
        let now = Instant::now();
        state.hex_begin_stop(rec, now, true);
        let finished = now + Duration::from_millis(1);
        assert!(state.hex_stop_command_finished(rec, now, finished));
        let mut live = crate::ui::live::Live::scene(Phase::Recording, None);
        live.session = Some(meeting_parts::Meeting {
            id: "100-1".into(),
            phase: meeting_parts::Phase::Recording,
            parts: vec![meeting_parts::Part {
                id: "100-1".into(),
                started_ms: 100,
                duration_ms: 1000,
            }],
            ..Default::default()
        });
        state.live = Some(live);
        state.hex_bind_stop_input("100-1", 0, false);
        // The Stop command fails but the scoped wait stays pending.
        state.hex_stop_failed(rec, &HexError::Timeout, false, false);
        assert!(state.hex.stop.is_some());
        state.hex.status = Some(Err(HexError::HexNotRunning));
        state
    }

    // A scoped Stop whose command fails stays pending while Hex is down.
    let mut state = scoped_pending();
    // No way out while the first deadline is still running.
    assert!(!state.hex_stop_wait_abandonable());
    assert!(state.hex_stop_tick(Instant::now() + Duration::from_secs(31), &mut Tx::default()));
    assert!(state.hex.stop.is_some());
    // The first expiry alone does not offer the way out: no recheck ran yet.
    assert!(!state.hex_stop_wait_abandonable());
    state.hex_recheck_stop();
    assert!(
        state
            .hex
            .stop
            .as_ref()
            .is_some_and(|stop| stop.deadline.is_some())
    );
    // No way out while the recheck deadline is still running.
    assert!(!state.hex_stop_wait_abandonable());
    assert!(state.hex_stop_tick(Instant::now() + Duration::from_secs(31), &mut Tx::default()));
    // After one recheck expiry with Hex still down and no acknowledgement,
    // the exit action is offered.
    assert!(state.hex_stop_wait_abandonable());
    assert_eq!(stop::STOP_WAIT_ACTION, "Stop waiting");
    assert!(
        !stop::STOP_WAIT_MESSAGE.contains("Hex"),
        "the way-out copy must not name Hex"
    );

    // Invoking it clears the stop so Start is possible again, leaves no
    // receipt error behind, and never marks the meeting stopped or ended.
    let phase_before = state.live.as_ref().map(|live| live.phase);
    state.hex_abandon_stop_wait();
    assert!(state.hex.stop.is_none());
    assert!(!state.hex_record_busy());
    assert!(state.hex.pending_stop_receipts.is_empty());
    assert_eq!(state.hex_receipt_error(), None);
    assert_eq!(state.live.as_ref().map(|live| live.phase), phase_before);
    assert_eq!(
        state
            .live
            .as_ref()
            .and_then(|live| live.session.as_ref().map(|m| m.id.as_str())),
        Some("100-1")
    );

    // An acknowledged receipt never offers the way out, even after the same
    // deadline and recheck expiries.
    let mut acked = scoped_pending();
    acked.hex_acknowledge_stop(None);
    assert!(acked.hex_stop_tick(Instant::now() + Duration::from_secs(31), &mut Tx::default()));
    acked.hex_recheck_stop();
    assert!(acked.hex_stop_tick(Instant::now() + Duration::from_secs(31), &mut Tx::default()));
    assert!(acked.hex.stop.is_some());
    assert!(!acked.hex_stop_wait_abandonable());
    let gone: Result<EngineState, HexError> = Err(HexError::HexNotRunning);
    let sent = Instant::now() + Duration::from_secs(1);
    assert!(acked.hex_observed_stop(sent, &gone, true).is_some());
}
