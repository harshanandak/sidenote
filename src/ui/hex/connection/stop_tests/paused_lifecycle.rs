use super::*;
use sidenote::core::{self, meeting_delete, notes};

const NOTES: &str = "Keep these notes across restart";
const PART: &str = "300-3";

macro_rules! paused_test {
    ($name:ident, $body:block) => {
        #[test]
        fn $name() {
            if isolated_api_test(concat!("start::paused_lifecycle::", stringify!($name))) {
                return;
            }
            crate::ui::hex::SKIP_INSTALL_DETECT.set(true);
            crate::test_paths::isolate();
            let root = core::state_dir();
            std::fs::create_dir_all(&root).unwrap();
            let mut config = core::Config::default();
            config.notes = Some(notes::NotesSettings::default());
            std::fs::write(
                root.join("config.json"),
                serde_json::to_vec(&config).unwrap(),
            )
            .unwrap();
            $body
        }
    };
}

fn start_and_pause(api: &Fixture, rt: &mut Runtime<State>) -> meeting_parts::Meeting {
    start_fixture(api, "idle", None);
    begin_idle(rt);
    let started = session(rt).pending_start_ms.unwrap();
    hex_complete(PART, started, 1000);
    {
        let mut data = api.data.lock().unwrap();
        data.meeting_state = Some("recording");
        data.id = Some(PART);
        data.omit_elapsed = true;
    }
    deliver_status(rt);
    assert_eq!(rt.state.live.as_ref().unwrap().phase, Phase::Recording);
    assert_eq!(
        rt.state.install_blocker(),
        Some("Stop the recording before installing.")
    );
    tap(rt, "meeting-pause");
    finish_busy(rt);
    api.assert_stops(1);
    assert!(rt.state.hex_stop_confirmed());
    assert_eq!(rt.state.live.as_ref().unwrap().phase, Phase::Paused);
    let paused = session(rt);
    assert_eq!(paused.parts.len(), 1);
    assert_eq!(paused.parts[0].id, PART);
    assert_eq!(paused.phase, meeting_parts::Phase::Paused);
    assert_eq!(paused.requested_parts, 0);
    write_notes(rt, NOTES);
    assert_eq!(
        rt.state.install_blocker(),
        Some("Save your meeting notes before installing.")
    );
    paused
}

fn close(rt: &mut Runtime<State>) {
    let mut tx = rune::Tx::default();
    assert!(crate::ui::window::request_close(&mut rt.state, &mut tx));
    let mut expected = rune::Tx::default();
    expected.quit();
    assert_eq!(format!("{tx:?}"), format!("{expected:?}"));
}

fn reopen() -> Runtime<State> {
    let mut state = State::new();
    state.listener_probed(
        Some(ListenerStatus {
            ready: true,
            ..Default::default()
        }),
        None,
    );
    state.hex_apply(Msg::Caps(
        "test".into(),
        Ok(Capabilities::from([
            (Feature::RecordStart, Support::Supported),
            (Feature::RecordStop, Support::Supported),
        ])),
    ));
    state.hex_apply(Msg::ObservedStatus(command_status_sample(&state)));
    runtime(state, WIDE, false)
}

fn assert_restored(rt: &Runtime<State>, saved: &meeting_parts::Meeting, marker: Option<i64>) {
    let live = rt.state.live.as_ref().unwrap();
    assert_eq!(live.phase, Phase::Paused);
    assert_eq!(rt.state.live_notes.text, NOTES);
    assert_eq!(session(rt).id, saved.id);
    assert_eq!(session(rt).parts.len(), 1);
    assert_eq!(session(rt).parts[0].id, PART);
    assert_eq!(session(rt).start_ms(), saved.start_ms());
    assert_eq!(session(rt).pending_start_ms, marker);
    assert_eq!(session(rt).requested_parts, 0);
    assert_eq!(
        element(rt, "live-title").text.unwrap(),
        title_at(saved.start_ms().unwrap())
    );
    assert!(notes::status_record(&core::state_dir(), &saved.id).is_none());
}

paused_test!(live_logo_pause_and_resume_preserve_the_ask_draft, {
    logo_pause_and_resume(false);
});

paused_test!(saved_logo_pause_and_resume_preserve_the_ask_draft, {
    logo_pause_and_resume(true);
});

fn logo_pause_and_resume(saved: bool) {
    let (api, mut rt) = fixture_runtime();
    crate::ui::scene_agents(&mut rt.state, &["codex"]);
    start_fixture(&api, "idle", None);
    begin_idle(&mut rt);
    let first = session(&rt);
    hex_complete(PART, first.pending_start_ms.unwrap(), 760_000);
    api.data.lock().unwrap().omit_elapsed = true;
    start_fixture(&api, "recording", Some(PART));
    deliver_status(&mut rt);
    if saved {
        let path = meeting_parts::inputs(&core::state_dir()).join(&first.id);
        std::fs::write(path.join("english-summary.json"), r#"{"title":"Fixture"}"#).unwrap();
        rt.update(|s, _| {
            s.meetings = crate::ui::refresh::Data::read(s.refresh_options()).meetings;
            s.meeting_ui.tabs = false;
        });
        meetings_pointer(&mut rt);
        tap(&mut rt, &format!("meeting-{}", first.id));
        tap(&mut rt, "notes-inspector-open");
        assert_eq!(rt.state.selected.as_deref(), Some(first.id.as_str()));
    }
    assert_eq!(rt.state.on_live(), !saved);
    tap(&mut rt, "ask-input");
    type_text(&mut rt, "An invented draft");
    let assert_context = |rt: &Runtime<State>| {
        assert_eq!(element(rt, "recording-pill-time").text.unwrap(), "12:40");
        assert_eq!(rt.state.question.text, "An invented draft");
        let meeting = session(rt);
        assert_eq!(meeting.id, first.id);
        assert_eq!(meeting.requested_parts, 0);
    };
    assert_context(&rt);
    tap(&mut rt, "meeting-pause");
    finish_busy(&mut rt);
    api.assert_stops(1);
    assert_eq!(session(&rt).phase, meeting_parts::Phase::Paused);
    assert_context(&rt);
    let release = hold_start(&api, false, false, "idle");
    rt.frame(0.0);
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    let input = element(&rt, "ask-input").rect;
    rt.update(|_, tx| tx.focus("meeting-resume", true));
    rt.frame(0.0);
    assert!(element(&rt, "meeting-resume").focused);
    type_text(&mut rt, " ");
    assert_context(&rt);
    assert!(!element(&rt, "meeting-resume").focusable);
    assert_eq!(element(&rt, "ask-input").rect, input);
    hex_complete("400-4", session(&rt).pending_start_ms.unwrap(), 0);
    start_fixture(&api, "recording", Some("400-4"));
    release.send(()).unwrap();
    finish_busy(&mut rt);
    observed(&mut rt);
    deliver_status(&mut rt);
    assert_eq!(session(&rt).parts[1].id, "400-4");
    assert!(element(&rt, "meeting-pause").focusable);
    assert_context(&rt);
}

paused_test!(paused_close_reopens_with_notes_and_admits_manual_install, {
    let (api, mut rt) = fixture_runtime();
    let paused = start_and_pause(&api, &mut rt);
    close(&mut rt);
    drop(rt);

    let root = core::state_dir();
    let empty = empty_paused(&root, paused.start_ms().unwrap() - 60_000);
    let mut rt = reopen();
    assert_restored(&rt, &paused, None);
    assert!(meeting_parts::read(&root, &empty.id).unwrap().is_none());
    assert!(!meeting_parts::inputs(&root).join(&empty.id).exists());

    rt.state.updates.status.phase = sidenote::updates::Phase::Ready;
    let (entered, receipt) = mpsc::channel();
    rt.state
        .install_update_with(move |_| {
            entered.send(()).unwrap();
            Err("fixture stopped before updater launch".into())
        })
        .expect("saved paused page refused manual install")
        .join()
        .unwrap();
    receipt.try_recv().unwrap();
    rt.state.meeting_resume();
    assert_eq!(session(&rt).pending_start_ms, None);
    assert_eq!(api.data.lock().unwrap().starts, 1);
    api.assert_stops(1);
});

paused_test!(interrupted_resume_reopens_the_original_pause, {
    let (api, mut rt) = fixture_runtime();
    let paused = start_and_pause(&api, &mut rt);
    close(&mut rt);
    drop(rt);
    let mut rt = reopen();
    rt.update(|s, _| crate::ui::updates::settings_fixture(s));
    rt.frame(0.2);
    tap(&mut rt, "meeting-resume");
    finish_busy(&mut rt);
    let root = core::state_dir();
    let pending = meeting_parts::read(&root, &paused.id).unwrap().unwrap();
    assert!(pending.pending_start_ms.is_some());
    drop(rt);

    let mut reopened = reopen();
    assert_restored(&reopened, &paused, pending.pending_start_ms);
    let saved = meeting_parts::read(&root, &paused.id).unwrap().unwrap();
    assert_eq!(saved.pending_start_ms, pending.pending_start_ms);

    expire_pending(&mut reopened);
    let expired = session(&reopened).pending_start_ms;
    reopened.frame(0.2);
    assert_restored(&reopened, &paused, expired);

    let incomplete = core::meetings_dir().join("400-4");
    std::fs::create_dir_all(incomplete.join("manifest.json")).unwrap();
    deliver_status(&mut reopened);
    reopened.update(|s, _| finish_part_recovery(s));
    assert_restored(&reopened, &paused, expired);
    std::fs::remove_dir(incomplete.join("manifest.json")).unwrap();
    std::fs::remove_dir(incomplete).unwrap();

    deliver_status(&mut reopened);
    reopened.update(|s, _| finish_part_recovery(s));
    reopened.frame(0.2);
    assert_restored(&reopened, &paused, None);
    let saved = meeting_parts::read(&root, &paused.id).unwrap().unwrap();
    assert_eq!(saved.pending_start_ms, None);
    assert!(element(&reopened, "meeting-resume").focusable);
    assert!(element(&reopened, "meeting-generate").focusable);
    assert_eq!(api.data.lock().unwrap().starts, 2);
    api.assert_stops(1);
});

paused_test!(recycled_pause_stays_gone_after_catch_up_and_restart, {
    let (api, mut rt) = fixture_runtime();
    let paused = start_and_pause(&api, &mut rt);
    close(&mut rt);
    drop(rt);

    let root = core::state_dir();
    let hex = core::meetings_dir();
    let original = hex.join(PART);
    hex_complete(PART, paused.start_ms().unwrap(), 30_000);
    let segment = serde_json::json!({
        "start_ms": 0,
        "end_ms": 30_000,
        "source": "microphone",
        "text": "These synthetic remarks describe a weekly planning meeting where the team reviews priorities, assigns owners, compares delivery dates, and agrees to check progress at the next scheduled session."
    });
    std::fs::write(original.join("transcript.ndjson"), format!("{segment}\n")).unwrap();
    assert_eq!(
        core::recording_guard::eligibility(&root, &hex, PART).unwrap(),
        core::recording_guard::Eligibility::Eligible
    );
    let storage = meeting_delete::Storage::new(&hex, &root).unwrap();
    storage
        .delete(
            &paused.id,
            "Synthetic paused meeting".into(),
            chrono::Utc::now().timestamp_millis(),
            |ids| {
                assert!(ids.contains(PART));
                Ok(meeting_delete::Eligibility::Ready)
            },
            |_| Ok(()),
        )
        .unwrap();
    assert!(original.is_dir());
    assert!(!meeting_parts::held_in(&root, &hex, PART).unwrap());
    assert_eq!(notes::settings().unwrap().engine(), notes::Engine::App);
    notes::queue::catch_up(None).unwrap();
    let reopened = reopen();
    no_restored_page(&reopened);
    assert!(meeting_parts::read(&root, &paused.id).unwrap().is_none());
    assert!(!meeting_parts::inputs(&root).join(&paused.id).exists());
    for id in [&*paused.id, PART] {
        assert!(notes::status_record(&root, id).is_none());
        assert!(reopened.state.meetings.iter().all(|m| m.id != id));
    }

    // Use catch-up's enqueue path for the control without starting a notes worker.
    let control_id = "400-4";
    let control = hex.join(control_id);
    std::fs::create_dir(&control).unwrap();
    for name in ["manifest.json", "transcript.ndjson"] {
        std::fs::copy(original.join(name), control.join(name)).unwrap();
    }
    notes::queue::enqueue(control_id).unwrap();
    assert_eq!(
        notes::status_record(&root, control_id).unwrap().state,
        notes::JobState::Queued
    );
    assert_eq!(api.data.lock().unwrap().starts, 1);
    api.assert_stops(1);
});
