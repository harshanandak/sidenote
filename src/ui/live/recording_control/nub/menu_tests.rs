//! The More menu and Ask live.
use super::*;
use sidenote::core::ask_scope::AskScope;

const MORE: &str = "meeting-nub-more";
const ASK: &str = "meeting-nub-ask";

fn drawn(nub: Nub) -> Runtime<Nub> {
    let mut rt = Runtime::new(nub, view, (400.0, 160.0), Env::new(true, 1.0));
    rt.frame(0.0);
    rt
}

fn has(rt: &Runtime<Nub>, key: &str) -> bool {
    let elements = rt.elements();
    elements
        .iter()
        .any(|element| !element.exiting && element.key.as_deref() == Some(key))
}

fn blank(_: &State, _: &mut Cx<State>) -> El {
    row()
}

#[test]
fn nub_more_opens_a_menu_beside_the_bar() {
    for (left, height) in [(false, 0.0), (false, 1.0), (true, 0.0), (true, 1.0)] {
        let (mut nub, _dir) = nub(RecordingStatus::Recording);
        nub.spot.left = left;
        nub.spot.height = height;
        nub.inside = true;
        let mut rt = drawn(nub);
        assert!(!has(&rt, ASK));
        assert_eq!(element(&rt, MORE).label.as_deref(), Some("More"));
        rt.click(MORE);
        rt.frame(1.0);
        assert_eq!(
            element(&rt, "meeting-nub-capture").label.as_deref(),
            Some("Show in screenshots and recordings")
        );
        let row = element(&rt, ASK);
        assert_eq!(row.role, "menuitem");
        assert_eq!(row.label.as_deref(), Some("Ask live"));
        assert_eq!(element(&rt, MORE).fill, shade("#fcfbf8"));
        let (bar, menu) = (
            element(&rt, KEY).rect,
            element(&rt, "meeting-nub-menu").rect,
        );
        assert_eq!(menu[2], 278.0);
        if height > 0.5 {
            assert!(menu[1] + menu[3] < bar[1], "above a low bar");
        } else {
            assert!(bar[1] + bar[3] < menu[1], "below a high bar");
        }
        assert!(rt.elements().iter().all(|element| !element.focused));
        rt.click(MORE);
        rt.frame(0.2);
        assert!(!has(&rt, ASK));
    }
}

#[test]
fn capture_row_closes_the_menu_in_both_states() {
    let _scoped = crate::test_paths::scoped();
    for (visible, label) in [
        (false, "Show in screenshots and recordings"),
        (true, "Hide from screenshots and recordings"),
    ] {
        let (mut nub, _dir) = nub(RecordingStatus::Recording);
        nub.face.in_captures = visible;
        nub.inside = true;
        let mut rt = drawn(nub);
        rt.click(MORE);
        rt.frame(1.0);
        let key = "meeting-nub-capture";
        assert_eq!(element(&rt, key).label.as_deref(), Some(label));
        rt.click(key);
        assert!(!rt.state.menu);
        rt.frame(0.2);
        assert!(!has(&rt, key));
    }
}

#[test]
fn nub_menu_closes_with_the_bar_and_after_a_choice() {
    let (mut nub, _dir) = nub(RecordingStatus::Recording);
    nub.inside = true;
    nub.menu = true;
    let mut rt = drawn(nub);
    rt.click(ASK);
    assert!(!rt.state.menu);
    assert!(rt.state.asked.is_none(), "asks nothing of the recorder");

    rt.state.menu = true;
    press(&mut rt.state, Act::Pause);
    assert!(!rt.state.menu);

    rt.state.menu = true;
    rt.state.face.mark = Some(MarkScreen::Recording("0:42".into()));
    rt.invalidate();
    rt.frame(0.1);
    assert!(!has(&rt, MORE), "only the screen recording's Stop");
    rt.state.turn(None);
    assert!(!rt.state.menu);
}

#[test]
fn ask_live_sets_ask_to_this_meeting_and_asks_nothing() {
    for (scoped, all) in [
        (Some(AskScope::Project("project-1".into())), false),
        (None, true),
        (None, false),
    ] {
        let mut s = recording(false);
        s.ask_settings.scoped = scoped;
        s.ask_settings.live_all = all;
        s.ask_hidden = true;
        let asks = s.asks.len();
        let mut rt = Runtime::new(s, blank, (600.0, 80.0), Env::new(true, 1.0));
        rt.update(show_ask);
        let s = &rt.state;
        assert!(s.on_live());
        assert!(!s.ask_hidden);
        assert!(s.question.focused);
        assert_eq!(s.ask_settings.scoped, None);
        assert!(!s.ask_settings.live_all);
        assert!(s.question.text.is_empty());
        assert_eq!(s.asks.len(), asks, "no question was sent");
    }
}
