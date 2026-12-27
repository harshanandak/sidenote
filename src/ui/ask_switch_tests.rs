//! The Ask answer label and the selectable summary, through the real pages. Each test runs in
//! its own process on an isolated data folder, with invented meeting text only.
use super::*;
use rune::{Env, Runtime, text::TextSystem};
use sidenote::core::daily_check::{CheckContent, DailyCheck, Finding, KbSnapshot};

const MEETING: &str = "1800000000000-1";
const CONTEXT: &str = "The team met to plan the beta launch.";
const POINT: &str = "Ship the beta on Friday.";

/// Relaunches the named test in a child process; true in the parent, which has then checked it.
fn in_parent(name: &str) -> bool {
    in_parent_with(name, |_| {})
}

fn in_parent_with(name: &str, configure: impl FnOnce(&mut std::process::Command)) -> bool {
    const FLAG: &str = "SIDENOTE_ASK_V3_TEST";
    let thread = std::thread::current();
    let test = thread.name().unwrap();
    let suffix = test.strip_prefix("ui::ask_switch_tests::").unwrap_or(test);
    assert_eq!(name, suffix, "isolated Ask test name does not match");
    if std::env::var(FLAG).ok().as_deref() == Some(name) {
        return false;
    }
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "--exact",
            &format!("ui::ask_switch_tests::{name}"),
            "--nocapture",
        ])
        .env(FLAG, name);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    configure(&mut command);
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{name} failed:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    true
}

fn home_ask(size: (f32, f32), dark: bool) -> Runtime<State> {
    crate::test_paths::isolate();
    let mut state = State::new();
    state.go_home();
    scene_agents(&mut state, ALL_AGENTS);
    let mut rt = Runtime::new(state, view, size, Env::new(dark, 1.0));
    rt.settle_all();
    rt.frame(0.0);
    rt
}

#[test]
fn a_finished_message_rebuilds_when_its_text_is_edited() {
    if in_parent("a_finished_message_rebuilds_when_its_text_is_edited") {
        return;
    }
    crate::test_paths::isolate();
    let mut rt = home_ask(DEFAULT_SIZE, false);
    let shown = |rt: &Runtime<State>, text: &str| {
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some(text))
    };
    rt.update(|s, _| {
        s.saved.messages = vec![
            Message {
                role: "user".into(),
                text: "What did we decide?".into(),
                ..Default::default()
            },
            Message {
                role: "assistant".into(),
                text: "Ship the beta on Friday.".into(),
                runner: Some("Codex".into()),
                model: Some("gpt-test-1".into()),
                ..Default::default()
            },
        ];
    });
    rt.settle_all();
    rt.frame(0.0);
    assert!(
        shown(&rt, "Ship the beta on Friday."),
        "finished answer shown"
    );
    rt.update(|s, _| {
        s.saved.messages[1].text = "Ship the beta on Monday!".into();
    });
    rt.settle_all();
    rt.frame(0.0);
    assert!(
        shown(&rt, "Ship the beta on Monday!"),
        "edited answer replaces the memoized one"
    );
    assert!(
        !shown(&rt, "Ship the beta on Friday."),
        "the stale memoized answer is gone"
    );
}

#[test]
fn ask_option_menu_opens_with_enter_from_the_trigger() {
    let mut rt = home_ask(DEFAULT_SIZE, false);
    focus_ask_card(&mut rt);
    rt.update(|_, tx| tx.focus("ask-options", true));
    rt.frame(0.0);
    assert!(element(&rt, "ask-options").focused);
    rt.key(Key::Enter.into());
    rt.frame(0.2);
    assert!(rt.state.ask_settings.scope_open);
    assert!(rt.find("ask-options-menu").is_some());
}

#[test]
fn ask_option_menu_keyboard_selects_and_escape_closes() {
    if in_parent("ask_option_menu_keyboard_selects_and_escape_closes") {
        return;
    }
    let mut rt = page();
    assert!(!rt.state.ask_settings.saved_all);
    focus_ask_card(&mut rt);
    rt.update(|_, tx| tx.focus("ask-options", true));
    rt.frame(0.0);
    let mark_label = format!("Ask model: {}", ask::picker_label(&rt.state));
    rt.key(Key::Text(" ".into()).into());
    rt.frame(0.2);
    assert!(rt.find("ask-options-menu").is_some());
    assert!(rt.find("ask-options-this-meeting").is_some());
    assert!(rt.find("ask-options-all-meetings").is_some());
    rt.update(|_, tx| tx.focus("ask-options-this-meeting", true));
    rt.frame(0.2);
    rt.key(Key::Down.into());
    rt.frame(0.2);
    let focused = rt
        .elements()
        .into_iter()
        .find(|e| e.focused && !e.exiting)
        .unwrap();
    assert_eq!(focused.label.as_deref(), Some("All notes"));
    rt.key(Key::Enter.into());
    rt.frame(0.2);
    assert!(rt.find("ask-options-menu").is_none());
    assert!(rt.state.ask_settings.saved_all);
    let focused = rt
        .elements()
        .into_iter()
        .find(|e| e.focused && !e.exiting)
        .unwrap();
    assert_eq!(focused.label.as_deref(), Some(mark_label.as_str()));

    rt.key(Key::Text(" ".into()).into());
    rt.frame(0.2);
    assert!(rt.find("ask-options-menu").is_some());
    rt.key(Key::Escape.into());
    rt.frame(0.2);
    assert!(rt.find("ask-options-menu").is_none());
    let focused = rt
        .elements()
        .into_iter()
        .find(|e| e.focused && !e.exiting)
        .unwrap();
    assert_eq!(focused.label.as_deref(), Some(mark_label.as_str()));
}

#[test]
fn ask_options_read_only_and_history_use_the_current_conversation() {
    if in_parent("ask_options_read_only_and_history_use_the_current_conversation") {
        return;
    }
    let mut rt = page_with_cited_point_at((360.0, 800.0));
    rt.update(|s, tx| {
        s.saved.messages.resize(
            8,
            Message {
                role: "user".into(),
                text: "Synthetic saved question".into(),
                ..Default::default()
            },
        );
        s.meeting_ui.tabs = false;
        s.jump("00:27", "pt-0-0".into(), tx);
    });
    settle_ask_bar(&mut rt);
    assert!(rt.state.meeting_tab == meeting::Tab::Transcript);
    rt.update(|s, _| s.thread_hidden = true);
    focus_ask_card(&mut rt);
    tap(&mut rt, "ask-options");
    tap(&mut rt, "ask-options-mode");
    let mode = element(&rt, "ask-options-read-only");
    assert_eq!(mode.label.as_deref(), Some("Read only"));
    tap(&mut rt, "ask-options-read-only");
    assert!(!rt.state.ask_settings.scope_open);
    assert!(element(&rt, "ask-options").focused);
    tap(&mut rt, "ask-options");
    tap(&mut rt, "ask-options-history");
    assert!(!rt.state.thread_hidden && !rt.state.ask_settings.scope_open);
    let thread = element(&rt, "ask-thread");
    assert!(
        rt.state.meeting_tab == meeting::Tab::Transcript
            && !thread.inert
            && thread.visible[3] > 0.0
    );
    assert!(ask_editor(&rt).focused);
}

#[test]
fn ask_option_menu_fits_at_phone_width() {
    let mut rt = home_ask((390.0, 800.0), false);
    focus_ask_card(&mut rt);
    tap(&mut rt, "ask-options");
    assert_open_ask_panel_fits(&mut rt, "ask-options-menu", "Ask options");
}

fn assert_open_ask_panel_fits(rt: &mut Runtime<State>, key: &str, label: &str) {
    rt.settle_all();
    rt.frame(0.5);
    let panel = element(rt, key);
    assert_eq!(panel.label.as_deref(), Some(label));
    assert!(panel.opacity > 0.99 && !panel.exiting && !panel.inert);
    assert_eq!(panel.visible, panel.rect);
    let [x, y, w, h] = panel.rect;
    assert!(x >= 0.0 && y >= 0.0 && w > 0.0 && h > 0.0 && x + w <= 390.0 && y + h <= 800.0);
}

#[test]
fn ask_option_menu_keyboard_focus_has_contrast_in_both_themes() {
    for dark in [false, true] {
        let mut rt = home_ask(DEFAULT_SIZE, dark);
        focus_ask_card(&mut rt);
        rt.update(|_, tx| tx.focus("ask-options", true));
        rt.frame(0.0);
        rt.key(Key::Enter.into());
        rt.frame(0.2);
        rt.settle_all();
        rt.frame(0.0);
        let focused = rt.elements().into_iter().find(|e| e.focus_visible).unwrap();
        assert!(
            focused
                .key
                .as_deref()
                .is_some_and(|k| k.starts_with("ask-options-agent-")),
            "expected first model row focused, got {:?}",
            focused.key
        );
        let p = theme::palette(dark);
        let on_row = |rect: [f32; 4]| {
            rect.into_iter()
                .zip(focused.rect)
                .all(|(a, b)| (a - b).abs() <= 1.0)
        };
        assert!(
            rt.instances
                .iter()
                .any(|i| on_row(i.rect) && i.fill == p.sel.premul_srgb(1.0))
        );
        let focus_ring = p.accent.premul_srgb(1.0);
        assert!(
            rt.instances
                .iter()
                .any(|i| on_row(i.rect) && i.border == focus_ring)
        );
        let contrast = |color: rune::Color| {
            let a = color.luminance() + 0.05;
            let b = p.raised.luminance() + 0.05;
            a.max(b) / a.min(b)
        };
        // The selected-fill token shifts the background. The ring carries the focus cue.
        assert!(contrast(p.sel) >= 1.12, "focus fill, dark={dark}");
        assert!(contrast(p.accent) >= 3.0, "focus ring, dark={dark}");
    }
}

#[test]
fn ask_option_menu_uses_raised_surface_and_shadow() {
    let mut rt = home_ask(DEFAULT_SIZE, true);
    focus_ask_card(&mut rt);
    tap(&mut rt, "ask-options");
    let key = "ask-options-menu";
    let p = theme::palette(true);
    let menu = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key))
        .unwrap();
    assert_eq!(menu.fill, p.raised);
    let pose = rt.presented_pose(key).unwrap();
    let [shadow, border] = pose.shadows() else {
        panic!("expected a shadow and line ring")
    };
    assert_eq!((shadow.y, shadow.blur, shadow.color), (8.0, 24.0, p.shadow));
    assert_eq!(
        (border.spread, border.blur, border.color),
        (1.0, 0.0, p.line)
    );
}

#[test]
fn ask_options_menu_closes_without_an_agent() {
    if in_parent("ask_options_menu_closes_without_an_agent") {
        return;
    }
    let mut rt = quick_fixture(DEFAULT_SIZE, false, State::go_home);
    assert!(rt.state.question.text.trim().is_empty());
    tap(&mut rt, "ask-options");
    assert!(rt.state.ask_settings.scope_open);
    assert!(rt.find("ask-options-menu").is_some());
    // The last agent goes away with no error: the card renders its no-agent branch,
    // which builds no More chip for the menu to anchor to.
    rt.update(|s, _| {
        scene_agents(s, &[]);
        s.runner_error = None;
    });
    poll_ask_bar(&mut rt);
    assert!(!rt.state.ask_settings.scope_open);
    assert!(rt.find("ask-options-menu").is_none());
    assert!(rt.find("ask-model-picker-menu").is_none());
    let focused = rt.elements().into_iter().find(|e| e.focused).unwrap();
    let key = focused.key.as_deref().unwrap();
    assert_ne!(key, "ask-options");
    assert_eq!(key, "ask-recheck");
    assert!(rt.find(key).is_some());
}

fn draft_model_picker_fixture(size: (f32, f32)) -> Runtime<State> {
    let mut rt = page_with(size, || {
        std::fs::create_dir_all(core::state_dir()).unwrap();
        let defaults: Vec<core::Runner> =
            serde_json::from_str(include_str!("../../default-runners.json")).unwrap();
        let runners = ["OpenCode", "Codex"].map(|name| {
            let mut runner = defaults
                .iter()
                .find(|runner| runner.name == name)
                .unwrap()
                .clone();
            let mut executable = core::state_dir().join(&runner.program);
            if cfg!(windows) {
                executable.set_extension("exe");
            }
            std::fs::hard_link(std::env::current_exe().unwrap(), &executable).unwrap();
            runner.program = executable.to_str().unwrap().to_owned();
            runner
        });
        std::fs::write(
            core::state_dir().join("runners.json"),
            serde_json::to_vec(&runners).unwrap(),
        )
        .unwrap();
    });
    rt.update(|s, _| {
        s.go_home();
        s.question = TextEdit::new("My question");
    });
    rt.settle_all();
    rt.frame(0.0);
    focus_ask_card(&mut rt);
    rt
}

fn open_draft_model_picker(size: (f32, f32)) -> Runtime<State> {
    let mut rt = draft_model_picker_fixture(size);
    tap(&mut rt, "ask-options");
    let wake = runner_refresh_wake(&mut rt);
    tap(&mut rt, "ask-options-model");
    finish_runner_refresh(&mut rt, wake);
    rt.settle_all();
    rt.frame(0.0);
    assert!(rt.state.runner_open && !rt.state.ask_settings.scope_open);
    assert!(rt.find("ask-model-picker-menu").is_some());
    assert!(rt.find("ask-options-menu").is_none());
    rt
}

fn runner_refresh_wake(rt: &mut Runtime<State>) -> mpsc::Receiver<()> {
    let (send, receive) = mpsc::channel();
    let ui = std::thread::current().id();
    rt.state.waker = Some(std::sync::Arc::new(move || {
        if std::thread::current().id() != ui {
            let _ = send.send(());
        }
    }));
    receive
}

fn finish_runner_refresh(rt: &mut Runtime<State>, wake: mpsc::Receiver<()>) {
    wake.recv_timeout(Duration::from_secs(5))
        .expect("runner discovery should wake the UI");
    rt.state.waker = None;
    poll_ask_bar(rt);
}

#[test]
fn ask_model_picker_opens_with_cached_runners_before_applying_discovery() {
    if in_parent("ask_model_picker_opens_with_cached_runners_before_applying_discovery") {
        return;
    }
    let mut rt = home_ask(DEFAULT_SIZE, false);
    std::fs::write(core::state_dir().join("runners.json"), b"invalid JSON").unwrap();
    focus_ask_card(&mut rt);
    tap(&mut rt, "ask-options");
    let wake = runner_refresh_wake(&mut rt);
    tap(&mut rt, "ask-options-model");
    assert!(rt.state.runner_error.is_none());
    assert!(rt.find("ask-model-picker-agent-Codex").is_some());
    assert!(element(&rt, "ask-model-picker-default").focused);

    finish_runner_refresh(&mut rt, wake);
    assert_eq!(
        rt.state.runner_error.as_deref(),
        Some("runners.json is not a valid runner list")
    );
    assert!(rt.find("ask-model-picker-agent-Codex").is_some());
}

#[test]
fn ask_model_picker_discards_discovery_after_close() {
    if in_parent("ask_model_picker_discards_discovery_after_close") {
        return;
    }
    let mut rt = home_ask(DEFAULT_SIZE, false);
    std::fs::write(core::state_dir().join("runners.json"), b"invalid JSON").unwrap();
    focus_ask_card(&mut rt);
    tap(&mut rt, "ask-options");
    let wake = runner_refresh_wake(&mut rt);
    tap(&mut rt, "ask-options-model");
    rt.key(Key::Escape.into());
    rt.frame(0.2);
    assert!(!rt.state.runner_open);
    assert!(rt.state.runner_error.is_none());

    finish_runner_refresh(&mut rt, wake);
    assert!(rt.state.runner_error.is_none());
    assert!(element(&rt, "ask-options").focused);
}

#[test]
fn ask_model_picker_discards_superseded_discovery() {
    if in_parent("ask_model_picker_discards_superseded_discovery") {
        return;
    }
    let mut rt = home_ask(DEFAULT_SIZE, false);
    let path = core::state_dir().join("runners.json");
    rt.state
        .runner_found
        .retain(|name| !name.starts_with("Codex"));
    focus_ask_card(&mut rt);
    tap(&mut rt, "ask-options");
    let (release, wait) = mpsc::channel::<()>();
    let wait = std::sync::Mutex::new(wait);
    rt.state.ask_settings.runner_probe = Some(std::sync::Arc::new(move || {
        wait.lock().unwrap().recv().unwrap();
        Err("Obsolete result".into())
    }));
    let first_wake = runner_refresh_wake(&mut rt);
    tap(&mut rt, "ask-options-model");
    rt.state.ask_settings.runner_probe = None;
    rt.key(Key::Escape.into());
    rt.frame(0.2);
    assert!(!rt.state.runner_open);
    tap(&mut rt, "ask-options");
    tap(&mut rt, "ask-options-model");

    let mut runners = rt.state.runners.clone();
    runners.retain(|runner| core::ask_options::agent_name(runner) != "OpenCode");
    runners[0].name = "Synthetic replacement".into();
    std::fs::write(&path, serde_json::to_vec(&runners).unwrap()).unwrap();
    tap(&mut rt, "ask-model-picker-agent-OpenCode");
    tap(&mut rt, "ask-model-picker-model-0");
    assert!(rt.state.runner_open && rt.state.ask_settings.pick.is_none());
    tap(&mut rt, "ask-model-picker-agent-Codex");
    for _ in 0..3 {
        tap(&mut rt, "ask-model-picker-recovery");
    }
    release.send(()).unwrap();
    first_wake.recv_timeout(Duration::from_secs(5)).unwrap();
    let wake = runner_refresh_wake(&mut rt);
    rt.update_if(ask::poll_runner_refresh);
    finish_runner_refresh(&mut rt, wake);
    assert!(rt.state.runner_error.is_none());
    assert_eq!(rt.state.runners[0].name, "Synthetic replacement");
}

#[test]
fn ask_model_picker_times_out_and_caps_stalled_discovery() {
    if in_parent("ask_model_picker_times_out_and_caps_stalled_discovery") {
        return;
    }
    let mut rt = home_ask(DEFAULT_SIZE, false);
    let (started, starts) = mpsc::channel();
    let (_release, waiting) = mpsc::channel::<()>();
    let waiting = std::sync::Mutex::new(waiting);
    rt.state.ask_settings.runner_probe = Some(std::sync::Arc::new(move || {
        started.send(()).unwrap();
        let _ = waiting.lock().unwrap().recv();
        Err("Test worker released".into())
    }));
    focus_ask_card(&mut rt);
    rt.poll = Some(poll);
    tap(&mut rt, "ask-options");
    tap(&mut rt, "ask-options-model");
    tap(&mut rt, "ask-model-picker-agent-OpenCode");
    for _ in 0..2 {
        starts.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(rt.state.runner_error.is_none());
        tap(&mut rt, "ask-model-picker-model-0");
        assert!(rt.state.ask_settings.pick.is_none());
        rt.frame(core::runners::discovery::TIMEOUT_SECONDS + 0.1);
        assert_eq!(
            rt.state.runner_error.as_deref(),
            Some("Checking for agents took too long.")
        );
        assert!(!rt.state.ask_settings.runner_refresh.pending());
        assert!(rt.find("ask-model-picker-agent-OpenCode").is_some());
        assert!(rt.find("ask-model-picker-model-0").is_none());
        tap(&mut rt, "ask-model-picker-recovery");
    }
    assert_eq!(
        rt.state.runner_error.as_deref(),
        Some("Checking for agents took too long. Previous checks are still running.")
    );
    assert!(!rt.state.ask_settings.runner_refresh.pending());
    assert_eq!(starts.try_recv(), Err(mpsc::TryRecvError::Empty));
}

#[test]
fn ask_model_picker_click_starts_arrow_navigation_at_default() {
    if in_parent("ask_model_picker_click_starts_arrow_navigation_at_default") {
        return;
    }
    let mut rt = open_draft_model_picker(DEFAULT_SIZE);
    let groups = ask_settings::picker_groups(&rt.state);
    assert!(groups.len() >= 2 && groups[0].2.len() >= 2);
    assert!(element(&rt, "ask-model-picker-default").focused);
    rt.key(Key::Down.into());
    rt.frame(0.2);
    let focused = rt.elements().into_iter().find(|e| e.focused).unwrap();
    assert_eq!(focused.label.as_deref(), Some(groups[0].0));
    assert!(focused.focus_visible);

    let press = |rt: &mut Runtime<State>, key: Key, focus: &str| {
        rt.key(key.into());
        rt.frame(0.2);
        assert!(element(rt, focus).focused, "{focus}");
    };
    press(&mut rt, Key::Right, "ask-model-picker-model-0");
    let model = element(&rt, "ask-model-picker-model-0").label;
    let expected = groups[0].2[0].0.as_str();
    assert_eq!(model.as_deref(), Some(expected));
    press(&mut rt, Key::Down, "ask-model-picker-model-1");
    press(&mut rt, Key::Up, "ask-model-picker-model-0");
    let first_agent = format!("ask-model-picker-agent-{}", groups[0].0);
    press(&mut rt, Key::Left, &first_agent);

    let codex = groups.iter().find(|g| g.0 == "Codex").unwrap();
    tap(&mut rt, "ask-model-picker-agent-Codex");
    let before = rt.state.ask_thinking();
    let pending = rt.state.ask_key();
    rt.update(|s, _| {
        let mut run = AskRun::stand_in("OpenCode", &[], 0);
        run.reported_model = Some("synthetic-model".into());
        s.asks.insert(pending.clone(), run);
    });
    rt.frame(0.0);
    let previous_effort = format!("ask-model-picker-thinking-{}", before.label());
    press(&mut rt, Key::Text("e".into()), &previous_effort);
    press(&mut rt, Key::Backspace, "ask-model-picker-model-0");
    press(&mut rt, Key::Enter, &previous_effort);
    for (number, label) in [("1", "Low"), ("2", "Medium"), ("3", "High")] {
        let effort = format!("ask-model-picker-thinking-{label}");
        press(&mut rt, Key::Text(number.into()), &effort);
        assert_eq!(rt.state.ask_thinking(), before);
        assert!(rt.state.ask_settings.pick.is_none());
    }
    press(&mut rt, Key::Up, "ask-model-picker-thinking-Medium");
    press(&mut rt, Key::Down, "ask-model-picker-thinking-High");
    press(&mut rt, Key::Enter, "ask-options");
    assert_eq!(rt.state.ask_model(), codex.2[0].1);
    assert_eq!(rt.state.ask_thinking().label(), "High");
    let run = &rt.state.asks[&pending];
    assert_eq!(run.runner, "OpenCode");
    assert_eq!(run.reported_model.as_deref(), Some("synthetic-model"));

    tap(&mut rt, "ask-options");
    let wake = runner_refresh_wake(&mut rt);
    tap(&mut rt, "ask-options-model");
    finish_runner_refresh(&mut rt, wake);
    tap(&mut rt, "ask-model-picker-agent-Codex");
    press(&mut rt, Key::Escape, "ask-options");
    assert!(!rt.state.runner_open);

    rt.update(|s, _| {
        s.asks.remove(&pending);
        s.ask_errors.insert(pending, "Synthetic model error".into());
    });
    rt.settle_all();
    rt.frame(0.0);
    let wake = runner_refresh_wake(&mut rt);
    tap(&mut rt, "ask-error-model");
    finish_runner_refresh(&mut rt, wake);
    assert!(element(&rt, "ask-model-picker-default").focused);
    tap(&mut rt, "ask-model-picker-agent-Codex");
    tap(&mut rt, "ask-model-picker-model-0");
    assert!(rt.find("ask-model-picker-thinking-High").is_some());
    press(&mut rt, Key::Escape, "ask-options");
    tap(&mut rt, "ask-error-model");
    assert!(element(&rt, "ask-model-picker-default").focused);
}

#[test]
fn ask_picker_recovers_a_missing_agent_and_offers_local_retry() {
    if in_parent("ask_picker_recovers_a_missing_agent_and_offers_local_retry") {
        return;
    }
    let mut rt = open_draft_model_picker((360.0, 800.0));
    rt.update(|s, _| {
        s.runner_found.retain(|name| !name.starts_with("Codex"));
    });
    rt.frame(0.0);
    tap(&mut rt, "ask-model-picker-agent-Codex");
    assert!(rt.find("ask-model-picker-model-0").is_none());
    assert!(element(&rt, "ask-model-picker-recovery").focused);
    let wake = runner_refresh_wake(&mut rt);
    tap(&mut rt, "ask-model-picker-recovery");
    finish_runner_refresh(&mut rt, wake);
    assert!(element(&rt, "ask-model-picker-model-0").focused);
    tap(&mut rt, "ask-model-picker-model-0");
    assert!(rt.find("ask-model-picker-thinking-Medium").is_some());
    rt.update(|s, _| s.ask_settings.omit_codex_model = Some(0));
    rt.frame(0.0);
    assert!(rt.find("ask-model-picker-thinking-Medium").is_none());
    assert!(element(&rt, "ask-model-picker-model-0").focused);
    tap(&mut rt, "ask-model-picker-model-0");
    rt.state.ask_settings.omit_codex_model = Some(1);
    rt.key(Key::Enter.into());
    rt.frame(0.2);
    assert!(rt.state.ask_settings.pick.is_none());
    assert!(element(&rt, "ask-model-picker-model-0").focused);
    tap(&mut rt, "ask-model-picker-back");
    tap(&mut rt, "ask-model-picker-agent-Local");
    assert_open_ask_panel_fits(&mut rt, "ask-model-picker-menu", "Ask model");
    let retry = element(&rt, ask_settings::local_picker::FOCUS_KEY);
    assert_eq!(retry.label.as_deref(), Some("Try again"));
    assert!(retry.focused);
    let model = element(&rt, "ask-local-model-0");
    assert_eq!(model.label.as_deref(), Some("Local large (30B)"));
    assert!(!model.focusable && !element(&rt, "ask-local-model-1").focusable);
    let setup = element(&rt, "ask-model-picker-local-settings");
    assert_eq!(setup.label.as_deref(), Some("Set up Local"));
    tap(&mut rt, "ask-model-picker-use-auto");
    assert!(ask_editor(&rt).focused); // Rune focuses the editor inside the wrapper.
    assert_eq!(rt.state.question.text, "My question");
    assert!(!rt.state.runner_open);
}

#[test]
fn ask_model_picker_fits_at_phone_width() {
    if in_parent("ask_model_picker_fits_at_phone_width") {
        return;
    }
    let mut rt = open_draft_model_picker((390.0, 800.0));
    assert_open_ask_panel_fits(&mut rt, "ask-model-picker-menu", "Ask model");
}

#[test]
fn ask_model_picker_exposes_the_full_names_of_long_variants() {
    const MODELS: [&str; 2] = [
        "provider/a-long-model-name-with-a-prefix-shared-by-multiple-variants#low",
        "provider/a-long-model-name-with-a-prefix-shared-by-multiple-variants#high",
    ];
    let mut rt = Runtime::new(
        theme::palette(false),
        |p, _| {
            col().children(MODELS.map(|label| ask::picker_model_row(label, *p, false).key(label)))
        },
        (240.0, 120.0),
        Env::default(),
    );
    rt.frame(0.0);
    for label in MODELS {
        assert_eq!(element(&rt, label).help.as_deref(), Some(label));
    }
}

fn remove_runner_programs(s: &State) {
    let missing = core::state_dir().join("missing-runners");
    let mut runners = s.runners.clone();
    for runner in &mut runners {
        let executable = std::path::Path::new(&runner.program).file_name().unwrap();
        runner.program = missing.join(executable).to_str().unwrap().to_owned();
    }
    std::fs::write(
        core::state_dir().join("runners.json"),
        serde_json::to_vec(&runners).unwrap(),
    )
    .unwrap();
}

#[test]
fn ask_picker_closes_when_the_last_runner_disappears() {
    if in_parent("ask_picker_closes_when_the_last_runner_disappears") {
        return;
    }
    let mut rt = draft_model_picker_fixture(DEFAULT_SIZE);
    assert!(rt.state.has_agent());
    remove_runner_programs(&rt.state);
    tap(&mut rt, "ask-options");
    let wake = runner_refresh_wake(&mut rt);
    tap(&mut rt, "ask-options-model");
    assert!(rt.find("ask-model-picker-menu").is_some());
    finish_runner_refresh(&mut rt, wake);
    assert!(rt.state.runner_found.is_empty());
    assert!(rt.state.runner_error.is_none());
    assert!(!rt.state.runner_open);
    assert!(rt.find("ask-model-picker-menu").is_none());
    let focused = rt.elements().into_iter().find(|e| e.focused).unwrap();
    let key = focused.key.as_deref().unwrap();
    assert_ne!(key, "ask-model");
    assert_eq!(key, "ask-recheck");
    assert!(rt.find(key).is_some());
}

#[test]
fn ask_model_picker_pending_discovery_stays_in_its_meeting() {
    if in_parent("ask_model_picker_pending_discovery_stays_in_its_meeting") {
        return;
    }
    let mut rt = draft_model_picker_fixture(DEFAULT_SIZE);
    rt.update(|s, tx| s.select(MEETING, tx));
    let found = rt.state.runner_found.clone();
    remove_runner_programs(&rt.state);
    for remove_meeting in [false, true] {
        rt.update(|s, _| s.runner_found.clone_from(&found));
        settle_ask_bar(&mut rt);
        focus_ask_card(&mut rt);
        tap(&mut rt, "ask-options");
        let wake = runner_refresh_wake(&mut rt);
        tap(&mut rt, "ask-options-model");
        assert!(element(&rt, "ask-model-picker-default").focused);
        assert!(!rt.state.question.focused);
        wake.recv_timeout(Duration::from_secs(5)).unwrap();
        rt.state.waker = None;
        if remove_meeting {
            let Event::Refreshed(mut snapshot) = navigation_snapshot(&rt.state) else {
                unreachable!()
            };
            snapshot.data.as_mut().unwrap().meetings.clear();
            rt.update(|s, _| s.apply_event(Event::Refreshed(snapshot)));
            assert_eq!(rt.state.ask_key(), core::ALL_KEY);
        } else {
            rt.poll = Some(poll);
            rt.on_key = Some(on_key);
            rt.key(Key::Escape.into());
            rt.frame(0.2);
            rt.poll = None;
            assert_eq!(rt.state.selected.as_deref(), Some(MEETING));
        }
        assert!(!rt.state.runner_open);
        poll_ask_bar(&mut rt);
        assert_eq!(rt.state.has_agent(), remove_meeting);
    }
}

/// The meeting page over one invented meeting that has a structured summary.
fn page() -> Runtime<State> {
    page_at(DEFAULT_SIZE)
}

fn page_at(size: (f32, f32)) -> Runtime<State> {
    page_with(size, || {})
}

/// `page_at`, with `stored` run after the meeting folder is written and before the app reads its
/// meetings, so a test can leave other records beside it.
fn page_with(size: (f32, f32), stored: impl FnOnce()) -> Runtime<State> {
    page_with_env(size, Env::default(), stored)
}

fn page_with_env(size: (f32, f32), env: Env, stored: impl FnOnce()) -> Runtime<State> {
    crate::test_paths::isolate();
    let folder = core::meetings_dir().join(MEETING);
    std::fs::create_dir_all(&folder).unwrap();
    let summary = serde_json::json!({
        "title": "Beta launch plan",
        "context": [CONTEXT],
        "topics": [{"title": "Launch", "points": [{"type": "decided", "text": POINT}]}],
    });
    std::fs::write(folder.join("english-summary.json"), summary.to_string()).unwrap();
    stored();
    let mut state = State::new();
    state.ai_notes.jobs = notes_status::read(&core::state_dir(), &state.meetings);
    let mut rt = Runtime::with_text(
        state,
        view,
        size,
        env,
        TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
    );
    rt.state.selected = Some(MEETING.into());
    rt.state.load_saved();
    rt.settle_all();
    rt.frame(0.0);
    rt
}

#[test]
fn a_context_line_and_a_point_can_be_selected_and_copied() {
    if in_parent("a_context_line_and_a_point_can_be_selected_and_copied") {
        return;
    }
    let mut rt = page();
    for (key, len, want) in [
        ("sec-context", 7, "Context"),
        ("ctx-0", CONTEXT.len(), CONTEXT),
        ("meeting-point-text-pt-0-0", POINT.len(), POINT),
    ] {
        rt.update(|_, tx| tx.select_text(key, 0..len));
        rt.frame(0.0);
        assert_eq!(rt.selected_text().as_deref(), Some(want), "{key}");
    }
}

fn page_with_cited_point() -> Runtime<State> {
    page_with_cited_point_at(DEFAULT_SIZE)
}

fn page_with_cited_point_at(size: (f32, f32)) -> Runtime<State> {
    page_with(size, || {
        let folder = core::meetings_dir().join(MEETING);
        let summary = serde_json::json!({
            "title": "Beta launch plan",
            "topics": [{"title": "Launch", "points": [{
                "type": "decided", "text": POINT, "at": ["unknown", "00:27"]
            }]}],
        });
        std::fs::write(folder.join("english-summary.json"), summary.to_string()).unwrap();
        std::fs::write(
            folder.join("english-transcript.md"),
            "[00:00:06.000] Maya (English): Ready?\n[00:00:27.000] Tom (English): Ship the beta on Friday.\n",
        )
        .unwrap();
    })
}

#[test]
fn kb_copy_rows_keep_mono_for_paths_and_commands() {
    if in_parent("kb_copy_rows_keep_mono_for_paths_and_commands") {
        return;
    }
    const VALUES: [&str; 2] = ["docs/v1/api_keys.md", "git show HEAD:docs/v1/api_keys.md"];
    fn fixture(s: &State, _: &mut rune::Cx<State>) -> rune::El {
        let p = theme::palette(false);
        col().children(VALUES.into_iter().enumerate().flat_map(|(i, value)| {
            [
                check::source_row(s, value, format!("copy-{i}"), p),
                rune::text(value)
                    .font(roles::META.style().mono())
                    .self_start(),
            ]
        }))
    }
    crate::test_paths::isolate();
    let mut rt = Runtime::with_text(
        State::new(),
        fixture,
        (640.0, 240.0),
        Env::default(),
        TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
    );
    rt.frame(0.0);
    let elements = rt.elements();
    for value in VALUES {
        let widths = elements
            .iter()
            .filter(|element| element.text.as_deref() == Some(value))
            .map(|element| element.rect[2])
            .collect::<Vec<_>>();
        assert_eq!(widths.len(), 2, "{value}");
        assert!((widths[0] - widths[1]).abs() < 0.5, "{value}: {widths:?}");
    }
}

#[test]
fn point_timestamp_uses_its_own_figures_and_stays_clickable() {
    if in_parent("point_timestamp_uses_its_own_figures_and_stays_clickable") {
        return;
    }
    const PROSE: &str = "Review on 1 December";
    fn fixture(_: &State, _: &mut rune::Cx<State>) -> rune::El {
        let p = theme::palette(false);
        col().children(
            [
                ("plain", None),
                ("early", Some("11:11")),
                ("late", Some("22:22")),
                ("narrow", Some("11:11")),
            ]
            .into_iter()
            .map(|(key, at)| {
                let point = core::Point {
                    text: PROSE.into(),
                    at: at.into_iter().map(str::to_string).collect(),
                    ..Default::default()
                };
                let row = widgets::point_row(&point, key.into(), None, false, p);
                if key == "narrow" { row.w(150.0) } else { row }
            }),
        )
    }
    let state = page_with(DEFAULT_SIZE, || {
        std::fs::write(
            core::meetings_dir()
                .join(MEETING)
                .join("english-transcript.md"),
            "[00:11:11.000] Maya (English): Review the date.\n",
        )
        .unwrap();
    })
    .state;
    let mut rt = Runtime::with_text(
        state,
        fixture,
        (480.0, 240.0),
        Env::default(),
        TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
    );
    rt.frame(0.0);
    let elements = rt.elements();
    let prose = elements
        .iter()
        .filter(|element| element.text.as_deref() == Some(PROSE))
        .collect::<Vec<_>>();
    assert_eq!(
        prose.len(),
        4,
        "each point renders prose in its own element"
    );
    for element in &prose[..3] {
        assert!((element.rect[2] - prose[0].rect[2]).abs() < 0.5);
    }
    let time = |key| {
        elements
            .iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap()
            .rect
    };
    let early = time("early-time");
    let late = time("late-time");
    assert!((early[2] - late[2]).abs() < 0.5);
    assert!(early[0] >= prose[1].rect[0] + prose[1].rect[2]);
    assert!(early[1] < prose[1].rect[1] + prose[1].rect[3]);
    let narrow = time("narrow-time");
    assert!(narrow[1] >= prose[3].rect[1] + prose[3].rect[3]);
    assert!(narrow[0] + narrow[2] <= 150.0);
    tap(&mut rt, "early-time");
    assert_eq!(rt.state.highlight, Some(0));
    assert_eq!(rt.state.back.as_deref(), Some("early"));
}

#[test]
fn meeting_source_time_reveals_on_hover_and_focus() {
    if in_parent("meeting_source_time_reveals_on_hover_and_focus") {
        return;
    }
    let mut rt = page_with_cited_point();
    let source = "meeting-source-pt-0-0";
    let row = "meeting-point-pt-0-0";
    assert_eq!(rt.presented(source).unwrap().1, 0.0);
    let (x, y) = rt.find("meeting-point-text-pt-0-0").unwrap();
    rt.pointer_move(x, y);
    rt.frame(0.2);
    assert_source_revealed(&rt, source, row);
    rt.pointer_leave();
    rt.frame(0.2);
    assert_eq!(rt.presented(source).unwrap().1, 0.0);

    rt.update(|_, tx| tx.focus(source, true));
    rt.frame(0.2);
    assert_source_revealed(&rt, source, row);
}

#[test]
fn meeting_source_click_opens_the_cited_transcript_line() {
    if in_parent("meeting_source_click_opens_the_cited_transcript_line") {
        return;
    }
    let mut rt = page_with_cited_point();
    let (x, y) = rt.find("meeting-point-text-pt-0-0").unwrap();
    rt.pointer_move(x, y);
    rt.frame(0.2);
    tap(&mut rt, "meeting-source-pt-0-0");
    assert!(rt.state.meeting_tab == meeting::Tab::Transcript);
    assert_eq!(rt.state.highlight, Some(1));
    assert!(rt.find("line-1").is_some());
}

fn assert_source_revealed(rt: &Runtime<State>, source: &str, row: &str) {
    let elements = rt.elements();
    let time = elements
        .iter()
        .find(|e| e.key.as_deref() == Some(source))
        .unwrap();
    assert_eq!(time.opacity, 1.0);
    assert_eq!(time.label.as_deref(), Some("Open source at 0:27"));
    let row = elements
        .iter()
        .find(|e| e.key.as_deref() == Some(row))
        .unwrap();
    assert_eq!(row.hover, 1.0);
}

/// A summary with every point kind, in an order that is not the display order.
fn page_with_every_kind() -> Runtime<State> {
    page_with(DEFAULT_SIZE, || {
        let folder = core::meetings_dir().join(MEETING);
        let summary = serde_json::json!({
            "title": "Beta launch plan",
            "context": [CONTEXT, "Two questions stayed open."],
            "topics": [
                {"title": "Launch", "points": [
                    {"type": "fact", "text": "Copy is with Priya.", "at": ["00:27"]},
                    {"type": "open", "text": "Whether to ask for the work email later."},
                    {"type": "decided", "text": POINT},
                    {"type": "response", "text": "Priya will send it Thursday."},
                    {"type": "decided", "text": "Hold the review on Monday."},
                ]},
                {"title": "Survey", "points": [{"type": "fact", "text": "Four in ten skip it."}]},
            ],
            "verify": ["The sample is 48 people."],
        });
        std::fs::write(folder.join("english-summary.json"), summary.to_string()).unwrap();
    })
}

fn rect_of(rt: &Runtime<State>, key: &str) -> [f32; 4] {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("missing {key}"))
        .rect
}

#[test]
fn meeting_notes_body_follows_the_spacing_and_bullet_rules() {
    if in_parent("meeting_notes_body_follows_the_spacing_and_bullet_rules") {
        return;
    }
    let rt = page_with_every_kind();
    let row = |i: usize| rect_of(&rt, &format!("meeting-point-pt-0-{i}"));
    let order = shown_order(&rt, 5);
    let rows: Vec<_> = order.iter().copied().map(row).collect();
    assert_eq!(row(3)[3], 24.0, "reply row");
    for i in [0, 1, 2, 4] {
        assert_eq!(row(i)[3], 26.0, "point row {i}");
    }
    let is_reply = |i| i == 3;
    for (indices, pair) in order.windows(2).zip(rows.windows(2)) {
        let gap = if is_reply(indices[0]) && !is_reply(indices[1]) {
            6.0
        } else {
            4.0
        };
        assert_eq!(pair[1][1], pair[0][1] + pair[0][3] + gap, "adjacent points");
    }
    let context = rect_of(&rt, "sec-context");
    let launch = rect_of(&rt, "topic-1");
    let survey = rect_of(&rt, "topic-2");
    let verify = rect_of(&rt, "sec-verify");
    assert!(
        [launch[3], survey[3], verify[3]]
            .iter()
            .all(|h| *h == context[3])
    );
    assert_eq!(context[3], 20.0);
    assert_eq!(rows[0][1] - (launch[1] + launch[3]), 8.0);
    assert_eq!(
        launch[1] - (rect_of(&rt, "ctx-0")[1] + rect_of(&rt, "ctx-0")[3]),
        24.0
    );
    assert_eq!(survey[1] - (rows[4][1] + rows[4][3]), 24.0);
    // Context is one paragraph: both lines are in ctx-0, and no second block exists.
    assert!(rt.find("ctx-1").is_none());
    let context = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("ctx-0"))
        .and_then(|e| e.text);
    assert_eq!(
        context.as_deref(),
        Some(&*format!("{CONTEXT} Two questions stayed open."))
    );
    let elements = rt.elements();
    let by_key = |key: &str| {
        elements
            .iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing {key}"))
    };
    for (i, text_x) in [(0, 16.0), (1, 16.0), (2, 16.0), (3, 32.0), (4, 16.0)] {
        let (row, dot) = (row(i), by_key(&format!("meeting-bullet-pt-0-{i}")));
        let text = rect_of(&rt, &format!("meeting-point-text-pt-0-{i}"));
        assert_eq!((dot.rect[2], dot.rect[3]), (5.0, 5.0), "dot {i}");
        let dx = if i == 3 { 16.0 } else { 0.0 };
        assert_eq!(dot.rect[0] - row[0], 3.0 + dx, "dot x {i}");
        assert_eq!(text[0] - row[0], text_x, "text x {i}");
        assert_eq!(dot.fill.a == 0.0, i == 3, "only replies use rings: {i}");
        let center = if i == 3 { 13.5 } else { 14.5 };
        assert_eq!(dot.rect[1] + 2.5 - row[1], center, "dot y {i}");
    }
    let fill = |i: usize| by_key(&format!("meeting-bullet-pt-0-{i}")).fill;
    assert_eq!(fill(2), fill(4), "decision dots share one colour");
    let mark = crate::ui::page_palette(&rt.state, Env::default().system_dark).mark;
    for i in [0, 1, 2, 4] {
        assert_eq!(fill(i), mark, "root mark {i}");
    }
}

/// The summary indexes of the first topic's `count` rows, top to bottom.
fn shown_order(rt: &Runtime<State>, count: usize) -> Vec<usize> {
    let mut shown: Vec<(f32, usize)> = (0..count)
        .map(|i| (rect_of(rt, &format!("meeting-point-pt-0-{i}"))[1], i))
        .collect();
    shown.sort_by(|a, b| a.0.total_cmp(&b.0));
    shown.into_iter().map(|(_, i)| i).collect()
}

#[test]
fn meeting_replies_stay_under_the_row_they_answer() {
    if in_parent("meeting_replies_stay_under_the_row_they_answer") {
        return;
    }
    // Fact, decision and a chain of two replies, open point and its reply. Sorting decisions first
    // must move each reply with its row, not leave it behind among the facts.
    let rt = page_with(DEFAULT_SIZE, || {
        let folder = core::meetings_dir().join(MEETING);
        let summary = serde_json::json!({
            "title": "Beta launch plan",
            "topics": [{"title": "Launch", "points": [
                {"type": "fact", "text": "Copy is with Priya."},
                {"type": "decided", "text": POINT},
                {"type": "response", "text": "Priya will send it Thursday."},
                {"type": "response", "text": "Maya will check it first."},
                {"type": "open", "text": "Whether to ask for the work email later."},
                {"type": "response", "text": "Tom thinks it can wait."},
            ]}],
        });
        std::fs::write(folder.join("english-summary.json"), summary.to_string()).unwrap();
    });
    assert_eq!(shown_order(&rt, 6), [1, 2, 3, 0, 4, 5]);
}

#[test]
fn meeting_notes_lead_each_topic_with_its_decisions() {
    if in_parent("meeting_notes_lead_each_topic_with_its_decisions") {
        return;
    }
    let rt = page_with_every_kind();
    // Summary order is fact, open, decided, response, decided: shown as the two decisions
    // (summary rows 2 and 4) with the reply (3) kept under the first, then the fact (0), then
    // the open point (1).
    assert_eq!(shown_order(&rt, 5), [2, 3, 4, 0, 1]);
    let elements = rt.elements();
    let ink = |i: usize| {
        let key = format!("meeting-point-text-pt-0-{i}");
        elements
            .iter()
            .find(|e| e.key.as_deref() == Some(&key))
            .unwrap()
            .text_color
    };
    assert_eq!(ink(4), ink(2));
    assert_ne!(ink(2), ink(3));
    for point in [0, 1] {
        assert_eq!(ink(point), ink(3), "body ink for point {point}");
    }
    assert_eq!(
        ink(3),
        element(&rt, "ctx-0").text_color,
        "reply uses body ink"
    );
    // A topic with no decisions keeps the summary's order.
    assert!(rect_of(&rt, "meeting-point-pt-1-0")[1] > rect_of(&rt, "topic-2")[1]);
}

#[test]
fn meeting_source_time_works_by_keyboard_in_the_new_rows() {
    if in_parent("meeting_source_time_works_by_keyboard_in_the_new_rows") {
        return;
    }
    let mut rt = page_with_cited_point();
    // The hidden pill uses the 16 px META line plus 2 px padding on each side.
    // It sits 6 px in from the row's right edge and is reachable by Tab.
    let (row, pill) = (
        rect_of(&rt, "meeting-point-pt-0-0"),
        rect_of(&rt, "meeting-source-pt-0-0"),
    );
    assert_eq!(pill[3], 20.0);
    assert_eq!(row[0] + row[2] - (pill[0] + pill[2]), 6.0);
    rt.update(|_, tx| tx.focus("meeting-source-pt-0-0", true));
    rt.frame(0.2);
    rt.key(KeyEvent {
        key: Key::Text(" ".into()),
        mods: rune::Mods::default(),
    });
    rt.frame(0.2);
    assert!(rt.state.meeting_tab == meeting::Tab::Transcript);
    assert_eq!(rt.state.highlight, Some(1));
}

#[test]
fn meeting_model_hint_reveals_on_hover_and_keyboard_focus() {
    if in_parent("meeting_model_hint_reveals_on_hover_and_keyboard_focus") {
        return;
    }
    let mut rt = page();
    rt.update(|s, _| {
        scene_agents(s, ALL_AGENTS);
    });
    rt.frame(0.0);
    let hint = "ask-options";
    let expected_model = ask::picker_label(&rt.state);
    assert!(rt.find("help-hint-model-tip").is_none());
    assert!(rt.help_tooltip().is_none());
    let (x, y) = rt.find(hint).unwrap();
    rt.pointer_move(x, y);
    rt.frame(0.0);
    rt.frame(rt.help_delay + 0.1);
    assert!(
        rt.help_tooltip()
            .is_some_and(|(text, _)| text.contains(&expected_model)),
        "expected model tooltip on hover, got {:?}",
        rt.help_tooltip()
    );
    rt.pointer_leave();
    rt.frame(0.2);
    assert!(rt.help_tooltip().is_none());
}

#[test]
fn meeting_meta_facts_and_popover_work_by_keyboard() {
    if in_parent("meeting_meta_facts_and_popover_work_by_keyboard") {
        return;
    }
    assert!(page().find("meeting-facts").is_none());
    let start = 1_793_955_600_000_i64;
    let mut rt = page_with((390.0, 900.0), || {
        let folder = core::meetings_dir().join(MEETING);
        let state = core::state_dir();
        std::fs::create_dir_all(&state).unwrap();
        for (path, value) in [
            (
                folder.join("manifest.json"),
                serde_json::json!({"status":"complete","created_at_ms":start,"duration_ms":1320000}),
            ),
            (
                folder.join("english-summary.json"),
                serde_json::json!({"title":"Beta launch plan","context":[CONTEXT],"people":["Sam","Sam"," ","Ravi"," Ravi "],"made_by":{"language_passes":"english_only"}}),
            ),
            (
                folder.join("tasks.json"),
                serde_json::json!({"meeting_project":"Atlas 2"}),
            ),
            (
                state.join("config.json"),
                serde_json::json!({"version":1,"features":{"projects":true}}),
            ),
            (
                state.join("projects.json"),
                serde_json::json!({"projects":["Atlas 2"]}),
            ),
        ] {
            std::fs::write(path, value.to_string()).unwrap();
        }
    });
    let project = format!("meeting-project-{MEETING}");
    let more = format!("more-meeting-{MEETING}-button");
    let date = chrono::DateTime::from_timestamp_millis(start)
        .unwrap()
        .with_timezone(&chrono::Local);
    let facts = format!("Date: {}", date.format("%a %-d %b, %H:%M"));
    rt.update(|s, tx| {
        while s.areas.refresh_pending {
            let event = s.events_rx.recv().expect("area worker finished");
            s.apply_event(event);
        }
        tx.focus(more.as_str(), true);
    });
    rt.frame(0.0);
    let press = |rt: &mut Runtime<State>, key, shift| {
        rt.key(KeyEvent {
            key,
            mods: rune::Mods {
                shift,
                ..Default::default()
            },
        });
        rt.frame(0.2);
    };
    let row_path = element(&rt, "meeting-facts-row").path;
    assert!(
        rt.elements()
            .iter()
            .filter(|e| e.path.starts_with(&format!("{row_path}/")))
            .all(|e| !e.key.as_deref().unwrap_or("").starts_with("help-hint")),
        "the facts row has no help hints"
    );
    assert!(rt.find("meeting-people").is_none());
    let people_toggle = element(&rt, "meeting-people-toggle");
    assert!(people_toggle.focusable);
    assert_eq!(people_toggle.label.as_deref(), Some("People"));
    assert_eq!(people_toggle.expanded, Some(false));
    let people_text: Vec<_> = rt
        .elements()
        .into_iter()
        .filter(|e| e.path.starts_with(&format!("{}/", people_toggle.path)))
        .filter_map(|e| e.text)
        .collect();
    assert_eq!(people_text, ["People", "2"]);
    assert!(rt.find("meeting-english-only").is_some());
    press(&mut rt, Key::Tab, false);
    assert!(element(&rt, "meeting-facts").focused);
    press(&mut rt, Key::Tab, true);
    for (index, (key, name, height)) in [
        (more.as_str(), "More actions", 28.0),
        ("meeting-facts", facts.as_str(), 20.0),
        (&project, "Suggested project: Atlas 2. Change it", 20.0),
        ("segment0", "Summary", 22.0),
        ("meeting-status", "Transcript status: English only", 0.0),
    ]
    .into_iter()
    .enumerate()
    {
        if index > 0 {
            press(&mut rt, Key::Tab, false);
        }
        let item = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing {key}"));
        assert!(item.focusable && item.focused, "{key}");
        assert!(item.focus_visible, "{key}");
        assert_eq!(item.label.as_deref(), Some(name), "{key}");
        if height > 0.0 {
            assert_eq!(item.rect[3], height, "{key}");
        }
        assert!(
            item.rect[0] >= 0.0 && item.rect[0] + item.rect[2] <= 390.0,
            "{key}"
        );
    }
    press(&mut rt, Key::Text(" ".into()), false);
    assert!(element(&rt, "meeting-status-settings").focused);
    press(&mut rt, Key::Escape, false);
    assert!(element(&rt, "meeting-status").focused);
}

/// Three tasks and two open questions: one task with a detail, one with a guessed date and one
/// with neither owner nor date; one question waits on someone.
fn page_with_tasks(size: (f32, f32)) -> Runtime<State> {
    tasks_page(size, false)
}

/// `page_with_tasks`, optionally with a context line and a topic above the tasks.
fn tasks_page(size: (f32, f32), notes: bool) -> Runtime<State> {
    tasks_page_with_mine(size, notes, false)
}

/// `tasks_page` with all three tasks marked as belonging to the user.
fn tasks_page_for_user(size: (f32, f32), notes: bool) -> Runtime<State> {
    tasks_page_with_mine(size, notes, true)
}

fn tasks_page_with_mine(size: (f32, f32), notes: bool, mine: bool) -> Runtime<State> {
    let mut rt = page_with(size, || {
        let folder = core::meetings_dir().join(MEETING);
        let mut summary = serde_json::json!({
            "title": "Beta launch plan",
            "todo": [
                {"task": "Send the survey results to the team", "title": "Send the survey results",
                 "description": "Send the survey results to the team",
                 "owner": "Maya", "due": "2026-11-26"},
                {"task": "Share the pricing page copy", "title": "Share the pricing page copy",
                 "owner": "Priya", "due": "2026-12-01", "due_default": true},
                {"task": "Book five customer tests", "title": "Book five customer tests"},
            ],
            "to_settle": [
                {"question": "Should the work email move to the end of sign-up?", "waits_on": "Priya"},
                {"question": "Who owns the survey follow-up?"},
            ],
        });
        if notes {
            summary["context"] = serde_json::json!([CONTEXT]);
            summary["topics"] = serde_json::json!([{"title": "Launch", "points": [
                {"type": "decided", "text": POINT},
                {"type": "fact", "text": "Copy is with Priya."}]}]);
        }
        std::fs::write(folder.join("english-summary.json"), summary.to_string()).unwrap();
        if mine {
            let tags = serde_json::json!({
                "tasks": [
                    {"i": 0, "mine": true},
                    {"i": 1, "mine": true},
                    {"i": 2, "mine": true},
                ]
            });
            std::fs::write(folder.join("tasks.json"), tags.to_string()).unwrap();
        }
        let state = core::state_dir();
        std::fs::create_dir_all(&state).unwrap();
        let config = serde_json::json!({"version":1,"features":{"tasks":true}});
        std::fs::write(state.join("config.json"), config.to_string()).unwrap();
    });
    // The tasks come from the area worker's snapshot.
    rt.update(|s, _| {
        s.meeting_ui.side_panel_open = true;
        s.refresh_areas();
        while s.areas.refresh_pending {
            let event = s.events_rx.recv().expect("area worker finished");
            s.apply_event(event);
        }
    });
    rt.settle_all();
    rt.frame(0.0);
    rt
}

fn element<S: 'static>(rt: &Runtime<S>, key: &str) -> rune::ElementInfo {
    let elements = rt.elements();
    elements
        .iter()
        .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
        .or_else(|| elements.iter().find(|e| e.key.as_deref() == Some(key)))
        .cloned()
        .unwrap_or_else(|| panic!("missing {key}"))
}

fn rail_checkbox(rt: &Runtime<State>, index: usize) -> rune::ElementInfo {
    let path = element(rt, &format!("meeting-task-{index}")).path + "/";
    rt.elements()
        .into_iter()
        .find(|e| e.path.starts_with(&path) && e.role == "checkbox")
        .unwrap()
}

#[test]
fn meeting_tasks_cards_keep_every_fact() {
    if in_parent("meeting_tasks_cards_keep_every_fact") {
        return;
    }
    let mut rt = page_with_tasks(DEFAULT_SIZE);
    rt.update(|s, _| s.tasks.today = chrono::NaiveDate::from_ymd_opt(2026, 11, 27).unwrap());
    rt.settle_all();
    rt.frame(0.0);
    let p = theme::palette(true);
    assert!(rt.find("meeting-questions-card").is_none());
    assert!(rt.find("meeting-tasks-card").is_none());
    assert!(rt.find("meeting-rail-caption").is_none());
    for key in [
        "help-hint-tasks",
        "help-hint-questions",
        "meeting-late-count",
    ] {
        assert!(rt.find(key).is_none(), "{key}");
    }
    let everyone = element(&rt, "meeting-everyone-toggle");
    assert_eq!(everyone.expanded, Some(false));
    tap(&mut rt, "meeting-everyone-toggle");
    assert_eq!(element(&rt, "meeting-everyone-toggle").expanded, Some(true));
    for i in 0..3 {
        let item = element(&rt, &format!("meeting-task-{i}"));
        assert_eq!(item.rect[2], 288.0, "row width {i}");
        assert_eq!(item.rect[3], 32.0, "row height {i}");
        assert_eq!(item.radius, 8.0, "row radius {i}");
        let tick = rail_checkbox(&rt, i).rect;
        let path = item.path + "/";
        let title = rt
            .elements()
            .into_iter()
            .find(|e| e.path.starts_with(&path) && e.key.as_deref() == Some("title"))
            .unwrap()
            .rect;
        assert!(
            tick[0] + tick[2] <= title[0],
            "tick {i} stops before the title"
        );
    }
    let warn = p.warn.premul_srgb(1.0);
    let has_warn = |rt: &Runtime<State>, i: usize| {
        let r = element(rt, &format!("meeting-task-{i}")).rect;
        rt.instances.iter().any(|inst| {
            let [x, y, _, _] = inst.rect;
            x >= r[0] && x < r[0] + r[2] && y >= r[1] && y < r[1] + r[3] && inst.fill == warn
        })
    };
    assert!(has_warn(&rt, 0), "late row has no warning text");
    assert!(!has_warn(&rt, 1), "on-time row uses warning text");
    assert!(!has_warn(&rt, 2), "unowned row uses warning text");
    let elements = rt.elements();
    let texts: Vec<_> = elements.iter().filter_map(|e| e.text.as_deref()).collect();
    for want in [
        "Send the survey results",
        "Maya, late",
        "Share the pricing page copy",
        "Priya",
        "Book five customer tests",
        "Should the work email move to the end of sign-up?",
        "Who owns the survey follow-up?",
    ] {
        assert!(texts.contains(&want), "missing {want}");
    }
    assert!(rt.find("sec-open-questions").is_some());
    assert!(!texts.contains(&"Send the survey results to the team"));
    assert!(!texts.iter().any(|text| text.contains("No date")));
    rt.update(|s, _| s.tasks.today = chrono::NaiveDate::from_ymd_opt(2026, 11, 26).unwrap());
    rt.settle_all();
    rt.frame(0.0);
    assert!(!has_warn(&rt, 0), "due today row uses warning text");
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("Maya"))
    );
    assert!(
        !rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("Maya, late"))
    );
    assert!(rt.find("meeting-late-count").is_none());
}

#[test]
fn your_task_rows_keep_every_fact() {
    if in_parent("your_task_rows_keep_every_fact") {
        return;
    }
    let mut rt = tasks_page_for_user(DEFAULT_SIZE, false);
    rt.update(|s, _| s.tasks.today = chrono::NaiveDate::from_ymd_opt(2026, 11, 27).unwrap());
    rt.settle_all();
    rt.frame(0.0);
    let p = theme::palette(true);
    let card = element(&rt, "meeting-tasks-card");
    assert_eq!(card.radius, 0.0);
    assert_eq!(card.fill, rune::Color::TRANSPARENT);
    assert!(
        rt.presented_pose("meeting-tasks-card")
            .unwrap()
            .shadows()
            .is_empty()
    );
    let row = |i: usize| element(&rt, &format!("meeting-task-{i}")).rect;
    for i in 0..3 {
        let tick = rail_checkbox(&rt, i).rect;
        let path = element(&rt, &format!("meeting-task-{i}")).path + "/";
        let title = rt
            .elements()
            .into_iter()
            .find(|e| e.path.starts_with(&path) && e.key.as_deref() == Some("title"))
            .unwrap()
            .rect;
        assert_eq!((tick[2], tick[3]), (24.0, 32.0), "check target {i}");
        assert_eq!(tick[0] - row(i)[0], 0.0, "tick {i}");
        assert_eq!(
            (title[0] - row(i)[0], title[1] - row(i)[1]),
            (24.0, 0.0),
            "title {i}"
        );
        assert_eq!(row(i)[2], 288.0, "row width {i}");
    }
    let warn = p.warn.premul_srgb(1.0);
    let has_warn = |i: usize| {
        let r = row(i);
        rt.instances.iter().any(|inst| {
            let [x, y, _, _] = inst.rect;
            x >= r[0] && x < r[0] + r[2] && y >= r[1] && y < r[1] + r[3] && inst.fill == warn
        })
    };
    assert!(has_warn(0), "late row has no warning text");
    assert!(!has_warn(1), "on-time row uses warning text");
    let label = element(&rt, "meeting-task-count").rect;
    assert_eq!(label[3], 20.0);
    assert_eq!(row(0)[1] - (label[1] + label[3]), 4.0);
    let shows = |rt: &Runtime<State>, want: &str| {
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some(want))
    };
    for want in ["You \u{b7} 1 day late", "You \u{b7} 1 Dec \u{b7} guessed"] {
        assert!(shows(&rt, want), "missing {want}");
    }
    rt.update(|s, _| s.tasks.today = chrono::NaiveDate::from_ymd_opt(2026, 11, 26).unwrap());
    rt.settle_all();
    rt.frame(0.0);
    assert!(shows(&rt, "You \u{b7} Today"));
}

#[test]
fn meeting_tasks_column_fits_a_narrow_window() {
    if in_parent("meeting_tasks_column_fits_a_narrow_window") {
        return;
    }
    let rt = tasks_page_for_user((390.0, 900.0), false);
    for i in 0..3 {
        let row = element(&rt, &format!("meeting-task-{i}")).rect;
        // meeting-ph-rail: task rows fill the column between the phone gutters.
        assert_eq!((row[0], row[2]), (16.0, 358.0), "row {i}: {row:?}");
        let tick = rail_checkbox(&rt, i).rect;
        assert_eq!(
            (tick[0], tick[2], tick[3]),
            (row[0], 24.0, 32.0),
            "tick {i}"
        );
    }
}

fn wait_for_tick(rt: &mut Runtime<State>, index: usize, done: bool) {
    rt.update(|s, _| {
        let deadline = Instant::now() + Duration::from_secs(2);
        while !s
            .tasks
            .all
            .iter()
            .any(|t| t.index == index && t.done == done)
        {
            let event = s
                .events_rx
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("tick saved");
            s.apply_event(event);
        }
    });
    rt.frame(0.2);
}

#[test]
fn meeting_task_rows_work_by_keyboard_and_checking_one_saves() {
    if in_parent("meeting_task_rows_work_by_keyboard_and_checking_one_saves") {
        return;
    }
    let press = |rt: &mut Runtime<State>, key| {
        rt.key(KeyEvent {
            key,
            mods: rune::Mods::default(),
        });
        rt.frame(0.2);
    };
    let mut rt = tasks_page_for_user(DEFAULT_SIZE, false);
    rt.update(|_, tx| tx.focus("meeting-task-0", true));
    rt.frame(0.0);
    let tick = rail_checkbox(&rt, 0);
    assert!(!tick.focusable && !tick.focused);
    assert_eq!(tick.role, "checkbox");
    assert_eq!(
        tick.label.as_deref(),
        Some("Mark Send the survey results done")
    );
    let open = element(&rt, "meeting-task-0");
    assert!(open.focusable && open.focused && open.focus_visible);
    assert_eq!(open.role, "button");
    press(&mut rt, Key::Tab);
    assert!(element(&rt, "meeting-task-1").focused);
    press(&mut rt, Key::Up);
    assert!(element(&rt, "meeting-task-0").focus_visible);
    // Space saves the tick and leaves the row in place for this visit.
    press(&mut rt, Key::Text(" ".into()));
    wait_for_tick(&mut rt, 0, true);
    assert_eq!(element(&rt, "meeting-task-0").rect, open.rect);
    assert_eq!(
        rail_checkbox(&rt, 0).label.as_deref(),
        Some("Mark Send the survey results open")
    );
    rt.update(|s, tx| {
        s.go_home();
        s.select(MEETING, tx);
    });
    rt.frame(0.2);
    assert!(rt.find("meeting-task-0").is_none());
    rt.update(|_, tx| tx.focus("meeting-done", true));
    rt.frame(0.0);
    press(&mut rt, Key::Enter);
    let [x, y, w, h] = rail_checkbox(&rt, 0).rect;
    rt.pointer_move(x + w / 2.0, y + h / 2.0);
    rt.pointer_down(x + w / 2.0, y + h / 2.0);
    rt.pointer_up(x + w / 2.0, y + h / 2.0);
    rt.frame(0.2);
    wait_for_tick(&mut rt, 0, false);
    assert_eq!(
        rail_checkbox(&rt, 0).label.as_deref(),
        Some("Mark Send the survey results done")
    );
    rt.update(|_, tx| tx.focus("meeting-task-0", true));
    rt.frame(0.0);
    press(&mut rt, Key::Enter);
    assert_eq!(rt.state.view, super::tasks::View::Tasks);
    assert_eq!(
        rt.state.tasks.panel,
        Some(super::tasks::Panel::Task((MEETING.into(), 0)))
    );
}

#[test]
fn meeting_tasks_group_everyone_else_when_not_mine() {
    if in_parent("meeting_tasks_group_everyone_else_when_not_mine") {
        return;
    }
    let mut rt = page_with_tasks(DEFAULT_SIZE);
    let inside = |rt: &Runtime<State>, key: &str| -> Vec<String> {
        let root = element(rt, key).path;
        rt.elements()
            .into_iter()
            .filter(|e| e.path.starts_with(&format!("{root}/")))
            .filter_map(|e| e.text)
            .collect()
    };
    assert!(rt.find("meeting-tasks-card").is_none());
    assert!(rt.find("meeting-ours-task-count").is_none());
    assert!(rt.find("meeting-external-task-count").is_none());
    let everyone = element(&rt, "meeting-everyone-toggle");
    assert_eq!(everyone.label.as_deref(), Some("Everyone else"));
    assert_eq!(everyone.expanded, Some(false));
    assert_eq!(
        inside(&rt, "meeting-everyone-toggle"),
        ["Everyone else", "3"]
    );
    tap(&mut rt, "meeting-everyone-toggle");
    assert_eq!(element(&rt, "meeting-everyone-toggle").expanded, Some(true));
    for i in 0..3 {
        element(&rt, &format!("meeting-task-{i}"));
    }
}

#[test]
fn an_answer_names_the_helper_and_model_that_wrote_it_and_old_ones_still_load() {
    if in_parent("an_answer_names_the_helper_and_model_that_wrote_it_and_old_ones_still_load") {
        return;
    }
    let mut rt = page();
    let said = |runner: Option<&str>, model: Option<&str>, fallback: bool| Message {
        role: "assistant".into(),
        text: "Done.".into(),
        runner: runner.map(str::to_owned),
        model: model.map(str::to_owned),
        fallback,
        ..Default::default()
    };
    // Asked for a model, the helper reported none: the label must not claim the request.
    let requested_only = Message {
        requested_model: Some("gpt-6.1-sol".into()),
        ..said(Some("Codex"), None, false)
    };
    let old: Message =
        serde_json::from_str(r#"{"role":"assistant","text":"Older answer."}"#).unwrap();
    assert!(old.runner.is_none() && old.model.is_none() && !old.fallback);
    assert!(!serde_json::to_string(&old).unwrap().contains("runner"));
    let messages = vec![
        old,
        said(Some("Codex"), Some("gpt-6.1-sol"), false),
        said(Some("OpenCode"), None, false),
        said(Some("Claude Sonnet"), None, true),
        requested_only,
    ];
    rt.update(|s, _| s.saved.messages = messages);
    rt.settle_all();
    rt.frame(0.0);
    let label = |i: usize| ask::answer_label(&rt.state, &rt.state.saved.messages[i]);
    assert_eq!(label(0), None);
    assert!(label(1).unwrap().starts_with("Codex"), "{:?}", label(1));
    assert_eq!(label(2).as_deref(), Some("OpenCode"));
    assert_eq!(label(3).as_deref(), Some("Claude Code \u{b7} fallback"));
    assert_eq!(label(4).as_deref(), Some("Codex"));
    assert!(rt.find("answer-model-0").is_none());
    for i in 1..5 {
        assert!(
            rt.find(&format!("answer-model-{i}")).is_some(),
            "answer {i}"
        );
    }
}

#[test]
fn a_fallback_answer_is_saved_with_the_helper_that_wrote_it() {
    if in_parent("a_fallback_answer_is_saved_with_the_helper_that_wrote_it") {
        return;
    }
    let mut rt = page();
    let s = &mut rt.state;
    let mut run = AskRun::stand_in("Codex", &[], 0);
    run.model = Some("gpt-6.1-sol".into());
    run.requested_model = Some("gpt-6.1-sol".into());
    run.fallback_model = Some("claude-sonnet-5-5".into());
    s.asks.insert(MEETING.into(), run);
    let progress = |s: &mut State, event| {
        s.apply_event(Event::Progress {
            id: MEETING.into(),
            generation: 0,
            event,
        })
    };
    progress(
        s,
        AskProgress::Model {
            model: "gpt-6.1-sol-reported".into(),
        },
    );
    assert_eq!(
        s.asks[MEETING].reported_model.as_deref(),
        Some("gpt-6.1-sol-reported")
    );
    progress(
        s,
        AskProgress::Fallback {
            runner: "Claude Sonnet".into(),
        },
    );
    // The first helper's report does not carry over, and the request is now the fallback's.
    assert_eq!(s.asks[MEETING].reported_model, None);
    assert_eq!(
        s.asks[MEETING].requested_model.as_deref(),
        Some("claude-sonnet-5-5")
    );
    progress(
        s,
        AskProgress::Model {
            model: "claude-sonnet-5-5-20261101".into(),
        },
    );
    let mut run = s.asks.remove(MEETING).unwrap();
    let (tx, rx) = mpsc::channel();
    tx.send(Ok("Here is the answer.".to_string())).unwrap();
    run.rx = rx;
    s.finish_ask(MEETING, run, None);
    let saved = s.saved.messages.last().unwrap();
    assert_eq!(saved.runner.as_deref(), Some("Claude Sonnet"));
    assert_eq!(saved.model.as_deref(), Some("claude-sonnet-5-5-20261101"));
    assert_eq!(saved.requested_model.as_deref(), Some("claude-sonnet-5-5"));
    assert!(saved.fallback);
}

#[test]
fn a_connected_endpoint_answer_names_the_model_it_reported_or_says_it_did_not() {
    if in_parent("a_connected_endpoint_answer_names_the_model_it_reported_or_says_it_did_not") {
        return;
    }
    let mut rt = page();
    let s = &mut rt.state;
    for (reported, want) in [
        (
            Some("served-model-1"),
            "Chat completions \u{b7} served-model-1",
        ),
        (None, "Chat completions"),
    ] {
        let mut run = AskRun::stand_in(core::provider::NAME, &[], 0);
        run.requested_model = Some("asked-model".into());
        s.asks.insert(MEETING.into(), run);
        if let Some(model) = reported {
            s.apply_event(Event::Progress {
                id: MEETING.into(),
                generation: 0,
                event: AskProgress::Model {
                    model: model.into(),
                },
            });
        }
        let mut run = s.asks.remove(MEETING).unwrap();
        let (tx, rx) = mpsc::channel();
        tx.send(Ok("An answer.".to_string())).unwrap();
        run.rx = rx;
        s.finish_ask(MEETING, run, None);
        let saved = s.saved.messages.last().unwrap();
        assert_eq!(saved.runner.as_deref(), Some(core::provider::NAME));
        assert_eq!(saved.requested_model.as_deref(), Some("asked-model"));
        assert_eq!(saved.model.as_deref(), reported);
        assert_eq!(ask::answer_label(s, saved).as_deref(), Some(want));
    }
}

#[test]
fn a_connected_local_answer_persists_endpoint_locality_in_the_legacy_store() {
    if in_parent("a_connected_local_answer_persists_endpoint_locality_in_the_legacy_store") {
        return;
    }
    let mut rt = page();
    rt.update(|s, _| {
        let mut local = core::provider::Settings::local();
        local.enabled = true;
        local.base_url = "http://127.0.0.1:1/v1".into();
        s.ask_settings.connection.settings = local.clone();
        let mut saved = local;
        saved.model = "not-the-selected-model".into();
        let settings_dir = s.store.root.join("local").join("cloud-ask");
        std::fs::create_dir_all(&settings_dir).unwrap();
        std::fs::write(
            settings_dir.join("settings.json"),
            serde_json::to_vec(&saved).unwrap(),
        )
        .unwrap();

        s.send("What did we decide?");
        let mut run = s.asks.remove(MEETING).unwrap();
        run.cancel.stop();
        let (tx, rx) = mpsc::channel();
        tx.send(Ok("local answer".to_string())).unwrap();
        run.rx = rx;
        s.finish_ask(MEETING, run, None);
    });
    let answer = rt.state.saved.messages.last().unwrap();
    assert_eq!(answer.text, "local answer");
    assert_eq!(
        serde_json::to_value(answer).unwrap()["endpoint_local"],
        serde_json::json!(true)
    );
}

const STOP_QUESTION: &str = "When does the beta ship?";
const PARTIAL_ANSWER: &str = "The beta ships on Friday.";

fn start_stop_fixture(rt: &mut Runtime<State>) {
    rt.update(|s, _| {
        scene_agents(s, ALL_AGENTS);
        let (saved, message_id) = s
            .store
            .append_message_identified(
                MEETING,
                Message {
                    role: "user".into(),
                    text: STOP_QUESTION.into(),
                    ..Default::default()
                },
            )
            .unwrap();
        s.saved = saved;
        s.question = TextEdit::default();
        s.ask_open = true;
        let mut run = AskRun::stand_in("Codex", &[], 0);
        run.submitted_message_id = Some(message_id);
        run.requested_model = Some("requested-model".into());
        s.asks.insert(MEETING.into(), run);
    });
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
}

fn ask_fixture_progress(rt: &mut Runtime<State>, event: AskProgress) {
    rt.update(|s, _| {
        s.apply_event(Event::Progress {
            id: MEETING.into(),
            generation: 0,
            event,
        });
    });
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
}

fn worker_reports_stop(rt: &mut Runtime<State>) {
    ask_fixture_progress(
        rt,
        AskProgress::Failed {
            message: core::ask::STOPPED.into(),
        },
    );
}

fn assert_no_ask_alert(rt: &Runtime<State>) {
    assert!(!rt.state.ask_errors.contains_key(MEETING));
    assert!(!rt.elements().iter().any(|e| {
        e.role == "alert"
            && (e.key.as_deref() == Some("ask-answer-error")
                || e.text
                    .as_deref()
                    .is_some_and(|text| text.starts_with("Could not answer.")))
    }));
}

fn stopped_label_count(rt: &Runtime<State>) -> usize {
    rt.elements()
        .iter()
        .filter(|e| e.text.as_deref() == Some("Stopped"))
        .count()
}

#[test]
fn stop_keeps_the_streamed_answer_and_marks_it_in_the_thread() {
    if in_parent("stop_keeps_the_streamed_answer_and_marks_it_in_the_thread") {
        return;
    }
    let mut rt = page();
    start_stop_fixture(&mut rt);
    ask_fixture_progress(
        &mut rt,
        AskProgress::Model {
            model: "reported-model".into(),
        },
    );
    ask_fixture_progress(
        &mut rt,
        AskProgress::Text {
            text: PARTIAL_ANSWER.into(),
        },
    );
    let streaming_path = element(&rt, "msg-1").path;
    assert_eq!(stopped_label_count(&rt), 0);
    tap(&mut rt, "ask-stop");
    assert!(rt.state.asks[MEETING].cancel.stopped());
    worker_reports_stop(&mut rt);

    let saved = rt.state.store.load(MEETING).unwrap();
    let [question, answer] = saved.messages.as_slice() else {
        panic!("expected the question and one partial answer, got {saved:?}");
    };
    assert_eq!(
        (question.role.as_str(), question.text.as_str()),
        ("user", STOP_QUESTION)
    );
    assert_eq!(
        (answer.role.as_str(), answer.text.as_str()),
        ("assistant", PARTIAL_ANSWER)
    );
    assert!(answer.stopped);
    assert_eq!(answer.runner.as_deref(), Some("Codex"));
    assert_eq!(answer.model.as_deref(), Some("reported-model"));
    assert_eq!(answer.requested_model.as_deref(), Some("requested-model"));
    assert_eq!(serde_json::to_value(answer).unwrap()["stopped"], true);
    assert!(rt.state.question.text.is_empty());
    assert_no_ask_alert(&rt);
    assert_eq!(element(&rt, "msg-1").path, streaming_path);
    assert_eq!(stopped_label_count(&rt), 1);
    let answer_path = element(&rt, "msg-1").path + "/";
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.path.starts_with(&answer_path) && e.text.as_deref() == Some("Stopped"))
    );
}

#[cfg(debug_assertions)]
#[test]
fn ask_retry_submits_the_failed_question_once() {
    if in_parent("ask_retry_submits_the_failed_question_once") {
        return;
    }
    *core::ask_session::STAND_IN.lock().unwrap() = Some(fake_helper);
    GATE.store(true, SeqCst);
    for (draft, all) in [("", false), ("A newer draft", false), ("", true)] {
        let mut rt = page();
        rt.update(|s, _| s.clear_thread());
        start_stop_fixture(&mut rt);
        let recording = all || !draft.is_empty();
        let original = rt.state.saved.messages[0].clone();
        rt.update(|s, _| {
            s.hex.status = recording.then(|| Ok(hex_engine_recording()));
            s.asks.get_mut(MEETING).unwrap().meeting_request = recording;
            s.question = TextEdit::new(draft);
            s.set_ask_scope(all);
        });
        let message = "The answer failed.".into();
        ask_fixture_progress(&mut rt, AskProgress::Failed { message });
        let failed = rt.state.store.load(MEETING).unwrap().messages;
        assert_eq!(failed.len(), usize::from(recording));
        assert_eq!(failed.first(), recording.then_some(&original));
        let visible_draft = if recording { draft } else { STOP_QUESTION };
        assert_eq!(rt.state.question.text, visible_draft);
        let expected_scope = if all { core::ALL_KEY } else { MEETING };
        assert_eq!(rt.state.ask_key(), expected_scope);
        assert_eq!(rt.find("ask-retry").is_some(), !all);
        if !draft.is_empty() {
            assert!(!element(&rt, "ask-retry").focusable);
        }
        rt.update(|s, _| {
            s.set_ask_scope(false);
            if recording {
                s.question = TextEdit::default();
            }
        });
        rt.settle_all();
        rt.frame(0.0);
        tap(&mut rt, "ask-retry");
        assert!(rt.state.asks.contains_key(MEETING));
        assert_eq!(rt.state.saved.messages.len(), 1);
        assert_eq!(rt.state.saved.messages[0].text, STOP_QUESTION);
        if recording {
            assert_eq!(rt.state.asks[MEETING].submitted_message_id, original.id);
        }
        finish_answer(&mut rt);
        rt.settle_all();
        rt.frame(0.0);
        assert_no_ask_alert(&rt);
    }
}

#[test]
fn stop_without_answer_text_returns_the_question_to_the_box() {
    if in_parent("stop_without_answer_text_returns_the_question_to_the_box") {
        return;
    }
    let mut rt = page();
    for text in [None, Some(" \n\t ")] {
        start_stop_fixture(&mut rt);
        if let Some(text) = text {
            let text = text.into();
            ask_fixture_progress(&mut rt, AskProgress::Text { text });
        }
        tap(&mut rt, "ask-stop");
        assert!(rt.state.asks[MEETING].cancel.stopped());
        worker_reports_stop(&mut rt);

        assert!(rt.state.store.load(MEETING).unwrap().messages.is_empty());
        assert_eq!(rt.state.question.text, STOP_QUESTION);
        assert_no_ask_alert(&rt);
        assert!(rt.find("ask-thread").is_none());
        assert_eq!(stopped_label_count(&rt), 0);
    }
}

#[test]
fn old_and_completed_answers_show_no_stop_label() {
    if in_parent("old_and_completed_answers_show_no_stop_label") {
        return;
    }
    let mut rt = page_with(DEFAULT_SIZE, || {
        let root = core::state_dir();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join(format!("{MEETING}.json")),
            r#"{"messages":[{"role":"assistant","text":"An older answer."}]}"#,
        )
        .unwrap();
    });
    let old = &rt.state.saved.messages[0];
    assert_eq!(old.text, "An older answer.");
    assert!(!old.stopped);
    assert!(rt.find("msg-0").is_some());
    assert_eq!(stopped_label_count(&rt), 0);

    start_stop_fixture(&mut rt);
    let (tx, rx) = mpsc::channel();
    tx.send(Ok("A finished answer.".into())).unwrap();
    rt.state.asks.get_mut(MEETING).unwrap().rx = rx;
    ask_fixture_progress(&mut rt, AskProgress::Finished);

    let saved = rt.state.store.load(MEETING).unwrap();
    let answer = saved.messages.last().unwrap();
    assert_eq!(answer.text, "A finished answer.");
    assert!(!answer.stopped);
    assert!(
        serde_json::to_value(answer)
            .unwrap()
            .get("stopped")
            .is_none()
    );
    assert!(rt.find("msg-2").is_some());
    assert_eq!(stopped_label_count(&rt), 0);
}

#[test]
fn deletion_discards_streamed_text_even_after_the_user_pressed_stop() {
    if in_parent("deletion_discards_streamed_text_even_after_the_user_pressed_stop") {
        return;
    }
    use sidenote::core::meeting_delete::{Eligibility, Storage, read_visibility};

    let mut rt = page_with(DEFAULT_SIZE, || {
        let manifest = core::meetings_dir().join(MEETING).join("manifest.json");
        std::fs::write(manifest, br#"{"status":"complete"}"#).unwrap();
    });
    start_stop_fixture(&mut rt);
    let run = rt.state.asks.get_mut(MEETING).unwrap();
    run.live = true;
    run.visibility = *read_visibility();
    ask_fixture_progress(
        &mut rt,
        AskProgress::Text {
            text: PARTIAL_ANSWER.into(),
        },
    );
    tap(&mut rt, "ask-stop");
    assert!(rt.state.asks[MEETING].cancel.stopped());
    Storage::new(&core::meetings_dir(), &rt.state.store.root)
        .unwrap()
        .delete(
            MEETING,
            "Synthetic".into(),
            1,
            |_| Ok(Eligibility::Ready),
            |_| Ok(()),
        )
        .unwrap();
    worker_reports_stop(&mut rt);

    assert!(!rt.state.asks.contains_key(MEETING));
    assert!(rt.state.store.load(MEETING).unwrap().messages.is_empty());
    assert_eq!(stopped_label_count(&rt), 0);
}

#[test]
fn cloud_recovery_discards_streamed_text_and_keeps_the_retry_question() {
    if in_parent("cloud_recovery_discards_streamed_text_and_keeps_the_retry_question") {
        return;
    }
    let mut rt = page();
    start_stop_fixture(&mut rt);
    rt.state.asks.get_mut(MEETING).unwrap().runner = core::provider::NAME.into();
    ask_fixture_progress(
        &mut rt,
        AskProgress::Text {
            text: PARTIAL_ANSWER.into(),
        },
    );
    rt.update(|s, _| s.connection_recovery(2));

    assert!(!rt.state.asks.contains_key(MEETING));
    assert!(rt.state.store.load(MEETING).unwrap().messages.is_empty());
    assert!(rt.state.question.text.is_empty());
    assert_no_ask_alert(&rt);

    rt.update(|s, tx| s.select(MEETING, tx));
    assert_eq!(rt.state.question.text, STOP_QUESTION);
    assert_no_ask_alert(&rt);
}

/// At 390 wide the Ask panel keeps the page's 16 point gutter, Hide and Clear keep their own
/// room inside it, the caption shrinks to what is left, and the page fades into the bar rather
/// than being cut off at its edge.
#[test]
fn at_390_wide_the_ask_header_keeps_clear_off_the_edge_and_the_page_fades_out() {
    if in_parent("at_390_wide_the_ask_header_keeps_clear_off_the_edge_and_the_page_fades_out") {
        return;
    }
    let mut rt = page_at((390.0, 844.0));
    let said = |role: &str, text: &str| Message {
        role: role.into(),
        text: text.into(),
        ..Default::default()
    };
    rt.update(|s, _| {
        s.saved.messages = vec![
            said("user", "What did we decide about the launch date?"),
            said("assistant", "The beta ships on Friday."),
            said("user", "And who owns the follow up?"),
            said("assistant", "Maya will send the draft."),
        ]
    });
    // The panel rises in on its first frame; let that finish so the rects are the resting ones.
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    let rect =
        |rt: &Runtime<State>, key: &str| rt.presented(key).unwrap_or_else(|| panic!("{key}")).0;
    let (overlay, thread) = (rect(&rt, "ask-overlay"), rect(&rt, "ask-thread"));
    assert_eq!(
        (
            thread[0] - overlay[0],
            overlay[0] + overlay[2] - (thread[0] + thread[2])
        ),
        (16.0, 16.0),
        "the panel keeps the 16 px gutter on both sides"
    );
    let (caption, hide, clear) = (
        rect(&rt, "ask-caption"),
        rect(&rt, "ask-toggle"),
        rect(&rt, "ask-clear"),
    );
    let panel_right = thread[0] + thread[2];
    assert!(
        clear[0] + clear[2] <= panel_right - 4.0,
        "Clear touches the edge"
    );
    assert!(
        caption[0] + caption[2] <= hide[0] && hide[0] + hide[2] <= clear[0],
        "the caption runs under Hide or Clear"
    );
    let scroll = rect(&rt, "meeting-scroll");
    assert_eq!(scroll[1] + scroll[3], overlay[1] + overlay[3]);
    assert!(rt.find("meeting-scroll-fade").is_none());
}

#[test]
fn the_model_picker_shows_on_a_meeting_the_live_screen_and_a_new_chat() {
    if in_parent("the_model_picker_shows_on_a_meeting_the_live_screen_and_a_new_chat") {
        return;
    }
    let detect = hex::SKIP_INSTALL_DETECT.replace(true);
    let mut rt = page_with(DEFAULT_SIZE, || {
        let mut runner = core::list_runners()
            .unwrap()
            .into_iter()
            .find(|runner| runner.name == "Codex")
            .unwrap();
        let executable = core::state_dir().join(if cfg!(windows) { "codex.exe" } else { "codex" });
        std::fs::hard_link(std::env::current_exe().unwrap(), &executable).unwrap();
        runner.program = executable.to_str().unwrap().into();
        std::fs::write(
            core::state_dir().join("runners.json"),
            serde_json::to_vec(&[runner]).unwrap(),
        )
        .unwrap();
    });
    hex::SKIP_INSTALL_DETECT.set(detect);
    for context in ["meeting", "new chat", "live screen"] {
        rt.update(|s, _| {
            if context == "new chat" {
                s.go_meetings();
            } else if context == "live screen" {
                scene_live(s, "", &[]);
                s.reload_runners();
            }
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("ask-options-menu").is_none(), "{context}");
        focus_ask_card(&mut rt);
        tap(&mut rt, "ask-options");
        let model = element(&rt, "ask-options-model");
        assert_eq!(model.label.as_deref(), Some("More models"), "{context}");
        tap(&mut rt, "ask-options-model");
        assert!(rt.state.runner_open, "{context}");
        assert!(rt.find("ask-model-picker-menu").is_some(), "{context}");
        rt.update(|s, tx| assert!(ask::focus_open(s, tx), "{context}"));
        rt.update(|s, _| s.runner_open = false);
    }
}

#[test]
fn meeting_ticks_keep_the_all_meetings_chat() {
    if in_parent("meeting_ticks_keep_the_all_meetings_chat") {
        return;
    }
    let mut rt = page_with_tasks(DEFAULT_SIZE);
    let message = Message {
        role: "user".into(),
        text: "Across meetings".into(),
        ..Default::default()
    };
    rt.update(|s, _| {
        s.meeting_ui.tabs = true;
        s.store.append_message(core::ALL_KEY, message).unwrap();
    });
    let global = rt.state.store.load(core::ALL_KEY).unwrap().messages;
    rt.frame(0.0);
    let tick = |rt: &mut Runtime<State>, index| {
        let task = element(rt, &format!("tick-{index}")).label.unwrap();
        rt.update(|s, _| s.toggle_task(&task));
        wait_for_tick(rt, index, true);
    };
    tick(&mut rt, 0);
    assert!(!rt.state.saved.checked.is_empty());
    assert_eq!(rt.state.saved.checked, rt.state.tasks.checked[MEETING]);
    let checked = element(&rt, "tick-0").fill;
    rt.update(|s, _| s.set_ask_scope(true));
    rt.update(|s, _| s.finish_meeting_switch());
    rt.frame(0.0);
    assert_eq!(element(&rt, "tick-0").fill, checked);
    tick(&mut rt, 1);
    assert_eq!(element(&rt, "tick-1").fill, checked);
    assert_eq!(rt.state.saved.messages, global);
    rt.update(|s, _| s.toggle_row(MEETING, 2));
    wait_for_tick(&mut rt, 2, true);
    assert_eq!(element(&rt, "tick-2").fill, checked);
    assert_eq!(rt.state.ask_key(), core::ALL_KEY);
    assert_eq!(rt.state.saved.messages, global);
}

#[test]
fn ask_follows_the_open_meeting_and_only_shows_a_prompt_in_an_empty_editor() {
    if in_parent("ask_follows_the_open_meeting_and_only_shows_a_prompt_in_an_empty_editor") {
        return;
    }
    for size in [DEFAULT_SIZE, (390.0, 844.0)] {
        let mut rt = page_at(size);
        rt.update(|s, _| {
            scene_agents(s, ALL_AGENTS);
            super::live::parts_scene(s, "paused");
            s.ask_open = true;
        });
        rt.frame(0.0);
        assert!(rt.find("meeting-resume").is_some());
        assert!(rt.find("meeting-generate").is_some());
        assert!(rect_of(&rt, "ask-input")[2] >= 90.0);
        let first_prompt = |rt: &mut Runtime<State>| {
            tap(rt, "ask-options");
            tap(rt, "ask-options-prompts");
            let label = rt
                .elements()
                .into_iter()
                .find(|e| {
                    !e.exiting
                        && e.key
                            .as_deref()
                            .is_some_and(|k| k.starts_with("ask-options-prompt-"))
                })
                .and_then(|e| e.label)
                .expect("first prompt in menu");
            rt.key(Key::Escape.into());
            settle_ask_bar(rt);
            label
        };
        assert_eq!(rt.state.ask_key(), MEETING);
        assert!(rt.find("ask-quick-0").is_none());
        assert_eq!(first_prompt(&mut rt), "What did we decide?");
        rt.update(|s, _| s.set_ask_scope(true));
        rt.frame(0.0);
        assert_eq!(rt.state.ask_key(), core::ALL_KEY);
        rt.update(|s, _| s.go_home());
        rt.frame(0.0);
        assert_eq!(first_prompt(&mut rt), "What's on my plate this week?");
        rt.update(|s, _| s.question = TextEdit::new("A draft"));
        rt.frame(0.0);
        assert!(rt.find("ask-quick-0").is_none());
        rt.update(|s, _| {
            s.question = TextEdit::default();
            scene_live(s, "", &[]);
            s.hex.status = Some(Ok(hex_engine_recording()));
            use sidenote::hex_engine::{Feature, Support};
            let caps = [(Feature::RecordStop, Support::Supported)].into();
            s.hex_apply(hex::Msg::Caps("test".into(), Ok(caps)));
        });
        rt.frame(0.0);
        assert!(rt.state.ask_current_live());
        assert_eq!(first_prompt(&mut rt), "What did I miss");
        assert_eq!(
            element(&rt, "meeting-pause").label.as_deref(),
            Some("Pause recording")
        );
        let [pause_x, pause_y, pause_w, pause_h] = rect_of(&rt, "meeting-pause");
        let [pill_x, pill_y, _, pill_h] = rect_of(&rt, "ask-pill");
        let [input_x, _, input_w, _] = rect_of(&rt, "ask-input");
        assert!(input_w >= 90.0, "{size:?}: Ask input is squeezed");
        assert!(
            rt.find("ask-bar-row").is_none(),
            "{size:?}: capsule sits inside the bar"
        );
        assert!(pause_x >= pill_x && pause_x + pause_w <= input_x);
        assert!(pause_y >= pill_y && pause_y + pause_h <= pill_y + pill_h);
        rt.update(|s, _| {
            s.asks
                .insert(s.ask_key(), AskRun::stand_in("Codex", &[], 0));
        });
        rt.frame(0.0);
        assert!(rt.find("ask-quick-0").is_none());
        rt.update(|s, _| s.go_home());
        rt.frame(0.0);
        assert_eq!(rt.state.ask_key(), core::ALL_KEY);
        assert_eq!(first_prompt(&mut rt), "What's on my plate this week?");
        rt.update(|s, _| s.go_meetings());
        rt.frame(0.0);
        assert_eq!(first_prompt(&mut rt), "List my tasks");
        rt.update(|s, _| super::live::parts_scene(s, "paused"));
        rt.frame(0.0);
        assert_eq!(rt.state.ask_key(), MEETING);
        rt.update(|s, _| s.set_ask_scope(true));
        rt.frame(0.0);
        assert_eq!(rt.state.ask_key(), core::ALL_KEY);
    }
}

#[test]
fn a_pick_applies_to_the_next_question_and_default_follows_settings() {
    if in_parent("a_pick_applies_to_the_next_question_and_default_follows_settings") {
        return;
    }
    let mut rt = page();
    rt.update(|s, _| scene_agents(s, ALL_AGENTS));
    let groups = ask_settings::picker_groups(&rt.state);
    assert!(
        groups.len() >= 2 && groups.iter().all(|g| !g.2.is_empty()),
        "{groups:?}"
    );
    let before = rt.state.ask_runner_name().map(str::to_owned);
    rt.update(|s, _| s.choose_ask_pick("Codex".into(), Some("gpt-test".into())));
    assert_eq!(rt.state.ask_runner_name(), Some("Codex"));
    assert_eq!(rt.state.ask_model().as_deref(), Some("gpt-test"));
    assert!(ask::picker_label(&rt.state).contains("Codex"));
    rt.update(|s, _| s.choose_ask_default());
    assert_eq!(rt.state.ask_runner_name().map(str::to_owned), before);
}

// The helper stand-in (`core::ask_session::STAND_IN`) only exists with debug assertions, so
// everything that installs it is compiled the same way. A release test build then has no way
// to reach a real helper and no unresolved symbol.
#[cfg(debug_assertions)]
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

/// Opened by the test to let helper A answer.
#[cfg(debug_assertions)]
static GATE: AtomicBool = AtomicBool::new(false);
/// Set by helper A as soon as it is running: the test switches only after this.
#[cfg(debug_assertions)]
static ENTERED: AtomicBool = AtomicBool::new(false);
#[cfg(debug_assertions)]
static CALLS: std::sync::Mutex<Vec<(String, Option<String>)>> = std::sync::Mutex::new(Vec::new());
/// How long the fake helper and the test wait for each other.
#[cfg(debug_assertions)]
const WAIT: Duration = Duration::from_secs(20);

/// Makes the fake Codex fail at once, as an agent that is not installed does.
#[cfg(debug_assertions)]
static CODEX_FAILS: AtomicBool = AtomicBool::new(false);
/// What the fake Claude Sonnet reports as the model that answered.
#[cfg(debug_assertions)]
const SONNET_REPORTS: &str = "claude-sonnet-5-5-20261101";

/// The fake helper: records what it was started with and reports a model the way a real one
/// would: Codex a resolved name that differs from the request, Claude Sonnet a dated name,
/// OpenCode none. Helper A (Codex) says it has started, then holds its answer until the gate
/// opens, so the test can switch while it is still answering.
#[cfg(debug_assertions)]
fn fake_helper(
    runner: &core::Runner,
    _prompt: &str,
    progress: &dyn Fn(AskProgress),
) -> Result<String, String> {
    CALLS
        .lock()
        .unwrap()
        .push((runner.name.clone(), runner.model.clone()));
    if runner.name == "Codex" && CODEX_FAILS.load(SeqCst) {
        return Err("Codex is not available".into());
    }
    match runner.name.as_str() {
        "Codex" => progress(AskProgress::Model {
            model: format!("{}-resolved", runner.model.clone().unwrap_or_default()),
        }),
        "Claude Sonnet" => progress(AskProgress::Model {
            model: SONNET_REPORTS.into(),
        }),
        _ => {}
    }
    if runner.name == "Codex" {
        ENTERED.store(true, SeqCst);
        let end = Instant::now() + WAIT;
        while !GATE.load(SeqCst) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        if !GATE.load(SeqCst) {
            return Err("the gate never opened".into());
        }
    }
    Ok(format!("answer from {}", runner.name))
}

#[cfg(debug_assertions)]
fn handover_helper(
    runner: &core::Runner,
    _prompt: &str,
    progress: &dyn Fn(AskProgress),
) -> Result<String, String> {
    CALLS
        .lock()
        .unwrap()
        .push((runner.name.clone(), runner.model.clone()));
    if runner.name == "Codex" {
        progress(AskProgress::Text {
            text: "partial old answer".into(),
        });
        ENTERED.store(true, SeqCst);
        let end = Instant::now() + WAIT;
        while !GATE.load(SeqCst) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        if !GATE.load(SeqCst) {
            return Err("the gate never opened".into());
        }
    }
    Ok(format!("answer from {}", runner.name))
}

#[cfg(debug_assertions)]
fn wait_until_entered() {
    let end = Instant::now() + WAIT;
    while !ENTERED.load(SeqCst) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(ENTERED.load(SeqCst), "helper A never started");
}

#[cfg(debug_assertions)]
fn first_model(s: &State, agent: &str) -> (String, Option<String>) {
    let group = ask_settings::picker_groups(s)
        .into_iter()
        .find(|g| g.0 == agent)
        .unwrap();
    (group.1, group.2.into_iter().find_map(|m| m.1))
}

/// Applies events until the answer for the open meeting has been saved.
#[cfg(debug_assertions)]
fn finish_answer(rt: &mut Runtime<State>) {
    finish_answer_in_scope(rt, MEETING);
}

#[cfg(debug_assertions)]
fn finish_answer_in_scope(rt: &mut Runtime<State>, scope: &str) {
    while rt.state.asks.contains_key(scope) {
        let event = rt
            .state
            .events_rx
            .recv_timeout(Duration::from_secs(25))
            .expect("no answer");
        rt.update(|s, _| s.apply_event(event));
    }
}

#[cfg(debug_assertions)]
#[test]
fn ask_uses_the_transcript_of_the_target_meeting() {
    if in_parent("ask_uses_the_transcript_of_the_target_meeting") {
        return;
    }
    const LIVE_PART: &str = "1800000000100-2";
    const OTHER_PART: &str = "1800000000200-3";
    let mut rt = page_with(DEFAULT_SIZE, || {
        for (id, text) in [
            (MEETING, "synthetic saved transcript"),
            (LIVE_PART, "synthetic owned transcript"),
            (OTHER_PART, "synthetic other transcript"),
        ] {
            let folder = core::meetings_dir().join(id);
            std::fs::create_dir_all(&folder).unwrap();
            if id == MEETING {
                std::fs::write(
                    folder.join("english-transcript.md"),
                    format!("[00:00:00] You: {text}\n"),
                )
                .unwrap();
            } else {
                std::fs::write(
                    folder.join("transcript.rolling.ndjson"),
                    serde_json::json!({"source":"microphone","start_ms":0,"text":text}).to_string(),
                )
                .unwrap();
            }
        }
    });
    let session =
        core::meeting_parts::Meeting::begin(&core::state_dir(), LIVE_PART, 1800000000100).unwrap();
    *core::ask_session::STAND_IN.lock().unwrap() = Some(|_, prompt, _| Ok(prompt.into()));
    rt.update(|s, _| {
        scene_live(s, "synthetic owned notes", &[]);
        s.live.as_mut().unwrap().session = Some(session);
        s.ask_settings.recording = true;
        s.ask_settings.recording_source = Some(core::ask_options::LiveSource {
            hint: Some(LIVE_PART.into()),
            start_ms: None,
            explicit_only: false,
        });
        assert_eq!(s.ask_meeting_id(), Some(MEETING));
        s.send("Summarize this meeting");
    });
    finish_answer(&mut rt);
    let saved_prompt = &rt.state.saved.messages.last().unwrap().text;
    assert!(
        saved_prompt.contains("synthetic saved transcript"),
        "{saved_prompt}"
    );
    assert!(
        !saved_prompt.contains("synthetic owned notes"),
        "{saved_prompt}"
    );
    assert!(
        !saved_prompt.contains("synthetic owned transcript"),
        "{saved_prompt}"
    );

    rt.update(|s, _| {
        s.go_home();
        s.live_open = true;
        s.ask_settings.recording_source.as_mut().unwrap().hint = Some(OTHER_PART.into());
        assert!(s.ask_current_live());
        s.load_saved();
        s.send("What did we say here?");
    });
    let key = rt.state.ask_key();
    finish_answer_in_scope(&mut rt, &key);
    let live_prompt = &rt.state.saved.messages.last().unwrap().text;
    assert!(
        live_prompt.contains("synthetic owned transcript"),
        "{live_prompt}"
    );
    assert!(
        live_prompt.contains("synthetic owned notes"),
        "{live_prompt}"
    );
    assert!(
        !live_prompt.contains("synthetic other transcript"),
        "{live_prompt}"
    );
}

#[cfg(debug_assertions)]
#[test]
fn ask_uses_live_notes_when_the_transcript_is_unavailable() {
    if in_parent("ask_uses_live_notes_when_the_transcript_is_unavailable") {
        return;
    }
    const START_MS: i64 = 1_800_000_000_100;
    const OTHER_TRANSCRIPT: &str = "synthetic other transcript";
    let mut rt = page_with(DEFAULT_SIZE, || {
        // An unrelated recording with the same start time could match an ID-less lookup.
        let folder = core::meetings_dir().join("1800000000100-2");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("manifest.json"),
            serde_json::json!({"status":"recording","created_at_ms":START_MS}).to_string(),
        )
        .unwrap();
        std::fs::write(
            folder.join("transcript.rolling.ndjson"),
            serde_json::json!({"source":"microphone","start_ms":0,"text":OTHER_TRANSCRIPT})
                .to_string(),
        )
        .unwrap();
    });
    *core::ask_session::STAND_IN.lock().unwrap() = Some(|_, prompt, _| Ok(prompt.into()));
    rt.update(|s, _| {
        scene_agents(s, ALL_AGENTS);
        let mut status = hex_engine_recording();
        let recording = status.recording.as_mut().unwrap();
        recording.id = None;
        recording.since = chrono::DateTime::from_timestamp_millis(START_MS).map(Into::into);
        s.hex.status = Some(Ok(status));
        s.ask_settings.recording_source = Some(core::ask_options::LiveSource {
            hint: None,
            start_ms: Some(START_MS),
            explicit_only: false,
        });
        s.open_live();
        s.live_notes = TextEdit::new("synthetic typed notes");
        assert!(s.live.as_ref().unwrap().session.is_none());
        assert!(s.ask_current_live());
        s.send("What did we say here?");
    });
    let key = rt.state.ask_key();
    finish_answer_in_scope(&mut rt, &key);
    let prompt = &rt.state.saved.messages.last().unwrap().text;
    assert!(prompt.contains("synthetic typed notes"), "{prompt}");
    assert!(
        prompt.contains("transcript is not available yet"),
        "{prompt}"
    );
    assert!(!prompt.contains(OTHER_TRANSCRIPT), "{prompt}");
}

#[test]
fn tab_from_the_ask_editor_focuses_the_model_picker() {
    if in_parent("tab_from_the_ask_editor_focuses_the_model_picker") {
        return;
    }
    let mut rt = page();
    rt.set_full_keyboard_access(false);
    rt.update(|s, tx| {
        scene_agents(s, ALL_AGENTS);
        s.ask_open = true;
        tx.focus("ask-input", true);
    });
    rt.frame(0.0);
    assert!(rt.state.question.focused);

    rt.key(KeyEvent {
        key: Key::Tab,
        mods: rune::Mods::default(),
    });
    rt.frame(0.0);
    assert!(!rt.state.question.focused);
    rt.update_if(|s, tx| poll(s, 0.0, tx));
    rt.frame(0.0);
    rt.update_if(|s, tx| {
        assert_eq!(tx.focused(), Some("ask-options"));
        assert!(s.ask_open);
        false
    });
}

#[test]
fn reduced_motion_opens_the_ask_panel_without_moving_the_bottom_edge() {
    if in_parent("reduced_motion_opens_the_ask_panel_without_moving_the_bottom_edge") {
        return;
    }
    let mut state = State::new();
    scene_agents(&mut state, ALL_AGENTS);
    let mut rt = Runtime::with_text(
        state,
        |s, cx| {
            cx.reduced_motion(true);
            view(s, cx)
        },
        DEFAULT_SIZE,
        Env::default(),
        TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
    );
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    let pill = rect_of(&rt, "ask-pill");
    rt.update(|_, tx| tx.focus("ask-input", true));
    rt.frame(0.0);
    rt.update(|s, tx| s.ask_open = ask::focus_open(s, tx));
    rt.frame(0.016);
    let opened = rt.presented("ask-pill").unwrap().0;
    assert_eq!(opened, pill);
    assert_eq!(rect_of(&rt, "ask-wrap")[3], focused_card_geometry(&rt).0);
}

#[cfg(debug_assertions)]
#[test]
fn ask_pressing_send_and_a_suggestion_keeps_the_editor_focused() {
    if in_parent("ask_pressing_send_and_a_suggestion_keeps_the_editor_focused") {
        return;
    }
    *core::ask_session::STAND_IN.lock().unwrap() = Some(fake_helper);
    GATE.store(true, SeqCst);
    let mut rt = page();
    rt.update(|s, tx| {
        scene_agents(s, ALL_AGENTS);
        s.ask_open = true;
        tx.focus("ask-input", true);
    });
    rt.frame(0.0);
    assert!(rt.state.question.focused);
    rt.key(KeyEvent {
        key: Key::Text("Summarize the plan".into()),
        mods: rune::Mods::default(),
    });
    rt.frame(0.2);
    tap(&mut rt, "ask-send");
    assert!(rt.state.asks.contains_key(MEETING));
    assert!(rt.state.question.focused, "Send kept the editor's focus");
    rt.key(KeyEvent {
        key: Key::Text("x".into()),
        mods: rune::Mods::default(),
    });
    rt.frame(0.0);
    assert_eq!(
        rt.state.question.text, "x",
        "the editor still receives keys"
    );
    finish_answer(&mut rt);
    rt.update(|s, _| s.question.text.clear());
    rt.update(|s, _| s.thread_hidden = true);
    rt.frame(0.2);
    focus_ask_card(&mut rt);
    tap(&mut rt, "ask-options");
    tap(&mut rt, "ask-options-prompts");
    let first_suggestion = rt
        .elements()
        .into_iter()
        .filter_map(|e| e.key)
        .find(|key| key.starts_with("ask-options-prompt-"))
        .unwrap();
    tap(&mut rt, &first_suggestion);
    assert!(rt.state.asks.contains_key(MEETING));
    assert!(
        rt.state.question.focused,
        "The suggestion kept the editor's focus"
    );
    finish_answer(&mut rt);
}

#[cfg(debug_assertions)]
#[test]
fn switching_helper_mid_answer_labels_each_answer_and_runs_the_next_on_the_new_one() {
    if in_parent("switching_helper_mid_answer_labels_each_answer_and_runs_the_next_on_the_new_one")
    {
        return;
    }
    *core::ask_session::STAND_IN.lock().unwrap() = Some(fake_helper);
    let mut rt = page();
    rt.update(|s, _| scene_agents(s, ALL_AGENTS));
    let (a, a_model) = first_model(&rt.state, "Codex");
    let (b, b_model) = first_model(&rt.state, "OpenCode");
    rt.update(|s, _| s.choose_ask_pick(a.clone(), a_model.clone()));
    rt.update(|s, _| s.send("What do I need to do next?"));
    let run = &rt.state.asks[MEETING];
    assert_eq!((run.runner.as_str(), &run.model), (a.as_str(), &a_model));
    // Switch only once A has really started and is holding its answer.
    wait_until_entered();
    assert!(!GATE.load(SeqCst), "A must still be answering");
    assert_eq!(*CALLS.lock().unwrap(), vec![(a.clone(), a_model.clone())]);
    rt.update(|s, _| s.choose_ask_pick(b.clone(), b_model.clone()));
    assert!(ask::picker_label(&rt.state).starts_with("Next answer: "));
    assert_eq!(rt.state.asks[MEETING].runner, a);
    GATE.store(true, SeqCst);
    finish_answer(&mut rt);
    let first = rt.state.saved.messages.last().unwrap().clone();
    assert_eq!(first.text, format!("answer from {a}"));
    // Codex reported a resolved name that differs from the request: the answer keeps both.
    let resolved = format!("{}-resolved", a_model.clone().unwrap());
    assert_eq!(
        (
            first.runner.as_deref(),
            first.model.as_deref(),
            &first.requested_model
        ),
        (Some(a.as_str()), Some(resolved.as_str()), &a_model)
    );
    assert!(
        ask::answer_label(&rt.state, &first)
            .unwrap()
            .starts_with("Codex")
    );
    rt.update(|s, _| s.send("And after that?"));
    assert_eq!(rt.state.asks[MEETING].runner, b);
    finish_answer(&mut rt);
    let second = rt.state.saved.messages.last().unwrap().clone();
    assert_eq!(second.text, format!("answer from {b}"));
    // OpenCode reported no model: the request is kept, and the label does not claim it.
    assert_eq!(
        (
            second.runner.as_deref(),
            &second.model,
            &second.requested_model
        ),
        (Some(b.as_str()), &None, &b_model)
    );
    assert_eq!(
        ask::answer_label(&rt.state, &second).as_deref(),
        Some("OpenCode")
    );
    assert!(rt.state.ask_settings.pick.is_none());
    // Reload the saved thread from disk: both answers and their labels are unchanged.
    let before = rt.state.saved.messages.clone();
    rt.update(|s, _| s.load_saved());
    assert_eq!(rt.state.saved.messages, before);
    let labels: Vec<_> = rt
        .state
        .saved
        .messages
        .iter()
        .filter(|m| m.role == "assistant")
        .map(|m| ask::answer_label(&rt.state, m))
        .collect();
    assert!(labels[0].as_ref().unwrap().starts_with("Codex"));
    assert_eq!(labels[1].as_deref(), Some("OpenCode"));
    let calls = CALLS.lock().unwrap().clone();
    assert_eq!(calls, vec![(a, a_model), (b, b_model)]);
}

#[cfg(debug_assertions)]
#[test]
fn handing_over_mid_stream_reasks_one_question_and_keeps_only_the_new_answer() {
    if in_parent("handing_over_mid_stream_reasks_one_question_and_keeps_only_the_new_answer") {
        return;
    }
    *core::ask_session::STAND_IN.lock().unwrap() = Some(handover_helper);
    let mut rt = page();
    rt.update(|s, _| scene_agents(s, ALL_AGENTS));
    let (a, a_model) = first_model(&rt.state, "Codex");
    let (b, b_model) = first_model(&rt.state, "OpenCode");
    rt.update(|s, _| s.choose_ask_pick(a.clone(), a_model.clone()));
    rt.update(|s, _| s.send("What do I need to do next?"));
    wait_until_entered();
    let question_id = rt.state.saved.messages[0].id.clone();
    rt.update(|s, tx| s.choose_ask_pick_with_feedback(b.clone(), b_model.clone(), tx));
    rt.frame(0.0);
    assert!(
        rt.state
            .toast
            .as_ref()
            .unwrap()
            .0
            .ends_with("answers next.")
    );
    rt.update(|s, _| s.question = TextEdit::new("my next question"));
    tap(&mut rt, "ask-switch-now");
    assert_eq!(rt.state.asks[MEETING].runner, b);
    assert_eq!(rt.state.question.text, "my next question");
    GATE.store(true, SeqCst);
    finish_answer(&mut rt);
    let messages = &rt.state.saved.messages;
    assert_eq!(messages.iter().filter(|m| m.role == "user").count(), 1);
    assert_eq!(messages[0].id, question_id);
    let assistants: Vec<_> = messages.iter().filter(|m| m.role == "assistant").collect();
    assert_eq!(assistants.len(), 1);
    assert_eq!(assistants[0].text, format!("answer from {b}"));
    assert_eq!(assistants[0].runner.as_deref(), Some(b.as_str()));
    assert!(!messages.iter().any(|m| m.text.contains("partial old")));
    assert_eq!(
        *CALLS.lock().unwrap(),
        vec![(a, a_model), (b.clone(), b_model.clone())]
    );
}

#[cfg(debug_assertions)]
#[test]
fn an_unavailable_handover_choice_leaves_the_old_answer_running() {
    if in_parent("an_unavailable_handover_choice_leaves_the_old_answer_running") {
        return;
    }
    *core::ask_session::STAND_IN.lock().unwrap() = Some(handover_helper);
    let mut rt = page();
    rt.update(|s, _| scene_agents(s, ALL_AGENTS));
    let (a, a_model) = first_model(&rt.state, "Codex");
    let (b, b_model) = first_model(&rt.state, "OpenCode");
    rt.update(|s, _| s.choose_ask_pick(a.clone(), a_model.clone()));
    rt.update(|s, _| s.send("What do I need to do next?"));
    wait_until_entered();
    rt.update(|s, _| {
        s.runner_found.remove(&b);
    });
    rt.update(|s, tx| s.choose_ask_pick_with_feedback(b.clone(), b_model.clone(), tx));
    rt.frame(0.0);
    tap(&mut rt, "ask-switch-now");
    assert_eq!(rt.state.asks[MEETING].runner, a);
    assert!(rt.state.toast.as_ref().unwrap().0.contains("not available"));
    assert_eq!(*CALLS.lock().unwrap(), vec![(a.clone(), a_model.clone())]);
    GATE.store(true, SeqCst);
    finish_answer(&mut rt);
    let assistants: Vec<_> = rt
        .state
        .saved
        .messages
        .iter()
        .filter(|m| m.role == "assistant")
        .collect();
    assert_eq!(assistants.len(), 1);
    assert_eq!(assistants[0].text, format!("answer from {a}"));
}

#[test]
fn ask_switch_feedback_matches_pending_idle_and_empty_threads() {
    if in_parent("ask_switch_feedback_matches_pending_idle_and_empty_threads") {
        return;
    }
    let mut rt = page();
    rt.update(|s, _| scene_agents(s, ALL_AGENTS));
    let (codex, codex_model) = first_model(&rt.state, "Codex");
    let (open, open_model) = first_model(&rt.state, "OpenCode");
    rt.update(|s, tx| s.choose_ask_pick_with_feedback(codex.clone(), codex_model.clone(), tx));
    assert!(
        rt.state.toast.is_none(),
        "empty threads have no switch toast"
    );

    rt.update(|s, _| {
        s.saved.messages.push(Message {
            role: "assistant".into(),
            text: "earlier answer".into(),
            ..Default::default()
        })
    });
    rt.update(|s, tx| s.choose_ask_pick_with_feedback(open.clone(), open_model.clone(), tx));
    assert!(
        rt.state
            .toast
            .as_ref()
            .unwrap()
            .0
            .ends_with("answers next and gets this conversation.")
    );
    assert!(rt.state.ask_switch_toast.is_none());

    rt.update(|s, _| s.toast = None);
    rt.update(|s, tx| s.choose_ask_pick_with_feedback(open.clone(), open_model.clone(), tx));
    assert!(rt.state.toast.is_none(), "the same choice makes no toast");

    let mut run = AskRun::stand_in("OpenCode", &[], 0);
    run.model = open_model.clone();
    rt.update(|s, _| {
        s.asks.insert(MEETING.into(), run);
    });
    rt.update(|s, tx| s.choose_ask_pick_with_feedback(codex.clone(), codex_model.clone(), tx));
    assert!(rt.state.toast.as_ref().unwrap().0.contains("is finishing."));
    assert_eq!(rt.state.ask_switch_toast.as_deref(), Some(MEETING));
    rt.frame(0.0);
    assert!(rt.find("ask-switch-now").is_some());
    rt.update(|s, tx| s.choose_ask_pick_with_feedback(open.clone(), open_model.clone(), tx));
    assert!(
        rt.state.toast.is_none(),
        "switching back to the running agent makes no toast"
    );
    assert!(rt.state.ask_switch_toast.is_none());
    rt.update(|s, _| s.choose_ask_pick(codex.clone(), codex_model.clone()));
    rt.update(|s, tx| s.choose_ask_pick_with_feedback(codex.clone(), codex_model.clone(), tx));
    assert_eq!(
        rt.state.ask_switch_toast.as_deref(),
        Some(MEETING),
        "picking the next agent again still offers the switch"
    );
    rt.update(|s, _| {
        s.asks.remove(MEETING);
    });
    rt.frame(0.0);
    assert!(rt.find("ask-switch-now").is_none());
}

#[cfg(debug_assertions)]
#[test]
fn a_fallback_answer_through_the_real_ask_names_the_helper_that_answered_and_survives_reload() {
    if in_parent(
        "a_fallback_answer_through_the_real_ask_names_the_helper_that_answered_and_survives_reload",
    ) {
        return;
    }
    *core::ask_session::STAND_IN.lock().unwrap() = Some(fake_helper);
    CODEX_FAILS.store(true, SeqCst);
    let mut rt = page();
    rt.update(|s, _| scene_agents(s, ALL_AGENTS));
    // A live meeting asks Codex first and falls back to the normal helper when it fails.
    rt.update(|s, _| {
        s.ask_settings.recording = true;
        s.meeting_agent_transition();
    });
    assert_eq!(rt.state.ask_runner_name(), Some("Codex"));
    let fallback_request = rt.state.normal_ask_model();
    rt.update(|s, _| s.send("What did we decide?"));
    assert_eq!(rt.state.notice, None, "the question did not save");
    finish_answer(&mut rt);
    assert_eq!(rt.state.notice, None, "the answer did not save");
    let calls: Vec<_> = CALLS.lock().unwrap().iter().map(|c| c.0.clone()).collect();
    assert_eq!(calls, ["Codex", "Claude Sonnet"]);
    let answer = rt.state.saved.messages.last().unwrap().clone();
    assert_eq!(answer.text, "answer from Claude Sonnet");
    assert_eq!(answer.runner.as_deref(), Some("Claude Sonnet"));
    assert_eq!(answer.model.as_deref(), Some(SONNET_REPORTS));
    assert_eq!(answer.requested_model, fallback_request);
    assert!(answer.fallback);
    // After a reload from disk the label still names the helper that answered.
    rt.update(|s, _| s.load_saved());
    let saved = rt.state.saved.messages.last().unwrap();
    assert_eq!(saved, &answer);
    let label = ask::answer_label(&rt.state, saved).unwrap();
    assert!(
        label.starts_with("Claude Code") && label.ends_with("fallback"),
        "{label}"
    );
}

#[cfg(debug_assertions)]
#[test]
fn a_one_question_pick_leaves_the_saved_default_alone_after_submit_and_restart() {
    if in_parent("a_one_question_pick_leaves_the_saved_default_alone_after_submit_and_restart") {
        return;
    }
    *core::ask_session::STAND_IN.lock().unwrap() = Some(fake_helper);
    GATE.store(true, SeqCst);
    let mut rt = page();
    rt.update(|s, _| scene_agents(s, ALL_AGENTS));
    // The Settings default is Claude Sonnet, saved the way the Settings control saves it.
    rt.update(|s, _| s.choose_normal_ask_runner("Claude Sonnet".into()));
    let saved = || core::last_used_runner().unwrap();
    assert_eq!(saved().as_deref(), Some("Claude Sonnet"));
    // Pick Codex for one question and send it through the real Ask path.
    let (codex, codex_model) = first_model(&rt.state, "Codex");
    rt.update(|s, _| s.choose_ask_pick(codex.clone(), codex_model.clone()));
    rt.update(|s, _| s.send("What do I need to do next?"));
    assert_eq!(rt.state.notice, None, "the first question did not save");
    finish_answer(&mut rt);
    assert_eq!(rt.state.notice, None, "the first answer did not save");
    assert_eq!(*CALLS.lock().unwrap(), vec![(codex, codex_model)]);
    assert_eq!(rt.state.runner.as_deref(), Some("Claude Sonnet"));
    assert!(rt.state.ask_settings.pick.is_none());
    // After submit, and as a restart reads it, the default is still the Settings choice.
    assert_eq!(saved().as_deref(), Some("Claude Sonnet"));
    let restarted = default_runner(&rt.state.runners, &rt.state.runner_found, saved());
    assert_eq!(restarted.as_deref(), Some("Claude Sonnet"));
    // The next question with no pick goes to the default, not to Codex.
    rt.update(|s, _| s.send("And after that?"));
    assert_eq!(rt.state.notice, None, "the second question did not save");
    assert_eq!(rt.state.asks[MEETING].runner, "Claude Sonnet");
    finish_answer(&mut rt);
    assert_eq!(rt.state.notice, None, "the second answer did not save");
    assert_eq!(saved().as_deref(), Some("Claude Sonnet"));
}

/// A saved-thread write only reads the device id, so another holder of `device.lock` (the area
/// worker that `refresh_areas` starts) must not make the question or the answer fail to save.
#[cfg(all(debug_assertions, any(windows, target_os = "linux")))]
#[test]
fn a_question_and_its_answer_save_while_another_thread_holds_the_device_lock() {
    if in_parent("a_question_and_its_answer_save_while_another_thread_holds_the_device_lock") {
        return;
    }
    *core::ask_session::STAND_IN.lock().unwrap() = Some(fake_helper);
    GATE.store(true, SeqCst);
    let mut rt = page();
    rt.update(|s, _| scene_agents(s, ALL_AGENTS));
    rt.update(|s, _| s.choose_normal_ask_runner("Claude Sonnet".into()));
    let mut options = std::fs::OpenOptions::new();
    options.create(true).truncate(false).read(true).write(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(0);
    }
    let held = options.open(core::state_dir().join("device.lock")).unwrap();
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        assert_eq!(
            unsafe { libc::flock(held.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
            0
        );
    }
    rt.update(|s, _| s.send("What did we decide?"));
    assert_eq!(rt.state.notice, None);
    assert!(
        rt.state.asks.contains_key(MEETING),
        "the question was not sent"
    );
    let question = rt.state.saved.messages.last().unwrap();
    assert_eq!(
        (question.role.as_str(), question.text.as_str()),
        ("user", "What did we decide?")
    );
    finish_answer(&mut rt);
    assert_eq!(rt.state.notice, None);
    let answer = rt.state.saved.messages.last().unwrap();
    assert_eq!(answer.role, "assistant");
    drop(held);
}

#[cfg(all(debug_assertions, target_os = "linux"))]
#[test]
fn retiring_memory_shares_the_wait_between_two_contended_locks() {
    use sidenote::core::UiLockBudget;
    use sidenote::core::memory::{MemoryStore, RecordStatus};
    use std::{
        fs::{self, OpenOptions},
        os::fd::AsRawFd,
        sync::mpsc,
        thread,
        time::Duration,
    };

    if in_parent("retiring_memory_shares_the_wait_between_two_contended_locks") {
        return;
    }
    let mut rt = page();
    let root = core::state_dir();
    let store = MemoryStore::default();
    let id = "synthetic-lock-proof";
    fs::create_dir_all(root.join("memory")).unwrap();
    fs::write(
        root.join("memory/records.json"),
        serde_json::to_vec(&serde_json::json!({
            "schema_version": 1,
            "records": [{
                "id": id, "type": "decision", "text": "Synthetic claim", "sources": [],
                "status": "active", "basis": "owner_confirmed",
                "updated_at": "2026-11-09T00:00:00Z", "source_fingerprint": "synthetic"
            }],
            "proposals": [], "events": [],
        }))
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        store.list_records().unwrap()[0].status,
        RecordStatus::Active
    );

    let hold = |path: std::path::PathBuf| {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)
            .unwrap();
        assert_eq!(
            unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
            0
        );
        file
    };
    let first = hold(root.join("local/memory/records.lock"));
    let hash = blake3::hash(b"memory/records.json").to_hex();
    let second_name = format!("{hash}.lock");
    let second = hold(root.join("local/locks").join(&second_name));
    let (retiring, wait_for_retire) = mpsc::channel();
    let mut proof = Vec::new();
    thread::scope(|scope| {
        scope.spawn(move || {
            wait_for_retire.recv().unwrap();
            // Release the first lock as soon as the retire under test starts
            // waiting on it, so the run never depends on thread wake-up
            // latency fitting inside the shared budget. The bound only guards
            // against hanging if the retire never attempts the lock.
            for _ in 0..10_000 {
                if UiLockBudget::proof_attempts() > 0 {
                    break;
                }
                thread::sleep(Duration::from_millis(1));
            }
            drop(first);
        });
        rt.update(|s, _| {
            retiring.send(()).unwrap();
            UiLockBudget::start_proof();
            s.memory_retire(id);
            proof = UiLockBudget::take_proof();
        });
    });
    assert_eq!(
        rt.state.memory.errors.get(id).map(String::as_str),
        Some(super::edit_worker::SaveError::Busy.message())
    );
    // The two lock attempts share one budget: compare the sleep durations they
    // requested with the remaining budget observed at entry, never wall-clock elapsed.
    let locks: Vec<_> = proof
        .iter()
        .filter(|entry| entry.lock == "records.lock" || entry.lock == second_name)
        .collect();
    assert_eq!(
        locks
            .iter()
            .map(|entry| entry.lock.as_str())
            .collect::<Vec<_>>(),
        vec!["records.lock", second_name.as_str()],
        "retire must take exactly the two memory locks in order: {proof:?}"
    );
    assert_eq!(
        locks[0].deadline, locks[1].deadline,
        "the two locks must use one shared deadline: {proof:?}"
    );
    assert!(
        !locks[0].requested.is_zero(),
        "the first lock must request a wait while contended: {proof:?}"
    );
    assert!(
        locks[1].requested <= locks[1].remaining,
        "the second lock must not request more than the shared budget remaining at entry: {proof:?}"
    );
    assert!(
        locks[0].requested.saturating_add(locks[1].requested) <= UiLockBudget::TOTAL,
        "the two locks must share one retry budget: {proof:?}"
    );
    drop(second);
    assert_eq!(
        store.list_records().unwrap()[0].status,
        RecordStatus::Active
    );
}

fn the_bar_is_centered(name: &str, size: (f32, f32)) {
    if in_parent(name) {
        return;
    }
    let mut rt = page_at(size);
    rt.update(|s, _| scene_agents(s, ALL_AGENTS));
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    let rect = |key: &str| {
        rt.presented(key)
            .unwrap_or_else(|| panic!("{key} at {size:?}"))
            .0
    };
    let (pane, dock, pill) = (
        rect("meeting-pane"),
        rect("meeting-bottom-bar"),
        rect("ask-pill"),
    );
    let resting_shadow = |rt: &Runtime<State>| {
        let pose = rt.presented_pose("ask-pill").unwrap();
        let [layer] = pose.shadows() else {
            panic!("expected a single resting pill shadow");
        };
        (layer.y, layer.blur, layer.color)
    };
    let normal_shadow = resting_shadow(&rt);
    let width = if size == DEFAULT_SIZE { 640.0 } else { 358.0 };
    assert_eq!(pill[2], width);
    let notes = rect("sec-context");
    assert_eq!((pill[0], pill[2]), (notes[0], notes[2]));
    assert_eq!(pane[1] + pane[3] - pill[1] - pill[3], 20.0);
    let left = pill[0] - pane[0];
    let right = pane[0] + pane[2] - (pill[0] + pill[2]);
    assert_eq!(right - left, 0.0, "pane margins {left} and {right}");
    assert!(pill[2] <= dock[2]);
    assert_eq!(pill[3], 48.0);
    assert_eq!(rect("ask-send")[3], 32.0);
    let input = rect("ask-input");
    assert_eq!(input[1] + input[3] / 2.0, pill[1] + pill[3] / 2.0);

    focus_ask_card(&mut rt);
    let card = rect_of(&rt, "ask-pill");
    let field = rect_of(&rt, "ask-field");
    let input = rect_of(&rt, "ask-input");
    assert_eq!(
        (card[0], card[2], bottom(card)),
        (pill[0], pill[2], bottom(pill))
    );
    assert_eq!(card, pill);
    assert_eq!(rect_of(&rt, "ask-options")[3], 32.0);
    assert_eq!(input[1] + input[3] / 2.0, field[1] + field[3] / 2.0);

    rt.update(|s, _| s.runner_found.clear());
    rt.settle_all();
    rt.frame(0.0);
    assert_eq!(rect_of(&rt, "ask-pill")[3], 48.0);
    assert_eq!(rect_of(&rt, "ask-recheck")[3], 32.0);
    assert_eq!(resting_shadow(&rt), normal_shadow);
    assert!(rt.find("ask-input").is_none());
    assert!(
        rt.find("ask-hide").is_none(),
        "no hide button without an agent"
    );
}

#[test]
fn the_ask_bar_is_centered_at_390_wide() {
    the_bar_is_centered("the_ask_bar_is_centered_at_390_wide", (390.0, 844.0));
}

#[test]
fn the_ask_bar_is_centered_at_the_default_width() {
    the_bar_is_centered("the_ask_bar_is_centered_at_the_default_width", DEFAULT_SIZE);
}

fn reading_ask_column(rt: &Runtime<State>, tab: meeting::Tab) -> [f32; 4] {
    assert_eq!(rt.state.meeting_tab, tab);
    let (column, key, expected) = match tab {
        meeting::Tab::Summary => ("meeting-point-pt-0-0", "meeting-point-text-pt-0-0", POINT),
        meeting::Tab::Transcript => ("meeting-transcript-surface", "transcript-words", "Ready?"),
        _ => panic!("unexpected meeting section {tab:?}"),
    };
    assert!(
        rt.elements().iter().any(|e| {
            e.key.as_deref() == Some(key)
                && e.text.as_deref() == Some(expected)
                && !e.exiting
                && e.opacity > 0.0
                && e.visible[2] > 0.0
                && e.visible[3] > 0.0
        }),
        "{tab:?} should show {expected:?}"
    );
    element(rt, column).rect
}

#[test]
fn saved_meeting_ask_bounds_match_the_frame_in_reading_and_tabbed_modes() {
    if in_parent("saved_meeting_ask_bounds_match_the_frame_in_reading_and_tabbed_modes") {
        return;
    }
    for (size, sidebar, page, field, focus_layer) in [
        (
            (1320.0, 820.0),
            true,
            [204.0, 48.0, 1116.0, 772.0],
            [442.0, 752.0, 640.0, 48.0],
            [442.0, 752.0, 640.0, 48.0],
        ),
        (
            (390.0, 780.0),
            false,
            [0.0, 48.0, 390.0, 732.0],
            [16.0, 712.0, 358.0, 48.0],
            [16.0, 712.0, 358.0, 48.0],
        ),
    ] {
        let mut rt = page_with_cited_point_at(size);
        wait_for_memory_startup(&mut rt);
        rt.set_system_reduced_motion(true);
        rt.update(|s, tx| {
            tx.blur();
            scene_agents(s, ALL_AGENTS);
            s.sidebar_sized.set(true);
            s.sidebar_open.set(sidebar);
        });
        poll_ask_bar(&mut rt);
        for (control, tab) in [
            (None, meeting::Tab::Summary),
            (Some("meeting-transcript"), meeting::Tab::Transcript),
            (Some("segment0"), meeting::Tab::Summary),
        ] {
            if let Some(control) = control {
                rt.update(|_, tx| tx.blur());
                poll_ask_bar(&mut rt);
                tap(&mut rt, control);
                poll_ask_bar(&mut rt);
            }

            let assert_bounds = |rt: &Runtime<State>, key, expected: [f32; 4]| {
                let actual = rect_of(rt, key);
                assert!(
                    actual
                        .into_iter()
                        .zip(expected)
                        .all(|(actual, expected)| (actual - expected).abs() <= 1.0),
                    "{key} at {size:?}, {tab:?}: expected {expected:?}, got {actual:?}",
                );
            };
            assert_bounds(&rt, "meeting-pane", page);
            let column = reading_ask_column(&rt, tab);
            assert!((column[0] - field[0]).abs() <= 1.0);
            assert!((column[2] - field[2]).abs() <= 1.0);
            assert_bounds(&rt, "ask-pill", field);
            assert_bounds(&rt, "ask-field", field);
            for key in ["ask-thread", "thread-scroll"] {
                assert!(rt.find(key).is_none(), "{key} is mounted while Ask is idle");
            }

            focus_ask_card(&mut rt);
            assert_bounds(&rt, "ask-pill", field);
            assert_bounds(&rt, "ask-field", field);
            assert_bounds(&rt, "ask-wrap", focus_layer);
        }
    }
}

#[test]
fn the_ask_bar_is_centered_at_each_meeting_reading_width() {
    if in_parent("the_ask_bar_is_centered_at_each_meeting_reading_width") {
        return;
    }
    let mut rt = page_with_cited_point_at((1320.0, 900.0));
    wait_for_memory_startup(&mut rt);
    rt.set_system_reduced_motion(true);
    rt.update(|s, _| {
        scene_agents(s, ALL_AGENTS);
        s.sidebar_sized.set(true);
        s.thread_hidden = false;
        s.saved.messages.push(Message {
            role: "assistant".into(),
            text: "The team decided to ship on Friday.".into(),
            ..Default::default()
        });
    });
    let short_height = 560.0;
    let sizes = [
        (1320.0, 900.0),
        (900.0, 900.0),
        (820.0, 900.0),
        (640.0, 900.0),
        (360.0, 900.0),
        (640.0, short_height),
    ];
    let more = format!("more-meeting-{MEETING}-button");
    for (width, height) in sizes {
        rt.set_viewport((width, height), 1.0);
        for sidebar in [true, false] {
            rt.update(|s, _| s.sidebar_open.set(sidebar));
            settle_ask_bar(&mut rt);
            assert_eq!(rt.state.sidebar_docked(), sidebar && width >= NARROW);
            let [left, _, column_width, _] = rect_of(&rt, "meeting-point-pt-0-0");
            let check = |rt: &Runtime<State>, tab, time_open| {
                let column = reading_ask_column(rt, tab);
                assert_eq!((column[0], column[2]), (left, column_width));
                assert_eq!(rt.find("transcript-jump").is_some(), time_open);
                for key in ["ask-pill", "ask-thread"] {
                    let [x, _, w, _] = rect_of(rt, key);
                    assert_eq!(
                        (x, w),
                        (left, column_width),
                        "{key} at {width}x{height}, sidebar={sidebar}, {tab:?}, time_open={time_open}"
                    );
                }
                assert_eq!(rect_of(rt, "ask-pill")[3], widgets::ASK_HEIGHT);
                if height == short_height {
                    assert_short_meeting_ask_clearance(rt, time_open);
                }
            };
            check(&rt, meeting::Tab::Summary, false);
            for (control, time_open) in [
                ("meeting-transcript", false),
                ("transcript-time-toggle", true),
            ] {
                if time_open {
                    tap(&mut rt, &more);
                    settle_ask_bar(&mut rt);
                }
                tap(&mut rt, control);
                settle_ask_bar(&mut rt);
                check(&rt, meeting::Tab::Transcript, time_open);
                tap(&mut rt, "segment0");
                settle_ask_bar(&mut rt);
                check(&rt, meeting::Tab::Summary, false);
            }
        }
    }
}

fn assert_short_meeting_ask_clearance(rt: &Runtime<State>, time_open: bool) {
    let thread = element(rt, "ask-thread");
    let pill = element(rt, "ask-pill");
    assert!(!thread.inert && thread.opacity > 0.0);
    assert!(element(rt, "thread-scroll").visible[3] > 0.0);
    assert_eq!(thread.visible, thread.rect, "clipped answer thread");
    assert_eq!(pill.visible, pill.rect, "clipped Ask pill");
    assert!(bottom(thread.rect) <= pill.rect[1]);
    assert_eq!(
        bottom(rect_of(rt, "meeting-pane")) - bottom(pill.rect),
        20.0
    );

    let mut controls = vec!["segment0", "meeting-transcript"];
    if rt.state.meeting_tab == meeting::Tab::Transcript {
        controls.extend([
            "transcript-counts",
            "transcript-footer",
            "transcript-scroll",
        ]);
        if time_open {
            controls.extend(["transcript-toolbar", "transcript-jump"]);
        }
    }
    for key in controls {
        let control = element(rt, key);
        assert!(control.visible[3] > 0.0, "{key} is hidden");
        assert_eq!(control.visible, control.rect, "{key} is clipped");
        assert!(
            bottom(control.rect) <= thread.rect[1] + 0.5,
            "{key} overlaps Ask"
        );
    }
}

type AskPage = (fn(&mut State), &'static str, &'static str);

const ASK_PAGES: [AskPage; 6] = [
    (
        |s| s.set_view(tasks::View::Tasks),
        "tasks-scroll",
        "What is late this week?",
    ),
    (State::open_people, "people-scroll", "Who am I waiting on?"),
    (State::open_memory, "memory-scroll", "What is in memory?"),
    (State::open_check, "check-scroll", "Draft my daily update"),
    (
        State::open_annotations,
        "annotations-pane",
        "Find my notes about a project",
    ),
    (
        |s| s.set_filter(nav::Filter::Areas),
        "area-scroll",
        "Which projects went quiet?",
    ),
];

fn ask_page_fixture(size: (f32, f32)) -> Runtime<State> {
    ask_page_fixture_env(size, Env::default())
}

fn ask_page_fixture_env(size: (f32, f32), env: Env) -> Runtime<State> {
    let mut rt = page_with_env(size, env, || {});
    rt.on_key = Some(crate::ui::on_key);
    rt.update(|s, _| {
        s.hex_open = false;
        s.config.features.tasks = true;
        s.config.features.people = true;
        s.config.features.memory = true;
        s.config.features.daily_check = true;
        s.config.features.annotations = true;
        s.config.features.projects = true;
        s.sidebar_open.set(size.0 > super::nav::COLLAPSE_AT);
        s.sidebar_sized.set(true);
        s.meeting_ui.tabs = true;
        scene_agents(s, ALL_AGENTS);
        s.ai_notes.scene = true;
    });
    rt
}

pub(super) fn settle_ask_bar(rt: &mut Runtime<State>) {
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    for _ in 0..200 {
        if !rt.elements().iter().any(|e| e.exiting) {
            break;
        }
        rt.frame(0.05);
    }
    rt.settle_all();
    rt.frame(0.0);
}

fn on_ask_bar_pages(name: &str, check: impl Fn(&mut Runtime<State>, theme::Palette)) {
    if in_parent(name) {
        return;
    }
    for open in [State::go_home, ASK_PAGES[0].0] {
        let mut rt = ask_page_fixture(DEFAULT_SIZE);
        rt.update(|s, _| open(s));
        settle_ask_bar(&mut rt);
        check(&mut rt, theme::palette(Env::default().system_dark));
    }
}

fn ask_bar_paint<'a>(rt: &'a Runtime<State>, key: &str) -> &'a rune::render::Instance {
    let ([x, y, w, h], _) = rt.presented(key).unwrap();
    let radius = element(rt, key).radius;
    rt.instances
        .iter()
        .find(|paint| {
            paint.fill[3] > 0.0
                && (paint.radii[0] - radius).abs() < 1.0
                && paint
                    .rect
                    .into_iter()
                    .zip([x, y, w, h])
                    .all(|(a, b)| (a - b).abs() < 1.0)
        })
        .unwrap_or_else(|| panic!("missing fill for {key}"))
}

fn assert_ask_bar_edge(
    rt: &Runtime<State>,
    ring: rune::Color,
    ring_width: f32,
    shadow: Option<(f32, f32)>,
    p: theme::Palette,
) {
    let paint = ask_bar_paint(rt, "ask-pill");
    let edge = (paint.rect, ring_width, ring.premul_srgb(1.0));
    let matches = |i: &rune::render::Instance| (i.rect, i.params[0], i.border) == edge;
    assert!(rt.instances.iter().any(matches));
    assert_eq!(paint.radii[0], 24.0);
    let wrap_pose = rt.presented_pose("ask-wrap").unwrap();
    assert!(wrap_pose.shadows().is_empty(), "ask-wrap has no edge fade");
    let [x, y, w, h] = paint.rect;
    let painted: Vec<_> = rt
        .instances
        .iter()
        .filter(|i| {
            let [sx, sy, sw, sh] = i.rect;
            i.params[1] == rune::render::KIND_SHADOW
                && [sx - x, sw - w, sh - h].into_iter().all(|d| d.abs() < 1.0)
                && (sy - y).abs() < 8.0
        })
        .map(|i| (i.rect[1] - y, i.params[2] * 2.0))
        .collect();
    if let Some(expected) = shadow {
        assert_eq!(painted, [expected], "one painted pill shadow");
        let pose = rt.presented_pose("ask-pill").unwrap();
        let [layer] = pose.shadows() else {
            panic!("expected a single pill shadow");
        };
        assert_eq!(
            (layer.y, layer.blur, layer.color),
            (expected.0, expected.1, p.shadow)
        );
    } else {
        assert!(
            painted.is_empty(),
            "focus replaces the pill shadow: {painted:?}"
        );
    }
}

fn poll_ask_bar(rt: &mut Runtime<State>) {
    rt.update_if(|s, tx| poll(s, 0.0, tx));
    settle_ask_bar(rt);
}

fn assert_ask_button_paint(rt: &Runtime<State>, key: &str, fill: rune::Color, ink: rune::Color) {
    let paint = ask_bar_paint(rt, key);
    assert_eq!(paint.fill, fill.premul_srgb(1.0));
    let [x, y, w, h] = paint.rect;
    let glyph = rt
        .instances
        .iter()
        .find(|i| {
            let [gx, gy, gw, gh] = i.rect;
            i.params[1] == rune::render::KIND_GLYPH
                && gx >= x
                && gy >= y
                && gx + gw <= x + w
                && gy + gh <= y + h
        })
        .unwrap_or_else(|| panic!("missing icon for {key}"));
    assert_eq!(glyph.fill, ink.premul_srgb(1.0));
}

fn begin_ask_bar_run(rt: &mut Runtime<State>) {
    rt.update(|s, _| {
        s.asks
            .insert(s.ask_key(), AskRun::stand_in("Codex", &[], 0));
    });
    settle_ask_bar(rt);
}

fn progress_ask_bar(rt: &mut Runtime<State>, event: AskProgress) {
    rt.update(|s, _| {
        s.apply_event(Event::Progress {
            id: s.ask_key(),
            generation: 0,
            event,
        });
    });
    settle_ask_bar(rt);
}

#[test]
fn ask_bar_idle_state_on_home_and_tasks() {
    on_ask_bar_pages("ask_bar_idle_state_on_home_and_tasks", |rt, p| {
        assert_ask_bar_edge(rt, rune::Color::TRANSPARENT, 0.0, Some((2.0, 12.0)), p);
        assert_eq!(ask_bar_paint(rt, "ask-pill").fill, p.card.premul_srgb(1.0));
        assert_eq!(rect_of(rt, "ask-pill")[3], 48.0);
        assert_eq!(rect_of(rt, "ask-send")[3], 32.0);
        assert!(element(rt, "ask-send").inert);
        assert_ask_button_paint(rt, "ask-send", p.chip, p.faint);
    });
}

#[test]
fn ask_bar_hover_fills_the_pill_with_chip() {
    on_ask_bar_pages("ask_bar_hover_fills_the_pill_with_chip", |rt, p| {
        let (x, _) = rt.find("ask-input").unwrap();
        let y = rect_of(rt, "ask-pill")[1] + 3.0;
        rt.pointer_move(x, y);
        settle_ask_bar(rt);
        assert_eq!(ask_bar_paint(rt, "ask-pill").fill, p.chip.premul_srgb(1.0));
        tap(rt, "ask-input");
        poll_ask_bar(rt);
        rt.pointer_move(x, y);
        settle_ask_bar(rt);
        assert_eq!(ask_bar_paint(rt, "ask-pill").fill, p.card.premul_srgb(1.0));
    });
}

#[test]
fn ask_bar_blur_does_not_flash_hover() {
    on_ask_bar_pages("ask_bar_blur_does_not_flash_hover", |rt, p| {
        tap(rt, "ask-input");
        assert_eq!(ask_bar_paint(rt, "ask-pill").fill, p.card.premul_srgb(1.0));
        poll_ask_bar(rt);
        rt.pointer_move(0.0, 0.0);
        rt.frame(0.0);
        rt.frame(0.2);
        rt.update(|_, tx| tx.blur());
        rt.frame(0.0);
        rt.update_if(|s, tx| poll(s, 0.0, tx));
        assert!(!rt.state.ask_open);
        let card = p.card.premul_srgb(1.0);
        let hover = p.chip.premul_srgb(1.0);
        let mut distance = f32::MAX;
        for dt in [0.0, 0.016, 0.016, 0.016] {
            rt.frame(dt);
            let fill = ask_bar_paint(rt, "ask-pill").fill;
            let flashes_hover = fill.iter().zip(hover).all(|(a, b)| (a - b).abs() < 1e-6);
            assert!(!flashes_hover, "blur flashes hover fill {fill:?}");
            let next: f32 = fill.iter().zip(card).map(|(a, b)| (a - b).abs()).sum();
            assert!(next <= distance + 1e-6, "fill moves toward card");
            distance = next;
        }
        settle_ask_bar(rt);
        assert_eq!(ask_bar_paint(rt, "ask-pill").fill, card);
    });
}

#[test]
fn ask_bar_live_pause_focus_suppresses_hover() {
    if in_parent("ask_bar_live_pause_focus_suppresses_hover") {
        return;
    }
    let mut rt = page();
    rt.update(|s, _| {
        s.go_home();
        scene_live_dock(s, "transcript", false);
        s.hex.status = Some(Ok(hex_engine_recording()));
    });
    settle_ask_bar(&mut rt);
    let p = theme::palette(Env::default().system_dark);
    let (x, _) = rt.find("ask-input").unwrap();
    rt.pointer_move(x, rect_of(&rt, "ask-pill")[1] + 3.0);
    rt.update(|_, tx| tx.focus("meeting-pause", true));
    rt.frame(0.0);
    poll_ask_bar(&mut rt);
    assert!(element(&rt, "meeting-pause").focused);
    assert_eq!(ask_bar_paint(&rt, "ask-pill").fill, p.card.premul_srgb(1.0));
}

fn ask_card_pages() -> impl Iterator<Item = (Runtime<State>, theme::Palette)> {
    let cells = [
        ((1334.0, 900.0), false),
        ((1334.0, 900.0), true),
        ((390.0, 844.0), false),
        ((390.0, 844.0), true),
    ];
    cells
        .into_iter()
        .flat_map(|(size, dark)| [State::go_home, ASK_PAGES[0].0].map(|open| (size, dark, open)))
        .map(|(size, dark, open)| {
            let mut rt = ask_page_fixture(size);
            rt.set_system_dark(dark);
            rt.update(|s, _| open(s));
            settle_ask_bar(&mut rt);
            (rt, theme::palette(dark))
        })
}

fn focus_ask_card(rt: &mut Runtime<State>) {
    tap(rt, "ask-input");
    poll_ask_bar(rt);
    assert!(rt.state.question.focused);
}
#[test]
fn tapping_the_focused_ask_editor_keeps_focus() {
    if in_parent("tapping_the_focused_ask_editor_keeps_focus") {
        return;
    }
    let mut rt = page();
    rt.poll = Some(poll);
    focus_ask_card(&mut rt);
    rt.key(rune::Key::Text("hello world".into()).into());
    rt.frame(0.2);
    assert!(rt.state.question.focused);
    tap(&mut rt, "ask-input");
    assert!(
        rt.state.question.focused && ask_editor(&rt).focused,
        "tapping the focused editor kept its focus"
    );
    poll_ask_bar(&mut rt);
    assert!(
        rt.state.question.focused && ask_editor(&rt).focused,
        "the editor stayed focused after poll"
    );
    tap(&mut rt, "ask-input");
    assert!(
        rt.state.question.focused && ask_editor(&rt).focused,
        "a second tap kept the editor's focus"
    );
}

fn ask_cell(size: (f32, f32), dark: bool, open: fn(&mut State)) -> Runtime<State> {
    let mut rt = ask_page_fixture(size);
    rt.set_system_dark(dark);
    rt.update(|s, _| open(s));
    settle_ask_bar(&mut rt);
    rt
}
fn quick_fixture(size: (f32, f32), dark: bool, open: fn(&mut State)) -> Runtime<State> {
    let mut rt = ask_cell(size, dark, open);
    focus_ask_card(&mut rt);
    rt
}
fn quick_count(rt: &Runtime<State>) -> usize {
    (0..3)
        .filter(|i| {
            let key = format!("ask-quick-{i}");
            rt.find(&key).is_some() && !element(rt, &key).inert
        })
        .count()
}
fn ask_editor(rt: &Runtime<State>) -> rune::ElementInfo {
    let path = element(rt, "ask-input").path;
    rt.elements()
        .into_iter()
        .find(|e| e.path.starts_with(&path) && e.key.as_deref() == Some("input"))
        .unwrap()
}
fn stay_on_meeting(_: &mut State) {}
fn size_theme(mut check: impl FnMut((f32, f32), bool)) {
    for size in [(1334.0, 900.0), (390.0, 844.0)] {
        check(size, false);
        check(size, true);
    }
}
fn quick_cases(mut check: impl FnMut((f32, f32), bool, fn(&mut State))) {
    size_theme(|size, dark| {
        check(size, dark, State::go_home);
        check(size, dark, stay_on_meeting);
        for (open, _, _) in ASK_PAGES {
            check(size, dark, open);
        }
    });
}

fn bottom([_, y, _, h]: [f32; 4]) -> f32 {
    y + h
}

type FadePage = (fn(&mut State), &'static str);

const FADE_PAGES: [FadePage; 6] = [
    (State::go_home, "home-scroll"),
    (|s| s.set_view(tasks::View::Tasks), "tasks-scroll"),
    (State::go_meetings, "list-scroll"),
    (State::open_check, "check-scroll"),
    (State::open_annotations, "annotations-pane"),
    (|s| s.set_filter(nav::Filter::Areas), "area-scroll"),
];

fn fill_fade_tasks(s: &mut State) {
    let t = &mut s.tasks;
    t.layout = core::TasksLayout::List;
    t.done = core::DoneFilter::Open;
    t.who = core::Who::Everyone;
    t.overrides.manual = (1..=40)
        .map(|n| core::ManualTask {
            id: format!("fade-task-{n}"),
            task: format!("Follow up on fade item {n}"),
            ..core::ManualTask::default()
        })
        .collect();
    t.items = core::build_tasks(&[], &t.pipeline, &t.projects, &t.overrides, &t.checked);
    t.items_changed();
}

fn fade_finding(index: usize) -> Finding {
    serde_json::from_value(serde_json::json!({
        "kind": "missing_followup",
        "severity": "high",
        "title": format!("Synthetic fade finding {index}"),
        "explanation": "Synthetic evidence for the fade fixture.",
        "evidence": ["Synthetic evidence"],
    }))
    .unwrap()
}

fn fade_check_report() -> DailyCheck {
    DailyCheck {
        schema_version: 2,
        date: chrono::NaiveDate::from_ymd_opt(2026, 11, 28).unwrap(),
        runner: "Synthetic fixture".into(),
        prompt_bytes: 0,
        elapsed_seconds: 0.0,
        meeting_count: 1,
        task_count: 24,
        kb: KbSnapshot {
            revision: "synthetic".into(),
            captured_at: String::new(),
            path: Default::default(),
            stale: false,
        },
        warnings: Vec::new(),
        memory_updated: false,
        content: CheckContent {
            findings: (0..24).map(fade_finding).collect(),
            summary: "Synthetic check summary.".into(),
            brief: vec!["Synthetic check brief.".into()],
            ..Default::default()
        },
    }
}

fn open_fade_page(rt: &mut Runtime<State>, open: fn(&mut State), report_open: bool) {
    rt.update(|s, _| {
        fill_fade_tasks(s);
        open(s);
        if s.on_check() {
            let report = fade_check_report();
            if !report_open {
                s.check.dates = (0..24)
                    .map(|n| report.date - chrono::Duration::days(n))
                    .collect();
                s.check.shown = 24;
            }
            s.check.report = Some(report);
            s.check.report_open = report_open;
        }
    });
    settle_ask_bar(rt);
}

fn fade_page_cases(mut check: impl FnMut(Runtime<State>, theme::Palette, &'static str)) {
    size_theme(|size, dark| {
        for (open, scroll) in FADE_PAGES {
            let mut rt = ask_page_fixture_env(size, Env::new(dark, 1.0));
            open_fade_page(&mut rt, open, true);
            check(rt, theme::palette(dark), scroll);
        }
    });
}

fn last_scroll_text_bottom(rt: &Runtime<State>, scroll_key: &str) -> f32 {
    let root = format!("{}/", element(rt, scroll_key).path);
    let mut found = false;
    let mut last = f32::NEG_INFINITY;
    for e in rt.elements() {
        if !e.path.starts_with(&root)
            || e.text.is_none()
            || e.visible[2] <= 0.0
            || e.visible[3] <= 0.0
        {
            continue;
        }
        found = true;
        last = last.max(bottom(e.rect));
    }
    assert!(found, "no visible text inside {scroll_key}");
    last
}

const MOTION_PILL_H: f32 = 48.0;

fn focused_card_geometry(_: &Runtime<State>) -> (f32, f32) {
    (MOTION_PILL_H, 24.0)
}

fn ask_wrap_rect(rt: &Runtime<State>, pill: [f32; 4]) -> [f32; 4] {
    assert_eq!(presented_rect(rt, "ask-pill"), pill);
    presented_rect(rt, "ask-wrap")
}

fn press_ask_input_for_motion(rt: &mut Runtime<State>) {
    let (x, y) = rt.find("ask-input").expect("ask input");
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    rt.update_if(|s, tx| poll(s, 0.0, tx));
    assert!(rt.state.ask_open, "the poll owns the open commit");
}

fn blur_ask_input_for_motion(rt: &mut Runtime<State>) {
    rt.update(|_, tx| tx.blur());
    rt.frame(0.0);
    rt.update_if(|s, tx| poll(s, 0.0, tx));
    assert!(!rt.state.ask_open, "the poll owns the close commit");
}

fn motion_frames_at<T>(
    rt: &mut Runtime<State>,
    times: &[f64],
    mut read: impl FnMut(&Runtime<State>) -> T,
) -> Vec<T> {
    let mut at = 0.0;
    times
        .iter()
        .map(|&time| {
            rt.frame(time - at);
            at = time;
            read(rt)
        })
        .collect()
}

fn motion_frames<T>(rt: &mut Runtime<State>, read: impl FnMut(&Runtime<State>) -> T) -> Vec<T> {
    // 0, 16, 64, 128 and 200 ms, without settling between frames.
    motion_frames_at(rt, &[0.0, 0.016, 0.064, 0.128, 0.2], read)
}

fn inside(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] >= b[0] && a[1] >= b[1] && a[0] + a[2] <= b[0] + b[2] && bottom(a) <= bottom(b)
}

fn assert_no_ask_hint(elements: &[rune::ElementInfo]) {
    for label in elements.iter().flat_map(|e| e.label.iter().chain(&e.text)) {
        assert!(!label.contains("Enter to send") && !label.contains("Shift+Enter"));
    }
}

#[test]
fn ask_card_focus_opens_one_surface_with_a_model_chip() {
    if in_parent("ask_card_focus_opens_one_surface_with_a_model_chip") {
        return;
    }
    for (mut rt, p) in ask_card_pages() {
        let rest = rect_of(&rt, "ask-pill");
        focus_ask_card(&mut rt);
        let card = rect_of(&rt, "ask-wrap");
        assert_eq!(presented_rect(&rt, "ask-pill"), rest);
        assert_eq!(card[3], focused_card_geometry(&rt).0);
        assert_ask_bar_edge(&rt, p.accent, 1.0, None, p);
        for key in ["ask-input", "ask-options", "ask-send"] {
            assert!(inside(rect_of(&rt, key), card), "{key}");
        }
        assert_no_ask_hint(&rt.elements());
    }
}

#[test]
fn ask_card_has_no_element_below_the_input_row() {
    if in_parent("ask_card_has_no_element_below_the_input_row") {
        return;
    }
    for (mut rt, _) in ask_card_pages() {
        focus_ask_card(&mut rt);
        for step in 0..4 {
            match step {
                1 => rt.key(Key::Text("A draft".into()).into()),
                2 => begin_ask_bar_run(&mut rt),
                3 => progress_ask_bar(
                    &mut rt,
                    AskProgress::Failed {
                        message: "Synthetic failure".into(),
                    },
                ),
                _ => (),
            }
            settle_ask_bar(&mut rt);
            let card = element(&rt, "ask-wrap");
            let end = bottom(rect_of(&rt, "ask-field"));
            let elements = rt.elements();
            assert_eq!(bottom(card.rect), end);
            for e in &elements {
                if e.path.starts_with(&card.path)
                    && e.key.as_deref().is_some_and(|k| k.starts_with("ask-"))
                {
                    assert!(e.rect[1] < end, "{:?}", e.key);
                }
            }
            assert_no_ask_hint(&elements);
        }
    }
}

#[test]
fn ask_card_model_chip_opens_the_picker_above_the_card() {
    if in_parent("ask_card_model_chip_opens_the_picker_above_the_card") {
        return;
    }
    use sidenote::core::provider::{LOCAL_URL, OPENROUTER_URL};
    for base in [LOCAL_URL, OPENROUTER_URL] {
        check_ask_card_model_picker(base);
    }
}

/// Keep the full runtime out of nested provider iterator adapters on debug builds.
fn check_ask_card_model_picker(base: &str) {
    use sidenote::core::provider::LOCAL_URL;
    for (mut rt, _) in ask_card_pages() {
        let mut runner = core::list_runners()
            .unwrap()
            .into_iter()
            .find(|r| r.name == "Codex")
            .unwrap();
        let exe = core::state_dir().join(if cfg!(windows) { "codex.exe" } else { "codex" });
        if !exe.exists() {
            std::fs::create_dir_all(core::state_dir()).unwrap();
            std::fs::hard_link(std::env::current_exe().unwrap(), &exe).unwrap();
        }
        runner.program = exe.to_str().unwrap().into();
        std::fs::write(
            core::state_dir().join("runners.json"),
            serde_json::to_vec(&[runner]).unwrap(),
        )
        .unwrap();
        for page in 0..3 {
            rt.update(|s, tx| {
                match page {
                    1 => s.select(MEETING, tx),
                    2 => {
                        s.go_home();
                        scene_live_dock(s, "recording", false);
                    }
                    _ => (),
                }
                s.choose_ask_pick("Codex".into(), Some("gpt-fixture".into()));
            });
            settle_ask_bar(&mut rt);
            focus_ask_card(&mut rt);
            tap(&mut rt, "ask-options");
            assert_eq!(
                element(&rt, "ask-options-model").label.unwrap(),
                "More models"
            );
            tap(&mut rt, "ask-options-model");
            settle_ask_bar(&mut rt);
            assert!(rt.state.runner_open);
            assert!(bottom(rect_of(&rt, "ask-model-picker-menu")) <= rect_of(&rt, "ask-pill")[1]);
            let previous = rt.state.ask_model();
            tap(&mut rt, "ask-model-picker-default");
            assert_ne!(rt.state.ask_model(), previous);
        }
        rt.update(|s, _| {
            let connection = &mut s.ask_settings.connection.settings;
            connection.enabled = true;
            connection.base_url = base.into();
            connection.model = "local-fixture-model".into();
        });
        settle_ask_bar(&mut rt);
        focus_ask_card(&mut rt);
        tap(&mut rt, "ask-options");
        assert_rendered(&rt, "local-fixture-model", true);
        assert!(
            rt.find("ask-options-agent-Codex").is_none(),
            "{base}: an agent the connection overrides is offered"
        );
        let local = base == LOCAL_URL;
        let tree = rt.accessibility_tree();
        let ticked = |label: &str| {
            tree.nodes
                .iter()
                .find(|(_, node)| node.label() == Some(label))
                .map(|(_, node)| node.toggled() == Some(rune::rune_a11y::Toggled::True))
        };
        assert_eq!(ticked("On this PC"), Some(local), "{base}");
        assert_eq!(ticked("openrouter.ai"), (!local).then_some(true), "{base}");
        tap(&mut rt, "ask-options-model");
        if local {
            assert!(rt.state.runner_open);
            tap(&mut rt, "ask-model-picker-agent-Local");
            tap(&mut rt, "ask-model-picker-local-settings");
        }
        assert!(rt.state.on_hex());
        assert_eq!(
            rt.state
                .pending_scroll
                .as_ref()
                .map(|scroll| scroll.key.as_str()),
            Some("ask-connection")
        );
        assert!(rt.find("ask-connection").is_some());
        // Settings mounts no Ask UI, even with Ask open and a model error.
        rt.update(|s, _| {
            s.ask_open = true;
            s.runner_error = Some("Synthetic model error".into());
        });
        settle_ask_bar(&mut rt);
        assert!(rt.find("ask-options").is_none());
        assert!(rt.find("ask-pill").is_none());
    }
}

#[test]
fn ask_card_blur_and_escape_collapse_but_a_draft_stays_open() {
    if in_parent("ask_card_blur_and_escape_collapse_but_a_draft_stays_open") {
        return;
    }
    for (mut rt, _) in ask_card_pages() {
        let rest = rect_of(&rt, "ask-pill");
        for escape in [false, true] {
            focus_ask_card(&mut rt);
            if escape {
                rt.key(Key::Escape.into());
            } else {
                rt.update(|_, tx| tx.blur());
            }
            rt.frame(0.0);
            assert!(!rt.state.question.focused);
            poll_ask_bar(&mut rt);
            assert_eq!(rect_of(&rt, "ask-pill"), rest);
            assert_eq!(rect_of(&rt, "ask-wrap"), rest);
        }
        focus_ask_card(&mut rt);
        rt.key(Key::Text("A draft".into()).into());
        settle_ask_bar(&mut rt);
        let card = rect_of(&rt, "ask-wrap");
        rt.update(|_, tx| tx.blur());
        rt.frame(0.0);
        poll_ask_bar(&mut rt);
        assert_eq!(rect_of(&rt, "ask-wrap"), card);
    }
}

#[test]
fn ask_card_keeps_recording_controls_and_the_live_transcript_rule() {
    if in_parent("ask_card_keeps_recording_controls_and_the_live_transcript_rule") {
        return;
    }
    for (mut rt, _) in ask_card_pages() {
        for (phase, keys) in [
            ("recording", &["meeting-pause"][..]),
            ("paused", &["meeting-generate", "meeting-resume"][..]),
        ] {
            rt.update(|s, _| {
                s.go_home();
                scene_live_dock(s, phase, false);
                s.hex.status = (phase == "recording").then(|| Ok(hex_engine_recording()));
            });
            settle_ask_bar(&mut rt);
            for &key in keys {
                if key == "meeting-generate" {
                    rt.update(|_, tx| tx.blur());
                    poll_ask_bar(&mut rt);
                }
                rt.update(|_, tx| tx.focus(key, true));
                rt.frame(0.0);
                assert!(element(&rt, key).focused, "{phase}: {key}");
                poll_ask_bar(&mut rt);
                let field = rect_of(&rt, "ask-field");
                if key == "meeting-generate" {
                    assert!(!rt.state.ask_open, "{phase}: {key} opened the card");
                    assert!(
                        rt.find("meeting-generate").is_some(),
                        "{phase}: {key} pill hidden while the card is closed"
                    );
                } else {
                    assert!(rt.state.ask_open);
                    if phase == "recording" {
                        assert!(
                            rt.find("meeting-generate").is_none(),
                            "{phase}: generate pill shown while recording"
                        );
                    } else {
                        assert!(
                            rt.find("meeting-generate").is_some(),
                            "{phase}: generate pill hidden while the card is open"
                        );
                        let pill = rect_of(&rt, "meeting-generate");
                        let card = rect_of(&rt, "ask-pill");
                        assert!(
                            pill[1] + pill[3] <= card[1] + 0.5,
                            "{phase}: generate pill covers the open card: {pill:?} vs {card:?}"
                        );
                    }
                    let lead = rect_of(&rt, key);
                    assert!(
                        rt.find("ask-bar-row").is_none(),
                        "{phase}: capsule sits inside the bar"
                    );
                    assert!(inside(lead, field));
                    assert!(lead[0] + lead[2] <= rect_of(&rt, "ask-input")[0]);
                }
                assert!(inside(rect_of(&rt, "ask-send"), field));
                let input = rect_of(&rt, "ask-input");
                assert!(input[2] >= 40.0);
                if phase == "recording" {
                    assert!(input[2] >= 90.0);
                }
            }
        }
        rt.update(|s, tx| {
            s.select(MEETING, tx);
            // The reading tab is outside the Ask card.
            s.meeting_ui.tabs = false;
        });
        settle_ask_bar(&mut rt);
        assert!(!rt.state.on_live());
        rt.update(|_, tx| tx.focus("segment0", true));
        rt.frame(0.0);
        poll_ask_bar(&mut rt);
        assert!(element(&rt, "segment0").focused);
        assert!(!rt.state.ask_open);
    }
}

#[test]
fn ask_card_fits_at_the_minimum_window_width_while_recording() {
    if in_parent("ask_card_fits_at_the_minimum_window_width_while_recording") {
        return;
    }
    let mut rt = ask_page_fixture((360.0, 480.0));
    rt.update(|s, _| {
        s.go_home();
        scene_live_dock(s, "recording", false);
        s.hex.status = Some(Ok(hex_engine_recording()));
    });
    settle_ask_bar(&mut rt);
    let (bar, field) = (rect_of(&rt, "ask-pill"), rect_of(&rt, "ask-field"));
    for key in ["ask-input", "ask-options", "ask-send"] {
        let control = rect_of(&rt, key);
        assert!(inside(control, field) && inside(control, bar), "{key}");
    }
    assert!(rect_of(&rt, "ask-input")[2] >= 40.0, "resting input");
    focus_ask_card(&mut rt);

    let field = rect_of(&rt, "ask-field");
    let card = rect_of(&rt, "ask-pill");
    assert_eq!(card[2], 271.0);
    for key in ["meeting-pause", "ask-input", "ask-options", "ask-send"] {
        let control = rect_of(&rt, key);
        assert!(control[2] > 0.0 && control[3] > 0.0, "{key} is empty");
        assert!(
            inside(control, field),
            "{key} extends outside the field: {control:?} vs {field:?}"
        );
        assert!(
            inside(control, card),
            "{key} extends outside the card: {control:?} vs {card:?}"
        );
    }
    let input = rect_of(&rt, "ask-input");
    assert!(input[2] >= 90.0, "compact input is usable: {input:?}");
}

#[test]
fn ask_card_fits_on_a_saved_paused_meeting_while_another_records() {
    if in_parent("ask_card_fits_on_a_saved_paused_meeting_while_another_records") {
        return;
    }
    let mut rt = ask_page_fixture((360.0, 480.0));
    rt.update(|s, tx| {
        super::live::parts_scene(s, "paused");
        s.select(MEETING, tx);
        s.meeting_ui.tabs = false;
        let mut status = hex_engine_recording();
        status.recording.as_mut().unwrap().id = Some("1800000000000-2".into());
        s.hex.status = Some(Ok(status));
    });
    settle_ask_bar(&mut rt);
    focus_ask_card(&mut rt);
    let field = rect_of(&rt, "ask-field");
    let generate = rect_of(&rt, "meeting-generate");
    assert!(bottom(generate) <= rect_of(&rt, "ask-wrap")[1] + 0.5);
    assert!(inside(rect_of(&rt, "ask-send"), field));
}

#[test]
fn ask_card_hover_does_not_take_keyboard_focus() {
    if in_parent("ask_card_hover_does_not_take_keyboard_focus") {
        return;
    }
    for (mut rt, _) in ask_card_pages() {
        focus_ask_card(&mut rt);
        rt.key(Key::Text("A".into()).into());
        rt.frame(0.0);
        for key in ["ask-options", "ask-pill", "ask-send"] {
            let (x, y) = rt.find(key).unwrap();
            rt.pointer_move(x, y);
            settle_ask_bar(&mut rt);
            assert!(rt.state.question.focused, "hovering {key}");
            rt.key(Key::Text("x".into()).into());
            rt.frame(0.0);
        }
        assert_eq!(rt.state.question.text, "Axxx");
    }
}

#[test]
fn ask_card_keeps_the_input_mounted_across_open_and_close() {
    if in_parent("ask_card_keeps_the_input_mounted_across_open_and_close") {
        return;
    }
    for (mut rt, _) in ask_card_pages() {
        let path = element(&rt, "ask-input").path;
        let rest = rect_of(&rt, "ask-pill");
        let caret = |rt: &Runtime<State>| (rt.state.question.anchor, rt.state.question.focus);
        rt.update(|_, tx| tx.focus("ask-input", true));
        settle_ask_bar(&mut rt);
        let before = caret(&rt);
        poll_ask_bar(&mut rt);
        assert_eq!(element(&rt, "ask-input").path, path);
        assert_eq!(caret(&rt), before);
        let draft = "A draft";
        rt.key(Key::Text(draft.into()).into());
        rt.frame(0.0);
        let typed = caret(&rt);
        assert_ne!(typed, before);
        rt.update(|_, tx| tx.blur());
        rt.frame(0.0);
        poll_ask_bar(&mut rt);
        assert_eq!(element(&rt, "ask-input").path, path);
        assert_eq!(caret(&rt), typed);
        rt.update(|_, tx| tx.focus("ask-input", true));
        rt.frame(0.0);
        rt.key(Key::End.into());
        for _ in draft.chars() {
            rt.key(Key::Backspace.into());
        }
        rt.frame(0.0);
        assert!(rt.state.question.text.is_empty());
        rt.update(|_, tx| tx.blur());
        rt.frame(0.0);
        poll_ask_bar(&mut rt);
        assert_eq!(rect_of(&rt, "ask-pill"), rest);
        assert_eq!(element(&rt, "ask-input").path, path);
        assert_eq!(caret(&rt), before);
    }
}

#[test]
fn ask_card_typing_keeps_the_scope_label_on_top_with_no_hint() {
    if in_parent("ask_card_typing_keeps_the_scope_label_on_top_with_no_hint") {
        return;
    }
    for (mut rt, _) in ask_card_pages() {
        focus_ask_card(&mut rt);
        rt.key(Key::Text("A draft".into()).into());
        rt.frame(0.0);
        settle_ask_bar(&mut rt);
        let card = element(&rt, "ask-wrap");
        assert_eq!(card.rect[3], MOTION_PILL_H);
        assert!(rt.find("ask-scope").is_none());
        assert_eq!(
            element(&rt, "ask-options").description.as_deref(),
            Some("All notes")
        );
        assert!(!element(&rt, "ask-send").inert);
        assert_no_ask_hint(&rt.elements());
    }
}

fn check_ask_scope_label(rt: &mut Runtime<State>, _wide: bool, want: &str) {
    focus_ask_card(rt);
    rt.frame(0.0);
    let card = element(rt, "ask-wrap");
    assert_eq!(card.rect[3], MOTION_PILL_H, "{want}");
    assert!(rt.find("ask-scope").is_none());
    let tree = rt.accessibility_tree();
    assert!(tree.nodes.iter().any(|(_, node)| {
        node.author_id() == Some("ask-options") && node.description() == Some(want)
    }));
    assert_no_ask_hint(&rt.elements());
}

#[test]
fn ask_card_scope_label_follows_the_page() {
    if in_parent("ask_card_scope_label_follows_the_page") {
        return;
    }
    let cells = [
        ((1334.0, 900.0), false),
        ((1334.0, 900.0), true),
        ((390.0, 844.0), false),
        ((390.0, 844.0), true),
    ];
    for (size, dark) in cells {
        let mut rt = ask_page_fixture(size);
        rt.set_system_dark(dark);
        let wide = rt.state.app_w.get() - super::nav::width(&rt.state) >= 600.0;
        rt.update(|s, _| s.go_home());
        settle_ask_bar(&mut rt);
        check_ask_scope_label(&mut rt, wide, "All notes");
        rt.update(|s, _| s.set_view(tasks::View::Tasks));
        settle_ask_bar(&mut rt);
        check_ask_scope_label(&mut rt, wide, "All notes");
        rt.update(|s, tx| {
            s.go_home();
            s.select(MEETING, tx);
        });
        settle_ask_bar(&mut rt);
        check_ask_scope_label(&mut rt, wide, "This meeting");
        rt.update(|s, _| {
            s.go_home();
            s.question = TextEdit::default();
            scene_live(s, "", &[]);
            s.hex.status = Some(Ok(hex_engine_recording()));
            use sidenote::hex_engine::{Feature, Support};
            let caps = [(Feature::RecordStop, Support::Supported)].into();
            s.hex_apply(hex::Msg::Caps("test".into(), Ok(caps)));
        });
        rt.frame(0.0);
        assert!(rt.state.ask_current_live());
        settle_ask_bar(&mut rt);
        check_ask_scope_label(&mut rt, wide, "This meeting");
        rt.update(|s, _| {
            super::companies::scene(s, 0, false, false);
        });
        settle_ask_bar(&mut rt);
        check_ask_scope_label(&mut rt, wide, "This company");
    }
}

#[test]
fn ask_card_focus_shows_quick_asks_and_more_on_every_page() {
    if in_parent("ask_card_focus_shows_quick_asks_and_more_on_every_page") {
        return;
    }
    quick_cases(|size, dark, open| {
        let rt = quick_fixture(size, dark, open);
        assert_eq!(key_count(&rt, "ask-prompt"), 0);
        assert!(rt.find("ask-chip-row").is_none());
        assert!(rt.find("ask-more-prompts").is_none());
        assert!(rt.find("ask-history").is_none());
        let card = rect_of(&rt, "ask-wrap");
        let field = rect_of(&rt, "ask-field");
        assert_eq!((card[3], bottom(card)), (MOTION_PILL_H, bottom(field)));
        let more = rect_of(&rt, "ask-options");
        assert!(inside(more, field));
        assert!(rt.find("ask-scope").is_none());
        let _ = (size, dark);
    });
}
#[test]
fn ask_card_chip_row_fits_at_every_width() {
    if in_parent("ask_card_chip_row_fits_at_every_width") {
        return;
    }
    for dark in [false, true] {
        for width in [1334.0, 900.0, 700.0, 390.0] {
            let height = if width == 390.0 { 844.0 } else { 900.0 };
            let rt = quick_fixture((width, height), dark, State::go_home);
            assert!(rt.find("ask-chip-row").is_none());
        }
        let rt = quick_fixture((1334.0, 900.0), dark, |s| s.meeting_ui.tabs = false);
        assert!(rt.find("ask-chip-row").is_none(), "520 reading dock");
    }
}

/// Memory's chips were cut to "What is in memo..." and its Undo toast sat on the dock.
#[test]
fn toast_floats_clear_of_the_ask_dock_on_the_inverse_ground() {
    if in_parent("toast_floats_clear_of_the_ask_dock_on_the_inverse_ground") {
        return;
    }
    let long = "Accepted 12 memories. 3 others changed while you were choosing, so they stay here.";
    for size in [(1320.0, 900.0), (360.0, 800.0)] {
        for dark in [false, true] {
            let mut rt = ask_memory_fixture(size);
            rt.set_system_dark(dark);
            rt.update(|s, _| {
                s.toast = Some((long.into(), Instant::now() + Duration::from_secs(600)));
                s.memory.bulk_toast_action = true;
            });
            settle_ask_bar(&mut rt);
            let p = theme::palette(dark);
            let toast = |rt: &Runtime<State>| {
                let shell = element(rt, "toast").path;
                rt.elements()
                    .into_iter()
                    .find(|e| e.path.starts_with(&shell) && e.fill == p.ink)
                    .expect("the toast sits on the page's ink")
            };
            let rest = toast(&rt).rect;
            assert!((size.1 - bottom(rest) - 96.0).abs() <= 1.0, "{rest:?}");
            assert!(
                rest[0] >= 0.0 && rest[0] + rest[2] <= size.0,
                "{size:?} {rest:?}"
            );
            let undo = element(&rt, "memory-bulk-toast-undo").rect;
            assert!(inside(undo, rest), "{size:?} undo {undo:?} toast {rest:?}");

            focus_ask_card(&mut rt);
            settle_ask_bar(&mut rt);
            let (lifted, card) = (toast(&rt).rect, rect_of(&rt, "ask-wrap"));
            assert!(
                bottom(lifted) <= card[1] - 8.0,
                "{size:?} toast {lifted:?} chips {card:?}"
            );

            rt.update(|s, _| {
                s.saved.messages = vec![Message {
                    role: "assistant".into(),
                    text: "A synthetic answer.".into(),
                    ..Default::default()
                }];
            });
            settle_ask_bar(&mut rt);
            let (lifted, thread) = (toast(&rt).rect, rect_of(&rt, "ask-thread"));
            assert!(
                bottom(lifted) <= thread[1] - 8.0 && lifted[1] >= 0.0,
                "{size:?} toast {lifted:?} thread {thread:?}"
            );
        }
    }
}

#[test]
fn generate_and_the_page_keep_clear_of_the_open_ask_chips() {
    if in_parent("generate_and_the_page_keep_clear_of_the_open_ask_chips") {
        return;
    }
    for size in [(1320.0, 900.0), (360.0, 800.0)] {
        let mut rt = ask_page_fixture(size);
        rt.update(|s, _| {
            s.go_home();
            scene_live_dock(s, "paused", false);
        });
        settle_ask_bar(&mut rt);
        let dock = |rt: &Runtime<State>| ["meeting-resume", "ask-pill"].map(|key| rect_of(rt, key));
        let closed = dock(&rt);
        focus_ask_card(&mut rt);
        settle_ask_bar(&mut rt);
        if size.0 > 600.0 {
            assert_eq!(dock(&rt), closed, "the open card moved the dock");
        }
        assert_eq!(key_count(&rt, "meeting-generate"), 1, "{size:?}");
        let (pill, card) = (rect_of(&rt, "meeting-generate"), rect_of(&rt, "ask-wrap"));
        assert!(
            (card[1] - bottom(pill) - 10.0).abs() <= 1.0,
            "{size:?} generate {pill:?} chips {card:?}"
        );

        let mut rt = ask_page_fixture(size);
        rt.update(|s, _| {
            s.meeting_ui.tabs = false;
            stay_on_meeting(s);
        });
        settle_ask_bar(&mut rt);
        for open in [false, true] {
            if open {
                focus_ask_card(&mut rt);
                settle_ask_bar(&mut rt);
            }
            let page = rect_of(&rt, "meeting-scroll");
            let top = rect_of(&rt, if open { "ask-wrap" } else { "ask-pill" })[1];
            assert!(
                top - bottom(page) >= 9.0,
                "{size:?} open={open} page {page:?} Ask top {top}"
            );
        }
    }
}

#[cfg(debug_assertions)]
#[test]
fn ask_card_quick_chip_press_sends_and_keeps_focus() {
    if in_parent("ask_card_quick_chip_press_sends_and_keeps_focus") {
        return;
    }
    *core::ask_session::STAND_IN.lock().unwrap() = Some(fake_helper);
    GATE.store(true, SeqCst);
    quick_cases(|size, dark, open| {
        let mut rt = quick_fixture(size, dark, open);
        tap(&mut rt, "ask-options");
        tap(&mut rt, "ask-options-prompts");
        let first = rt
            .elements()
            .into_iter()
            .find(|e| {
                !e.exiting
                    && e.key
                        .as_deref()
                        .is_some_and(|k| k.starts_with("ask-options-prompt-"))
            })
            .expect("first prompt in menu");
        let key = first.key.clone().unwrap();
        let prompt = first.label.clone().unwrap();
        tap(&mut rt, &key);
        assert_eq!(rt.state.saved.messages.last().unwrap().text, prompt);
        assert!(!rt.state.asks.is_empty());
        assert!(rt.state.question.focused && ask_editor(&rt).focused);
        poll_ask_bar(&mut rt);
        assert!(rt.state.ask_open && rect_of(&rt, "ask-pill")[3] == MOTION_PILL_H);
    });
}
#[test]
fn ask_card_more_menu_lists_the_rest_scope_and_all_prompts() {
    if in_parent("ask_card_more_menu_lists_the_rest_scope_and_all_prompts") {
        return;
    }
    size_theme(|size, dark| {
        for keyboard in [false, true] {
            let mut rt = quick_fixture(size, dark, State::go_home);
            if keyboard {
                rt.update(|_, tx| tx.focus("ask-options", true));
                rt.frame(0.0);
                rt.key(Key::Enter.into());
                rt.frame(0.2);
            } else {
                tap(&mut rt, "ask-options");
            }
            let menu = rect_of(&rt, "ask-options-menu");
            assert!(bottom(menu) <= rect_of(&rt, "ask-options")[1] + 0.5);
            assert!(rt.find("ask-options-all-meetings").is_some());
            assert!(rt.find("ask-options-this-meeting").is_none());
            assert!(rt.find("ask-options-model").is_some());
            assert!(rt.find("ask-options-mode").is_some());
            assert!(rt.find("ask-options-prompts").is_some());
            assert!(rt.find("ask-options-history").is_some());
            assert!(!element(&rt, "ask-options-history").focusable);
            tap(&mut rt, "ask-options-prompts");
            let got = rt
                .elements()
                .into_iter()
                .filter(|e| !e.exiting && e.role.starts_with("menuitem"))
                .filter_map(|e| e.label)
                .collect::<Vec<_>>()
                .join("|");
            let want = core::ask_all::SUGGESTIONS.join("|");
            assert_eq!(got, want + "|All prompts");
            assert!(rt.find("ask-options-connection").is_none());
            if keyboard {
                rt.key(Key::Escape.into());
                rt.frame(0.2);
                assert!(rt.find("ask-prompts-menu").is_none());
                assert!(element(&rt, "ask-options").focused);
            } else {
                rt.key(Key::Text("x".into()).into());
                rt.frame(0.0);
                poll_ask_bar(&mut rt);
                assert_eq!(rt.state.question.text, "x");
                assert!(rt.find("ask-prompts-menu").is_none() && ask_editor(&rt).focused);
            }
        }
    });
}
#[test]
fn ask_card_empty_focus_adds_no_second_prompt_chip() {
    if in_parent("ask_card_empty_focus_adds_no_second_prompt_chip") {
        return;
    }
    quick_cases(|size, dark, open| {
        let mut rt = ask_cell(size, dark, open);
        assert_eq!(key_count(&rt, "ask-prompt"), 0);
        assert!(rt.find("ask-quick-0").is_none());
        focus_ask_card(&mut rt);
        assert_eq!(key_count(&rt, "ask-prompt"), 0);
        assert!(rt.find("ask-quick-0").is_none());
    });
}

#[test]
fn ask_has_no_fade_overlay_on_any_page() {
    if in_parent("ask_has_no_fade_overlay_on_any_page") {
        return;
    }
    fade_page_cases(|mut rt, _, scroll| {
        for open in [false, true] {
            if open {
                focus_ask_card(&mut rt);
                settle_ask_bar(&mut rt);
            }
            assert!(rt.find("ask-fade").is_none(), "{scroll} open={open}");
            assert!(rt.find("ask-fade-anchor").is_none(), "{scroll} open={open}");
        }
    });
}

fn assert_last_row_clear(rt: &mut Runtime<State>, scroll: &'static str) {
    for open in [false, true] {
        if open {
            focus_ask_card(rt);
        }
        rt.update(|_, tx| tx.scroll_to_y(scroll, 10_000.0));
        settle_ask_bar(rt);
        // The open card rises above the pill; rows must clear whichever is on screen.
        let bar_top = rect_of(rt, if open { "ask-wrap" } else { "ask-pill" })[1];
        let last = last_scroll_text_bottom(rt, scroll);
        assert!(
            last <= bar_top + 1.0,
            "last row bottom {last} crosses the Ask bar top {bar_top} on {scroll} (open={open})"
        );
    }
}

#[test]
fn ask_last_row_clears_the_pill_at_the_end_of_scroll() {
    if in_parent("ask_last_row_clears_the_pill_at_the_end_of_scroll") {
        return;
    }
    fade_page_cases(|mut rt, _, scroll| assert_last_row_clear(&mut rt, scroll));
    size_theme(|size, dark| {
        let mut rt = ask_page_fixture_env(size, Env::new(dark, 1.0));
        open_fade_page(&mut rt, State::open_check, false);
        assert_last_row_clear(&mut rt, "check-scroll");
    });
}

#[test]
fn ask_last_row_clears_the_pill_on_the_wide_diary_rail() {
    if in_parent("ask_last_row_clears_the_pill_on_the_wide_diary_rail") {
        return;
    }
    for dark in [false, true] {
        let mut rt = ask_page_fixture_env((1334.0, 900.0), Env::new(dark, 1.0));
        open_fade_page(&mut rt, State::open_check, false);
        rt.update(|s, _| {
            let due = s.check.today.format("%Y-%m-%d").to_string();
            for n in 0..8 {
                s.tasks.overrides.manual.push(core::ManualTask {
                    id: format!("fade-rail-due-{n}"),
                    task: format!("Follow up on rail item {n}"),
                    due: Some(due.clone()),
                    mine: Some(true),
                    ..core::ManualTask::default()
                });
            }
            for n in 0..4 {
                s.tasks.overrides.manual.push(core::ManualTask {
                    id: format!("fade-rail-waiting-{n}"),
                    task: format!("Wait on rail reply {n}"),
                    status: Some(core::TaskStatus::Waiting),
                    waiting_on: Some(core::WaitingOn {
                        task_id: None,
                        text: Some("Paper review".into()),
                    }),
                    mine: Some(true),
                    ..core::ManualTask::default()
                });
            }
            for n in 0..3 {
                s.memory.proposals.push(
                    serde_json::from_value(serde_json::json!({
                        "id": format!("fade-rail-proposal-{n}"),
                        "op": "add",
                        "text": format!("Synthetic rail proposal {n}"),
                        "sources": [],
                        "rationale": "Synthetic evidence for the fade fixture.",
                        "status": "pending",
                        "created_at": "2026-11-11T08:00:00Z",
                    }))
                    .unwrap(),
                );
            }
            let t = &mut s.tasks;
            t.all = core::build_tasks(
                &s.meetings,
                &t.pipeline,
                &t.projects,
                &t.overrides,
                &t.checked,
            );
            t.items_changed();
        });
        assert!(
            rt.find("diary-rail-scroll").is_some(),
            "wide diary shows the rail"
        );
        assert_last_row_clear(&mut rt, "diary-rail-scroll");
    }
}

#[test]
fn ask_fade_stays_off_unpadded_pages() {
    if in_parent("ask_fade_stays_off_unpadded_pages") {
        return;
    }
    let pages: [FadePage; 3] = [
        (stay_on_meeting, "Meeting"),
        (State::open_people, "People"),
        (State::open_memory, "Memory"),
    ];
    size_theme(|size, dark| {
        for (open, name) in pages {
            let mut rt = ask_page_fixture_env(size, Env::new(dark, 1.0));
            rt.update(|s, _| open(s));
            settle_ask_bar(&mut rt);
            assert!(rt.find("ask-fade").is_none(), "{name} rest");
            focus_ask_card(&mut rt);
            settle_ask_bar(&mut rt);
            assert!(rt.find("ask-fade").is_none(), "{name} open");
        }
    });
}

#[rustfmt::skip]
#[test]
fn ask_motion_card_grows_from_the_bottom_edge() {
    if in_parent("ask_motion_card_grows_from_the_bottom_edge") { return; }
    for (mut rt, p) in ask_card_pages() {
        let rest = presented_rect(&rt, "ask-pill");
        let (card_height, card_radius) = focused_card_geometry(&rt);
        press_ask_input_for_motion(&mut rt);
        let frames = motion_frames(&mut rt, |rt| {
            assert_eq!(presented_rect(rt, "ask-pill"), rest);
            let wrap = element(rt, "ask-wrap");
            (wrap.rect, wrap.radius, rt.presented_pose("ask-wrap").unwrap().shadows().len())
        });
        assert_eq!((card_height, card_radius), (MOTION_PILL_H, 24.0));
        for frame in &frames {
            assert_eq!(frame.0[3], MOTION_PILL_H, "the bar keeps its height {frame:?}");
            assert_eq!(frame.1, 24.0, "the bar keeps its radius {frame:?}");
            assert_eq!(frame.2, 0, "ask-wrap carries no shadow {frame:?}");
            assert!((bottom(frame.0) - bottom(rest)).abs() <= 1.0, "bottom edge {frame:?}");
        }
        settle_ask_bar(&mut rt);
        let focus_ring = p.accent;
        assert_ask_bar_edge(&rt, focus_ring, 1.0, None, p);
        assert!((bottom(presented_rect(&rt, "ask-pill")) - bottom(rest)).abs() <= 1.0);
    }
}

#[rustfmt::skip]
#[test]
fn ask_motion_idle_frames_stop_after_settle() {
    if in_parent("ask_motion_idle_frames_stop_after_settle") { return; }
    for (mut rt, p) in ask_card_pages() {
        press_ask_input_for_motion(&mut rt);
        rt.key(Key::Text("A".into()).into());
        let mut frames = 0;
        let mut send_changed = false;
        while rt.frame(1.0 / 60.0) {
            frames += 1;
            if element(&rt, "ask-send").fill != p.chip {
                send_changed = true;
            }
            assert!(frames < 120, "ask card still animating after {frames} frames");
        }
        assert!(frames > 0 && send_changed, "typing must animate send paint before settling");
        let rested = presented_rect(&rt, "ask-wrap");
        for _ in 0..30 {
            assert!(!rt.frame(1.0 / 60.0), "idle ask card keeps requesting frames");
        }
        assert_eq!(presented_rect(&rt, "ask-wrap"), rested);
    }
}

#[rustfmt::skip]
#[test]
fn ask_motion_reduced_idle_frames_stop_at_once() {
    if in_parent("ask_motion_reduced_idle_frames_stop_at_once") { return; }
    for (mut rt, _) in ask_card_pages() {
        rt.set_system_reduced_motion(true);
        settle_ask_bar(&mut rt);
        press_ask_input_for_motion(&mut rt);
        rt.frame(0.0);
        let mut frames = 0;
        while rt.frame(1.0 / 60.0) {
            frames += 1;
            assert!(frames < 120, "reduced ask card still animating after {frames} frames");
        }
        assert_eq!(frames, 0, "reduced-motion frames must stop at once");
        for _ in 0..30 {
            assert!(!rt.frame(1.0 / 60.0), "reduced ask card keeps requesting frames");
        }
    }
}

#[rustfmt::skip]
#[test]
fn ask_motion_blur_reverses_in_140ms() {
    if in_parent("ask_motion_blur_reverses_in_140ms") { return; }
    for (mut rt, _) in ask_card_pages() {
        let rest = presented_rect(&rt, "ask-pill");
        focus_ask_card(&mut rt);
        let open = presented_rect(&rt, "ask-wrap");
        assert_eq!(open[3], MOTION_PILL_H, "the open surface is the one-row bar");
        blur_ask_input_for_motion(&mut rt);
        let frames = motion_frames(&mut rt, |rt| ask_wrap_rect(rt, rest));
        for frame in &frames {
            assert_eq!(frame[3], MOTION_PILL_H, "height stays fixed {frame:?}");
            assert!((bottom(*frame) - bottom(rest)).abs() <= 1.0, "bottom edge {frame:?}");
        }
        assert!((frames[4][3] - rest[3]).abs() <= 1.0, "back by 200 ms: {frames:?}");
        settle_ask_bar(&mut rt);
        assert_eq!(presented_rect(&rt, "ask-pill"), rest);
    }
}

#[rustfmt::skip]
#[test]
fn ask_motion_typing_collapses_chips_and_enables_send_at_once() {
    if in_parent("ask_motion_typing_collapses_chips_and_enables_send_at_once") { return; }
    for (mut rt, p) in ask_card_pages() {
        focus_ask_card(&mut rt);
        rt.key(Key::Text("A".into()).into());
        rt.frame(0.0);
        let more = element(&rt, "ask-options");
        assert!(!element(&rt, "ask-send").inert, "eligibility is synchronous");
        assert!(rt.find("ask-quick-0").is_none());
        assert!(!more.inert && !more.exiting && more.opacity == 1.0, "Options stays available");
        rt.frame(0.064);
        let mid = element(&rt, "ask-send").fill;
        assert_ne!(mid, p.chip, "send paint has started: {mid:?}");
        assert_ne!(mid, p.button_fill, "send paint has not landed: {mid:?}");
        rt.frame(0.064);
        assert_ne!(element(&rt, "ask-send").fill, p.chip, "send paint keeps moving toward active");
        settle_ask_bar(&mut rt);
        assert_ask_button_paint(&rt, "ask-send", p.button_fill, p.button_ink);
    }
}

#[rustfmt::skip]
#[test]
fn ask_motion_hover_preserves_keyboard_focus() {
    if in_parent("ask_motion_hover_preserves_keyboard_focus") { return; }
    for (mut rt, _) in ask_card_pages() {
        press_ask_input_for_motion(&mut rt);
        rt.frame(0.064);
        for key in ["ask-options", "ask-pill", "ask-send"] {
            let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
            rt.pointer_move(x, y);
            rt.frame(0.016);
            rt.key(Key::Text("x".into()).into());
            rt.frame(0.0);
            assert!(ask_editor(&rt).focused, "{key} hover kept keyboard focus");
        }
        assert_eq!(rt.state.question.text, "xxx");
    }
}

#[rustfmt::skip]
#[test]
fn ask_motion_focus_reversal_is_continuous() {
    if in_parent("ask_motion_focus_reversal_is_continuous") { return; }
    for (mut rt, _) in ask_card_pages() {
        let rest = presented_rect(&rt, "ask-pill");
        let card_height = focused_card_geometry(&rt).0;
        press_ask_input_for_motion(&mut rt);
        rt.frame(0.064);
        let last = presented_rect(&rt, "ask-wrap");
        assert_eq!(last[3], card_height, "reversal starts at the fixed bar height {last:?}");
        blur_ask_input_for_motion(&mut rt);
        let frames = motion_frames(&mut rt, |rt| ask_wrap_rect(rt, rest));
        assert_eq!(frames[0][3], last[3], "the reversal starts where the open was drawn: {last:?} then {frames:?}");
        for frame in frames {
            assert_eq!(frame[3], MOTION_PILL_H, "the reversal keeps the one-row height {frame:?}");
            assert!((bottom(frame) - bottom(rest)).abs() <= 1.0, "bottom edge {frame:?}");
        }
        settle_ask_bar(&mut rt);
        assert_eq!(presented_rect(&rt, "ask-pill"), rest);
    }
}

#[rustfmt::skip]
#[test]
fn ask_motion_reduced_card_lands_at_once() {
    if in_parent("ask_motion_reduced_card_lands_at_once") { return; }
    for (mut rt, p) in ask_card_pages() {
        rt.set_system_reduced_motion(true);
        settle_ask_bar(&mut rt);
        let rest = presented_rect(&rt, "ask-pill");
        let closed_pill = element(&rt, "ask-pill").fill;
        let closed_field = element(&rt, "ask-field").fill;
        press_ask_input_for_motion(&mut rt);
        rt.frame(0.0);
        assert_eq!(element(&rt, "ask-pill").fill, p.card, "reduced pill stays card fill");
        assert_eq!(element(&rt, "ask-field").fill, closed_field, "field paint stays unchanged");
        let frames = motion_frames(&mut rt, |rt| ask_wrap_rect(rt, rest));
        for frame in frames {
            assert_eq!(frame[3], MOTION_PILL_H, "the bar stays 48 high");
            assert!((bottom(frame) - bottom(rest)).abs() <= 1.0, "bottom edge {frame:?}");
        }
        blur_ask_input_for_motion(&mut rt);
        rt.frame(0.0);
        assert_eq!(element(&rt, "ask-pill").fill, closed_pill, "reduced blur lands pill paint");
        assert_eq!(element(&rt, "ask-field").fill, closed_field, "reduced blur lands field paint");
        press_ask_input_for_motion(&mut rt);
        rt.frame(0.0);
        rt.key(Key::Text("A".into()).into());
        rt.frame(0.0);
        assert!(!element(&rt, "ask-send").inert);
        assert_eq!(element(&rt, "ask-send").fill, p.button_fill, "reduced paint lands at once");
        assert!(rt.find("ask-quick-0").is_none());
    }
}

#[test]
fn ask_bar_typing_turns_send_active() {
    on_ask_bar_pages("ask_bar_typing_turns_send_active", |rt, p| {
        rt.update(|s, _| s.question = TextEdit::new("x"));
        rt.frame(0.0);
        assert!(!element(rt, "ask-send").inert);
        settle_ask_bar(rt);
        assert_ask_button_paint(rt, "ask-send", p.button_fill, p.button_ink);
        rt.update(|s, _| s.question = TextEdit::new(" 	 "));
        rt.frame(0.0);
        assert!(element(rt, "ask-send").inert);
        settle_ask_bar(rt);
        assert_ask_button_paint(rt, "ask-send", p.chip, p.faint);
    });
}

#[test]
fn ask_timer_ticks_leave_live_status_unchanged() {
    on_ask_bar_pages("ask_timer_ticks_leave_live_status_unchanged", |rt, _| {
        begin_ask_bar_run(rt);
        let step = AskProgress::Tool {
            name: "Read".into(),
        };
        progress_ask_bar(rt, step);
        let live_labels = |rt: &Runtime<State>| {
            rt.accessibility_tree()
                .nodes
                .into_iter()
                .filter_map(|(_, node)| node.live().and(node.label()).map(str::to_owned))
                .collect::<Vec<_>>()
        };
        let before = live_labels(rt);
        assert!(before.iter().any(|label| label == "Using Read..."));
        rt.update(|s, _| {
            let key = s.ask_key();
            s.asks.get_mut(&key).unwrap().started -= Duration::from_secs(60);
        });
        settle_ask_bar(rt);
        assert_eq!(live_labels(rt), before);
        let mut text = rt.elements().into_iter().filter_map(|el| el.text);
        assert!(text.any(|label| label.starts_with("Thinking, 1 min")));
    });
}

#[test]
fn ask_bar_sending_swaps_send_for_stop() {
    on_ask_bar_pages("ask_bar_sending_swaps_send_for_stop", |rt, p| {
        assert!(rt.find("ask-send").is_some());
        begin_ask_bar_run(rt);
        assert!(rt.find("ask-send").is_none());
        assert_eq!(element(rt, "ask-stop").label.as_deref(), Some("Stop"));
        assert_ask_button_paint(rt, "ask-stop", p.chip, p.ink);
        assert!(rt.find("ask-progress").is_some());
        assert_ask_bar_edge(rt, rune::Color::TRANSPARENT, 0.0, Some((2.0, 12.0)), p);
    });
}

#[test]
fn ask_bar_streaming_shows_answer_above_a_still_pill() {
    on_ask_bar_pages(
        "ask_bar_streaming_shows_answer_above_a_still_pill",
        |rt, p| {
            begin_ask_bar_run(rt);
            let pill = rect_of(rt, "ask-pill");
            progress_ask_bar(
                rt,
                AskProgress::Text {
                    text: PARTIAL_ANSWER.into(),
                },
            );
            assert_rendered(rt, PARTIAL_ANSWER, true);
            assert!(rt.find("ask-note").is_none());
            let [_, y, _, h] = rect_of(rt, "all-msg-0");
            assert!(y + h <= pill[1]);
            assert_eq!(rt.presented("ask-pill").unwrap().0, pill);
            assert!(rt.find("ask-stop").is_some());
            assert_ask_bar_edge(rt, rune::Color::TRANSPARENT, 0.0, Some((2.0, 12.0)), p);
        },
    );
}

#[test]
fn ask_bar_done_has_no_disclaimer() {
    on_ask_bar_pages("ask_bar_done_has_no_disclaimer", |rt, p| {
        begin_ask_bar_run(rt);
        let (tx, rx) = mpsc::channel();
        tx.send(Ok(PARTIAL_ANSWER.into())).unwrap();
        let key = rt.state.ask_key();
        rt.state.asks.get_mut(&key).unwrap().rx = rx;
        progress_ask_bar(rt, AskProgress::Finished);
        assert!(rt.find("ask-stop").is_none());
        assert!(element(rt, "ask-send").inert);
        assert!(rt.find("ask-note").is_none());
        assert_rendered(rt, PARTIAL_ANSWER, true);
        assert_ask_bar_edge(rt, rune::Color::TRANSPARENT, 0.0, Some((2.0, 12.0)), p);
        rt.update(|s, _| s.clear_thread());
    });
}

#[test]
fn ask_bar_error_rings_the_pill_in_warn() {
    on_ask_bar_pages("ask_bar_error_rings_the_pill_in_warn", |rt, p| {
        tap(rt, "ask-input");
        poll_ask_bar(rt);
        begin_ask_bar_run(rt);
        let message = "Synthetic answer failed.";
        progress_ask_bar(
            rt,
            AskProgress::Failed {
                message: message.into(),
            },
        );
        assert!(rt.state.ask_open);
        assert_rendered(rt, "Could not answer.", true);
        assert_rendered(rt, message, true);
        let banner = element(rt, "ask-answer-error");
        assert_eq!(banner.role, "alert");
        assert_eq!(banner.fill, p.warnbg);
        assert_ask_error_name(rt, message);
        assert_ask_bar_edge(rt, p.warn, 1.0, Some((2.0, 12.0)), p);
    });
}

fn assert_ask_error_name(rt: &Runtime<State>, detail: &str) {
    let tree = rt.accessibility_tree();
    let alert = tree
        .nodes
        .iter()
        .map(|(_, node)| node)
        .find(|node| node.author_id() == Some("ask-answer-error"))
        .unwrap();
    assert_eq!(alert.role(), rune::rune_a11y::Role::Alert);
    assert_eq!(
        alert.label(),
        Some(format!("Could not answer. {detail}").as_str())
    );
}

#[cfg(debug_assertions)]
#[test]
fn ask_error_actions_fit_beside_the_transcript_and_the_tasks_pane() {
    if in_parent("ask_error_actions_fit_beside_the_transcript_and_the_tasks_pane") {
        return;
    }
    *core::ask_session::STAND_IN.lock().unwrap() = Some(fake_helper);
    GATE.store(true, SeqCst);
    let size = (1320.0, 900.0);
    for reading in [true, false] {
        let mut rt = if reading {
            page_with_cited_point_at(size)
        } else {
            ask_page_fixture(size)
        };
        wait_for_memory_startup(&mut rt);
        rt.set_system_reduced_motion(true);
        CODEX_FAILS.store(true, SeqCst);
        rt.update(|s, _| {
            scene_agents(s, ALL_AGENTS);
            s.runner = Some("Codex".into());
            if reading {
                s.meeting_ui.tabs = false;
                s.toggle_transcript();
            } else {
                s.set_view(tasks::View::Tasks);
                s.tasks.layout = core::TasksLayout::List;
                s.open_add();
            }
            s.ask_open = true;
            s.send(STOP_QUESTION);
        });
        let scope = rt.state.ask_key();
        finish_answer_in_scope(&mut rt, &scope);
        settle_ask_bar(&mut rt);
        let error = rt.state.ask_errors[&scope].clone();
        assert!(error.contains("Codex is not available"), "{error}");
        assert!(rt.state.saved.messages.is_empty());

        if reading {
            assert!(rt.state.meeting_tab == meeting::Tab::Transcript);
            let thread = rect_of(&rt, "ask-thread");
            let scroll = rect_of(&rt, "thread-scroll");
            let transcript = rect_of(&rt, "transcript-scroll");
            // Remove the measured error height, then budget for main's one-line error,
            // the action row, spacing and the transcript's 56 px minimum, with 4 px to spare.
            let main_error = 16.0 + rect_of(&rt, "ask-retry")[3] + 6.0 + 8.0 + 4.0;
            let chrome = scroll[1] - thread[1];
            let short = (size.1 - transcript[3] - thread[3] + chrome + main_error + 60.0).ceil();
            assert!(
                short < 600.0,
                "expected a short Reading viewport, got {short}"
            );
            rt.set_viewport((size.0, short), 1.0);
            settle_ask_bar(&mut rt);
            assert!(rect_of(&rt, "transcript-scroll")[3] >= 56.0);
        } else {
            assert_eq!(rect_of(&rt, "tasks-panel")[2], 372.0);
        }

        let thread = element(&rt, "ask-thread");
        assert!(thread.opacity > 0.99 && !thread.inert, "{thread:?}");
        for key in ["ask-answer-error", "ask-retry", "ask-error-model"] {
            let control = element(&rt, key);
            assert!(control.opacity > 0.99 && !control.inert, "{control:?}");
            assert!(
                control.visible[2] > 0.0 && control.visible[3] > 0.0,
                "{control:?}"
            );
            assert_eq!(control.visible, control.rect, "{key} is clipped");
            assert!(inside(control.rect, thread.rect), "{key} is outside Ask");
        }
        assert_ask_error_name(&rt, &error);
        let tree = rt.accessibility_tree();
        for (key, name) in [
            ("ask-retry", "Try again"),
            ("ask-error-model", "Choose a model"),
        ] {
            assert!(tree.nodes.iter().any(|(_, node)| {
                node.author_id() == Some(key)
                    && node.role() == rune::rune_a11y::Role::Button
                    && node.label() == Some(name)
            }));
        }

        CODEX_FAILS.store(false, SeqCst);
        tap(&mut rt, "ask-retry");
        assert!(rt.state.asks.contains_key(&scope));
        finish_answer_in_scope(&mut rt, &scope);
        let [question, answer] = rt.state.saved.messages.as_slice() else {
            panic!("expected one question and one answer");
        };
        assert_eq!(question.text, STOP_QUESTION);
        assert_eq!(answer.text, "answer from Codex");
    }
}

#[test]
fn ask_answer_states_fit_with_the_sidebar_docked_and_folded() {
    if in_parent("ask_answer_states_fit_with_the_sidebar_docked_and_folded") {
        return;
    }
    let mut rt = ask_page_fixture((1320.0, 900.0));
    rt.update(|s, _| s.go_home());

    let check_widths = |rt: &mut Runtime<State>, key| {
        for width in [1320.0, 900.0, 820.0, 640.0, 360.0] {
            rt.set_viewport((width, 900.0), 1.0);
            for open in [true, false] {
                rt.update(|s, _| s.sidebar_open.set(open));
                settle_ask_bar(rt);
                assert_eq!(rt.state.sidebar_docked(), open && width >= NARROW);
                let state = presented_rect(rt, key);
                assert!(
                    state[2] > 0.0
                        && state[3] > 0.0
                        && inside(state, presented_rect(rt, "ask-thread")),
                    "{key} must fit in Ask at {width} px with sidebar open = {open}"
                );
            }
        }
    };

    begin_ask_bar_run(&mut rt);
    assert!(rt.find("loading-spinner").is_some());
    check_widths(&mut rt, "ask-progress");
    rt.set_system_reduced_motion(true);
    settle_ask_bar(&mut rt);
    assert!(rt.find("loading-spinner").is_none());
    assert!(rt.find("ask-stop").is_some());

    progress_ask_bar(
        &mut rt,
        AskProgress::Failed {
            message: "The selected model could not read the notes. Choose a model and try again."
                .into(),
        },
    );
    check_widths(&mut rt, "ask-answer-error");
}

const QUIET_ASK_SIZES: [(f32, f32); 2] = [DEFAULT_SIZE, (390.0, 844.0)];
const ASK_MENU_TRIGGERS: [(&str, &str); 2] = [
    ("ask-options", "ask-options-menu"),
    ("ask-options", "ask-model-picker-menu"),
];

fn quiet_ask_home(size: (f32, f32), dark: bool) -> Runtime<State> {
    let mut rt = ask_cell(size, dark, State::go_home);
    rt.update(|s, _| {
        // Opening the model picker reloads runners from disk.
        let mut runner = s
            .runners
            .iter()
            .find(|r| r.name == "Codex")
            .unwrap()
            .clone();
        let mut executable = core::state_dir().join("codex");
        if cfg!(windows) {
            executable.set_extension("exe");
        }
        if !executable.is_file() {
            std::fs::hard_link(std::env::current_exe().unwrap(), &executable).unwrap();
        }
        runner.program = executable.to_str().unwrap().to_owned();
        std::fs::write(
            core::state_dir().join("runners.json"),
            serde_json::to_vec(&[runner]).unwrap(),
        )
        .unwrap();
        s.reload_runners();
    });
    settle_ask_bar(&mut rt);
    rt
}

fn home_page_patch(rt: &Runtime<State>, size: (f32, f32)) -> Vec<u8> {
    use rune::render::cpu_boot::{Scene, Target, paint};

    let [x, y, w, h] = element(rt, "home-greeting").visible;
    let left = x.ceil() as usize;
    let top = y.ceil() as usize;
    let right = ((x + w).floor() as usize).min(left + 48);
    let bottom = (y + h).floor() as usize;
    assert!(
        left < right && top < bottom,
        "Home greeting must be visible"
    );
    for key in [
        "ask-fade",
        "ask-pill",
        "ask-options-menu",
        "ask-model-picker-menu",
    ] {
        if let Some(([overlay_x, overlay_y, _, _], _)) = rt.presented(key) {
            assert!(
                right as f32 + 32.0 < overlay_x || bottom as f32 + 32.0 < overlay_y,
                "page patch near {key}"
            );
        }
    }

    let (width, height) = (size.0 as u32, size.1 as u32);
    let scene = Scene::new(
        &rt.instances,
        &rt.text.atlas,
        &rt.images,
        (width, height),
        rt.clear_color(),
    );
    let mut pixels = vec![0; width as usize * height as usize * 4];
    paint(&scene, &mut Target::new(&mut pixels, width, height), 1).unwrap();
    (top..bottom)
        .flat_map(|y| {
            let row = y * width as usize;
            pixels[(row + left) * 4..(row + right) * 4].iter().copied()
        })
        .collect()
}

#[test]
fn ask_focus_and_ask_menus_leave_page_paint_unchanged() {
    if in_parent("ask_focus_and_ask_menus_leave_page_paint_unchanged") {
        return;
    }
    for size in QUIET_ASK_SIZES {
        for dark in [false, true] {
            let mut rt = quiet_ask_home(size, dark);
            let resting = home_page_patch(&rt, size);
            focus_ask_card(&mut rt);
            assert!(rt.state.ask_open);
            assert_eq!(
                home_page_patch(&rt, size),
                resting,
                "{size:?} dark={dark} focus"
            );

            for (trigger, menu) in ASK_MENU_TRIGGERS {
                tap(&mut rt, trigger);
                if menu == "ask-model-picker-menu" {
                    tap(&mut rt, "ask-options-model");
                }
                settle_ask_bar(&mut rt);
                rt.frame(0.5);
                let panel = element(&rt, menu);
                assert!(panel.opacity > 0.99 && panel.visible[3] > 0.0);
                assert_eq!(
                    home_page_patch(&rt, size),
                    resting,
                    "{size:?} dark={dark} {menu}"
                );
                rt.key(Key::Escape.into());
                settle_ask_bar(&mut rt);
            }

            // A scrim in the page color still covers the greeting's text.
            let opaque = theme::palette(dark).bg;
            rt.instances.push(rune::render::Instance {
                rect: [0.0, 0.0, size.0, size.1],
                radii: [0.0; 4],
                fill: opaque.premul_srgb(1.0),
                border: [0.0; 4],
                params: [0.0, rune::render::KIND_RECT, 0.0, 0.0],
                uv: [0.0; 4],
                clip: rune::render::NO_CLIP,
                fade: [0; 4],
            });
            assert_ne!(
                home_page_patch(&rt, size),
                resting,
                "opaque page-colored scrim must change the greeting at {size:?} dark={dark}"
            );
        }
    }
}

fn is_ask_prompt_control(key: &str) -> bool {
    matches!(
        key,
        "ask-prompt" | "ask-chip-row" | "ask-more-prompts" | "ask-history"
    ) || key.starts_with("ask-quick-")
}

#[test]
fn ask_rest_has_no_visible_or_accessible_prompts_on_every_page() {
    if in_parent("ask_rest_has_no_visible_or_accessible_prompts_on_every_page") {
        return;
    }
    let other_pages: [fn(&mut State); 6] = [
        State::go_home,
        State::go_meetings,
        stay_on_meeting,
        |s| s.meeting_ui.tabs = false,
        |s| companies::scene(s, 0, false, false),
        |s| {
            s.live = Some(live::Live::scene(live::Phase::Recording, None));
            s.open_live();
        },
    ];
    for size in QUIET_ASK_SIZES {
        for dark in [false, true] {
            for open in other_pages
                .into_iter()
                .chain(ASK_PAGES.map(|(open, _, _)| open))
            {
                let rt = ask_cell(size, dark, open);
                assert_eq!(rect_of(&rt, "ask-pill")[3], 48.0);
                assert!(rt.find("ask-prompt").is_none());
                assert!(rt.find("ask-chip-row").is_none());
                assert!(rt.find("ask-options").is_some());
                assert!(rt.find("ask-scope").is_none());
                for chip in rt
                    .elements()
                    .into_iter()
                    .filter(|e| e.key.as_deref().is_some_and(is_ask_prompt_control))
                {
                    assert!(
                        chip.inert && chip.opacity == 0.0 && chip.visible[2] == 0.0,
                        "{chip:?}"
                    );
                }
                for (_, node) in rt.accessibility_tree().nodes {
                    assert!(!node.author_id().is_some_and(is_ask_prompt_control));
                    assert!(!node.label().is_some_and(|label| {
                        label.starts_with("Ask: ") || label == "Ask options"
                    }));
                }
            }
        }
    }
}

#[test]
fn ask_menu_transparent_dismissal_keeps_escape_and_focus_return() {
    if in_parent("ask_menu_transparent_dismissal_keeps_escape_and_focus_return") {
        return;
    }
    for size in QUIET_ASK_SIZES {
        for dark in [false, true] {
            let mut rt = quiet_ask_home(size, dark);
            focus_ask_card(&mut rt);
            for (trigger, menu) in ASK_MENU_TRIGGERS {
                for outside in [true, false] {
                    rt.update(|_, tx| tx.focus(trigger, true));
                    rt.frame(0.0);
                    assert!(element(&rt, trigger).focused);
                    if outside {
                        tap(&mut rt, trigger);
                    } else {
                        rt.key(Key::Text(" ".into()).into());
                    }
                    if menu == "ask-model-picker-menu" {
                        if outside {
                            tap(&mut rt, "ask-options-model");
                        } else {
                            rt.frame(0.2);
                            rt.key(Key::Down.into());
                            rt.key(Key::Enter.into());
                        }
                    }
                    settle_ask_bar(&mut rt);
                    rt.frame(0.5);
                    let panel = element(&rt, menu);
                    assert!(
                        panel.opacity > 0.99 && !panel.inert,
                        "{size:?} dark={dark} outside={outside} {panel:?}"
                    );
                    if outside {
                        let [x, y, _, _] = rect_of(&rt, "home-scroll");
                        let (x, y) = (x + 12.0, y + 24.0);
                        assert!(x < panel.rect[0] || y < panel.rect[1]);
                        rt.pointer_down(x, y);
                        rt.pointer_up(x, y);
                    } else {
                        rt.key(Key::Escape.into());
                    }
                    settle_ask_bar(&mut rt);
                    assert!(
                        rt.find(menu).is_none(),
                        "{size:?} dark={dark} outside={outside} {menu}"
                    );
                    assert!(
                        element(&rt, trigger).focused,
                        "{trigger} did not regain focus"
                    );
                }
            }
        }
    }
}

#[test]
fn ask_on_every_page_shows_the_dock() {
    if in_parent("ask_on_every_page_shows_the_dock") {
        return;
    }
    for size in [DEFAULT_SIZE, (390.0, 844.0)] {
        let mut rt = ask_page_fixture(size);
        for (open, scroll, _) in ASK_PAGES {
            rt.update(|s, _| open(s));
            rt.settle_all();
            rt.frame(0.0);
            let [_, scroll_y, _, scroll_h] = rect_of(&rt, scroll);
            let [dock_x, dock_y, dock_w, _] = rect_of(&rt, "ask-overlay");
            let [pill_x, pill_y, pill_w, pill_h] = rect_of(&rt, "ask-pill");
            let [_, input_y, _, input_h] = rect_of(&rt, "ask-input");
            assert!(scroll_y + scroll_h <= dock_y + 1.0, "{scroll} {size:?}");
            assert_eq!(pill_h, 48.0, "{scroll} {size:?}");
            assert!((pill_x + pill_w / 2.0 - dock_x - dock_w / 2.0).abs() <= 1.0);
            assert!((input_y + input_h / 2.0 - pill_y - pill_h / 2.0).abs() <= 1.0);
        }
    }
}

#[test]
fn ask_on_every_page_shows_prompts_only_on_focus() {
    if in_parent("ask_on_every_page_shows_prompts_only_on_focus") {
        return;
    }
    let mut rt = ask_page_fixture(DEFAULT_SIZE);
    for (open, _, prompt) in ASK_PAGES {
        rt.update(|s, tx| {
            open(s);
            s.question = TextEdit::default();
            s.ask_open = false;
            tx.blur();
        });
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(key_count(&rt, "ask-prompt"), 0);
        assert_eq!(quick_count(&rt), 0, "{prompt}");

        tap(&mut rt, "ask-input");
        poll_ask_bar(&mut rt);
        assert!(
            rt.find("ask-quick-0").is_none() && rt.find("ask-prompt").is_none(),
            "{prompt}"
        );
        // Page shortcuts (new, find, list moves and ticks) type into Ask instead.
        for key in ["n", "/", "j", "k", "x"] {
            rt.key(KeyEvent {
                key: Key::Text(key.into()),
                mods: rune::Mods::default(),
            });
        }
        settle_ask_bar(&mut rt);
        rt.frame(0.25);
        settle_ask_bar(&mut rt);
        assert_eq!(rt.state.question.text, "n/jkx");
        assert!(rt.state.finder.is_none());
        assert!(rt.state.tasks.panel.is_none());
        assert!(rt.find("ask-prompt").is_none(), "{prompt}");
        assert!(rt.find("ask-quick-0").is_none(), "{prompt}");
    }
}

#[test]
fn ask_on_every_page_uses_the_all_meetings_scope() {
    if in_parent("ask_on_every_page_uses_the_all_meetings_scope") {
        return;
    }
    let mut rt = ask_page_fixture(DEFAULT_SIZE);
    for (open, scroll, _) in ASK_PAGES {
        rt.update(|s, tx| s.select(MEETING, tx));
        assert_eq!(rt.state.ask_key(), MEETING);
        rt.update(|s, _| open(s));
        assert_eq!(rt.state.ask_key(), core::ALL_KEY, "{scroll}");
        assert_eq!(
            rt.state.ask_settings.loaded_scope,
            core::ALL_KEY,
            "{scroll}"
        );
    }
}

#[test]
fn settings_drawer_has_no_ask_dock() {
    if in_parent("settings_drawer_has_no_ask_dock") {
        return;
    }
    let mut rt = ask_page_fixture((390.0, 844.0));
    rt.key(KeyEvent {
        key: Key::Command(','),
        mods: rune::Mods::default(),
    });
    rt.settle_all();
    rt.frame(0.0);
    tap(&mut rt, "sidebar-toggle");
    rt.settle_all();
    rt.frame(0.0);
    assert!(rect_of(&rt, "settings-drawer")[3] > 0.0);
    // Settings hides Ask at the root: the drawer shows, but no pill or dock mounts.
    assert!(rt.find("ask-overlay").is_none());
    assert!(rt.find("ask-pill").is_none());
    assert!(rt.find("ask-input").is_none());
    assert!(rt.find("hex-scroll").is_some());
}

#[test]
fn settings_search_clears_stale_ask_menu_flags() {
    if in_parent("settings_search_clears_stale_ask_menu_flags") {
        return;
    }
    for model_picker in [false, true] {
        let mut rt = ask_page_fixture((390.0, 844.0));
        rt.update(|s, _| {
            s.open_hex();
            s.ask_settings.scope_open = true;
            s.runner_open = model_picker;
        });
        rt.settle_all();
        rt.frame(0.0);
        // Settings mounts no Ask UI, so stale menu flags set above never produce a menu.
        assert!(rt.find("ask-pill").is_none());
        assert!(rt.find("ask-overlay").is_none());
        assert!(rt.find("ask-options-menu").is_none());
        assert!(rt.find("ask-model-picker-menu").is_none());
        rt.key(KeyEvent {
            key: Key::Command('f'),
            mods: rune::Mods::default(),
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!(!rt.state.ask_settings.scope_open);
        assert!(!rt.state.runner_open);
        assert!(rt.state.hex.filter.focused, "{model_picker}");
        assert!(rect_of(&rt, "settings-drawer")[3] > 0.0);
        assert!(rt.find("ask-pill").is_none());
    }
}

#[test]
fn ask_is_hidden_on_settings() {
    if in_parent("ask_is_hidden_on_settings") {
        return;
    }
    let mut rt = ask_page_fixture(DEFAULT_SIZE);
    rt.update(|s, _| s.go_home());
    rt.settle_all();
    rt.frame(0.0);
    assert!(rt.find("ask-pill").is_some());
    assert!(rt.find("ask-overlay").is_some());
    assert!(rt.find("ask-input").is_some());
    rt.update(|s, _| s.open_hex());
    rt.settle_all();
    rt.frame(0.0);
    assert!(rt.find("ask-pill").is_none());
    assert!(rt.find("ask-overlay").is_none());
    assert!(rt.find("ask-input").is_none());
    assert!(rt.find("ask-controls").is_none());
    assert!(rt.find("ask-wrap").is_none());
    assert!(rt.find("settings-title").is_some());
}

#[test]
fn ask_pending_run_survives_a_settings_round_trip() {
    if in_parent("ask_pending_run_survives_a_settings_round_trip") {
        return;
    }
    let mut rt = ask_page_fixture(DEFAULT_SIZE);
    rt.update(|s, _| {
        s.saved.messages = vec![
            Message {
                role: "user".into(),
                text: "What did we decide?".into(),
                ..Default::default()
            },
            Message {
                role: "assistant".into(),
                text: "The beta ships on Friday.".into(),
                ..Default::default()
            },
        ];
        let scope = s.ask_key();
        assert_eq!(scope, MEETING);
        s.store.save(&scope, &s.saved).unwrap();
        s.asks.insert(scope, AskRun::stand_in("Codex", &[], 0));
    });
    rt.settle_all();
    rt.frame(0.0);
    assert!(rt.find("ask-pill").is_some());
    rt.update(|s, _| s.open_hex());
    rt.settle_all();
    rt.frame(0.0);
    assert!(rt.find("ask-pill").is_none());
    assert!(rt.find("ask-overlay").is_none());
    assert!(rt.state.asks.contains_key(MEETING));
    tap(&mut rt, "settings-back");
    rt.update_if(|s, tx| poll(s, 0.0, tx));
    rt.update(|s, _| s.finish_meeting_switch());
    rt.settle_all();
    rt.frame(0.0);
    assert_eq!(rt.state.selected.as_deref(), Some(MEETING));
    assert!(rt.state.asks.contains_key(MEETING));
    assert_eq!(rt.state.saved.messages.len(), 2);
    assert_eq!(rt.state.saved.messages[0].text, "What did we decide?");
    assert!(rt.find("ask-pill").is_some());
    assert!(rt.find("ask-input").is_some());
}

#[test]
fn ask_on_every_page_leaves_the_last_task_clear() {
    if in_parent("ask_on_every_page_leaves_the_last_task_clear") {
        return;
    }
    let mut rt = ask_page_fixture((390.0, 900.0));
    rt.update(|s, _| {
        s.set_view(tasks::View::Tasks);
        let t = &mut s.tasks;
        t.layout = core::TasksLayout::List;
        t.done = core::DoneFilter::Open;
        t.who = core::Who::Everyone;
        t.overrides.manual = (1..=40)
            .map(|n| core::ManualTask {
                id: format!("task-{n}"),
                task: format!("Follow up on item {n}"),
                ..core::ManualTask::default()
            })
            .collect();
        t.items = core::build_tasks(&[], &t.pipeline, &t.projects, &t.overrides, &t.checked);
        t.items_changed();
    });
    let arranged = rt.state.tasks.arranged();
    let last = *arranged.groups.last().unwrap().rows.last().unwrap();
    let last = &rt.state.tasks.items[last];
    let last_key = format!("ttask-{}-{}", last.meeting_id, last.index);
    rt.settle_all();
    rt.frame(0.0);
    let doc_top = rect_of(&rt, "tasks-top")[1];
    rt.update(|_, tx| tx.scroll_to_y("tasks-scroll", 10_000.0));
    rt.settle_all();
    rt.frame(0.0);
    let [_, scroll_top, _, scroll_h] = rect_of(&rt, "tasks-scroll");
    let [_, ask_top, _, _] = rect_of(&rt, "ask-overlay");
    let [_, last_top, _, last_h] = rect_of(&rt, &last_key);
    assert!(rect_of(&rt, "tasks-top")[1] < doc_top);
    assert!(scroll_top + scroll_h <= ask_top + 1.0);
    assert!(last_top >= scroll_top && last_top + last_h <= scroll_top + scroll_h);
}

/// One page Ask sits on: how to open it, and what Back must land on.
struct CitationOrigin(&'static str, fn(&mut State), nav::Page, Option<nav::Filter>);

/// Ask answers carry meeting citations; opening one and pressing back returns to the page
/// the answer was asked on, with the answer showing.
#[test]
fn citation_back_returns_to_origin() {
    if in_parent("citation_back_returns_to_origin") {
        return;
    }
    const QUESTION: &str = "What did we decide?";
    const ANSWER: &str = "The beta ships on Friday.";
    let pages = [
        CitationOrigin("home", |s| s.go_home(), nav::Page::Home, None),
        CitationOrigin(
            "meetings",
            |s| s.go_meetings(),
            nav::Page::Meetings,
            Some(nav::Filter::All),
        ),
        CitationOrigin(
            "tasks",
            |s| s.set_view(tasks::View::Tasks),
            nav::Page::Tasks,
            None,
        ),
        CitationOrigin("people", State::open_people, nav::Page::People, None),
        CitationOrigin("memory", State::open_memory, nav::Page::Memory, None),
        CitationOrigin("check", State::open_check, nav::Page::Check, None),
        CitationOrigin(
            "annotations",
            State::open_annotations,
            nav::Page::Annotations,
            None,
        ),
        CitationOrigin(
            "areas",
            |s| s.set_filter(nav::Filter::Areas),
            nav::Page::Meetings,
            Some(nav::Filter::Areas),
        ),
    ];
    let mut rt = ask_page_fixture(DEFAULT_SIZE);
    for CitationOrigin(name, open, want, filter) in pages {
        let cite = format!("cite:{MEETING}");
        rt.update(|s, _| {
            open(s);
            s.saved.messages = vec![
                Message {
                    role: "user".into(),
                    text: QUESTION.into(),
                    ..Default::default()
                },
                Message {
                    role: "assistant".into(),
                    text: format!("{ANSWER} [[{MEETING}]]"),
                    ..Default::default()
                },
            ];
            s.store.save(core::ALL_KEY, &s.saved).unwrap();
        });
        rt.settle_all();
        rt.frame(0.0);
        rt.update(|_, tx| tx.scroll_to_bottom_instant("thread-scroll"));
        rt.settle_all();
        rt.frame(0.0);
        tap(&mut rt, &cite);
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(rt.state.selected.as_deref(), Some(MEETING), "{name}");
        tap(&mut rt, "back-to-summary");
        rt.update(|s, _| s.finish_meeting_switch());
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.state.page() == want, "{name}");
        assert!(rt.state.selected.is_none(), "{name}");
        assert!(!rt.state.thread_hidden, "{name}");
        if let Some(filter) = filter {
            assert!(rt.state.filter == filter, "{name}");
        }
        // The answer must be on screen, not merely mounted under a clipped thread.
        let [_, top, _, height] = rect_of(&rt, "thread-scroll");
        let elements = rt.elements();
        let question = elements
            .iter()
            .find(|e| e.text.as_deref() == Some(QUESTION))
            .unwrap_or_else(|| panic!("{name}: question missing"))
            .rect;
        assert!(
            question[1] >= top && question[1] + question[3] <= top + height,
            "{name}"
        );
        let (_, cite_y) = rt
            .find(&cite)
            .unwrap_or_else(|| panic!("{name}: citation missing"));
        assert!(cite_y >= top && cite_y <= top + height, "{name}");
    }
}

const CITED_MEETING: &str = "1800000000002-2";

fn citation_return_fixture() -> Runtime<State> {
    page_with(DEFAULT_SIZE, || {
        std::fs::write(
            core::meetings_dir()
                .join(MEETING)
                .join("english-transcript.md"),
            "[00:00:27.000] Maya (English): Ready?",
        )
        .unwrap();
        let folder = core::meetings_dir().join(CITED_MEETING);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("english-summary.json"),
            r#"{"title":"Workshop follow-up"}"#,
        )
        .unwrap();
    })
}

#[test]
fn citation_back_restores_the_open_meeting_or_live_page() {
    if in_parent("citation_back_restores_the_open_meeting_or_live_page") {
        return;
    }
    let mut rt = citation_return_fixture();
    rt.update(|s, tx| {
        s.go_home();
        for from_live in [false, true] {
            if from_live {
                s.live = Some(live::Live::scene(live::Phase::Recording, None));
                s.ask_settings.recording = true;
                s.open_live();
            } else {
                s.select(MEETING, tx);
            }
            s.set_ask_scope(true);
            assert_eq!(s.ask_key(), core::ALL_KEY);
            s.open_citation(CITED_MEETING, s.msg_key(1), tx);
            assert_eq!(s.selected.as_deref(), Some(CITED_MEETING));

            s.go_back(tx);
            assert_eq!(s.on_live(), from_live);
            assert_eq!(s.selected.as_deref(), (!from_live).then_some(MEETING));
            assert_eq!(s.ask_key(), core::ALL_KEY);
        }
    });
}

#[test]
fn citation_back_unwinds_two_citations_one_page_at_a_time() {
    if in_parent("citation_back_unwinds_two_citations_one_page_at_a_time") {
        return;
    }
    let mut rt = citation_return_fixture();
    rt.update(|s, tx| {
        s.go_home();
        let first_answer = s.msg_key(1);
        s.open_citation(MEETING, first_answer.clone(), tx);
        assert_eq!(s.selected.as_deref(), Some(MEETING));
        assert_eq!(s.ask_key(), MEETING);
        s.open_citation(CITED_MEETING, s.msg_key(3), tx);
        assert_eq!(s.selected.as_deref(), Some(CITED_MEETING));

        s.go_back(tx);
        assert_eq!(s.selected.as_deref(), Some(MEETING));
        assert_eq!(s.ask_key(), MEETING);
        assert_eq!(s.back.as_deref(), Some(first_answer.as_str()));
        s.go_back(tx);
        assert!(s.page() == nav::Page::Home);
        assert!(s.selected.is_none());
    });
}

#[test]
fn citation_back_keeps_unsent_questions_with_their_owner() {
    if in_parent("citation_back_keeps_unsent_questions_with_their_owner") {
        return;
    }
    let mut rt = citation_return_fixture();
    rt.update(|s, tx| {
        s.go_home();
        s.question.text = "Which workshop?".into();
        s.open_citation(MEETING, s.msg_key(1), tx);
        assert!(s.question.text.is_empty());
        s.question.text = "When?".into();
        s.go_back(tx);
        assert_eq!(s.question.text, "Which workshop?");
        s.clear_question_draft();
        s.open_citation(MEETING, s.msg_key(1), tx);
        assert_eq!(s.question.text, "When?");
        s.go_back(tx);
        assert!(s.question.text.is_empty());
    });
}

fn check_summary_return(s: &mut State, tx: &mut rune::Tx) {
    let answer = s.msg_key(1);
    s.open_citation(MEETING, answer.clone(), tx);
    s.jump("00:27", "pt-0-0".into(), tx);
    assert!(s.meeting_tab == meeting::Tab::Transcript);
    assert!(!s.returns_to_answer());
    s.go_back(tx);
    assert_eq!(s.selected.as_deref(), Some(MEETING));
    assert!(s.meeting_tab == meeting::Tab::Summary);
    assert_eq!(s.back.as_deref(), Some(answer.as_str()));
    assert!(s.returns_to_answer());
    s.go_back(tx);
}

#[test]
fn citation_back_returns_to_summary_before_home() {
    if in_parent("citation_back_returns_to_summary_before_home") {
        return;
    }
    let mut rt = page_with_cited_point();
    rt.update(|s, tx| {
        s.go_home();
        check_summary_return(s, tx);
        assert!(s.page() == nav::Page::Home);
    });
}

#[test]
fn citation_back_unwinds_a_jump_then_two_citations() {
    if in_parent("citation_back_unwinds_a_jump_then_two_citations") {
        return;
    }
    let mut rt = citation_return_fixture();
    rt.update(|s, tx| {
        s.go_home();
        s.open_citation(CITED_MEETING, s.msg_key(1), tx);
        check_summary_return(s, tx);
        assert_eq!(s.selected.as_deref(), Some(CITED_MEETING));
        s.go_back(tx);
        assert!(s.page() == nav::Page::Home);
    });
}

const CITATION_REVIEW_ANSWER: &str = "The workshop starts Friday.";

fn save_citation_answer(rt: &mut Runtime<State>, citations: &str) {
    rt.update(|s, _| {
        scene_agents(s, ALL_AGENTS);
        s.set_sidebar(true);
        let saved = Saved {
            messages: vec![
                Message {
                    role: "user".into(),
                    text: "When does the workshop start?".into(),
                    ..Default::default()
                },
                Message {
                    role: "assistant".into(),
                    text: format!("{CITATION_REVIEW_ANSWER}\n\n{citations}"),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        s.store.save(core::ALL_KEY, &saved).unwrap();
        s.go_home();
    });
}

fn tap_ask_citation(rt: &mut Runtime<State>, target: &str) {
    rt.update(|s, _| s.finish_meeting_switch());
    rt.settle_all();
    rt.frame(0.0);
    rt.update(|_, tx| tx.scroll_to_bottom_instant("thread-scroll"));
    rt.settle_all();
    rt.frame(0.0);
    tap(rt, &format!("cite:{target}"));
}

fn assert_citation_answer_visible(rt: &mut Runtime<State>) {
    rt.update(|s, _| s.finish_meeting_switch());
    rt.settle_all();
    rt.frame(0.0);
    assert_eq!(rt.state.ask_key(), core::ALL_KEY);
    assert!(rt.elements().iter().any(|e| {
        e.text.as_deref() == Some(CITATION_REVIEW_ANSWER) && e.opacity > 0.0 && e.visible[3] > 0.0
    }));
}

#[test]
fn manual_summary_tab_preserves_the_ask_return() {
    if in_parent("manual_summary_tab_preserves_the_ask_return") {
        return;
    }
    let mut rt = page_with_cited_point();
    save_citation_answer(&mut rt, &format!("[[{MEETING}]]"));
    tap_ask_citation(&mut rt, MEETING);
    let (x, y) = rt.find("meeting-point-text-pt-0-0").unwrap();
    rt.pointer_move(x, y);
    rt.frame(0.2);
    tap(&mut rt, "meeting-source-pt-0-0");
    assert!(rt.state.meeting_tab == meeting::Tab::Transcript);
    tap(&mut rt, "segment0");
    assert!(rt.state.meeting_tab == meeting::Tab::Summary);
    tap(&mut rt, "back-to-summary");
    assert!(rt.state.page() == nav::Page::Home);
    assert_citation_answer_visible(&mut rt);
    assert!(rt.find("back-to-summary").is_none());
    assert!(rt.state.citation_returns.is_empty());
}

#[test]
fn citation_back_does_not_open_a_replacement_recording() {
    if in_parent("citation_back_does_not_open_a_replacement_recording") {
        return;
    }
    let mut rt = citation_return_fixture();
    save_citation_answer(&mut rt, &format!("[[{MEETING}]]"));
    rt.update(|s, _| {
        s.live = Some(live::Live::scene(live::Phase::Recording, None));
        s.ask_settings.recording = true;
        s.open_live();
        s.set_ask_scope(true);
    });
    assert!(rt.state.on_live());
    tap_ask_citation(&mut rt, MEETING);
    assert_eq!(rt.state.selected.as_deref(), Some(MEETING));

    rt.update(|s, _| {
        s.live = Some(live::Live::scene(live::Phase::Recording, None));
        s.ask_settings.live_all = false;
    });
    tap(&mut rt, "back-to-summary");
    assert!(!rt.state.on_live());
    assert!(!rt.state.ask_settings.live_all);
    assert!(rt.state.selected.is_none());
    assert!(rt.state.page() == nav::Page::Meetings);
    assert_citation_answer_visible(&mut rt);
}

#[test]
fn citation_back_history_clears_when_leaving_a_missing_meeting_fallback() {
    if in_parent("citation_back_history_clears_when_leaving_a_missing_meeting_fallback") {
        return;
    }
    let mut rt = citation_return_fixture();
    save_citation_answer(&mut rt, &format!("[[{MEETING}]] [[{CITED_MEETING}]]"));
    tap_ask_citation(&mut rt, MEETING);
    assert_eq!(rt.state.selected.as_deref(), Some(MEETING));
    rt.update(|s, _| s.set_ask_scope(true));
    tap_ask_citation(&mut rt, CITED_MEETING);
    assert_eq!(rt.state.selected.as_deref(), Some(CITED_MEETING));

    rt.update(|s, _| {
        s.meetings.retain(|m| m.id != MEETING);
        s.refresh_list();
    });
    tap(&mut rt, "back-to-summary");
    assert!(rt.state.selected.is_none());
    assert!(rt.state.page() == nav::Page::Meetings);
    assert_citation_answer_visible(&mut rt);

    tap(&mut rt, "nav-home");
    assert!(rt.state.page() == nav::Page::Home);
    assert_citation_answer_visible(&mut rt);
    assert!(rt.find("back-to-summary").is_none());
}

#[test]
fn citation_back_skips_the_current_meeting_without_losing_the_jump() {
    if in_parent("citation_back_skips_the_current_meeting_without_losing_the_jump") {
        return;
    }
    let mut rt = page_with_cited_point();
    save_citation_answer(&mut rt, &format!("[[{MEETING}]] [[{MEETING}@00:27]]"));
    tap_ask_citation(&mut rt, MEETING);
    assert_eq!(rt.state.selected.as_deref(), Some(MEETING));
    rt.update(|s, _| s.set_ask_scope(true));
    tap_ask_citation(&mut rt, MEETING);
    assert_eq!(rt.state.selected.as_deref(), Some(MEETING));
    assert_citation_answer_visible(&mut rt);

    tap_ask_citation(&mut rt, &format!("{MEETING}@00:27"));
    assert!(rt.state.meeting_tab == meeting::Tab::Transcript);
    assert_eq!(rt.state.highlight, Some(1));
    rt.settle_all();
    rt.frame(0.0);
    tap(&mut rt, "back-to-summary");
    assert!(rt.state.selected.is_none());
    assert!(rt.state.page() == nav::Page::Home);
    assert_citation_answer_visible(&mut rt);
}

/// Back to a single Area keeps "Show all, including inactive" as the person left it.
#[test]
fn citation_back_keeps_the_area_inactive_toggle() {
    if in_parent("citation_back_keeps_the_area_inactive_toggle") {
        return;
    }
    let mut rt = citation_return_fixture();
    let area = nav::Filter::Area("studio".into());
    rt.update(|s, tx| {
        s.reset_navigation();
        s.filter = area.clone();
        s.areas.show_all = true;
        s.open_citation(MEETING, s.msg_key(1), tx);
        assert_eq!(s.selected.as_deref(), Some(MEETING));
        s.go_back(tx);
        assert!(s.selected.is_none());
    });
    assert!(rt.state.filter == area);
    assert!(rt.state.areas.show_all);
}

#[test]
fn citation_back_restores_the_open_annotation_notebook() {
    if in_parent("citation_back_restores_the_open_annotation_notebook") {
        return;
    }
    let mut rt = ask_page_fixture(DEFAULT_SIZE);
    let book = core::annotations::notebook::Notebook::new("Northwind notes");
    let book_id = book.id.clone();
    rt.update(|s, tx| {
        core::annotations::notebook::save(&s.store.root, &book).unwrap();
        s.open_annotations();
        s.open_notebook(&book_id);
        assert_eq!(s.annotations.selected_notebook(), Some(book_id.as_str()));
        s.open_citation(MEETING, s.msg_key(1), tx);
        assert_eq!(s.selected.as_deref(), Some(MEETING));
        s.go_back(tx);
        assert!(s.page() == nav::Page::Annotations);
        assert_eq!(s.annotations.selected_notebook(), Some(book_id.as_str()));
        s.open_annotations();
        assert!(s.annotations.selected_notebook().is_none());
    });
}

#[test]
fn citation_back_loads_notebook_frame_images() {
    if in_parent("citation_back_loads_notebook_frame_images") {
        return;
    }
    let mut rt = ask_page_fixture(DEFAULT_SIZE);
    let mut book_id = String::new();
    let mut expected_keys = Vec::new();
    let mut want_seq = 0;
    rt.update(|s, tx| {
        let (mut book, inputs, _) =
            core::annotations::notebook::synthetic(&s.store.root, 1).unwrap();
        let doc = core::annotations::notebook::synthetic_document(&book, &inputs).unwrap();
        expected_keys = doc
            .assets
            .iter()
            .flat_map(|asset| {
                asset
                    .approved
                    .approval
                    .frames
                    .iter()
                    .map(move |frame| format!("{}:{}", asset.key, frame.index))
            })
            .collect();
        assert!(!expected_keys.is_empty());
        book_id = book.id.clone();
        book.note = Some(doc);
        book.note_revision = book.revision;
        core::annotations::notebook::save(&s.store.root, &book).unwrap();
        s.open_annotations();
        s.open_notebook(&book_id);
        s.open_citation(MEETING, s.msg_key(1), tx);
        s.go_back(tx);
        assert!(s.page() == nav::Page::Annotations);
        assert_eq!(s.annotations.selected_notebook(), Some(book_id.as_str()));
        assert!(s.annotations.notebook_images().is_empty());
        want_seq = s.annotations.notebook_images_seq();
    });
    loop {
        let event = rt.state.events_rx.recv().unwrap();
        let done = matches!(
            &event,
            Event::Annotations(annotations::Msg::NotebookImages { book_id: id, seq, .. })
                if id == &book_id && *seq == want_seq
        );
        rt.update(|s, _| s.apply_event(event));
        if done {
            break;
        }
    }
    for key in &expected_keys {
        let image = rt
            .state
            .annotations
            .notebook_images()
            .get(key)
            .unwrap_or_else(|| panic!("missing notebook image {key}"));
        image.wait().unwrap();
    }
}

#[test]
fn late_notebook_images_for_another_notebook_are_dropped() {
    if in_parent("late_notebook_images_for_another_notebook_are_dropped") {
        return;
    }
    let mut rt = ask_page_fixture(DEFAULT_SIZE);
    let first = core::annotations::notebook::Notebook::new("Northwind first");
    let second = core::annotations::notebook::Notebook::new("Contoso second");
    let first_id = first.id.clone();
    let second_id = second.id.clone();
    rt.update(|s, _| {
        core::annotations::notebook::save(&s.store.root, &first).unwrap();
        core::annotations::notebook::save(&s.store.root, &second).unwrap();
        s.open_annotations();
        s.open_notebook(&first_id);
        let stale_seq = s.annotations.notebook_images_seq();
        s.open_notebook(&second_id);
        let img = rune::ImageCache::new(std::sync::Arc::new(|| {})).rgba(1, 1, vec![0, 0, 0, 255]);
        img.wait().unwrap();
        let mut stale = std::collections::BTreeMap::new();
        stale.insert("stale:1".to_owned(), img);
        s.apply_event(Event::Annotations(annotations::Msg::NotebookImages {
            book_id: first_id.clone(),
            seq: stale_seq,
            result: Ok(stale),
        }));
        assert!(s.annotations.notebook_images().is_empty());

        let old_second_seq = s.annotations.notebook_images_seq();
        s.open_notebook(&second_id);
        let img2 = rune::ImageCache::new(std::sync::Arc::new(|| {})).rgba(1, 1, vec![0, 0, 0, 255]);
        img2.wait().unwrap();
        let mut stale_same = std::collections::BTreeMap::new();
        stale_same.insert("stale:2".to_owned(), img2);
        s.apply_event(Event::Annotations(annotations::Msg::NotebookImages {
            book_id: second_id.clone(),
            seq: old_second_seq,
            result: Ok(stale_same),
        }));
        assert!(s.annotations.notebook_images().is_empty());
    });
}

#[test]
fn citation_back_opens_annotations_normally_when_notebook_is_deleted() {
    if in_parent("citation_back_opens_annotations_normally_when_notebook_is_deleted") {
        return;
    }
    let mut rt = ask_page_fixture(DEFAULT_SIZE);
    let book = core::annotations::notebook::Notebook::new("Contoso notes");
    let book_id = book.id.clone();
    rt.update(|s, tx| {
        core::annotations::notebook::save(&s.store.root, &book).unwrap();
        s.open_annotations();
        s.open_notebook(&book_id);
        s.open_citation(MEETING, s.msg_key(1), tx);
        let file = s
            .store
            .root
            .join("annotations/notebooks")
            .join(format!("{book_id}.json"));
        std::fs::remove_file(file).unwrap();
        s.go_back(tx);
        assert!(s.page() == nav::Page::Annotations);
        assert!(s.annotations.selected_notebook().is_none());
    });
    rt.settle_all();
    rt.frame(0.0);
    assert!(rt.find("notebooks-list").is_some());
    assert!(
        !rt.elements()
            .iter()
            .any(|e| !e.exiting && e.text.as_deref() == Some("Notebook unavailable"))
    );
}

#[test]
fn citation_back_restores_diary_days_and_open_panels() {
    if in_parent("citation_back_restores_diary_days_and_open_panels") {
        return;
    }
    let mut rt = ask_page_fixture(DEFAULT_SIZE);
    rt.update(|s, tx| {
        s.open_check();
        let part = diary::part_key(s.check.today, diary::Part::Outcomes);
        s.check.shown = diary::PAGE * 3;
        s.check.open_parts.insert(part.clone());
        s.check.diary_review_open = true;
        s.check.diary_week_open = true;
        s.open_citation(MEETING, s.msg_key(1), tx);
        assert_eq!(s.selected.as_deref(), Some(MEETING));
        s.go_back(tx);
        assert!(s.page() == nav::Page::Check);
        assert_eq!(s.check.shown, diary::PAGE * 3);
        assert!(s.check.open_parts.contains(&part));
        assert!(s.check.diary_review_open);
        assert!(s.check.diary_week_open);
        s.open_check();
        assert_eq!(s.check.shown, diary::PAGE);
        assert!(!s.check.open_parts.contains(&part));
        assert!(!s.check.diary_review_open);
        assert!(!s.check.diary_week_open);

        s.check.report_open = true;
        s.check.date = chrono::NaiveDate::from_ymd_opt(2020, 1, 1);
        s.check.panel = true;
        s.open_citation(MEETING, s.msg_key(1), tx);
        s.go_back(tx);
        assert!(s.page() == nav::Page::Check);
        assert!(!s.check.report_open);
        assert!(!s.check.panel);
    });
}

#[test]
fn citation_back_restores_memory_meeting_view() {
    if in_parent("citation_back_restores_memory_meeting_view") {
        return;
    }
    let mut rt = citation_return_fixture();
    rt.update(|s, tx| {
        s.config.features.memory = true;
        s.open_memory();
        s.memory.settle_all = true;
        s.memory.settle_meeting = Some(MEETING.into());
        s.open_citation(CITED_MEETING, s.msg_key(1), tx);
        assert_eq!(s.selected.as_deref(), Some(CITED_MEETING));
        s.go_back(tx);
        assert!(s.page() == nav::Page::Memory);
        assert!(s.memory.settle_all);
        assert_eq!(s.memory.settle_meeting.as_deref(), Some(MEETING));
        s.open_memory();
        assert!(!s.memory.settle_all);
        assert!(s.memory.settle_meeting.is_none());

        s.memory.settle_all = true;
        s.memory.settle_meeting = Some(MEETING.into());
        s.open_citation(CITED_MEETING, s.msg_key(1), tx);
        s.meetings.retain(|m| m.id != MEETING);
        s.go_back(tx);
        assert!(s.page() == nav::Page::Memory);
        assert!(!s.memory.settle_all);
        assert!(s.memory.settle_meeting.is_none());
    });
}

#[test]
fn meeting_grid_is_a_44_strip_620_notes_36_gap_and_290_tasks() {
    if in_parent("meeting_grid_is_a_44_strip_620_notes_36_gap_and_290_tasks") {
        return;
    }
    let mut rt = page_with_tasks((1334.0, 390.0));
    rt.settle_all();
    rt.frame(0.0);
    let rect =
        |rt: &Runtime<State>, key: &str| rt.presented(key).unwrap_or_else(|| panic!("{key}")).0;
    let (grid, strip, main, tasks) = (
        rect(&rt, "meeting-grid"),
        rect(&rt, "meeting-grid-strip"),
        rect(&rt, "meeting-main"),
        rect(&rt, "meeting-tasks-column"),
    );
    assert_eq!(strip[2], 32.0, "strip");
    assert_eq!(main[2], 640.0, "notes column");
    assert_eq!(tasks[2], 288.0, "tasks column");
    assert_eq!(
        strip[0] + strip[2],
        main[0],
        "the strip sits left of the notes"
    );
    assert_eq!(tasks[0] - (main[0] + main[2]), 48.0, "gap");
    let pane = rect(&rt, "meeting-pane");
    let left = pane[0] + (pane[2] - 976.0) / 2.0;
    assert_eq!((grid[0], grid[2]), (left - 38.0, 1014.0), "grid {grid:?}");
    let head = rect(&rt, "meeting-header");
    assert_eq!((head[0], head[2]), (left - 38.0, 678.0), "header");
    assert_eq!(head[0] + 38.0, main[0], "title and notes align");
    let pill = rect(&rt, "ask-pill");
    assert_eq!(pill[2], 640.0, "Ask bar width");
    assert_eq!((pill[0], pill[2]), (main[0], main[2]), "Ask bar edges");
    assert_eq!(pane[1] + pane[3] - pill[1] - pill[3], 20.0, "Ask bar inset");
    assert!(rt.find("meeting-scroll-fade").is_none());
    rt.update(|_, tx| tx.scroll_to_bottom_instant("meeting-rail-scroll"));
    rt.frame(0.0);
    let [x, _, w, _] = rect(&rt, "ask-pill");
    let [_, y, _, h] = rect(&rt, "meeting-actions");
    assert!(tasks[0] >= x + w || y + h <= rect(&rt, "ask-overlay")[1]);
    // The transcript sheet rises inside the notes column.
    rt.update(|s, _| s.meeting_tab = meeting::Tab::Transcript);
    rt.frame(0.2);
    rt.settle_all();
    let sheet = rect(&rt, "meeting-transcript-surface");
    assert_eq!((sheet[0], sheet[2]), (main[0], 640.0), "transcript sheet");
    assert_eq!(rect(&rt, "ask-pill")[2], pill[2]);
}

/// The presented rect of a keyed element, panicking with the key when it is missing.
fn presented_rect(rt: &Runtime<State>, key: &str) -> [f32; 4] {
    rt.presented(key).unwrap_or_else(|| panic!("{key}")).0
}

fn assert_fluid_meeting_grid(rt: &Runtime<State>, width: f32) {
    let [x, _, w, _] = presented_rect(rt, "meeting-grid");
    assert_eq!((x, w), (presented_rect(rt, "meeting-pane")[0], width));
    assert!(rt.find("meeting-grid-strip").is_none());
    assert!(rt.find("meeting-tasks-column").is_none());
}

/// Closes or opens the sidebar through real key routing, the way a keyboard person
/// does. Unlike a pointer tap, which hands focus to the toggle that appears
/// (`nav::press_toggle`), Ctrl+\ leaves focus alone, so the Ask field keeps it.
fn ctrl_backslash(rt: &mut Runtime<State>) {
    rt.on_key = Some(crate::ui::on_key);
    rt.key(rune::KeyEvent {
        key: rune::Key::Command('\\'),
        mods: rune::Mods {
            ctrl: true,
            ..Default::default()
        },
    });
    settle_ask_bar(rt);
    rt.frame(0.25);
    settle_ask_bar(rt);
}

/// The centred wide grid with the header above the notes.
fn assert_centred_grid(rt: &Runtime<State>, grid_left: f32, area_centre: f32) {
    let pane = presented_rect(rt, "meeting-pane");
    let grid = presented_rect(rt, "meeting-grid");
    assert_eq!(grid[2], 1014.0, "grid width");
    assert!((grid[0] - grid_left).abs() <= 0.5, "grid left {grid:?}");
    let centred = grid[0] + 38.0 + 976.0 / 2.0;
    assert!(
        (centred - area_centre).abs() <= 0.5,
        "grid centred {grid:?}"
    );
    assert!(
        (centred - (pane[0] + pane[2] / 2.0)).abs() <= 0.5,
        "grid centred in the pane {grid:?} in {pane:?}"
    );
    let strip = presented_rect(rt, "meeting-grid-strip");
    let main = presented_rect(rt, "meeting-main");
    let tasks = presented_rect(rt, "meeting-tasks-column");
    assert_eq!((strip[0], strip[2]), (grid[0] + 6.0, 32.0), "strip");
    assert_eq!((main[0], main[2]), (grid[0] + 38.0, 640.0), "notes column");
    assert_eq!(tasks[0] - (main[0] + main[2]), 48.0, "gap");
    assert_eq!(
        (tasks[0] + tasks[2], tasks[2]),
        (grid[0] + 1014.0, 288.0),
        "tasks column"
    );
    let head = presented_rect(rt, "meeting-header");
    assert_eq!((head[0], head[2]), (main[0] - 38.0, 678.0), "header");
    let more = presented_rect(rt, &format!("more-meeting-{MEETING}-button"));
    assert!(
        (more[0] + more[2] - (head[0] + head[2])).abs() <= 0.5,
        "More on the header's right edge {more:?}"
    );
}

#[test]
fn meeting_grid_is_centred_in_the_area_beside_the_sidebar() {
    if in_parent("meeting_grid_is_centred_in_the_area_beside_the_sidebar") {
        return;
    }
    for dark in [false, true] {
        let mut rt = page_with_tasks((1334.0, 900.0));
        rt.set_system_dark(dark);
        rt.settle_all();
        rt.frame(0.0);
        // Open: the free area runs 205 to 1334.
        assert_centred_grid(&rt, 243.5, 769.5);
        let grid_open = presented_rect(&rt, "meeting-grid")[0];
        let title_open = presented_rect(&rt, "meeting-title");
        // A real tap folds the sidebar; the grid recentres in the window.
        tap(&mut rt, "nav-collapse");
        settle_ask_bar(&mut rt);
        rt.frame(0.25);
        settle_ask_bar(&mut rt);
        assert_centred_grid(&rt, 141.0, 667.0);
        let grid_closed = presented_rect(&rt, "meeting-grid")[0];
        let title_closed = presented_rect(&rt, "meeting-title");
        assert_eq!(
            (title_closed[2], title_closed[3]),
            (title_open[2], title_open[3]),
            "title keeps its size: no rewrap"
        );
        assert!(
            (grid_open - grid_closed - 102.5).abs() <= 0.5,
            "toggling moves the grid 102.5"
        );
        // A real tap brings the sidebar back; the grid returns with it.
        tap(&mut rt, "sidebar-toggle");
        settle_ask_bar(&mut rt);
        rt.frame(0.25);
        settle_ask_bar(&mut rt);
        assert_centred_grid(&rt, 243.5, 769.5);
        // Ctrl+\ twice: the same two positions.
        ctrl_backslash(&mut rt);
        assert_centred_grid(&rt, 141.0, 667.0);
        ctrl_backslash(&mut rt);
        assert_centred_grid(&rt, 243.5, 769.5);
    }
}

#[test]
fn meeting_grid_stays_centred_through_the_breakpoints() {
    if in_parent("meeting_grid_stays_centred_through_the_breakpoints") {
        return;
    }
    for dark in [false, true] {
        let mut rt = page_with_tasks((1334.0, 900.0));
        rt.set_system_dark(dark);
        rt.settle_all();
        rt.frame(0.0);
        tap(&mut rt, "nav-collapse");
        rt.settle_all();
        rt.frame(0.0);
        for width in [1040.0, 1100.0, 1334.0, 1600.0] {
            rt.set_viewport((width, 900.0), 1.0);
            rt.settle_all();
            rt.frame(0.0);
            let pane = presented_rect(&rt, "meeting-pane");
            let grid = presented_rect(&rt, "meeting-grid");
            let extra = (((width - 1040.0) / 2.0 + 32.0).min(38.0) - 32.0).max(0.0);
            assert_eq!(grid[2], 1008.0 + extra, "wide at {width}");
            assert!(
                (grid[0] + 32.0 + extra + 976.0 / 2.0 - (pane[0] + pane[2] / 2.0)).abs() <= 0.5,
                "centred at {width}: {grid:?} in {pane:?}"
            );
            let margin = pane[0] + pane[2] - (grid[0] + grid[2]);
            assert_eq!(margin, (width - 976.0) / 2.0, "margin at {width}");
            assert!(
                rt.find("meeting-tasks-column").is_some(),
                "rail beside the notes at {width}"
            );
        }
        rt.set_viewport((1039.0, 900.0), 1.0);
        rt.settle_all();
        rt.frame(0.0);
        let pane = presented_rect(&rt, "meeting-pane");
        let grid = presented_rect(&rt, "meeting-grid");
        let main = presented_rect(&rt, "meeting-main");
        assert_eq!((grid[2], main[2]), (678.0, 640.0), "stacked grid");
        assert!(
            (main[0] + main[2] / 2.0 - (pane[0] + pane[2] / 2.0)).abs() <= 0.5,
            "stacked grid centred {grid:?} in {pane:?}"
        );
        let head = presented_rect(&rt, "meeting-header");
        assert_eq!(
            (head[0], head[2]),
            (main[0] - 38.0, 678.0),
            "stacked header"
        );
        assert!(rt.find("meeting-tasks-column").is_none());
        tap(&mut rt, "sidebar-toggle");
        rt.settle_all();
        rt.frame(0.0);
        rt.set_viewport((1245.0, 900.0), 1.0);
        rt.settle_all();
        rt.frame(0.0);
        let pane = presented_rect(&rt, "meeting-pane");
        let grid = presented_rect(&rt, "meeting-grid");
        assert_eq!(grid[2], 1008.0, "wide at 1245 open");
        assert!(
            (grid[0] + 32.0 + 976.0 / 2.0 - (pane[0] + pane[2] / 2.0)).abs() <= 0.5,
            "centred at 1245 open: {grid:?} in {pane:?}"
        );
        let margin = pane[0] + pane[2] - (grid[0] + grid[2]);
        assert_eq!(margin, 32.0, "margin at 1245 open");
        assert!(rt.find("meeting-tasks-column").is_some());
        rt.set_viewport((1244.0, 900.0), 1.0);
        rt.settle_all();
        rt.frame(0.0);
        let pane = presented_rect(&rt, "meeting-pane");
        let grid = presented_rect(&rt, "meeting-grid");
        let main = presented_rect(&rt, "meeting-main");
        assert_eq!(grid[2], 678.0, "stacked grid at 1244 open");
        assert!(
            (main[0] + main[2] / 2.0 - (pane[0] + pane[2] / 2.0)).abs() <= 0.5,
            "stacked grid centred at 1244 open: {grid:?} in {pane:?}"
        );
        assert!(rt.find("meeting-tasks-column").is_none());
    }
}

#[test]
fn recentring_the_grid_keeps_scroll_focus_and_the_ask_bar() {
    if in_parent("recentring_the_grid_keeps_scroll_focus_and_the_ask_bar") {
        return;
    }
    for dark in [false, true] {
        let mut rt = tasks_page_for_user((1334.0, 900.0), true);
        rt.set_system_dark(dark);
        rt.update(|s, _| {
            scene_agents(s, ALL_AGENTS);
            s.meetings[0].summary.verify = vec![POINT.into(); 40];
            s.meetings[0].summary.people = (0..40).map(|i| format!("Person {i}")).collect();
        });
        rt.settle_all();
        rt.frame(0.0);
        tap(&mut rt, "meeting-people-toggle");
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("ask-input").is_some());
        rt.update(|_, tx| tx.scroll_to_instant("meeting-scroll", 0.0, 96.0));
        rt.update(|_, tx| tx.scroll_to_instant("meeting-rail-scroll", 0.0, 96.0));
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(element(&rt, "sec-context").scrolled[1], 96.0);
        let rail_scrolled = element(&rt, "meeting-task-0").scrolled[1];
        assert_eq!(rail_scrolled, 96.0);
        // Focus the Ask field and type invented text.
        rt.update(|_, tx| tx.focus("ask-input", true));
        rt.frame(0.0);
        rt.key(KeyEvent {
            key: Key::Text("Recentre check 336".into()),
            mods: rune::Mods::default(),
        });
        settle_ask_bar(&mut rt);
        assert!(rt.state.question.focused);
        assert_eq!(rt.state.question.text, "Recentre check 336");
        let assert_pill_alignment = |rt: &Runtime<State>| {
            let pill = presented_rect(rt, "ask-pill");
            let pane = presented_rect(rt, "meeting-pane");
            let notes = presented_rect(rt, "meeting-main");
            assert_eq!(pill[2], 640.0, "Ask bar width");
            assert_eq!((pill[0], pill[2]), (notes[0], notes[2]), "Ask bar edges");
            assert_eq!(pane[1] + pane[3] - pill[1] - pill[3], 20.0, "Ask bar inset");
        };
        assert_pill_alignment(&rt);
        // A pointer tap folds the sidebar: the scroll offsets and the text survive, and
        // focus follows the toggle that appears, by design (`nav::press_toggle`).
        tap(&mut rt, "nav-collapse");
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(
            element(&rt, "sec-context").scrolled[1],
            96.0,
            "notes scroll survives"
        );
        assert_eq!(
            element(&rt, "meeting-task-0").scrolled[1],
            rail_scrolled,
            "rail scroll survives"
        );
        assert_eq!(
            rt.state.question.text, "Recentre check 336",
            "text survives"
        );
        rt.update(|_, tx| assert_eq!(tx.focused(), Some("sidebar-toggle")));
        assert_pill_alignment(&rt);
        // Back open by pointer: same survivals.
        tap(&mut rt, "sidebar-toggle");
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(element(&rt, "sec-context").scrolled[1], 96.0);
        assert_eq!(element(&rt, "meeting-task-0").scrolled[1], rail_scrolled);
        assert_eq!(rt.state.question.text, "Recentre check 336");
        rt.update(|_, tx| assert_eq!(tx.focused(), Some("nav-collapse")));
        assert_pill_alignment(&rt);
        // Twice by keyboard: Ctrl+\ never moves focus, so the editor keeps it.
        rt.update(|_, tx| tx.focus("ask-input", true));
        rt.frame(0.0);
        ctrl_backslash(&mut rt);
        assert!(!rt.state.sidebar_is_open(), "first Ctrl+\\ closes");
        assert!(
            rt.state.question.focused,
            "keyboard toggle keeps the editor"
        );
        rt.update(|_, tx| assert_eq!(tx.focused(), Some("input")));
        assert_eq!(element(&rt, "sec-context").scrolled[1], 96.0);
        assert_eq!(element(&rt, "meeting-task-0").scrolled[1], rail_scrolled);
        assert_eq!(rt.state.question.text, "Recentre check 336");
        assert_pill_alignment(&rt);
        ctrl_backslash(&mut rt);
        assert!(rt.state.sidebar_is_open(), "second Ctrl+\\ opens");
        assert!(
            rt.state.question.focused,
            "keyboard toggle keeps the editor"
        );
        rt.update(|_, tx| assert_eq!(tx.focused(), Some("input")));
        assert_eq!(element(&rt, "sec-context").scrolled[1], 96.0);
        assert_eq!(element(&rt, "meeting-task-0").scrolled[1], rail_scrolled);
        assert_eq!(rt.state.question.text, "Recentre check 336");
        assert_pill_alignment(&rt);
    }
}

#[test]
fn phone_meeting_layout_is_unchanged_at_390() {
    if in_parent("phone_meeting_layout_is_unchanged_at_390") {
        return;
    }
    for dark in [false, true] {
        let mut rt = tasks_page((390.0, 844.0), true);
        rt.set_system_dark(dark);
        rt.settle_all();
        rt.frame(0.0);
        assert!(!rt.state.sidebar_is_open());
        assert_fluid_meeting_grid(&rt, 390.0);
        let pane = presented_rect(&rt, "meeting-pane");
        let title = presented_rect(&rt, "meeting-title");
        assert_eq!(presented_rect(&rt, "meeting-back")[0], pane[0] + 16.0);
        assert_eq!(title[0], pane[0] + 54.0, "title beside Back");
        let last = presented_rect(&rt, "meeting-point-pt-0-1");
        let steps = presented_rect(&rt, "meeting-next-steps");
        let tasks = presented_rect(&rt, "meeting-actions");
        assert!(steps[1] >= last[1] + last[3]);
        assert_eq!(
            tasks[1] - (steps[1] + steps[3]),
            28.0,
            "tasks below the notes"
        );
        assert!(rt.find("meeting-tasks-column").is_none());
        // The drawer overlays the page: nothing moves.
        tap(&mut rt, "sidebar-toggle");
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.state.sidebar_is_open(), "drawer opened");
        assert_fluid_meeting_grid(&rt, 390.0);
        assert_eq!(presented_rect(&rt, "meeting-title")[0], title[0]);
        let moved = presented_rect(&rt, "meeting-actions");
        assert_eq!((moved[0], moved[1]), (tasks[0], tasks[1]));
    }
}

#[test]
fn home_column_stays_centred_when_the_sidebar_toggles() {
    if in_parent("home_column_stays_centred_when_the_sidebar_toggles") {
        return;
    }
    for dark in [false, true] {
        let mut rt = home_ask((1334.0, 900.0), dark);
        let hello = presented_rect(&rt, "home-greeting");
        assert_eq!(hello[2], 920.0, "home column width");
        assert!(
            (hello[0] + hello[2] / 2.0 - 769.5).abs() <= 0.5,
            "home centred open {hello:?}"
        );
        tap(&mut rt, "nav-collapse");
        rt.settle_all();
        rt.frame(0.0);
        let hello = presented_rect(&rt, "home-greeting");
        assert_eq!(hello[2], 920.0, "home column width");
        assert!(
            (hello[0] + hello[2] / 2.0 - 667.0).abs() <= 0.5,
            "home centred closed {hello:?}"
        );
        tap(&mut rt, "sidebar-toggle");
        rt.settle_all();
        rt.frame(0.0);
        let hello = presented_rect(&rt, "home-greeting");
        assert!(
            (hello[0] + hello[2] / 2.0 - 769.5).abs() <= 0.5,
            "home centred reopened {hello:?}"
        );
    }
    // Phone: the free area is the window, and the drawer overlays it.
    for dark in [false, true] {
        let mut rt = home_ask((390.0, 844.0), dark);
        assert!(!rt.state.sidebar_is_open());
        let hello = presented_rect(&rt, "home-greeting");
        assert!(
            (hello[0] + hello[2] / 2.0 - 195.0).abs() <= 0.5,
            "home centred at 390 {hello:?}"
        );
        tap(&mut rt, "sidebar-toggle");
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.state.sidebar_is_open(), "drawer opened");
        let again = presented_rect(&rt, "home-greeting");
        assert_eq!(
            (again[0], again[2]),
            (hello[0], hello[2]),
            "drawer moves nothing"
        );
    }
}

/// Long notes: the last row ends below where the old 150 fade began, and is still clear of it.
#[test]
fn the_dock_leaves_the_last_notes_row_clear_on_a_phone() {
    if in_parent("the_dock_leaves_the_last_notes_row_clear_on_a_phone") {
        return;
    }
    let detect = hex::SKIP_INSTALL_DETECT.replace(true);
    let mut rt = page_with((390.0, 844.0), || {
        let path = core::meetings_dir()
            .join(MEETING)
            .join("english-summary.json");
        let summary = serde_json::json!({
            "title": "Beta launch plan",
            "context": ["The group reviewed the launch plan. ".repeat(45)],
            "verify": ["Confirm the launch date."],
        });
        std::fs::write(path, summary.to_string()).unwrap();
    });
    hex::SKIP_INSTALL_DETECT.set(detect);
    rt.update(|s, _| {
        s.meeting_ui.tabs = false;
        scene_agents(s, &["codex"]);
        s.saved.messages.push(Message {
            role: "assistant".into(),
            text: "An earlier answer about the launch. ".repeat(8),
            ..Default::default()
        });
    });
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    assert!(meeting::phone(&rt.state));
    assert!(rect_of(&rt, "ask-thread")[3] > 78.0);
    rt.update(|_, tx| tx.scroll_key_to("verify-0", 0.0));
    rt.settle_all();
    rt.frame(0.0);
    let last = rect_of(&rt, "verify-0");
    let dock = rect_of(&rt, "ask-overlay");
    let viewport = rect_of(&rt, "meeting-scroll");
    assert!(
        last[1] >= viewport[1] && last[1] + last[3] <= dock[1].min(viewport[1] + viewport[3]),
        "the last summary row {last:?} is not clear of the dock {dock:?} in {viewport:?}"
    );
}

#[test]
fn the_dock_leaves_the_last_notes_row_clear() {
    if in_parent("the_dock_leaves_the_last_notes_row_clear") {
        return;
    }
    let long = || {
        let folder = core::meetings_dir().join(MEETING);
        let point = |kind: &str, text: &str| serde_json::json!({"type": kind, "text": text});
        let summary = serde_json::json!({
            "title": "Beta launch plan",
            "context": ["The team reviewed the new onboarding flow. The launch date and the pricing copy were the two open questions. ".repeat(24)],
            "topics": [
                {"title": "Launch date", "points": [
                    point("decided", "Launch in the second week of December, if the copy is done."),
                    point("decided", "Hold the launch review on Monday 1 December."),
                    point("fact", "The pricing page copy is still with Priya.")]},
                {"title": "Onboarding flow", "points": [
                    point("decided", "Cut step three down to one screen."),
                    point("fact", "Step three loses the most people in the survey."),
                    point("fact", "Test the shorter step with five customers.")]},
                {"title": "Survey results", "points": [
                    point("fact", "Four in ten people skip the account question."),
                    point("fact", "Whether to ask for the work email later.")]},
            ],
            "verify": ["The survey sample is 48 people, so treat the percentages as rough."],
        });
        std::fs::write(folder.join("english-summary.json"), summary.to_string()).unwrap();
    };
    let mut rt = page_with((1334.0, 900.0), long);
    rt.update(|_, tx| tx.scroll_to_bottom_instant("meeting-scroll"));
    rt.settle_all();
    rt.frame(0.0);
    let rect =
        |rt: &Runtime<State>, key: &str| rt.presented(key).unwrap_or_else(|| panic!("{key}")).0;
    let (last, dock) = (rect(&rt, "verify-0"), rect(&rt, "ask-overlay"));
    let scroll = rect(&rt, "meeting-scroll");
    assert!(
        last[1] + last[3] > scroll[1] + scroll[3] - 150.0,
        "the scene must reach into the old 150 fade"
    );
    assert!(
        last[1] + last[3] <= dock[1],
        "the last notes row {last:?} sits under the dock {dock:?}"
    );
    rt.update(|s, _| {
        s.saved.messages = ["What did we decide?", "The beta ships on Friday."]
            .iter()
            .zip(["user", "assistant"])
            .map(|(text, role)| Message {
                role: role.into(),
                text: (*text).into(),
                ..Default::default()
            })
            .collect()
    });
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    assert!(rect(&rt, "ask-thread")[3] > 0.0);
    assert!(rt.find("meeting-scroll-fade").is_none());
}

/// The saved meeting at `size` with a date and duration, two people, a project and the English-only
/// status: every item the meta row can show.
fn page_with_every_meta_item(size: (f32, f32)) -> Runtime<State> {
    page_with_meta(size, 1_793_955_600_000, 22, &["Maya", "Tom"], "Atlas 2")
}

fn page_with_meta(
    size: (f32, f32),
    start: i64,
    minutes: u64,
    people: &[&str],
    project: &str,
) -> Runtime<State> {
    let mut rt = page_with(size, || {
        let folder = core::meetings_dir().join(MEETING);
        let state = core::state_dir();
        std::fs::create_dir_all(&state).unwrap();
        for (path, value) in [
            (
                folder.join("manifest.json"),
                serde_json::json!({"status":"complete","created_at_ms":start,"duration_ms":minutes * 60_000}),
            ),
            (
                folder.join("english-summary.json"),
                serde_json::json!({"title":"Beta launch plan","context":[CONTEXT],"people":people,"made_by":{"language_passes":"english_only"},"to_settle":[{"question":"Who owns the beta checklist?"}]}),
            ),
            (
                folder.join("tasks.json"),
                serde_json::json!({"meeting_project":project}),
            ),
            (
                state.join("config.json"),
                serde_json::json!({"version":1,"features":{"projects":true}}),
            ),
            (
                state.join("projects.json"),
                serde_json::json!({"projects":[project]}),
            ),
        ] {
            std::fs::write(path, value.to_string()).unwrap();
        }
    });
    rt.update(|s, _| {
        while s.areas.refresh_pending {
            let event = s.events_rx.recv().expect("area worker finished");
            s.apply_event(event);
        }
    });
    rt.settle_all();
    rt.frame(0.0);
    rt
}

#[test]
fn the_meta_facts_show_date_and_duration_as_separate_items() {
    if in_parent("the_meta_facts_show_date_and_duration_as_separate_items") {
        return;
    }
    let start = 1_793_955_600_000_i64;
    let date = chrono::DateTime::from_timestamp_millis(start)
        .unwrap()
        .with_timezone(&chrono::Local)
        // S4 fact format change: was "%-d %b" (for example "6 Nov"), now includes weekday and time.
        .format("%a %-d %b, %H:%M")
        .to_string();
    let both = serde_json::json!({"status":"complete","created_at_ms":start,"duration_ms":1320000});
    let date_only = serde_json::json!({"status":"complete","created_at_ms":start});
    let duration_only = serde_json::json!({"status":"complete","duration_ms":1320000});
    let cases = [
        (both, Some(format!("Date: {date}")), true),
        (date_only, Some(format!("Date: {date}")), true),
        (duration_only, None, false),
    ];
    for (manifest, label, has_date) in cases {
        let rt = page_with(DEFAULT_SIZE, || {
            let path = core::meetings_dir().join(MEETING).join("manifest.json");
            std::fs::write(path, manifest.to_string()).unwrap();
        });
        assert!(rt.find("meeting-duration").is_none());
        assert!(rt.find("meeting-fact-separator").is_none());
        assert_eq!(rt.find("meeting-date").is_some(), has_date, "{label:?}");
        if let Some(label) = label {
            let facts = element(&rt, "meeting-facts");
            assert_eq!(facts.label.as_deref(), Some(label.as_str()));
            let shown: Vec<_> = rt
                .elements()
                .into_iter()
                .filter(|e| e.path.starts_with(&format!("{}/", facts.path)))
                .filter_map(|e| e.text)
                .collect();
            assert_eq!(shown, [label.trim_start_matches("Date: ")], "{label}");
        } else {
            assert!(rt.find("meeting-facts").is_none());
        }
    }
    let rt = page_with(DEFAULT_SIZE, || {
        let path = core::meetings_dir()
            .join(MEETING)
            .join("english-summary.json");
        std::fs::write(path, serde_json::json!({"people":[" "]}).to_string()).unwrap();
    });
    assert!(rt.find("meeting-people").is_none());
    assert!(rt.find("meeting-people-card").is_none());
}

#[test]
fn a_desktop_meeting_title_is_26_on_a_31_line() {
    if in_parent("a_desktop_meeting_title_is_26_on_a_31_line") {
        return;
    }
    assert_eq!(rect_of(&page(), "meeting-title")[3], 31.0);
}

#[test]
fn a_phone_page_has_a_31_line_title_then_facts_then_the_view_switch() {
    if in_parent("a_phone_page_has_a_31_line_title_then_facts_then_the_view_switch") {
        return;
    }
    let rt = page_with_every_meta_item((390.0, 900.0));
    let project = format!("meeting-project-{MEETING}");
    let more = format!("more-meeting-{MEETING}-button");
    let r = |key: &str| rect_of(&rt, key);
    // The page starts at the sidebar's 1 point divider; the gutter is 16 from there.
    let left = r("meeting-pane")[0] + 16.0;
    let title = r("meeting-title");
    assert_eq!((title[0], title[3]), (left + 38.0, 31.0), "title {title:?}");
    // S4 header order change: facts were below the controls; they now sit between title and controls.
    let (menu, facts_row, facts, view) = (
        r(&more),
        r("meeting-facts-row"),
        r("meeting-facts"),
        r("meeting-view"),
    );
    assert_eq!(menu[1], title[1], "More shares the title row");
    assert_eq!(
        menu[0] + menu[2],
        390.0 - 16.0,
        "the menu is at the right gutter"
    );
    assert_eq!(
        (facts_row[0], facts_row[1]),
        (left, title[1] + title[3] + 4.0)
    );
    assert_eq!(
        (view[0], view[1]),
        (left, facts_row[1] + facts_row[3] + 14.0)
    );
    assert!(rt.find("meeting-people").is_none());
    assert!(rt.find("meeting-duration").is_none());
    let (chip, status) = (r(&project), r("meeting-status"));
    assert!(
        chip[1] >= facts[1] + facts[3]
            || (chip[0] >= facts[0] + facts[2]
                && chip[1] + chip[3] / 2.0 == facts[1] + facts[3] / 2.0),
        "{chip:?} follows {facts:?}"
    );
    assert!(
        status[1] >= view[1] + view[3],
        "status {status:?} is below the switch {view:?}"
    );
    assert_eq!(r("sec-context")[0], left, "notes gutter");
    assert_inside(&rt, 390.0);
    for key in [
        "meeting-facts",
        "meeting-people-toggle",
        "meeting-status",
        &project,
        &more,
    ] {
        assert!(element(&rt, key).label.is_some(), "{key}");
    }
}

#[test]
fn the_tasks_sit_28_below_the_notes_on_a_phone() {
    if in_parent("the_tasks_sit_28_below_the_notes_on_a_phone") {
        return;
    }
    let rt = tasks_page((390.0, 900.0), true);
    let last = rect_of(&rt, "meeting-point-pt-0-1");
    let steps = rect_of(&rt, "meeting-next-steps");
    let tasks = rect_of(&rt, "meeting-actions");
    assert!(steps[1] >= last[1] + last[3]);
    assert_eq!(tasks[1] - (steps[1] + steps[3]), 28.0, "tasks {tasks:?}");
    assert_fluid_meeting_grid(&rt, 390.0);
}

#[test]
fn the_hidden_time_pill_leaves_the_whole_row_to_the_text_on_a_phone() {
    if in_parent("the_hidden_time_pill_leaves_the_whole_row_to_the_text_on_a_phone") {
        return;
    }
    let space = |rt: &Runtime<State>| {
        let row = rect_of(rt, "meeting-point-pt-0-0");
        (
            row,
            rect_of(rt, "meeting-point-text-pt-0-0")[2],
            row[2] - 16.0,
        )
    };
    let rt = page_with_cited_point_at((390.0, 900.0));
    let (row, text, free) = space(&rt);
    assert_eq!(text, free, "the text has the row's whole width");
    // The pill is still 6 from the row's right edge, and the pointer still reaches it.
    let pill = rect_of(&rt, "meeting-source-pt-0-0");
    assert_eq!(
        (pill[3], row[0] + row[2] - (pill[0] + pill[2])),
        (20.0, 6.0)
    );
    // On the wide page the pill is in the row, so the text has less.
    let (_, text, free) = space(&page_with_cited_point());
    assert!(text < free, "wide: {text} of {free}");
}

#[test]
fn the_stacked_meeting_centers_ask_in_the_pane() {
    if in_parent("the_stacked_meeting_centers_ask_in_the_pane") {
        return;
    }
    // Both widths fit the 640 column with room for the section marks.
    for size in [(800.0, 900.0), (1000.0, 900.0)] {
        let rt = page_at(size);
        assert!(
            rt.find("meeting-grid").is_some(),
            "{size:?}: no fixed column"
        );
        let dock = rect_of(&rt, "meeting-bottom-bar");
        let main = rect_of(&rt, "meeting-main");
        assert_eq!((dock[0], dock[2]), (main[0], main[2]), "{size:?}");
        let [px, _, pw, _] = rect_of(&rt, "ask-pill");
        let [x, _, w, _] = rect_of(&rt, "meeting-pane");
        assert_eq!((px + pw / 2.0, pw), (x + w / 2.0, 640.0), "{size:?}");
    }
}

/// What Hex reports while it records the invented meeting.
pub(super) fn hex_engine_recording() -> sidenote::hex_engine::EngineState {
    sidenote::hex_engine::EngineState {
        running: true,
        version: "test".into(),
        protocol: sidenote::hex_engine::PROTOCOL,
        recording: Some(sidenote::hex_engine::Recording {
            id: Some(MEETING.into()),
            title: None,
            since: None,
            elapsed_seconds: Some(724),
            started_at_ms: None,
        }),
        meeting_state: "recording".into(),
        dictating: Some(false),
        capture_state: "idle".into(),
        model: sidenote::hex_engine::ModelState {
            id: None,
            name: None,
            language: None,
            installed: None,
            preparing: None,
            downloaded_bytes: None,
        },
        labs: Default::default(),
    }
}

#[test]
fn the_phone_header_keeps_short_and_long_facts_inside_the_page() {
    if in_parent("the_phone_header_keeps_short_and_long_facts_inside_the_page") {
        return;
    }
    use chrono::TimeZone;

    let more = format!("more-meeting-{MEETING}-button");
    let project_key = format!("meeting-project-{MEETING}");
    let project = "Atlas Partner Operations and Launch Readiness";
    let people = [
        "Maya", "Tom", "Amir", "Asha", "Eli", "Inez", "Jin", "Lea", "Noor", "Ravi", "Rosa", "Zoe",
    ];
    let start = chrono::Local
        .with_ymd_and_hms(2026, 11, 28, 12, 0, 0)
        .unwrap()
        .timestamp_millis();
    for long in [false, true] {
        // The recording rail uses 57 points, leaving pages of 333 and 350.
        for (window, rail) in [
            (390.0, true),
            (340.0, false),
            (407.0, true),
            (360.0, false),
            (364.0, false),
            (365.0, false),
            (380.0, false),
            (390.0, false),
            (420.0, false),
        ] {
            let mut rt = if long {
                page_with_meta((window, 900.0), start, 105, &people, project)
            } else {
                page_with_every_meta_item((window, 900.0))
            };
            if rail {
                rt.update(|s, _| s.hex.status = Some(Ok(hex_engine_recording())));
                rt.frame(0.2);
                rt.settle_all();
            }
            if long {
                rt.update(|s, _| {
                    let meeting = s.meetings.iter_mut().find(|m| m.id == MEETING).unwrap();
                    meeting.title = format!("{}\nSync", "W".repeat(32));
                });
                rt.frame(0.0);
            }
            let page = window - if rail { 57.0 } else { 0.0 };
            let (title, facts_row, view, menu) = (
                rect_of(&rt, "meeting-title"),
                rect_of(&rt, "meeting-facts-row"),
                rect_of(&rt, "meeting-view"),
                rect_of(&rt, &more),
            );
            assert_eq!(
                menu[1], title[1],
                "page {page}, long facts {long}: More stays on the title row"
            );
            assert!(
                facts_row[1] >= title[1] + title[3] && view[1] >= facts_row[1] + facts_row[3],
                "page {page}, long facts {long}: title/facts/view order"
            );
            if long {
                let facts = element(&rt, "meeting-facts");
                let project_chip = element(&rt, &project_key);
                let date = chrono::DateTime::from_timestamp_millis(start)
                    .unwrap()
                    .with_timezone(&chrono::Local)
                    .format("%a %-d %b, %H:%M");
                let facts_label = format!("Date: {date}");
                assert_eq!(facts.label.as_deref(), Some(facts_label.as_str()));
                assert!(rt.find("meeting-duration").is_none());
                assert!(rt.find("meeting-people").is_none());
                let people_toggle = element(&rt, "meeting-people-toggle");
                assert_eq!(people_toggle.label.as_deref(), Some("People"));
                assert_eq!(people_toggle.expanded, Some(false));
                assert!(project_chip.label.as_deref().unwrap().contains(project));
                let title_right = title[0] + title[2];
                let glyphs: Vec<_> = rt
                    .instances
                    .iter()
                    .filter(|i| {
                        i.params[1] == rune::render::KIND_GLYPH
                            && i.rect[1] < title[1] + title[3]
                            && i.rect[1] + i.rect[3] > title[1]
                            && i.rect[0] >= title[0] - 0.5
                            && i.rect[0] < title_right
                    })
                    .map(|i| i.rect[0] + i.rect[2] - 1.0)
                    .collect();
                assert!(
                    !glyphs.is_empty() && glyphs.iter().all(|&right| right <= title_right + 0.5),
                    "page {page}: title glyph ink is missing or crosses the title box {title:?}: {glyphs:?}"
                );
                let pane = rect_of(&rt, "meeting-pane");
                for fact in [&facts, &project_chip] {
                    let [x, y, w, h] = fact.rect;
                    assert!(y + h <= view[1], "page {page}: {:?}", fact.label);
                    assert!(
                        w > 0.0
                            && h > 0.0
                            && x >= pane[0]
                            && x + w <= pane[0] + pane[2]
                            && y >= pane[1]
                            && y + h <= pane[1] + pane[3],
                        "page {page}: {:?} {:?} is outside the page {pane:?}",
                        fact.label,
                        fact.rect
                    );
                }
            }
            assert_inside(&rt, window);
        }
    }
}

#[test]
fn the_rail_mic_is_danger_red_not_amber_while_hex_records_on_a_phone() {
    if in_parent("the_rail_mic_is_danger_red_not_amber_while_hex_records_on_a_phone") {
        return;
    }
    let mut rt = page_at((390.0, 900.0));
    assert!(
        rt.find("rail-recording").is_none(),
        "no rail until it records"
    );
    rt.update(|s, _| {
        s.hex.status = Some(Ok(hex_engine_recording()));
    });
    rt.frame(0.2);
    let rail = element(&rt, "rail-recording");
    // Amber is a warning; a live status is danger. The test environment draws the dark theme.
    let p = theme::palette(true);
    let colours: Vec<_> = rt
        .elements()
        .into_iter()
        .filter(|e| e.path.starts_with(&format!("{}/", rail.path)))
        .filter_map(|e| e.text_color)
        .collect();
    assert!(
        colours.contains(&p.danger),
        "the mic is not danger red: {colours:?}"
    );
    assert!(!colours.contains(&p.warn), "the mic is amber");
}

/// Every `meeting-` element lies inside `width`.
fn assert_inside(rt: &Runtime<State>, width: f32) {
    for e in rt.elements() {
        let key = e.key.as_deref().unwrap_or_default();
        if key.starts_with("meeting-") || key.starts_with("more-meeting-") {
            assert!(
                e.rect[0] >= 0.0 && e.rect[0] + e.rect[2] <= width,
                "{key} {:?} runs past the window",
                e.rect
            );
        }
    }
}

#[test]
fn meeting_grid_keeps_its_strip_and_column_below_its_width_with_the_tasks_stacked() {
    if in_parent("meeting_grid_keeps_its_strip_and_column_below_its_width_with_the_tasks_stacked") {
        return;
    }
    // 1024 leaves 819 beside the sidebar, enough for the fixed reading column and its gutters.
    let mut rt = tasks_page_for_user((1024.0, 800.0), true);
    let r = |rt: &Runtime<State>, key: &str| rect_of(rt, key);
    let (grid, strip, main) = (
        r(&rt, "meeting-grid"),
        r(&rt, "meeting-grid-strip"),
        r(&rt, "meeting-main"),
    );
    assert_eq!((grid[2], strip[2], main[2]), (678.0, 32.0, 640.0));
    assert_eq!(
        strip[0] + strip[2],
        main[0],
        "the strip sits left of the notes"
    );
    // Centred in the page beside the sidebar.
    let (left, right) = (
        main[0] - nav::width(&rt.state),
        1024.0 - (main[0] + main[2]),
    );
    assert_eq!(left, right, "centred in the page");
    // The header, the notes and the tasks all start on the notes edge, and the menu ends on the
    // notes' right edge, not past it.
    let header = r(&rt, "meeting-header");
    assert_eq!((header[0], header[2]), (main[0] - 38.0, 678.0), "header");
    let menu = r(&rt, &format!("more-meeting-{MEETING}-button"));
    assert_eq!(
        menu[0] + menu[2],
        main[0] + main[2],
        "the menu is at the notes' right edge"
    );
    assert_eq!(r(&rt, "sec-context")[0], main[0], "notes");
    assert!(rt.find("meeting-tasks-column").is_none());
    let (last, tasks) = (r(&rt, "meeting-point-pt-0-1"), r(&rt, "meeting-actions"));
    let steps = r(&rt, "meeting-next-steps");
    assert!(steps[1] >= last[1] + last[3]);
    assert_eq!(
        tasks[1] - (steps[1] + steps[3]),
        28.0,
        "tasks below the notes"
    );
    // meeting-ph-rail: when stacked, task rows share the reading column edges.
    let task = r(&rt, "meeting-task-0");
    assert_eq!((task[0], task[2]), (main[0], main[2]), "task row {task:?}");
    // The Ask bar and the transcript sheet start on the notes edge too.
    assert_eq!(r(&rt, "meeting-bottom-bar")[0], main[0], "Ask bar");
    rt.update(|s, _| s.meeting_tab = meeting::Tab::Transcript);
    rt.frame(0.2);
    rt.settle_all();
    let sheet = r(&rt, "meeting-transcript-surface");
    assert_eq!((sheet[0], sheet[2]), (main[0], 640.0), "transcript sheet");
    assert_inside(&rt, 1024.0);
}

#[test]
fn meeting_page_below_the_strip_width_fills_the_page_and_never_overflows() {
    if in_parent("meeting_page_below_the_strip_width_fills_the_page_and_never_overflows") {
        return;
    }
    // 900 leaves 695 beside the sidebar. The 640 column fits, with room for the Sections chip.
    let mut rt = tasks_page((900.0, 800.0), true);
    assert_fluid_meeting_grid(&rt, 695.0);
    let notes = rect_of(&rt, "sec-context")[0];
    let left = nav::width(&rt.state);
    assert_eq!(notes, left + 27.5, "even gutters around 640");
    assert_eq!(
        rect_of(&rt, "meeting-title")[0],
        notes + 38.0,
        "title beside Back on the notes edge"
    );
    rt.update(|s, _| s.meeting_tab = meeting::Tab::Transcript);
    rt.frame(0.2);
    rt.settle_all();
    assert_eq!(
        rect_of(&rt, "meeting-transcript-surface")[0],
        notes,
        "transcript sheet on the notes edge"
    );
    assert_inside(&rt, 900.0);
}

/// Writes a summary with this `made_by` record into `folder`.
fn stamped_summary(folder: &std::path::Path, made_by: Option<serde_json::Value>) {
    let path = folder.join("english-summary.json");
    let mut summary: serde_json::Value = match std::fs::read(&path) {
        Ok(raw) => serde_json::from_slice(&raw).unwrap(),
        Err(_) => serde_json::json!({"title": "Beta launch plan", "context": [CONTEXT]}),
    };
    if let Some(by) = made_by {
        summary["made_by"] = by;
    }
    std::fs::create_dir_all(folder).unwrap();
    std::fs::write(path, summary.to_string()).unwrap();
}

/// Whether the saved meeting's Notes view says the transcript was English-only.
fn shows_english_only_note(made_by: Option<serde_json::Value>, stored: impl FnOnce()) -> bool {
    let rt = page_with(DEFAULT_SIZE, || {
        stamped_summary(&core::meetings_dir().join(MEETING), made_by);
        stored();
    });
    rt.find("meeting-english-only").is_some()
}
fn key_count(rt: &Runtime<State>, key: &str) -> usize {
    rt.elements()
        .into_iter()
        .filter(|e| e.key.as_deref() == Some(key))
        .count()
}

fn tap(rt: &mut Runtime<State>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.2);
}

fn page_with_language_fallback() -> Runtime<State> {
    page_with((390.0, 800.0), || {
        stamped_summary(
            &core::meetings_dir().join(MEETING),
            Some(serde_json::json!({"language_passes":"english_only"})),
        );
        let dir = core::state_dir().join("local/notes-jobs");
        std::fs::create_dir_all(&dir).unwrap();
        let job = serde_json::json!({
            "state": "done", "fallback": false, "tasks_failed": true,
            "transcript_revision": "a".repeat(64),
            "routing_fallbacks": [{"reason": {"cpu_language_models_missing": {"ready": 2}}}],
        });
        std::fs::write(dir.join(format!("{MEETING}.json")), job.to_string()).unwrap();
    })
}

#[test]
fn meeting_status_shows_language_facts_and_the_settings_link() {
    if in_parent("meeting_status_shows_language_facts_and_the_settings_link") {
        return;
    }
    let mut rt = page_with_language_fallback();
    let elements = rt.elements();
    let texts: Vec<_> = elements.iter().filter_map(|e| e.text.as_deref()).collect();
    // S4 status change: these facts were only inside the popover; now they are visible in the status control.
    assert!(texts.contains(&"English-only transcript. Hindi or Telugu parts may be missing."));
    assert!(texts.contains(&"Hindi and Telugu models are not installed yet; download them once in Settings, Models (about 567 MB). 2 of 4 ready. Notes use the recorded transcript."));
    tap(&mut rt, "meeting-status");
    tap(&mut rt, "meeting-status-settings");
    assert!(rt.state.hex_open);
    assert!(matches!(rt.state.hex.section, hex::Section::MeetingModels));
}

#[test]
fn meeting_language_status_has_no_task_sorting_title() {
    if in_parent("meeting_language_status_has_no_task_sorting_title") {
        return;
    }
    let rt = page_with_language_fallback();
    let elements = rt.elements();
    let texts: Vec<_> = elements.iter().filter_map(|e| e.text.as_deref()).collect();
    assert!(!texts.contains(&"Tasks not added to a project"));
    assert!(texts.contains(&"Not added to projects yet."));
}

/// A finished-notes job record for the invented meeting: "done", with these two flags.
fn write_done_job(fallback: bool, tasks_failed: bool) {
    let dir = core::state_dir().join("local/notes-jobs");
    std::fs::create_dir_all(&dir).unwrap();
    let job = serde_json::json!({
        "state": "done", "fallback": fallback, "tasks_failed": tasks_failed,
        "transcript_revision": "a".repeat(64), "routing_fallbacks": [],
    });
    std::fs::write(dir.join(format!("{MEETING}.json")), job.to_string()).unwrap();
}

#[test]
fn a_tabbed_meeting_names_the_tasks_notice_with_a_heading() {
    if in_parent("a_tabbed_meeting_names_the_tasks_notice_with_a_heading") {
        return;
    }
    let mut rt = page_with(DEFAULT_SIZE, || write_done_job(false, true));
    rt.update(|s, _| s.meeting_ui.tabs = true);
    rt.settle_all();
    rt.frame(0.0);
    // The heading's text is in a child of the keyed element.
    let root = format!("{}/", element(&rt, "sec-todo").path);
    let elements = rt.elements();
    assert!(
        elements
            .iter()
            .any(|e| e.path.starts_with(&root) && e.text.as_deref() == Some("Tasks"))
    );
    let texts: Vec<_> = elements.iter().filter_map(|e| e.text.as_deref()).collect();
    assert!(texts.contains(&"Not added to projects yet."));
}

#[test]
fn a_summary_stamped_english_only_shows_the_note() {
    if in_parent("a_summary_stamped_english_only_shows_the_note") {
        return;
    }
    let by = serde_json::json!({"helper": "claude", "language_passes": "english_only"});
    assert!(shows_english_only_note(Some(by), || {}));
}

#[test]
fn a_summary_stamped_routed_shows_nothing() {
    if in_parent("a_summary_stamped_routed_shows_nothing") {
        return;
    }
    let by = serde_json::json!({"helper": "claude", "language_passes": "routed"});
    assert!(!shows_english_only_note(Some(by), || {}));
}

#[test]
fn a_summary_with_no_language_record_hides_the_note() {
    if in_parent("a_summary_with_no_language_record_hides_the_note") {
        return;
    }
    // An older summary: it has a `made_by` record, but no word.
    let by = serde_json::json!({"helper": "claude", "model": "claude-sonnet-5-5"});
    assert!(!shows_english_only_note(Some(by), || {}));
}

#[test]
fn the_notes_job_record_cannot_hide_the_note() {
    if in_parent("the_notes_job_record_cannot_hide_the_note") {
        return;
    }
    // The job says it pinned a routed revision with no fallback; the summary says English only.
    let by = serde_json::json!({"language_passes": "english_only"});
    assert!(shows_english_only_note(Some(by), || {
        let dir = core::state_dir().join("local/notes-jobs");
        std::fs::create_dir_all(&dir).unwrap();
        let job = serde_json::json!({
            "state": "done", "fallback": false, "tasks_failed": false, "attempts": 1,
            "transcript_revision": "a".repeat(64), "routing_fallbacks": [],
        });
        std::fs::write(dir.join(format!("{MEETING}.json")), job.to_string()).unwrap();
    }));
}

#[test]
fn a_notes_banner_under_the_last_row_keeps_clear_of_it() {
    if in_parent("a_notes_banner_under_the_last_row_keeps_clear_of_it") {
        return;
    }
    let rt = page_with(DEFAULT_SIZE, || write_done_job(true, false));
    let (row, banner) = (
        rect_of(&rt, "meeting-point-pt-0-0"),
        rect_of(&rt, "notes-state-banner"),
    );
    assert_eq!(banner[1] - (row[1] + row[3]), 16.0, "gap to the last row");
}

#[test]
fn a_joined_meeting_shows_its_own_summarys_word() {
    if in_parent("a_joined_meeting_shows_its_own_summarys_word") {
        return;
    }
    // The first recording's own folder says routed; the joined meeting's notes say English only.
    let routed = serde_json::json!({"language_passes": "routed"});
    let english = serde_json::json!({"language_passes": "english_only"});
    assert!(shows_english_only_note(Some(routed), || {
        core::meeting_parts::Meeting::begin(&core::state_dir(), MEETING, 1_800_000_000_000)
            .unwrap();
        let joined = core::meeting_parts::inputs(&core::state_dir()).join(MEETING);
        std::fs::create_dir_all(&joined).unwrap();
        std::fs::write(joined.join("manifest.json"), r#"{"status":"complete"}"#).unwrap();
        stamped_summary(&joined, Some(english));
    }));
}

#[test]
fn deletion_cancels_delayed_ask_text_and_answers_in_all_scopes() {
    if in_parent("deletion_cancels_delayed_ask_text_and_answers_in_all_scopes") {
        return;
    }
    use sidenote::core::{
        meeting_delete::{
            DeleteError, Eligibility, MoveEvent, Phase, Storage, WriteStage, read_visibility,
            suppressed_ids,
        },
        memory::MemoryStore,
    };

    let mut rt = page_with(DEFAULT_SIZE, || {
        let root = core::state_dir();
        let config = serde_json::json!({"version":1,"features":{"people":true,"memory":true}});
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("config.json"), config.to_string()).unwrap();
        let mut prefs = core::UiPrefs::default();
        core::people::initialize(&mut prefs, &[]);
        prefs.save(&root).unwrap();
        let manifest =
            serde_json::json!({"status":"complete","created_at_ms":prefs.people_since_ms});
        let folder = core::meetings_dir().join(MEETING);
        std::fs::write(folder.join("manifest.json"), manifest.to_string()).unwrap();
        core::companies::Companies::save_company(
            &root,
            core::companies::Company {
                id: "fixture".into(),
                name: "Synthetic company".into(),
                ..Default::default()
            },
        )
        .unwrap();
        core::companies::Companies::link(
            &root,
            "Synthetic Person",
            core::companies::LinkIntent::Assign("fixture".into()),
            None,
        )
        .unwrap();
    });
    let state = &mut rt.state;
    let store = Storage::new(&core::meetings_dir(), &state.store.root).unwrap();
    state.meetings[0].summary.people = vec!["Synthetic Person".into()];
    let memory = MemoryStore::new(state.store.root.clone());
    let preview = memory.preview_migration().unwrap();
    memory
        .accept_migration(&preview.source_fingerprint)
        .unwrap();
    const MEMORY: &str = "Synthetic saved claim";
    let mut proposal: core::memory::MemoryProposal = serde_json::from_value(serde_json::json!({
        "op":"add", "text":MEMORY, "rationale":"Synthetic source",
        "sources":[{"type":"meeting", "reference":format!("[[{MEETING}@00:01]]")}]
    }))
    .unwrap();
    proposal.id = core::memory::proposal_id(&proposal);
    memory
        .stage_proposals(std::slice::from_ref(&proposal))
        .unwrap();
    memory.accept_proposal(&proposal.id).unwrap();
    state.memory.records = memory.load().unwrap().records;
    for scope in 0..3 {
        state.memory_open = scope == 1;
        state.selected = (scope == 0).then(|| MEETING.to_owned());
        state.companies.open = scope == 2;
        state.companies.selected = (scope == 2).then(|| "fixture".to_owned());
        let id = state.ask_key();
        let context = state.all_context(&Default::default()).text;
        assert!(context.contains(CONTEXT), "scope {scope}");
        if state.memory_open {
            assert!(context.contains(MEMORY));
        }
        for first in [
            AskProgress::Text {
                text: "Late text".into(),
            },
            AskProgress::Finished,
        ] {
            let mut run = AskRun::stand_in("fixture", &[], 0);
            run.live = true;
            run.visibility = *read_visibility();
            let cancel = run.cancel.clone();
            let (tx, rx) = mpsc::channel();
            tx.send(Ok("Late answer".into())).unwrap();
            run.rx = rx;
            state.asks.insert(id.clone(), run);

            let fail_after_publish = matches!(&first, AskProgress::Finished);
            let prior = core::mutation_generation();
            let result = store.delete(
                MEETING,
                "Synthetic".into(),
                1,
                |_| Ok(Eligibility::Ready),
                |event| {
                    if fail_after_publish && event == MoveEvent::Suppression(WriteStage::Published)
                    {
                        Err(std::io::Error::other("post-publication failure"))
                    } else {
                        Ok(())
                    }
                },
            );
            let receipt = match result {
                Ok(id) if !fail_after_publish => id,
                Err(DeleteError::Partial {
                    transaction,
                    failure,
                }) if fail_after_publish => {
                    assert_eq!(failure.source.to_string(), "post-publication failure");
                    transaction
                }
                _ => panic!("unexpected deletion result"),
            };
            assert_ne!(core::mutation_generation(), prior);
            let progress = |event| Event::Progress {
                id: id.clone(),
                generation: 0,
                event,
            };
            state.apply_event(progress(first));
            assert!(cancel.stopped());
            assert!(!state.asks.contains_key(&id));
            state.apply_event(progress(AskProgress::Finished));
            assert!(state.store.load(&id).unwrap().messages.is_empty());
            let suppressed = suppressed_ids(&state.store.root).unwrap();
            assert!(suppressed.contains(MEETING));
            let context = state.all_context(&suppressed).text;
            assert!(!context.contains(CONTEXT));
            assert!(!context.contains(MEMORY));
            assert_eq!(memory.load().unwrap().records.len(), 1);
            assert_eq!(store.recover(&receipt).unwrap(), Phase::Deleted);
            store.restore(&receipt).unwrap();
            if state.memory_open {
                let visible = suppressed_ids(&state.store.root).unwrap();
                assert!(state.all_context(&visible).text.contains(MEMORY));
            }
        }
    }
}

const MEETING_START: i64 = 1_800_000_000_000;
const OTHER_MEETING: &str = "1800000000001-2";

fn navigation_case(name: &str) -> Option<String> {
    const DESTINATION: &str = "SIDENOTE_TEST_NAV_DESTINATION";
    if let Ok(destination) = std::env::var(DESTINATION) {
        return Some(destination);
    }
    let storage = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/test-storage");
    std::fs::create_dir_all(&storage).unwrap();
    for destination in ["home", "meeting", "settings"] {
        let root = tempfile::tempdir_in(&storage).unwrap();
        let root = root.path();
        in_parent_with(name, |command| {
            command
                .env(DESTINATION, destination)
                .env("SIDENOTE_DATA_DIR", root.join("state"))
                .env("SIDENOTE_STATE_DIR", root.join("state"))
                .env("SIDENOTE_HEX_DIR", root.join("meetings"))
                .env("SIDENOTE_PEERS_DIR", root.join("peers"));
        });
    }
    None
}

fn write_result(folder: &std::path::Path, text: &str) {
    std::fs::create_dir_all(folder).unwrap();
    let summary = serde_json::json!({"title":"Synthetic meeting","context":[text]});
    std::fs::write(folder.join("english-summary.json"), summary.to_string()).unwrap();
}

fn navigation_page(stored: impl FnOnce()) -> Runtime<State> {
    page_with(DEFAULT_SIZE, || {
        write_result(&core::meetings_dir().join(OTHER_MEETING), CONTEXT);
        stored();
    })
}

fn navigate(rt: &mut Runtime<State>, destination: &str) {
    rt.update(|s, tx| match destination {
        "home" => s.go_meetings(),
        "meeting" => s.select(OTHER_MEETING, tx),
        "settings" => s.open_hex(),
        _ => unreachable!(),
    });
    rt.frame(0.0);
    assert_destination(rt, destination);
}

fn assert_destination(rt: &Runtime<State>, destination: &str) {
    assert_eq!(
        rt.state.selected.as_deref(),
        (destination == "meeting").then_some(OTHER_MEETING)
    );
    assert_eq!(rt.state.on_hex(), destination == "settings");
    assert!(!rt.state.on_live());
}

fn navigation_snapshot(s: &State) -> Event {
    let options = s.refresh_options();
    Event::Refreshed(refresh::Result {
        transcript: None,
        generation: core::mutation_generation(),
        options,
        data: Some(Box::new(refresh::Data::read(options))),
    })
}

fn refresh_navigation(rt: &mut Runtime<State>) {
    rt.update(|s, _| s.apply_event(navigation_snapshot(s)));
    rt.frame(0.0);
}

fn return_to_source(rt: &mut Runtime<State>) {
    rt.update(|s, tx| {
        s.select(MEETING, tx);
        s.finish_meeting_switch();
    });
    rt.settle_all();
    rt.frame(0.0);
    assert_eq!(rt.state.current().unwrap().id, MEETING);
}

/// Whether `text` shows outside the meeting list. List rows (keyed `meeting-<id>`) preview
/// the first summary line, so they are skipped: this checks the reading or live view.
fn assert_rendered(rt: &Runtime<State>, text: &str, visible: bool) {
    let elements = rt.elements();
    let rows: Vec<String> = elements
        .iter()
        .filter(|e| {
            e.key
                .as_deref()
                .and_then(|k| k.strip_prefix("meeting-"))
                .is_some_and(|id| id.starts_with(|c: char| c.is_ascii_digit()))
        })
        .map(|e| format!("{}/", e.path))
        .collect();
    let shown = elements.iter().any(|e| {
        e.text.as_deref() == Some(text) && !rows.iter().any(|row| e.path.starts_with(row))
    });
    assert_eq!(shown, visible, "{text}");
}

fn answer_ready(rt: &mut Runtime<State>, text: &str) -> core::ask::Cancel {
    let run = rt.state.asks.get_mut(MEETING).unwrap();
    run.live = true;
    run.visibility = *core::meeting_delete::read_visibility();
    let (tx, rx) = mpsc::channel();
    tx.send(Ok(text.into())).unwrap();
    run.rx = rx;
    run.cancel.clone()
}

#[test]
fn ask_finishes_on_its_meeting_after_navigation() {
    let Some(destination) = navigation_case("ask_finishes_on_its_meeting_after_navigation") else {
        return;
    };
    let mut rt = navigation_page(|| {});
    start_stop_fixture(&mut rt);
    let cancel = answer_ready(&mut rt, PARTIAL_ANSWER);
    navigate(&mut rt, &destination);
    assert!(rt.state.asks.contains_key(MEETING));
    assert!(!cancel.stopped());
    ask_fixture_progress(&mut rt, AskProgress::Finished);
    assert_destination(&rt, &destination);
    assert!(rt.state.saved.messages.is_empty());
    for id in [OTHER_MEETING, core::ALL_KEY] {
        assert!(rt.state.store.load(id).unwrap().messages.is_empty());
    }
    return_to_source(&mut rt);
    assert_eq!(rt.state.saved.messages.last().unwrap().text, PARTIAL_ANSWER);
    assert_rendered(&rt, PARTIAL_ANSWER, true);
}

#[test]
fn meeting_ask_stop_drops_a_queued_answer_and_later_text() {
    if in_parent("meeting_ask_stop_drops_a_queued_answer_and_later_text") {
        return;
    }
    let mut rt = page();
    start_stop_fixture(&mut rt);
    let cancel = answer_ready(&mut rt, "Late final answer");
    tap(&mut rt, "ask-stop");
    assert!(cancel.stopped());
    let text = "Late streamed answer".into();
    ask_fixture_progress(&mut rt, AskProgress::Text { text });
    assert!(rt.state.asks[MEETING].text.is_empty());
    ask_fixture_progress(&mut rt, AskProgress::Finished);
    assert!(rt.state.store.load(MEETING).unwrap().messages.is_empty());
    assert_eq!(rt.state.question.text, STOP_QUESTION);
    assert_no_ask_alert(&rt);
}

#[test]
fn meeting_ask_drops_the_answer_when_its_source_leaves_the_catalog() {
    if in_parent("meeting_ask_drops_the_answer_when_its_source_leaves_the_catalog") {
        return;
    }
    let mut rt = navigation_page(|| {});
    start_stop_fixture(&mut rt);
    let cancel = answer_ready(&mut rt, PARTIAL_ANSWER);
    navigate(&mut rt, "meeting");
    let folder = core::meetings_dir().join(MEETING);
    std::fs::remove_file(folder.join("english-summary.json")).unwrap();
    refresh_navigation(&mut rt);
    assert!(rt.state.meetings.iter().all(|m| m.id != MEETING));
    assert!(cancel.stopped());
    ask_fixture_progress(&mut rt, AskProgress::Finished);

    write_result(&folder, CONTEXT);
    refresh_navigation(&mut rt);
    return_to_source(&mut rt);
    let messages = &rt.state.saved.messages;
    assert!(messages.iter().all(|m| m.role != "assistant"));
}

fn generated_notes_page() -> Runtime<State> {
    navigation_page(|| {
        let root = core::state_dir();
        std::fs::create_dir_all(&root).unwrap();
        let folder = core::meetings_dir().join(MEETING);
        std::fs::write(root.join("config.json"), r#"{"version":1,"features":{"indic_engine":false},"notes":{"engine":"app","auto":false}}"#).unwrap();
        let manifest = r#"{"status":"complete","duration_ms":1000}"#;
        let lines = r#"{"start_ms":0,"end_ms":1000,"text":"Synthetic part","source":"microphone"}"#;
        std::fs::write(folder.join("manifest.json"), manifest).unwrap();
        std::fs::write(folder.join("transcript.ndjson"), lines).unwrap();
        let mut session =
            core::meeting_parts::Meeting::begin(&root, MEETING, MEETING_START).unwrap();
        session.pause(&root).unwrap();
    })
}
fn start_generated_notes(rt: &mut Runtime<State>) -> (std::path::PathBuf, serde_json::Value) {
    rt.update(|s, _| s.meeting_generate());
    assert_eq!(rt.state.live.as_ref().unwrap().phase, live::Phase::Making);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let wait = deadline.saturating_duration_since(Instant::now());
        if let Event::Hex(hex::Msg::NotesRequested { result, .. }) =
            rt.state.events_rx.recv_timeout(wait).unwrap()
        {
            result.unwrap();
            break;
        }
    }
    let root = core::state_dir();
    let status = root.join(format!("local/notes-jobs/{MEETING}.json"));
    let job: serde_json::Value = serde_json::from_slice(&std::fs::read(&status).unwrap()).unwrap();
    assert_eq!(job["state"], "queued");
    assert!(core::notes::status(OTHER_MEETING).is_none());
    (status, job)
}
fn finish_generated_notes(
    folder: &std::path::Path,
    status: &std::path::Path,
    mut job: serde_json::Value,
    result: &str,
) {
    write_result(folder, result);
    job["state"] = "done".into();
    job["fallback"] = false.into();
    job["tasks_failed"] = false.into();
    std::fs::write(status, job.to_string()).unwrap();
}
#[test]
fn generated_notes_finish_after_navigation() {
    let Some(destination) = navigation_case("generated_notes_finish_after_navigation") else {
        return;
    };
    let mut rt = generated_notes_page();
    let (status, job) = start_generated_notes(&mut rt);
    navigate(&mut rt, &destination);
    let root = core::state_dir();
    let folder = core::meeting_parts::inputs(&root).join(MEETING);
    const RESULT: &str = "Completed notes from the joined recording.";
    finish_generated_notes(&folder, &status, job, RESULT);
    refresh_navigation(&mut rt);
    assert_destination(&rt, &destination);
    assert!(rt.state.live.is_none());
    assert_rendered(&rt, RESULT, false);
    let session = core::meeting_parts::read(&root, MEETING).unwrap().unwrap();
    assert_eq!(session.notes_parts, session.requested_parts);
    assert_eq!(session.notes_parts, 1);
    return_to_source(&mut rt);
    assert_rendered(&rt, RESULT, true);
}

#[test]
fn summary_waits_for_its_meeting_after_navigation() {
    let Some(destination) = navigation_case("summary_waits_for_its_meeting_after_navigation")
    else {
        return;
    };
    let mut rt = navigation_page(|| {
        let hex = core::meetings_dir();
        for id in [MEETING, OTHER_MEETING] {
            std::fs::remove_file(hex.join(id).join("english-summary.json")).unwrap();
        }
        let manifest = hex.join(OTHER_MEETING).join("manifest.json");
        std::fs::write(manifest, r#"{"status":"complete"}"#).unwrap();
    });
    rt.update(|s, _| {
        s.go_home();
        live::scene_wait_for_summary(s, Some(MEETING), MEETING_START);
    });
    rt.frame(0.0);
    assert!(rt.state.on_live());
    navigate(&mut rt, &destination);
    let hex = core::meetings_dir();
    write_result(&hex.join(OTHER_MEETING), "The other meeting finished.");
    refresh_navigation(&mut rt);
    assert!(rt.state.live.is_some(), "the other meeting finished first");

    const RESULT: &str = "Completed summary from the stopped recording.";
    write_result(&hex.join(MEETING), RESULT);
    refresh_navigation(&mut rt);
    assert_destination(&rt, &destination);
    assert!(rt.state.live.is_none());
    assert_rendered(&rt, RESULT, false);
    return_to_source(&mut rt);
    assert_rendered(&rt, RESULT, true);
}

fn pending_summary_page(status: &str) -> Runtime<State> {
    navigation_page(|| {
        let folder = core::meetings_dir().join(MEETING);
        std::fs::remove_file(folder.join("english-summary.json")).unwrap();
        let manifest = serde_json::json!({"status":status,"created_at_ms":MEETING_START});
        std::fs::write(folder.join("manifest.json"), manifest.to_string()).unwrap();
    })
}
fn show_summary_wait(rt: &mut Runtime<State>, id: Option<&str>) {
    rt.update(|s, _| {
        s.go_home();
        live::scene_wait_for_summary(s, id, MEETING_START);
    });
    rt.frame(0.0);
    assert!(rt.state.on_live());
}
fn begin_summary_wait(rt: &mut Runtime<State>, id: Option<&str>) {
    show_summary_wait(rt, id);
    navigate(rt, "settings");
}
#[test]
fn a_no_id_summary_never_claims_a_meeting() {
    if in_parent("a_no_id_summary_never_claims_a_meeting") {
        return;
    }
    let mut rt = pending_summary_page("complete");
    begin_summary_wait(&mut rt, None);
    let hex = core::meetings_dir();
    let source = hex.join(MEETING);
    let held = hex.with_file_name("held-no-id-source");
    std::fs::rename(&source, &held).unwrap();
    write_result(
        &hex.join("1800000060000-4"),
        "A nearby meeting finished first.",
    );
    refresh_navigation(&mut rt);
    assert!(rt.state.live.is_some() && rt.state.live_ready.is_none());
    const RESULT: &str = "The real folder finished.";
    std::fs::rename(&held, &source).unwrap();
    write_result(&source, RESULT);
    refresh_navigation(&mut rt);
    assert!(rt.state.live.is_some() && rt.state.live_ready.is_none());
    assert_destination(&rt, "settings");
    assert_rendered(&rt, RESULT, false);
}
#[test]
fn a_no_id_wait_has_a_bounded_end() {
    if in_parent("a_no_id_wait_has_a_bounded_end") {
        return;
    }
    const NOTES: &str = "Synthetic personal notes before leaving.";
    let mut rt = pending_summary_page("complete");
    show_summary_wait(&mut rt, None);
    assert_rendered(&rt, live::NO_ID_COPY, true);
    assert_rendered(&rt, "Writing the summary", false);
    assert!(rt.find("live-go-meetings").is_none() && rt.find("live-back").is_some());
    rt.update(|s, _| s.live_notes = TextEdit::new(NOTES));
    let recovery = core::state_dir().join("unsaved-notes");
    std::fs::write(&recovery, "synthetic recovery blocker").unwrap();
    rt.settle_all();
    rt.frame(0.0);
    tap(&mut rt, "live-back");
    assert!(rt.state.on_live() && rt.state.live.as_ref().unwrap().close_failed);
    assert_eq!(rt.state.live_notes.text, NOTES);
    assert!(rt.find("live-save-warning").is_some());
    assert!(rt.find("live-transcript-surface").is_none());
    std::fs::remove_file(&recovery).unwrap();
    rt.update(|s, _| assert!(s.live_close()));
    rt.frame(0.0);
    tap(&mut rt, "live-back");
    assert!(rt.state.live.is_none() && rt.state.live_ready.is_none());
    assert_destination(&rt, "home");
    let mut copies = std::fs::read_dir(&recovery).unwrap();
    let copy = copies.next().unwrap().unwrap().path();
    assert_eq!(std::fs::read_to_string(copy).unwrap(), NOTES);
}
#[test]
fn unreadable_deletion_metadata_keeps_the_pending_wait() {
    if in_parent("unreadable_deletion_metadata_keeps_the_pending_wait") {
        return;
    }
    const RESULT: &str = "Summary owned after deletion metadata recovers.";
    let mut rt = pending_summary_page("complete");
    begin_summary_wait(&mut rt, Some(MEETING));
    let source = core::meetings_dir().join(MEETING);
    write_result(&source, RESULT);
    let deleted = core::state_dir().join("local/deleted-meeting-ids.json");
    std::fs::create_dir_all(deleted.parent().unwrap()).unwrap();
    std::fs::write(&deleted, "not json").unwrap();
    refresh_navigation(&mut rt);
    assert!(rt.state.live.is_some());
    std::fs::write(&deleted, "{}").unwrap();
    refresh_navigation(&mut rt);
    assert!(rt.state.live.is_none() && rt.state.live_ready.is_none());
    return_to_source(&mut rt);
    assert_rendered(&rt, RESULT, true);
}
fn delete_navigation_source() {
    use sidenote::core::meeting_delete::{Eligibility, Storage};
    let store = Storage::new(&core::meetings_dir(), &core::state_dir()).unwrap();
    store
        .delete(
            MEETING,
            "Synthetic".into(),
            1,
            |_| Ok(Eligibility::Ready),
            |_| Ok(()),
        )
        .unwrap();
}
#[test]
fn a_deleted_meeting_drops_late_notes_status_and_summary() {
    if in_parent("a_deleted_meeting_drops_late_notes_status_and_summary") {
        return;
    }
    let mut rt = pending_summary_page("complete");
    begin_summary_wait(&mut rt, Some(MEETING));
    navigate(&mut rt, "meeting");
    let hex = core::meetings_dir();
    let folder = hex.join(MEETING);
    const RESULT: &str = "Late notes from a deleted meeting.";
    write_result(&folder, RESULT);
    write_done_job(false, false);
    let stale = navigation_snapshot(&rt.state);
    delete_navigation_source();
    refresh_navigation(&mut rt);
    assert!(rt.state.live.is_none());
    rt.update(|s, _| s.apply_event(stale));
    assert!(rt.state.meetings.iter().all(|m| m.id != MEETING));
    write_result(&folder, RESULT);
    write_done_job(false, false);
    refresh_navigation(&mut rt);
    assert_destination(&rt, "meeting");
    assert!(rt.state.meetings.iter().all(|m| m.id != MEETING));
    assert!(!rt.state.ai_notes.jobs.contains_key(MEETING));
    assert!(rt.state.live.is_none() && rt.state.live_ready.is_none());
    assert_rendered(&rt, RESULT, false);
}
#[test]
fn a_missing_meeting_drops_its_pending_summary() {
    if in_parent("a_missing_meeting_drops_its_pending_summary") {
        return;
    }
    let mut rt = pending_summary_page("complete");
    begin_summary_wait(&mut rt, Some(MEETING));
    let folder = core::meetings_dir().join(MEETING);
    let detached = core::meetings_dir().with_file_name("detached-meeting");
    std::fs::rename(&folder, &detached).unwrap();
    refresh_navigation(&mut rt);
    assert!(rt.state.live.is_none());
    const RESULT: &str = "Late summary from a detached meeting.";
    write_result(&detached, RESULT);
    refresh_navigation(&mut rt);
    assert!(!folder.exists());
    assert!(rt.state.meetings.iter().all(|m| m.id != MEETING));
    assert!(rt.state.live.is_none() && rt.state.live_ready.is_none());
    assert_destination(&rt, "settings");
    assert_rendered(&rt, RESULT, false);
}
#[test]
fn generated_notes_drop_late_completion_after_source_loss() {
    const LOSS: &str = "SIDENOTE_TEST_NOTES_SOURCE_LOSS";
    let Ok(loss) = std::env::var(LOSS) else {
        for loss in ["catalog", "deleted"] {
            in_parent_with(
                "generated_notes_drop_late_completion_after_source_loss",
                |command| {
                    command.env(LOSS, loss);
                },
            );
        }
        return;
    };
    let mut rt = generated_notes_page();
    let (status, job) = start_generated_notes(&mut rt);
    navigate(&mut rt, "meeting");
    let root = core::state_dir();
    let folder = core::meeting_parts::inputs(&root).join(MEETING);
    let deleted = loss == "deleted";
    if deleted {
        delete_navigation_source();
    } else {
        std::fs::remove_file(folder.join("manifest.json")).unwrap();
    }
    refresh_navigation(&mut rt);
    assert!(rt.state.meetings.iter().all(|m| m.id != MEETING) && rt.state.live.is_none());
    const RESULT: &str = "Late notes from an unavailable source.";
    finish_generated_notes(&folder, &status, job, RESULT);
    refresh_navigation(&mut rt);
    assert_destination(&rt, "meeting");
    assert!(rt.state.meetings.iter().all(|m| m.id != MEETING));
    assert!(rt.state.live.is_none() && rt.state.live_ready.is_none());
    assert!(!rt.state.ai_notes.jobs.contains_key(MEETING));
    assert_rendered(&rt, RESULT, false);
    let saved = core::meeting_parts::read(&root, MEETING).unwrap();
    let notes_parts = saved.map(|session| session.notes_parts);
    assert_eq!(notes_parts, (!deleted).then_some(0));
}
#[test]
fn source_loss_retries_close_and_drops_late_generated_notes() {
    if in_parent("source_loss_retries_close_and_drops_late_generated_notes") {
        return;
    }
    const NOTES: &str = "Synthetic personal notes through source loss.";
    let mut rt = generated_notes_page();
    let (status, job) = start_generated_notes(&mut rt);
    navigate(&mut rt, "meeting");
    let root = core::state_dir();
    let folder = core::meeting_parts::inputs(&root).join(MEETING);
    let manifest = folder.join("manifest.json");
    let manifest_bytes = std::fs::read(&manifest).unwrap();
    let notes = folder.join("notes.md");
    rt.update(|s, _| s.live_notes = TextEdit::new(NOTES));
    std::fs::create_dir(&notes).unwrap();
    let recovery = root.join("unsaved-notes");
    std::fs::write(&recovery, "synthetic recovery blocker").unwrap();
    std::fs::remove_file(&manifest).unwrap();
    refresh_navigation(&mut rt);
    assert!(rt.state.meetings.iter().all(|m| m.id != MEETING));
    assert_eq!(rt.state.live_notes.text, NOTES);
    assert!(rt.state.live.as_ref().unwrap().close_failed);
    std::fs::remove_dir(&notes).unwrap();
    std::fs::remove_file(&recovery).unwrap();
    const RESULT: &str = "Late notes after a refused source-loss close.";
    std::fs::write(&manifest, manifest_bytes).unwrap();
    finish_generated_notes(&folder, &status, job, RESULT);
    rt.state.live_tick();
    rt.state.live_sync();
    refresh_navigation(&mut rt);
    assert!(rt.state.live.is_none() && rt.state.live_ready.is_none());
    assert_rendered(&rt, RESULT, false);
    let saved = core::meeting_parts::read(&root, MEETING).unwrap().unwrap();
    assert_eq!((saved.notes_parts, saved.requested_parts), (0, 1));
    assert_eq!(std::fs::read_to_string(&notes).unwrap(), NOTES);
}

#[cfg(windows)]
#[test]
fn suppression_failure_during_ui_apply_retries_unchanged_catalog() {
    if in_parent("suppression_failure_during_ui_apply_retries_unchanged_catalog") {
        return;
    }
    use std::{os::windows::fs::OpenOptionsExt, sync::atomic::Ordering};

    let mut rt = page();
    let state = &mut rt.state;
    let path = state.store.root.join("local/deleted-meeting-ids.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, b"{}").unwrap();
    state.config.features.memory = false;
    state.config.features.daily_check = false;
    let options = state.refresh_options();
    let snapshot = || {
        Event::Refreshed(refresh::Result {
            transcript: None,
            generation: core::mutation_generation(),
            options,
            data: Some(Box::new(refresh::Data::read(options))),
        })
    };
    let (handle, dirty) = refresh::observing_handle();
    state.scan_tx = Some(handle);
    let ready = snapshot();
    let before = refresh::metadata();
    let held = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .open(&path)
        .unwrap();
    state.apply_event(ready);
    assert!(state.meetings.is_empty());
    assert!(dirty.load(Ordering::Acquire));
    drop(held);
    assert!(before == refresh::metadata());
    state.apply_event(snapshot());
    assert_eq!(state.meetings[0].id, MEETING);
}

#[test]
fn live_resting_ask_bar_orders_controls_and_sizes_the_options_chip() {
    if in_parent("live_resting_ask_bar_orders_controls_and_sizes_the_options_chip") {
        return;
    }
    let mut rt = ask_page_fixture(DEFAULT_SIZE);
    rt.update(|s, _| {
        s.go_home();
        scene_live_dock(s, "recording", false);
        s.hex.status = Some(Ok(hex_engine_recording()));
    });
    settle_ask_bar(&mut rt);
    assert!(rt.state.on_live() && !rt.state.ask_open);
    let pill = rect_of(&rt, "ask-pill");
    assert_eq!((pill[2], pill[3]), (640.0, 48.0));
    assert!(rt.find("ask-bar-row").is_none());
    let capsule = rect_of(&rt, "recording-logo-pill");
    assert_eq!(capsule[3], 32.0, "recording capsule height");
    assert!(
        inside(capsule, pill),
        "capsule {capsule:?} outside pill {pill:?}"
    );
    assert!(
        ((capsule[1] + capsule[3] / 2.0) - (pill[1] + pill[3] / 2.0)).abs() <= 0.5,
        "capsule {capsule:?} not vertically centered in pill {pill:?}"
    );
    assert_eq!(element(&rt, "recording-logo-pill").fill, {
        let p = theme::palette(Env::default().system_dark);
        p.chip
    });
    assert!(rt.find("ask-mic").is_none(), "voice input is unavailable");
    for (before, after) in [
        ("recording-logo-pill", "ask-input"),
        ("ask-input", "ask-options"),
        ("ask-options", "ask-send"),
    ] {
        let (a, b) = (rect_of(&rt, before), rect_of(&rt, after));
        assert!(
            a[0] + a[2] <= b[0] + 0.5,
            "{before} must come before {after}: {a:?} vs {b:?}"
        );
    }
    let chip = element(&rt, "ask-options");
    assert_eq!(
        (chip.rect[2], chip.rect[3], chip.radius),
        (32.0, 32.0, 16.0)
    );
    assert!(rt.find("ask-scope").is_none());
    assert!(rt.find("ask-options-chevron").is_none());
    let provider = rect_of(&rt, "ask-options-provider");
    assert_eq!(provider[2..], [16.0, 16.0]);
    let close = |actual: f32, want: f32| (actual - want).abs() <= 0.5;
    assert!(
        close(
            provider[0] + provider[2] / 2.0,
            chip.rect[0] + chip.rect[2] / 2.0
        ),
        "provider mark centered horizontally"
    );
}

#[test]
fn transcript_ask_hint_is_absent_on_saved_and_live_pages() {
    if in_parent("transcript_ask_hint_is_absent_on_saved_and_live_pages") {
        return;
    }
    let mut rt = page_with(DEFAULT_SIZE, || {
        std::fs::write(
            core::meetings_dir()
                .join(MEETING)
                .join("english-transcript.md"),
            "[00:00:06.000] Maya (English): Bring the maps.\n".repeat(3),
        )
        .unwrap();
    });
    rt.update(|s, _| s.meeting_tab = meeting::Tab::Transcript);
    rt.settle_all();
    rt.frame(0.0);
    assert!(
        rt.find("transcript-ask-hint").is_none(),
        "saved meeting, This meeting"
    );
    rt.update(|s, _| s.set_ask_scope(true));
    rt.settle_all();
    rt.frame(0.0);
    assert!(rt.state.ask_settings.saved_all);
    assert!(
        rt.find("transcript-ask-hint").is_none(),
        "saved meeting, All notes"
    );
    let detect = hex::SKIP_INSTALL_DETECT.replace(true);
    let mut rt = page_at(DEFAULT_SIZE);
    hex::SKIP_INSTALL_DETECT.set(detect);
    rt.update(|s, _| {
        s.selected = None;
        super::live::parts_scene(s, "transcript");
        s.live.as_mut().unwrap().tab = super::live::LiveTab::Transcript;
    });
    rt.settle_all();
    rt.frame(0.0);
    assert!(
        rt.find("transcript-ask-hint").is_none(),
        "live meeting, This meeting"
    );
    rt.update(|s, _| s.set_ask_scope(true));
    rt.settle_all();
    rt.frame(0.0);
    assert!(rt.state.ask_settings.live_all);
    assert!(
        rt.find("transcript-ask-hint").is_none(),
        "live meeting, All notes"
    );
    rt.update(|s, _| {
        s.set_ask_scope(false);
        s.hex.status = Some(Ok(hex_engine_recording()));
    });
    rt.settle_all();
    rt.frame(0.0);
    assert!(rt.state.hex_recording() && !rt.state.ask_settings.live_all);
    assert!(
        rt.find("transcript-ask-hint").is_none(),
        "live recording, This meeting"
    );
    rt.update(|s, _| s.set_ask_scope(true));
    rt.settle_all();
    rt.frame(0.0);
    assert!(rt.state.ask_settings.live_all);
    assert!(
        rt.find("transcript-ask-hint").is_none(),
        "live recording, All notes"
    );
}

#[test]
fn live_transcript_tab_surface_sits_below_header_at_short_heights() {
    if in_parent("live_transcript_tab_surface_sits_below_header_at_short_heights") {
        return;
    }
    for width in [1334.0, 390.0] {
        for height in [600.0, 720.0, 900.0] {
            let detect = hex::SKIP_INSTALL_DETECT.replace(true);
            let mut rt = page_at((width, height));
            hex::SKIP_INSTALL_DETECT.set(detect);
            for phase in ["transcript", "paused"] {
                rt.update(|s, _| {
                    s.selected = None;
                    super::live::parts_scene(s, phase);
                    s.live.as_mut().unwrap().tab = super::live::LiveTab::Transcript;
                    scene_agents(s, &["codex"]);
                    s.saved.messages.clear();
                });
                rt.settle_all();
                rt.frame(0.0);
                let idle_pill = rect_of(&rt, "ask-pill");
                assert_eq!(idle_pill[3], 48.0);
                let paused = phase == "paused";
                let (action, label) = if paused {
                    ("meeting-resume", "Resume")
                } else {
                    ("meeting-pause", "Pause recording")
                };
                let keys = std::iter::once(action);
                let controls = element(&rt, "meeting-recording-control").path;
                let elements = rt.elements();
                let buttons = elements
                    .iter()
                    .filter(|e| e.role == "button" && e.path.starts_with(&controls));
                assert!(buttons.filter_map(|e| e.key.as_deref()).eq(keys.clone()));
                assert!(rt.find("ask-bar-row").is_none());
                let mut right = idle_pill[0] - 8.0;
                for key in keys {
                    let [x, y, w, h] = rect_of(&rt, key);
                    assert_eq!((w, h), (32.0, 32.0), "{key} at {width}");
                    assert!(x - right >= 8.0, "{key} at {width}");
                    assert!(y >= idle_pill[1] && y + h <= idle_pill[1] + idle_pill[3]);
                    right = x + w;
                    if key == action {
                        let pill = rect_of(&rt, "recording-logo-pill");
                        assert!(inside([x, y, w, h], pill));
                        assert!(inside(pill, idle_pill));
                        assert_eq!(pill[3], 32.0, "{key} capsule height at {width}");
                        right = pill[0] + pill[2];
                    }
                }
                if paused {
                    let generate = element(&rt, "meeting-generate");
                    let [x, y, w, h] = generate.rect;
                    let pane = rect_of(&rt, "live-pane");
                    assert_eq!(generate.label.as_deref(), Some("Generate notes"));
                    assert_eq!((h, generate.radius), (30.0, 15.0));
                    assert!(
                        (pane[1] + pane[3] - y - h - 78.0).abs() <= 1.0,
                        "generate pill at {width}: {generate:?} pane {pane:?}"
                    );
                    assert!(
                        (x + w / 2.0 - idle_pill[0] - idle_pill[2] / 2.0).abs() <= 1.0,
                        "generate pill centre at {width}"
                    );
                    assert!(
                        y + h <= idle_pill[1],
                        "generate pill overlaps the bar at {width}"
                    );
                }
                assert!(rect_of(&rt, "ask-input")[0] - right >= 8.0);
                assert!(rt.find("dock-recording-dot").is_none());
                assert_eq!(rect_of(&rt, "recording-pill-mark")[2..], [22.0, 22.0]);
                let action = element(&rt, action);
                assert_eq!(action.label.as_deref(), Some(label));
                let help = if paused { "Resume" } else { "Pause" };
                assert_eq!(action.help.as_deref().unwrap().lines().next(), Some(help));
                for answer in [false, true] {
                    if answer {
                        rt.update(|s, _| {
                            s.saved.messages.push(Message {
                                role: "assistant".into(),
                                text: "An answer.\n\n".repeat(40),
                                ..Default::default()
                            })
                        });
                    }
                    rt.settle_all();
                    rt.frame(0.0);
                    let surface = rect_of(&rt, "live-transcript-surface");
                    let header = rect_of(&rt, "screen-header");
                    let pill = rect_of(&rt, "ask-pill");
                    assert_eq!(idle_pill, pill);
                    let context = format!("{width}x{height} {phase} answer={answer}");
                    assert!(rt.find("live-notes").is_none(), "{context}");
                    assert_eq!(
                        surface[0],
                        header[0] + if width > 600.0 { 38.0 } else { 0.0 },
                        "{context}"
                    );
                    assert!(surface[1] >= header[1] + header[3], "{context}");
                    assert!(rt.find("transcript-ask-hint").is_none());
                    assert!(
                        !element(&rt, "live-transcript-surface")
                            .path
                            .contains("ask-overlay")
                    );
                    assert_eq!(key_count(&rt, "meeting-transcript"), 0);
                    assert_eq!(key_count(&rt, "live-panel-hide"), 0);
                }
            }
        }
    }

    // Exercise endpoint recovery through the live page, with a document and answer that scroll.
    use sidenote::core::provider::{Metrics, Settings};
    use sidenote::hex_engine::{Feature, Support};
    let detect = hex::SKIP_INSTALL_DETECT.replace(true);
    let mut rt = page_at((390.0, 600.0));
    hex::SKIP_INSTALL_DETECT.set(detect);
    for (remote, slow) in [(false, false), (false, true), (true, false), (true, true)] {
        rt.update(|s, _| {
            s.selected = None;
            super::live::parts_scene(s, "transcript");
            s.live.as_mut().unwrap().tab = super::live::LiveTab::Transcript;
            scene_agents(s, &["codex"]);
            s.live_notes = TextEdit::new("An invented note.\n".repeat(80));
            s.hex.status = Some(Ok(hex_engine_recording()));
            s.hex_apply(hex::Msg::Caps(
                "test".into(),
                Ok([(Feature::RecordStop, Support::Supported)].into()),
            ));
            s.saved.messages = vec![Message {
                role: "assistant".into(),
                text: "An earlier answer.\n\n".repeat(40),
                ..Default::default()
            }];
            let id = s.ask_key();
            s.asks.clear();
            s.ask_errors.clear();
            if slow {
                s.asks.insert(id.clone(), AskRun::stand_in("Codex", &[], 0));
            } else {
                s.ask_errors.insert(id.clone(), "Endpoint failed".into());
            }
            s.ask_settings.details_open = Some(id.clone());
            let connection = &mut s.ask_settings.connection;
            connection.settings = Settings {
                enabled: true,
                ..Settings::local()
            };
            if remote {
                connection.settings.base_url = "https://meeting-answers.example.invalid/v1".into();
            }
            connection
                .labels
                .insert(id.clone(), connection.settings.label());
            connection.slow.insert(id.clone());
            connection.metrics.insert(
                id,
                Metrics {
                    total_ms: 15_100,
                    ..Metrics::default()
                },
            );
        });
        rt.settle_all();
        rt.frame(0.0);
        let surface = rect_of(&rt, "live-transcript-surface");
        let header = rect_of(&rt, "screen-header");
        assert!(
            rt.find("live-notes").is_none(),
            "remote={remote}, slow={slow}"
        );
        assert_eq!(surface[0], header[0], "remote={remote}, slow={slow}");
        let below = surface[1] >= header[1] + header[3];
        assert!(below, "remote={remote}, slow={slow}");
        let retry = rect_of(&rt, "ask-connection-recovery-0");
        if remote {
            assert!(rect_of(&rt, "ask-connection-recovery-2")[1] > retry[1]);
        }
        assert!(rt.find("ask-endpoint-timing").is_some());
        rt.settle_all();
        rt.frame(0.0);
        for key in ["ask-pill", "ask-input", "meeting-pause"] {
            let [_, y, _, h] = rect_of(&rt, key);
            let [_, top, _, viewport] = rect_of(&rt, "ask-overlay");
            assert!(
                h > 0.0 && y >= top.max(0.0) && y + h <= (top + viewport).min(600.0),
                "{key} is out of reach: {y}+{h}, viewport {top}+{viewport}, remote={remote}, slow={slow}"
            );
        }
    }
    rt.update(|s, _| {
        s.go_home();
        let mut status = hex_engine_recording();
        status.recording.as_mut().unwrap().id = Some("1800000000000-2".into());
        s.hex.status = Some(Ok(status));
    });
    rt.settle_all();
    rt.frame(0.0);
    assert!(
        rt.find("recording-open").is_none(),
        "no titlebar chip on Home"
    );
    let [_, y, _, height] = rect_of(&rt, "meeting-pause");
    assert!(height > 0.0 && y >= 0.0 && y + height <= 600.0);
}

#[test]
fn live_transcript_tab_surface_sits_in_the_reading_column() {
    if in_parent("live_transcript_tab_surface_sits_in_the_reading_column") {
        return;
    }
    for (width, height) in [(1320.0, 900.0), (390.0, 844.0)] {
        let detect = hex::SKIP_INSTALL_DETECT.replace(true);
        let mut rt = page_at((width, height));
        hex::SKIP_INSTALL_DETECT.set(detect);
        rt.update(|s, _| {
            s.selected = None;
            super::live::parts_scene(s, "transcript");
            s.live.as_mut().unwrap().tab = super::live::LiveTab::Transcript;
            scene_agents(s, &["codex"]);
            s.saved.messages.clear();
        });
        rt.settle_all();
        rt.frame(0.0);
        let context = format!("live transcript section at {width}x{height}");
        let surface = rect_of(&rt, "live-transcript-surface");
        let header = rect_of(&rt, "screen-header");
        assert!(rt.find("live-notes").is_none(), "{context}");
        assert_eq!(
            surface[0],
            header[0] + if width > 600.0 { 38.0 } else { 0.0 },
            "{context}"
        );
        assert!(surface[1] >= header[1] + header[3], "{context}");
        let surface_path = element(&rt, "live-transcript-surface").path;
        assert!(!surface_path.contains("ask-overlay"), "{context}");
    }
}

#[test]
fn meeting_header_matches_design_spacing() {
    if in_parent("meeting_header_matches_design_spacing") {
        return;
    }
    let mut rt = page_with_every_meta_item(DEFAULT_SIZE);
    rt.update(|s, _| s.meeting_ui.side_panel_open = true);
    rt.settle_all();
    rt.frame(0.0);
    let rect = |key: &str| rect_of(&rt, key);
    let date = rect("meeting-date");
    let project = rect(&format!("meeting-project-{MEETING}"));
    assert!(rt.find("meeting-duration").is_none());
    assert!(rt.find("meeting-people").is_none());
    assert_eq!(
        element(&rt, "meeting-people-toggle").label.as_deref(),
        Some("People")
    );
    assert_eq!(date[3], 20.0);
    let divider = rect("meeting-project-divider");
    assert_eq!(divider[0] - (date[0] + date[2]), 4.0);
    assert_eq!(project[0] - (divider[0] + divider[2]), 4.0);
    assert_eq!(project[1], date[1]);
    let view = element(&rt, "meeting-view");
    let facts = rect("meeting-facts-row");
    assert_eq!(view.rect[1] - (facts[1] + facts[3]), 14.0);
    assert_eq!((view.rect[3], view.radius), (26.0, 8.0));
    for (i, key) in [(0, "segment0"), (2, "meeting-transcript")] {
        let label = rect(&format!("meeting-view-label-{i}"));
        assert!((rect(key)[2] - label[2] - 20.0).abs() < 0.01, "{key}");
    }
    assert!(rt.find("segment1").is_none());
    let more = format!("more-meeting-{MEETING}-button");
    assert_eq!(rect(&more)[1] - rect("meeting-title")[1], 1.5);
    let controls = rect("meeting-controls");
    let header = rect("meeting-header");
    assert_eq!(header[1] + header[3] - (controls[1] + controls[3]), 16.0);
    assert_eq!(rect("meeting-actions")[1] - header[1], 6.0);
}

#[test]
fn meeting_summary_keeps_scroll_across_the_rail_breakpoint() {
    if in_parent("meeting_summary_keeps_scroll_across_the_rail_breakpoint") {
        return;
    }
    let mut rt = page_at((1245.0, 500.0));
    rt.update(|s, _| {
        s.meeting_ui.side_panel_open = true;
        s.meetings[0].summary.verify = vec![POINT.into(); 40];
        s.meetings[0].summary.people = vec!["Priya".into()];
    });
    rt.settle_all();
    rt.frame(0.0);
    assert!(rt.find("meeting-tasks-column").is_some());
    rt.update(|_, tx| tx.scroll_to_instant("meeting-scroll", 0.0, 96.0));
    rt.settle_all();
    rt.frame(0.0);
    assert_eq!(element(&rt, "sec-context").scrolled[1], 96.0);
    rt.set_viewport((1200.0, 500.0), 1.0);
    rt.settle_all();
    rt.frame(0.0);
    assert!(rt.find("meeting-tasks-column").is_none());
    assert_eq!(element(&rt, "sec-context").scrolled[1], 96.0);
}

fn scrolled_meeting_summary(width: f32, sidebar_docked: bool) -> Runtime<State> {
    let mut rt = page_at((width, 500.0));
    assert!(rt.state.sidebar_docked());
    if !sidebar_docked {
        tap(&mut rt, "nav-collapse");
    }
    rt.update(|s, _| s.meetings[0].summary.verify = vec![POINT.into(); 40]);
    rt.settle_all();
    rt.frame(0.0);
    rt.update(|_, tx| tx.scroll_to_instant("meeting-scroll", 0.0, 96.0));
    rt.settle_all();
    rt.frame(0.0);
    assert_eq!(element(&rt, "sec-context").scrolled[1], 96.0);
    rt
}

#[test]
fn meeting_summary_keeps_scroll_when_resized_across_the_strip_breakpoint() {
    if in_parent("meeting_summary_keeps_scroll_when_resized_across_the_strip_breakpoint") {
        return;
    }
    let mut rt = scrolled_meeting_summary(909.0, true);
    for width in [908.0, 909.0] {
        rt.set_viewport((width, 500.0), 1.0);
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(element(&rt, "sec-context").scrolled[1], 96.0, "{width}");
    }
}

#[test]
fn meeting_summary_keeps_scroll_when_the_sidebar_reopens() {
    if in_parent("meeting_summary_keeps_scroll_when_the_sidebar_reopens") {
        return;
    }
    let mut rt = scrolled_meeting_summary(901.0, false);
    assert!(!rt.state.sidebar_docked());
    tap(&mut rt, "sidebar-toggle");
    rt.settle_all();
    rt.frame(0.0);
    assert!(rt.state.sidebar_docked());
    assert_eq!(element(&rt, "sec-context").scrolled[1], 96.0);
}

#[test]
fn meeting_rail_sections_match_design() {
    if in_parent("meeting_rail_sections_match_design") {
        return;
    }
    let mut rt = tasks_page_for_user(DEFAULT_SIZE, false);
    rt.update(|s, _| s.config.features.memory = true);
    rt.frame(0.0);
    assert!(rt.state.memory.settled.is_empty());
    assert!(rt.find("meeting-memory-card").is_none());
    rt.update(|s, _| {
        let meetings = core::meetings_dir();
        std::fs::write(meetings.join(MEETING).join("manifest.json"), "{}").unwrap();
        let store = core::settle::Store::new(s.store.root.clone(), meetings);
        store
            .publish_projects(
                MEETING,
                "Beta launch plan",
                &serde_json::json!({"meeting_project":"Atlas","tasks":[]}),
            )
            .unwrap();
        s.memory.settled = store.history().unwrap();
        let mut other = s.current().unwrap().clone();
        other.id = OTHER_MEETING.into();
        s.meetings.push(other);
    });
    rt.settle_all();
    rt.frame(0.0);
    let rect = |key: &str| rect_of(&rt, key);
    let rail = rect("meeting-actions");
    let tasks = rect("meeting-tasks-card");
    let closed = rect("meeting-rail-closed");
    let memory = rect("meeting-memory-card");
    assert!(rt.find("meeting-rail-caption").is_none());
    assert!(rt.find("meeting-questions-card").is_none());
    assert_eq!(tasks[1], rail[1]);
    assert!(closed[1] > tasks[1] + tasks[3]);
    assert!(memory[1] >= closed[1]);
    assert_eq!(element(&rt, "meeting-memory-toggle").expanded, Some(false));
    assert!(rt.find("meeting-settle-memory").is_none());
    let first = rect("meeting-task-0");
    assert_eq!(rect("meeting-task-1")[1] - (first[1] + first[3]), 8.0);

    rt.update(|_, tx| tx.focus("meeting-memory-toggle", true));
    rt.frame(0.0);
    assert!(element(&rt, "meeting-memory-toggle").focused);
    for (key, open) in [(Key::Enter, true), (Key::Text(" ".into()), false)] {
        rt.key(KeyEvent {
            key,
            mods: rune::Mods::default(),
        });
        rt.frame(0.2);
        assert_eq!(element(&rt, "meeting-memory-toggle").expanded, Some(open));
        assert_eq!(rt.find("meeting-settle-memory").is_some(), open);
    }
    let tap = |rt: &mut Runtime<State>, key| {
        let (x, y) = rt.find(key).unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.2);
    };
    tap(&mut rt, "meeting-memory-toggle");
    assert_eq!(element(&rt, "meeting-memory-toggle").expanded, Some(true));
    rt.update(|s, tx| s.select(OTHER_MEETING, tx));
    rt.frame(0.2);
    assert_eq!(rt.state.current().unwrap().id, OTHER_MEETING);
    rt.update(|s, tx| s.select(MEETING, tx));
    rt.frame(0.2);
    assert_eq!(element(&rt, "meeting-memory-toggle").expanded, Some(false));
    tap(&mut rt, "meeting-memory-toggle");
    tap(&mut rt, "meeting-settle-memory");
    assert!(rt.state.on_memory() && rt.state.memory.settle_all);
    assert_eq!(rt.state.memory.settle_meeting.as_deref(), Some(MEETING));
}

#[test]
fn home_and_tasks_keep_the_shared_ask_placement() {
    on_ask_bar_pages("home_and_tasks_keep_the_shared_ask_placement", |rt, _| {
        let [x, y, w, h] = rect_of(rt, "ask-pill");
        let [dock_x, dock_y, dock_w, dock_h] = rect_of(rt, "ask-overlay");
        assert_eq!((w, h), (640.0, 48.0));
        assert_eq!(x + w / 2.0, dock_x + dock_w / 2.0);
        assert_eq!(dock_y + dock_h - y - h, 14.0);
    });
}

fn wait_for_memory_startup(rt: &mut Runtime<State>) {
    // Dev starts a Memory refresh at startup whose reply replaces the record list.
    memory::wait_for_workers(rt);
}

fn ask_memory_fixture(size: (f32, f32)) -> Runtime<State> {
    let mut rt = ask_page_fixture(size);
    wait_for_memory_startup(&mut rt);
    rt.update(|s, _| {
        s.go_home();
        s.memory_open = true;
        s.memory.migrated = true;
        s.memory.tab = memory::Tab::All;
        s.memory.records = vec![serde_json::from_value(serde_json::json!({
            "id": "ask-record", "type": "decision", "text": "Synthetic decision", "project": "Demo",
            "people": [], "sources": [], "first_seen": null, "last_confirmed": null,
            "status": "active", "basis": "source_supported", "supersedes": null,
            "updated_at": "2026-11-01T00:00:00Z", "source_fingerprint": "synthetic"
        }))
        .unwrap()];
    });
    rt
}

#[test]
fn ask_centres_on_the_list_beside_detail_panes() {
    if in_parent("ask_centres_on_the_list_beside_detail_panes") {
        return;
    }
    let mut rt = ask_memory_fixture((1320.0, 900.0));
    for (page, panel, list) in [
        ("memory-pane", "memory-panel", "memory-scroll"),
        ("tasks-pane", "tasks-panel", "tasks-primary"),
        ("check-pane", "check-panel", "check-scroll"),
    ] {
        rt.update(|s, _| match page {
            "memory-pane" => s.open_record("ask-record"),
            "tasks-pane" => {
                s.set_view(tasks::View::Tasks);
                s.tasks.layout = core::TasksLayout::List;
                s.open_add();
            }
            "check-pane" => {
                s.go_home();
                s.check_open = true;
                s.check.report_open = true;
                let mut report = fade_check_report();
                report.content.findings[0].id = "ask-finding".into();
                s.check.report = Some(report);
                s.open_finding("ask-finding");
            }
            _ => unreachable!(),
        });
        for (width, folded_split, docked_split) in [
            (1320.0, true, true),
            (900.0, true, false),
            (820.0, true, false),
            (640.0, false, false),
            (360.0, false, false),
        ] {
            rt.set_viewport((width, 900.0), 1.0);
            for (docked, split) in [(false, folded_split), (true, docked_split)] {
                rt.update(|s, _| s.sidebar_open.set(docked));
                settle_ask_bar(&mut rt);
                let [page_x, _, page_w, _] = presented_rect(&rt, page);
                let [detail_x, _, detail_w, _] = presented_rect(&rt, panel);
                let [pill_x, _, pill_w, pill_h] = presented_rect(&rt, "ask-pill");
                let (column_x, column_w) = if split {
                    let [list_x, _, list_w, _] = presented_rect(&rt, list);
                    assert_eq!(detail_w, 372.0, "{page} at {width}, docked={docked}");
                    assert!((list_x + list_w - detail_x).abs() <= 1.0);
                    (list_x, list_w)
                } else {
                    assert_eq!((detail_x, detail_w), (page_x, page_w));
                    (page_x, page_w)
                };
                assert_eq!(pill_h, 48.0);
                assert!((pill_w - 640.0_f32.min(column_w - 32.0)).abs() <= 1.0);
                assert!(
                    (pill_x + pill_w / 2.0 - column_x - column_w / 2.0).abs() <= 1.0,
                    "{page} at {width}, docked={docked}, split={split}"
                );
            }
        }
    }
}

#[test]
fn opening_and_closing_a_memory_record_keeps_ask_focus_draft_and_scroll() {
    if in_parent("opening_and_closing_a_memory_record_keeps_ask_focus_draft_and_scroll") {
        return;
    }
    let mut rt = ask_memory_fixture((1320.0, 900.0));
    rt.update(|s, _| {
        s.saved.messages = vec![
            Message {
                role: "user".into(),
                text: "What did we decide?".into(),
                ..Default::default()
            },
            Message {
                role: "assistant".into(),
                text: "This is a synthetic answer with room to scroll.\n\n".repeat(36),
                ..Default::default()
            },
        ];
    });
    settle_ask_bar(&mut rt);
    focus_ask_card(&mut rt);
    rt.key(Key::Text("Keep this Ask draft".into()).into());
    rt.update(|_, tx| tx.scroll_to_y("thread-scroll", 180.0));
    settle_ask_bar(&mut rt);

    let answer = rt.state.msg_key(1);
    let scroll = element(&rt, &answer).scrolled[1];
    assert!(scroll > 0.0);
    let closed_pill = presented_rect(&rt, "ask-pill");
    let input = ask_editor(&rt);
    assert!(input.focused);

    for open in [true, false] {
        rt.update(|s, _| {
            if open {
                s.open_record("ask-record");
            } else {
                s.close_record();
            }
        });
        settle_ask_bar(&mut rt);
        assert_eq!(rt.presented("memory-panel").is_some(), open);
        let pill = presented_rect(&rt, "ask-pill");
        let shift = if open { 186.0 } else { 0.0 };
        assert!((pill[0] - closed_pill[0] + shift).abs() <= 1.0);
        let [thread_x, _, thread_w, _] = presented_rect(&rt, "ask-thread");
        assert!((thread_x + thread_w / 2.0 - pill[0] - pill[2] / 2.0).abs() <= 1.0);
        let editor = ask_editor(&rt);
        assert_eq!(editor.path, input.path);
        assert!(editor.focused && rt.state.ask_open);
        assert_eq!(rt.state.question.text, "Keep this Ask draft");
        assert_eq!(element(&rt, &answer).scrolled[1], scroll);
    }
}

/// Presses a real control with the mouse and types one letter, which must reach the question.
fn press_and_keep_typing(rt: &mut Runtime<State>, key: &str) {
    let before = rt.state.question.text.clone();
    tap(rt, key);
    settle_ask_bar(rt);
    assert!(ask_editor(rt).focused, "{key} took the caret from Ask");
    rt.key(Key::Text("x".into()).into());
    rt.frame(0.0);
    assert_eq!(rt.state.question.text, format!("{before}x"), "{key}");
}

#[test]
fn pressing_a_memory_record_and_its_close_keeps_the_ask_caret() {
    if in_parent("pressing_a_memory_record_and_its_close_keeps_the_ask_caret") {
        return;
    }
    for (width, controls) in [
        (1320.0, &["panel-close"][..]),
        (640.0, &["panel-close", "panel-back"][..]),
    ] {
        let mut rt = ask_memory_fixture((width, 900.0));
        settle_ask_bar(&mut rt);
        focus_ask_card(&mut rt);
        rt.key(Key::Text("Keep this draft".into()).into());
        for tab in [memory::Tab::All, memory::Tab::Accepted] {
            rt.update(|s, _| s.memory.tab = tab);
            settle_ask_bar(&mut rt);
            for close in controls {
                press_and_keep_typing(&mut rt, "mrow-ask-record");
                assert!(rt.state.memory.panel);
                press_and_keep_typing(&mut rt, close);
                assert!(!rt.state.memory.panel);
            }
        }
    }
}

#[test]
fn pressing_a_check_finding_and_its_close_keeps_the_ask_caret() {
    if in_parent("pressing_a_check_finding_and_its_close_keeps_the_ask_caret") {
        return;
    }
    for (width, controls) in [
        (1320.0, &["panel-close"][..]),
        (640.0, &["panel-close", "panel-back"][..]),
    ] {
        let mut rt = ask_page_fixture((width, 900.0));
        rt.update(|s, _| {
            s.go_home();
            s.check_open = true;
            s.check.report_open = true;
        });
        settle_ask_bar(&mut rt);
        focus_ask_card(&mut rt);
        rt.key(Key::Text("Keep this draft".into()).into());
        rt.update(|s, _| {
            let mut report = fade_check_report();
            report.content.findings.truncate(1);
            report.content.findings[0].id = "ask-finding".into();
            s.check.report = Some(report);
        });
        settle_ask_bar(&mut rt);
        for close in controls {
            press_and_keep_typing(&mut rt, "frow-0");
            assert!(rt.state.check.panel);
            press_and_keep_typing(&mut rt, close);
            assert!(!rt.state.check.panel);
        }
    }
}

#[test]
fn a_memory_record_opened_without_ask_still_takes_and_drops_focus() {
    if in_parent("a_memory_record_opened_without_ask_still_takes_and_drops_focus") {
        return;
    }
    let mut rt = ask_memory_fixture((1320.0, 900.0));
    settle_ask_bar(&mut rt);
    for keyboard in [false, true] {
        for (key, open) in [("mrow-ask-record", true), ("panel-close", false)] {
            if keyboard {
                rt.update(|_, tx| tx.focus(key, true));
                rt.key(Key::Enter.into());
            } else {
                tap(&mut rt, key);
            }
            settle_ask_bar(&mut rt);
            assert_eq!(rt.state.memory.panel, open, "keyboard={keyboard}");
            let focused = rt.elements().into_iter().find(|e| e.focused && !e.exiting);
            assert_eq!(
                focused.and_then(|e| e.key).as_deref(),
                open.then_some(key),
                "keyboard={keyboard}"
            );
        }
    }
}

#[test]
fn memory_ask_keeps_the_top_paragraph_when_a_detail_reflows_the_thread() {
    if in_parent("memory_ask_keeps_the_top_paragraph_when_a_detail_reflows_the_thread") {
        return;
    }
    const ANCHOR: &str = "The rehearsal is scheduled for Thursday morning.";
    let mut rt = ask_memory_fixture((820.0, 900.0));
    rt.update(|s, _| {
        s.sidebar_open.set(false);
        let wrapping =
            "The staging checklist covers access, sample data, smoke tests and rollback. "
                .repeat(12);
        let paragraph = wrapping.trim_end();
        s.saved.messages = vec![
            Message {
                role: "user".into(),
                text: "What is the rehearsal plan?".into(),
                ..Default::default()
            },
            Message {
                role: "assistant".into(),
                text: [
                    paragraph, paragraph, ANCHOR, paragraph, paragraph, paragraph,
                ]
                .join("\n\n"),
                ..Default::default()
            },
        ];
    });
    settle_ask_bar(&mut rt);

    let paragraph = |rt: &Runtime<State>| {
        rt.elements()
            .into_iter()
            .find(|e| e.text.as_deref() == Some(ANCHOR) && !e.exiting)
            .expect("the anchor paragraph in the Ask answer")
    };
    let assert_at_top = |rt: &Runtime<State>| {
        let offset = paragraph(rt).rect[1] - rect_of(rt, "thread-scroll")[1];
        assert!(
            (offset - 1.0).abs() <= 2.0,
            "paragraph starts {offset}px below the viewport top"
        );
    };

    let path = paragraph(&rt).path;
    rt.update(|_, tx| tx.scroll_key_to(path, 1.0));
    settle_ask_bar(&mut rt);
    let scroll_before = paragraph(&rt).scrolled[1];
    assert!(scroll_before > 0.0);
    assert_eq!(presented_rect(&rt, "ask-thread")[2], 620.0);
    assert_at_top(&rt);

    for (open, thread_width) in [(true, 416.0), (false, 620.0)] {
        rt.update(|s, _| {
            if open {
                s.open_record("ask-record");
            } else {
                s.close_record();
            }
        });
        settle_ask_bar(&mut rt);
        assert_eq!(rt.presented("memory-panel").is_some(), open);
        assert_eq!(presented_rect(&rt, "ask-thread")[2], thread_width);
        assert_at_top(&rt);
        if open {
            assert!(
                paragraph(&rt).scrolled[1] > scroll_before,
                "the text above the paragraph reflows"
            );
        }
    }
}

/// A two-message all-meetings thread on Memory, long enough to scroll, moved with the wheel.
fn scrolled_memory_thread(dy: f32) -> Runtime<State> {
    let mut rt = ask_memory_fixture((1320.0, 900.0));
    rt.update(|s, _| {
        s.saved.messages = long_ask_thread("first");
        s.store.save(core::ALL_KEY, &s.saved).unwrap();
    });
    settle_ask_bar(&mut rt);
    wheel_ask_thread(&mut rt, dy);
    rt
}

fn long_ask_thread(id: &str) -> Vec<Message> {
    vec![
        Message {
            role: "user".into(),
            text: "What did Northwind decide?".into(),
            id: Some(format!("{id}-question")),
            ..Default::default()
        },
        Message {
            role: "assistant".into(),
            text: "This is a synthetic answer with room to scroll.\n\n".repeat(36),
            id: Some(format!("{id}-answer")),
            ..Default::default()
        },
    ]
}

fn wheel_ask_thread(rt: &mut Runtime<State>, dy: f32) {
    let [x, y, w, h] = presented_rect(rt, "thread-scroll");
    rt.wheel(x + w / 2.0, y + h / 2.0, dy);
    settle_ask_bar(rt);
}

fn ask_thread_offset(rt: &Runtime<State>) -> f32 {
    element(rt, &rt.state.msg_key(1)).scrolled[1]
}

#[test]
fn the_ask_thread_keeps_its_place_from_memory_to_home_and_back() {
    if in_parent("the_ask_thread_keeps_its_place_from_memory_to_home_and_back") {
        return;
    }
    let mut rt = scrolled_memory_thread(-300.0);
    let place = ask_thread_offset(&rt);
    assert!(place > 100.0, "the wheel moved the thread to {place}");

    tap(&mut rt, "nav-home");
    settle_ask_bar(&mut rt);
    assert!(rt.state.page() == nav::Page::Home);
    assert!((ask_thread_offset(&rt) - place).abs() <= 1.0);

    wheel_ask_thread(&mut rt, -120.0);
    let place = ask_thread_offset(&rt);
    tap(&mut rt, "view-memory");
    settle_ask_bar(&mut rt);
    assert!(rt.state.page() == nav::Page::Memory);
    assert!((ask_thread_offset(&rt) - place).abs() <= 1.0);
}

#[test]
fn an_ask_thread_left_at_its_end_while_answering_opens_at_its_end() {
    if in_parent("an_ask_thread_left_at_its_end_while_answering_opens_at_its_end") {
        return;
    }
    let mut rt = scrolled_memory_thread(0.0);
    let answer = |rt: &mut Runtime<State>, lines: usize| {
        rt.update(|s, _| {
            let mut run = crate::ui::AskRun::stand_in("Codex", &[], 0);
            run.text = "A synthetic reply that is still being written.\n\n".repeat(lines);
            s.asks.insert(core::ALL_KEY.into(), run);
        });
        settle_ask_bar(rt);
    };
    answer(&mut rt, 4);
    wheel_ask_thread(&mut rt, -9000.0);
    let old_end = ask_thread_offset(&rt);
    answer(&mut rt, 12);

    tap(&mut rt, "nav-home");
    settle_ask_bar(&mut rt);
    let opened = ask_thread_offset(&rt);
    assert!(opened > old_end + 50.0, "{opened} after {old_end}");
    wheel_ask_thread(&mut rt, -9000.0);
    assert!((ask_thread_offset(&rt) - opened).abs() <= 1.0);
}

#[test]
fn another_ask_scope_or_chat_never_gets_the_kept_place() {
    if in_parent("another_ask_scope_or_chat_never_gets_the_kept_place") {
        return;
    }
    let mut rt = scrolled_memory_thread(-300.0);
    assert!(ask_thread_offset(&rt) > 100.0);
    rt.update(|s, tx| {
        let mut saved = s.store.load(MEETING).unwrap();
        saved.messages = long_ask_thread("meeting");
        s.store.save(MEETING, &saved).unwrap();
        s.select(MEETING, tx);
        s.set_ask_scope(false);
        s.finish_meeting_switch();
        s.pending_thread = None;
    });
    settle_ask_bar(&mut rt);
    assert_eq!(rt.state.ask_key(), MEETING);
    assert!(ask_thread_offset(&rt) < 50.0);

    let mut rt = scrolled_memory_thread(-300.0);
    assert!(ask_thread_offset(&rt) > 100.0);
    tap(&mut rt, "ask-clear");
    settle_ask_bar(&mut rt);
    assert!(rt.state.saved.messages.is_empty());
    tap(&mut rt, "nav-home");
    rt.update(|s, _| s.saved.messages = long_ask_thread("second"));
    settle_ask_bar(&mut rt);
    assert!(ask_thread_offset(&rt) < 50.0);
}

/// After Stop the live page writes notes with the stopped meeting still attached: Ask stays on
/// that meeting instead of falling back to every meeting.
#[test]
fn stopped_meeting_ask_stays_on_that_meeting_while_notes_are_made() {
    if in_parent("stopped_meeting_ask_stays_on_that_meeting_while_notes_are_made") {
        return;
    }
    let mut rt = page();
    rt.update(|s, _| {
        super::live::parts_scene(s, "writing");
        assert_eq!(s.live.as_ref().unwrap().phase, live::Phase::Making);
        assert_eq!(
            s.live.as_ref().unwrap().session.as_ref().unwrap().id,
            MEETING
        );
        s.selected = None;
        s.live_open = true;
        s.load_saved();
    });
    assert!(rt.state.on_live());
    rt.update(|s, _| {
        s.store
            .append_message(
                MEETING,
                Message {
                    role: "user".into(),
                    text: "Synthetic stopped question".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        s.load_saved();
    });
    settle_ask_bar(&mut rt);
    assert_eq!(rt.state.ask_meeting_id(), Some(MEETING));
    assert_eq!(rt.state.ask_key(), MEETING);
    let caption = element(&rt, "ask-caption");
    let shown = caption
        .text
        .clone()
        .or(caption.label.clone())
        .unwrap_or_default();
    assert!(shown.contains("this meeting"), "{shown:?}");
    assert!(!shown.contains("all your meetings"), "{shown:?}");
}

/// A paused meeting keeps its Ask scope: the same stopped-meeting setup one phase earlier.
#[test]
fn paused_meeting_ask_stays_on_that_meeting() {
    if in_parent("paused_meeting_ask_stays_on_that_meeting") {
        return;
    }
    let mut rt = page();
    rt.update(|s, _| {
        super::live::parts_scene(s, "paused");
        assert_eq!(s.live.as_ref().unwrap().phase, live::Phase::Paused);
        assert_eq!(
            s.live.as_ref().unwrap().session.as_ref().unwrap().id,
            MEETING
        );
        s.selected = None;
        s.live_open = true;
        s.load_saved();
    });
    assert!(rt.state.on_live());
    rt.update(|s, _| {
        s.store
            .append_message(
                MEETING,
                Message {
                    role: "user".into(),
                    text: "Synthetic paused question".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        s.load_saved();
    });
    settle_ask_bar(&mut rt);
    assert_eq!(rt.state.ask_meeting_id(), Some(MEETING));
    assert_eq!(rt.state.ask_key(), MEETING);
    let caption = element(&rt, "ask-caption");
    let shown = caption
        .text
        .clone()
        .or(caption.label.clone())
        .unwrap_or_default();
    assert!(shown.contains("this meeting"), "{shown:?}");
    assert!(!shown.contains("all your meetings"), "{shown:?}");
}

/// While the meeting still records, Ask stays in the live-chat scope, not the meeting key.
#[test]
fn recording_meeting_ask_stays_in_the_live_chat_scope() {
    if in_parent("recording_meeting_ask_stays_in_the_live_chat_scope") {
        return;
    }
    let mut rt = page();
    rt.update(|s, _| {
        super::live::parts_scene(s, "recording");
        assert_eq!(s.live.as_ref().unwrap().phase, live::Phase::Recording);
        assert_eq!(
            s.live.as_ref().unwrap().session.as_ref().unwrap().id,
            MEETING
        );
        s.selected = None;
        s.live_open = true;
        s.hex.status = Some(Ok(hex_engine_recording()));
        s.load_saved();
    });
    settle_ask_bar(&mut rt);
    assert!(rt.state.on_live());
    assert!(rt.state.ask_live_meeting());
    assert!(rt.state.ask_current_live());
    assert_eq!(rt.state.ask_meeting_id(), None);
    assert_ne!(rt.state.ask_key(), MEETING);
}

/// The Ask hide/show toggle (item 4): a session flag, Show Ask and Ctrl+J.
/// New tests live here at the end of the file, away from the retiring_memory region.
fn ask_hidden_ctrl_j(rt: &mut Runtime<State>) {
    rt.key(KeyEvent {
        key: Key::Command('j'),
        mods: rune::Mods {
            ctrl: true,
            ..Default::default()
        },
    });
    settle_ask_bar(rt);
}

fn ask_hidden_seed_thread(s: &mut State) {
    s.saved.messages = vec![
        Message {
            role: "user".into(),
            text: "What did we decide?".into(),
            ..Default::default()
        },
        Message {
            role: "assistant".into(),
            text: "The beta ships on Friday.".into(),
            ..Default::default()
        },
    ];
    s.store.save(&s.ask_key(), &s.saved).unwrap();
}

fn assert_ask_shown(rt: &Runtime<State>) {
    assert!(rt.find("ask-pill").is_some());
    assert!(rt.find("ask-input").is_some());
    assert!(rt.find("ask-hide").is_none(), "no hide button");
    assert!(rt.find("ask-show").is_none());
}

fn assert_ask_tucked(rt: &Runtime<State>) {
    assert!(rt.find("ask-pill").is_none(), "pill hides");
    assert!(rt.find("ask-input").is_none(), "prompt box hides");
    assert!(rt.find("ask-thread").is_none(), "thread hides");
    assert!(rt.find("ask-hide").is_none());
    assert!(rt.find("ask-show").is_some(), "Show returns it");
}

#[test]
fn ask_hidden_ctrl_j_tucks_and_restores_on_home_and_meeting() {
    if in_parent("ask_hidden_ctrl_j_tucks_and_restores_on_home_and_meeting") {
        return;
    }
    let mut rt = ask_page_fixture(DEFAULT_SIZE);
    for (open, on_meeting) in [
        (stay_on_meeting as fn(&mut State), true),
        (State::go_home, false),
    ] {
        rt.update(|s, _| {
            s.ask_hidden = false;
            open(s);
            ask_hidden_seed_thread(s);
        });
        settle_ask_bar(&mut rt);
        assert_eq!(rt.state.selected.as_deref() == Some(MEETING), on_meeting);
        assert_ask_shown(&rt);
        ask_hidden_ctrl_j(&mut rt);
        settle_ask_bar(&mut rt);
        assert!(rt.state.ask_hidden);
        assert_ask_tucked(&rt);
        tap(&mut rt, "ask-show");
        settle_ask_bar(&mut rt);
        assert!(!rt.state.ask_hidden);
        assert_ask_shown(&rt);
        assert!(rt.find("ask-thread").is_some(), "thread restores");
    }
}

#[test]
fn ask_hidden_keeps_the_live_recording_pill() {
    if in_parent("ask_hidden_keeps_the_live_recording_pill") {
        return;
    }
    let mut rt = ask_page_fixture(DEFAULT_SIZE);
    rt.update(|s, _| {
        super::live::parts_scene(s, "recording");
        s.selected = None;
        s.live_open = true;
        s.hex.status = Some(Ok(hex_engine_recording()));
        s.load_saved();
        ask_hidden_seed_thread(s);
    });
    settle_ask_bar(&mut rt);
    assert!(rt.state.on_live());
    assert_ask_shown(&rt);
    assert!(rt.find("meeting-recording-control").is_some());
    ask_hidden_ctrl_j(&mut rt);
    settle_ask_bar(&mut rt);
    assert_ask_tucked(&rt);
    assert!(
        rt.find("meeting-recording-control").is_some(),
        "live recording pill stays usable"
    );
    assert!(rt.find("meeting-pause").is_some());
    tap(&mut rt, "ask-show");
    settle_ask_bar(&mut rt);
    assert_ask_shown(&rt);
}

#[test]
fn ask_hidden_ctrl_j_toggles_both_ways_and_moves_focus() {
    if in_parent("ask_hidden_ctrl_j_toggles_both_ways_and_moves_focus") {
        return;
    }
    let mut rt = ask_page_fixture(DEFAULT_SIZE);
    rt.update(|s, _| {
        s.go_home();
        ask_hidden_seed_thread(s);
    });
    settle_ask_bar(&mut rt);
    assert_ask_shown(&rt);
    focus_ask_card(&mut rt);
    assert!(rt.state.question.focused);
    ask_hidden_ctrl_j(&mut rt);
    assert!(rt.state.ask_hidden);
    assert_ask_tucked(&rt);
    assert!(
        element(&rt, "ask-show").focused,
        "hiding moves focus to Show, never to nothing"
    );
    ask_hidden_ctrl_j(&mut rt);
    assert!(!rt.state.ask_hidden);
    assert_ask_shown(&rt);
    assert!(ask_editor(&rt).focused, "showing returns focus to the box");
    ask_hidden_ctrl_j(&mut rt);
    assert!(rt.state.ask_hidden);
    rt.update(|_, tx| tx.focus("nav-collapse", true));
    rt.frame(0.0);
    assert!(element(&rt, "nav-collapse").focused);
    ask_hidden_ctrl_j(&mut rt);
    assert!(
        ask_editor(&rt).focused,
        "showing from elsewhere focuses the box"
    );
}

fn assert_ctrl_j_tucks_and_restores(rt: &mut Runtime<State>) {
    ask_hidden_ctrl_j(rt);
    assert!(rt.state.ask_hidden);
    assert_ask_tucked(rt);
    assert!(element(rt, "ask-show").focused);
    ask_hidden_ctrl_j(rt);
    assert!(!rt.state.ask_hidden);
    assert_ask_shown(rt);
    assert!(ask_editor(rt).focused);
}

#[test]
fn ask_hidden_ctrl_j_from_ask_controls_and_menus_matches_the_input() {
    if in_parent("ask_hidden_ctrl_j_from_ask_controls_and_menus_matches_the_input") {
        return;
    }
    let mut rt = ask_page_fixture(DEFAULT_SIZE);
    rt.update(|s, _| {
        s.go_home();
        ask_hidden_seed_thread(s);
    });
    settle_ask_bar(&mut rt);
    for (key, typed) in [("ask-options", false), ("ask-send", true)] {
        rt.update(|s, tx| {
            s.question = TextEdit::new(if typed { "x" } else { "" });
            s.ask_open = true;
            tx.focus(key, true);
        });
        rt.frame(0.0);
        assert!(element(&rt, key).focused, "{key}");
        assert_ctrl_j_tucks_and_restores(&mut rt);
    }
    focus_ask_card(&mut rt);
    tap(&mut rt, "ask-options");
    assert!(rt.find("ask-options-menu").is_some());
    assert_ctrl_j_tucks_and_restores(&mut rt);
    focus_ask_card(&mut rt);
    tap(&mut rt, "ask-options");
    tap(&mut rt, "ask-options-model");
    settle_ask_bar(&mut rt);
    assert!(rt.find("ask-model-picker-menu").is_some());
    assert_ctrl_j_tucks_and_restores(&mut rt);
}

#[test]
fn ask_input_stays_in_viewport_at_1280x800_with_a_long_thread() {
    if in_parent("ask_input_stays_in_viewport_at_1280x800_with_a_long_thread") {
        return;
    }
    let mut rt = ask_page_fixture((1280.0, 800.0));
    rt.update(|s, _| {
        s.go_home();
        s.saved.messages = (0..40)
            .map(|i| Message {
                role: if i % 2 == 0 { "user" } else { "assistant" }.into(),
                text: format!(
                    "Message {i}: the beta ships on Friday and the team agreed to hold the review."
                ),
                ..Default::default()
            })
            .collect();
        s.store.save(&s.ask_key(), &s.saved).unwrap();
    });
    settle_ask_bar(&mut rt);
    let assert_in_viewport = |rt: &Runtime<State>| {
        let [x, y, w, h] = rect_of(rt, "ask-input");
        assert!(
            x >= 0.0 && y >= 0.0 && x + w <= 1280.0 && y + h <= 800.0,
            "ask-input rect [{x}, {y}, {w}, {h}] inside 1280x800"
        );
    };
    assert_in_viewport(&rt);
    focus_ask_card(&mut rt);
    assert_in_viewport(&rt);
    ask_hidden_ctrl_j(&mut rt);
    assert_ask_tucked(&rt);
    ask_hidden_ctrl_j(&mut rt);
    assert_ask_shown(&rt);
    assert_in_viewport(&rt);
    focus_ask_card(&mut rt);
    assert_in_viewport(&rt);
}

#[test]
fn ask_hidden_ctrl_j_from_back_to_summary_moves_focus_to_show() {
    if in_parent("ask_hidden_ctrl_j_from_back_to_summary_moves_focus_to_show") {
        return;
    }
    let mut rt = ask_page_fixture(DEFAULT_SIZE);
    rt.update(|s, _| {
        s.go_home();
        s.back = Some("pt-0-0".into());
        ask_hidden_seed_thread(s);
    });
    settle_ask_bar(&mut rt);
    rt.update(|_, tx| tx.focus("back-to-summary", true));
    rt.frame(0.0);
    assert!(element(&rt, "back-to-summary").focused);
    ask_hidden_ctrl_j(&mut rt);
    assert!(rt.state.ask_hidden);
    assert!(
        element(&rt, "ask-show").focused,
        "hiding moves focus to Show"
    );
}

#[test]
fn ask_hidden_pending_run_survives_hide_and_show() {
    if in_parent("ask_hidden_pending_run_survives_hide_and_show") {
        return;
    }
    let mut rt = ask_page_fixture(DEFAULT_SIZE);
    rt.update(|s, _| {
        s.go_home();
        ask_hidden_seed_thread(s);
        let scope = s.ask_key();
        s.asks.insert(scope, AskRun::stand_in("Codex", &[], 0));
    });
    settle_ask_bar(&mut rt);
    let scope = rt.state.ask_key();
    let cancel = rt.state.asks[&scope].cancel.clone();
    assert!(rt.state.asks.contains_key(&scope));
    ask_hidden_ctrl_j(&mut rt);
    settle_ask_bar(&mut rt);
    assert_ask_tucked(&rt);
    assert!(
        rt.state.asks.contains_key(&scope) && !cancel.stopped(),
        "hiding neither cancels nor loses the run"
    );
    tap(&mut rt, "ask-show");
    settle_ask_bar(&mut rt);
    assert_ask_shown(&rt);
    assert!(rt.state.asks.contains_key(&scope));
    assert_eq!(rt.state.saved.messages.len(), 2);
    assert_eq!(rt.state.saved.messages[0].text, "What did we decide?");
}

#[test]
fn ask_hidden_survives_navigation() {
    if in_parent("ask_hidden_survives_navigation") {
        return;
    }
    let mut rt = ask_page_fixture(DEFAULT_SIZE);
    rt.update(|s, _| s.ask_hidden = true);
    rt.update(|s, _| s.go_home());
    assert!(rt.state.ask_hidden, "Home keeps the flag");
    rt.update(|s, _| s.go_meetings());
    assert!(rt.state.ask_hidden, "list keeps the flag");
    rt.update(|s, tx| {
        s.select(MEETING, tx);
    });
    assert!(rt.state.ask_hidden, "meeting keeps the flag");
    rt.update(|s, _| s.ask_hidden = false);
    rt.update(|s, _| s.go_home());
    assert!(!rt.state.ask_hidden);
}

#[test]
fn ask_hidden_settings_mounts_no_ask_either_way() {
    if in_parent("ask_hidden_settings_mounts_no_ask_either_way") {
        return;
    }
    for hidden in [false, true] {
        let mut rt = ask_page_fixture(DEFAULT_SIZE);
        rt.update(|s, _| {
            s.ask_hidden = hidden;
            s.open_hex();
        });
        settle_ask_bar(&mut rt);
        assert!(rt.state.hex_open);
        assert!(rt.find("ask-pill").is_none(), "hidden={hidden}");
        assert!(rt.find("ask-input").is_none(), "hidden={hidden}");
        assert!(rt.find("ask-show").is_none(), "hidden={hidden}");
        assert!(rt.find("ask-controls").is_none(), "hidden={hidden}");
        assert!(rt.find("settings-title").is_some(), "hidden={hidden}");
    }
}

fn live_ask_rt(size: (f32, f32)) -> Runtime<State> {
    let mut rt = ask_page_fixture(size);
    rt.update(|s, _| {
        s.go_home();
        scene_live_dock(s, "recording", false);
        s.hex.status = Some(Ok(hex_engine_recording()));
    });
    settle_ask_bar(&mut rt);
    rt
}

#[test]
fn live_ask_bar_floats_20px_above_the_pane_bottom_with_tight_edge_fade() {
    if in_parent("live_ask_bar_floats_20px_above_the_pane_bottom_with_tight_edge_fade") {
        return;
    }
    for size in [(1320.0, 900.0), (360.0, 800.0)] {
        let mut rt = live_ask_rt(size);
        let p = theme::palette(Env::default().system_dark);
        assert!(rt.state.on_live(), "{size:?}");
        let pane = rect_of(&rt, "live-pane");
        let pane_bottom = bottom(pane);
        let pill = rect_of(&rt, "ask-pill");
        assert!(
            (pane_bottom - bottom(pill) - 20.0).abs() <= 1.0,
            "{size:?} pane {pane:?} pill {pill:?}"
        );
        assert!(
            rt.find("live-ask-fade").is_none(),
            "{size:?} no full-width opaque blanket behind Ask"
        );
        let wrap_pose = rt.presented_pose("ask-wrap").unwrap();
        assert!(
            wrap_pose.shadows().is_empty(),
            "{size:?} ask-wrap has no backdrop or edge fade"
        );
        let pill_pose = rt.presented_pose("ask-pill").unwrap();
        assert_eq!(
            pill_pose.shadows().len(),
            1,
            "{size:?} single small drop shadow on pill"
        );
        assert_eq!(
            (
                pill_pose.shadows()[0].y,
                pill_pose.shadows()[0].blur,
                pill_pose.shadows()[0].color,
            ),
            (2.0, 12.0, p.shadow),
            "{size:?} frame pill shadow"
        );
        focus_ask_card(&mut rt);
        settle_ask_bar(&mut rt);
        let open = rect_of(&rt, "ask-pill");
        assert!(
            pill.into_iter()
                .zip(open)
                .all(|(before, after)| (before - after).abs() <= 1.0),
            "{size:?} pill moved when the card opened: {pill:?} -> {open:?}"
        );
        assert!(
            (pane_bottom - bottom(open) - 20.0).abs() <= 1.0,
            "{size:?} pane {pane:?} open pill {open:?}"
        );
    }
}

#[test]
fn live_last_transcript_row_scrolls_clear_of_the_floating_bar() {
    if in_parent("live_last_transcript_row_scrolls_clear_of_the_floating_bar") {
        return;
    }
    let mut rt = ask_page_fixture((1320.0, 900.0));
    rt.update(|s, _| {
        s.go_home();
        scene_live_dock(s, "transcript", false);
        s.hex.status = Some(Ok(hex_engine_recording()));
        let lines: Vec<(u64, bool, &str)> = (0..40)
            .map(|i| {
                (
                    i * 15,
                    i % 2 == 0,
                    "Synthetic transcript line for the floating bar.",
                )
            })
            .collect();
        let live = s.live.take().unwrap().scene_feed(&lines);
        s.live = Some(live);
        s.live.as_mut().unwrap().tab = super::live::LiveTab::Transcript;
    });
    settle_ask_bar(&mut rt);
    rt.update(|_, tx| {
        tx.scroll_to_bottom_instant("live-scroll");
        tx.scroll_to_bottom_instant("live-tx-scroll");
    });
    settle_ask_bar(&mut rt);
    let bar_top = rect_of(&rt, "ask-pill")[1];
    let last = last_scroll_text_bottom(&rt, "live-scroll");
    assert!(
        last <= bar_top + 1.0,
        "last row bottom {last} crosses the Ask bar top {bar_top}"
    );
}

#[test]
fn live_tab_from_the_input_reaches_options_then_send() {
    if in_parent("live_tab_from_the_input_reaches_options_then_send") {
        return;
    }
    let mut rt = live_ask_rt((1320.0, 900.0));
    focus_ask_card(&mut rt);
    rt.update(|s, tx| {
        s.question = TextEdit::new("x");
        s.question.focused = true;
        tx.focus("ask-input", true);
    });
    rt.frame(0.0);
    assert!(rt.state.question.focused);
    for key in ["ask-options", "ask-send"] {
        rt.key(KeyEvent {
            key: Key::Tab,
            mods: rune::Mods::default(),
        });
        rt.frame(0.0);
        rt.update_if(|s, tx| poll(s, 0.0, tx));
        settle_ask_bar(&mut rt);
        assert!(element(&rt, key).focused, "Tab should reach {key}");
    }
}

#[test]
fn live_ctrl_j_from_the_options_chip_tucks_ask_and_closes_its_menus() {
    if in_parent("live_ctrl_j_from_the_options_chip_tucks_ask_and_closes_its_menus") {
        return;
    }
    let mut rt = live_ask_rt((1320.0, 900.0));
    focus_ask_card(&mut rt);
    rt.update(|_, tx| tx.focus("ask-options", true));
    rt.frame(0.0);
    assert!(element(&rt, "ask-options").focused);
    rt.key(Key::Enter.into());
    rt.frame(0.2);
    assert!(rt.state.ask_settings.scope_open);
    assert!(rt.find("ask-options-menu").is_some());
    ask_hidden_ctrl_j(&mut rt);
    settle_ask_bar(&mut rt);
    assert!(rt.state.ask_hidden);
    assert!(!rt.state.ask_settings.scope_open);
    assert!(!rt.state.runner_open);
    assert!(rt.find("ask-options-menu").is_none());
}

#[test]
fn recording_capsule_stays_inside_ask_bar_at_every_width_and_theme() {
    if in_parent("recording_capsule_stays_inside_ask_bar_at_every_width_and_theme") {
        return;
    }
    for width in [390.0, 909.0, 1280.0] {
        for dark in [false, true] {
            let detect = hex::SKIP_INSTALL_DETECT.replace(true);
            let mut rt = page_at((width, 900.0));
            hex::SKIP_INSTALL_DETECT.set(detect);
            rt.set_system_dark(dark);
            let mut first_bar = None;
            let mut first_capsule_size = None;
            for phase in ["recording", "paused"] {
                rt.update(|s, _| {
                    s.selected = None;
                    scene_live_dock(s, phase, false);
                    if phase == "recording" {
                        let mut status = hex_engine_recording();
                        status.recording.as_mut().unwrap().id = s
                            .live
                            .as_ref()
                            .and_then(|live| live.session.as_ref())
                            .and_then(|m| m.parts.last())
                            .map(|part| part.id.clone());
                        s.hex.status = Some(Ok(status));
                    } else {
                        s.hex.status = None;
                    }
                });
                settle_ask_bar(&mut rt);
                assert!(
                    rt.find("ask-bar-row").is_none(),
                    "{phase} width={width} dark={dark}: ask-bar-row must be absent"
                );
                let bar = rect_of(&rt, "ask-pill");
                if let Some(prev) = first_bar.filter(|_| width > 390.0) {
                    assert_eq!(
                        bar, prev,
                        "{phase} width={width} dark={dark}: bar moved or resized between states"
                    );
                } else {
                    first_bar = Some(bar);
                }
                let capsule = rect_of(&rt, "recording-logo-pill");
                if let Some(prev_size) = first_capsule_size {
                    assert_eq!(
                        [capsule[2], capsule[3]],
                        prev_size,
                        "{phase} width={width} dark={dark}: capsule resized between states"
                    );
                } else {
                    first_capsule_size = Some([capsule[2], capsule[3]]);
                }
                assert_eq!(capsule[3], 32.0, "{phase} width={width} dark={dark}");
                assert!(
                    inside(capsule, bar),
                    "{phase} width={width} dark={dark}: capsule {capsule:?} outside bar {bar:?}"
                );
                let input = rect_of(&rt, "ask-input");
                assert!(
                    capsule[0] + capsule[2] <= input[0] + 0.5,
                    "{phase} width={width} dark={dark}: capsule {capsule:?} overlaps input {input:?}"
                );
                let (action_key, expected_label, expected_help) = if phase == "paused" {
                    ("meeting-resume", "Resume", "Resume")
                } else {
                    ("meeting-pause", "Pause recording", "Pause")
                };
                let btn = element(&rt, action_key);
                assert!(
                    btn.focusable && !btn.inert,
                    "{phase} width={width} dark={dark}: {action_key} must be interactive"
                );
                assert_eq!(btn.label.as_deref(), Some(expected_label));
                assert_eq!(btn.help.as_deref(), Some(expected_help));
            }
            let mut state = State::new();
            state.app_w.set(width);
            state.app_h.set(900.0);
            scene_live_dock(&mut state, "recording", false);
            let mut pair_rt = Runtime::new(
                (state, false, dark),
                |(s, show_lead, dark): &(State, bool, bool), _| {
                    let p = theme::palette(*dark);
                    let k = theme::kit(&p);
                    let lead = (*show_lead)
                        .then(|| super::live::parts_control(s, p))
                        .flatten();
                    super::ask::overlay_with(s, &k, p, &mut Vec::new(), lead, None)
                },
                (width, 900.0),
                Env::default(),
            );
            pair_rt.frame(0.0);
            assert!(pair_rt.find("recording-logo-pill").is_none());
            let bar_without = pair_rt.presented("ask-pill").unwrap().0;
            pair_rt.update(|(_, show_lead, _), _| *show_lead = true);
            pair_rt.frame(0.0);
            assert!(pair_rt.find("recording-logo-pill").is_some());
            let bar_with = pair_rt.presented("ask-pill").unwrap().0;
            assert_eq!(
                bar_with, bar_without,
                "width={width} dark={dark}: bar moved or resized when capsule appeared"
            );
        }
    }
}

fn palette_key(rt: &mut Runtime<State>, key: Key, ctrl: bool) {
    rt.key(KeyEvent {
        key,
        mods: rune::Mods {
            ctrl,
            ..Default::default()
        },
    });
    settle_ask_bar(rt);
}

fn draft_then_palette(open: fn(&mut State), query: &str) -> Runtime<State> {
    let mut rt = ask_page_fixture(DEFAULT_SIZE);
    rt.update(|s, _| open(s));
    settle_ask_bar(&mut rt);
    focus_ask_card(&mut rt);
    palette_key(&mut rt, Key::Text("Draft I typed".into()), false);
    rt.update(|s, _| s.question.set_selection(6, 6));
    settle_ask_bar(&mut rt);
    palette_key(&mut rt, Key::Command('k'), true);
    assert!(rt.state.finder.is_some());
    if !query.is_empty() {
        palette_key(&mut rt, Key::Text(query.into()), false);
    }
    assert_eq!(rt.state.finder_query.text, query);
    assert_eq!(rt.state.question.text, "Draft I typed");
    rt
}

#[test]
fn palette_ask_without_a_question_keeps_the_typed_draft_and_cursor() {
    if in_parent("palette_ask_without_a_question_keeps_the_typed_draft_and_cursor") {
        return;
    }
    for (open, in_meeting) in [
        (State::go_home as fn(&mut State), false),
        (stay_on_meeting as fn(&mut State), true),
    ] {
        for by_row in [true, false] {
            let mut rt = draft_then_palette(open, if by_row { "ask" } else { "" });
            assert_eq!(rt.state.selected.is_some(), in_meeting);
            if by_row {
                let row = rt
                    .elements()
                    .into_iter()
                    .find(|e| {
                        !e.exiting
                            && e.label.as_deref() == Some("Ask")
                            && e.key
                                .as_deref()
                                .is_some_and(|key| key.starts_with("finder-row-"))
                    })
                    .and_then(|e| e.key)
                    .expect("Ask row");
                tap(&mut rt, &row);
                settle_ask_bar(&mut rt);
            } else {
                palette_key(&mut rt, Key::Tab, false);
            }
            assert!(rt.state.finder.is_none());
            assert_eq!(rt.state.selected.is_some(), in_meeting);
            assert_eq!(rt.state.question.text, "Draft I typed");
            assert_eq!(rt.state.question.range(), (6, 6));
            assert!(rt.state.question.focused);
            palette_key(&mut rt, Key::Text("that ".into()), false);
            assert_eq!(rt.state.question.text, "Draft that I typed");
        }
    }
}

#[test]
fn palette_ask_your_agent_puts_its_question_in_the_bar() {
    if in_parent("palette_ask_your_agent_puts_its_question_in_the_bar") {
        return;
    }
    for open in [State::go_home as fn(&mut State), stay_on_meeting] {
        let mut rt = draft_then_palette(open, "zebra plans");
        palette_key(&mut rt, Key::Tab, false);
        assert!(rt.state.finder.is_none());
        assert_eq!(rt.state.question.text, "zebra plans");
        assert!(rt.state.question.focused);
    }
}

#[test]
fn meeting_switch_reads_off_thread_and_keeps_each_draft() {
    if in_parent("meeting_switch_reads_off_thread_and_keeps_each_draft") {
        return;
    }
    const OTHER: &str = "1800000000001-1";
    let mut rt = page();
    let mut other = rt.state.current().unwrap().clone();
    other.id = OTHER.into();
    other.folder = core::meetings_dir().join(OTHER);
    rt.state.meetings.push(other);
    let saved = Saved {
        messages: vec![core::Message {
            role: "assistant".into(),
            text: "Second meeting answer".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    rt.state.store.save(OTHER, &saved).unwrap();
    rt.state.question = TextEdit::new("First draft");
    let wake = runner_refresh_wake(&mut rt);
    rt.update(|s, tx| {
        let reads = core::file_reads::Scope::begin();
        s.select(OTHER, tx);
        assert_eq!(reads.stats().reads, 0);
        assert!(s.saved.messages.is_empty());
        assert!(s.question.text.is_empty());
        s.question = TextEdit::new("Second draft");
    });
    wake.recv_timeout(Duration::from_secs(5)).unwrap();
    let refreshed = core::retranscribe::TranscriptStatus {
        live_only: Some(true),
        ..Default::default()
    };
    rt.state.transcribe.status = Some((OTHER.into(), refreshed));
    assert!(rt.state.poll_meeting_switch());
    assert_eq!(rt.state.transcribe.status, Some((OTHER.into(), refreshed)));
    assert_eq!(rt.state.saved.messages[0].text, "Second meeting answer");
    assert_eq!(rt.state.question.text, "Second draft");
    rt.update(|s, tx| s.select(MEETING, tx));
    assert_eq!(rt.state.question.text, "First draft");
    assert!(rt.state.saved.messages.is_empty());
    wake.recv_timeout(Duration::from_secs(5)).unwrap();
    rt.state.poll_meeting_switch();
    assert_eq!(rt.state.question.text, "First draft");
}

#[test]
fn meeting_switch_drops_late_answer_for_closed_meeting() {
    if in_parent("meeting_switch_drops_late_answer_for_closed_meeting") {
        return;
    }
    let mut rt = page();
    let wake = runner_refresh_wake(&mut rt);
    rt.state
        .store
        .save(
            MEETING,
            &Saved {
                checked: ["Previous task".to_owned()].into(),
                ..Default::default()
            },
        )
        .unwrap();
    rt.state.begin_meeting_switch(MEETING);
    rt.state.selected = None;
    rt.state.question = TextEdit::new("Home draft");
    wake.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(!rt.state.poll_meeting_switch());
    assert!(rt.state.transcribe.status.is_none());
    assert!(rt.state.saved.checked.is_empty());
    assert_eq!(rt.state.question.text, "Home draft");
}

#[test]
fn home_and_scope_reads_keep_drafts_and_new_saves() {
    if in_parent("home_and_scope_reads_keep_drafts_and_new_saves") {
        return;
    }
    for home in [true, false] {
        let mut rt = page();
        let s = &mut rt.state;
        s.store
            .save(
                core::ALL_KEY,
                &Saved {
                    messages: vec![Message {
                        role: "assistant".into(),
                        text: "Earlier answer".into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
            )
            .unwrap();
        {
            let reads = core::file_reads::Scope::begin();
            if home {
                s.go_home();
            } else {
                s.set_ask_scope(true);
            }
            assert_eq!(reads.stats().reads, 0);
        }
        s.question = TextEdit::new("Keep this draft");
        s.store
            .append_message(
                core::ALL_KEY,
                Message {
                    role: "assistant".into(),
                    text: "Later answer".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        s.finish_meeting_switch();
        assert_eq!(s.saved.messages.last().unwrap().text, "Later answer");
        assert_eq!(s.question.text, "Keep this draft");
    }
}

#[test]
fn switching_back_discards_the_all_meetings_reply() {
    if in_parent("switching_back_discards_the_all_meetings_reply") {
        return;
    }
    let mut rt = page();
    let s = &mut rt.state;
    s.store
        .save(
            core::ALL_KEY,
            &Saved {
                messages: vec![Message {
                    role: "assistant".into(),
                    text: "Only on Home".into(),
                    ..Default::default()
                }],
                ..Default::default()
            },
        )
        .unwrap();
    s.set_ask_scope(true);
    s.set_ask_scope(false);
    s.question = TextEdit::new("Meeting draft");
    s.finish_meeting_switch();
    assert_eq!(s.ask_key(), MEETING);
    assert!(s.saved.messages.is_empty());
    assert_eq!(s.question.text, "Meeting draft");
}

#[test]
fn a_refresh_while_a_meeting_opens_still_shows_its_notes() {
    if in_parent("a_refresh_while_a_meeting_opens_still_shows_its_notes") {
        return;
    }
    let mut rt = page();
    core::meeting_parts::Meeting {
        id: MEETING.into(),
        ..Default::default()
    }
    .save(&core::state_dir())
    .unwrap();
    let s = &mut rt.state;
    let meeting = s.meetings.iter_mut().find(|m| m.id == MEETING).unwrap();
    meeting.notes = "Bring paper maps.".into();
    meeting.summary_raw = Default::default();
    assert!(!meeting.has_summary());
    s.meeting_tab = meeting::Tab::Summary;
    s.begin_meeting_switch(MEETING);
    s.reload_saved();
    s.finish_meeting_switch();
    assert!(s.meeting_tab == meeting::Tab::Notes);
}

#[test]
fn citation_return_survives_a_second_read_of_the_same_chat_only() {
    if in_parent("citation_return_survives_a_second_read_of_the_same_chat_only") {
        return;
    }
    let mut rt = page();
    let s = &mut rt.state;
    s.store
        .save(
            MEETING,
            &Saved {
                messages: long_ask_thread("first")
                    .into_iter()
                    .chain(long_ask_thread("second"))
                    .collect(),
                ..Default::default()
            },
        )
        .unwrap();
    s.begin_meeting_switch(MEETING);
    let key = s.msg_key(1);
    s.return_to_answer(key.clone());
    s.reload_saved();
    s.finish_meeting_switch();
    assert_eq!(s.saved.messages.len(), 4);
    assert_eq!(s.pending_thread.as_ref().unwrap().key, key);

    s.begin_meeting_switch(MEETING);
    s.return_to_answer(key.clone());
    s.set_ask_scope(true);
    s.pending_thread = None;
    s.finish_meeting_switch();
    assert!(s.pending_thread.as_ref().is_none_or(|p| p.key != key));
}

#[test]
fn citation_return_survives_a_refresh_before_the_saved_read_finishes() {
    if in_parent("citation_return_survives_a_refresh_before_the_saved_read_finishes") {
        return;
    }
    let mut rt = page();
    let s = &mut rt.state;
    s.begin_meeting_switch(MEETING);
    let key = s.msg_key(0);
    s.return_to_answer(key.clone());
    s.pending_thread = None;
    s.saved.messages = vec![Message {
        role: "assistant".into(),
        text: CITATION_REVIEW_ANSWER.into(),
        ..Default::default()
    }];
    let refreshed = [(s.ask_key(), s.saved.clone())].into();
    s.meeting_switch
        .remember(refreshed, core::mutation_generation());
    s.finish_meeting_switch();
    assert_eq!(s.pending_thread.as_ref().unwrap().key, key);
    assert_eq!(s.saved.messages[0].text, CITATION_REVIEW_ANSWER);
}
