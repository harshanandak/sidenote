use super::State;
use crate::ui::{ALL_AGENTS, scene_agents, view};
use rune::{ElementInfo, Env, Key, Runtime};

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

pub(super) fn focus_question(rt: &mut Runtime<State>) {
    let (x, y) = rt.find("ask-input").unwrap();
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(rt);
    assert!(element(rt, "ask-input").focused);
}

#[test]
fn focused_ask_shows_unavailable_controls_and_typing_switches_to_send() {
    let mut rt = home((900.0, 480.0));
    assert!(rt.find("ask-attach").is_none());
    assert_eq!(
        element(&rt, "ask-send").label.as_deref(),
        Some("Ask (Enter)")
    );

    focus_question(&mut rt);
    let field = element(&rt, "ask-field");
    assert_eq!((field.rect[3], field.radius), (64.0, 30.0));
    let attach = element(&rt, "ask-attach");
    let mic = element(&rt, "ask-send");
    assert_eq!(attach.label.as_deref(), Some("Attach"));
    assert_eq!(mic.label.as_deref(), Some("Microphone"));
    assert!(!attach.focusable && !mic.focusable);
    assert!(attach.rect[2] > 0.0 && attach.opacity > 0.0);
    assert!(mic.rect[2] > 0.0 && mic.opacity > 0.0);
    assert_eq!(
        attach.help.as_deref(),
        Some("File attachments are unavailable in Ask")
    );
    assert_eq!(
        mic.help.as_deref(),
        Some("Voice input is unavailable in Ask")
    );
    assert_eq!((attach.rect[2], attach.rect[3]), (30.0, 30.0));
    assert_eq!((mic.rect[2], mic.rect[3]), (38.0, 38.0));
    rt.update(|_, tx| tx.focus("ask-model", true));
    settle(&mut rt);
    for key in ["ask-attach", "ask-send"] {
        let (x, y) = rt.find(key).unwrap();
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle(&mut rt);
        assert!(element(&rt, "ask-model").focused, "{key} moved focus");
    }
    focus_question(&mut rt);

    rt.key(Key::Text("x".into()).into());
    settle(&mut rt);
    let send = element(&rt, "ask-send");
    assert_eq!(send.label.as_deref(), Some("Ask (Enter)"));
    assert!(send.focusable && !send.inert);
    assert!(rt.find("ask-attach").is_some());

    rt.key(Key::Backspace.into());
    settle(&mut rt);
    assert_eq!(
        element(&rt, "ask-send").label.as_deref(),
        Some("Microphone")
    );
}
