use super::{ASK_HEIGHT, PickerPage, State, effort_key, model_key, picker_group};
use crate::ui::{ALL_AGENTS, isolated_process, scene_agents, theme, view};
use rune::{ElementInfo, Env, Key, KeyEvent, Mods, Runtime, color::over, render::KIND_RECT};
use sidenote::core::{ThemeMode, ask_options::Thinking};
use std::cell::Cell;

thread_local! {
    pub(super) static FIRST_MODEL_LABEL: Cell<Option<&'static str>> = const { Cell::new(None) };
}

pub(super) fn home(size: (f32, f32)) -> Runtime<State> {
    crate::test_paths::isolate();
    let mut state = State::new();
    state.go_home();
    scene_agents(&mut state, ALL_AGENTS);
    let mut rt = Runtime::new(state, view, size, Env::default());
    rt.poll = Some(crate::ui::poll);
    settle(&mut rt);
    rt
}

pub(super) fn settle(rt: &mut Runtime<State>) {
    rt.frame(0.0);
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
}

pub(super) fn element(rt: &Runtime<State>, key: &str) -> ElementInfo {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
        .unwrap_or_else(|| panic!("missing {key}"))
}

fn click(rt: &mut Runtime<State>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(rt);
}

pub(super) fn focus_question(rt: &mut Runtime<State>) {
    click(rt, "ask-input");
    assert!(rt.state.question.focused);
}

#[test]
fn missing_ai_tools_wait_for_the_launch_search() {
    let mut state = home((900.0, 480.0)).state;
    scene_agents(&mut state, &[]);
    assert!(super::no_agent(&state, false));
    state.launch_runners_pending = true;
    assert!(!super::no_agent(&state, false));
}

#[test]
fn focused_ask_hides_unavailable_controls_and_typing_enables_send() {
    if isolated_process::run(
        "SIDENOTE_ASK_FOCUS_TEST",
        "ui::ask::dock_tests::focused_ask_hides_unavailable_controls_and_typing_enables_send",
        |_| {},
    ) {
        return;
    }
    let mut rt = home((900.0, 480.0));
    assert!(rt.find("ask-attach").is_none());
    let rest = element(&rt, "ask-pill").rect;
    assert_eq!(
        element(&rt, "ask-send").label.as_deref(),
        Some("Ask (Enter)")
    );

    focus_question(&mut rt);
    let field = element(&rt, "ask-pill");
    let suggestions = element(&rt, "ask-chip-row");
    assert_eq!(field.rect, rest);
    assert_eq!(field.rect[3], ASK_HEIGHT);
    assert_eq!(field.radius, ASK_HEIGHT / 2.0);
    assert_eq!(suggestions.rect[3], 42.0);
    assert_eq!(suggestions.rect[1] + suggestions.rect[3], field.rect[1]);
    assert!(rt.find("ask-attach").is_none());
    assert!(rt.find("ask-mic").is_none());
    let send = element(&rt, "ask-send");
    let [left, _, width, _] = field.rect;
    assert_eq!(element(&rt, "ask-input").rect[0] - left, 20.0);
    assert_eq!(left + width - send.rect[0] - send.rect[2], 8.0);
    let options = element(&rt, "ask-options");
    assert_eq!(send.rect[0] - options.rect[0] - options.rect[2], 4.0);

    rt.key(Key::Text("x".into()).into());
    settle(&mut rt);
    let send = element(&rt, "ask-send");
    assert_eq!(send.label.as_deref(), Some("Ask (Enter)"));
    assert!(send.focusable && !send.inert);
    assert!(rt.find("ask-attach").is_none());
    assert_eq!(element(&rt, "ask-pill").rect, rest);

    rt.key(Key::Backspace.into());
    settle(&mut rt);
    assert!(rt.find("ask-mic").is_none());
    isolated_process::acknowledge_pass();
}

#[test]
fn narrow_ask_uses_the_focused_field_and_dock_dimensions() {
    let mut rt = home((360.0, 480.0));
    let rest = element(&rt, "ask-pill").rect;
    assert_eq!((rest[2], rest[3]), (328.0, ASK_HEIGHT));
    focus_question(&mut rt);
    assert!(rt.find("ask-quick-0").is_some() && rt.find("ask-quick-1").is_none());
    let pill = element(&rt, "ask-pill");
    let [_, y, _, height] = pill.rect;
    let [_, dock_y, _, dock_height] = element(&rt, "ask-overlay").rect;
    assert_eq!(pill.rect, rest);
    assert_eq!(element(&rt, "ask-field").rect, rest);
    assert_eq!(pill.radius, ASK_HEIGHT / 2.0);
    assert_eq!(dock_y + dock_height - y - height, 14.0);
}

#[test]
fn reading_ask_focus_layer_has_prompt_and_history_actions() {
    if isolated_process::run(
        "SIDENOTE_ASK_FOCUS_TEST",
        "ui::ask::dock_tests::reading_ask_focus_layer_has_prompt_and_history_actions",
        |_| {},
    ) {
        return;
    }
    crate::test_paths::isolate();
    let id = "1800000000000-1";
    let meeting = sidenote::core::meetings_dir().join(id);
    std::fs::create_dir_all(&meeting).unwrap();
    std::fs::write(
        meeting.join("english-summary.json"),
        br#"{"title":"Synthetic planning"}"#,
    )
    .unwrap();
    let mut rt = home((1334.0, 900.0));
    click(&mut rt, "nav-meetings");
    click(&mut rt, &format!("meeting-{id}"));
    click(&mut rt, "notes-inspector-open");
    rt.update(|s, _| {
        s.saved.messages.push(sidenote::core::Message {
            role: "assistant".into(),
            text: "Synthetic answer".into(),
            ..Default::default()
        });
        s.thread_hidden = true;
    });
    settle(&mut rt);
    focus_question(&mut rt);
    let pill = element(&rt, "ask-pill").rect;
    let shell = element(&rt, "ask-wrap").rect;
    assert_eq!(pill[2], super::READING_COLUMN);
    assert_eq!((shell[2], shell[3]), (648.0, 90.0));
    for (key, name) in [
        ("ask-more-prompts", "More prompts"),
        ("ask-history", "History"),
    ] {
        let control = element(&rt, key);
        assert!(control.rect[1] + control.rect[3] <= pill[1]);
        assert!(control.focusable && !control.inert);
        assert!(
            rt.accessibility_tree()
                .nodes
                .iter()
                .any(|(_, node)| { node.author_id() == Some(key) && node.label() == Some(name) })
        );
    }

    click(&mut rt, "ask-options");
    let options = element(&rt, "ask-options-menu");
    let rows: Vec<_> = rt
        .elements()
        .into_iter()
        .filter(|row| row.path.starts_with(&options.path) && row.role == "menuitem" && !row.exiting)
        .filter_map(|row| row.label)
        .collect();
    assert_eq!(rows, ["Scope", "Model", "Mode"]);
    press(&mut rt, Key::Escape);

    rt.update(|_, tx| tx.focus("ask-quick-0", true));
    settle(&mut rt);
    for key in ["ask-quick-1", "ask-more-prompts", "ask-history"] {
        press(&mut rt, Key::Tab);
        assert!(element(&rt, key).focused, "{key}");
    }
    press(&mut rt, Key::Tab);
    assert!(rt.state.question.focused);
    press(&mut rt, Key::Tab);
    assert!(element(&rt, "ask-options").focused);
    focus_question(&mut rt);
    check_actions(&mut rt);
    rt.set_viewport((390.0, 844.0), 1.0);
    settle(&mut rt);
    press(&mut rt, Key::Text("Draft".into()));
    check_actions(&mut rt);
    assert_eq!(rt.state.question.text, "Draft");
    back_to(&mut rt, "ask-history");
    press(&mut rt, Key::Escape);
    assert!(!rt.state.ask_open && !rt.state.question.focused);
    assert!(rt.find("ask-more-prompts").is_none() && rt.find("ask-history").is_none());
    isolated_process::acknowledge_pass();
}

fn press(rt: &mut Runtime<State>, key: impl Into<KeyEvent>) {
    rt.key(key.into());
    settle(rt);
}

fn back_to(rt: &mut Runtime<State>, key: &str) {
    press(
        rt,
        KeyEvent {
            key: Key::Tab,
            mods: Mods {
                shift: true,
                ..Mods::default()
            },
        },
    );
    assert!(element(rt, key).focused, "{key}");
}

fn check_actions(rt: &mut Runtime<State>) {
    for keyboard in [false, true] {
        rt.update(|s, _| s.thread_hidden = true);
        settle(rt);
        if keyboard {
            back_to(rt, "ask-history");
            back_to(rt, "ask-more-prompts");
            press(rt, Key::Enter);
        } else {
            click(rt, "ask-more-prompts");
        }
        let menu = element(rt, "ask-prompts-menu");
        let all = element(rt, "ask-options-all-prompts");
        assert!(all.path.starts_with(&menu.path) && all.focused);
        press(rt, Key::Escape);
        assert!(rt.state.question.focused);
        if keyboard {
            back_to(rt, "ask-history");
            press(rt, Key::Text(" ".into()));
        } else {
            click(rt, "ask-history");
        }
        assert!(!rt.state.thread_hidden && rt.find("ask-thread").is_some());
        assert!(rt.state.question.focused);
    }
}

#[test]
fn all_prompts_focuses_prompt_library_not_ask_input() {
    if isolated_process::run(
        "SIDENOTE_ASK_FOCUS_TEST",
        "ui::ask::dock_tests::all_prompts_focuses_prompt_library_not_ask_input",
        |_| {},
    ) {
        return;
    }
    let mut rt = home((1334.0, 900.0));
    focus_question(&mut rt);
    rt.update(|_, tx| tx.focus("ask-more-prompts", true));
    settle(&mut rt);
    press(&mut rt, Key::Enter);
    assert!(element(&rt, "ask-options-all-prompts").focused);
    press(&mut rt, Key::Enter);
    let library = element(&rt, "agent-instructions");
    let focused = rt
        .elements()
        .into_iter()
        .find(|e| e.focused)
        .expect("All prompts should move focus");
    assert_ne!(focused.key.as_deref(), Some("ask-input"));
    assert!(
        focused.path.starts_with(&library.path),
        "focus {} ({:?}) should be inside Prompt Library {}",
        focused.path,
        focused.key,
        library.path
    );
    isolated_process::acknowledge_pass();
}

#[test]
fn ask_picker_shows_no_tooltip_for_a_model_that_fits() {
    let mut rt = home((1320.0, 800.0));
    rt.update(|s, _| {
        s.runner_open = true;
        s.ask_settings.picker_page = PickerPage::Models("Claude Code");
    });
    settle(&mut rt);
    let key = model_key(0);
    let (x, y) = rt.find(&key).unwrap();
    rt.pointer_move(x, y);
    rt.frame(0.0);
    rt.frame(rt.help_delay + 0.1);
    assert!(element(&rt, &key).hover > 0.0);
    assert!(rt.help_tooltip().is_none());
}

#[test]
fn ask_picker_shows_the_full_tooltip_for_a_clipped_model() {
    const LABEL: &str = "Synthetic model with a deliberately long name and a distinct final suffix";
    let mut rt = home((360.0, 800.0));
    FIRST_MODEL_LABEL.set(Some(LABEL));
    rt.update(|s, _| {
        s.runner_open = true;
        s.ask_settings.picker_page = PickerPage::Models("Claude Code");
    });
    settle(&mut rt);
    let key = model_key(0);
    let (x, y) = rt.find(&key).unwrap();
    rt.pointer_move(x, y);
    rt.frame(0.0);
    assert!(rt.help_tooltip().is_none());
    rt.frame(rt.help_delay + 0.1);
    FIRST_MODEL_LABEL.set(None);
    assert!(element(&rt, &key).hover > 0.0);
    assert_eq!(rt.help_tooltip().map(|(text, _)| text), Some(LABEL));
}

#[test]
fn ask_picker_effort_hover_fill_differs_from_selection() {
    for mode in [ThemeMode::Light, ThemeMode::Dark] {
        check_effort_fills(mode);
    }
}

fn check_effort_fills(mode: ThemeMode) {
    let mut rt = home((360.0, 800.0));
    rt.update(|s, _| {
        let (_, _, models, _) = picker_group(s, "Codex").unwrap();
        s.theme_mode = mode;
        s.runner_open = true;
        s.ask_settings.chat = Thinking::Medium;
        s.ask_settings.picker_page = PickerPage::Effort("Codex", models[0].1.clone());
    });
    settle(&mut rt);
    let high = effort_key(Thinking::High);
    let medium = effort_key(Thinking::Medium);
    let (x, y) = rt.find(&high).unwrap();
    rt.pointer_move(x, y);
    settle(&mut rt);

    let fill = |rt: &Runtime<State>, key| {
        let rect = element(rt, key).rect.map(f32::round);
        rt.instances
            .iter()
            .find(|quad| quad.params[1] == KIND_RECT && quad.rect == rect && quad.fill[3] > 0.0)
            .unwrap_or_else(|| panic!("missing fill for {key}"))
            .fill
    };
    let p = theme::palette(mode.is_dark(rt.env().system_dark));
    assert!(element(&rt, &medium).item_selected);
    assert!(!element(&rt, &high).item_selected);
    let selection = fill(&rt, &medium);
    assert_eq!(selection, p.sel.premul_srgb(1.0));
    let hover = over(fill(&rt, &high), p.raised.premul_srgb(1.0));
    assert_ne!(hover, selection);
    assert_eq!(
        hover,
        over(p.button_hover.premul_srgb(1.0), p.raised.premul_srgb(1.0))
    );

    rt.key(Key::Text("3".into()).into());
    settle(&mut rt);
    let focused = element(&rt, &high);
    assert!(focused.focused && focused.focus_visible && focused.hover > 0.0);
    assert!(!focused.item_selected);
    assert!(element(&rt, &medium).item_selected);
    assert_eq!(rt.state.ask_thinking(), Thinking::Medium);
    assert_eq!(fill(&rt, &medium), selection);
    assert_ne!(
        over(fill(&rt, &high), p.raised.premul_srgb(1.0)),
        selection,
        "focused High matches selected Medium in {mode:?}"
    );
}

#[test]
fn ask_pill_is_640_and_centred_on_content_column_at_1320() {
    if isolated_process::run(
        "SIDENOTE_ASK_FOCUS_TEST",
        "ui::ask::dock_tests::ask_pill_is_640_and_centred_on_content_column_at_1320",
        |_| {},
    ) {
        return;
    }
    crate::test_paths::isolate();
    let id = "1800000000000-2";
    let meeting = sidenote::core::meetings_dir().join(id);
    std::fs::create_dir_all(&meeting).unwrap();
    std::fs::write(
        meeting.join("english-summary.json"),
        br#"{"title":"Synthetic planning","context":["Synthetic summary"]}"#,
    )
    .unwrap();
    let mut rt = home((1320.0, 900.0));
    rt.update(|s, _| {
        s.config.features.tasks = true;
        s.config.features.memory = true;
        s.config.features.daily_check = true;
        s.config.features.people = true;
    });
    settle(&mut rt);

    // Home
    assert!(rt.state.page() == crate::ui::nav::Page::Home);
    let pill = element(&rt, "ask-pill").rect;
    let scroll = element(&rt, "home-scroll").rect;
    assert_eq!((pill[2], pill[3]), (640.0, ASK_HEIGHT));
    assert!(
        (pill[0] + pill[2] / 2.0 - (scroll[0] + scroll[2] / 2.0)).abs() <= 0.5,
        "Home Ask pill {pill:?} should be centered in {scroll:?}"
    );
    focus_question(&mut rt);
    assert_eq!(element(&rt, "ask-pill").rect[2], 640.0);
    press(&mut rt, Key::Escape);

    // Notes
    rt.update(|s, _| s.go_meetings());
    settle(&mut rt);
    let pill = element(&rt, "ask-pill").rect;
    let col_rect = element(&rt, "home").rect;
    assert_eq!((pill[2], pill[3]), (640.0, ASK_HEIGHT));
    assert_eq!(col_rect[2], 976.0);
    assert!(
        (pill[0] + pill[2] / 2.0 - (col_rect[0] + col_rect[2] / 2.0)).abs() <= 0.5,
        "Notes Ask pill {pill:?} should align with column {col_rect:?}"
    );
    focus_question(&mut rt);
    let focused_pill = element(&rt, "ask-pill").rect;
    assert_eq!((focused_pill[0], focused_pill[2]), (pill[0], 640.0));
    press(&mut rt, Key::Escape);

    // Meeting (reading view)
    rt.update(|s, tx| {
        s.meeting_ui.tabs = false;
        s.select(id, tx);
    });
    settle(&mut rt);
    let pill = element(&rt, "ask-pill").rect;
    let head = element(&rt, "meeting-header").rect;
    assert_eq!((pill[2], pill[3]), (640.0, ASK_HEIGHT));
    assert_eq!((head[2], pill[0]), (678.0, head[0] + 38.0));

    // Meeting (tabbed view)
    rt.update(|s, _| s.meeting_ui.tabs = true);
    settle(&mut rt);
    let pill = element(&rt, "ask-pill").rect;
    let summary = element(&rt, "summary-top").rect;
    assert_eq!((pill[2], pill[3]), (640.0, ASK_HEIGHT));
    assert_eq!((summary[2], pill[0]), (640.0, summary[0]));

    // Tasks, People, Check, Memory
    for (name, page, open) in [
        (
            "tasks",
            crate::ui::nav::Page::Tasks,
            (|s: &mut State| s.set_view(crate::ui::tasks::View::Tasks)) as fn(&mut State),
        ),
        ("people", crate::ui::nav::Page::People, State::open_people),
        ("check", crate::ui::nav::Page::Check, State::open_check),
        ("memory", crate::ui::nav::Page::Memory, State::open_memory),
    ] {
        rt.update(|s, _| open(s));
        settle(&mut rt);
        assert!(rt.state.page() == page, "{name}");
        let pill = element(&rt, "ask-pill").rect;
        assert_eq!((pill[2], pill[3]), (640.0, ASK_HEIGHT), "{name}");
    }
    isolated_process::acknowledge_pass();
}

#[test]
fn ask_pill_clamps_to_viewport_with_side_gutters_at_390() {
    if isolated_process::run(
        "SIDENOTE_ASK_FOCUS_TEST",
        "ui::ask::dock_tests::ask_pill_clamps_to_viewport_with_side_gutters_at_390",
        |_| {},
    ) {
        return;
    }
    crate::test_paths::isolate();
    let id = "1800000000000-3";
    let meeting = sidenote::core::meetings_dir().join(id);
    std::fs::create_dir_all(&meeting).unwrap();
    std::fs::write(
        meeting.join("english-summary.json"),
        br#"{"title":"Synthetic phone","context":["Synthetic summary"]}"#,
    )
    .unwrap();
    let mut rt = home((390.0, 844.0));
    rt.update(|s, _| {
        s.config.features.tasks = true;
        s.config.features.memory = true;
        s.config.features.daily_check = true;
        s.config.features.people = true;
    });
    settle(&mut rt);

    let assert_clamped = |rt: &Runtime<State>, name: &str| {
        let pill = element(rt, "ask-pill").rect;
        assert_eq!(
            (pill[0], pill[2], pill[3]),
            (16.0, 358.0, ASK_HEIGHT),
            "{name} at 390"
        );
        assert_eq!(390.0 - (pill[0] + pill[2]), 16.0, "{name} right gutter");
    };

    assert_clamped(&rt, "home");
    focus_question(&mut rt);
    assert_clamped(&rt, "home-focused");
    press(&mut rt, Key::Escape);

    rt.update(|s, _| s.go_meetings());
    settle(&mut rt);
    assert_clamped(&rt, "notes");

    rt.update(|s, tx| {
        s.meeting_ui.tabs = false;
        s.select(id, tx);
    });
    settle(&mut rt);
    assert_clamped(&rt, "meeting-reading");

    rt.update(|s, _| s.meeting_ui.tabs = true);
    settle(&mut rt);
    assert_clamped(&rt, "meeting-tabs");

    for (name, page, open) in [
        (
            "tasks",
            crate::ui::nav::Page::Tasks,
            (|s: &mut State| s.set_view(crate::ui::tasks::View::Tasks)) as fn(&mut State),
        ),
        ("check", crate::ui::nav::Page::Check, State::open_check),
        ("memory", crate::ui::nav::Page::Memory, State::open_memory),
    ] {
        rt.update(|s, _| open(s));
        settle(&mut rt);
        assert!(rt.state.page() == page, "{name}");
        assert_clamped(&rt, name);
    }
    isolated_process::acknowledge_pass();
}

#[test]
fn escape_with_draft_collapses_empty_prompt_row_at_390() {
    if isolated_process::run(
        "SIDENOTE_ASK_FOCUS_TEST",
        "ui::ask::dock_tests::escape_with_draft_collapses_empty_prompt_row_at_390",
        |_| {},
    ) {
        return;
    }
    let mut rt = home((390.0, 844.0));
    focus_question(&mut rt);
    press(&mut rt, Key::Text("Draft".into()));
    assert_eq!(rt.state.question.text, "Draft");
    press(&mut rt, Key::Escape);
    assert!(rt.find("ask-more-prompts").is_none());
    assert!(rt.find("ask-history").is_none());
    assert_eq!(element(&rt, "ask-chip-row").rect[3], 0.0);
    isolated_process::acknowledge_pass();
}
