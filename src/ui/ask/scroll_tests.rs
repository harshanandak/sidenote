use super::{
    SHORT_PILL_WIDTH, State,
    dock_tests::{element, focus_question, home, settle},
    focus_open, poll_scroll,
};
use rune::{Key, Runtime};

#[test]
fn page_scroll_shortens_the_pill_and_focus_or_text_expands_it() {
    let mut rt = home((900.0, 300.0));
    rt.poll = Some(|s, _, tx| {
        let open = focus_open(s, tx);
        let scrolled = poll_scroll(s, tx);
        std::mem::replace(&mut s.ask_open, open) != open || scrolled
    });
    let width = |rt: &Runtime<State>| element(rt, "ask-pill").rect[2];
    let full = width(&rt);
    assert!(full > SHORT_PILL_WIDTH);
    let [x, y, w, h] = element(&rt, "home-scroll").rect;
    rt.wheel(x + w / 2.0, y + h / 2.0, -200.0);
    settle(&mut rt);
    assert_eq!(width(&rt), SHORT_PILL_WIDTH);
    assert!(rt.find("ask-attach").is_none());
    assert!(element(&rt, "ask-input").visible[2] >= 100.0);

    focus_question(&mut rt);
    assert_eq!(width(&rt), full);
    rt.key(Key::Text("x".into()).into());
    settle(&mut rt);
    rt.update(|_, tx| tx.blur());
    settle(&mut rt);
    assert_eq!(width(&rt), full);
    assert!(element(&rt, "ask-send").focusable);

    rt.update(|s, _| s.question = rune::TextEdit::new(""));
    settle(&mut rt);
    assert_eq!(width(&rt), SHORT_PILL_WIDTH);
    rt.wheel(x + w / 2.0, y + h / 2.0, 200.0);
    settle(&mut rt);
    assert_eq!(width(&rt), full);
    assert!(rt.find("ask-attach").is_none());
}
