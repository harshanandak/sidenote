use super::{
    State,
    dock_tests::{element, focus_question, home, settle},
};
use crate::ui::{kit::tokens::set_shape_prefs, theme};
use rune::{Key, Runtime};
use sidenote::core::{DEFAULT_CORNERS, MAX_CORNERS, MIN_CORNERS, RowHeight};

#[test]
fn page_scroll_keeps_the_pill_fixed_through_focus_and_typing() {
    let mut rt = home((900.0, 220.0));
    for (open, viewport) in [
        (State::go_home as fn(&mut State), "home-scroll"),
        (State::open_check, "check-scroll"),
        (State::open_memory, "memory-scroll"),
    ] {
        rt.update(|s, _| {
            s.config.features.memory = true;
            s.config.features.daily_check = true;
            open(s);
        });
        // Migration preparation can queue another refresh after Memory first loads.
        crate::ui::memory::wait_for_workers(&mut rt);
        if viewport == "memory-scroll" {
            rt.update(|s, _| {
                let mut loaded = crate::ui::memory::MemoryView::default();
                loaded
                    .file
                    .proposals
                    .push(crate::ui::memory::sample_proposal());
                s.memory.apply_file(loaded);
            });
        }
        settle(&mut rt);
        check_scroll(&mut rt, viewport);
    }
}

fn check_scroll(rt: &mut Runtime<State>, viewport: &'static str) {
    let bounds = |rt: &Runtime<State>| element(rt, "ask-pill").rect;
    let rest = bounds(rt);
    assert!(rt.find("ask-attach").is_none());
    let [x, y, w, h] = element(rt, viewport).rect;
    let (x, y) = (x + w / 2.0, y + h / 2.0);
    let deltas = [-24.0, -2.0, 2.0, 16.0, 1.0, 7.0, -200.0];
    for dy in deltas {
        rt.wheel(x, y, dy);
        settle(rt);
        assert_eq!(bounds(rt), rest, "{viewport}: scroll {dy}");
    }
    assert!(rt.scroll_offset_f64(viewport).unwrap().1 > 24.0);
    let [_, top, _, height] = element(rt, "ask-overlay").rect;
    let [_, pill_top, _, pill_height] = element(rt, "ask-pill").rect;
    assert_eq!(top + height - pill_top - pill_height, 14.0);
    assert!(rt.find("ask-attach").is_none());
    assert!(element(rt, "ask-input").visible[2] >= 100.0);

    rt.update(|s, _| {
        s.asks
            .insert(s.ask_key(), crate::ui::AskRun::stand_in("Codex", &[], 0));
    });
    settle(rt);
    assert_eq!(bounds(rt), rest, "{viewport}: answer running");
    assert!(rt.find("ask-stop").is_some());
    rt.update(|s, _| s.asks.clear());
    settle(rt);

    focus_question(rt);
    assert_eq!(bounds(rt), rest);
    rt.key(Key::Text("x".into()).into());
    settle(rt);
    rt.update(|_, tx| tx.blur());
    settle(rt);
    assert_eq!(bounds(rt), rest);
    assert!(element(rt, "ask-send").focusable);

    rt.update(|s, _| s.question = rune::TextEdit::new(""));
    settle(rt);
    assert_eq!(bounds(rt), rest);
}

/// Opens a long Ask thread with invented messages, scrolled part way down.
fn long_thread() -> Runtime<State> {
    let mut rt = home((1280.0, 900.0));
    rt.poll = None;
    rt.update(|s, _| {
        s.saved.messages = (0..40)
            .map(|i| sidenote::core::Message {
                role: if i % 2 == 0 { "user" } else { "assistant" }.into(),
                text: format!("Message {i}"),
                ..Default::default()
            })
            .collect();
    });
    settle(&mut rt);
    rt.update(|_, tx| tx.scroll_to_y("thread-scroll", 600.0));
    settle(&mut rt);
    assert!(rt.scroll_offset_f64("thread-scroll").unwrap().1 > 0.0);
    rt
}

/// The corner radii of the messages drawn inside the thread viewport.
fn message_radii(rt: &Runtime<State>) -> Vec<f32> {
    rt.elements()
        .into_iter()
        .filter(|e| {
            e.visible[3] > 0.0
                && e.radius > 0.0
                && e.key
                    .as_deref()
                    .is_some_and(|key| key.starts_with("all-msg-"))
        })
        .map(|e| e.radius)
        .collect()
}

#[test]
fn ask_options_leave_room_for_both_lines_above_the_pill() {
    use crate::ui::{kit::tokens::Space, roles};

    for size in [(1280.0, 900.0), (360.0, 800.0), (360.0, 640.0)] {
        let mut rt = home(size);
        rt.update(|s, _| s.ask_settings.scope_open = true);
        settle(&mut rt);
        let menu = element(&rt, "ask-options-menu").rect;
        assert!(menu[1] >= 0.0 && menu[1] + menu[3] <= element(&rt, "ask-pill").rect[1]);
        let rows = [
            "ask-options-model",
            "ask-options-mode",
            "ask-options-prompts",
            "ask-options-history",
        ]
        .map(|key| element(&rt, key).rect);
        let content = roles::NAV.lh + Space::X1 + roles::META.lh;
        assert!(rows[0][3] >= content + 2.0 * Space::X5);
        for pair in rows.windows(2) {
            assert_eq!(pair[0][3], pair[1][3]);
            assert!(pair[0][1] + pair[0][3] <= pair[1][1]);
        }
    }
}

#[test]
fn ask_menu_follows_corners_and_keeps_its_row_height_and_the_pill_stays() {
    let mut rt = home((1280.0, 900.0));
    rt.update(|s, _| s.ask_settings.scope_open = true);
    settle(&mut rt);
    let height = element(&rt, "ask-options-model").rect[3];
    for (corners, choice, scale) in [
        (MIN_CORNERS, RowHeight::Compact, 0.0),
        (DEFAULT_CORNERS, RowHeight::Normal, 1.0),
        (MAX_CORNERS, RowHeight::Roomy, 2.0),
    ] {
        rt.update(|s, _| {
            s.corners = corners;
            s.row_height = choice;
        });
        settle(&mut rt);
        let line = element(&rt, "ask-options-model");
        assert_eq!(
            (line.radius, line.rect[3]),
            (8.0 * scale, height),
            "{choice:?}"
        );
        let menu = element(&rt, "ask-options-menu");
        assert_eq!(menu.radius, 10.0 * scale, "{choice:?}");
        let pill = element(&rt, "ask-pill");
        assert_eq!((pill.radius, pill.rect[3]), (24.0, 48.0), "{choice:?}");
    }
    set_shape_prefs(DEFAULT_CORNERS, RowHeight::Normal);
}

#[test]
fn a_scrolled_thread_redraws_when_either_shape_setting_changes() {
    let mut rt = long_thread();
    let palette = theme::palette(false);
    let first = theme::palette_epoch(&palette);
    let radii = message_radii(&rt);
    assert!(
        !radii.is_empty() && radii.iter().all(|r| *r == 8.0),
        "{radii:?}"
    );

    rt.update(|s, _| s.corners = MAX_CORNERS);
    settle(&mut rt);
    let second = theme::palette_epoch(&palette);
    assert_ne!(first, second);
    let radii = message_radii(&rt);
    assert!(
        !radii.is_empty() && radii.iter().all(|r| *r == 16.0),
        "{radii:?}"
    );
    assert_eq!(element(&rt, "ask-thread").radius, 44.0);

    rt.update(|s, _| s.row_height = RowHeight::Roomy);
    settle(&mut rt);
    assert_ne!(second, theme::palette_epoch(&palette));
    assert!(!message_radii(&rt).is_empty());
    assert!(rt.scroll_offset_f64("thread-scroll").unwrap().1 > 0.0);
    set_shape_prefs(DEFAULT_CORNERS, RowHeight::Normal);
}

#[test]
fn the_last_ask_message_scrolls_into_view_at_roomy() {
    let mut rt = long_thread();
    rt.update(|s, _| s.row_height = RowHeight::Roomy);
    settle(&mut rt);
    let last = rt.state.msg_key(39);
    rt.update(|_, tx| tx.scroll_into_view(last));
    settle(&mut rt);
    let view = element(&rt, "thread-scroll").rect;
    let line = rt
        .elements()
        .into_iter()
        .find(|e| e.text.as_deref() == Some("Message 39"))
        .expect("the last message is drawn")
        .rect;
    assert!(
        line[1] >= view[1] - 0.5 && line[1] + line[3] <= view[1] + view[3] + 0.5,
        "{line:?} in {view:?}"
    );
    set_shape_prefs(DEFAULT_CORNERS, RowHeight::Normal);
}
