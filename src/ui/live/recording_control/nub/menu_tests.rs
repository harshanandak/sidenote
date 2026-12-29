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
fn capture_labels_fit_and_leave_the_other_rows_alone() {
    for (visible, label) in [
        (false, "Show in screenshots and recordings"),
        (true, "Hide from screenshots and recordings"),
    ] {
        let (mut nub, _dir) = nub(RecordingStatus::Recording);
        nub.face.in_captures = visible;
        nub.face.shared = true;
        nub.inside = true;
        nub.menu = true;
        let mut rt = Runtime::with_text(
            nub,
            view,
            (400.0, 300.0),
            Env::new(true, 1.0),
            rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.frame(0.0);
        let menu = element(&rt, "meeting-nub-menu").rect;
        let row = element(&rt, "meeting-nub-capture").rect;
        assert!(row[0] >= menu[0] && row[0] + row[2] <= menu[0] + menu[2]);
        assert!(row[1] + row[3] <= menu[1] + menu[3]);
        let elements = rt.elements();
        let text = |words: &str| {
            let found = elements
                .iter()
                .find(|element| element.text.as_deref() == Some(words));
            found.unwrap_or_else(|| panic!("{words} is missing"))
        };
        let words = text(label);
        let [width, height] = words.text_size.unwrap();
        assert!(width <= words.rect[2] + 0.5, "{label}: {width}");
        assert!(height <= words.rect[3] + 0.5, "{label}: {height}");
        assert!(words.rect[0] >= row[0] && words.rect[0] + words.rect[2] <= row[0] + row[2]);
        assert!(words.rect[1] >= row[1] && words.rect[1] + words.rect[3] <= row[1] + row[3]);
        for other in ["Ask live", "Share live with an agent"] {
            assert_eq!(text(other).rect[3], 18.0, "{other} stays on one line");
        }
        let ask = element(&rt, ASK).rect;
        assert_eq!(ask[3], Size::CONTROL + Space::X6);
    }
}

#[test]
fn capture_choice_saves_what_its_label_said_when_the_file_disagrees() {
    let _scoped = crate::test_paths::scoped();
    let mut s = recording(false);
    let root = s.store.root.clone();
    for visible in [false, true] {
        s.config = core::Config::set_meeting_icon_capture(&root, !visible).unwrap();
        core::Config::set_meeting_icon_capture(&root, visible).unwrap();
        assert_eq!(face(&s, false).unwrap().in_captures, !visible);
        assert!(save_capture(&mut s, visible));
        let saved = core::Config::load_in(&root).unwrap();
        assert_eq!(saved.meeting_icon_in_captures, visible);
        let (mut nub, _dir) = nub(RecordingStatus::Recording);
        nub.turn(face(&s, false));
        assert_eq!(spec(&nub).options.exclude_from_capture, !visible);
    }
}

#[test]
fn capture_choice_that_was_not_saved_is_said_and_changes_nothing() {
    let _scoped = crate::test_paths::scoped();
    let mut s = recording(false);
    s.config = core::Config::set_meeting_icon_capture(&s.store.root, true).unwrap();
    let path = s.store.root.join("config.json");
    std::fs::write(&path, b"{").unwrap();
    let failed = "Couldn\u{2019}t save the setting. Try again.";

    SEEN.set(face(&s, false));
    assert!(!save_capture(&mut s, false));
    assert!(s.config.meeting_icon_in_captures);
    assert_eq!(std::fs::read(&path).unwrap(), b"{");
    assert_eq!(s.notice, None, "the pill says it");
    let (mut nub, _dir) = nub(RecordingStatus::Recording);
    nub.inside = true;
    nub.capture_unsaved();
    let rt = drawn(nub);
    let panel = element(&rt, "meeting-nub-panel");
    assert_eq!(panel.label.as_deref(), Some(failed));

    SEEN.set(None);
    assert!(!save_capture(&mut s, false));
    assert_eq!(s.notice.as_deref(), Some(failed));
}

#[test]
fn unreadable_settings_keep_the_pill_out_of_captures() {
    let _scoped = crate::test_paths::scoped();
    let root = core::state_dir();
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("config.json"), b"{").unwrap();
    let s = State::new();
    assert!(s.feature_error.is_some());
    assert!(!Face::alone(&s).in_captures);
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
