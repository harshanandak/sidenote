//! Saving a highlight from the nub, and one meeting from its start to its end.
use super::super::bar::palette;
use super::*;
use crate::ui::{isolated_process, live::transcript_rows};
use sidenote::core::{
    highlights::{self, Highlight},
    live::LiveLine,
    meeting_parts,
};

const HIGHLIGHT: &str = "meeting-nub-highlight";
const MARK: &str = "live-transcript-highlight";

fn drawn(nub: Nub) -> Runtime<Nub> {
    let mut rt = Runtime::new(nub, view, (320.0, 160.0), Env::new(true, 1.0));
    rt.frame(0.0);
    rt
}

fn shown<S: 'static>(rt: &Runtime<S>, key: &str) -> Vec<ElementInfo> {
    let elements = rt.elements().into_iter();
    elements
        .filter(|element| !element.exiting && element.key.as_deref() == Some(key))
        .collect()
}

fn words(rt: &Runtime<Nub>) -> Option<String> {
    let message = shown(rt, "meeting-nub-message").pop();
    message.and_then(|message| message.text)
}

/// A recording whose meeting has a real id, so it can hold saved data.
fn saving(id: &str, paused: bool) -> State {
    let mut s = recording(paused);
    s.live.as_mut().unwrap().session.as_mut().unwrap().id = id.into();
    s
}

fn saved(id: &str) -> Vec<Highlight> {
    highlights::read(&core::state_dir(), id)
}

fn transcript(s: &State, _: &mut Cx<State>) -> El {
    let live = s.live.as_ref().unwrap();
    let feed = live.feed.lock().unwrap();
    rune::col()
        .w_full()
        .h_full()
        .scroll(rune::ScrollSpec { stick_bottom: true })
        .child(transcript_rows(live, &feed, palette()))
}

fn say(s: &State, seconds: u64, words: &str) {
    let mut feed = s.live.as_ref().unwrap().feed.lock().unwrap();
    feed.lines.push(LiveLine {
        seconds,
        subsec_ms: None,
        you: true,
        speaker: None,
        text: words.into(),
    });
    feed.version += 1;
}

/// The words of the transcript lines that carry the mark.
fn marked(rt: &Runtime<State>) -> Vec<String> {
    let lines = shown(rt, "live-transcript-words");
    let mark = |mark: ElementInfo| {
        assert_eq!(mark.role, "img");
        assert_eq!(mark.label.as_deref(), Some("Highlighted"));
        let middle = mark.rect[1] + mark.rect[3] / 2.0;
        let line = lines
            .iter()
            .find(|line| (line.rect[1]..line.rect[1] + line.rect[3]).contains(&middle));
        line.and_then(|line| line.text.clone()).unwrap()
    };
    shown(rt, MARK).into_iter().map(mark).collect()
}

#[test]
fn nub_highlight_button_is_there_unless_the_screen_is_marked() {
    for status in [RecordingStatus::Recording, RecordingStatus::Paused] {
        let (mut nub, _dir) = nub(status);
        nub.inside = true;
        let mut rt = drawn(nub);
        let button = element(&rt, HIGHLIGHT);
        assert_eq!(button.role, "button");
        assert_eq!(button.label.as_deref(), Some("Highlight this moment"));
        rt.click(HIGHLIGHT);
        let asked = rt.state.asked.as_ref().map(|asked| asked.act);
        assert_eq!(asked, Some(Act::Highlight));
        assert!(rt.elements().iter().all(|element| !element.focused));
        rt.update(|nub, _| nub.face.mark = Some(MarkScreen::Recording("0:42".into())));
        rt.frame(0.1);
        assert!(shown(&rt, HIGHLIGHT).is_empty());
    }
}

#[test]
fn nub_says_highlighted_only_after_the_save_worked() {
    let id = "1765262400000-901";
    let mut s = saving(id, false);
    let answer = Act::Highlight.perform(&mut s, id);
    assert_eq!(answer, Some(Ok(())));
    assert_eq!(saved(id).len(), 1);
    assert_eq!(saved(id)[0].part, PART);

    let (mut nub, _dir) = nub(RecordingStatus::Recording);
    press(&mut nub, Act::Highlight);
    assert!(nub.said.is_none(), "not saved yet");
    nub.hear(Act::Highlight, answer);
    assert!(!nub.waiting());
    let mut rt = drawn(nub);
    assert_eq!(words(&rt).as_deref(), Some("Highlighted"));
    for (silent, mark, first) in [
        (true, MarkScreen::Start, "Mic is silent"),
        (false, MarkScreen::Finishing, "Saving\u{2026}"),
        (false, MarkScreen::Recording("0:42".into()), "Screen 0:42"),
    ] {
        rt.update(|nub, _| {
            nub.face.silent = silent;
            nub.face.mark = Some(mark);
        });
        rt.frame(0.1);
        assert_eq!(words(&rt).as_deref(), Some(first));
    }
    assert!(rt.state.expire(10.0).is_some());
    assert!(rt.state.expire(10.0 + DONE_FOR).is_none());
    assert!(rt.state.said.is_none());
}

#[test]
fn nub_highlight_that_was_not_saved_shows_as_failed() {
    let mut s = recording(false);
    let answer = Act::Highlight.perform(&mut s, "nub-meeting");
    let why = "The highlight could not be saved.";
    assert_eq!(answer, Some(Err(Some(why.into()))));
    let (mut nub, _dir) = nub(RecordingStatus::Recording);
    press(&mut nub, Act::Highlight);
    nub.hear(Act::Highlight, answer);
    let mut rt = drawn(nub);
    let failed = "Couldn\u{2019}t save the highlight";
    assert_eq!(words(&rt).as_deref(), Some(failed));
    rt.update(|nub, _| nub.inside = true);
    rt.frame(0.1);
    let label = element(&rt, "meeting-nub-panel").label;
    assert_eq!(label, Some(format!("{failed}. {why}")));
}

#[test]
fn nub_highlight_for_an_old_meeting_or_before_the_first_part_saves_nothing() {
    let id = "1765262400000-902";
    let mut s = saving(id, false);
    assert_eq!(Act::Highlight.perform(&mut s, "1765262400000-903"), None);
    assert!(saved("1765262400000-903").is_empty());
    let live = s.live.as_mut().unwrap();
    live.session.as_mut().unwrap().parts.clear();
    let answer = Act::Highlight.perform(&mut s, id);
    assert!(matches!(answer, Some(Err(Some(_)))), "{answer:?}");
    assert!(saved(id).is_empty());
}

#[test]
fn live_transcript_marks_the_words_spoken_around_a_highlight() {
    let id = "1765262400000-904";
    let mut s = saving(id, true);
    s.hex.native_recorder = None;
    let session = s.live.as_mut().unwrap().session.as_mut().unwrap();
    session.parts[0].duration_ms = 60_000;
    session.parts.push(Part {
        id: "1765262500000-8".into(),
        started_ms: STARTED_MS as i64 + 100_000,
        duration_ms: 12_000,
    });
    assert_eq!(Act::Highlight.perform(&mut s, id), Some(Ok(())));
    say(&s, 5, "First part");
    say(&s, 60, "Recording resumed");
    say(&s, 62, "Second part");
    let mut rt = Runtime::new(s, transcript, (600.0, 400.0), Env::new(true, 1.0));
    rt.frame(0.0);
    assert_eq!(marked(&rt), ["Second part"]);

    rt.update(|s, _| say(s, 71, "Arrived later"));
    rt.frame(0.1);
    assert_eq!(marked(&rt), ["Arrived later"]);
}

#[test]
fn nub_controls_one_meeting_from_start_to_stop() {
    let name = "ui::live::recording_control::nub::tests::highlighting::nub_controls_one_meeting_from_start_to_stop";
    if isolated_process::run("SIDENOTE_NUB_MEETING_TEST", name, |_| {}) {
        return;
    }
    let mut s = recording(false);
    s.live = None;
    crate::ui::hex::notes_stop_tests::set_listener_ready(&mut s, true);
    let (_, id) = s.test_pending_start();
    let at = chrono::Utc::now().timestamp_millis();
    let part = format!("{at}-7");
    let folder = core::meetings_dir().join(&part);
    std::fs::create_dir_all(&folder).unwrap();
    let manifest =
        serde_json::json!({"status": "complete", "created_at_ms": at, "duration_ms": 60_000});
    std::fs::write(folder.join("manifest.json"), manifest.to_string()).unwrap();
    s.hex.native_recorder = Some(Arc::new(Recorder {
        stopped: true.into(),
        starts: Some((part.clone(), at as u64)),
        ..Default::default()
    }));
    let until = |s: &mut State, ready: &dyn Fn(&State) -> bool| {
        while !ready(s) {
            let event = s.events_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            s.apply_event(event);
        }
    };

    s.hex_record_start();
    until(&mut s, &|s| {
        face(s, false).is_some_and(|face| face.off.is_none() && !face.busy)
    });
    let shown = face(&s, false).unwrap();
    assert_eq!(shown.meeting.as_deref(), Some(id.as_str()));
    assert_eq!(shown.status, RecordingStatus::Recording);

    assert_eq!(Act::Highlight.perform(&mut s, &id), Some(Ok(())));
    assert_eq!(Act::Pause.perform(&mut s, &id), Some(Ok(())));
    assert_eq!(face(&s, false).unwrap().status, RecordingStatus::Paused);
    assert_eq!(Act::Highlight.perform(&mut s, &id), Some(Ok(())));
    assert_eq!(Act::Resume.perform(&mut s, &id), Some(Ok(())));
    let status = face(&s, false).unwrap().status;
    assert_eq!(status, RecordingStatus::Recording);
    assert_eq!(Act::Stop.perform(&mut s, &id), Some(Ok(())));
    until(&mut s, &|s| {
        let live = s.live.as_ref();
        live.is_none_or(|live| live.generate_after_pause || live.phase == Phase::Making)
    });
    assert!(!s.native_recording_active());

    let root = core::state_dir();
    let meeting = meeting_parts::read(&root, &id).unwrap().unwrap();
    let parts: Vec<_> = meeting.parts.iter().map(|part| part.id.as_str()).collect();
    assert_eq!(parts, [part.as_str()], "pausing keeps one recording");
    let highlights = saved(&id);
    assert_eq!(highlights.len(), 2);
    assert!(highlights.iter().all(|highlight| highlight.part == part));
    assert!(highlights[0].offset_ms <= highlights[1].offset_ms);
    isolated_process::acknowledge_pass();
}
