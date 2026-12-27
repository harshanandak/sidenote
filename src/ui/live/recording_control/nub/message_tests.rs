//! The one short message beside the time.
use super::*;
use sidenote::core::note_pictures::NotePicturesStore;

fn drawn(nub: Nub) -> Runtime<Nub> {
    let mut rt = Runtime::new(nub, view, (320.0, 160.0), Env::new(true, 1.0));
    rt.frame(0.0);
    rt
}

fn message(rt: &Runtime<Nub>) -> Option<String> {
    let elements = rt.elements();
    let mut shown = elements
        .iter()
        .filter(|element| !element.exiting)
        .filter(|element| element.key.as_deref() == Some("meeting-nub-message"));
    let message = shown.next().and_then(|element| element.text.clone());
    assert!(shown.next().is_none(), "one message at a time");
    message
}

#[test]
fn failed_saving_keeps_the_saved_time_and_warns_on_the_pill() {
    let _scoped = crate::test_paths::scoped();
    let mut s = recording(false);
    s.hex.native_recorder = Some(Arc::new(Recorder {
        saving: Some((7000, true)),
        ..Default::default()
    }));
    let snapshot = s.native_live_snapshot().unwrap();
    s.apply_native_live(snapshot);
    assert_eq!(
        s.notice.as_deref(),
        Some("Audio is not being saved. Stop and start a new recording.")
    );
    let look = face(&s, false).unwrap();
    assert_eq!(look.time, "00:07");
    let (mut nub, _dir) = nub(RecordingStatus::Recording);
    nub.turn(Some(look));
    assert_eq!(
        message(&drawn(nub)).as_deref(),
        Some("Audio not saving. Stop and restart.")
    );
}

#[test]
fn nub_says_the_microphone_is_silent_until_sound_returns() {
    let recorder = Arc::new(Recorder::default());
    let mut s = recording(false);
    s.hex.native_recorder = Some(recorder.clone());
    let mut look = |silent: bool| {
        recorder.silent.store(silent, Ordering::SeqCst);
        s.hex.native_live = s.native_live_snapshot();
        face(&s, false).unwrap()
    };
    let silent = look(true);
    assert!(silent.silent);
    let sound = look(false);
    assert!(!sound.silent);

    let (mut nub, _dir) = nub(RecordingStatus::Recording);
    nub.turn(Some(silent));
    let mut rt = drawn(nub);
    assert_eq!(message(&rt).as_deref(), Some("Mic is silent"));
    let words = element(&rt, "meeting-nub-message");
    assert_eq!(words.text_color, Some(shade("#e3aa55")));
    let label = element(&rt, KEY).label.unwrap();
    assert!(label.ends_with("Mic is silent"), "{label}");
    rt.update(|nub, _| nub.turn(Some(sound)));
    rt.frame(0.1);
    assert_eq!(message(&rt), None);
}

#[test]
fn nub_ignores_a_silent_microphone_while_paused() {
    let recorder = Arc::new(Recorder {
        silent: true.into(),
        paused: true.into(),
        ..Default::default()
    });
    let mut s = recording(true);
    s.hex.native_recorder = Some(recorder);
    s.hex.native_live = s.native_live_snapshot();
    assert!(!face(&s, false).unwrap().silent);
}

#[test]
fn nub_shows_a_refusal_before_a_silent_microphone() {
    let (mut nub, _dir) = nub(RecordingStatus::Recording);
    nub.face.silent = true;
    nub.fail(Act::Pause, None);
    let rt = drawn(nub);
    assert_eq!(message(&rt).as_deref(), Some("Couldn\u{2019}t pause"));
}

fn stops(rt: &Runtime<Nub>) -> Vec<String> {
    rt.elements()
        .into_iter()
        .filter(|element| element.role == "button")
        .filter_map(|element| element.label)
        .filter(|label| label.starts_with("Stop"))
        .collect()
}

#[test]
fn nub_shows_only_the_screen_recordings_stop_while_marking() {
    for status in [RecordingStatus::Recording, RecordingStatus::Paused] {
        for open in [false, true] {
            for left in [false, true] {
                let (mut nub, _dir) = nub(status);
                nub.inside = open;
                nub.spot.left = left;
                nub.face.mark = Some(MarkScreen::Recording("0:42".into()));
                let mut rt = drawn(nub);
                assert_eq!(element(&rt, KEY).rect[3], 38.0);
                assert_eq!(message(&rt).as_deref(), Some("Screen 0:42"));
                assert_eq!(stops(&rt), ["Stop marking the screen"]);
                rt.click("meeting-nub-stop-marking");
                let asked = rt.state.asked.as_ref().map(|asked| asked.act);
                assert_eq!(asked, Some(Act::StopMark));
                assert!(rt.elements().iter().all(|element| !element.focused));
            }
        }
    }
}

#[test]
fn nub_says_saving_until_the_pictures_are_saved() {
    let (mut nub, _dir) = nub(RecordingStatus::Recording);
    nub.face.mark = Some(MarkScreen::Finishing);
    let mut rt = drawn(nub);
    assert_eq!(message(&rt).as_deref(), Some("Saving\u{2026}"));
    assert!(stops(&rt).is_empty());
    rt.update(|nub, _| nub.inside = true);
    rt.frame(0.1);
    assert!(element(&rt, "meeting-nub-mark").disabled);
    assert_eq!(stops(&rt), ["Stop"]);
    rt.update(|nub, _| {
        nub.inside = false;
        nub.turn(Some(sample(RecordingStatus::Recording)));
    });
    rt.frame(0.2);
    assert_eq!(message(&rt), None);
}

#[test]
fn nub_silent_microphone_comes_before_marking_and_saving() {
    for mark in [MarkScreen::Recording("0:42".into()), MarkScreen::Finishing] {
        let (mut nub, _dir) = nub(RecordingStatus::Recording);
        nub.face.mark = Some(mark);
        nub.face.silent = true;
        assert_eq!(message(&drawn(nub)).as_deref(), Some("Mic is silent"));
    }
}

#[test]
fn nub_starts_and_stops_marking_through_the_app() {
    let mut s = recording(false);
    assert_eq!(Act::Mark.perform(&mut s, "nub-meeting"), None, "no Hex");
    s.config.features.annotations = true;
    s.hex.status = Some(Ok(crate::ui::ask_switch_tests::hex_engine_recording()));
    s.annotation_recording_available(true);
    assert_eq!(Act::Mark.perform(&mut s, "earlier-meeting"), None);
    assert!(!s.annotation_record_busy());
    assert_eq!(Act::Mark.perform(&mut s, "nub-meeting"), Some(Ok(())));
    assert!(s.annotation_record_busy());

    s.annotation_capture_fixture(Some(42_000));
    let shown = face(&s, false).unwrap();
    assert_eq!(shown.marking(), Some("0:42"));
    let stop = Act::StopMark.perform(&mut s, "nub-meeting");
    assert_eq!(stop, Some(Ok(())));
    assert_eq!(s.annotation_capture_requests(), [true]);
}

#[test]
fn nub_marking_belongs_to_the_live_meeting_whatever_page_is_open() {
    let personal = "personal:11111111-2222-4333-8444-555555555555";
    for page in [None, Some("other-meeting"), Some(personal)] {
        let dir = tempfile::tempdir().unwrap();
        let mut s = recording(false);
        s.store = sidenote::core::StateStore::new(dir.path().to_path_buf());
        s.config.features.annotations = true;
        s.hex.status = Some(Ok(crate::ui::ask_switch_tests::hex_engine_recording()));
        s.annotation_recording_available(true);
        s.live_open = false;
        s.selected = page.map(str::to_owned);
        assert_eq!(Act::Mark.perform(&mut s, "nub-meeting"), Some(Ok(())));

        let links = NotePicturesStore::new(dir.path().to_path_buf());
        while links.load().unwrap().waiting().is_none() {
            s.events_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        }
        let links = links.load().unwrap();
        assert_eq!(links.waiting().unwrap().note_id, "meeting:nub-meeting");
        assert_eq!(s.selected.as_deref(), page, "the page stays open");
    }
}

#[test]
fn nub_refused_marking_shows_as_failed() {
    let recording = Some(MarkScreen::Recording("0:42".into()));
    for (act, mark, words) in [
        (
            Act::Mark,
            Some(MarkScreen::Start),
            "Couldn\u{2019}t mark the screen",
        ),
        (Act::StopMark, recording, "Couldn\u{2019}t stop marking"),
        (
            Act::StopMark,
            Some(MarkScreen::Start),
            "Couldn\u{2019}t save the pictures",
        ),
    ] {
        let (mut nub, _dir) = nub(RecordingStatus::Recording);
        press(&mut nub, act);
        nub.hear(act, Some(Ok(())));
        let mut refused = sample(RecordingStatus::Recording);
        refused.mark = mark;
        refused.mark_error = Some("Hex did not answer.".into());
        nub.turn(Some(refused));
        let said = nub.said.as_ref().unwrap();
        assert_eq!(said.text, words);
        assert_eq!(said.reason.as_deref(), Some("Hex did not answer."));
        assert_eq!(message(&drawn(nub)).as_deref(), Some(words));
    }
}

#[test]
fn nub_draws_and_clears_computer_silence_with_microphone_first() {
    let recorder = Arc::new(Recorder::default());
    let mut s = recording(false);
    s.hex.native_recorder = Some(recorder.clone());
    let mut look = |mic: bool, computer: bool| {
        recorder.silent.store(mic, Ordering::SeqCst);
        recorder.computer_silent.store(computer, Ordering::SeqCst);
        s.hex.native_live = s.native_live_snapshot();
        face(&s, false).unwrap()
    };
    let (mut nub, _dir) = nub(RecordingStatus::Recording);
    nub.turn(Some(look(true, true)));
    let mut rt = drawn(nub);
    assert_eq!(message(&rt).as_deref(), Some("Mic is silent"));
    let computer = look(false, true);
    rt.update(|nub, _| nub.turn(Some(computer)));
    rt.frame(0.1);
    assert_eq!(
        message(&rt).as_deref(),
        Some("No computer sound for 5 minutes")
    );
    assert_eq!(
        element(&rt, "meeting-nub-message").text_color,
        Some(shade("#e3aa55"))
    );
    let clear = look(false, false);
    rt.update(|nub, _| nub.turn(Some(clear)));
    rt.frame(0.2);
    assert_eq!(message(&rt), None);
}
