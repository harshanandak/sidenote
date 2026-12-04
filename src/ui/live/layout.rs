mod tests {
    use super::super::{Phase, Saving, TextEdit, parts_scene, parts_scene::layout_status};
    use crate::ui::{
        State, ask_switch_tests::hex_engine_recording, hex, isolated_process, nav, view,
    };
    use rune::{ElementInfo, Env, Runtime};
    use sidenote::core::{
        self, ThemeMode,
        meeting_parts::{self, Phase as SavedPhase},
    };
    use std::time::{Duration, Instant};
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

    macro_rules! facts_fixture {
        ($name:ident, |$rt:ident| $body:block) => {
            #[test]
            fn $name() {
                if isolated_process::run(
                    "SIDENOTE_LIVE_LAYOUT_TEST",
                    concat!("ui::live::layout::tests::", stringify!($name)),
                    |_| {},
                ) {
                    return;
                }
                let mut $rt = fixture();
                $body
                isolated_process::acknowledge_pass();
            }
        };
    }

    fn assert_fact(rt: &Runtime<State>, expected: &str) {
        assert_eq!(
            element(rt, "live-recording-fact").text.as_deref(),
            Some(expected)
        );
    }

    fn assert_pill(rt: &Runtime<State>, expected: &str) {
        assert_eq!(
            element(rt, "recording-open").label.unwrap(),
            format!("{expected}. Open the live meeting")
        );
    }

    facts_fixture!(external_end_agrees_with_the_live_header, |rt| {
        rt.update(|s, _| {
            let mut saved = s.live.as_ref().unwrap().session.clone().unwrap();
            saved.phase = SavedPhase::Ended;
            saved.terminal_reason = Some(meeting_parts::TerminalReason::EndedInHex);
            s.hex.status = None;
            s.apply_hex_recording_end(saved);
        });
        settle(&mut rt);
        assert_fact(&rt, "Ended");
        assert!(rt.find("meeting-ended-in-hex").is_some());
        assert!(rt.find("recording-open").is_none());
    });

    facts_fixture!(idless_replacement_hides_the_previous_meetings_clock, |rt| {
        rt.update(|s, _| {
            let mut sampled = hex_engine_recording();
            let recording = sampled.recording.as_mut().unwrap();
            recording.id = None;
            recording.since =
                Some(std::time::SystemTime::UNIX_EPOCH + Duration::from_millis(1_800_000_002_000));
            recording.elapsed_seconds = Some(1);
            s.hex_apply(hex::Msg::ObservedStatus((Instant::now(), Ok(sampled))));
        });
        settle(&mut rt);
        assert_fact(&rt, "Recording status unknown");
        assert_pill(&rt, "Recording status unknown");
    });

    facts_fixture!(timeout_keeps_a_waveform_on_the_pause_action, |rt| {
        rt.update(|s, _| layout_status(s, Some(760)));
        rt.update(|s, _| layout_status(s, None));
        settle(&mut rt);
        assert_eq!(
            element(&rt, "meeting-pause").label.as_deref(),
            Some("Pause recording")
        );
        assert!(rt.find("recording-pill-wave").is_some());
        assert!(rt.find("recording-pill-line").is_none());
    });

    fn observe_start(rt: &mut Runtime<State>, phase: Phase, id: Option<&str>) {
        rt.update(|s, _| {
            s.hex_fixture_requested_start();
            let live = s.live.as_mut().unwrap();
            live.phase = phase;
            let meeting = live.session.as_mut().unwrap();
            meeting.phase = SavedPhase::Paused;
            meeting.pending_start_ms = Some(chrono::Utc::now().timestamp_millis());
            if phase == Phase::Starting {
                meeting.parts.clear();
            }
            let mut status = hex_engine_recording();
            let recording = status.recording.as_mut().unwrap();
            recording.id = id.map(str::to_owned);
            recording.elapsed_seconds = Some(1);
            s.hex_apply(hex::Msg::ObservedStatus((Instant::now(), Ok(status))));
        });
        settle(rt);
    }

    facts_fixture!(
        saved_resume_agrees_with_the_pill_and_keeps_the_accumulated_clock,
        |rt| {
            rt.update(|s, tx| s.select(&s.meetings[0].id.clone(), tx));
            observe_start(&mut rt, Phase::Paused, Some("1800001000000-2"));
            assert_eq!(
                element(&rt, "meeting-recorded-time").text.as_deref(),
                Some("Recording · 12:04 recorded")
            );
            assert_pill(&rt, "Recording 12:04");
            assert!(rt.find("recording-live-dot").is_some());
            rt.update(|s, _| {
                s.selected = None;
                parts_scene(s, "resumed");
                let mut sample = hex_engine_recording();
                sample.recording.as_mut().unwrap().id = None;
                let sent = Instant::now();
                s.hex_apply(hex::Msg::ObservedStatus((sent, Ok(sample))));
                s.hex.recovered_recording = Some((sent, "1800001000000-2".into()));
            });
            settle(&mut rt);
            assert_fact(&rt, "Recording 13:06");
            assert_pill(&rt, "Recording 13:06");
        }
    );

    facts_fixture!(
        idless_initial_capture_updates_the_header_before_adoption,
        |rt| {
            observe_start(&mut rt, Phase::Starting, None);
            assert_fact(&rt, "Recording 0:01");
            assert!(rt.find("live-recorded-duration").is_none());
        }
    );

    facts_fixture!(unlinked_capture_agrees_with_the_retirement_banner, |rt| {
        observe_start(&mut rt, Phase::Starting, None);
        let reason = "Hex recorded, but Sidenote could not identify the meeting.";
        rt.update(|s, _| {
            s.hex.status = None;
            s.live_notes = TextEdit::new("Unsaved fixture draft");
            s.hex_retire_start(reason);
        });
        settle(&mut rt);
        assert_fact(&rt, "Recording could not be linked");
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some(reason))
        );
    });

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
