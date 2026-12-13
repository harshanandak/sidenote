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
            let [_, y, _, h] = element(&rt, "live-title-row").rect;
            let facts = element(&rt, "live-facts-row").rect;
            assert!((facts[1] - y - h - 4.0).abs() < 0.01);
            let controls = element(&rt, "live-controls").rect;
            assert!((controls[1] - facts[1] - facts[3] - 8.0).abs() < 0.01);
            let header = element(&rt, "live-header").rect;
            assert!((header[1] + header[3] - controls[1] - controls[3] - 14.0).abs() < 0.01);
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
        tap(&mut rt, "recording-pill-time");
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

    fn assert_status_once_in_facts(rt: &Runtime<State>, status: &str) {
        let fact = element(rt, "live-recording-fact");
        assert_eq!(fact.text.as_deref(), Some(status));
        let facts_row = format!("{}/", element(rt, "live-facts-row").path);
        assert!(fact.path.starts_with(&facts_row));
        assert_eq!(status_occurrences(rt, status), 1, "{status} repeated");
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

    facts_fixture!(
        live_status_stays_in_one_facts_row_without_banner_or_pill_words,
        |rt| {
            rt.update(|s, _| layout_status(s, Some(754)));
            settle(&mut rt);
            assert_status_once_in_facts(&rt, "Recording");
            assert!(
                rt.find("live-recording-clock").is_none(),
                "the header repeats the nub clock"
            );
            assert!(
                rt.find("live-recording-sentence").is_none(),
                "the header repeats the nub state"
            );
            assert_eq!(
                element(&rt, "recording-pill-time").text.as_deref(),
                Some("12:34")
            );
            assert_pill_absent(&rt);
            assert_recorder_banner_gone(&rt);

            stale_checking_status(&mut rt);
            assert_status_once_in_facts(&rt, "Checking the recording\u{2026}");
            assert_eq!(
                element(&rt, "live-recording-sentence").text.as_deref(),
                Some("Pause will check the recording before stopping it.")
            );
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
            assert_status_once_in_facts(&rt, "Paused");
            assert!(!rt.state.hex_recording());
            assert!(
                rt.find("recording-open").is_none(),
                "a paused live page keeps no empty titlebar pill"
            );
            assert_recorder_banner_gone(&rt);
        }
    );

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
            assert_fact(&rt, "Paused");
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
        assert_fact(&rt, "Ended");
        let notice = element(&rt, "meeting-ended-in-hex");
        assert_eq!(
            notice.text.as_deref(),
            Some("Recording ended outside Sidenote.")
        );
        assert!(rt.find("recording-open").is_none());
        assert!(rt.find("recording-pill-wave").is_none());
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

    facts_fixture!(missing_status_names_the_recorder_without_hex, |rt| {
        rt.update(|s, _| {
            s.hex.status = None;
        });
        settle(&mut rt);
        assert_fact(&rt, "Checking the recording\u{2026}");
        let notice = "The recorder is not answering. Your recording may still be running.";
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some(notice)),
            "the live page names the recorder without Hex"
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
            assert_eq!(
                element(&rt, "meeting-recorded-time").text.as_deref(),
                Some("Recording · 12:34 recorded")
            );
            assert_pill_absent(&rt);
            assert!(
                rt.find("hex-stop").is_some(),
                "the page keeps Stop for the recording it does not own"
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
        idless_initial_capture_updates_the_header_before_adoption,
        |rt| {
            observe_start(&mut rt, Phase::Starting, None);
            assert_fact(&rt, "Recording");
            assert!(
                rt.find("recording-pill-time").is_none(),
                "no nub is shown while the start is unadopted"
            );
            assert_eq!(
                element(&rt, "live-recording-clock").text.as_deref(),
                Some("0:01")
            );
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
        assert!(
            rt.find("live-recorded-duration").is_none(),
            "no 00:00 recorded while starting"
        );
        assert!(rt.find("live-saved").is_none(), "no Saved while starting");
        assert!(
            rt.elements().iter().all(|e| {
                e.text.as_deref() != Some("Starting the recording. You can start writing now.")
            }),
            "the starting placeholder sentence is gone"
        );
        rt.update(|s, _| layout_status(s, Some(760)));
        settle(&mut rt);
        assert_eq!(words(&rt, "live-recording-fact"), "Recording");
        assert!(
            rt.find("live-recording-clock").is_none(),
            "the header repeats the nub clock"
        );
        assert_eq!(words(&rt, "recording-pill-time"), "12:40");
        rt.update(|s, _| layout_status(s, None));
        settle(&mut rt);
        let unknown = words(&rt, "live-recording-fact");
        assert_eq!(unknown, "Checking the recording\u{2026}");
        assert_eq!(words(&rt, "live-saved"), "Saved");
        rt.update(|s, _| s.parts_paused());
        settle(&mut rt);
        assert_eq!(words(&rt, "live-recording-fact"), "Paused");
        assert_eq!(words(&rt, "live-recorded-duration"), "12:40 recorded");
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
                assert!(
                    rt.elements()
                        .iter()
                        .any(|e| e.text.as_deref() == Some("Writing notes"))
                );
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
                let make = element(&rt, "notes-state-make");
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
                let back_x = if desktop { row[0] - 38.0 } else { row[0] };
                assert_eq!(back, [back_x, row[1] + 1.0, 30.0, 30.0], "{scene} {size:?}");
                if desktop {
                    assert_eq!(title[0], row[0], "{scene}: title shares the column edge");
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

    facts_fixture!(live_facts_row_stays_inside_its_row_at_360, |rt| {
        rt.set_viewport((360.0, 780.0), 1.0);
        rt.update(|s, _| {
            s.sidebar_open.set(false);
            s.drawer_open.set(false);
        });
        settle(&mut rt);
        assert!(rt.find("live-recording-sentence").is_none());
        assert!(rt.find("live-recording-clock").is_none());
        let row = element(&rt, "live-facts-row").rect;
        let fact = element(&rt, "live-recording-fact").rect;
        assert!(
            fact[0] >= row[0] - 0.01,
            "fact starts outside the row: {fact:?} vs {row:?}"
        );
        assert!(
            fact[0] + fact[2] <= row[0] + row[2] + 0.01,
            "fact ends outside the row: {fact:?} vs {row:?}"
        );
        assert!(
            fact[1] >= row[1] - 0.01 && fact[1] + fact[3] <= row[1] + row[3] + 0.01,
            "fact overflows the row vertically: {fact:?} vs {row:?}"
        );
    });

    facts_fixture!(notice_sentence_stays_inside_the_facts_row_at_360, |rt| {
        rt.set_viewport((360.0, 780.0), 1.0);
        rt.update(|s, _| {
            s.sidebar_open.set(false);
            s.drawer_open.set(false);
        });
        settle(&mut rt);
        stale_checking_status(&mut rt);
        assert_fact(&rt, "Checking the recording\u{2026}");
        let sentence = element(&rt, "live-recording-sentence");
        assert_eq!(
            sentence.text.as_deref(),
            Some("Pause will check the recording before stopping it.")
        );
        let row = element(&rt, "live-facts-row").rect;
        let rect = sentence.rect;
        assert!(
            rect[0] >= row[0] - 0.01 && rect[0] + rect[2] <= row[0] + row[2] + 0.01,
            "sentence escapes the facts row horizontally: {rect:?} vs {row:?}"
        );
        assert!(
            rect[1] >= row[1] - 0.01 && rect[1] + rect[3] <= row[1] + row[3] + 0.01,
            "sentence escapes the facts row vertically: {rect:?} vs {row:?}"
        );
    });

    facts_fixture!(
        stop_pending_unknown_keeps_the_header_clock_without_a_nub,
        |rt| {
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
            assert_eq!(
                element(&rt, "live-recording-clock").text.as_deref(),
                Some("12:34")
            );
            assert!(rt.find("recording-pill-time").is_none());
            assert!(rt.find("ask-pill").is_none());

            stale_checking_status(&mut rt);
            assert!(rt.state.hex_stop_pending());
            assert_fact(&rt, "Checking the recording\u{2026}");
            assert_eq!(
                element(&rt, "live-recording-clock").text.as_deref(),
                Some("12:34"),
                "the header clock falls back when Hex is gone and no nub draws"
            );
            assert_eq!(
                element(&rt, "live-recording-sentence").text.as_deref(),
                Some("You can generate notes after pausing.")
            );
            assert!(rt.find("recording-pill-time").is_none());
            assert!(rt.find("ask-pill").is_none());

            rt.update(|s, _| s.live.as_mut().unwrap().close_failed = true);
            settle(&mut rt);
            assert!(rt.state.hex_stop_pending());
            assert_eq!(
                element(&rt, "live-recording-clock").text.as_deref(),
                Some("12:34")
            );
        }
    );

    facts_fixture!(
        saved_stays_inside_the_facts_row_at_360_in_the_unknown_notice_state,
        |rt| {
            rt.set_viewport((360.0, 780.0), 1.0);
            rt.update(|s, _| {
                s.sidebar_open.set(false);
                s.drawer_open.set(false);
            });
            settle(&mut rt);
            stale_checking_status(&mut rt);
            assert_fact(&rt, "Checking the recording\u{2026}");
            assert_eq!(
                element(&rt, "live-recording-sentence").text.as_deref(),
                Some("Pause will check the recording before stopping it.")
            );
            let row = element(&rt, "live-facts-row").rect;
            let saved = element(&rt, "live-saved");
            assert_eq!(saved.text.as_deref(), Some("Saved"));
            assert!(
                saved.rect[0] >= row[0] - 0.01
                    && saved.rect[0] + saved.rect[2] <= row[0] + row[2] + 0.01
                    && saved.rect[1] >= row[1] - 0.01
                    && saved.rect[1] + saved.rect[3] <= row[1] + row[3] + 0.01,
                "Saved escapes the facts row at 360px: {saved:?} vs row {row:?}"
            );
        }
    );

    facts_fixture!(
        header_drops_clock_and_sentence_while_the_nub_shows_them,
        |rt| {
            rt.update(|s, _| layout_status(s, Some(754)));
            settle(&mut rt);
            assert!(rt.find("recording-pill-time").is_some());
            assert!(rt.find("live-recording-clock").is_none());
            assert!(rt.find("live-recording-sentence").is_none());
            assert_fact(&rt, "Recording");
        }
    );

    facts_fixture!(
        saved_in_the_facts_row_never_shifts_the_notes_body_and_editor_uses_body_colour,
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
            assert_eq!(element(&rt, "live-saved").text.as_deref(), Some("Saved"));
            let saved = element(&rt, "live-saved");
            assert_eq!(saved.role, "status");
            let facts_row = format!("{}/", element(&rt, "live-facts-row").path);
            assert!(saved.path.starts_with(&facts_row));
            assert_eq!(
                element(&rt, "live-notes").rect[1],
                before[1],
                "Saved appearing must not move the notes body: {before:?}"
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
            assert_fact(&rt, "Ended");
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
            assert_fact(&rt, "Starting");
            assert_eq!(status_occurrences(&rt, "Starting"), 1, "one Starting");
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
            assert_eq!(
                element(&rt, "ask-scope").text.as_deref(),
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
            let frame = element(&rt, "page-frame").rect;
            assert!(
                (frame[0] - (pane[0] + (pane[2] - frame[2]) / 2.0)).abs() <= 1.0,
                "content centred when the rail is empty: frame {frame:?} in pane {pane:?}"
            );
            for key in ["live-title-row", "live-facts-row", "live-notes"] {
                assert_eq!(
                    element(&rt, key).rect[0],
                    frame[0] + 16.0,
                    "{key} shares the column edge"
                );
            }
            let back = element(&rt, "live-back").rect;
            let title = element(&rt, "live-title").rect;
            assert_eq!(
                back[0],
                frame[0] + 16.0 - 38.0,
                "back arrow hangs in the gutter left of the column"
            );
            assert_eq!(
                title[0],
                frame[0] + 16.0,
                "title shares the column edge with facts and notes"
            );
            assert_eq!(
                element(&rt, "recording-pill-time").text.as_deref(),
                Some("Starting"),
                "the pill shows the word, no counter, while starting"
            );
            let pill = element(&rt, "recording-logo-pill").rect;
            let ask = element(&rt, "ask-pill").rect;
            assert!(
                pill[0] + pill[2] < ask[0],
                "pill left of Ask: {pill:?} {ask:?}"
            );
            assert!(
                (ask[0] - (pill[0] + pill[2]) - 12.0).abs() <= 1.0,
                "small capsule gap: {pill:?} {ask:?}"
            );
            assert!((pill[3] - 48.0).abs() <= 1.0, "pill height: {pill:?}");
            assert!(
                (pill[1] - ask[1]).abs() <= 1.0,
                "pill top aligned with Ask: {pill:?} {ask:?}"
            );
            assert!(
                ((pill[1] + pill[3]) - (ask[1] + ask[3])).abs() <= 1.0,
                "same baseline as Ask: {pill:?} {ask:?}"
            );
        }
    );

    facts_fixture!(
        ask_pill_sits_left_of_the_bar_on_home_and_inside_it_at_phone_width,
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
            assert!(
                pill[0] + pill[2] < ask[0],
                "pill left of Ask: {pill:?} {ask:?}"
            );
            assert!(
                (ask[0] - (pill[0] + pill[2]) - 12.0).abs() <= 1.0,
                "small capsule gap: {pill:?} {ask:?}"
            );
            assert!(
                ((pill[1] + pill[3]) - (ask[1] + ask[3])).abs() <= 1.0,
                "same baseline as Ask: {pill:?} {ask:?}"
            );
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
        rt.update(|s, tx| s.select(&s.meetings[0].id.clone(), tx));
        settle(&mut rt);
        check(&rt, "saved meeting reading");
        rt.update(|s, _| s.meeting_ui.tabs = true);
        settle(&mut rt);
        check(&rt, "saved meeting tabbed");
        rt.update(|s, _| {
            s.meeting_ui.tabs = false;
            s.open_live();
        });
        settle(&mut rt);
        check(&rt, "live again");
        for (key, page) in [
            ("view-tasks", "tasks"),
            ("nav-people", "people"),
            ("view-memory", "memory"),
            ("nav-annotations", "annotations"),
            ("view-check", "check"),
        ] {
            tap(&mut rt, key);
            check(&rt, page);
        }
        rt.update(|s, _| s.open_company(None));
        settle(&mut rt);
        assert!(rt.state.companies.open);
        check(&rt, "companies");
        rt.update(|s, _| s.open_hex());
        settle(&mut rt);
        assert!(rt.state.on_hex());
        check(&rt, "settings");
    });
}
