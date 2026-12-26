use super::api::{FakeNative, Fixture};
use super::*;
use crate::ui::{live::Phase, theme, view};
use rune::{Env, Key, Runtime, text::TextSystem};
use sidenote::{
    core::{self, meeting_delete, meeting_parts, notes},
    updates::ListenerStatus,
};
use std::sync::{Arc, mpsc};

const WIDE: (f32, f32) = (1334.0, 900.0);
const PART: &str = "400-4";
const DRAFT: &str = "An invented draft";
const NOTES: &str = "Keep these notes across restart";

macro_rules! paused_test {
    ($name:ident, $body:block) => {
        #[test]
        fn $name() {
            if isolated_api_test(concat!("native_pause::", stringify!($name))) {
                return;
            }
            crate::ui::hex::SKIP_INSTALL_DETECT.set(true);
            crate::test_paths::isolate();
            let root = sidenote::core::state_dir();
            std::fs::create_dir_all(&root).unwrap();
            let mut config = sidenote::core::Config::default();
            config.notes = Some(sidenote::core::notes::NotesSettings::default());
            std::fs::write(
                root.join("config.json"),
                serde_json::to_vec(&config).unwrap(),
            )
            .unwrap();
            $body
        }
    };
}

/// Boxed: tests that reopen the app hold several runtimes, too large for one test thread's stack.
fn runtime(state: State) -> Box<Runtime<State>> {
    let mut rt = Box::new(Runtime::with_text(
        state,
        view,
        WIDE,
        Env::default(),
        TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
    ));
    rt.set_system_dark(false);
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

fn settle(rt: &mut Runtime<State>) {
    rt.frame(0.0);
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
}

fn type_text(rt: &mut Runtime<State>, text: &str) {
    rt.key(Key::Text(text.into()).into());
    rt.frame(0.2);
}

fn finish_busy(rt: &mut Runtime<State>) {
    let until = Instant::now() + Duration::from_secs(15);
    while rt.state.hex_record_busy() {
        let event = rt
            .state
            .events_rx
            .recv_timeout(until.saturating_duration_since(Instant::now()))
            .expect("recorder command completion");
        rt.update(|s, _| s.apply_event(event));
    }
    rt.frame(0.2);
}

fn fixture_runtime() -> (Fixture, Arc<FakeNative>, Box<Runtime<State>>) {
    let (api, mut state, _) = Fixture::start_idle();
    crate::ui::updates::settings_fixture(&mut state);
    state.listener_probed(
        Some(ListenerStatus {
            ready: true,
            ..Default::default()
        }),
        None,
    );
    let fake = Fixture::use_fake_native(&mut state);
    let idle = command_status_sample(&state);
    state.hex_apply(Msg::ObservedStatus(idle));
    (api, fake, runtime(state))
}

fn session(rt: &Runtime<State>) -> meeting_parts::Meeting {
    rt.state
        .live
        .as_ref()
        .and_then(|live| live.session.clone())
        .expect("meeting session")
}

fn now_ms() -> u64 {
    u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap()
}

fn begin_native(rt: &mut Runtime<State>, fake: &FakeNative) {
    assert_eq!(crate::ui::hex::new_meeting_blocked(&rt.state), None);
    tap(rt, crate::ui::nav::TITLEBAR_NEW_MEETING);
    finish_busy(rt);
    rt.update(|s, _| s.live_sync());
    rt.frame(0.2);
    assert_eq!(fake.starts(), 1);
    assert_eq!(rt.state.hex.error, None);
    assert_eq!(rt.state.live.as_ref().unwrap().phase, Phase::Recording);
    let started = session(rt);
    assert_eq!(started.pending_start_ms, None);
    assert_eq!(started.parts.len(), 1);
    assert_eq!(started.parts[0].id, PART);
}

fn age_recording(fake: &FakeNative) {
    let mut status = fake.status.lock().unwrap();
    let sidenote_recorder::RecorderStatus::Recording { started_at_ms, .. } = &mut *status else {
        panic!("fake native recorder is not recording");
    };
    *started_at_ms = now_ms().saturating_sub(760_000);
}

fn meetings_pointer(rt: &mut Runtime<State>) {
    if rt.find("nav-meetings").is_none() {
        tap(rt, "sidebar-toggle");
    }
    tap(rt, "nav-meetings");
}

paused_test!(live_logo_pause_and_resume_preserve_the_ask_draft, {
    logo_pause_and_resume(false);
});

paused_test!(saved_logo_pause_and_resume_preserve_the_ask_draft, {
    logo_pause_and_resume(true);
});

fn logo_pause_and_resume(saved: bool) {
    let (api, fake, mut rt) = fixture_runtime();
    crate::ui::scene_agents(&mut rt.state, &["codex"]);
    begin_native(&mut rt, &fake);
    age_recording(&fake);
    rt.update(|s, _| s.live_sync());
    rt.frame(0.2);
    let first = session(&rt);
    let first_id = first.id.clone();
    if saved {
        let path = meeting_parts::inputs(&sidenote::core::state_dir()).join(&first.id);
        std::fs::write(path.join("english-summary.json"), r#"{"title":"Fixture"}"#).unwrap();
        rt.update(|s, _| {
            s.meetings = crate::ui::refresh::Data::read(s.refresh_options()).meetings;
            s.meeting_ui.tabs = false;
        });
        meetings_pointer(&mut rt);
        tap(&mut rt, &format!("meeting-{first_id}"));
        assert_eq!(rt.state.selected.as_deref(), Some(first_id.as_str()));
    }
    assert_eq!(rt.state.on_live(), !saved);
    tap(&mut rt, "ask-input");
    type_text(&mut rt, DRAFT);
    let assert_context = |rt: &Runtime<State>| {
        assert_eq!(element(rt, "recording-pill-time").text.unwrap(), "12:40");
        assert_eq!(rt.state.question.text, DRAFT);
        let meeting = session(rt);
        assert_eq!(meeting.id, first_id);
        assert_eq!(meeting.requested_parts, 0);
        assert_eq!(meeting.parts.len(), 1);
        assert_eq!(meeting.parts[0].id, PART);
    };
    assert_context(&rt);

    tap(&mut rt, "meeting-pause");
    assert_eq!(fake.pauses(), 1);
    assert_eq!(fake.resumes(), 0);
    assert_eq!(api.data.lock().unwrap().stops, 0);
    assert!(rt.state.native_paused());
    assert!(element(&rt, "meeting-resume").focusable);
    assert_eq!(session(&rt).id, first_id);
    assert_eq!(session(&rt).parts.len(), 1);
    assert_context(&rt);

    rt.update(|_, tx| tx.focus("meeting-resume", true));
    settle(&mut rt);
    let paused_input = element(&rt, "ask-input").rect;
    assert!(element(&rt, "meeting-resume").focused);
    type_text(&mut rt, " ");
    settle(&mut rt);
    assert_eq!(fake.resumes(), 1);
    assert!(!rt.state.native_paused());
    assert!(
        !rt.elements()
            .into_iter()
            .any(|element| element.key.as_deref() == Some("meeting-resume") && !element.exiting)
    );
    assert!(element(&rt, "meeting-pause").focusable);
    assert_eq!(element(&rt, "ask-input").rect, paused_input);
    assert_context(&rt);
    assert_eq!(fake.starts(), 1);
    assert_eq!(api.data.lock().unwrap().starts, 0);
    assert_eq!(api.data.lock().unwrap().stops, 0);
}

fn write_notes(rt: &mut Runtime<State>, text: &str) {
    tap(rt, "live-notes-input");
    type_text(rt, text);
    assert_eq!(rt.state.live_notes.text, text);
}

fn hex_complete(id: &str, at: i64, ms: u64) {
    let folder = core::meetings_dir().join(id);
    std::fs::create_dir_all(&folder).unwrap();
    let manifest = serde_json::json!({
        "id": id,
        "status": "complete",
        "created_at_ms": at,
        "duration_ms": ms,
    });
    std::fs::write(folder.join("manifest.json"), manifest.to_string()).unwrap();
}

fn title_at(ms: i64) -> String {
    let at = chrono::DateTime::from_timestamp_millis(ms).unwrap();
    format!(
        "Meeting at {}",
        at.with_timezone(&chrono::Local).format("%H:%M")
    )
}

fn empty_paused(root: &std::path::Path, started: i64) -> meeting_parts::Meeting {
    let mut saved = meeting_parts::Meeting::pending(root, started).unwrap();
    saved.pending_start_ms = None;
    saved.pause(root).unwrap();
    saved
}

fn expire_pending(rt: &mut Runtime<State>) {
    rt.update(|s, _| {
        let m = s
            .live
            .as_mut()
            .and_then(|live| live.session.as_mut())
            .unwrap();
        m.pending_start_ms = Some(chrono::Utc::now().timestamp_millis() - 26_000);
        let root = core::state_dir();
        m.save(&root).unwrap();
        if m.parts.is_empty() {
            m.write_view(&root).unwrap();
        }
    });
}

fn no_restored_page(rt: &Runtime<State>) {
    assert!(rt.state.live.is_none());
    assert!(rt.find("live-title").is_none());
    assert!(rt.find("recording-open").is_none());
}

fn deliver_status(rt: &mut Runtime<State>) {
    rt.update(|s, _| {
        let sample = command_status_sample(s);
        s.hex_apply(Msg::ObservedStatus(sample));
    });
    rt.frame(0.2);
}

fn start_and_pause(
    api: &Fixture,
    fake: &FakeNative,
    rt: &mut Runtime<State>,
) -> meeting_parts::Meeting {
    begin_native(rt, fake);
    assert_eq!(rt.state.live.as_ref().unwrap().phase, Phase::Recording);
    assert_eq!(
        rt.state.install_blocker(),
        Some("Stop the recording before installing.")
    );
    tap(rt, "meeting-pause");
    assert_eq!(fake.pauses(), 1);
    assert_eq!(fake.resumes(), 0);
    assert_eq!(api.data.lock().unwrap().stops, 0);
    assert!(rt.state.native_paused());
    let paused = session(rt);
    assert_eq!(paused.parts.len(), 1);
    assert_eq!(paused.parts[0].id, PART);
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

fn reopen() -> (Box<Runtime<State>>, Arc<FakeNative>) {
    let mut state = State::new();
    state.listener_probed(
        Some(ListenerStatus {
            ready: true,
            ..Default::default()
        }),
        None,
    );
    let fake = Fixture::use_fake_native(&mut state);
    state.hex_apply(Msg::Caps(
        "test".into(),
        Ok(Capabilities::from([
            (Feature::RecordStart, Support::Supported),
            (Feature::RecordStop, Support::Supported),
        ])),
    ));
    state.hex_apply(Msg::ObservedStatus(command_status_sample(&state)));
    (runtime(state), fake)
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

paused_test!(paused_close_reopens_with_notes_and_admits_manual_install, {
    let (api, fake, mut rt) = fixture_runtime();
    let paused = start_and_pause(&api, &fake, &mut rt);
    close(&mut rt);
    drop(rt);
    hex_complete(PART, paused.start_ms().unwrap(), 1000);

    let root = core::state_dir();
    let empty = empty_paused(&root, paused.start_ms().unwrap() - 60_000);
    let (mut rt, _) = reopen();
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
    assert_eq!(fake.starts(), 1);
    assert_eq!(fake.pauses(), 1);
    assert_eq!(api.data.lock().unwrap().starts, 0);
    api.assert_stops(0);
});

paused_test!(interrupted_resume_reopens_the_original_pause, {
    let (api, fake, mut rt) = fixture_runtime();
    let paused = start_and_pause(&api, &fake, &mut rt);
    close(&mut rt);
    drop(rt);
    hex_complete(PART, paused.start_ms().unwrap(), 1000);

    let (mut rt, resume_fake) = reopen();
    let (arrived, release) = resume_fake.hold_start();
    rt.update(|s, _| crate::ui::updates::settings_fixture(s));
    rt.frame(0.2);
    tap(&mut rt, "meeting-resume");
    arrived
        .recv_timeout(Duration::from_secs(5))
        .expect("native resume start reached backend");
    let root = core::state_dir();
    let pending = meeting_parts::read(&root, &paused.id).unwrap().unwrap();
    assert!(pending.pending_start_ms.is_some());
    drop(rt);
    drop(release);

    let (mut reopened, _) = reopen();
    assert_restored(&reopened, &paused, pending.pending_start_ms);
    let saved = meeting_parts::read(&root, &paused.id).unwrap().unwrap();
    assert_eq!(saved.pending_start_ms, pending.pending_start_ms);

    expire_pending(&mut reopened);
    let expired = session(&reopened).pending_start_ms;
    reopened.frame(0.2);
    assert_restored(&reopened, &paused, expired);

    let incomplete = core::meetings_dir().join(format!("500-{}", std::process::id()));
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
    assert_eq!(fake.starts(), 1);
    assert_eq!(fake.pauses(), 1);
    assert_eq!(resume_fake.starts(), 1);
    assert_eq!(api.data.lock().unwrap().starts, 0);
    api.assert_stops(0);
});

paused_test!(recycled_pause_stays_gone_after_catch_up_and_restart, {
    let (api, fake, mut rt) = fixture_runtime();
    let paused = start_and_pause(&api, &fake, &mut rt);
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
    let (reopened, _) = reopen();
    no_restored_page(&reopened);
    assert!(meeting_parts::read(&root, &paused.id).unwrap().is_none());
    assert!(!meeting_parts::inputs(&root).join(&paused.id).exists());
    for id in [&*paused.id, PART] {
        assert!(notes::status_record(&root, id).is_none());
        assert!(reopened.state.meetings.iter().all(|m| m.id != id));
    }

    let control_id = "500-5";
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
    assert_eq!(fake.starts(), 1);
    assert_eq!(fake.pauses(), 1);
    assert_eq!(api.data.lock().unwrap().starts, 0);
    api.assert_stops(0);
});
