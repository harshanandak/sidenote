//! Share live with an agent: a row that only copies how to do it.
use super::*;
use rune::clipboard::{MemoryClipboard, memory};
use sidenote::core::live::LiveLine;

const SHARE: &str = "meeting-nub-share";
const TEXT: &str = "Use Sidenote's live_transcript tool to follow the meeting being recorded. Call it without a cursor first, then pass nextCursor each time. Pass \"nub-meeting\" as meeting_id.";

fn drawn(face: Face) -> (Runtime<Nub>, MemoryClipboard, tempfile::TempDir) {
    let (mut nub, dir) = nub(face.status);
    nub.face = face;
    nub.inside = true;
    nub.menu = true;
    let clipboard = memory();
    let mut rt = Runtime::new(nub, view, (400.0, 200.0), Env::new(true, 1.0));
    rt.use_clipboard(&clipboard);
    rt.frame(0.0);
    (rt, clipboard, dir)
}

fn shown(rt: &Runtime<Nub>, key: &str) -> Option<ElementInfo> {
    let mut elements = rt.elements().into_iter();
    elements.find(|element| !element.exiting && element.key.as_deref() == Some(key))
}

fn shared() -> Face {
    Face {
        shared: true,
        ..sample(RecordingStatus::Recording)
    }
}

fn copied(clipboard: &MemoryClipboard) -> Option<String> {
    let content = clipboard.content()?;
    Some(content.text().to_owned())
}

#[test]
fn nub_share_row_is_there_only_while_the_switch_is_on_and_a_meeting_runs() {
    for paused in [false, true] {
        let mut s = recording(paused);
        s.config.live_transcript_for_agents = false;
        let (mut rt, _clipboard, _dir) = drawn(face(&s, false).unwrap());
        assert!(shown(&rt, "meeting-nub-ask").is_some());
        assert!(shown(&rt, SHARE).is_none(), "the switch is off");

        s.config.live_transcript_for_agents = true;
        let on = face(&s, false);
        rt.update(|nub, _| nub.turn(on));
        rt.frame(0.1);
        let row = shown(&rt, SHARE).unwrap();
        assert_eq!(row.role, "menuitem");
        assert_eq!(row.label.as_deref(), Some("Share live with an agent"));
        let warning = "What it reads goes to its model provider.";
        let elements = rt.elements();
        let line = elements
            .iter()
            .find(|element| element.text.as_deref() == Some(warning))
            .unwrap();
        assert!(line.rect[1] >= row.rect[1]);
        assert!(line.rect[1] + line.rect[3] <= row.rect[1] + row.rect[3]);
        assert!(shown(&rt, "meeting-nub-ask").unwrap().rect[1] < row.rect[1]);

        s.hex.native_recorder = None;
        let live = s.live.as_mut().unwrap();
        live.phase = Phase::Paused;
        live.session.as_mut().unwrap().phase = SavedPhase::Ended;
        let ended = face(&s, false);
        assert_eq!(ended, None);
        rt.update(|nub, _| nub.turn(ended));
        rt.frame(0.2);
        assert!(shown(&rt, SHARE).is_none(), "the meeting ended");
    }
}

#[test]
fn nub_share_row_copies_only_the_instruction_and_takes_no_focus() {
    let mut s = recording(false);
    s.config.live_transcript_for_agents = true;
    let live = s.live.as_ref().unwrap();
    live.feed.lock().unwrap().lines.push(LiveLine {
        subsec_ms: None,
        seconds: 1,
        you: true,
        speaker: None,
        text: "CANARY words".into(),
    });
    let (mut rt, clipboard, _dir) = drawn(face(&s, false).unwrap());
    rt.click(SHARE);
    rt.frame(0.1);
    rt.frame(0.15);
    assert_eq!(copied(&clipboard).as_deref(), Some(TEXT));
    assert!(!rt.state.menu);
    assert!(rt.state.asked.is_none(), "asks nothing of the recorder");
    let panel = shown(&rt, "meeting-nub-panel").unwrap();
    assert_eq!(panel.label.as_deref(), Some("Copied"));
    assert!(rt.elements().iter().all(|element| !element.focused));
    assert_eq!(spec(&rt.state).options.keys, KeyPolicy::None);
}

#[test]
fn nub_failed_copy_shows_as_failed() {
    let (mut rt, clipboard, _dir) = drawn(shared());
    clipboard.fail_writes(Some("denied"));
    rt.click(SHARE);
    rt.frame(0.1);
    rt.frame(0.15);
    assert_eq!(copied(&clipboard), None);
    let panel = shown(&rt, "meeting-nub-panel").unwrap();
    let failed = "Couldn\u{2019}t copy. Try again.";
    assert_eq!(panel.label.as_deref(), Some(failed));
}

#[test]
fn nub_copy_answer_for_an_earlier_meeting_says_nothing() {
    let (mut nub, _dir) = nub(RecordingStatus::Recording);
    nub.copied("earlier-meeting", true);
    assert!(nub.said.is_none());
    nub.shown = false;
    nub.copied("nub-meeting", false);
    assert!(nub.said.is_none());
}
