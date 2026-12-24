//! While the nub is hidden, says in the app's own notice that a button or tray choice failed.
use super::{Act, Answer, Asked, MarkScreen, State, running};
use crate::ui::{hex, theme};
use std::cell::RefCell;

thread_local! {
    /// The newest accepted choice, until the recorder has answered it, and whether the nub was
    /// there to follow it.
    static ASKED: RefCell<Option<(Asked, bool)>> = const { RefCell::new(None) };
}

/// Takes the app's answer to a choice. `shown` says whether the nub is there to show it.
pub(super) fn hear(s: &mut State, act: Act, meeting: &str, answer: &Answer, shown: bool) {
    if act != Act::Highlight {
        let accepted = matches!(answer, Some(Ok(())));
        ASKED.set(accepted.then(|| (Asked::new(act, meeting.to_owned()), shown)));
    }
    if let Some(Err(reason)) = answer
        && !shown
    {
        tell(s, act, reason.clone());
    }
}

/// Notices an accepted choice that was refused later. Returns whether the notice changed.
pub(super) fn follow(s: &mut State, shown: bool) -> bool {
    let Some((asked, followed)) = ASKED.take() else {
        return false;
    };
    let face = running(s).filter(|face| face.meeting.as_ref() == Some(&asked.meeting));
    match face.map(|face| asked.act.outcome(&face)) {
        Some(None) => {
            ASKED.set(Some((asked, followed)));
            false
        }
        Some(Some(Err(reason))) if !(shown && followed) => tell(s, asked.act, Some(reason)),
        _ => false,
    }
}

/// Whether the app already shows why this failed.
fn told(s: &State, act: Act) -> bool {
    match act {
        Act::Highlight => false,
        Act::Mark | Act::StopMark => s.annotations.open,
        Act::Pause | Act::Resume | Act::Stop => hex::error_bar(s, theme::palette(false)).is_some(),
    }
}

fn tell(s: &mut State, act: Act, reason: Option<String>) -> bool {
    if reason.is_some() && told(s, act) {
        return false;
    }
    let marking = matches!(s.mark_screen(), Some(MarkScreen::Recording(_)));
    let notice = Some(reason.unwrap_or_else(|| format!("{}.", act.failed(marking))));
    if matches!(act, Act::Mark | Act::StopMark) {
        s.annotation_start_notice.clone_from(&notice);
    }
    let changed = s.notice != notice;
    s.notice = notice;
    changed
}
