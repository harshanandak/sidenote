mod tests {
    use super::super::{Phase, Saving, TextEdit, parts_scene, parts_scene::layout_status};
    use crate::ui::{
        State, ask_switch_tests::hex_engine_recording, hex, isolated_process, nav, view,
    };
    use rune::{ElementInfo, Env, Runtime};
    use sidenote::core::{self, ThemeMode};
    const DRAFT: &str = "Confirm the pilot date on Friday.";
    const NAVIGATION: &str =
        "ui::live::layout::tests::live_header_uses_note_frame_through_notes_navigation";
    const FACTS: &str = "ui::live::layout::tests::live_facts_follow_start_pause_and_unknown_status";

    fn fixture() -> Runtime<State> {
        crate::test_paths::isolate();
        for id in ["1800000000000-1", "1800000000001-2"] {
            let folder = core::meetings_dir().join(id);
            std::fs::create_dir_all(&folder).unwrap();
            let summary = r#"{"title":"Pilot planning"}"#;
            std::fs::write(folder.join("english-summary.json"), summary).unwrap();
        }
        let detect = hex::SKIP_INSTALL_DETECT.replace(true);
        let mut state = State::new();
        hex::SKIP_INSTALL_DETECT.set(detect);
        crate::ui::scene_agents(&mut state, &["codex"]);
        state.sidebar_open.set(true);
        parts_scene(&mut state, "recording");
        let live = state.live.as_mut().unwrap();
        live.saved = DRAFT.into();
        live.saving = Saving::Saved;
        state.live_notes = TextEdit::new(DRAFT);
        state.hex.status = Some(Ok(hex_engine_recording()));
        state.hex_apply(hex::Msg::Caps("test".into(), Ok(Default::default())));
        state.go_home();
        let mut rt = Runtime::new(state, view, (1320.0, 820.0), Env::default());
        settle(&mut rt);
        tap(&mut rt, "nav-meetings");
        tap(&mut rt, "recording-open");
        rt
    }
    fn settle(rt: &mut Runtime<State>) {
        rt.frame(0.0);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
    }
    fn tap(rt: &mut Runtime<State>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle(rt);
    }
    fn element(rt: &Runtime<State>, key: &str) -> ElementInfo {
        rt.elements()
            .into_iter()
            .find(|el| !el.exiting && el.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing {key}"))
    }

    #[test]
    fn live_header_uses_note_frame_through_notes_navigation() {
        if isolated_process::run("SIDENOTE_LIVE_LAYOUT_TEST", NAVIGATION, |_| {}) {
            return;
        }
        let mut rt = fixture();
        let (desktop, phone) = ((1320.0, 820.0), (390.0, 780.0));
        for (size, sidebar, mode) in [
            (desktop, true, ThemeMode::Light),
            (desktop, false, ThemeMode::Light),
            (phone, false, ThemeMode::Light),
            (phone, false, ThemeMode::Dark),
        ] {
            rt.set_viewport(size, 1.0);
            rt.update(|s, _| {
                s.sidebar_open.set(sidebar);
                s.theme_mode = mode;
            });
            settle(&mut rt);
            let title = element(&rt, "live-title");
            assert_eq!(title.text.as_deref(), Some("Meeting at 14:30"));
            assert_eq!(title.help, title.text);
            let [_, y, _, h] = element(&rt, "live-title-row").rect;
            assert!((element(&rt, "live-facts-row").rect[1] - y - h - 4.0).abs() < 0.01);
            let back = element(&rt, "live-back");
            assert_eq!(back.label.as_deref(), Some("Back to Notes"));
            assert_eq!(back.help, back.label);
        }
        rt.update(|_, tx| tx.focus("live-back", true));
        settle(&mut rt);
        assert!(element(&rt, "live-back").focused);
        rt.key(rune::Key::Text(" ".into()).into());
        settle(&mut rt);
        assert!(rt.state.page() == nav::Page::Meetings && rt.state.hex_recording());
        assert!(element(&rt, "meetings-title-more").focused);
        tap(&mut rt, "recording-open");
        assert!(rt.state.on_live());
        assert_eq!(rt.state.live_notes.text, DRAFT);
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn live_facts_follow_start_pause_and_unknown_status() {
        if isolated_process::run("SIDENOTE_LIVE_LAYOUT_TEST", FACTS, |_| {}) {
            return;
        }
        let mut rt = fixture();
        let words = |rt: &Runtime<State>, key| element(rt, key).text.unwrap();
        rt.update(|s, _| {
            let live = s.live.as_mut().unwrap();
            live.phase = Phase::Starting;
            live.scene = false;
            live.session.as_mut().unwrap().parts[0].duration_ms = 0;
        });
        settle(&mut rt);
        assert_eq!(words(&rt, "live-recording-fact"), "Starting");
        assert_eq!(words(&rt, "live-recorded-duration"), "00:00 recorded");
        rt.update(|s, _| layout_status(s, Some(760)));
        settle(&mut rt);
        assert_eq!(words(&rt, "live-recording-fact"), "Recording 12:40");
        rt.update(|s, _| layout_status(s, None));
        settle(&mut rt);
        let unknown = words(&rt, "live-recording-fact");
        assert_eq!(unknown, "Recording status unknown");
        assert_eq!(words(&rt, "live-saved"), "Saved");
        rt.update(|s, _| s.parts_paused());
        settle(&mut rt);
        assert_eq!(words(&rt, "live-recording-fact"), "Paused");
        assert_eq!(words(&rt, "live-recorded-duration"), "12:40 recorded");
        isolated_process::acknowledge_pass();
    }
}
