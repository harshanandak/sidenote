//! The one short message beside the time.
use super::*;

fn drawn(nub: Nub) -> Runtime<Nub> {
    let mut rt = Runtime::new(nub, view, (320.0, 160.0), Env::new(true, 1.0));
    rt.frame(0.0);
    rt
}

fn message(rt: &Runtime<Nub>) -> Option<String> {
    let elements = rt.elements();
    let mut shown = elements
        .iter()
        .filter(|element| element.key.as_deref() == Some("meeting-nub-message"));
    let message = shown.next().and_then(|element| element.text.clone());
    assert!(shown.next().is_none(), "one message at a time");
    message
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
