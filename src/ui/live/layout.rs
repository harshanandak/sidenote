mod tests {
    use super::super::{LiveTab, Phase, Saving, TextEdit, parts_scene, parts_scene::layout_status};
    use crate::ui::{
        State, ask_switch_tests::hex_engine_recording, hex, isolated_process, nav, theme, view,
    };
    use rune::{ElementInfo, Env, Runtime};
    use sidenote::core::{
        self, ThemeMode,
        meeting_parts::{self, Phase as SavedPhase},
    };
    use std::time::Instant;
    const DRAFT: &str = "Confirm the pilot date on Friday.";
    const NAVIGATION: &str =
        "ui::live::layout::tests::live_header_uses_note_frame_through_notes_navigation";
    const FACTS: &str = "ui::live::layout::tests::live_state_shows_in_the_pill_without_a_facts_row";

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
        tap(&mut rt, "recording-pill-time");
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

    struct NativeFake {
        status: std::sync::Mutex<sidenote_recorder::RecorderStatus>,
        paused: std::sync::Mutex<Vec<String>>,
        resumed: std::sync::Mutex<Vec<String>>,
        paused_flag: std::sync::Mutex<bool>,
        stopped: std::sync::Mutex<Vec<String>>,
    }

    impl sidenote_recorder::RecorderBackend for NativeFake {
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
            Err(sidenote_recorder::RecorderError::Busy)
        }

        fn stop(
            &self,
            id: &sidenote_recorder::RecordingId,
        ) -> Result<sidenote_recorder::StopReport, sidenote_recorder::RecorderError> {
            self.stopped
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push(id.as_str().to_owned());
            *self
                .status
                .lock()
                .unwrap_or_else(|error| error.into_inner()) =
                sidenote_recorder::RecorderStatus::Idle;
            Ok(sidenote_recorder::StopReport {
                id: id.clone(),
                duration_ms: Some(754_000),
                capture_interrupted: false,
                capture_unclosed: false,
                no_speech: false,
            })
        }

        fn pause(
            &self,
            id: &sidenote_recorder::RecordingId,
        ) -> Result<(), sidenote_recorder::RecorderError> {
            self.paused
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push(id.as_str().to_owned());
            *self
                .paused_flag
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = true;
            Ok(())
        }

        fn resume(
            &self,
            id: &sidenote_recorder::RecordingId,
        ) -> Result<(), sidenote_recorder::RecorderError> {
            self.resumed
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push(id.as_str().to_owned());
            *self
                .paused_flag
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = false;
            Ok(())
        }

        fn is_paused(&self, _id: &sidenote_recorder::RecordingId) -> bool {
            *self
                .paused_flag
                .lock()
                .unwrap_or_else(|error| error.into_inner())
        }

        fn status(
            &self,
        ) -> Result<sidenote_recorder::RecorderStatus, sidenote_recorder::RecorderError> {
            Ok(self
                .status
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .clone())
        }

        fn levels(
            &self,
        ) -> Result<Option<sidenote_recorder::Levels>, sidenote_recorder::RecorderError> {
            Ok(None)
        }
    }

    #[test]
    fn transcript_error_marks_the_transcript_tab_while_notes_is_selected() {
        if isolated_process::run(
            "SIDENOTE_LIVE_LAYOUT_TEST",
            "ui::live::layout::tests::transcript_error_marks_the_transcript_tab_while_notes_is_selected",
            |_| {},
        ) {
            return;
        }
        let mut rt = fixture();
        rt.update(|s, _| {
            let live = s.live.as_mut().unwrap();
            live.tab = LiveTab::Notes;
            live.transcript_error = Some("synthetic transcript read failure".into());
        });
        settle(&mut rt);
        assert!(element(&rt, "live-view-notes").item_selected);
        assert!(rt.find("live-transcript-error-dot").is_some());
        assert_eq!(
            element(&rt, "live-view-transcript").label.as_deref(),
            Some("Transcript, has an error")
        );
        rt.update(|s, _| s.live.as_mut().unwrap().transcript_error = None);
        settle(&mut rt);
        assert!(rt.find("live-transcript-error-dot").is_none());
        assert_eq!(
            element(&rt, "live-view-transcript").label.as_deref(),
            Some("Transcript")
        );
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn live_tab_row_arrow_reaches_and_opens_the_transcript() {
        if isolated_process::run(
            "SIDENOTE_LIVE_LAYOUT_TEST",
            "ui::live::layout::tests::live_tab_row_arrow_reaches_and_opens_the_transcript",
            |_| {},
        ) {
            return;
        }
        let mut rt = fixture();
        rt.update(|_, tx| tx.focus("live-view-notes", true));
        settle(&mut rt);
        assert!(element(&rt, "live-view-notes").focused);
        rt.key(rune::Key::Right.into());
        settle(&mut rt);
        assert_eq!(rt.state.live.as_ref().unwrap().tab, LiveTab::Transcript);
        assert!(element(&rt, "live-view-transcript").focused);
        assert!(rt.find("live-transcript-surface").is_some());
        assert!(rt.find("live-notes").is_none());
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn notes_editor_fills_the_live_column_and_accepts_clicks_below_the_draft() {
        if isolated_process::run(
            "SIDENOTE_LIVE_LAYOUT_TEST",
            "ui::live::layout::tests::notes_editor_fills_the_live_column_and_accepts_clicks_below_the_draft",
            |_| {},
        ) {
            return;
        }
        let mut rt = fixture();
        rt.set_viewport((1320.0, 1100.0), 1.0);
        rt.update(|s, _| {
            s.live_notes = TextEdit::new("One synthetic line.");
            s.live.as_mut().unwrap().tab = LiveTab::Notes;
        });
        settle(&mut rt);
        let viewport = element(&rt, "live-scroll").rect;
        let notes = element(&rt, "live-notes").rect;
        let editor = element(&rt, "live-notes-input").rect;
        assert!(
            editor[1] + editor[3] >= viewport[1] + viewport[3] - 90.0
                && editor[1] + editor[3] <= viewport[1] + viewport[3] - 86.0,
            "editor {editor:?} should fill the live column viewport {viewport:?} up to the floating Ask bar through notes {notes:?}"
        );
        assert!(
            editor[3] > 200.0,
            "a tall window leaves the editor capped at {editor:?}"
        );
        let x = editor[0] + editor[2] / 2.0;
        let y = (editor[1] + 80.0).min(viewport[1] + viewport[3] - 12.0);
        assert!(
            y > editor[1] + 30.0,
            "click below the one-line draft at {y}"
        );
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle(&mut rt);
        assert!(element(&rt, "live-notes-input").focused);
        assert!(rt.state.live_notes.focused);
        let fill_h = element(&rt, "live-notes").rect[3];
        rt.update(|s, _| {
            s.live_notes = TextEdit::new(
                (0..80)
                    .map(|line| format!("Synthetic long-draft line {line}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
        });
        settle(&mut rt);
        let long_notes = element(&rt, "live-notes").rect;
        let long_editor = element(&rt, "live-notes-input").rect;
        assert!(
            (long_notes[3] - fill_h).abs() < 0.01,
            "long drafts must not resize the notes viewport: short {fill_h}, long {long_notes:?}"
        );
        assert!(
            long_editor[3] > long_notes[3],
            "the long draft should scroll inside {long_notes:?}, editor {long_editor:?}"
        );
        rt.update(|_, tx| tx.scroll_to_bottom_instant("live-notes"));
        settle(&mut rt);
        assert!(element(&rt, "live-notes-input").scrolled[1] > 100.0);
        rt.update(|s, _| {
            s.live_notes = TextEdit::new("One synthetic line.");
            s.live_notes.focused = true;
            s.live.as_mut().unwrap().phase = Phase::Making;
        });
        settle(&mut rt);
        let page = element(&rt, "live").rect;
        let viewport = element(&rt, "live-scroll").rect;
        assert!(
            page[3] <= viewport[3] + 0.5,
            "the Making page {page:?} must not overflow {viewport:?}"
        );
        isolated_process::acknowledge_pass();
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
            assert!(
                rt.find("live-facts-row").is_none(),
                "no facts row under the title"
            );
            let [_, y, _, h] = element(&rt, "live-title-row").rect;
            let controls = element(&rt, "live-controls").rect;
            assert!((controls[1] - y - h - 14.0).abs() < 0.01);
            let header = element(&rt, "live-header").rect;
            assert!((header[1] + header[3] - controls[1] - controls[3] - 16.0).abs() < 0.01);
            let back = element(&rt, "live-back");
            if size == desktop {
                assert_eq!(title.rect[0], controls[0], "title aligns with the column");
                assert_eq!(back.rect[0], controls[0] - 38.0, "Back hangs in the gutter");
            } else {
                assert_eq!(back.rect[0], controls[0], "phone Back stays inline");
            }
            assert_eq!(back.label.as_deref(), Some("Back to Notes"));
            assert_eq!(back.help, back.label);
        }
        rt.update(|_, tx| tx.focus("live-back", true));
        settle(&mut rt);
        assert!(element(&rt, "live-back").focused);
        assert_eq!(rt.state.live_notes.text, DRAFT);
        let edited = format!("{DRAFT} Send the invite.");
        rt.update(|s, _| s.live_notes = TextEdit::new(&edited));
        assert!(!rt.state.live.as_ref().unwrap().can_close(&edited));
        rt.key(rune::Key::Text(" ".into()).into());
        settle(&mut rt);
        assert!(rt.state.page() == nav::Page::Meetings && rt.state.hex_recording());
        assert!(rt.state.live.as_ref().unwrap().can_close(&edited));
        assert!(element(&rt, "meetings-title-more").focused);
        tap(&mut rt, "recording-pill-time");
        assert!(rt.state.on_live());
        assert_eq!(rt.state.live_notes.text, edited);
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

    fn assert_no_facts_row(rt: &Runtime<State>) {
        assert!(
            rt.find("live-facts-row").is_none(),
            "no facts row under the title"
        );
        assert!(rt.find("live-recording-fact").is_none());
        assert!(rt.find("live-recording-clock").is_none());
        assert!(rt.find("live-recording-sentence").is_none());
        assert!(rt.find("live-recorded-duration").is_none());
        assert!(rt.find("live-saved").is_none());
    }

    fn assert_pill_absent(rt: &Runtime<State>) {
        assert!(
            rt.find("recording-open").is_none(),
            "the page already shows the recording status"
        );
        assert!(rt.find("recording-live-dot").is_none());
    }

    fn status_occurrences(rt: &Runtime<State>, status: &str) -> usize {
        let root = element(rt, "live").path;
        let nested = format!("{root}/");
        rt.elements()
            .into_iter()
            .filter(|e| e.path == root || e.path.starts_with(&nested))
            .filter_map(|e| e.text)
            .map(|text| text.matches(status).count())
            .sum()
    }

    fn assert_recorder_banner_gone(rt: &Runtime<State>) {
        assert!(rt.elements().iter().all(|e| {
            e.role != "alert"
                || e.text
                    .as_deref()
                    .is_none_or(|text| !text.contains("recorder") && !text.contains("recording"))
        }));
    }

    fn stale_checking_status(rt: &mut Runtime<State>) {
        rt.update(|s, _| {
            layout_status(s, Some(760));
            layout_status(s, None);
            s.hex.connection.expire_for_tests();
        });
        settle(rt);
    }

    facts_fixture!(a_page_strip_leaves_a_gap_above_the_live_page, |rt| {
        let top = element(&rt, "live-pane").rect[1];
        assert_eq!(element(&rt, "live-scroll").rect[1], top);
        rt.update(|s, _| s.notice = Some("The example was not saved.".into()));
        settle(&mut rt);
        let [_, strip, _, height] = crate::ui::widgets::notice_bounds(&rt);
        assert_eq!(strip, top);
        let page = element(&rt, "live-scroll").rect[1];
        assert!((page - strip - height - 12.0).abs() < 0.1);
    });

    facts_fixture!(live_status_shows_only_in_the_pill_without_banner, |rt| {
        rt.update(|s, _| layout_status(s, Some(754)));
        settle(&mut rt);
        assert_no_facts_row(&rt);
        assert_eq!(
            element(&rt, "recording-pill-time").text.as_deref(),
            Some("12:34")
        );
        assert!(rt.find("live-status-text").is_none());
        assert!(element(&rt, "live-status").rect[3] > 0.0);
        assert_eq!(
            element(&rt, "recording-pill-time").label.as_deref(),
            Some("Recording · 12:34")
        );
        assert_pill_absent(&rt);
        assert_recorder_banner_gone(&rt);

        stale_checking_status(&mut rt);
        assert_no_facts_row(&rt);
        assert!(element(&rt, "recording-pill-time").text.is_some());
        assert!(rt.find("recording-pill-wave").is_some());
        assert_pill_absent(&rt);
        assert_recorder_banner_gone(&rt);

        rt.update(|s, _| {
            s.parts_paused();
            let mut idle = hex_engine_recording();
            idle.recording = None;
            idle.meeting_state = "idle".into();
            s.hex_apply(hex::Msg::ObservedStatus((Instant::now(), Ok(idle))));
        });
        settle(&mut rt);
        assert_no_facts_row(&rt);
        assert!(element(&rt, "recording-pill-time").text.is_some());
        assert!(!rt.state.hex_recording());
        assert!(
            rt.find("recording-open").is_none(),
            "a paused live page keeps no empty titlebar pill"
        );
        assert_recorder_banner_gone(&rt);
    });

    facts_fixture!(
        a_paused_live_page_keeps_stop_while_hex_records_another_meeting,
        |rt| {
            rt.update(|s, _| s.parts_paused());
            settle(&mut rt);
            rt.update(|s, _| {
                let mut status = hex_engine_recording();
                status.recording.as_mut().unwrap().id = Some("1800009000000-9".into());
                s.hex_apply(hex::Msg::ObservedStatus((Instant::now(), Ok(status))));
            });
            settle(&mut rt);
            assert!(rt.state.on_live());
            assert!(rt.state.hex_recording());
            assert_no_facts_row(&rt);
            assert!(
                rt.find("hex-stop").is_some(),
                "the titlebar keeps Stop for a recording the live page does not own"
            );
            assert!(
                rt.find("recording-open").is_none(),
                "Stop stands alone instead of beside an empty open button"
            );
        }
    );

    facts_fixture!(external_end_agrees_with_the_live_header, |rt| {
        rt.update(|s, _| {
            let mut saved = s.live.as_ref().unwrap().session.clone().unwrap();
            saved.phase = SavedPhase::Ended;
            saved.terminal_reason = Some(meeting_parts::TerminalReason::EndedInHex);
            s.hex.status = None;
            s.apply_hex_recording_end(saved);
        });
        settle(&mut rt);
        assert_no_facts_row(&rt);
        assert!(
            element(&rt, "recording-pill-time").text.is_some(),
            "Ended keeps its pill, so no Ended marker is kept under the title"
        );
        let notice = element(&rt, "meeting-ended-in-hex");
        assert_eq!(
            notice.text.as_deref(),
            Some("Recording ended outside Sidenote.")
        );
        assert!(rt.find("recording-open").is_none());
        assert!(rt.find("recording-pill-wave").is_none());
        assert!(rt.find("meeting-resume").is_none());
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

    facts_fixture!(missing_status_shows_only_the_pill_without_hex, |rt| {
        rt.update(|s, _| {
            s.hex.status = None;
        });
        settle(&mut rt);
        assert_no_facts_row(&rt);
        assert!(rt.find("recording-pill-wave").is_some());
        let live_root = element(&rt, "live").path;
        let ask_root = element(&rt, "ask-stack").path;
        assert!(
            rt.elements().iter().all(|e| {
                !(e.path.starts_with(&live_root) || e.path.starts_with(&ask_root))
                    || e.text.as_deref().is_none_or(|text| !text.contains("Hex"))
            }),
            "recording UI names no Hex"
        );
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
        saved_resume_agrees_with_the_status_line_and_keeps_the_accumulated_clock,
        |rt| {
            rt.update(|s, tx| s.select(&s.meetings[0].id.clone(), tx));
            observe_start(&mut rt, Phase::Paused, Some("1800001000000-2"));
            assert!(
                rt.find("meeting-recorded-time").is_none(),
                "a pending resume reads as Starting, not as the paused status line"
            );
            assert_eq!(
                element(&rt, "recording-pill-time").text.as_deref(),
                Some("Starting")
            );
            assert_pill_absent(&rt);
            assert!(
                rt.find("hex-stop").is_none(),
                "a saved meeting never carries Stop for a recording it does not own"
            );
        }
    );

    facts_fixture!(awaiting_part_adoption_keeps_an_observed_stop, |rt| {
        observe_start(&mut rt, Phase::Starting, Some("1800001000000-2"));
        assert!(
            rt.state
                .live
                .as_ref()
                .unwrap()
                .session
                .as_ref()
                .unwrap()
                .parts
                .is_empty(),
            "the pending meeting adopted no part yet"
        );
        assert!(rt.state.hex_recording());
        assert!(
            rt.find("meeting-pause").is_none(),
            "no Pause without an adopted part"
        );
        let stop = element(&rt, "hex-stop");
        assert!(
            stop.label.as_deref().unwrap().starts_with("Stop"),
            "observed recording keeps its Stop: {:?}",
            stop.label
        );
        rt.update(|s, _| {
            use sidenote::hex_engine::{Feature, Support};
            s.hex_apply(hex::Msg::Caps(
                "test".into(),
                Ok([(Feature::RecordStop, Support::Supported)]
                    .into_iter()
                    .collect()),
            ));
        });
        settle(&mut rt);
        tap(&mut rt, "hex-stop");
        assert!(rt.state.hex_stop_pending(), "Stop dispatched the stop");
    });

    facts_fixture!(
        native_recording_pill_wins_over_the_open_saved_meeting,
        |rt| {
            let fake = std::sync::Arc::new(NativeFake {
                status: std::sync::Mutex::new(sidenote_recorder::RecorderStatus::Recording {
                    id: sidenote_recorder::RecordingId::new("1800000000001-2").unwrap(),
                    started_at_ms: 1_800_000_000_000,
                }),
                paused: std::sync::Mutex::new(Vec::new()),
                resumed: std::sync::Mutex::new(Vec::new()),
                paused_flag: std::sync::Mutex::new(false),
                stopped: std::sync::Mutex::new(Vec::new()),
            });
            rt.update(|s, _| {
                let root = core::state_dir();
                let mut saved_b =
                    meeting_parts::Meeting::begin(&root, "1800000000000-1", 1_800_000_001_000)
                        .unwrap();
                saved_b.pause(&root).unwrap();
                saved_b.parts[0].duration_ms = 3_720_000;
                saved_b.save(&root).unwrap();
                s.hex.native_recorder = Some(fake.clone());
                s.hex.status = None;
            });
            settle(&mut rt);
            assert_eq!(
                rt.state
                    .live
                    .as_ref()
                    .and_then(|l| l.session.as_ref())
                    .map(|m| (m.id.clone(), m.phase)),
                Some(("1800000000001-2".into(), SavedPhase::Recording)),
                "stage1 live session"
            );
            rt.update(|s, _| {
                s.selected = Some("1800000000000-1".into());
                s.meeting_ui.tabs = false;
                s.load_saved();
            });
            assert_eq!(
                rt.state
                    .live
                    .as_ref()
                    .and_then(|l| l.session.as_ref())
                    .map(|m| (m.id.clone(), m.phase)),
                Some(("1800000000001-2".into(), SavedPhase::Recording)),
                "stage2 live session"
            );
            settle(&mut rt);
            assert_eq!(
                meeting_parts::read(&core::state_dir(), "1800000000000-1")
                    .unwrap()
                    .unwrap()
                    .phase,
                SavedPhase::Paused,
                "persisted B phase"
            );
            assert_eq!(rt.state.selected.as_deref(), Some("1800000000000-1"));
            assert!(!rt.state.on_live());
            let elsewhere = element(&rt, "recording-elsewhere-pill");
            let elsewhere_path = format!("{}/", elsewhere.path);
            let elsewhere_clock = rt
                .elements()
                .into_iter()
                .find(|el| {
                    el.key.as_deref() == Some("recording-pill-time")
                        && el.path.starts_with(&elsewhere_path)
                })
                .expect("active meeting clock");
            assert_eq!(elsewhere_clock.text.as_deref(), Some("12:34"));
            assert_eq!(
                rt.elements()
                    .iter()
                    .filter(|el| !el.exiting && el.key.as_deref() == Some("recording-logo-pill"))
                    .count(),
                1,
                "only one recording capsule renders beside Ask"
            );
            assert_eq!(
                rt.elements()
                    .iter()
                    .filter(|el| !el.exiting && el.key.as_deref() == Some("recording-pill-time"))
                    .count(),
                1,
                "only one timer renders beside Ask"
            );
            assert!(rt.find("meeting-pause").is_none());
            assert!(
                rt.find("meeting-resume").is_none(),
                "no duplicate disabled Resume capsule beside the active recording"
            );
            assert!(rt.find("meeting-generate").is_some());
            assert!(rt.find("hex-stop").is_none());
            assert_eq!(
                element(&rt, "meeting-recorded-time").text.as_deref(),
                Some("Paused \u{b7} 1:02:00 recorded"),
                "the open meeting keeps its own status separately"
            );
            tap(&mut rt, "recording-elsewhere-pill");
            assert!(rt.state.on_live());
            assert_eq!(
                rt.elements()
                    .iter()
                    .filter(|el| !el.exiting && el.key.as_deref() == Some("recording-logo-pill"))
                    .count(),
                1,
                "opening the active meeting keeps a single capsule"
            );
            assert_eq!(
                rt.elements()
                    .iter()
                    .filter(|el| !el.exiting && el.key.as_deref() == Some("recording-pill-time"))
                    .count(),
                1,
                "opening the active meeting keeps a single timer"
            );
            tap(&mut rt, "meeting-pause");
            assert_eq!(
                *fake
                    .paused
                    .lock()
                    .unwrap_or_else(|error| error.into_inner()),
                ["1800000000001-2"],
                "Pause acted on the active native recording"
            );
            assert!(
                fake.stopped
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .is_empty()
            );
            assert!(
                rt.find("meeting-resume").is_some(),
                "Resume for the paused active recording"
            );
            assert!(rt.find("meeting-pause").is_none());
            tap(&mut rt, "meeting-resume");
            assert_eq!(
                *fake
                    .resumed
                    .lock()
                    .unwrap_or_else(|error| error.into_inner()),
                ["1800000000001-2"],
                "Resume acted on the active native recording"
            );
            assert_eq!(rt.state.hex.error, None, "no Already recording outcome");
        }
    );

    facts_fixture!(
        idless_initial_capture_shows_no_clock_before_adoption,
        |rt| {
            observe_start(&mut rt, Phase::Starting, None);
            assert_no_facts_row(&rt);
            assert_eq!(
                element(&rt, "recording-pill-time").text.as_deref(),
                Some("Starting"),
                "the unadopted start reads as Starting, never as a running clock"
            );
            assert!(rt.find("live-recording-clock").is_none());
            assert!(rt.find("live-recorded-duration").is_none());
        }
    );

    facts_fixture!(unlinked_capture_agrees_with_the_retirement_banner, |rt| {
        observe_start(&mut rt, Phase::Starting, None);
        let reason = "The recording started, but Sidenote could not identify the meeting.";
        rt.update(|s, _| {
            s.hex.status = None;
            s.live_notes = TextEdit::new("Unsaved fixture draft");
            s.hex_retire_start(reason);
        });
        settle(&mut rt);
        assert_no_facts_row(&rt);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some(reason))
        );
    });

    #[test]
    fn live_state_shows_in_the_pill_without_a_facts_row() {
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
        assert_no_facts_row(&rt);
        assert_eq!(words(&rt, "recording-pill-time"), "Starting");
        assert!(
            rt.find("live-recorded-duration").is_none(),
            "no 00:00 recorded while starting"
        );
        assert!(rt.find("live-saved").is_none(), "no Saved while starting");
        assert!(
            rt.elements()
                .iter()
                .all(|e| { e.text.as_deref() != Some("Your notes save as you type.") }),
            "no hint line above the notes"
        );
        assert!(
            rt.elements().iter().all(|e| {
                e.text.as_deref() != Some("Starting the recording. You can start writing now.")
            }),
            "the starting placeholder sentence is gone"
        );
        rt.update(|s, _| layout_status(s, Some(760)));
        settle(&mut rt);
        assert_no_facts_row(&rt);
        assert_eq!(words(&rt, "recording-pill-time"), "12:40");
        let live = element(&rt, "live").path;
        assert!(
            !rt.elements().iter().any(|e| {
                !e.exiting
                    && e.path.starts_with(&live)
                    && e.text.as_deref() == Some("12:40 recorded")
            }),
            "the running clock must not have a second recorded-duration caption"
        );
        rt.update(|s, _| layout_status(s, None));
        settle(&mut rt);
        assert_no_facts_row(&rt);
        assert_eq!(words(&rt, "recording-pill-time"), "12:40");
        assert!(rt.find("recording-pill-wave").is_some());
        rt.update(|s, _| s.parts_paused());
        settle(&mut rt);
        assert_no_facts_row(&rt);
        assert_eq!(words(&rt, "recording-pill-time"), "12:40");
        assert!(rt.find("meeting-resume").is_some());
        isolated_process::acknowledge_pass();
    }

    facts_fixture!(
        live_back_keeps_same_rect_across_recording_finishing_writing_and_generate_notes,
        |rt| {
            let check = |rt: &mut Runtime<State>, expected: [f32; 4], name: &str| {
                settle(rt);
                assert_eq!(element(rt, "live-back").rect, expected, "{name}");
            };
            for (size, desktop) in [((1320.0, 820.0), true), ((390.0, 780.0), false)] {
                rt.set_viewport(size, 1.0);
                rt.update(|s, _| {
                    s.sidebar_open.set(desktop);
                    s.drawer_open.set(false);
                    parts_scene(s, "recording");
                });
                settle(&mut rt);
                let expected = element(&rt, "live-back").rect;
                for scene in ["finishing", "writing"] {
                    rt.update(|s, _| {
                        s.hex = Default::default();
                        parts_scene(s, scene);
                    });
                    check(&mut rt, expected, scene);
                }
                assert!(rt.elements().iter().any(|e| {
                    e.text
                        .as_deref()
                        .is_some_and(|text| text.starts_with("Writing notes"))
                }));
                rt.update(|s, _| {
                    s.hex = Default::default();
                    hex::stop::scene(s, false);
                });
                check(&mut rt, expected, "stopping");
                rt.update(|s, _| {
                    s.hex = Default::default();
                    parts_scene(s, "paused");
                    s.meetings.clear();
                    s.live.as_mut().unwrap().phase = Phase::Making;
                    let session = s.live.as_mut().unwrap().session.as_mut().unwrap();
                    session.phase = SavedPhase::Ended;
                    session.requested_parts = 1;
                    s.ai_notes.settings = Some(core::notes::NotesSettings {
                        helper: Some(core::notes::Helper::Claude),
                        enabled_at_ms: Some(1),
                        ..Default::default()
                    });
                    s.ai_notes.jobs.clear();
                    s.ai_notes.error = None;
                });
                check(&mut rt, expected, "generate");
                assert!(rt.find("notes-state-retry").is_none());
                assert!(
                    !rt.elements()
                        .iter()
                        .any(|e| e.text.as_deref() == Some("Notes haven't started"))
                );
                let make = element(&rt, "meeting-generate");
                assert_eq!(make.label.as_deref(), Some("Generate notes"));
                assert!(make.rect[2] < 240.0);
            }
        }
    );

    facts_fixture!(note_frame_hangs_back_in_the_gutter_on_desktop, |rt| {
        for (size, desktop) in [((1320.0, 820.0), true), ((390.0, 780.0), false)] {
            rt.set_viewport(size, 1.0);
            rt.update(|s, _| {
                s.sidebar_open.set(desktop);
                s.drawer_open.set(false);
                parts_scene(s, "recording");
            });
            settle(&mut rt);
            for scene in ["recording", "finishing", "writing"] {
                rt.update(|s, _| {
                    s.hex = Default::default();
                    parts_scene(s, scene);
                });
                settle(&mut rt);
                let row = element(&rt, "live-title-row").rect;
                let back = element(&rt, "live-back").rect;
                let title = element(&rt, "live-title").rect;
                assert_eq!(back, [row[0], row[1] + 1.0, 30.0, 30.0], "{scene} {size:?}");
                if desktop {
                    assert_eq!(
                        title[0],
                        row[0] + 38.0,
                        "{scene}: title shares the column edge"
                    );
                } else {
                    assert!(
                        title[0] > back[0] + 30.0,
                        "{scene} {size:?}: {title:?} vs {back:?}"
                    );
                }
            }
        }
    });

    facts_fixture!(
        the_ask_pill_carries_the_recording_off_the_live_page_without_a_titlebar_chip,
        |rt| {
            rt.update(|s, _| {
                layout_status(s, Some(754));
                s.leave_live();
            });
            settle(&mut rt);
            assert!(!rt.state.on_live());
            assert!(
                rt.find("recording-open").is_none(),
                "no titlebar chip beside New meeting"
            );
            assert_eq!(
                element(&rt, "recording-pill-time").text.as_deref(),
                Some("12:34"),
                "the off-page Ask pill keeps its clock"
            );
            tap(&mut rt, "recording-pill-time");
            assert!(rt.state.on_live(), "the Ask pill clock opens the live page");
            assert_pill_absent(&rt);
        }
    );

    facts_fixture!(live_page_has_no_facts_row_at_360, |rt| {
        rt.set_viewport((360.0, 780.0), 1.0);
        rt.update(|s, _| {
            s.sidebar_open.set(false);
            s.drawer_open.set(false);
        });
        settle(&mut rt);
        assert_no_facts_row(&rt);
        let pill = element(&rt, "recording-logo-pill").rect;
        let ask = element(&rt, "ask-pill").rect;
        assert!(
            pill[0] >= ask[0] - 0.01 && pill[0] + pill[2] <= ask[0] + ask[2] + 0.01,
            "phone pill inside the Ask bar: {pill:?} in {ask:?}"
        );
    });

    facts_fixture!(unknown_state_has_no_facts_row_at_360, |rt| {
        rt.set_viewport((360.0, 780.0), 1.0);
        rt.update(|s, _| {
            s.sidebar_open.set(false);
            s.drawer_open.set(false);
        });
        settle(&mut rt);
        stale_checking_status(&mut rt);
        assert_no_facts_row(&rt);
        let pill = element(&rt, "recording-logo-pill").rect;
        let ask = element(&rt, "ask-pill").rect;
        assert!(
            pill[0] >= ask[0] - 0.01 && pill[0] + pill[2] <= ask[0] + ask[2] + 0.01,
            "phone pill inside the Ask bar: {pill:?} in {ask:?}"
        );
    });

    facts_fixture!(stop_pending_holds_the_pill_without_a_facts_row, |rt| {
        rt.update(|s, _| {
            use sidenote::hex_engine::{Feature, Support};
            s.hex_apply(hex::Msg::Caps(
                "test".into(),
                Ok([(Feature::RecordStop, Support::Supported)]
                    .into_iter()
                    .collect()),
            ));
            layout_status(s, Some(754));
        });
        settle(&mut rt);
        assert_eq!(
            element(&rt, "recording-pill-time").text.as_deref(),
            Some("12:34")
        );
        rt.update(|s, _| {
            let part = s.live.as_ref().unwrap().session.as_ref().unwrap().parts[0]
                .id
                .clone();
            s.hex_record_stop(Some(part));
        });
        settle(&mut rt);
        assert!(rt.state.hex_stop_pending());
        assert_no_facts_row(&rt);
        assert!(rt.find("live-stop-progress").is_some());
        assert!(rt.find("recording-pill-play").is_some());
        assert!(rt.find("meeting-pause").is_none());
        assert!(rt.find("ask-pill").is_some());

        stale_checking_status(&mut rt);
        assert!(rt.state.hex_stop_pending());
        assert_no_facts_row(&rt);
        assert!(rt.find("live-stop-progress").is_some());
        assert!(rt.find("recording-pill-play").is_some());
        assert!(rt.find("meeting-pause").is_none());
        assert!(rt.find("ask-pill").is_some());

        rt.update(|s, _| s.live.as_mut().unwrap().close_failed = true);
        settle(&mut rt);
        assert!(rt.state.hex_stop_pending());
        assert_no_facts_row(&rt);
    });

    facts_fixture!(unknown_state_has_no_saved_or_facts_row_at_360, |rt| {
        rt.set_viewport((360.0, 780.0), 1.0);
        rt.update(|s, _| {
            s.sidebar_open.set(false);
            s.drawer_open.set(false);
        });
        settle(&mut rt);
        stale_checking_status(&mut rt);
        assert_no_facts_row(&rt);
        let pill = element(&rt, "recording-logo-pill").rect;
        let ask = element(&rt, "ask-pill").rect;
        assert!(
            pill[0] >= ask[0] - 0.01 && pill[0] + pill[2] <= ask[0] + ask[2] + 0.01,
            "phone pill inside the Ask bar: {pill:?} in {ask:?}"
        );
    });

    facts_fixture!(
        header_drops_clock_and_sentence_while_the_nub_shows_them,
        |rt| {
            rt.update(|s, _| layout_status(s, Some(754)));
            settle(&mut rt);
            assert!(rt.find("recording-pill-time").is_some());
            assert!(rt.find("live-recording-clock").is_none());
            assert!(rt.find("live-recording-sentence").is_none());
            assert_no_facts_row(&rt);
        }
    );

    facts_fixture!(
        saving_state_never_shifts_the_notes_body_and_editor_uses_body_colour,
        |rt| {
            rt.update(|s, _| s.live.as_mut().unwrap().saving = Saving::Quiet);
            settle(&mut rt);
            assert!(rt.find("live-saved").is_none());
            let before = element(&rt, "live-notes").rect;
            let editor = element(&rt, "live-notes-input");
            assert_eq!(editor.text.as_deref(), Some(DRAFT));
            let palette = theme::palette(rt.state.theme_mode.is_dark(true));
            assert_eq!(editor.text_color, Some(palette.body));
            assert_ne!(editor.text_color, Some(palette.ink));
            rt.update(|s, _| s.live.as_mut().unwrap().saving = Saving::Saved);
            settle(&mut rt);
            assert_no_facts_row(&rt);
            assert_eq!(
                element(&rt, "live-notes").rect[1],
                before[1],
                "a save completing must not move the notes body: {before:?}"
            );
            assert_eq!(element(&rt, "live-notes").rect, before);
        }
    );

    facts_fixture!(
        an_ended_live_page_has_no_titlebar_chip_while_hex_records_another_meeting,
        |rt| {
            rt.update(|s, _| {
                let mut saved = s.live.as_ref().unwrap().session.clone().unwrap();
                saved.phase = SavedPhase::Ended;
                saved.terminal_reason = Some(meeting_parts::TerminalReason::EndedInHex);
                s.hex.status = None;
                s.apply_hex_recording_end(saved);
            });
            settle(&mut rt);
            rt.update(|s, _| {
                let mut status = hex_engine_recording();
                status.recording.as_mut().unwrap().id = Some("1800009000000-9".into());
                s.hex_apply(hex::Msg::ObservedStatus((Instant::now(), Ok(status))));
            });
            settle(&mut rt);
            assert!(rt.state.on_live());
            assert!(rt.state.hex_recording());
            assert_no_facts_row(&rt);
            assert!(
                element(&rt, "recording-pill-time").text.is_some(),
                "Ended keeps its pill, so no Ended marker is kept under the title"
            );
            assert!(
                rt.find("recording-open").is_none(),
                "no titlebar chip above the ended page"
            );
            assert!(rt.find("recording-live-dot").is_none());
            assert!(
                rt.find("hex-stop").is_some(),
                "the other recording keeps its Stop in the Ask row"
            );
        }
    );

    facts_fixture!(
        starting_is_the_only_state_and_ask_names_this_meeting,
        |rt| {
            rt.update(|s, _| {
                let live = s.live.as_mut().unwrap();
                live.phase = Phase::Starting;
                live.scene = false;
                live.session.as_mut().unwrap().parts[0].duration_ms = 0;
            });
            settle(&mut rt);
            assert_no_facts_row(&rt);
            assert_eq!(
                status_occurrences(&rt, "Starting"),
                0,
                "no Starting in the notes column"
            );
            assert_eq!(
                rt.elements()
                    .iter()
                    .filter(|e| e.text.as_deref() == Some("Starting"))
                    .count(),
                1,
                "the word Starting appears once on screen, in the pill"
            );
            assert!(
                rt.elements()
                    .iter()
                    .all(|e| { e.text.as_deref() != Some("Your notes save as you type.") }),
                "no hint line above the notes"
            );
            assert_eq!(status_occurrences(&rt, "Saved"), 0, "no Saved");
            assert_eq!(
                status_occurrences(&rt, "00:00 recorded"),
                0,
                "no zero duration"
            );
            assert!(rt.find("live-saved").is_none());
            assert!(rt.find("live-recorded-duration").is_none());
            assert!(
                rt.elements().iter().all(|e| {
                    e.text.as_deref() != Some("Starting the recording. You can start writing now.")
                }),
                "no placeholder sentence in the note body"
            );
            assert!(rt.find("ask-scope").is_none());
            assert_eq!(
                element(&rt, "ask-options").description.as_deref(),
                Some("This meeting")
            );
            assert!(rt.state.ask_current_live());
            assert_ne!(rt.state.ask_key(), core::ALL_KEY);
            let live_root = element(&rt, "live").path;
            let ask_root = element(&rt, "ask-stack").path;
            assert!(
                rt.elements().iter().all(|e| {
                    !(e.path.starts_with(&live_root) || e.path.starts_with(&ask_root))
                        || e.text.as_deref().is_none_or(|t| !t.contains("Hex"))
                }),
                "recording UI names no Hex"
            );
            let pane = element(&rt, "live-pane").rect;
            let body_x = pane[0] + (pane[2] - 640.0) / 2.0;
            assert_eq!(element(&rt, "live-title-row").rect[0], body_x - 38.0);
            assert_eq!(
                element(&rt, "live-notes").rect[0],
                body_x,
                "notes share the column edge"
            );
            let back = element(&rt, "live-back").rect;
            let title = element(&rt, "live-title").rect;
            assert_eq!(
                back[0],
                body_x - 38.0,
                "back arrow hangs in the gutter left of the column"
            );
            assert_eq!(
                title[0], body_x,
                "title shares the column edge with the notes body"
            );
            assert_eq!(
                element(&rt, "recording-pill-time").text.as_deref(),
                Some("Starting"),
                "the pill shows the word, no counter, while starting"
            );
            let pill = element(&rt, "recording-logo-pill").rect;
            let ask = element(&rt, "ask-pill").rect;
            assert_capsule_inside(pill, ask);
        }
    );

    fn assert_capsule_inside(pill: [f32; 4], ask: [f32; 4]) {
        assert_eq!(pill[3], 32.0, "capsule height: {pill:?}");
        assert!(
            (pill[0] - ask[0] - 8.0).abs() <= 1.0 && pill[0] + pill[2] < ask[0] + ask[2],
            "capsule at the start of the Ask bar: {pill:?} in {ask:?}"
        );
        assert!(
            ((pill[1] + pill[3] / 2.0) - (ask[1] + ask[3] / 2.0)).abs() <= 1.0,
            "capsule centred in the Ask bar: {pill:?} in {ask:?}"
        );
    }

    facts_fixture!(
        recording_capsule_sits_inside_the_ask_bar_on_home_and_at_phone_width,
        |rt| {
            rt.update(|s, _| {
                layout_status(s, Some(754));
                s.go_home();
            });
            settle(&mut rt);
            assert!(!rt.state.on_live());
            assert!(rt.find("recording-open").is_none(), "no toolbar chip");
            assert!(
                rt.find("hex-error").is_none(),
                "no banner duplicating the pill"
            );
            let pill = element(&rt, "recording-logo-pill").rect;
            let ask = element(&rt, "ask-pill").rect;
            assert_capsule_inside(pill, ask);
            assert_eq!(
                element(&rt, "recording-pill-time").text.as_deref(),
                Some("12:34")
            );
            rt.set_viewport((390.0, 780.0), 1.0);
            rt.update(|s, _| {
                s.sidebar_open.set(false);
                s.drawer_open.set(false);
            });
            settle(&mut rt);
            let pill = element(&rt, "recording-logo-pill").rect;
            let ask = element(&rt, "ask-pill").rect;
            assert!(
                pill[0] >= ask[0] - 0.01 && pill[0] + pill[2] <= ask[0] + ask[2] + 0.01,
                "phone pill inside the Ask bar: {pill:?} in {ask:?}"
            );
            assert!(rt.find("recording-open").is_none());
        }
    );

    facts_fixture!(recording_pill_renders_on_every_top_level_page, |rt| {
        rt.update(|s, _| {
            s.config.features.tasks = true;
            s.config.features.people = true;
            s.config.features.memory = true;
            s.config.features.daily_check = true;
            s.config.features.annotations = true;
            s.rebuild_nav();
            layout_status(s, Some(754));
        });
        settle(&mut rt);
        let check = |rt: &Runtime<State>, page: &str| {
            assert!(
                rt.find("recording-logo-pill").is_some(),
                "no recording pill on {page}"
            );
            assert!(rt.find("meeting-pause").is_some(), "no Pause on {page}");
            assert!(
                rt.find("recording-open").is_none(),
                "toolbar chip on {page}"
            );
        };
        check(&rt, "live");
        rt.update(|s, _| s.go_home());
        settle(&mut rt);
        check(&rt, "home");
        rt.update(|s, _| s.go_meetings());
        settle(&mut rt);
        check(&rt, "meetings list");
        rt.update(|s, tx| {
            let saved = &mut s.meetings[1];
            saved.summary.verify = vec![DRAFT.into()];
            saved.transcript_raw = "[00:00:06.000] Maya (English): Check the schedule.".into();
            saved.lines = core::parse_transcript(&saved.transcript_raw).into();
            let id = saved.id.clone();
            s.select(&id, tx);
        });
        settle(&mut rt);
        assert!(element(&rt, "verify-0").visible[3] > 0.0);
        check(&rt, "saved meeting summary");
        tap(&mut rt, "meeting-transcript");
        assert_eq!(rt.state.meeting_tab, crate::ui::meeting::Tab::Transcript);
        assert!(element(&rt, "line-0").visible[3] > 0.0);
        check(&rt, "saved meeting transcript");
        tap(&mut rt, "segment0");
        assert_eq!(rt.state.meeting_tab, crate::ui::meeting::Tab::Summary);
        assert!(element(&rt, "verify-0").visible[3] > 0.0);
        check(&rt, "saved meeting summary again");
        tap(&mut rt, "recording-pill-time");
        assert!(rt.state.on_live());
        check(&rt, "live again");
        for (key, page) in [
            ("view-tasks", "tasks"),
            ("nav-people", "people"),
            ("view-memory", "memory"),
            ("nav-annotations", "annotations"),
        ] {
            tap(&mut rt, key);
            check(&rt, page);
        }
        rt.update(|s, _| s.open_check());
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        check(&rt, "check");
        rt.update(|s, _| s.open_company(None));
        settle(&mut rt);
        assert!(rt.state.companies.open);
        check(&rt, "companies");
        rt.update(|s, _| s.open_hex());
        settle(&mut rt);
        assert!(rt.state.on_hex());
        check(&rt, "settings");
    });

    facts_fixture!(
        post_meeting_states_keep_tabs_notes_and_one_status_line,
        |rt| {
            let status_keys = [
                "live-status-text",
                "meeting-recorded-time",
                "meeting-finishing-transcript",
                "meeting-writing-notes",
                "meeting-ended-in-hex",
                "meeting-notes-stale",
                "meeting-finishing-failed",
            ];
            for (size, desktop) in [((1320.0, 820.0), true), ((360.0, 780.0), false)] {
                rt.set_viewport(size, 1.0);
                let mut baseline: Option<(f32, f32)> = None;
                for scene in ["recording", "paused", "finishing", "writing", "failed"] {
                    rt.update(|s, _| {
                        s.sidebar_open.set(desktop);
                        s.drawer_open.set(false);
                        parts_scene(s, scene);
                        s.runner_found.clear();
                        s.agents_rechecked = false;
                    });
                    settle(&mut rt);
                    assert!(
                        rt.state.on_live(),
                        "{scene} at {size:?} is not the live page"
                    );
                    let tabs_y = element(&rt, "live-view").rect[1];
                    let notes_y = element(&rt, "live-notes").rect[1];
                    match baseline {
                        None => baseline = Some((tabs_y, notes_y)),
                        Some((tabs0, notes0)) => {
                            assert!(
                                (tabs_y - tabs0).abs() <= 0.5,
                                "{scene} at {size:?}: tabs y {tabs_y} vs recording {tabs0}"
                            );
                            assert!(
                                (notes_y - notes0).abs() <= 0.5,
                                "{scene} at {size:?}: notes y {notes_y} vs recording {notes0}"
                            );
                        }
                    }
                    let status_count = rt
                        .elements()
                        .iter()
                        .filter(|e| {
                            !e.exiting && e.key.as_deref().is_some_and(|k| status_keys.contains(&k))
                        })
                        .count();
                    assert_eq!(
                        status_count,
                        usize::from(scene != "recording"),
                        "{scene} at {size:?}"
                    );
                    if scene == "failed" {
                        let generating = [
                            "meeting-generate",
                            "notes-state-make",
                            "notes-state-retry",
                            "notes-state-first-part",
                        ];
                        let count = rt
                            .elements()
                            .iter()
                            .filter(|e| {
                                !e.exiting
                                    && e.key.as_deref().is_some_and(|k| generating.contains(&k))
                            })
                            .count();
                        assert_eq!(count, 1, "{scene} at {size:?}");
                        assert!(
                            rt.find("meeting-generate").is_none(),
                            "failed at {size:?}: pill duplicates the banner action"
                        );
                    }
                    let elements = rt.elements();
                    let ask_text = elements
                        .iter()
                        .find(|e| !e.exiting && e.text.as_deref() == Some("No AI tool found"))
                        .unwrap_or_else(|| {
                            panic!("{scene} at {size:?}: no-agent ask text missing")
                        });
                    let ask_left = ask_text.rect[0] + ask_text.inset[0];
                    let pill_left = element(&rt, "ask-pill").rect[0];
                    let capsule_right = rt
                        .elements()
                        .iter()
                        .find(|e| !e.exiting && e.key.as_deref() == Some("recording-logo-pill"))
                        .map(|e| e.rect[0] + e.rect[2]);
                    let bound = capsule_right
                        .filter(|right| *right <= ask_left)
                        .map_or(pill_left, |right| right.max(pill_left));
                    assert!(
                        ask_left - bound >= 7.5,
                        "{scene} at {size:?}: ask text at {ask_left}, bound {bound}"
                    );
                }

                rt.update(|s, _| {
                    let live = s.live.as_mut().unwrap();
                    live.phase = Phase::Paused;
                    live.session.as_mut().unwrap().phase = SavedPhase::Paused;
                });
                settle(&mut rt);
                assert!(rt.find("live-notes-banner").is_none());
                assert!(
                    rt.find("meeting-generate").is_some(),
                    "paused at {size:?}: no way to generate notes"
                );

                rt.update(|s, _| hex::stop::scene(s, false));
                settle(&mut rt);
                assert!(rt.find("live-stop-progress").is_some());
                let (tabs0, notes0) = baseline.unwrap();
                for (key, expected) in [("live-view", tabs0), ("live-notes", notes0)] {
                    let y = element(&rt, key).rect[1];
                    assert!(
                        (y - expected).abs() <= 0.5,
                        "stopping at {size:?}: {key} y {y} vs recording {expected}"
                    );
                }
                rt.update(|s, _| {
                    let live = s.live.as_mut().unwrap();
                    live.feed.lock().unwrap().lines.clear();
                    live.tab = LiveTab::Transcript;
                });
                settle(&mut rt);
                assert!(rt.find("live-tx-empty").is_some());
                assert!(
                    !rt.elements().iter().any(|e| e
                        .text
                        .as_deref()
                        .is_some_and(|text| text.starts_with("Listening"))),
                    "a stopped recording still says it is listening at {size:?}"
                );
                rt.update(|s, _| s.hex = Default::default());
            }
        }
    );

    #[test]
    fn live_save_failed_alert_keeps_notes_scroll_position() {
        if isolated_process::run(
            "SIDENOTE_LIVE_LAYOUT_TEST",
            "ui::live::layout::tests::live_save_failed_alert_keeps_notes_scroll_position",
            |_| {},
        ) {
            return;
        }
        let mut rt = fixture();
        rt.set_viewport((1320.0, 900.0), 1.0);
        let settle_notice = |rt: &mut Runtime<State>| {
            for _ in 0..4 {
                rt.frame(0.2);
            }
            rt.settle_all();
            rt.frame(0.0);
        };
        rt.update(|s, _| {
            s.live_notes = TextEdit::new(
                (0..80)
                    .map(|line| format!("Synthetic long-draft line {line}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
            let live = s.live.as_mut().unwrap();
            live.tab = LiveTab::Notes;
            live.saving = Saving::Saved;
        });
        settle_notice(&mut rt);

        let notes = element(&rt, "live-notes").rect;
        let click_x = notes[0] + notes[2] * 0.5;
        let click_y = notes[1] + 24.0;
        rt.pointer_move(click_x, click_y);
        rt.pointer_down(click_x, click_y);
        rt.pointer_up(click_x, click_y);
        settle_notice(&mut rt);
        assert!(rt.state.live_notes.focused);

        rt.update(|s, _| {
            s.live.as_mut().unwrap().phase = Phase::Making;
        });
        settle_notice(&mut rt);

        rt.update(|_, tx| tx.scroll_to_instant("live-notes", 0.0, 160.0));
        settle_notice(&mut rt);
        let scrolled = rt.scroll_offset_f64("live-notes").unwrap().1;
        assert!(scrolled > 0.0, "live notes did not scroll");

        rt.update(|s, _| {
            s.live.as_mut().unwrap().saving =
                Saving::Failed("Synthetic notes save failure.".into());
        });
        settle_notice(&mut rt);
        assert!(
            rt.elements()
                .iter()
                .any(|e| !e.exiting && e.key.as_deref() == Some("live-save-failed"))
        );
        assert_eq!(
            rt.scroll_offset_f64("live-notes").unwrap().1,
            scrolled,
            "showing save failure alert reset live notes scroll"
        );

        rt.update(|s, _| {
            s.live.as_mut().unwrap().saving = Saving::Saved;
        });
        settle_notice(&mut rt);
        assert!(
            !rt.elements()
                .iter()
                .any(|e| !e.exiting && e.key.as_deref() == Some("live-save-failed"))
        );
        assert_eq!(
            rt.scroll_offset_f64("live-notes").unwrap().1,
            scrolled,
            "clearing save failure alert reset live notes scroll"
        );
        isolated_process::acknowledge_pass();
    }
}
