//! The tray menu, without a real tray icon.
use super::super::tray::{items, picked};
use super::*;
use crate::ui::annotations::Msg;
use rune::TrayItem;

/// Each row's action and whether it can be picked.
fn rows(face: &Face) -> Vec<(String, bool)> {
    let row = |item: TrayItem| match item {
        TrayItem::Action { id, enabled, .. } => {
            let (name, meeting) = id.split_once(':').unwrap();
            assert_eq!(meeting, "nub-meeting");
            Some((name.to_owned(), enabled))
        }
        _ => None,
    };
    items(face).into_iter().filter_map(row).collect()
}

fn names(face: &Face) -> Vec<String> {
    rows(face).into_iter().map(|(name, _)| name).collect()
}

fn blank(_: &State, _: &mut Cx<State>) -> El {
    row()
}

#[test]
fn tray_has_the_nubs_actions_for_the_meeting() {
    let mut face = sample(RecordingStatus::Recording);
    let all = ["pause", "highlight", "mark", "note", "ask", "stop"];
    assert_eq!(names(&face), all);
    assert!(rows(&face).iter().all(|(_, enabled)| *enabled));
    face.status = RecordingStatus::Paused;
    assert_eq!(names(&face)[0], "resume");
    face.stopping = true;
    let on: Vec<_> = rows(&face).into_iter().filter(|(_, on)| *on).collect();
    let on: Vec<_> = on.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(on, ["mark", "note", "ask"]);
}

#[test]
fn tray_shows_one_stop_while_the_screen_is_marked() {
    let mut face = sample(RecordingStatus::Recording);
    face.mark = Some(MarkScreen::Recording("0:42".into()));
    let marking = ["pause", "highlight", "stop-marking", "note", "ask"];
    assert_eq!(names(&face), marking);
    face.mark = Some(MarkScreen::Finishing);
    assert!(rows(&face).contains(&("mark".into(), false)));
    face.mark = None;
    assert!(!names(&face).contains(&"mark".into()), "no Hex");
}

#[test]
fn tray_is_there_only_while_a_meeting_runs() {
    let mut s = recording(false);
    s.config.meeting_icon_enabled = false;
    assert!(running(&s).is_some(), "with the floating pill turned off");
    s.live = None;
    assert!(running(&s).is_none());
}

#[test]
fn tray_choices_act_on_the_meeting_they_were_made_for() {
    let s = recording(false);
    let mut rt = Runtime::new(s, blank, (600.0, 80.0), Env::new(true, 1.0));
    for old in ["pause:earlier-meeting", "ask:earlier-meeting", "pause", ""] {
        rt.update(|s, tx| picked(s, old, tx));
        assert!(!rt.state.native_paused(), "{old}");
        assert!(!rt.state.on_live(), "{old}");
    }
    rt.update(|s, tx| picked(s, "pause:nub-meeting", tx));
    assert!(rt.state.native_paused());
    assert!(!rt.state.on_live(), "only the note and Ask live move focus");
    rt.update(|s, tx| picked(s, "resume:nub-meeting", tx));
    assert!(!rt.state.native_paused());
    rt.update(|s, tx| picked(s, "ask:nub-meeting", tx));
    assert!(rt.state.on_live());
    assert!(rt.state.question.focused);
}

const NOT_SAVED: &str = "The highlight could not be saved.";

fn pick(s: &mut State, id: &str) {
    picked(s, id, &mut Tx::default());
}

#[test]
fn tray_highlight_that_failed_with_the_nub_hidden_shows_in_the_apps_notice() {
    let mut s = recording(false);
    s.config.meeting_icon_enabled = false;
    s.hex.error = Some("Another problem.");
    pick(&mut s, "highlight:nub-meeting");
    assert_eq!(s.notice.as_deref(), Some(NOT_SAVED));

    s.notice = None;
    pick(&mut s, "highlight:earlier-meeting");
    assert!(!sync(&mut s, true));
    assert_eq!(s.notice, None, "nothing was tried, and nothing repeats");
}

#[test]
fn tray_failure_the_shown_nub_says_is_not_in_the_notice_too() {
    let mut s = recording(false);
    SEEN.set(face(&s, false));
    pick(&mut s, "highlight:nub-meeting");
    assert_eq!(s.notice, None);
}

#[test]
fn tray_failure_the_app_already_shows_is_not_repeated() {
    for (paused, id) in [(false, "pause:nub-meeting"), (true, "resume:nub-meeting")] {
        let mut s = recording_with(paused, true);
        pick(&mut s, id);
        assert!(hex::error_bar(&s, theme::palette(false)).is_some(), "{id}");
        assert_eq!(s.notice, None, "{id}");
    }
}

#[test]
fn tray_marking_refused_later_shows_once_in_the_apps_notice() {
    for (open, in_front) in [(false, true), (true, true), (false, false)] {
        let mut s = recording(false);
        s.config.features.annotations = true;
        s.hex.status = Some(Ok(crate::ui::ask_switch_tests::hex_engine_recording()));
        s.annotation_recording_available(true);
        s.annotations.open = open;
        pick(&mut s, "mark:nub-meeting");
        assert!(!sync(&mut s, in_front));
        assert_eq!(s.notice, None, "no answer yet");
        pick(&mut s, "highlight:earlier-meeting");

        s.apply_annotations(Msg::Recording(Err("Hex did not answer.".into())));
        assert_eq!(sync(&mut s, in_front), !open);
        let notice = (!open).then_some("Hex did not answer.");
        assert_eq!(s.notice.as_deref(), notice, "Annotations open: {open}");
        s.notice = None;
        assert!(!sync(&mut s, in_front));
        assert_eq!(s.notice, None, "said once");
    }
}
