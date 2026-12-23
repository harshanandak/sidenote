use super::api::{FakeNative, Fixture};
use super::*;
use crate::ui::{live::Phase, theme, view};
use rune::{Env, Key, Runtime, text::TextSystem};
use sidenote::{core::meeting_parts, updates::ListenerStatus};
use std::sync::Arc;

const WIDE: (f32, f32) = (1334.0, 900.0);
const PART: &str = "400-4";
const DRAFT: &str = "An invented draft";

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

fn runtime(state: State) -> Runtime<State> {
    let mut rt = Runtime::with_text(
        state,
        view,
        WIDE,
        Env::default(),
        TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
    );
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

fn fixture_runtime() -> (Fixture, Arc<FakeNative>, Runtime<State>) {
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
        tap(&mut rt, "notes-inspector-open");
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
    let recording_input = element(&rt, "ask-input").rect;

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
    rt.frame(0.0);
    assert!(element(&rt, "meeting-resume").focused);
    type_text(&mut rt, " ");
    assert_eq!(fake.resumes(), 1);
    assert!(!rt.state.native_paused());
    assert!(
        !rt.elements()
            .into_iter()
            .any(|element| element.key.as_deref() == Some("meeting-resume") && !element.exiting)
    );
    assert!(element(&rt, "meeting-pause").focusable);
    assert_eq!(element(&rt, "ask-input").rect, recording_input);
    assert_context(&rt);
    assert_eq!(fake.starts(), 1);
    assert_eq!(api.data.lock().unwrap().starts, 0);
    assert_eq!(api.data.lock().unwrap().stops, 0);
}
