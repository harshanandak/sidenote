//! The tray menu, without a real tray icon.
use super::super::tray::{items, picked};
use super::*;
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
