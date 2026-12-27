use super::{ASK_HEIGHT, PickerPage, State, effort_key, model_key, picker_group};
use crate::ui::{ALL_AGENTS, isolated_process, scene_agents, theme, view};
use rune::{ElementInfo, Env, Key, KeyEvent, Runtime, color::over, render::KIND_RECT};
use sidenote::core::{
    ThemeMode,
    ask_options::Thinking,
    orgs::{Organization, OrgsSnapshot},
};
use std::cell::Cell;

thread_local! {
    pub(super) static MODEL_LABELS: Cell<&'static [&'static str]> = const { Cell::new(&[]) };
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

pub(super) fn click(rt: &mut Runtime<State>, key: &str) {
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
    assert_eq!(field.rect, rest);
    assert_eq!(field.rect[3], ASK_HEIGHT);
    assert_eq!(field.radius, ASK_HEIGHT / 2.0);
    assert!(rt.find("ask-chip-row").is_none());
    assert!(rt.find("ask-attach").is_none());
    assert!(rt.find("ask-mic").is_none());
    assert!(rt.find("ask-scope").is_none());
    assert!(rt.find("ask-options-chevron").is_none());
    let send = element(&rt, "ask-send");
    let [left, _, width, _] = field.rect;
    assert_eq!(element(&rt, "ask-input").rect[0] - left, 20.0);
    assert_eq!(left + width - send.rect[0] - send.rect[2], 8.0);
    let options = element(&rt, "ask-options");
    assert_eq!(
        (options.rect[2], options.rect[3], options.radius),
        (32.0, 32.0, 16.0)
    );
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
    assert!(rt.find("ask-chip-row").is_none());
    assert!(rt.find("ask-quick-0").is_none());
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
    assert_eq!((shell[2], shell[3]), (super::READING_COLUMN, ASK_HEIGHT));
    assert!(rt.find("ask-more-prompts").is_none());
    assert!(rt.find("ask-history").is_none());

    click(&mut rt, "ask-options");
    let options = element(&rt, "ask-options-menu");
    assert_eq!(options.rect[2], 240.0);
    let rows: Vec<_> = rt
        .elements()
        .into_iter()
        .filter(|row| {
            row.path.starts_with(&options.path)
                && matches!(row.role, "menuitem" | "menuitemcheckbox")
                && !row.exiting
        })
        .filter_map(|row| row.label)
        .collect();
    assert!(rows.contains(&"This meeting".to_owned()));
    assert!(rows.contains(&"All notes".to_owned()));
    assert!(rows.contains(&"More models".to_owned()));
    assert!(rows.contains(&"Mode".to_owned()));
    assert!(rows.contains(&"Prompts".to_owned()));
    assert!(rows.contains(&"History".to_owned()));
    press(&mut rt, Key::Escape);

    check_actions(&mut rt);
    rt.set_viewport((390.0, 844.0), 1.0);
    settle(&mut rt);
    press(&mut rt, Key::Text("Draft".into()));
    check_actions(&mut rt);
    assert_eq!(rt.state.question.text, "Draft");
    press(&mut rt, Key::Escape);
    assert!(!rt.state.ask_open && !rt.state.question.focused);
    isolated_process::acknowledge_pass();
}

fn press(rt: &mut Runtime<State>, key: impl Into<KeyEvent>) {
    rt.key(key.into());
    settle(rt);
}

fn check_actions(rt: &mut Runtime<State>) {
    for keyboard in [false, true] {
        rt.update(|s, _| s.thread_hidden = true);
        settle(rt);
        if keyboard {
            rt.update(|_, tx| tx.focus("ask-options", true));
            settle(rt);
            press(rt, Key::Enter);
        } else {
            click(rt, "ask-options");
        }
        click(rt, "ask-options-prompts");
        let menu = element(rt, "ask-prompts-menu");
        let all = element(rt, "ask-options-all-prompts");
        assert!(all.path.starts_with(&menu.path));
        press(rt, Key::Escape);
        assert!(element(rt, "ask-options").focused);
        if keyboard {
            press(rt, Key::Enter);
        } else {
            click(rt, "ask-options");
        }
        click(rt, "ask-options-history");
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
    rt.update(|_, tx| tx.focus("ask-options", true));
    settle(&mut rt);
    press(&mut rt, Key::Enter);
    click(&mut rt, "ask-options-prompts");
    rt.update(|_, tx| tx.focus("ask-options-all-prompts", true));
    settle(&mut rt);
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
    rt.update(|_, tx| tx.focus(key.as_str(), true));
    settle(&mut rt);
    let short = element(&rt, &key);
    assert!(short.focus_visible && !short.text_cut);
    assert_eq!(short.accessible_name, short.label);
    assert!(rt.help_tooltip().is_none());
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
    MODEL_LABELS.set(&[LABEL]);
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
    MODEL_LABELS.set(&[]);
    assert!(element(&rt, &key).hover > 0.0);
    assert_eq!(rt.help_tooltip().map(|(text, _)| text), Some(LABEL));
}

#[test]
fn focused_model_rows_keep_distinct_endings_and_full_accessible_names() {
    const NAMES: &[&str] = &[
        "Northwind/shared-model-with-a-long-prefix-for-multiple-variants#low",
        "Northwind/shared-model-with-a-long-prefix-for-multiple-variants#high",
    ];
    for width in [360.0, 1280.0] {
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let mut rt = home((width, 900.0));
            MODEL_LABELS.set(NAMES);
            rt.update(|s, _| {
                s.theme_mode = mode;
                s.runner_open = true;
                s.ask_settings.picker_page = PickerPage::Models("Codex");
            });
            settle(&mut rt);
            let [left, top, w, h] = element(&rt, "ask-model-picker-menu").rect;
            assert!(left >= 0.0 && left + w <= width && top >= 0.0 && top + h <= 900.0);
            for (index, &name) in NAMES.iter().enumerate() {
                let key = model_key(index);
                rt.update(|_, tx| tx.focus(key.as_str(), true));
                settle(&mut rt);
                let row = element(&rt, &key);
                assert!(row.focused && row.focus_visible && row.text_cut);
                assert_eq!(row.accessible_name.as_deref(), Some(name));
                let [x, y, rw, rh] = row.rect;
                assert!(x >= left && x + rw <= left + w && y >= top && y + rh <= top + h);
                let offsets: Vec<_> = (0..rw as usize)
                    .filter_map(|dx| rt.text_offset_at(&key, x + dx as f32, y + rh / 2.0))
                    .collect();
                for byte in name.find('#').unwrap()..name.len() {
                    assert!(
                        offsets.contains(&byte),
                        "missing suffix byte {byte} in {name}"
                    );
                }
            }
            MODEL_LABELS.set(&[]);
        }
    }
}

#[test]
fn unchecked_auto_has_agent_hover_fill_before_keyboard_navigation() {
    for mode in [ThemeMode::Light, ThemeMode::Dark] {
        let mut rt = home((1280.0, 900.0));
        rt.poll = None;
        rt.update(|s, _| {
            s.theme_mode = mode;
            let (_, runner, models, _) = picker_group(s, "Codex").unwrap();
            s.ask_settings.pick = Some((runner, models[0].1.clone()));
        });
        settle(&mut rt);
        click(&mut rt, "ask-options");
        click(&mut rt, "ask-options-model");
        let hover = |rt: &mut Runtime<State>, key: &str| {
            let (x, y) = rt.find(key).unwrap();
            rt.pointer_move(x, y);
            settle(rt);
            element(rt, key)
        };
        let auto = hover(&mut rt, super::PICKER_DEFAULT_KEY);
        assert!(auto.focused && !auto.focus_visible && !auto.item_selected);
        let agent = hover(&mut rt, "ask-model-picker-agent-Local");
        assert!(agent.hover > 0.0 && auto.hover > 0.0);
        assert!(agent.effective_fill.is_some());
        assert_eq!(auto.effective_fill, agent.effective_fill);
    }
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

fn seed_ask_layout_transcript(meeting: &std::path::Path) {
    std::fs::write(
        meeting.join("english-transcript.md"),
        "[00:00:06.000] Maya (English): Synthetic discussion.\n",
    )
    .unwrap();
}

fn check_reading_ask(rt: &mut Runtime<State>, id: &str, check: impl Fn(&Runtime<State>, &str)) {
    use crate::ui::meeting::Tab;

    rt.update(|s, tx| s.select(id, tx));
    settle(rt);
    let summary = element(rt, "sec-context").rect;
    for (control, tab, name) in [
        (None, Tab::Summary, "meeting-summary"),
        (
            Some("meeting-transcript"),
            Tab::Transcript,
            "meeting-transcript",
        ),
        (Some("segment0"), Tab::Summary, "meeting-summary-return"),
    ] {
        if let Some(key) = control {
            click(rt, key);
        }
        assert_eq!(rt.state.meeting_tab, tab, "{name}");
        let (column, text, expected) = if tab == Tab::Transcript {
            (
                "meeting-transcript-surface",
                "transcript-words",
                "Synthetic discussion.",
            )
        } else {
            ("sec-context", "ctx-0", "Synthetic summary")
        };
        let words = element(rt, text);
        assert_eq!(words.text.as_deref(), Some(expected), "{name}");
        assert!(
            words.opacity > 0.0 && words.visible[2] > 0.0 && words.visible[3] > 0.0,
            "{name}"
        );
        let rect = element(rt, column).rect;
        let pill = element(rt, "ask-pill").rect;
        assert_eq!((rect[0], rect[2]), (summary[0], summary[2]), "{name}");
        assert_eq!((pill[0], pill[2]), (rect[0], rect[2]), "{name}");
        check(rt, name);
    }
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
    seed_ask_layout_transcript(&meeting);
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
    let col_rect = element(&rt, "meetings-title-row").rect;
    assert_eq!((pill[2], pill[3]), (640.0, ASK_HEIGHT));
    assert_eq!(col_rect[2], 920.0);
    assert!(
        (pill[0] + pill[2] / 2.0 - (col_rect[0] + col_rect[2] / 2.0)).abs() <= 0.5,
        "Notes Ask pill {pill:?} should align with column {col_rect:?}"
    );
    focus_question(&mut rt);
    let focused_pill = element(&rt, "ask-pill").rect;
    assert_eq!((focused_pill[0], focused_pill[2]), (pill[0], 640.0));
    press(&mut rt, Key::Escape);

    check_reading_ask(&mut rt, id, |rt, name| {
        let pill = element(rt, "ask-pill").rect;
        let head = element(rt, "meeting-header").rect;
        assert_eq!((pill[2], pill[3]), (640.0, ASK_HEIGHT), "{name}");
        assert_eq!((head[2], pill[0]), (678.0, head[0] + 38.0), "{name}");
        if rt.state.meeting_tab == crate::ui::meeting::Tab::Summary {
            let summary = element(rt, "summary-top").rect;
            assert_eq!((summary[2], pill[0]), (640.0, summary[0]), "{name}");
        }
    });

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
    seed_ask_layout_transcript(&meeting);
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

    check_reading_ask(&mut rt, id, assert_clamped);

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

fn ask_field_a11y(rt: &Runtime<State>) -> (Option<String>, Option<String>) {
    use rune::rune_a11y::Role;

    let tree = rt.accessibility_tree();
    let ask_root = tree
        .nodes
        .iter()
        .find(|(_, node)| node.author_id() == Some("ask-input"))
        .map(|(id, _)| *id);
    let candidates: Vec<_> = if let Some(root_id) = ask_root {
        let mut stack = vec![root_id];
        let mut found = Vec::new();
        while let Some(id) = stack.pop() {
            let Some((_, node)) = tree.nodes.iter().find(|(node_id, _)| *node_id == id) else {
                continue;
            };
            if node.role() == Role::TextInput && node.placeholder().is_some() {
                found.push(node);
            }
            stack.extend_from_slice(node.children());
        }
        found
    } else {
        Vec::new()
    };
    if candidates.len() != 1 {
        let main = tree
            .nodes
            .iter()
            .find(|(_, node)| node.author_id() == Some("main"))
            .map(|(id, _)| *id);
        let mut nodes = Vec::new();
        if let Some(root_id) = main {
            let mut queue = std::collections::VecDeque::from([root_id]);
            while let Some(id) = queue.pop_front() {
                let Some((_, node)) = tree.nodes.iter().find(|(node_id, _)| *node_id == id) else {
                    continue;
                };
                if id != root_id && (node.author_id().is_some() || node.label().is_some()) {
                    nodes.push((node.author_id(), node.role(), node.label()));
                }
                queue.extend(node.children().iter().copied());
            }
        }
        let omitted = nodes.len().saturating_sub(32);
        nodes.truncate(32);
        panic!(
            "expected exactly 1 Ask text-input node with placeholder under ask-input (found_ask_input={}, tree_nodes={}, focus={:?}), got {}: main_present={}, main_nodes(omitted={})={nodes:?}",
            ask_root.is_some(),
            tree.nodes.len(),
            tree.focus,
            candidates.len(),
            main.is_some(),
            omitted
        );
    }
    let node = candidates[0];
    (
        node.label().map(str::to_owned),
        node.placeholder().map(str::to_owned),
    )
}

fn assert_ask_label(rt: &Runtime<State>, expected: &str, context: &str) {
    assert_eq!(
        super::ask_context_label(&rt.state),
        expected,
        "{context}: helper"
    );
    let (label, placeholder) = ask_field_a11y(rt);
    assert_eq!(label.as_deref(), Some(expected), "{context}: label");
    assert_eq!(
        placeholder.as_deref(),
        Some(format!("\u{2009}{expected}").as_str()),
        "{context}: placeholder"
    );
}

fn seed_company_page(s: &mut State, rows: &[(&str, &str)], selected: &str) {
    let mut orgs = OrgsSnapshot::default();
    for (id, name) in rows {
        orgs.orgs.insert(
            (*id).into(),
            meetings_domain::entity::Register::new(
                meetings_domain::PERSONAL_WORKSPACE_ID,
                Organization {
                    name: (*name).into(),
                    ..Default::default()
                },
            ),
        );
    }
    s.orgs = std::sync::Arc::new(orgs);
    s.companies.data.catalog.records.clear();
    s.companies.open = true;
    s.companies.selected = Some(selected.into());
}

fn assert_company_page(rt: &Runtime<State>, context: &str) {
    assert!(
        rt.find("company-title").is_some(),
        "{context}: company page missing"
    );
    assert!(
        rt.find("company-not-ready").is_none(),
        "{context}: company is not ready"
    );
}

#[test]
fn ask_placeholder_and_label_follow_every_page_and_real_scope() {
    let _scoped = crate::test_paths::scoped();
    let id = "1800000000000-4";
    let meeting = sidenote::core::meetings_dir().join(id);
    std::fs::create_dir_all(&meeting).unwrap();
    std::fs::write(
        meeting.join("english-summary.json"),
        br#"{"title":"Synthetic scope","context":["Synthetic summary"]}"#,
    )
    .unwrap();
    let mut rt = home((1320.0, 900.0));
    rt.update(|s, _| {
        s.config.features.tasks = true;
        s.config.features.memory = true;
        s.config.features.daily_check = true;
        s.config.features.people = true;
        s.config.features.projects = true;
    });
    settle(&mut rt);

    assert_ask_label(&rt, "Ask anything", "home");

    rt.update(|s, _| {
        s.go_meetings();
        s.filter = crate::ui::nav::Filter::All;
    });
    settle(&mut rt);
    assert_ask_label(&rt, "Ask anything", "notes-list");

    rt.update(|s, _| {
        s.filter = crate::ui::nav::Filter::Area("Operations".into());
    });
    settle(&mut rt);
    assert_ask_label(&rt, "Ask anything", "notes-area-unscoped");

    rt.update(|s, tx| {
        s.filter = crate::ui::nav::Filter::All;
        s.meeting_ui.tabs = false;
        s.select(id, tx);
    });
    settle(&mut rt);
    assert_ask_label(&rt, "Ask about this meeting", "saved-meeting");

    rt.update(|s, _| s.set_ask_scope(true));
    settle(&mut rt);
    assert_ask_label(&rt, "Ask anything", "saved-meeting-all-scope");

    rt.update(|s, _| s.set_ask_scope(false));
    settle(&mut rt);
    assert_ask_label(&rt, "Ask about this meeting", "saved-meeting-restored");

    for (name, open, expected) in [
        (
            "tasks",
            (|s: &mut State| s.set_view(crate::ui::tasks::View::Tasks)) as fn(&mut State),
            "Ask anything",
        ),
        ("people", State::open_people, "Ask anything"),
        ("check", State::open_check, "Ask anything"),
        ("memory", State::open_memory, "Ask about Memory"),
    ] {
        rt.update(|s, _| open(s));
        settle(&mut rt);
        assert_ask_label(&rt, expected, name);
    }

    rt.update(|s, _| {
        s.go_home();
        seed_company_page(
            s,
            &[("co-northwind", "Northwind"), ("co-blank", "   ")],
            "co-northwind",
        );
    });
    settle(&mut rt);
    assert_company_page(&rt, "company-named");
    assert_ask_label(&rt, "Ask about Northwind", "company-named");

    rt.state.companies.selected = Some("co-blank".into());
    assert_eq!(
        super::ask_context_label(&rt.state),
        "Ask about this company",
        "company-blank-name"
    );

    rt.state.companies.selected = Some("co-missing".into());
    assert_eq!(
        super::ask_context_label(&rt.state),
        "Ask about this company",
        "company-missing"
    );

    rt.state.companies.selected = None;
    assert_eq!(
        super::ask_context_label(&rt.state),
        "Ask about this company",
        "company-none"
    );

    rt.update(|s, _| {
        s.companies.open = false;
        s.selected = None;
        s.ask_settings.recording = true;
        s.meeting_agent_transition();
        s.live = Some(crate::ui::live::Live::scene(
            crate::ui::live::Phase::Recording,
            None,
        ));
        s.live_open = true;
    });
    settle(&mut rt);
    assert!(rt.state.on_live() && rt.state.ask_current_live());
    assert_ask_label(&rt, "Ask about this meeting", "live-recording");

    rt.update(|s, _| s.set_ask_scope(true));
    settle(&mut rt);
    assert_ask_label(&rt, "Ask anything", "live-recording-all-scope");
}

#[test]
fn long_company_placeholder_stays_one_line_without_pushing_buttons_in_narrow_window() {
    crate::test_paths::isolate();
    let long_name = format!("Very Long Company Name {}", "X".repeat(180));
    let expected = format!("Ask about {long_name}");
    let mut rt = home((360.0, 640.0));
    rt.update(|s, _| {
        s.config.features.people = true;
        seed_company_page(s, &[("co-long", long_name.as_str())], "co-long");
    });
    settle(&mut rt);
    assert_company_page(&rt, "narrow-company-rest");
    assert_ask_label(&rt, &expected, "narrow-company-rest");

    let pill = element(&rt, "ask-pill").rect;
    let input = element(&rt, "ask-input").rect;
    let send = element(&rt, "ask-send").rect;
    assert!(
        pill[0] + pill[2] <= 360.0 + 0.5,
        "pill overflowed: {pill:?}"
    );
    assert_eq!(input[3], super::DOCK_BUTTON, "input wrapped: {input:?}");
    assert!(
        input[0] + input[2] <= send[0] + 0.5,
        "input pushed send: input={input:?} send={send:?}"
    );
    assert!(
        send[0] + send[2] <= pill[0] + pill[2] + 0.5,
        "send overflowed pill: send={send:?} pill={pill:?}"
    );

    focus_question(&mut rt);
    let pill = element(&rt, "ask-pill").rect;
    let input = element(&rt, "ask-input").rect;
    let options = element(&rt, "ask-options").rect;
    let send = element(&rt, "ask-send").rect;
    assert!(
        pill[0] + pill[2] <= 360.0 + 0.5,
        "pill overflowed: {pill:?}"
    );
    assert_eq!(input[3], super::DOCK_BUTTON, "input wrapped: {input:?}");
    assert!(
        input[0] + input[2] <= options[0] + 0.5,
        "input pushed options: input={input:?} options={options:?}"
    );
    assert!(
        options[0] + options[2] <= send[0] + 0.5,
        "options pushed send: options={options:?} send={send:?}"
    );
    assert!(
        send[0] + send[2] <= pill[0] + pill[2] + 0.5,
        "send overflowed pill: send={send:?} pill={pill:?}"
    );
}

#[test]
fn ask_bar_contents_at_rest_typing_answering_and_recording_paused() {
    let mut rt = home((1280.0, 900.0));
    assert!(rt.find("recording-logo-pill").is_none());
    assert!(rt.find("ask-input").is_some());
    assert!(rt.find("ask-options").is_some());
    assert!(rt.find("ask-options-provider").is_some());
    assert!(rt.find("ask-scope").is_none());
    assert!(rt.find("ask-options-chevron").is_none());
    assert!(rt.find("ask-chip-row").is_none());
    assert!(rt.find("ask-mic").is_none());
    let send = element(&rt, "ask-send");
    assert_eq!(
        (send.rect[2], send.rect[3], send.radius),
        (32.0, 32.0, 16.0)
    );
    assert!(send.inert, "send is quiet and disabled while empty");

    focus_question(&mut rt);
    press(&mut rt, Key::Text("Hello".into()));
    let send = element(&rt, "ask-send");
    assert!(!send.inert && send.focusable);
    assert!(rt.find("ask-mic").is_none());
    assert!(rt.find("ask-chip-row").is_none());

    rt.update(|s, _| {
        s.asks
            .insert(s.ask_key(), crate::ui::AskRun::stand_in("Codex", &[], 0));
    });
    settle(&mut rt);
    let stop = element(&rt, "ask-stop");
    assert_eq!(
        (stop.rect[2], stop.rect[3], stop.radius),
        (32.0, 32.0, 16.0)
    );
    assert!(rt.find("ask-send").is_none());

    rt.update(|s, _| {
        s.asks.clear();
        s.question = rune::TextEdit::new("");
        s.ask_settings.recording = true;
        s.live = Some(crate::ui::live::Live::scene(
            crate::ui::live::Phase::Recording,
            None,
        ));
        s.live_open = true;
    });
    settle(&mut rt);
    assert!(rt.find("recording-logo-pill").is_some());
    assert!(rt.find("ask-options").is_some());
    assert!(rt.find("ask-scope").is_none());
    assert!(rt.find("ask-options-chevron").is_none());
    assert!(rt.find("ask-send").is_some());

    rt.update(|s, _| {
        s.live = Some(crate::ui::live::Live::scene(
            crate::ui::live::Phase::Paused,
            None,
        ));
    });
    settle(&mut rt);
    assert!(rt.find("recording-logo-pill").is_some());
    assert!(rt.find("ask-options").is_some());
    assert!(rt.find("ask-send").is_some());
}

#[test]
fn ask_bar_has_no_edge_fade_or_expanded_backdrop() {
    for mode in [ThemeMode::Light, ThemeMode::Dark] {
        let mut rt = home((1280.0, 900.0));
        rt.update(|s, _| s.theme_mode = mode);
        settle(&mut rt);
        let p = theme::palette(mode.is_dark(rt.env().system_dark));
        let edge = crate::ui::kit::tokens::Elevation::edge_fade(p.bg);
        for focused in [false, true] {
            if focused {
                focus_question(&mut rt);
            }
            let wrap = element(&rt, "ask-wrap");
            assert_eq!(
                wrap.fill,
                rune::Color::TRANSPARENT,
                "{mode:?} focused={focused}"
            );
            let wrap_pose = rt.presented_pose("ask-wrap").expect("ask-wrap pose");
            assert!(
                wrap_pose.shadows().is_empty(),
                "{mode:?} focused={focused} ask-wrap must have no backdrop shadow"
            );
            let pill_pose = rt.presented_pose("ask-pill").expect("ask-pill pose");
            assert_eq!(pill_pose.shadows().len(), 1, "{mode:?} focused={focused}");
            let shadow = &pill_pose.shadows()[0];
            assert_eq!((shadow.y, shadow.blur, shadow.color), (2.0, 12.0, p.shadow));
            assert_ne!(
                (shadow.blur, shadow.spread, shadow.color),
                (edge.blur, edge.spread, edge.color)
            );
        }

        rt.update(|s, _| scene_agents(s, &[]));
        settle(&mut rt);
        let wrap_pose = rt.presented_pose("ask-wrap").expect("no-agent wrap pose");
        assert!(
            wrap_pose.shadows().is_empty(),
            "{mode:?} no-agent wrap has no edge fade"
        );
    }
}

#[test]
fn ask_model_mark_has_name_tooltip_and_opens_menu_by_mouse_and_enter() {
    let mut rt = home((1280.0, 900.0));
    let expected_model = super::picker_label(&rt.state);
    let mark = element(&rt, "ask-options");
    assert_eq!(
        mark.label.as_deref(),
        Some(format!("Ask model: {expected_model}").as_str())
    );
    assert!(
        mark.help
            .as_deref()
            .is_some_and(|tip| tip.contains(&expected_model)),
        "tooltip should name the picked model: {:?}",
        mark.help
    );
    assert_eq!(
        (mark.rect[2], mark.rect[3], mark.radius),
        (32.0, 32.0, 16.0)
    );

    click(&mut rt, "ask-options");
    assert!(rt.find("ask-options-menu").is_some());
    let menu = element(&rt, "ask-options-menu");
    assert_eq!(menu.rect[2], 240.0);
    let rows: Vec<_> = rt
        .elements()
        .into_iter()
        .filter(|e| {
            e.path.starts_with(&menu.path)
                && matches!(e.role, "menuitem" | "menuitemcheckbox")
                && !e.exiting
        })
        .filter_map(|e| e.label)
        .collect();
    assert!(
        !rows.contains(&"This meeting".to_owned()),
        "This meeting must be hidden when no meeting is open: {rows:?}"
    );
    assert!(rows.contains(&"All notes".to_owned()));
    assert!(rows.contains(&"More models".to_owned()));
    assert!(rows.contains(&"Mode".to_owned()));
    assert!(rows.contains(&"Prompts".to_owned()));
    assert!(rows.contains(&"History".to_owned()));
    press(&mut rt, Key::Escape);
    assert!(rt.find("ask-options-menu").is_none());

    rt.update(|_, tx| tx.focus("ask-options", true));
    settle(&mut rt);
    press(&mut rt, Key::Enter);
    assert!(rt.find("ask-options-menu").is_some());
}

#[test]
fn ask_bar_390_and_1280_light_and_dark_no_overlap() {
    for (w, h, expected_w) in [(390.0, 844.0, 358.0), (1280.0, 900.0, 640.0)] {
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let mut rt = home((w, h));
            rt.update(|s, _| s.theme_mode = mode);
            settle(&mut rt);
            assert_no_bar_overlap(&rt, expected_w, false, &format!("{w}x{h} {mode:?} rest"));

            rt.update(|s, _| {
                s.ask_settings.recording = true;
                s.live = Some(crate::ui::live::Live::scene(
                    crate::ui::live::Phase::Paused,
                    None,
                ));
                s.live_open = true;
            });
            settle(&mut rt);
            assert_no_bar_overlap(&rt, expected_w, true, &format!("{w}x{h} {mode:?} paused"));
        }
    }
}

fn assert_no_bar_overlap(rt: &Runtime<State>, expected_w: f32, with_capsule: bool, ctx: &str) {
    let pill = element(rt, "ask-pill").rect;
    let input = element(rt, "ask-input").rect;
    let options = element(rt, "ask-options").rect;
    let send = element(rt, "ask-send").rect;
    assert_eq!((pill[2], pill[3]), (expected_w, ASK_HEIGHT), "{ctx}");
    assert_eq!((options[2], options[3]), (32.0, 32.0), "{ctx}");
    assert_eq!((send[2], send[3]), (32.0, 32.0), "{ctx}");
    if with_capsule {
        let capsule = element(rt, "recording-logo-pill").rect;
        assert!(
            capsule[0] >= pill[0] - 0.5 && capsule[0] + capsule[2] <= input[0] + 0.5,
            "{ctx}: capsule={capsule:?} input={input:?}"
        );
    }
    assert!(
        input[0] + input[2] <= options[0] + 0.5,
        "{ctx}: input={input:?} options={options:?}"
    );
    assert!(
        options[0] + options[2] <= send[0] + 0.5,
        "{ctx}: options={options:?} send={send:?}"
    );
    assert!(
        send[0] + send[2] <= pill[0] + pill[2] + 0.5,
        "{ctx}: send={send:?} pill={pill:?}"
    );
}

#[test]
fn unified_ask_menu_keyboard_ticks_and_window_bounds() {
    for (w, h) in [
        (360.0, 844.0),
        (390.0, 844.0),
        (1280.0, 900.0),
        (1320.0, 900.0),
    ] {
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let mut rt = home((w, h));
            rt.update(|s, _| s.theme_mode = mode);
            settle(&mut rt);
            click(&mut rt, "ask-options");
            let menu = element(&rt, "ask-options-menu");
            assert!(
                menu.rect[0] >= 0.0
                    && menu.rect[1] >= 0.0
                    && menu.rect[0] + menu.rect[2] <= w + 0.5
                    && menu.rect[1] + menu.rect[3] <= h + 0.5,
                "{w}x{h} {mode:?}: menu out of bounds {:?}",
                menu.rect
            );
            assert!(rt.find("ask-options-this-meeting").is_none());
            assert!(element(&rt, "ask-options-all-meetings").item_selected);
            press(&mut rt, Key::Escape);
            assert!(rt.find("ask-options-menu").is_none());
        }
    }
}

#[test]
fn slash_enter_sends_unmatched_text() {
    if isolated_process::run(
        "SIDENOTE_ASK_SLASH_UNMATCHED_TEST",
        "ui::ask::dock_tests::slash_enter_sends_unmatched_text",
        |_| {},
    ) {
        return;
    }
    let mut rt = home((900.0, 600.0));
    focus_question(&mut rt);
    for ch in "/zzzz".chars() {
        press(&mut rt, Key::Text(ch.to_string()));
    }
    assert!(rt.find("ask-slash-empty").is_some());
    rt.poll = None;
    rt.key(Key::Enter.into());
    rt.frame(0.0);
    assert_eq!(
        rt.state.saved.messages.last().map(|m| m.text.as_str()),
        Some("/zzzz")
    );
    assert!(rt.find("ask-slash-menu").is_none());
    assert!(!matches!(
        rt.state.hex.section,
        crate::ui::hex::Section::PromptLibrary
    ));
    rt.state.stop_ask();
    isolated_process::acknowledge_pass();
}

#[test]
fn slash_pick_keeps_text_while_an_answer_is_running() {
    let mut rt = home((900.0, 600.0));
    rt.update(|s, _| {
        let id = s.ask_key();
        s.asks
            .insert(id, crate::ui::AskRun::stand_in("Codex", &[], 0));
    });
    settle(&mut rt);
    focus_question(&mut rt);
    press(&mut rt, Key::Text("/".into()));
    let before = rt.state.saved.messages.len();
    press(&mut rt, Key::Enter);
    assert_eq!(rt.state.question.text, "/");
    assert_eq!(rt.state.saved.messages.len(), before);
    assert!(rt.state.question.focused);
    assert!(element(&rt, "ask-slash-0").item_selected);
    click(&mut rt, "ask-slash-0");
    assert_eq!(rt.state.question.text, "/");
    assert_eq!(rt.state.saved.messages.len(), before);
    assert!(rt.state.question.focused);
}

#[test]
fn slash_filter_selects_the_first_match() {
    let mut rt = home((900.0, 600.0));
    focus_question(&mut rt);
    press(&mut rt, Key::Text("/".into()));
    press(&mut rt, Key::Down);
    press(&mut rt, Key::Down);
    assert!(element(&rt, "ask-slash-2").item_selected);
    for ch in "plate".chars() {
        press(&mut rt, Key::Text(ch.to_string()));
    }
    assert!(rt.find("ask-slash-1").is_none());
    assert!(element(&rt, "ask-slash-0").item_selected);
    assert!(!element(&rt, "ask-slash-library").item_selected);
}

#[test]
fn slash_selection_scrolls_with_arrows_and_filter() {
    let mut rt = home((900.0, 240.0));
    focus_question(&mut rt);
    press(&mut rt, Key::Text("/".into()));
    let count = super::slash_matches(&rt.state).len();
    let visible = |rt: &Runtime<State>, key: &str| {
        let area = element(rt, "ask-slash-scroll-area").rect;
        let row = element(rt, key);
        assert!(row.item_selected);
        assert!(row.rect[1] >= area[1] - 0.5);
        assert!(row.rect[1] + row.rect[3] <= area[1] + area[3] + 0.5);
    };
    let initial = element(&rt, "ask-slash-0").rect[1];
    for _ in 0..count {
        press(&mut rt, Key::Down);
    }
    visible(&rt, "ask-slash-library");
    assert!(element(&rt, "ask-slash-0").rect[1] < initial - 1.0);
    for _ in 0..count {
        press(&mut rt, Key::Up);
    }
    visible(&rt, "ask-slash-0");
    for _ in 0..count {
        press(&mut rt, Key::Down);
    }
    press(&mut rt, Key::Text("w".into()));
    visible(&rt, "ask-slash-0");
}

#[test]
fn slash_menu_first_vs_later_filter_escape_backspace_enter_and_no_match() {
    if isolated_process::run(
        "SIDENOTE_ASK_SLASH_SUBMIT_TEST",
        "ui::ask::dock_tests::slash_menu_first_vs_later_filter_escape_backspace_enter_and_no_match",
        |_| {},
    ) {
        return;
    }
    for (w, h) in [
        (360.0, 844.0),
        (390.0, 844.0),
        (1280.0, 900.0),
        (1320.0, 900.0),
    ] {
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let mut rt = home((w, h));
            rt.update(|s, _| s.theme_mode = mode);
            settle(&mut rt);
            focus_question(&mut rt);

            press(&mut rt, Key::Text("h".into()));
            press(&mut rt, Key::Text("/".into()));
            assert!(
                rt.find("ask-slash-menu").is_none(),
                "slash later in text must not open menu"
            );
            press(&mut rt, Key::Backspace);
            press(&mut rt, Key::Backspace);

            press(&mut rt, Key::Text("/".into()));
            let menu = element(&rt, "ask-slash-menu");
            assert_eq!(menu.role, "listbox");
            assert_eq!(menu.rect[2], 280.0);
            assert!(
                menu.rect[0] >= 0.0
                    && menu.rect[1] >= 0.0
                    && menu.rect[0] + menu.rect[2] <= w + 0.5
                    && menu.rect[1] + menu.rect[3] <= h + 0.5,
                "{w}x{h} {mode:?}: slash menu out of bounds {:?}",
                menu.rect
            );
            assert!(rt.find("ask-slash-library").is_some());
            assert!(rt.state.question.focused, "focus must stay in ask-input");
            assert!(element(&rt, "ask-slash-0").item_selected);

            press(&mut rt, Key::Down);
            assert!(element(&rt, "ask-slash-1").item_selected);
            press(&mut rt, Key::Up);
            assert!(element(&rt, "ask-slash-0").item_selected);

            press(&mut rt, Key::Escape);
            assert!(rt.find("ask-slash-menu").is_none());
            assert_eq!(rt.state.question.text, "/");
            assert!(rt.state.question.focused);

            press(&mut rt, Key::Backspace);
            assert_eq!(rt.state.question.text, "");
            press(&mut rt, Key::Text("/".into()));
            assert!(rt.find("ask-slash-menu").is_some());

            for ch in "zzzzzz".chars() {
                press(&mut rt, Key::Text(ch.to_string()));
            }
            assert!(rt.find("ask-slash-empty").is_some());
            assert!(rt.find("ask-slash-0").is_none());

            for _ in 0..6 {
                press(&mut rt, Key::Backspace);
            }
            assert!(rt.find("ask-slash-0").is_some());
            let first_label = element(&rt, "ask-slash-0").label.unwrap();
            rt.poll = None;
            rt.key(Key::Enter.into());
            rt.frame(0.0);
            assert!(rt.find("ask-slash-menu").is_none());
            assert_eq!(rt.state.question.text, "");
            assert_eq!(
                rt.state.saved.messages.last().map(|m| m.text.as_str()),
                Some(first_label.as_str())
            );
            assert!(rt.state.question.focused);
            rt.state.stop_ask();
        }
    }
    isolated_process::acknowledge_pass();
}

fn write_at_scope_meeting(id: &str) {
    crate::test_paths::isolate();
    let meeting = sidenote::core::meetings_dir().join(id);
    std::fs::create_dir_all(&meeting).unwrap();
    std::fs::write(
        meeting.join("english-summary.json"),
        br#"{"title":"Synthetic at scope","context":["Synthetic summary"]}"#,
    )
    .unwrap();
}

fn open_at_scope_meeting(rt: &mut Runtime<State>, id: &str) {
    rt.update(|s, tx| {
        s.meeting_ui.tabs = false;
        s.select(id, tx);
    });
    settle(rt);
    assert_eq!(rt.state.ask_meeting_id(), Some(id));
}

fn at_option_labels(rt: &Runtime<State>) -> Vec<String> {
    let menu = element(rt, "ask-at-menu");
    rt.elements()
        .into_iter()
        .filter(|row| row.path.starts_with(&menu.path) && row.role == "option" && !row.exiting)
        .filter_map(|row| row.label)
        .collect()
}

#[test]
fn at_menu_keyboard_filter_token_and_submit_clean_text() {
    if isolated_process::run(
        "SIDENOTE_ASK_AT_SUBMIT_TEST",
        "ui::ask::dock_tests::at_menu_keyboard_filter_token_and_submit_clean_text",
        |_| {},
    ) {
        return;
    }
    write_at_scope_meeting("1800000000011");
    let mut rt = home((1280.0, 900.0));
    open_at_scope_meeting(&mut rt, "1800000000011");
    focus_question(&mut rt);

    press(&mut rt, Key::Text("h".into()));
    press(&mut rt, Key::Text("@".into()));
    press(&mut rt, Key::Text("example.com".into()));
    assert!(
        rt.find("ask-at-menu").is_none(),
        "@ inside an email address must not open the scope menu"
    );
    for _ in 0.."h@example.com".len() {
        press(&mut rt, Key::Backspace);
    }
    press(&mut rt, Key::Text("h @".into()));
    assert_eq!(at_option_labels(&rt), vec!["This meeting", "All notes"]);
    assert!(element(&rt, "ask-at-0").item_selected);
    assert!(rt.state.question.focused);

    press(&mut rt, Key::Text("a".into()));
    assert_eq!(at_option_labels(&rt), vec!["All notes"]);
    press(&mut rt, Key::Text("z".into()));
    assert!(rt.find("ask-at-empty").is_some());
    assert!(rt.find("ask-at-0").is_none());
    press(&mut rt, Key::Backspace);
    press(&mut rt, Key::Backspace);
    assert_eq!(at_option_labels(&rt), vec!["This meeting", "All notes"]);

    press(&mut rt, Key::Down);
    assert!(element(&rt, "ask-at-1").item_selected);
    press(&mut rt, Key::Up);
    assert!(element(&rt, "ask-at-0").item_selected);
    press(&mut rt, Key::Down);
    assert!(element(&rt, "ask-at-1").item_selected);
    press(&mut rt, Key::Enter);
    assert!(rt.find("ask-at-menu").is_none());
    assert_eq!(rt.state.question.text, "h");
    assert_eq!(rt.state.ask_meeting_id(), None);
    assert_eq!(rt.state.ask_key(), sidenote::core::ALL_KEY);
    assert_eq!(
        element(&rt, "ask-scope-token").label.as_deref(),
        Some("Ask scope: All notes")
    );
    assert!(rt.state.question.focused);

    press(&mut rt, Key::Text(" what changed".into()));
    rt.key(Key::Enter.into());
    rt.frame(0.0);
    assert_eq!(
        rt.state.saved.messages.last().map(|m| m.text.as_str()),
        Some("h what changed")
    );
    assert!(
        !rt.state
            .saved
            .messages
            .last()
            .is_some_and(|m| m.text.contains('@')),
        "the scope token must not leak into the sent question"
    );
    assert!(rt.find("ask-scope-token").is_some());
    assert!(rt.state.question.focused);
    isolated_process::acknowledge_pass();
}

#[test]
fn at_menu_escape_mouse_tab_close_and_backspace_keep_focus() {
    write_at_scope_meeting("1800000000012");
    let mut rt = home((1280.0, 900.0));
    open_at_scope_meeting(&mut rt, "1800000000012");
    focus_question(&mut rt);

    press(&mut rt, Key::Text("@".into()));
    assert!(rt.find("ask-at-menu").is_some());
    press(&mut rt, Key::Escape);
    assert!(rt.find("ask-at-menu").is_none());
    assert_eq!(rt.state.question.text, "@");
    assert!(rt.state.question.focused);

    press(&mut rt, Key::Backspace);
    press(&mut rt, Key::Text("@".into()));
    assert!(rt.find("ask-at-menu").is_some());
    click(&mut rt, "ask-at-1");
    assert!(rt.find("ask-at-menu").is_none());
    assert_eq!(rt.state.question.text, "");
    assert_eq!(rt.state.ask_meeting_id(), None);
    assert!(rt.find("ask-scope-token").is_some());
    assert!(rt.state.question.focused);

    click(&mut rt, "ask-scope-token-clear");
    assert!(rt.find("ask-scope-token").is_none());
    assert_eq!(
        rt.state.ask_meeting_id(),
        Some("1800000000012"),
        "clearing the token restores the page scope"
    );
    assert!(rt.state.question.focused);

    press(&mut rt, Key::Text("@".into()));
    press(&mut rt, Key::Down);
    assert!(element(&rt, "ask-at-1").item_selected);
    press(&mut rt, Key::Tab);
    assert!(rt.find("ask-at-menu").is_none());
    assert_eq!(rt.state.ask_meeting_id(), None);
    assert!(rt.find("ask-scope-token").is_some());
    press(&mut rt, Key::Text("@".into()));
    assert!(rt.find("ask-at-menu").is_some());
    press(&mut rt, Key::Escape);
    press(&mut rt, Key::Backspace);

    press(&mut rt, Key::Backspace);
    assert!(rt.find("ask-scope-token").is_none());
    assert_eq!(rt.state.ask_meeting_id(), Some("1800000000012"));
    assert!(rt.state.question.focused);
}

#[test]
fn at_scope_agrees_with_the_unified_ask_menu_in_both_directions() {
    write_at_scope_meeting("1800000000014");
    let mut rt = home((1280.0, 900.0));
    open_at_scope_meeting(&mut rt, "1800000000014");
    focus_question(&mut rt);

    press(&mut rt, Key::Text("@".into()));
    press(&mut rt, Key::Down);
    press(&mut rt, Key::Enter);
    assert!(rt.find("ask-scope-token").is_some());
    click(&mut rt, "ask-options");
    assert!(element(&rt, "ask-options-all-meetings").item_selected);
    click(&mut rt, "ask-options-this-meeting");
    assert!(rt.find("ask-scope-token").is_none());
    assert_eq!(rt.state.ask_meeting_id(), Some("1800000000014"));

    click(&mut rt, "ask-options");
    click(&mut rt, "ask-options-all-meetings");
    assert!(rt.find("ask-scope-token").is_some());
    assert_eq!(rt.state.ask_key(), sidenote::core::ALL_KEY);
}

#[test]
fn ask_scope_token_geometry_and_at_menu_bounds() {
    write_at_scope_meeting("1800000000013");
    for (w, h) in [
        (360.0, 844.0),
        (390.0, 844.0),
        (1280.0, 900.0),
        (1320.0, 900.0),
    ] {
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let mut rt = home((w, h));
            rt.update(|s, _| s.theme_mode = mode);
            settle(&mut rt);
            open_at_scope_meeting(&mut rt, "1800000000013");
            assert!(rt.find("ask-scope-token").is_none());
            let input_before = element(&rt, "ask-input").rect;
            let options_before = element(&rt, "ask-options").rect;
            let send_before = element(&rt, "ask-send").rect;

            rt.update(|s, _| s.set_ask_scope(true));
            settle(&mut rt);
            let p = theme::palette(mode.is_dark(rt.env().system_dark));
            let token = element(&rt, "ask-scope-token");
            let close = element(&rt, "ask-scope-token-clear");
            let input = element(&rt, "ask-input").rect;
            let token_cap = (input[2] / 3.0).min(super::ORDINARY_ASK_WIDTH / 4.0);
            assert_eq!(token.rect[3], 24.0, "{w}x{h} {mode:?}");
            assert_eq!(token.radius, 12.0, "{w}x{h} {mode:?}");
            assert_eq!(token.fill, p.sel, "{w}x{h} {mode:?}");
            assert_eq!(
                token.label.as_deref(),
                Some("Ask scope: All notes"),
                "{w}x{h} {mode:?}"
            );
            assert_eq!(
                close.label.as_deref(),
                Some("Remove All notes scope"),
                "{w}x{h} {mode:?}"
            );
            assert_eq!(
                close.help.as_deref(),
                Some("Remove All notes scope"),
                "{w}x{h} {mode:?}"
            );
            assert_eq!(
                (close.rect[2], close.rect[3], close.radius),
                (20.0, 20.0, 10.0),
                "{w}x{h} {mode:?}"
            );
            assert!(
                token.rect[2] <= token_cap + 0.5,
                "{w}x{h} {mode:?}: token={:?} cap={token_cap}",
                token.rect
            );
            assert!(
                token.rect[0] >= input[0] - 0.5
                    && token.rect[0] + token.rect[2] <= input[0] + input[2] + 0.5,
                "{w}x{h} {mode:?}: token outside input token={:?} input={input:?}",
                token.rect
            );
            assert_eq!(input, input_before, "{w}x{h} {mode:?}: input moved");
            assert_eq!(
                element(&rt, "ask-options").rect,
                options_before,
                "{w}x{h} {mode:?}: options moved"
            );
            assert_eq!(
                element(&rt, "ask-send").rect,
                send_before,
                "{w}x{h} {mode:?}: send moved"
            );
            let (label, _) = ask_field_a11y(&rt);
            assert_eq!(
                label.as_deref(),
                Some("Ask anything"),
                "{w}x{h} {mode:?}: input scope label"
            );

            focus_question(&mut rt);
            press(&mut rt, Key::Text("@".into()));
            let menu = element(&rt, "ask-at-menu");
            assert_eq!(menu.rect[2], 280.0, "{w}x{h} {mode:?}");
            assert!(
                menu.rect[0] >= 0.0
                    && menu.rect[1] >= 0.0
                    && menu.rect[0] + menu.rect[2] <= w + 0.5
                    && menu.rect[1] + menu.rect[3] <= h + 0.5,
                "{w}x{h} {mode:?}: @ menu out of bounds {:?}",
                menu.rect
            );
            assert_eq!(
                at_option_labels(&rt),
                vec!["This meeting", "All notes"],
                "{w}x{h} {mode:?}"
            );
            press(&mut rt, Key::Escape);
        }
    }
}

fn seed_scope_catalog(state: &mut State) {
    use meetings_domain::{PERSONAL_WORKSPACE_ID, entity::Register};
    use sidenote::core::{
        areas::{Project, Status},
        graph::{PersonCore, PersonName, TeamCore},
    };
    use std::sync::Arc;

    for (id, name) in [
        ("proj-atlas-111111", "Atlas"),
        ("proj-atlas-222222", "Atlas"),
    ] {
        let project = Project {
            schema_version: 1,
            id: id.into(),
            name: name.into(),
            area_id: None,
            status: Status::Active,
            converted_to: None,
            extra: Default::default(),
        };
        state.tasks.projects.other.insert(
            format!("area-project:{id}"),
            serde_json::to_value(&project).unwrap(),
        );
        state.areas.catalog.projects.insert(id.into(), project);
    }
    let graph = Arc::make_mut(&mut state.graph);
    graph.people.insert(
        "person-priya-1".into(),
        Register::new(
            PERSONAL_WORKSPACE_ID,
            PersonCore {
                is_self: false,
                hidden: false,
                updated_at: "2026-12-22T00:00:00Z".into(),
            },
        ),
    );
    graph.person_names.insert(
        "person-priya-1".into(),
        Register::new(
            PERSONAL_WORKSPACE_ID,
            PersonName {
                display_name: "Priya Nair".into(),
                locked: true,
                updated_at: "2026-12-22T00:00:00Z".into(),
            },
        ),
    );
    graph.people.insert(
        "person-hidden-1".into(),
        Register::new(
            PERSONAL_WORKSPACE_ID,
            PersonCore {
                is_self: false,
                hidden: true,
                updated_at: "2026-12-22T00:00:00Z".into(),
            },
        ),
    );
    graph.teams.insert(
        "team-ops-1".into(),
        Register::new(
            PERSONAL_WORKSPACE_ID,
            TeamCore {
                name: "Operations".into(),
                slug: "operations".into(),
                color_token: None,
                archived: false,
                updated_at: "2026-12-22T00:00:00Z".into(),
            },
        ),
    );
    graph.teams.insert(
        "team-old-1".into(),
        Register::new(
            PERSONAL_WORKSPACE_ID,
            TeamCore {
                name: "Legacy".into(),
                slug: "legacy".into(),
                color_token: None,
                archived: true,
                updated_at: "2026-12-22T00:00:00Z".into(),
            },
        ),
    );
}

#[test]
fn at_menu_lists_projects_people_teams_with_kinds_and_disambiguates_same_names() {
    use sidenote::core::ask_scope::AskScope;

    let mut rt = home((1280.0, 900.0));
    rt.update(|s, _| seed_scope_catalog(s));
    settle(&mut rt);
    focus_question(&mut rt);

    press(&mut rt, Key::Text("@".into()));
    let labels = at_option_labels(&rt);
    assert_eq!(
        labels,
        vec![
            "Atlas \u{b7} 111111, Project",
            "Atlas \u{b7} 222222, Project",
            "Priya Nair, Person",
            "Operations, Team",
            "All notes",
        ]
    );

    press(&mut rt, Key::Down);
    press(&mut rt, Key::Enter);
    assert_eq!(
        rt.state.ask_settings.scoped,
        Some(AskScope::Project("proj-atlas-222222".into()))
    );
    assert_eq!(
        rt.state.ask_key(),
        format!(
            "scope-{}",
            AskScope::Project("proj-atlas-222222".into()).hash()
        )
    );
    assert_eq!(
        element(&rt, "ask-scope-token").label.as_deref(),
        Some("Ask scope: Atlas \u{b7} 222222")
    );

    click(&mut rt, "ask-options");
    assert!(element(&rt, "ask-options-scoped").item_selected);
    press(&mut rt, Key::Escape);
    focus_question(&mut rt);

    press(&mut rt, Key::Text("@Priya".into()));
    click(&mut rt, "ask-at-0");
    assert_eq!(
        rt.state.ask_settings.scoped,
        Some(AskScope::Person("person-priya-1".into()))
    );

    press(&mut rt, Key::Text("@Ops".into()));
    assert!(rt.find("ask-at-empty").is_some());
    for _ in 0.."Ops".len() {
        press(&mut rt, Key::Backspace);
    }
    press(&mut rt, Key::Text("Team".into()));
    assert_eq!(at_option_labels(&rt), vec!["Operations, Team"]);
    click(&mut rt, "ask-at-0");
    assert_eq!(
        rt.state.ask_settings.scoped,
        Some(AskScope::Team("team-ops-1".into()))
    );
}

#[test]
fn at_selection_scrolls_with_arrows_and_filter() {
    let mut rt = home((900.0, 240.0));
    rt.update(|s, _| {
        seed_scope_catalog(s);
        let teams = &mut std::sync::Arc::make_mut(&mut s.graph).teams;
        let team = teams["team-ops-1"].clone();
        for i in 2..10 {
            teams.insert(format!("team-ops-{i}"), team.clone());
        }
    });
    settle(&mut rt);
    focus_question(&mut rt);
    press(&mut rt, Key::Text("@".into()));
    let last = super::at_matches(&rt.state).len() - 1;
    let visible = |rt: &Runtime<State>, key: &str| {
        let area = element(rt, "ask-at-scroll-area").rect;
        let row = element(rt, key);
        assert!(row.item_selected);
        assert!(row.rect[1] >= area[1] - 0.5);
        assert!(row.rect[1] + row.rect[3] <= area[1] + area[3] + 0.5);
    };
    let initial = element(&rt, "ask-at-0").rect[1];
    for _ in 0..last {
        press(&mut rt, Key::Down);
    }
    visible(&rt, &format!("ask-at-{last}"));
    assert!(element(&rt, "ask-at-0").rect[1] < initial - 1.0);
    for _ in 0..last {
        press(&mut rt, Key::Up);
    }
    visible(&rt, "ask-at-0");
    for _ in 0..last {
        press(&mut rt, Key::Down);
    }
    press(&mut rt, Key::Text("a".into()));
    visible(&rt, "ask-at-0");
}

#[test]
fn citation_in_a_running_scoped_answer_opens_its_meeting() {
    if isolated_process::run(
        "SIDENOTE_ASK_SCOPED_CITATION_TEST",
        "ui::ask::dock_tests::citation_in_a_running_scoped_answer_opens_its_meeting",
        |_| {},
    ) {
        return;
    }
    use meetings_domain::chat::{ChatRole, MessageStatus};
    use sidenote::core::ask_scope::AskScope;
    use sidenote::core::chat_store::{AppendOptions, ChatScope, ChatStore, MessageProvenance};

    const CITED: &str = "1800000000013-1";
    write_at_scope_meeting(CITED);
    let mut rt = home((1280.0, 900.0));
    let project = "proj-atlas-111111";
    let scope = AskScope::Project(project.into());
    let store = ChatStore::new_deferred_index(rt.state.store.root.clone());
    let thread_id = store
        .create_thread(ChatScope::Project(project.into()), None, false)
        .unwrap()
        .id;
    store
        .append_message(
            &thread_id,
            ChatRole::User,
            "What was agreed?".into(),
            MessageStatus::Complete,
            MessageProvenance::default(),
            Vec::new(),
            AppendOptions::default(),
        )
        .unwrap();
    let (_running, rx) = std::sync::mpsc::channel();
    rt.update(|s, _| {
        seed_scope_catalog(s);
        s.ask_settings
            .scoped_threads
            .insert(format!("scope-{}", scope.hash()), thread_id.clone());
        s.set_ask_target(scope);
        s.finish_meeting_switch();
        s.chats.running = Some(crate::ui::chats::ChatRun {
            thread_id,
            generation: 7,
            reply_msg_id: "running-reply".into(),
            visibility: *sidenote::core::meeting_delete::read_visibility(),
            cancel: sidenote::core::ask::Cancel::new(),
            rx,
            text: format!("The budget was agreed [[{CITED}]]"),
            runner: "Codex".into(),
            requested_model: None,
            endpoint_local: None,
            reported_model: None,
            effort: None,
            handoff_from_msg_id: None,
            context_meeting_ids: Vec::new(),
            context_capped: false,
            started: std::time::Instant::now(),
        });
    });
    settle(&mut rt);
    let answer = rt.state.msg_key(1);
    assert!(rt.find(&answer).is_some());

    click(&mut rt, &format!("cite:{CITED}"));
    assert_eq!(rt.state.selected.as_deref(), Some(CITED));
    assert_eq!(rt.state.back.as_deref(), Some(answer.as_str()));
    isolated_process::acknowledge_pass();
}

#[test]
fn scoped_ask_errors_fail_closed_and_keep_typed_question() {
    use sidenote::core::ask_scope::{AskScope, ScopeError};

    let mut rt = home((1280.0, 900.0));
    rt.update(|s, _| {
        seed_scope_catalog(s);
        s.set_ask_target(AskScope::Project("missing-project-id".into()));
        s.question = rune::TextEdit::new("What did we decide?");
        s.send("What did we decide?");
    });
    let missing_key = format!(
        "scope-{}",
        AskScope::Project("missing-project-id".into()).hash()
    );
    assert_eq!(
        rt.state.ask_errors.get(&missing_key).map(String::as_str),
        Some(ScopeError::Unresolved.to_string().as_str())
    );
    assert_eq!(rt.state.question.text, "What did we decide?");
    assert!(rt.state.saved.messages.is_empty());
    assert!(rt.state.chats.running.is_none());

    rt.update(|s, _| {
        s.set_ask_target(AskScope::Project("proj-atlas-111111".into()));
        s.question = rune::TextEdit::new("Any updates?");
        s.send("Any updates?");
    });
    let empty_key = format!(
        "scope-{}",
        AskScope::Project("proj-atlas-111111".into()).hash()
    );
    assert_eq!(
        rt.state.ask_errors.get(&empty_key).map(String::as_str),
        Some(ScopeError::EmptyMeetings.to_string().as_str())
    );
    assert_eq!(rt.state.question.text, "Any updates?");
    assert!(rt.state.saved.messages.is_empty());
    assert!(rt.state.chats.running.is_none());
}

#[test]
fn scoped_ask_stop_clear_poll_and_late_answer_isolation() {
    if isolated_process::run(
        "SIDENOTE_ASK_SCOPED_ISOLATION_TEST",
        "ui::ask::dock_tests::scoped_ask_stop_clear_poll_and_late_answer_isolation",
        |_| {},
    ) {
        return;
    }
    use meetings_domain::chat::{ChatRole, MessageStatus};
    use sidenote::core::ask_scope::AskScope;
    use sidenote::core::chat_store::{AppendOptions, ChatScope, ChatStore, MessageProvenance};

    let mut rt = home((1280.0, 900.0));
    let scope_one = AskScope::Project("proj-atlas-111111".into());
    let scope_two = AskScope::Project("proj-atlas-222222".into());
    let key_one = format!("scope-{}", scope_one.hash());
    let key_two = format!("scope-{}", scope_two.hash());
    assert_ne!(key_one, key_two);
    assert_ne!(key_one, sidenote::core::ALL_KEY);

    let (tid_one, tid_two) = {
        let store = ChatStore::new_deferred_index(rt.state.store.root.clone());
        let t1 = store
            .create_thread(ChatScope::Project("proj-atlas-111111".into()), None, false)
            .unwrap();
        store
            .append_message(
                &t1.id,
                ChatRole::User,
                "Question for project one".into(),
                MessageStatus::Complete,
                MessageProvenance::default(),
                Vec::new(),
                AppendOptions::default(),
            )
            .unwrap();
        let t2 = store
            .create_thread(ChatScope::Project("proj-atlas-222222".into()), None, false)
            .unwrap();
        store
            .append_message(
                &t2.id,
                ChatRole::User,
                "Question for project two".into(),
                MessageStatus::Complete,
                MessageProvenance::default(),
                Vec::new(),
                AppendOptions::default(),
            )
            .unwrap();
        rt.state
            .store
            .append_message(
                sidenote::core::ALL_KEY,
                sidenote::core::Message {
                    role: "user".into(),
                    text: "All notes question".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        (t1.id, t2.id)
    };

    rt.update(|s, _| {
        s.ask_settings
            .scoped_threads
            .insert(key_one.clone(), tid_one.clone());
        s.ask_settings
            .scoped_threads
            .insert(key_two.clone(), tid_two.clone());
        s.set_ask_target(scope_one.clone());
        s.finish_meeting_switch();
    });
    settle(&mut rt);
    assert_eq!(
        rt.state.saved.messages.last().map(|m| m.text.as_str()),
        Some("Question for project one")
    );

    let cancel = sidenote::core::ask::Cancel::new();
    let (tx, rx) = std::sync::mpsc::channel();
    tx.send(Ok("Late reply for project one".into())).unwrap();
    rt.update(|s, _| {
        s.chats.running = Some(crate::ui::chats::ChatRun {
            thread_id: tid_one.clone(),
            generation: 7,
            reply_msg_id: "late-reply-1".into(),
            visibility: *sidenote::core::meeting_delete::read_visibility(),
            cancel: cancel.clone(),
            rx,
            text: String::new(),
            runner: "Codex".into(),
            requested_model: None,
            endpoint_local: None,
            reported_model: None,
            effort: None,
            handoff_from_msg_id: None,
            context_meeting_ids: Vec::new(),
            context_capped: false,
            started: std::time::Instant::now(),
        });
        s.stop_ask();
    });
    assert!(cancel.stopped());

    rt.update(|s, _| {
        s.set_ask_target(scope_two.clone());
        s.finish_meeting_switch();
        s.apply_chat_progress(tid_one.clone(), 7, sidenote::core::AskProgress::Finished);
    });
    settle(&mut rt);
    assert_eq!(
        rt.state.saved.messages.last().map(|m| m.text.as_str()),
        Some("Question for project two"),
        "a late reply for project one must not appear in project two"
    );

    rt.update(|s, _| {
        let store = ChatStore::new_deferred_index(s.store.root.clone());
        store.rename_thread(&tid_one, "Pinned Atlas chat").unwrap();
        store.set_pinned(&tid_one, true).unwrap();
        s.set_ask_target(scope_one.clone());
        s.clear_thread();
    });
    assert!(rt.state.saved.messages.is_empty());
    assert!(!rt.state.ask_settings.scoped_threads.contains_key(&key_one));
    let store = ChatStore::new_deferred_index(rt.state.store.root.clone());
    let kept = store.load_thread(&tid_one).unwrap().unwrap();
    assert_eq!(kept.meta.title, "Pinned Atlas chat");
    assert!(kept.meta.pinned);
    assert_eq!(kept.messages.len(), 1);
    assert!(store.load_thread(&tid_two).unwrap().is_some());
    assert_eq!(
        rt.state
            .store
            .load(sidenote::core::ALL_KEY)
            .unwrap()
            .messages
            .last()
            .map(|m| m.text.as_str()),
        Some("All notes question")
    );
    isolated_process::acknowledge_pass();
}

#[test]
fn recording_ask_placeholder_fits_beside_the_capsule() {
    use crate::ui::{SCENE_LINES, SCENE_NOTES, live::LiveTab, scene_live};

    let _scoped = crate::test_paths::scoped();
    for width in [360.0, 390.0, 480.0] {
        let mut state = State::new();
        scene_live(&mut state, SCENE_NOTES, SCENE_LINES);
        state.live.as_mut().unwrap().tab = LiveTab::Transcript;
        state.ask_settings.recording = true;
        assert!(state.ask_current_live());
        let mut rt = Runtime::with_text(
            state,
            view,
            (width, 900.0),
            Env::default(),
            rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        settle(&mut rt);
        let capsule = element(&rt, "recording-logo-pill").rect;
        let input = element(&rt, "ask-input").rect;
        assert!(capsule[0] + capsule[2] <= input[0] + 0.5);
        let (label, placeholder) = ask_field_a11y(&rt);
        assert_eq!(label.as_deref(), Some("Ask about this meeting"));
        let placeholder = placeholder.unwrap();
        if width == 480.0 {
            assert_eq!(placeholder, "\u{2009}Ask about this meeting");
        }
        let style = super::roles::control_style(rune::TextStyle::new(13.5, 400.0).lh(20.0));
        let lines = rune::text::measure_line_metrics(&placeholder, style, Some(input[2]));
        assert_eq!(lines.len(), 1, "{width}: {placeholder:?} in {input:?}");
    }
}

#[test]
fn project_ask_keeps_a_readable_token_and_fitting_placeholder() {
    let _scoped = crate::test_paths::scoped();
    let name = "Continental Maritime Logistics Platform Redesign 2026";
    for width in [360.0, 1280.0] {
        let mut state = State::new();
        state.config.features.projects = true;
        scene_agents(&mut state, ALL_AGENTS);
        seed_scope_catalog(&mut state);
        let id = "proj-atlas-111111";
        state.areas.catalog.projects.get_mut(id).unwrap().name = name.into();
        state.open_project_detail(Some(id.into()));
        let mut rt = Runtime::with_text(
            state,
            view,
            (width, 900.0),
            Env::default(),
            rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        settle(&mut rt);
        let token = element(&rt, "ask-scope-token");
        assert_eq!(
            token.label.as_deref(),
            Some(format!("Ask scope: {name}").as_str())
        );
        let text = format!("@{name}");
        let prefix = format!("{}/", token.path);
        let title = rt
            .elements()
            .into_iter()
            .find(|e| {
                !e.exiting
                    && e.path.starts_with(&prefix)
                    && e.text.as_deref() == Some(text.as_str())
            })
            .unwrap();
        assert!(title.rect[2] >= 110.0, "{width}: {:?}", title.rect);
        assert!(token.rect[0] >= 0.0 && token.rect[0] + token.rect[2] <= width);
        let expected = if width == 360.0 {
            "Ask about this project".to_owned()
        } else {
            format!("Ask about {name}")
        };
        let (label, placeholder) = ask_field_a11y(&rt);
        assert_eq!(label.as_deref(), Some(expected.as_str()));
        assert_eq!(placeholder, Some(format!("\u{2009}{expected}")));
    }
}

#[test]
fn scoped_ask_defers_to_open_company_and_restores_on_close() {
    use sidenote::core::ask_scope::AskScope;

    let mut rt = home((1280.0, 900.0));
    rt.update(|s, _| {
        seed_scope_catalog(s);
        s.set_ask_target(AskScope::Project("proj-atlas-111111".into()));
    });
    settle(&mut rt);
    let project_key = format!(
        "scope-{}",
        AskScope::Project("proj-atlas-111111".into()).hash()
    );
    assert_eq!(rt.state.ask_key(), project_key);
    assert!(rt.find("ask-scope-token").is_some());

    rt.update(|s, _| {
        seed_company_page(s, &[("org-lumen", "Lumen")], "org-lumen");
    });
    settle(&mut rt);
    assert_eq!(
        rt.state.ask_key(),
        sidenote::core::company_ask_key("org-lumen")
    );
    assert!(rt.state.active_scoped_ask().is_none());
    assert!(rt.find("ask-scope-token").is_none());
    assert_eq!(super::scope_text(&rt.state), "This company");
    let (label, _) = ask_field_a11y(&rt);
    assert_eq!(label.as_deref(), Some("Ask about Lumen"));

    rt.update(|s, _| {
        s.companies.open = false;
    });
    settle(&mut rt);
    assert_eq!(rt.state.ask_key(), project_key);
    assert!(rt.find("ask-scope-token").is_some());
}

#[test]
fn scoped_ask_reports_busy_chat_and_keeps_question() {
    use sidenote::core::ask_scope::AskScope;

    let mut rt = home((1280.0, 900.0));
    let (_tx, rx) = std::sync::mpsc::channel();
    let scope = AskScope::Project("proj-atlas-111111".into());
    let key = format!("scope-{}", scope.hash());
    rt.update(|s, _| {
        seed_scope_catalog(s);
        s.set_ask_target(scope.clone());
        s.chats.running = Some(crate::ui::chats::ChatRun {
            thread_id: "other-chat".into(),
            generation: 1,
            reply_msg_id: "other-reply".into(),
            visibility: *sidenote::core::meeting_delete::read_visibility(),
            cancel: sidenote::core::ask::Cancel::new(),
            rx,
            text: String::new(),
            runner: "Codex".into(),
            requested_model: None,
            endpoint_local: None,
            reported_model: None,
            effort: None,
            handoff_from_msg_id: None,
            context_meeting_ids: Vec::new(),
            context_capped: false,
            started: std::time::Instant::now(),
        });
        s.question = rune::TextEdit::new("Follow up");
        s.send("Follow up");
    });
    assert_eq!(rt.state.question.text, "Follow up");
    assert_eq!(
        rt.state.ask_errors.get(&key).map(String::as_str),
        Some(
            "Another answer is still being written. Wait for it to finish or stop it, then try again."
        )
    );
}

#[test]
fn scoped_ask_reuses_retained_question_and_preserves_other_chat_draft() {
    if isolated_process::run(
        "SIDENOTE_ASK_SCOPED_RETAINED_TEST",
        "ui::ask::dock_tests::scoped_ask_reuses_retained_question_and_preserves_other_chat_draft",
        |_| {},
    ) {
        return;
    }
    use meetings_domain::chat::{ChatRole, MessageStatus};
    use sidenote::core::{
        areas::{Project, Status},
        ask_scope::AskScope,
        chat_store::{AppendOptions, ChatScope, ChatStore, ChatThreadFull, MessageProvenance},
    };

    write_at_scope_meeting("1800000000099-1");
    let mut rt = home((1280.0, 900.0));
    let scope = AskScope::Project("proj-atlas-111111".into());
    let key = format!("scope-{}", scope.hash());
    let store = ChatStore::new_deferred_index(rt.state.store.root.clone());
    let other = store
        .create_thread(ChatScope::AllMeetings, None, false)
        .unwrap();
    let target = store
        .create_thread(ChatScope::Project("proj-atlas-111111".into()), None, false)
        .unwrap();
    let retained = store
        .append_message(
            &target.id,
            ChatRole::User,
            "Original question".into(),
            MessageStatus::Complete,
            MessageProvenance::default(),
            Vec::new(),
            AppendOptions::default(),
        )
        .unwrap();

    rt.update(|s, _| {
        seed_scope_catalog(s);
        let (meetings, _) = sidenote::core::scan();
        s.meetings = meetings;
        s.tasks.projects.other.insert(
            "area-project:proj-atlas-111111".into(),
            serde_json::to_value(Project {
                schema_version: 1,
                id: "proj-atlas-111111".into(),
                name: "Atlas".into(),
                area_id: None,
                status: Status::Active,
                converted_to: None,
                extra: Default::default(),
            })
            .unwrap(),
        );
        s.tasks
            .projects
            .meeting_projects
            .insert("1800000000099-1".into(), "Atlas".into());
        s.chats.active = Some(ChatThreadFull {
            meta: other.clone(),
            messages: Vec::new(),
        });
        s.chats.composer = rune::TextEdit::new("Draft for other chat");
        s.ask_settings
            .scoped_threads
            .insert(key.clone(), target.id.clone());
        s.set_ask_target(scope.clone());
        let mut local = sidenote::core::provider::Settings::local();
        local.enabled = true;
        local.base_url = "http://127.0.0.1:1/v1".into();
        s.ask_settings.connection.settings = local;
        s.send_question("Original question", Some(&retained.msg_id));
        s.stop_ask();
    });

    let reloaded = store.load_thread(&target.id).unwrap().unwrap();
    assert_eq!(reloaded.messages.len(), 1);
    assert_eq!(reloaded.messages[0].msg_id, retained.msg_id);
    assert!(
        reloaded.meta.local_locked,
        "a retried question answered locally keeps the chat local"
    );
    assert_eq!(
        rt.state.chats.drafts.get(&other.id).map(String::as_str),
        Some("Draft for other chat")
    );
    assert_ne!(rt.state.chats.composer.text, "Draft for other chat");
    isolated_process::acknowledge_pass();
}

#[test]
fn deleted_scoped_target_shows_placeholder_and_refuses_send() {
    use sidenote::core::ask_scope::{AskScope, ScopeError};

    let mut rt = home((1280.0, 900.0));
    rt.update(|s, _| seed_scope_catalog(s));
    for (scope, want, err) in [
        (
            AskScope::Project("proj-gone-123".into()),
            "Deleted project",
            ScopeError::Unresolved,
        ),
        (
            AskScope::Person("person-hidden-1".into()),
            "Deleted person",
            ScopeError::Deleted,
        ),
        (
            AskScope::Team("team-old-1".into()),
            "Deleted team",
            ScopeError::Deleted,
        ),
    ] {
        assert_eq!(super::scoped_display_name(&rt.state, &scope), want);
        let key = format!("scope-{}", scope.hash());
        rt.update(|s, _| {
            s.set_ask_target(scope);
            s.question = rune::TextEdit::new("Anything new?");
            s.send("Anything new?");
        });
        assert_eq!(
            rt.state.ask_errors.get(&key).map(String::as_str),
            Some(err.to_string().as_str())
        );
        assert_eq!(rt.state.question.text, "Anything new?");
        assert!(rt.state.chats.running.is_none());
    }
}

#[test]
fn something_else_escape_keeps_unrelated_at_token() {
    let mut rt = home((360.0, 844.0));
    focus_question(&mut rt);
    press(&mut rt, Key::Text("@bay draft".into()));
    click(&mut rt, "ask-options");
    click(&mut rt, "ask-options-something-else");
    assert_eq!(rt.state.question.text, "@ @bay draft");
    rt.update(|s, _| s.question.set_selection(6, 6));
    settle(&mut rt);
    assert!(rt.find("ask-at-menu").is_some());
    press(&mut rt, Key::Escape);
    assert_eq!(rt.state.question.text, "@ @bay draft");
}

#[test]
fn something_else_search_preserves_draft_and_focus() {
    for keyboard in [false, true] {
        let mut rt = home((360.0, 844.0));
        focus_question(&mut rt);
        press(&mut rt, Key::Text("Keep this draft".into()));
        click(&mut rt, "ask-options");
        let key = "ask-options-something-else";
        assert_eq!(element(&rt, key).rect[3], 32.0);
        if keyboard {
            rt.update(|_, tx| tx.focus("ask-options-something-else", true));
            settle(&mut rt);
            press(&mut rt, Key::Enter);
        } else {
            click(&mut rt, key);
        }
        assert!(rt.find("ask-options-menu").is_none());
        assert!(rt.find("ask-at-menu").is_some());
        assert!(rt.state.question.focused);
        press(&mut rt, Key::Text("notes".into()));
        press(&mut rt, Key::Escape);
        assert!(rt.find("ask-at-menu").is_none());
        assert!(rt.state.question.focused);
        assert_eq!(rt.state.question.text, "Keep this draft");
    }
}

#[test]
fn ask_popovers_keep_the_dock_and_highlight_the_current_choice() {
    for mode in [ThemeMode::Light, ThemeMode::Dark] {
        let mut rt = home((1280.0, 900.0));
        rt.update(|s, _| s.theme_mode = mode);
        settle(&mut rt);
        let p = theme::palette(mode.is_dark(rt.env().system_dark));
        let dock = element(&rt, "ask-pill").rect;
        assert_eq!(element(&rt, "ask-options-provider").rect[2], 16.0);
        click(&mut rt, "ask-options");
        assert_eq!(element(&rt, "ask-options").fill, p.sel);
        assert_eq!(element(&rt, "ask-pill").rect, dock);
        press(&mut rt, Key::Escape);
        focus_question(&mut rt);
        press(&mut rt, Key::Text("/".into()));
        for (index, (name, icon)) in [
            ("Follow-up email", &super::icons::ANNOTATIONS),
            ("My tasks", &super::icons::LIST_TODO),
            ("What did we decide?", &super::icons::MESSAGE_SQUARE),
            ("Prep my next meeting", &super::icons::CALENDAR_CHECK),
            ("Prompt library", &super::icons::PROMPTS),
        ]
        .into_iter()
        .enumerate()
        {
            let key = if index == 4 {
                "ask-slash-library".to_owned()
            } else {
                format!("ask-slash-{index}")
            };
            let item = element(&rt, &key);
            assert_eq!(item.label.as_deref(), Some(name));
            assert_eq!(item.rect[3], 32.0);
            assert_eq!(super::slash_icon(name).name, icon.name);
        }
        assert!(rt.find("ask-slash-4").is_none());
        assert_eq!(element(&rt, "ask-slash-0").fill, p.sel);
        assert_eq!(element(&rt, "ask-pill").rect, dock);
        press(&mut rt, Key::Escape);
        press(&mut rt, Key::Backspace);
        press(&mut rt, Key::Text("@".into()));
        assert_eq!(element(&rt, "ask-at-0").fill, p.sel);
        assert_eq!(element(&rt, "ask-at-0").rect[3], 32.0);
        assert_eq!(element(&rt, "ask-pill").rect, dock);
    }
}

#[test]
fn home_project_chip_leaves_room_for_the_hint_and_clears_without_blur() {
    let _scoped = crate::test_paths::scoped();
    let long = "Continental Maritime Logistics Platform Redesign 2026";
    for width in [360.0, 480.0, 1280.0] {
        for name in [long, "Pine"] {
            let mut state = State::new();
            state.go_home();
            state.config.features.projects = true;
            scene_agents(&mut state, ALL_AGENTS);
            seed_scope_catalog(&mut state);
            state
                .areas
                .catalog
                .projects
                .get_mut("proj-atlas-111111")
                .unwrap()
                .name = name.into();
            let mut rt = Runtime::with_text(
                state,
                view,
                (width, 720.0),
                Env::default(),
                rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
            );
            settle(&mut rt);
            focus_question(&mut rt);
            let height = element(&rt, "ask-pill").rect[3];
            for clear_button in [true, false] {
                let query = if name == long {
                    "@Continental"
                } else {
                    "@Pine"
                };
                press(&mut rt, Key::Text(query.into()));
                press(&mut rt, Key::Enter);
                let token = element(&rt, "ask-scope-token");
                assert_eq!(
                    token.label.as_deref(),
                    Some(format!("Ask scope: {name}").as_str())
                );
                let input = element(&rt, "ask-input").rect;
                let chip = token.rect;
                let above = chip[1] + chip[3] <= input[1];
                if name == long && width <= 480.0 {
                    assert!(above);
                }
                if name == "Pine" && width >= 480.0 {
                    assert!(!above);
                }
                let start = if above {
                    input[0]
                } else {
                    chip[0] + chip[2] + 6.0
                };
                let room = input[0] + input[2] - start;
                let hint = ask_field_a11y(&rt).1.unwrap();
                let style = super::roles::control_style(rune::TextStyle::new(13.5, 400.0).lh(20.0));
                assert_eq!(
                    rune::text::measure_line_metrics(&hint, style, Some(room)).len(),
                    1,
                    "{width}: {hint:?} in {room}"
                );
                if clear_button {
                    click(&mut rt, "ask-scope-token-clear");
                } else {
                    press(&mut rt, Key::Backspace);
                }
                assert!(rt.find("ask-scope-token").is_none());
                assert_eq!(element(&rt, "ask-pill").rect[3], height);
                assert!(rt.state.question.focused);
            }
        }
    }
}
