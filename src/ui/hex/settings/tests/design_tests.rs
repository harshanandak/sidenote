//! Settings against the approved design: the colour picker, tabs, switches, menus and links.
use super::settle_appearance as settle;
use super::*;
use crate::ui::theme::ColourToken;

fn shown(rt: &rune::Runtime<State>, key: &str) -> Option<rune::ElementInfo> {
    rt.elements()
        .into_iter()
        .find(|item| !item.exiting && item.key.as_deref() == Some(key))
}

fn says(rt: &rune::Runtime<State>, text: &str) -> bool {
    rt.elements()
        .iter()
        .any(|item| !item.exiting && item.text.as_deref() == Some(text))
}

fn press(rt: &mut rune::Runtime<State>, key: Key) {
    rt.key(KeyEvent {
        key,
        mods: rune::Mods::default(),
    });
    settle(rt);
}

fn open_page(page: Page, tab: usize, size: (f32, f32)) -> rune::Runtime<State> {
    crate::test_paths::isolate();
    let mut state = State::new();
    state.open_hex();
    navigate(&mut state, page, tab);
    settings_runtime(state, size)
}

/// Runs the app's own poll, which is what scrolls a page after it opens.
fn with_poll(mut rt: rune::Runtime<State>) -> rune::Runtime<State> {
    rt.poll = Some(crate::ui::poll);
    settle_scroll(&mut rt);
    rt
}

fn settle_scroll(rt: &mut rune::Runtime<State>) {
    for _ in 0..3 {
        settle(rt);
    }
}

#[test]
fn the_colour_picker_opens_inside_the_window_and_escape_closes_it() {
    for size in [
        (1280.0, 900.0),
        (1000.0, 700.0),
        (390.0, 844.0),
        (360.0, 480.0),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut rt = appearance_runtime(dir.path(), size);
        rt.set_system_dark(false);
        rt.on_key = Some(crate::ui::on_key);
        tap_appearance(&mut rt, "settings-tab-1");
        let last = ColourToken::ALL.len() - 1;
        let step = if size.0 >= DRAWER_AT { 1 } else { last };
        for token in ColourToken::ALL.into_iter().step_by(step) {
            let row_key = format!("colour-row-{}", token.id());
            rt.update(|_, tx| tx.focus(row_key.clone(), true));
            settle(&mut rt);
            press(&mut rt, Key::Enter);
            let picker = shown(&rt, "colour-picker")
                .unwrap_or_else(|| panic!("{row_key} opened no picker at {size:?}"))
                .rect;
            let [x, y, w, h] = picker;
            assert!(
                x >= 0.0 && y >= 0.0 && x + w <= size.0 && y + h <= size.1,
                "{row_key} picker is off screen at {size:?}: {picker:?}"
            );
            if size.0 >= DRAWER_AT {
                let row = shown(&rt, &row_key).unwrap().rect;
                assert!(
                    x >= row[0] + row[2] || x + w <= row[0],
                    "{row_key} picker covers its row at {size:?}: {picker:?} {row:?}"
                );
            }
            press(&mut rt, Key::Escape);
            assert!(shown(&rt, "colour-picker").is_none(), "{row_key} {size:?}");
            assert_eq!(active(&rt.state), (Page::Appearance, 1));
            assert_theme_focus(&rt, &row_key);
        }
    }
}

#[test]
fn a_press_outside_the_picker_closes_it_on_a_narrow_window() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = appearance_runtime(dir.path(), (390.0, 844.0));
    tap_appearance(&mut rt, "settings-tab-1");
    rt.update(|_, tx| tx.focus("colour-row-accent", true));
    settle(&mut rt);
    press(&mut rt, Key::Enter);
    assert!(shown(&rt, "colour-picker").is_some());
    rt.pointer_move(20.0, 300.0);
    rt.pointer_down(20.0, 300.0);
    rt.pointer_up(20.0, 300.0);
    settle(&mut rt);
    assert!(shown(&rt, "colour-picker").is_none());
    assert_theme_focus(&rt, "colour-row-accent");
}

#[test]
fn a_full_colour_picker_scrolls_inside_a_small_window_and_holds_the_focus() {
    let size = (360.0, 480.0);
    let dir = tempfile::tempdir().unwrap();
    let mut rt = appearance_runtime(dir.path(), size);
    rt.set_system_dark(false);
    tap_appearance(&mut rt, "settings-tab-1");
    rt.update(|s, tx| {
        s.text_size_tenths = 175;
        tx.focus("colour-row-text_ink", true);
    });
    settle(&mut rt);
    press(&mut rt, Key::Enter);
    assert!(
        rt.elements()
            .iter()
            .any(|item| item.focused && item.path.contains("colour-picker/")),
        "the keyboard is still on the page behind the picker"
    );

    rt.update(|s, _| {
        let dark = s.hex.shell.appearance.editing_dark.unwrap();
        let page = appearance::current_token_rgb(s, dark, ColourToken::Bg);
        assert!(appearance::set_token_colour(
            s,
            dark,
            ColourToken::Ink,
            page
        ));
        s.hex.shell.appearance.token_error = true;
    });
    settle(&mut rt);
    let [x, y, w, h] = shown(&rt, "colour-picker").unwrap().rect;
    assert!(
        x >= 0.0 && y >= 0.0 && x + w <= size.0 && y + h <= size.1,
        "the picker leaves the window: {:?}",
        [x, y, w, h]
    );
    for key in ["colour-picker-error", "colour-picker-contrast-warning"] {
        assert!(shown(&rt, key).is_some(), "missing {key}");
    }
    for key in ["colour-picker-suggest", "colour-picker-reset"] {
        rt.update(|_, tx| tx.scroll_into_view(key));
        settle(&mut rt);
        let item = shown(&rt, key).unwrap();
        assert!(
            item.visible[3] >= item.rect[3] - 1.0,
            "{key} is cut off: {:?} shows {:?}",
            item.rect,
            item.visible
        );
    }

    rt.update(|_, tx| tx.focus("colour-picker-input", true));
    settle(&mut rt);
    press(&mut rt, Key::Escape);
    assert!(shown(&rt, "colour-picker").is_none());
    assert_theme_focus(&rt, "colour-row-text_ink");
    rt.update(|s, _| s.text_size_tenths = sidenote::core::DEFAULT_TEXT_SIZE_TENTHS);
    settle(&mut rt);
}

#[test]
fn settings_tabs_share_one_track_that_fits_every_window() {
    for (page, tabs) in [(Page::Hex, 4), (Page::Appearance, 3)] {
        for width in [1280.0, 390.0, 360.0] {
            let rt = open_page(page, 0, (width, 844.0));
            let track = shown(&rt, "settings-tabs").unwrap();
            assert_eq!(track.role, "tablist");
            assert!(
                track.rect[0] >= 0.0 && track.rect[0] + track.rect[2] <= width,
                "{} tabs overflow {width}: {:?}",
                page.name(),
                track.rect
            );
            for tab in 0..tabs {
                let item = shown(&rt, &format!("settings-tab-{tab}")).unwrap();
                assert_eq!(item.role, "tab");
                assert_eq!(item.item_selected, tab == 0);
                assert!(
                    item.rect[0] >= track.rect[0]
                        && item.rect[0] + item.rect[2] <= track.rect[0] + track.rect[2] + 0.5,
                    "{} tab {tab} leaves its track at {width}",
                    page.name()
                );
            }
        }
    }
}

#[test]
fn every_recorder_tab_is_reachable_with_large_text_in_a_small_window() {
    let mut rt = with_poll(open_page(Page::Hex, 0, (360.0, 844.0)));
    rt.update(|s, _| s.text_size_tenths = 175);
    settle(&mut rt);
    for tab in [1, 2, 3, 0] {
        let key = format!("settings-tab-{tab}");
        rt.update(|s, _| navigate(s, Page::Hex, tab));
        settle_scroll(&mut rt);
        let item = shown(&rt, &key).unwrap();
        assert!(
            item.visible[2] >= item.rect[2] - 1.0
                && item.rect[0] >= 0.0
                && item.rect[0] + item.rect[2] <= 360.0,
            "{key} is cut off: {:?} shows {:?}",
            item.rect,
            item.visible
        );
        tap_key(&mut rt, &key);
        settle(&mut rt);
        assert_eq!(active(&rt.state), (Page::Hex, tab));
    }
    rt.update(|s, _| s.text_size_tenths = sidenote::core::DEFAULT_TEXT_SIZE_TENTHS);
    settle(&mut rt);
}

#[test]
fn a_short_menu_is_only_as_wide_as_its_answer() {
    let mut rt = settings_runtime(work_tasks_state(None), (1280.0, 900.0));
    rt.update(|s, _| s.tasks.layout = TasksLayout::List);
    settle(&mut rt);
    let menu = shown(&rt, "work-tasks-layout-select-trigger").unwrap().rect;
    assert_eq!(menu[3], Size::CONTROL);
    assert!(menu[2] < 100.0, "\"List\" menu is {} wide", menu[2]);
}

#[test]
fn a_linked_settings_page_goes_back_to_the_link_and_then_leaves() {
    let mut rt = with_poll(open_page(Page::Hex, 0, (1280.0, 500.0)));
    let link = "engine-notes-writer-change";
    rt.update(|_, tx| {
        tx.focus(link, true);
        tx.scroll_to_y("hex-scroll", 40.0);
    });
    settle(&mut rt);
    let offset =
        |rt: &rune::Runtime<State>| rt.scroll_offset_f64("hex-scroll").map_or(0.0, |pos| pos.1);
    let before = offset(&rt);
    assert!(before > 0.0, "the page should have room to scroll");

    press(&mut rt, Key::Text(" ".into()));
    settle_scroll(&mut rt);
    assert_eq!(active(&rt.state), (Page::Helpers, 0));
    assert!(
        offset(&rt) < before,
        "the linked page did not open at its top"
    );

    tap_key(&mut rt, "settings-back");
    settle_scroll(&mut rt);
    assert_eq!(active(&rt.state), (Page::Hex, 0));
    assert!(
        (offset(&rt) - before).abs() <= 1.0,
        "came back to {} instead of {before}",
        offset(&rt)
    );

    tap_key(&mut rt, "settings-back");
    settle(&mut rt);
    assert!(!rt.state.on_hex());
}

#[test]
fn back_retraces_every_link_in_turn() {
    let mut rt = open_page(Page::Helpers, 1, (1280.0, 900.0));
    for (page, tab) in [(Page::Hex, 0), (Page::Helpers, 0)] {
        rt.update(|_, tx| follow_link(tx, page, tab));
        settle(&mut rt);
        assert_eq!(active(&rt.state), (page, tab));
    }
    for expected in [(Page::Hex, 0), (Page::Helpers, 1)] {
        tap_key(&mut rt, "settings-back");
        settle(&mut rt);
        assert_eq!(active(&rt.state), expected);
    }
    tap_key(&mut rt, "settings-back");
    settle(&mut rt);
    assert!(!rt.state.on_hex());
}

#[test]
fn ask_settings_keep_the_meeting_and_shared_questions_apart() {
    crate::test_paths::isolate();
    let mut state = State::new();
    state.go_home();
    state.question = rune::TextEdit::new("Shared question");
    state.select("synthetic", &mut rune::Tx::default());
    assert!(state.question.text.is_empty());
    state.question = rune::TextEdit::new("Meeting question");

    state.open_connection_settings();
    assert!(state.on_hex());
    assert_eq!(state.question.text, "Shared question");
    back(&mut state, &mut rune::Tx::default());
    assert_eq!(state.selected.as_deref(), Some("synthetic"));
    assert_eq!(state.question.text, "Meeting question");
    state.go_home();
    assert_eq!(state.question.text, "Shared question");
}

#[test]
fn choosing_a_page_in_the_list_forgets_the_link() {
    let mut rt = open_page(Page::Hex, 0, (1280.0, 900.0));
    rt.update(|_, tx| follow_link(tx, Page::Helpers, 0));
    settle(&mut rt);
    assert_eq!(active(&rt.state), (Page::Helpers, 0));
    tap_key(&mut rt, "settings-page-Meetings");
    tap_key(&mut rt, "settings-back");
    settle(&mut rt);
    assert!(!rt.state.on_hex());
}

fn page_with_links(page: Page, tab: usize) -> rune::Runtime<State> {
    crate::test_paths::isolate();
    let mut state = State::new();
    state.config.features.memory = false;
    state.config.features.daily_check = true;
    let mut settings = sidenote::core::notes::settings().unwrap();
    settings.engine = "off".into();
    state.ai_notes.settings = Some(settings);
    state.open_hex();
    navigate(&mut state, page, tab);
    settings_runtime(state, (1280.0, 2400.0))
}

#[test]
fn every_link_between_settings_pages_comes_back_to_its_page() {
    for (from, link, to) in [
        (
            (Page::Meetings, 0),
            "summary-template-edit",
            (Page::Prompts, 0),
        ),
        (
            (Page::Meetings, 0),
            "summary-privacy-link",
            (Page::Privacy, 0),
        ),
        (
            (Page::Meetings, 1),
            "daily-check-memory-link",
            (Page::General, 0),
        ),
        (
            (Page::Helpers, 0),
            "today-notes-privacy",
            (Page::Privacy, 0),
        ),
    ] {
        let mut rt = page_with_links(from.0, from.1);
        tap_key(&mut rt, link);
        settle(&mut rt);
        assert_eq!(active(&rt.state), to, "{link}");
        tap_key(&mut rt, "settings-back");
        settle(&mut rt);
        assert!(rt.state.on_hex(), "{link} left Settings on the first Back");
        assert_eq!(active(&rt.state), from, "{link}");
        tap_key(&mut rt, "settings-back");
        settle(&mut rt);
        assert!(!rt.state.on_hex(), "{link} stayed on the second Back");
    }
}

#[test]
fn a_sidebar_pick_or_opening_settings_again_forgets_the_link() {
    for step in ["sidebar", "reopened", "opened from the finder"] {
        let mut rt = page_with_links(Page::Meetings, 0);
        tap_key(&mut rt, "summary-template-edit");
        settle(&mut rt);
        assert_eq!(active(&rt.state), (Page::Prompts, 0));
        match step {
            "sidebar" => tap_key(&mut rt, "settings-page-Updates"),
            "reopened" => rt.update(|s, _| {
                s.go_home();
                s.open_hex();
            }),
            _ => rt.update(|s, _| s.open_hex()),
        }
        settle(&mut rt);
        assert!(rt.state.on_hex());
        tap_key(&mut rt, "settings-back");
        settle(&mut rt);
        assert!(!rt.state.on_hex(), "{step}");
    }
}

#[test]
fn a_hex_heading_shows_only_above_rows() {
    for (page, title) in [
        (Page::Privacy, "Hex · Retention and files"),
        (Page::Diagnostics, "Hex · Diagnostics"),
        (Page::Appearance, "Hex · Preferences"),
    ] {
        let mut rt = open_page(page, 0, (1280.0, 3000.0));
        rt.update(|s, _| s.hex.settings.clear());
        settle(&mut rt);
        assert!(!says(&rt, title), "{title} has nothing under it");
    }
}

#[test]
fn a_relay_error_shows_only_on_sync() {
    const ERROR: &str = "Could not save relay preview settings.";
    for page in [Page::Sync, Page::Appearance, Page::Hex] {
        let mut rt = open_page(page, 0, (1280.0, 900.0));
        rt.update(|s, _| s.hex.shell.relay_error = Some(ERROR.into()));
        settle(&mut rt);
        let expected = page == Page::Sync && page.visible(CHANNEL);
        assert_eq!(says(&rt, ERROR), expected, "{}", page.name());
    }
}

#[test]
fn a_failed_relay_switch_still_warns_when_returning_to_sync() {
    if !Page::Sync.visible(CHANNEL) {
        return;
    }
    const ERROR: &str = "Could not save relay preview settings.";
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("local")).unwrap();
    std::fs::write(root.path().join("local/relay"), b"blocked").unwrap();
    let mut rt = open_page(Page::Sync, 0, (1280.0, 3000.0));
    rt.update(|s, _| s.store.root = root.path().to_path_buf());
    settle(&mut rt);
    assert!(!says(&rt, ERROR));
    tap_appearance(&mut rt, "relay-preview-toggle");
    assert!(says(&rt, ERROR));

    rt.update(|s, _| navigate(s, Page::Appearance, 0));
    settle(&mut rt);
    assert_eq!(active(&rt.state), (Page::Appearance, 0));
    assert!(!says(&rt, ERROR));

    rt.update(|s, _| navigate(s, Page::Sync, 0));
    settle(&mut rt);
    assert_eq!(active(&rt.state), (Page::Sync, 0));
    assert!(says(&rt, ERROR));
}

#[test]
fn a_recorder_problem_names_what_failed() {
    crate::test_paths::isolate();
    let s = State::new();
    let recorder = super::super::super::recorder_state(&s);
    let line = recorder_problem(&s, recorder.guidance());
    assert!(line.starts_with(recorder.label()), "{line}");
    assert!(line.ends_with(recorder.guidance()), "{line}");
    assert_eq!(recorder_problem(&s, "Hex is slow."), "Hex is slow.");
}

#[test]
fn turning_on_summaries_lands_on_the_agent_list() {
    crate::test_paths::isolate();
    let mut state = State::new();
    state.open_ai_notes();
    let rt = with_poll(settings_runtime(state, (1280.0, 700.0)));
    assert_eq!(active(&rt.state), (Page::Helpers, 0));
    let list = shown(&rt, crate::ui::ai_notes::AGENT_LIST).unwrap();
    assert!(
        list.visible[3] > 0.0 && list.rect[1] >= 0.0 && list.rect[1] < 700.0,
        "the agent list is off screen: {:?}",
        list.rect
    );
}

/// The key and name of every row drawn inside `tab`. Keys nested in a row, such as
/// `look-row-height-normal`, are its choices and not rows.
fn drawn_rows(rt: &rune::Runtime<State>, tab: &str, prefix: &str) -> Vec<(String, String)> {
    let inside = format!("{}/", shown(rt, tab).unwrap().path);
    let elements = rt.elements();
    let keyed: Vec<_> = elements
        .iter()
        .filter(|item| item.path.starts_with(&inside))
        .filter_map(|item| Some((item.key.as_deref()?, format!("{}/", item.path))))
        .filter(|(key, _)| key.starts_with(prefix))
        .collect();
    keyed
        .iter()
        .filter(|(_, path)| {
            !keyed
                .iter()
                .any(|(_, row)| row != path && path.starts_with(row))
        })
        .map(|(key, path)| {
            let name = elements
                .iter()
                .filter(|item| item.path.starts_with(path))
                .find_map(|item| item.text.as_deref().map(str::to_owned))
                .unwrap_or_else(|| panic!("{key} shows no name"));
            ((*key).to_owned(), name)
        })
        .collect()
}

#[test]
fn search_finds_and_reveals_every_row_on_the_colours_and_text_and_shape_tabs() {
    for size in [(1280.0, 500.0), (390.0, 500.0)] {
        let mut rt = with_poll(open_page(Page::Appearance, 1, size));
        for (tab, root, prefix) in [
            (1, "sidenote-colours-tab", "colour-row-"),
            (2, "sidenote-look-shape-tab", "look-row-"),
        ] {
            rt.update(|s, _| navigate(s, Page::Appearance, tab));
            settle_scroll(&mut rt);
            let rows = drawn_rows(&rt, root, prefix);
            assert!(!rows.is_empty(), "no rows on {root}");
            for (key, name) in rows {
                rt.update(|s, _| {
                    navigate(s, Page::General, 0);
                    s.hex.filter = TextEdit::new(&name);
                    s.hex.shell.appearance.selected_token = Some(ColourToken::Bg);
                    let dest = results(s)
                        .into_iter()
                        .find(|dest| dest.key == key && dest.name == name)
                        .unwrap_or_else(|| panic!("searching {name:?} does not find {key}"));
                    jump(s, dest);
                    assert_eq!(s.hex.shell.highlighted.as_ref().unwrap().0, key);
                });
                settle_scroll(&mut rt);
                assert_eq!(active(&rt.state), (Page::Appearance, tab), "{name}");
                assert!(shown(&rt, "colour-picker").is_none(), "{name}");
                let row = shown(&rt, &key).unwrap();
                assert!(
                    row.visible[3] >= row.rect[3] - 1.0,
                    "{name} is off screen at {size:?}: {:?} shows {:?}",
                    row.rect,
                    row.visible
                );
            }
        }
    }
}

#[test]
fn everyday_words_find_the_appearance_rows() {
    crate::test_paths::isolate();
    let entries = index(&State::new());
    for (query, key) in [
        ("corners", "look-row-corners"),
        ("text size", "look-row-text-size"),
        ("sidebar width", "look-row-sidebar-width"),
        ("shadows", "look-row-shadows"),
        ("accent", "colour-row-accent"),
        ("colours", "colour-row-page_bg"),
        ("sidebar background", "colour-row-side_bg"),
    ] {
        assert!(
            entries
                .iter()
                .any(|dest| dest.key == key && matches(dest, query)),
            "{query:?} does not find {key}"
        );
    }
}

#[test]
fn no_two_appearance_results_look_the_same() {
    let mut seen = HashSet::new();
    for dest in appearance_rows() {
        let shown = (dest.name.clone(), path(&dest));
        assert!(seen.insert(shown.clone()), "{shown:?} is listed twice");
    }

    let mut rt = open_page(Page::General, 0, (1280.0, 900.0));
    rt.update(|s, _| s.hex.filter = TextEdit::new("background"));
    settle(&mut rt);
    for group in ["Page", "Sidebar"] {
        let line = format!("Appearance and startup / Colours / {group}");
        assert!(says(&rt, &line), "no result shows {line:?}");
    }
}
