//! The recording state of the meeting page, through the real page: the pause control, the live
//! dot and the line over the notes. Each test runs in its own process on an isolated data
//! folder, with invented meeting text only. Nothing here talks to Hex.
use super::*;
use rune::{Env, Runtime, text::TextSystem};
use sidenote::core::meeting_parts::{self, Part, Phase as SavedPhase};
use sidenote::hex_engine::{EngineState, ModelState, Recording};

const MEETING: &str = "1800000000000-1";
const OTHER: &str = "1800000000002-2";

/// Relaunches the named test in a child process; true in the parent, which has then checked it.
fn in_parent(name: &str) -> bool {
    const FLAG: &str = "SIDENOTE_RECORDING_STATE_TEST";
    let thread = std::thread::current();
    let test = thread.name().unwrap();
    let suffix = test
        .strip_prefix("ui::recording_state_tests::")
        .unwrap_or(test);
    assert_eq!(
        name, suffix,
        "isolated recording-state test name does not match"
    );
    if std::env::var(FLAG).ok().as_deref() == Some(name) {
        return false;
    }
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "--exact",
            &format!("ui::recording_state_tests::{name}"),
            "--nocapture",
        ])
        .env(FLAG, name);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{name} failed:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    true
}

/// The saved-meeting page over two invented meetings. The first is held in memory by a live scene
/// in `phase`, so no press reaches Hex. No parts file is written: a held meeting leaves the list.
fn page(phase: SavedPhase, size: (f32, f32)) -> Runtime<State> {
    crate::test_paths::isolate();
    for (id, title) in [(MEETING, "Beta launch plan"), (OTHER, "Beta follow-up")] {
        let folder = core::meetings_dir().join(id);
        std::fs::create_dir_all(&folder).unwrap();
        let summary = serde_json::json!({
            "title": title,
            "context": ["The team met to plan the beta launch."],
            "topics": [{"title": "Launch", "points": [{"type": "decided", "text": "Ship the beta on Friday."}]}],
        });
        std::fs::write(folder.join("english-summary.json"), summary.to_string()).unwrap();
    }
    let parts = meeting_parts::Meeting {
        id: MEETING.into(),
        parts: vec![Part {
            id: MEETING.into(),
            started_ms: 1800000000000,
            duration_ms: 724000,
        }],
        phase,
        ..Default::default()
    };
    let mut state = State::new();
    if phase == SavedPhase::Recording {
        let mut live = live::Live::scene(live::Phase::Recording, None);
        live.session = Some(parts);
        state.live = Some(live);
    }
    let mut rt = Runtime::with_text(
        state,
        view,
        size,
        Env::default(),
        TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
    );
    rt.state.selected = Some(MEETING.into());
    rt.state.load_saved();
    rt.settle_all();
    rt.frame(0.0);
    rt
}

fn element(rt: &Runtime<State>, key: &str) -> rune::ElementInfo {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("missing {key}"))
}

fn tap(rt: &mut Runtime<State>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.2);
}

fn press(rt: &mut Runtime<State>, key: Key) {
    rt.key(KeyEvent {
        key,
        mods: rune::Mods::default(),
    });
    rt.frame(0.2);
}

/// Hex says the synthetic meeting records.
fn hex_records(rt: &mut Runtime<State>) {
    rt.update(|s, _| {
        s.hex.status = Some(Ok(EngineState {
            running: true,
            version: "test".into(),
            protocol: sidenote::hex_engine::PROTOCOL,
            recording: Some(Recording {
                id: Some(MEETING.into()),
                title: None,
                since: None,
                elapsed_seconds: Some(724),
                started_at_ms: None,
            }),
            meeting_state: "recording".into(),
            dictating: Some(false),
            capture_state: "idle".into(),
            model: ModelState {
                id: None,
                name: None,
                language: None,
                installed: None,
                preparing: None,
                downloaded_bytes: None,
            },
            labs: Default::default(),
        }));
    });
    rt.frame(0.2);
}

#[test]
fn recording_badge_stays_hidden_across_recording_paused_and_ended() {
    if in_parent("recording_badge_stays_hidden_across_recording_paused_and_ended") {
        return;
    }
    let mut rt = page(SavedPhase::Recording, DEFAULT_SIZE);
    hex_records(&mut rt);
    rt.settle_all();
    rt.frame(0.0);
    assert!(
        rt.find("meeting-recording-note").is_none(),
        "top Recording badge should be absent while recording"
    );
    assert!(rt.find("sec-context").is_some());
    rt.update(|s, _| s.parts_paused());
    rt.frame(0.2);
    assert!(
        rt.find("meeting-recording-note").is_none(),
        "still shown after Pause"
    );
    assert!(rt.find("sec-context").is_some());
    rt.update(|s, _| {
        let live = s.live.as_mut().unwrap();
        live.session.as_mut().unwrap().phase = SavedPhase::Ended;
    });
    rt.frame(0.2);
    assert!(
        rt.find("meeting-recording-note").is_none(),
        "shown for an ended meeting"
    );
    let rt = page(SavedPhase::Recording, (390.0, 900.0));
    assert!(rt.find("meeting-recording-note").is_none());
}

/// The caption under the meta row (or the live page's header), joined; None when it is absent.
fn caption(rt: &Runtime<State>) -> Option<String> {
    let root = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("meeting-recorded-time"))?
        .path;
    let texts: Vec<String> = rt
        .elements()
        .into_iter()
        .filter(|e| e.path == root || e.path.starts_with(&format!("{root}/")))
        .filter_map(|e| e.text)
        .collect();
    Some(texts.join(" "))
}

#[test]
fn saved_caption_and_live_pill_show_recording_and_pause_in_their_own_headers() {
    if in_parent("saved_caption_and_live_pill_show_recording_and_pause_in_their_own_headers") {
        return;
    }
    let mut rt = page(SavedPhase::Recording, DEFAULT_SIZE);
    assert!(rt.find("meeting-recording-note").is_none());
    assert_eq!(
        caption(&rt),
        None,
        "caption shown while recording (meeting page)"
    );
    rt.update(|s, _| s.parts_paused());
    rt.frame(0.2);
    let paused = caption(&rt).expect("no caption after Pause (meeting page)");
    assert!(paused.starts_with("Paused \u{b7} "), "{paused}");
    let mut rt = page(SavedPhase::Recording, DEFAULT_SIZE);
    rt.update(|s, _| {
        s.selected = None;
        s.live_open = true;
    });
    rt.frame(0.2);
    assert!(
        rt.find("live-notes-input").is_some(),
        "the live page is not shown"
    );
    hex_records(&mut rt);
    assert!(rt.find("live-recording-fact").is_none());
    assert!(rt.find("live-facts-row").is_none());
    assert!(
        rt.find("live-recording-clock").is_none(),
        "the header repeats the nub clock"
    );
    assert!(rt.find("live-recording-sentence").is_none());
    assert_eq!(
        element(&rt, "recording-pill-time").text.as_deref(),
        Some("12:04")
    );
    rt.update(|s, _| s.parts_paused());
    rt.frame(0.2);
    assert!(rt.find("live-recording-fact").is_none());
    assert!(rt.find("live-recorded-duration").is_none());
    assert_eq!(
        element(&rt, "recording-pill-time").text.as_deref(),
        Some("12:04")
    );
    assert!(rt.find("meeting-resume").is_some());
}

fn assert_ask_clock(rt: &Runtime<State>, elsewhere: bool) {
    let elements = rt.elements();
    let one = |key: &str| {
        let mut matches = elements
            .iter()
            .filter(|e| !e.exiting && e.key.as_deref() == Some(key));
        let el = matches.next().unwrap_or_else(|| panic!("missing {key}"));
        assert!(matches.next().is_none(), "duplicate {key}");
        assert!(el.visible[2] > 0.0 && el.visible[3] > 0.0, "hidden {key}");
        el
    };
    let surface = one(if rt.state.on_live() {
        "live-pane"
    } else {
        "meeting-bottom-bar"
    });
    let ask = one("ask-pill");
    let pill = one("recording-logo-pill");
    let clock = one("recording-pill-time");
    assert!(ask.path.starts_with(&format!("{}/", surface.path)));
    assert!(pill.path.starts_with(&format!("{}/", ask.path)));
    assert!(clock.path.starts_with(&format!("{}/", pill.path)));
    assert_eq!(clock.text.as_deref(), Some("12:04"));
    assert!(rt.find("recording-open").is_none(), "no titlebar chip");
    assert!(rt.find("recording-pill").is_none(), "no titlebar pill");
    if elsewhere {
        let open = one("recording-elsewhere-pill");
        assert!(pill.path.starts_with(&format!("{}/", open.path)));
        assert_eq!(open.label.as_deref(), Some("Open the active meeting"));
        assert_eq!(open.rect[3], 32.0);
        assert!(rt.find("meeting-pause").is_none());
    } else {
        let pause = one("meeting-pause");
        assert!(pause.path.starts_with(&format!("{}/", pill.path)));
        assert_eq!(pause.label.as_deref(), Some("Pause recording"));
        assert!(rt.find("recording-elsewhere-pill").is_none());
    }
}

#[test]
fn recording_clock_stays_visible_on_the_live_page() {
    if in_parent("recording_clock_stays_visible_on_the_live_page") {
        return;
    }
    crate::test_paths::isolate();
    let folder = core::meetings_dir().join(MEETING);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("english-transcript.md"),
        "[00:00:06.000] Demo (English): Friday works for the beta.\n",
    )
    .unwrap();
    let mut rt = page(SavedPhase::Recording, DEFAULT_SIZE);
    assert!(rt.find(nav::TITLEBAR_NEW_MEETING).is_none());
    rt.update(|s, _| {
        updates::settings_fixture(s);
        s.listener_finished(Ok(()));
    });
    hex_records(&mut rt);
    // The selected recording uses the Meeting Reading header beside the docked sidebar.
    let header = element(&rt, "page-header");
    let nav = element(&rt, "nav");
    assert!(rt.find("top-bar").is_none());
    assert_eq!(header.rect[3], 48.0);
    assert_eq!(nav.rect[1], 0.0);
    assert!(header.rect[0] >= nav.rect[0] + nav.rect[2]);
    rt.update(|s, _| s.go_meetings());
    rt.frame(0.2);
    let record = element(&rt, nav::TITLEBAR_NEW_MEETING);
    let reason = crate::ui::hex::NATIVE_UNAVAILABLE;
    assert_eq!(
        (record.focusable, record.help.as_deref()),
        (true, Some(reason))
    );
    rt.update(|s, tx| {
        s.select(MEETING, tx);
        s.finish_meeting_switch();
    });
    rt.frame(0.2);
    assert_eq!(rt.state.meeting_tab, meeting::Tab::Summary);
    assert_eq!(
        element(&rt, "meeting-title").text.as_deref(),
        Some("Beta launch plan")
    );
    assert!(rt.find("sec-context").is_some());
    assert!(rt.find("meeting-transcript-view").is_none());
    assert_ask_clock(&rt, false);

    tap(&mut rt, "meeting-transcript");
    rt.settle_all();
    rt.frame(0.0);
    assert_eq!(rt.state.selected.as_deref(), Some(MEETING));
    assert_eq!(rt.state.meeting_tab, meeting::Tab::Transcript);
    assert!(rt.find("sec-context").is_none());
    let transcript = element(&rt, "meeting-transcript-view");
    let words = element(&rt, "transcript-words");
    assert!(words.path.starts_with(&format!("{}/", transcript.path)));
    assert_eq!(words.text.as_deref(), Some("Friday works for the beta."));
    assert!(words.visible[2] > 0.0 && words.visible[3] > 0.0);
    assert_ask_clock(&rt, false);

    rt.update(|s, tx| {
        s.select(OTHER, tx);
        s.finish_meeting_switch();
    });
    rt.frame(0.2);
    assert_eq!(rt.state.selected.as_deref(), Some(OTHER));
    assert_eq!(
        element(&rt, "meeting-title").text.as_deref(),
        Some("Beta follow-up")
    );
    assert!(rt.find("sec-context").is_some());
    assert!(rt.find("meeting-transcript-view").is_none());
    assert_ask_clock(&rt, true);
    assert!(rt.find("meeting-resume").is_none());
    assert!(rt.find("hex-pause").is_none());
    assert!(rt.find("hex-stop").is_none());

    tap(&mut rt, "recording-elsewhere-pill");
    assert!(rt.state.on_live());
    assert!(rt.find("live-notes-input").is_some());
    assert_ask_clock(&rt, false);
    assert!(rt.find("recording-live-dot").is_none());
    rt.update(|s, _| {
        s.go_meetings(); // Startup moved from Meetings to Home; the deleted-meetings control is on Meetings.
        s.set_sidebar(false);
        s.config.features.people = true;
        s.config.features.memory = true;
        s.config.features.daily_check = true;
        s.config.features.annotations = true;
    });
    rt.frame(0.2);
    assert!(rt.find("nav-meetings").is_some());
    let toggles = rt
        .elements()
        .into_iter()
        .filter(|e| e.key.as_deref() == Some("sidebar-toggle"))
        .count();
    assert_eq!(toggles, 1);
    assert_eq!(element(&rt, "nav-search").fill, rune::Color::TRANSPARENT);
    #[cfg(windows)]
    assert!(element(&rt, "meetings-title-more").rect[1] >= 48.0);
    tap(&mut rt, "sidebar-toggle");
    rt.update(|s, _| s.hex.status = Some(Err(sidenote::hex_engine::HexError::Timeout)));
    rt.frame(0.2);
    assert!(rt.find(nav::TITLEBAR_NEW_MEETING).is_some());
    // The toolbar search is persistent (new); it used to hide unless focused (old).
    assert!(rt.find("search").is_some());
    for place in [
        "nav-meetings",
        "view-tasks",
        "nav-people",
        "view-memory",
        "nav-annotations",
    ] {
        assert!(rt.find(place).is_some(), "missing {place}");
    }
    assert!(rt.find("view-check").is_none());
    tap(&mut rt, "nav-collapse");
    assert!(rt.find("nav-meetings").is_none());
}

#[test]
fn the_ask_pill_stays_clear_of_the_caption_buttons_at_360_px() {
    if in_parent("the_ask_pill_stays_clear_of_the_caption_buttons_at_360_px") {
        return;
    }
    // Phone width on Windows: caption buttons take 138 px, the sidebar is a recording rail.
    let mut rt = page(SavedPhase::Recording, (360.0, 800.0));
    let mut insets = rune::ChromeInsets::default();
    insets.trailing = 138.0;
    insets.height = TITLEBAR_H;
    rt.set_chrome_insets(insets);
    hex_records(&mut rt);
    rt.update(|s, _| {
        if let Some(Ok(state)) = s.hex.status.as_mut()
            && let Some(recording) = state.recording.as_mut()
        {
            recording.title = Some("A very long meeting title that keeps on going".into());
        }
        s.selected = Some(OTHER.into());
        s.load_saved();
    });
    rt.settle_all();
    rt.frame(0.2);
    assert!(rt.find("recording-open").is_none(), "no titlebar chip");
    assert!(
        rt.find("recording-pill").is_none(),
        "no titlebar pill container"
    );
    let pill = element(&rt, "recording-logo-pill").rect;
    let ask = element(&rt, "ask-pill").rect;
    assert!(pill[0] >= ask[0] - 0.01 && pill[0] + pill[2] <= ask[0] + ask[2] + 0.01);
    assert!(pill[0] + pill[2] <= 360.0 + 0.5, "{pill:?}");
    // The rail starts below the header, so the toggle keeps its place.
    assert!(rt.find("rail-recording").is_some() && element(&rt, "sidebar-toggle").rect[0] < 20.0);
}

#[test]
fn the_live_page_has_no_recording_dot_under_the_title() {
    if in_parent("the_live_page_has_no_recording_dot_under_the_title") {
        return;
    }
    let mut rt = page(SavedPhase::Recording, DEFAULT_SIZE);
    hex_records(&mut rt);
    rt.update(|s, _| {
        s.selected = None;
        s.live_open = true;
    });
    rt.frame(0.2);
    assert!(rt.find("recording-open").is_none(), "no titlebar chip");
    assert!(rt.find("recording-live-dot").is_none());
    assert!(rt.find("live-recording-status-dot").is_none());
    assert!(rt.find("live-facts-row").is_none());
    assert!(element(&rt, "recording-pill-time").text.is_some());
    let p = theme::palette(true);
    assert_ne!(p.danger, p.warn);
    for (dark, classic_red, olive_red) in
        [(true, "#f29b99", "#f4a19a"), (false, "#a92b30", "#b42318")]
    {
        let classic = theme::classic_palette(dark);
        let olive = theme::palette(dark);
        assert_eq!(classic.danger, rune::color::hex(classic_red).unwrap());
        assert_eq!(olive.danger, rune::color::hex(olive_red).unwrap());
        assert_ne!(olive.danger, olive.warn);
    }
}

#[test]
fn pause_icon_is_distinct_from_stop_and_works_by_mouse_and_keyboard() {
    if in_parent("pause_icon_is_distinct_from_stop_and_works_by_mouse_and_keyboard") {
        return;
    }
    let mut rt = page(SavedPhase::Recording, DEFAULT_SIZE);
    hex_records(&mut rt);
    let pause = element(&rt, "meeting-pause");
    assert_eq!((pause.rect[2], pause.rect[3]), (32.0, 32.0));
    assert_eq!(
        (pause.role, pause.label.as_deref(), pause.help.as_deref()),
        ("button", Some("Pause recording"), Some("Pause"))
    );
    let mark = element(&rt, "recording-pill-mark");
    assert!(mark.path.starts_with(&pause.path));
    assert_eq!(mark.rect[2..], [22.0, 22.0]);
    assert!(rt.find("dock-recording-dot").is_none());
    let clock = element(&rt, "recording-pill-time");
    assert_eq!(clock.text.as_deref(), Some("12:04"));
    rt.update(|s, _| s.hex.status = None);
    rt.frame(0.0);
    let unavailable = element(&rt, "meeting-pause");
    assert_eq!(unavailable.label.as_deref(), Some("Pause recording"));
    assert_eq!(
        unavailable.help.as_deref(),
        Some(
            "Pause
Checking the recording\u{2026}"
        )
    );
    assert!(!unavailable.focusable);
    tap(&mut rt, "meeting-pause");
    assert!(
        rt.state.hex.error.is_none(),
        "disabled Pause handled a click"
    );
    hex_records(&mut rt);
    rt.update(|s, _| {
        s.selected = Some(OTHER.into());
        s.load_saved();
    });
    rt.frame(0.2);
    let elsewhere = element(&rt, "recording-elsewhere-pill");
    assert_eq!(elsewhere.label.as_deref(), Some("Open the active meeting"));
    assert!(rt.find("meeting-pause").is_none());
    assert!(rt.find("hex-stop").is_none());
    assert!(rt.find("hex-pause").is_none());
    assert!(rt.find("recording-pill-mark").is_some());
    tap(&mut rt, "recording-elsewhere-pill");
    assert!(rt.state.on_live());

    rt.update(|s, _| {
        s.selected = Some(OTHER.into());
        s.live_open = false;
        s.load_saved();
        let Some(Ok(status)) = &mut s.hex.status else {
            unreachable!()
        };
        status.recording.as_mut().unwrap().id = Some(OTHER.into());
    });
    rt.frame(0.2);
    assert!(rt.find("hex-pause").is_none());
    assert!(rt.find("hex-stop").is_none());
    assert!(rt.find("meeting-pause").is_none());
    assert!(rt.find("recording-elsewhere-pill").is_some());
    hex_records(&mut rt);
    rt.update(|s, _| {
        s.selected = Some(MEETING.into());
        s.load_saved();
    });
    rt.frame(0.2);
    // Assert the command's capability check so the test needs no running Hex process.
    rt.update(|s, _| s.hex_apply(hex::Msg::Caps("test".into(), Ok(Default::default()))));
    let unsupported = Some("This Hex build cannot stop. Stop it from Hex.");
    assert!(rt.state.hex.error.is_none());
    tap(&mut rt, "meeting-pause");
    assert_eq!(
        rt.state.hex.error, unsupported,
        "mouse press did not reach Pause"
    );
    // Keyboard: the button takes focus with a visible ring and Space presses it. Enter presses
    // only rows and links in the toolkit, so it is not part of the contract for a button.
    rt.update(|s, _| s.hex.error = None);
    rt.update(|_, tx| tx.focus("meeting-pause", true));
    rt.frame(0.0);
    let pause = element(&rt, "meeting-pause");
    assert!(pause.focusable && pause.focused && pause.focus_visible);
    press(&mut rt, Key::Text(" ".into()));
    assert_eq!(rt.state.hex.error, unsupported, "Space did not reach Pause");
}
