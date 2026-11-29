use super::{
    SHORT_PILL_WIDTH, State,
    dock_tests::{element, focus_question, home, settle},
};
use rune::{Key, Runtime};

#[test]
fn page_scroll_shortens_the_pill_and_focus_or_text_expands_it() {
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
        settle(&mut rt);
        check_scroll(&mut rt, viewport);
    }
}

fn check_scroll(rt: &mut Runtime<State>, viewport: &str) {
    let width = |rt: &Runtime<State>| element(rt, "ask-pill").rect[2];
    let full = width(rt);
    assert!(full > SHORT_PILL_WIDTH);
    let [x, y, w, h] = element(rt, viewport).rect;
    let (x, y) = (x + w / 2.0, y + h / 2.0);
    for (dy, wanted) in [
        (-11.0, full),
        (-4.0, SHORT_PILL_WIDTH),
        (4.0, SHORT_PILL_WIDTH),
        (11.0, full),
        (-200.0, SHORT_PILL_WIDTH),
    ] {
        rt.wheel(x, y, dy);
        settle(rt);
        assert_eq!(width(rt), wanted, "{viewport}: scroll {dy}");
    }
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
    assert_eq!(width(rt), full, "{viewport}: answer running");
    assert!(rt.find("ask-stop").is_some());
    rt.update(|s, _| s.asks.clear());
    settle(rt);

    focus_question(rt);
    assert_eq!(width(rt), full);
    rt.key(Key::Text("x".into()).into());
    settle(rt);
    rt.update(|_, tx| tx.blur());
    settle(rt);
    assert_eq!(width(rt), full);
    assert!(element(rt, "ask-send").focusable);

    rt.update(|s, _| s.question = rune::TextEdit::new(""));
    settle(rt);
    assert_eq!(width(rt), SHORT_PILL_WIDTH);
    rt.wheel(x, y, 200.0);
    settle(rt);
    assert_eq!(width(rt), full);
    assert!(rt.find("ask-attach").is_none());
    rt.wheel(x, y, -200.0);
    settle(rt);
    assert_eq!(width(rt), SHORT_PILL_WIDTH);
}
