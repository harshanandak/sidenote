use super::{
    State, dock_scroll_key,
    dock_tests::{element, focus_question, home, settle},
};
use rune::{Key, Runtime};
use std::time::{Duration, Instant};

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
        let deadline = Instant::now() + Duration::from_secs(2);
        while rt.state.memory.refresh_pending || rt.state.memory.preview_running {
            assert!(
                Instant::now() < deadline,
                "{viewport}: Memory update timed out"
            );
            std::thread::sleep(Duration::from_millis(1));
            rt.frame(0.0);
        }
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
    let scrolled = [false, true, true, true, false, false, true];
    let key = Some(dock_scroll_key(&rt.state, viewport));
    for (dy, scrolled) in deltas.into_iter().zip(scrolled) {
        rt.wheel(x, y, dy);
        settle(rt);
        assert_eq!(
            (rt.state.ask_scroll.shown == key, bounds(rt)),
            (scrolled, rest),
            "{viewport}: scroll {dy}"
        );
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
