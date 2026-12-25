use super::*;

const NOW: Session = Session(7);
const OLD: Session = Session(6);
const DISPLAY: SourceId = SourceId(1);
const EDITOR: SourceId = SourceId(2);

fn note(id: &str) -> Destination {
    Destination::Note(id.into())
}

fn sources() -> Vec<Source> {
    let source = |id, kind, label: &str, bounds| Source {
        id,
        kind,
        label: label.into(),
        bounds,
    };
    let bounds = RectPx {
        x: 0,
        y: 0,
        w: 1920,
        h: 1080,
    };
    vec![
        source(DISPLAY, Kind::Display, "Display 1", Some(bounds)),
        source(EDITOR, Kind::Window, "Editor", None),
    ]
}

fn listed() -> Event {
    Event::Sources {
        sources: sources(),
        mic_block: None,
    }
}

fn clip() -> Clip {
    Clip {
        capture_id: "demo-1".into(),
        video: "demo-1.mp4".into(),
        duration_ms: 65_000,
        pictures: Vec::new(),
        marks: Vec::new(),
        comments: Vec::new(),
    }
}

fn committed(note: Destination) -> Event {
    Event::Committed {
        note,
        clip: clip(),
        warning: None,
    }
}

fn fault(kept: Kept) -> Event {
    Event::Fault {
        reason: "It broke.".into(),
        kept,
    }
}

fn press(machine: &mut Machine, action: Press) -> Result<Option<Order>, String> {
    let revision = machine.view().revision;
    machine.press(revision, action, NOW).map(|step| step.order)
}

fn send(machine: &mut Machine, event: Event) -> Option<Order> {
    machine.event(NOW, event).order
}

fn refused(machine: &mut Machine, revision: u64, action: Press) -> String {
    let before = machine.view().clone();
    let error = machine.press(revision, action, Session(99)).unwrap_err();
    assert_eq!(machine.view(), &before, "a refused press changes nothing");
    assert!(!error.is_empty());
    error
}

fn choosing(to: Destination) -> Machine {
    let mut machine = Machine::new(Ok(()));
    let order = press(&mut machine, Press::Choose(to)).unwrap();
    assert_eq!(order, Some(Order::List(NOW)));
    send(&mut machine, listed());
    machine
}

fn starting(to: Destination, mic: bool) -> Machine {
    let mut machine = choosing(to);
    press(&mut machine, Press::Record(EDITOR, mic)).unwrap();
    machine
}

fn recording(to: Destination, mic: bool) -> Machine {
    let mut machine = starting(to, mic);
    send(&mut machine, Event::FirstSample);
    if mic {
        send(&mut machine, Event::Mic(true));
        assert!(machine.view().mic_live);
    }
    machine
}

fn saving(to: Destination) -> Machine {
    let mut machine = recording(to, false);
    press(&mut machine, Press::Stop).unwrap();
    send(&mut machine, Event::Closed);
    machine
}

fn failed(machine: &Machine) -> (&str, &Kept) {
    match &machine.view().state {
        State::Failed { reason, kept } => (reason, kept),
        other => panic!("expected a failure, got {other:?}"),
    }
}

#[test]
fn whole_recording_matches_the_scene_script() {
    let mut fake = Fake::recording();
    let mut machine = Machine::new(Ok(()));
    assert_eq!(machine.view(), fake.view());

    press(&mut machine, Press::Choose(note("demo-note"))).unwrap();
    send(&mut machine, listed());
    fake.press(0, Press::Choose(note("demo-note"))).unwrap();
    assert_eq!(machine.view(), fake.view());

    let order = press(&mut machine, Press::Record(EDITOR, false)).unwrap();
    let Some(Order::Begin(NOW, selection)) = order else {
        panic!("expected Begin, got {order:?}");
    };
    assert_eq!(selection.source.label, "Editor");
    fake.press(2, Press::Record(EDITOR, false)).unwrap();
    assert_eq!(machine.view(), fake.view());

    for event in [Event::FirstSample, Event::Progress(65_000)] {
        assert_eq!(send(&mut machine, event), None);
        assert!(fake.tick());
        assert_eq!(machine.view(), fake.view());
    }

    let order = press(&mut machine, Press::Stop).unwrap();
    assert_eq!(order, Some(Order::Stop(NOW)));
    fake.press(3, Press::Stop).unwrap();
    assert!(machine.view().stopping);
    assert_eq!(machine.view(), fake.view());

    send(&mut machine, Event::Closed);
    assert!(fake.tick());
    assert_eq!(machine.view(), fake.view());

    let order = send(&mut machine, Event::Finalized(clip()));
    let attach = Order::Attach(NOW, note("demo-note"), clip());
    assert_eq!(order, Some(attach));
    assert_eq!(machine.view(), fake.view(), "not saved before the commit");
    assert_eq!(send(&mut machine, Event::Finalized(clip())), None);

    send(&mut machine, committed(note("demo-note")));
    assert!(fake.tick());
    assert_eq!(machine.view(), fake.view());

    press(&mut machine, Press::Dismiss).unwrap();
    fake.press(6, Press::Dismiss).unwrap();
    assert_eq!(machine.view(), fake.view());
    assert!(!fake.tick());
}

#[test]
fn other_scene_scripts_match_the_rules() {
    let mut fake = Fake::cancelled();
    let mut machine = choosing(note("demo-note"));
    assert!(fake.tick());
    assert_eq!(machine.view(), fake.view());
    press(&mut machine, Press::Cancel).unwrap();
    assert!(fake.tick());
    assert_eq!(machine.view(), fake.view());

    let mut fake = Fake::fails_starting();
    let mut machine = starting(note("demo-note"), false);
    assert!(fake.tick() && fake.tick());
    assert_eq!(machine.view(), fake.view());
    let event = Event::Fault {
        reason: "That window closed. Choose another.".into(),
        kept: Kept::Nothing,
    };
    send(&mut machine, event);
    send(&mut machine, Event::Closed);
    assert!(fake.tick());
    assert_eq!(machine.view(), fake.view());
    press(&mut machine, Press::Dismiss).unwrap();
    assert!(fake.tick());
    assert_eq!(machine.view(), fake.view());
}

#[test]
fn fake_moves_only_on_press_and_tick() {
    let mut fake = Fake::recording();
    let first = fake.view().clone();
    for _ in 0..3 {
        assert!(!fake.poll());
    }
    assert!(fake.press(9, Press::Choose(Destination::NewNote)).is_err());
    assert_eq!(fake.view(), &first);
    fake.press(0, Press::Choose(Destination::NewNote)).unwrap();
    assert_ne!(fake.view(), &first);

    let mut done = Fake::new(first.clone(), []);
    assert!(done.press(0, Press::Dismiss).is_err());
    assert_eq!(done.view(), &first);
}

#[test]
fn cancel_works_only_while_choosing() {
    let mut machine = choosing(note("a"));
    press(&mut machine, Press::Cancel).unwrap();
    assert_eq!(machine.view().state, State::Idle);
    assert!(!machine.event(NOW, listed()).changed, "the session is over");

    for mut machine in [
        Machine::new(Ok(())),
        starting(note("a"), false),
        recording(note("a"), false),
        saving(note("a")),
    ] {
        let revision = machine.view().revision;
        refused(&mut machine, revision, Press::Cancel);
    }
}

#[test]
fn discard_waits_for_capture_to_close_and_files_to_go() {
    let mut machine = recording(note("a"), true);
    let order = press(&mut machine, Press::DiscardConfirmed).unwrap();
    assert_eq!(order, Some(Order::Discard(NOW)));
    assert!(machine.view().stopping);
    let revision = machine.view().revision;
    refused(&mut machine, revision, Press::DiscardConfirmed);
    assert_eq!(press(&mut machine, Press::Stop), Ok(None));

    send(&mut machine, Event::Closed);
    assert!(!machine.view().mic_live);
    assert!(matches!(machine.view().state, State::Recording { .. }));
    send(&mut machine, Event::Discarded);
    assert_eq!(machine.view().state, State::Idle);
    assert!(!machine.view().stopping);
}

#[test]
fn discard_that_cannot_clean_up_fails_with_a_recovery_id() {
    let mut machine = recording(note("a"), false);
    press(&mut machine, Press::DiscardConfirmed).unwrap();
    send(&mut machine, Event::Closed);
    send(&mut machine, fault(Kept::Recovery("left-1".into())));
    assert_eq!(failed(&machine).1, &Kept::Recovery("left-1".into()));
}

#[test]
fn only_a_confirmed_discard_of_a_running_recording_discards() {
    for mut machine in [choosing(note("a")), saving(note("a"))] {
        let revision = machine.view().revision;
        refused(&mut machine, revision, Press::DiscardConfirmed);
    }
}

#[test]
fn failure_while_choosing_or_starting_keeps_nothing() {
    let mut machine = choosing(note("a"));
    send(&mut machine, fault(Kept::Nothing));
    assert_eq!(failed(&machine), ("It broke.", &Kept::Nothing));
    press(&mut machine, Press::Choose(note("b"))).unwrap();

    let mut machine = starting(note("a"), false);
    assert_eq!(
        send(&mut machine, fault(Kept::Nothing)),
        Some(Order::Stop(NOW))
    );
    assert!(machine.view().stopping);
    assert!(matches!(machine.view().state, State::Starting(_)));
    send(&mut machine, Event::Closed);
    assert_eq!(failed(&machine), ("It broke.", &Kept::Nothing));
    assert!(!machine.view().stopping);
}

#[test]
fn failure_while_recording_waits_for_capture_to_close() {
    let mut machine = recording(note("a"), true);
    let order = send(&mut machine, fault(Kept::Recovery("part-1".into())));
    assert_eq!(order, Some(Order::Stop(NOW)));
    assert!(machine.view().stopping && machine.view().mic_live);
    assert_eq!(send(&mut machine, fault(Kept::Nothing)), None);
    send(&mut machine, Event::Closed);
    assert_eq!(
        failed(&machine),
        ("It broke.", &Kept::Recovery("part-1".into()))
    );
    assert!(!machine.view().mic_live);
}

#[test]
fn capture_that_closes_by_itself_is_still_saved() {
    let mut machine = recording(note("a"), false);
    send(&mut machine, Event::Warning("The window closed.".into()));
    send(&mut machine, Event::Closed);
    assert!(matches!(machine.view().state, State::Saving { .. }));
    send(&mut machine, Event::Finalized(clip()));
    send(&mut machine, committed(note("a")));
    let State::Saved { warning, .. } = &machine.view().state else {
        panic!("expected Saved");
    };
    assert_eq!(warning.as_deref(), Some("The window closed."));
    assert_eq!(machine.view().warning, None);
}

#[test]
fn stop_is_accepted_with_an_old_revision_and_safe_to_repeat() {
    let mut machine = starting(note("a"), false);
    let drawn = machine.view().revision;
    let first = machine.press(drawn, Press::Stop, NOW).unwrap();
    assert_eq!(first.order, Some(Order::Stop(NOW)));
    send(&mut machine, Event::FirstSample);
    assert_ne!(machine.view().revision, drawn);

    for event in [
        Event::Closed,
        Event::Finalized(clip()),
        committed(note("a")),
    ] {
        let before = machine.view().clone();
        let again = machine.press(drawn, Press::Stop, NOW).unwrap();
        assert!(!again.changed && again.order.is_none());
        assert_eq!(machine.view(), &before);
        send(&mut machine, event);
    }
    assert!(matches!(machine.view().state, State::Saved { .. }));
}

#[test]
fn stop_before_the_first_picture_fails_without_a_clip() {
    let mut machine = starting(note("a"), false);
    press(&mut machine, Press::Stop).unwrap();
    send(&mut machine, Event::Closed);
    assert_eq!(failed(&machine).1, &Kept::Nothing);
}

#[test]
fn stop_from_an_earlier_recording_does_not_stop_this_one() {
    let mut machine = recording(note("a"), false);
    let earlier = machine.view().revision;
    press(&mut machine, Press::DiscardConfirmed).unwrap();
    send(&mut machine, Event::Closed);
    send(&mut machine, Event::Discarded);
    let revision = machine.view().revision;
    refused(&mut machine, revision, Press::Stop);

    press(&mut machine, Press::Choose(note("b"))).unwrap();
    send(&mut machine, listed());
    press(&mut machine, Press::Record(EDITOR, false)).unwrap();
    refused(&mut machine, earlier, Press::Stop);
    let future = machine.view().revision + 1;
    refused(&mut machine, future, Press::Stop);
}

#[test]
fn late_events_from_an_older_session_change_nothing() {
    for mut machine in [
        choosing(note("a")),
        starting(note("a"), true),
        recording(note("a"), true),
        saving(note("a")),
    ] {
        let before = machine.view().clone();
        for event in [
            Event::Sources {
                sources: Vec::new(),
                mic_block: None,
            },
            Event::FirstSample,
            Event::Mic(false),
            Event::Progress(9_000),
            Event::Warning("Old.".into()),
            Event::Closed,
            Event::Finalized(clip()),
            committed(note("a")),
            Event::Discarded,
            fault(Kept::Nothing),
        ] {
            let step = machine.event(OLD, event);
            assert!(!step.changed && step.order.is_none());
            assert_eq!(machine.view(), &before);
        }
    }
}

#[test]
fn a_meeting_takes_the_microphone_and_the_clip_goes_on() {
    let mut machine = recording(note("a"), true);
    let revision = machine.view().revision;
    let step = machine.meeting(true);
    assert!(step.changed);
    assert_eq!(step.order, Some(Order::ReleaseMic(NOW)));
    assert!(machine.view().mic_live, "still open until reported closed");
    assert!(machine.view().warning.is_some());
    assert_eq!(machine.view().revision, revision);
    assert!(matches!(machine.view().state, State::Recording { .. }));

    assert!(!machine.meeting(true).changed);
    assert_eq!(send(&mut machine, Event::Mic(false)), None);
    assert!(!machine.view().mic_live);
    machine.meeting(false);
    let order = send(&mut machine, Event::Mic(true));
    assert_eq!(order, Some(Order::ReleaseMic(NOW)), "not taken back");
    assert!(machine.view().mic_live);

    press(&mut machine, Press::Stop).unwrap();
    send(&mut machine, Event::Closed);
    send(&mut machine, Event::Finalized(clip()));
    send(&mut machine, committed(note("a")));
    let State::Saved { warning, .. } = &machine.view().state else {
        panic!("expected Saved");
    };
    assert!(warning.is_some());
}

#[test]
fn a_microphone_that_opens_after_a_meeting_began_is_shown_and_released() {
    let mut machine = starting(note("a"), true);
    assert_eq!(machine.meeting(true).order, Some(Order::ReleaseMic(NOW)));
    assert!(!machine.view().mic_live);
    let step = machine.event(NOW, Event::Mic(true));
    assert!(step.changed && step.view.mic_live);
    assert_eq!(step.order, Some(Order::ReleaseMic(NOW)));
    let step = machine.event(NOW, Event::Mic(false));
    assert!(step.changed && !step.view.mic_live);
    assert_eq!(step.order, None);
}

#[test]
fn a_meeting_leaves_a_silent_recording_alone() {
    let mut machine = recording(note("a"), false);
    let step = machine.meeting(true);
    assert!(!step.changed && step.order.is_none());
    let order = send(&mut machine, Event::Mic(true));
    assert_eq!(order, Some(Order::ReleaseMic(NOW)), "nobody asked for it");
    assert!(machine.view().mic_live);
}

#[test]
fn a_meeting_blocks_the_microphone_while_choosing() {
    let mut machine = choosing(note("a"));
    let before = machine.view().revision;
    assert!(machine.meeting(true).changed);
    refused(&mut machine, before, Press::Record(EDITOR, false));
    let revision = machine.view().revision;
    refused(&mut machine, revision, Press::Record(EDITOR, true));
    machine.meeting(false);
    press(&mut machine, Press::Record(EDITOR, true)).unwrap();

    let mut machine = Machine::new(Ok(()));
    machine.meeting(true);
    press(&mut machine, Press::Choose(note("a"))).unwrap();
    send(&mut machine, listed());
    let revision = machine.view().revision;
    refused(&mut machine, revision, Press::Record(EDITOR, true));
}

#[test]
fn presses_that_are_not_available_yet_change_nothing() {
    let area = RectPx {
        x: 0,
        y: 0,
        w: 10,
        h: 10,
    };
    let mut machine = choosing(note("a"));
    let revision = machine.view().revision;
    refused(&mut machine, revision, Press::Area(DISPLAY, area));

    let mut machine = recording(note("a"), false);
    let revision = machine.view().revision;
    let can = &machine.view().can;
    assert!(!can.area && !can.pause && !can.marks && !can.comments);
    for action in [
        Press::Pause,
        Press::Resume,
        Press::Add(Shape::Pin([0.5, 0.5])),
        Press::Undo(MarkId(1)),
        Press::BeginComment(MarkId(1)),
        Press::EndComment(MarkId(1)),
    ] {
        refused(&mut machine, revision, action);
    }
}

#[test]
fn an_unsupported_computer_says_why() {
    let mut machine = Machine::new(Err("This needs Windows 11.".into()));
    let error = refused(&mut machine, 0, Press::Choose(note("a")));
    assert_eq!(error, "This needs Windows 11.");
}

#[test]
fn a_second_start_leaves_the_running_recording_alone() {
    for mut machine in [
        starting(note("a"), false),
        recording(note("a"), false),
        saving(note("a")),
    ] {
        let revision = machine.view().revision;
        refused(&mut machine, revision, Press::Choose(note("b")));
        refused(&mut machine, revision, Press::Record(DISPLAY, false));
    }
}

#[test]
fn the_destination_stays_the_one_chosen() {
    let mut machine = choosing(note("a"));
    let revision = machine.view().revision;
    refused(&mut machine, revision, Press::Choose(note("b")));

    let mut machine = saving(note("a"));
    let order = send(&mut machine, Event::Finalized(clip()));
    assert_eq!(order, Some(Order::Attach(NOW, note("a"), clip())));
    send(&mut machine, committed(note("b")));
    assert_eq!(failed(&machine).1, &Kept::Playable(clip()));
}

#[test]
fn saved_names_the_real_note_and_only_after_the_commit() {
    let mut machine = saving(Destination::NewNote);
    send(&mut machine, committed(note("made")));
    assert!(matches!(machine.view().state, State::Saving { .. }));
    send(&mut machine, Event::Finalized(clip()));
    send(&mut machine, committed(note("made")));
    let State::Saved { note: saved, .. } = &machine.view().state else {
        panic!("expected Saved");
    };
    assert_eq!(saved, &note("made"));

    let mut machine = saving(Destination::NewNote);
    send(&mut machine, Event::Finalized(clip()));
    send(&mut machine, committed(Destination::NewNote));
    assert_eq!(failed(&machine).1, &Kept::Playable(clip()));
}

#[test]
fn a_failed_attachment_is_retried_without_recording_again() {
    let mut machine = saving(note("a"));
    send(&mut machine, Event::Finalized(clip()));
    send(&mut machine, fault(Kept::Playable(clip())));
    let revision = machine.view().revision;
    refused(&mut machine, revision, Press::Choose(note("b")));
    assert_eq!(
        press(&mut machine, Press::RetryAttach),
        Ok(Some(Order::Attach(NOW, note("a"), clip())))
    );
    send(&mut machine, committed(note("a")));
    assert!(matches!(machine.view().state, State::Saved { .. }));

    let mut machine = saving(note("a"));
    send(&mut machine, fault(Kept::Recovery("part-1".into())));
    let revision = machine.view().revision;
    refused(&mut machine, revision, Press::RetryAttach);
}

#[test]
fn revision_follows_choices_and_actions_but_not_time() {
    let mut machine = choosing(note("a"));
    let old = machine.view().revision;
    assert!(!machine.event(NOW, listed()).changed);
    assert_eq!(machine.view().revision, old);
    let fewer = Event::Sources {
        sources: sources().split_off(1),
        mic_block: None,
    };
    send(&mut machine, fewer);
    assert_ne!(machine.view().revision, old);
    refused(&mut machine, old, Press::Record(DISPLAY, false));
    let revision = machine.view().revision;
    refused(&mut machine, revision, Press::Record(DISPLAY, false));

    press(&mut machine, Press::Record(EDITOR, false)).unwrap();
    send(&mut machine, Event::FirstSample);
    let revision = machine.view().revision;
    assert!(machine.event(NOW, Event::Progress(2_000)).changed);
    assert!(!machine.event(NOW, Event::Progress(1_000)).changed);
    assert_eq!(machine.view().revision, revision);
    let State::Recording { elapsed_ms, .. } = machine.view().state else {
        panic!("expected Recording");
    };
    assert_eq!(elapsed_ms, 2_000);
}

#[test]
fn bundle_round_trips_annotations_and_rejects_traversal() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join(bundle::BUNDLE);
    std::fs::create_dir(&folder).unwrap();
    let mut clip = bundle::fixture(&folder);
    let png = folder.join("key-1.png");
    let audio = folder.join("note-1.wav");
    bundle::write_new(&png, b"\x89PNG\r\n\x1a\nframe").unwrap();
    bundle::write_new(&audio, b"RIFFvoice").unwrap();
    clip.pictures = vec![Picture { at_ms: 4_000, png }];
    clip.marks = vec![
        Mark {
            id: MarkId(10),
            start_ms: 4_000,
            end_ms: 5_000,
            shape: Shape::Ink(vec![[0.1, 0.1], [0.2, 0.3]]),
            picture: Some(0),
        },
        Mark {
            id: MarkId(11),
            start_ms: 6_000,
            end_ms: 7_000,
            shape: Shape::Highlight([0.2, 0.2, 0.8, 0.6]),
            picture: Some(0),
        },
        Mark {
            id: MarkId(12),
            start_ms: 8_000,
            end_ms: 8_500,
            shape: Shape::Pin([0.5, 0.5]),
            picture: None,
        },
    ];
    clip.comments = vec![Comment {
        mark: MarkId(11),
        start_ms: 6_200,
        end_ms: 6_900,
        audio,
    }];
    bundle::finish(&folder, &clip, 1_800_000_000_000, Kind::Window).unwrap();
    let (_, loaded) = bundle::read_clip(&folder, &clip.capture_id).unwrap();
    assert_eq!(loaded, clip);

    let manifest = folder.join("annotation.json");
    let mut bad: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&manifest).unwrap()).unwrap();
    bad["annotation"]["keyframes"][0]["file"] = "../escape.png".into();
    std::fs::write(&manifest, bad.to_string()).unwrap();
    assert!(bundle::read_clip(&folder, &clip.capture_id).is_err());
}

#[test]
fn bundle_rejects_invalid_coordinates_references_and_traversal() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join(bundle::BUNDLE);
    std::fs::create_dir(&folder).unwrap();
    let mut base = bundle::fixture(&folder);
    let png = folder.join("frame-1.png");
    let audio = folder.join("comment-1.wav");
    bundle::write_new(&png, b"\x89PNG\r\n\x1a\nsynthetic").unwrap();
    bundle::write_new(&audio, b"RIFFsynthetic").unwrap();
    base.pictures = vec![Picture { at_ms: 10000, png }];
    base.marks = vec![
        Mark {
            id: MarkId(1),
            start_ms: 10000,
            end_ms: 12000,
            shape: Shape::Highlight([0.2, 0.3, 0.4, 0.5]),
            picture: Some(0),
        },
        Mark {
            id: MarkId(2),
            start_ms: 15000,
            end_ms: 17000,
            shape: Shape::Ink(vec![[0.1, 0.2], [0.5, 0.6]]),
            picture: Some(0),
        },
    ];
    base.comments = vec![Comment {
        mark: MarkId(2),
        start_ms: 15500,
        end_ms: 16500,
        audio,
    }];

    let mut bad_nan = base.clone();
    bad_nan.marks[0].shape = Shape::Pin([f32::NAN, 0.5]);
    assert!(bundle::finish(&folder, &bad_nan, 1, Kind::Window).is_err());

    let mut bad_range = base.clone();
    bad_range.marks[0].shape = Shape::Highlight([0.0, 0.0, 1.5, 0.5]);
    assert!(bundle::finish(&folder, &bad_range, 1, Kind::Window).is_err());

    let mut bad_pic = base.clone();
    bad_pic.marks[0].picture = Some(5);
    assert!(bundle::finish(&folder, &bad_pic, 1, Kind::Window).is_err());

    let mut bad_time = base.clone();
    bad_time.marks[0].end_ms = bad_time.marks[0].start_ms - 1;
    assert!(bundle::finish(&folder, &bad_time, 1, Kind::Window).is_err());

    let mut bad_empty_ink = base.clone();
    bad_empty_ink.marks[1].shape = Shape::Ink(vec![]);
    assert!(bundle::finish(&folder, &bad_empty_ink, 1, Kind::Window).is_err());

    let mut bad_comment = base.clone();
    bad_comment.comments[0].mark = MarkId(99);
    assert!(bundle::finish(&folder, &bad_comment, 1, Kind::Window).is_err());

    let mut bad_traversal = base.clone();
    bad_traversal.pictures[0].png = folder.join("../outside.png");
    assert!(bundle::finish(&folder, &bad_traversal, 1, Kind::Window).is_err());

    let mut bad_audio_traversal = base.clone();
    bad_audio_traversal.comments[0].audio = folder.join("../outside.wav");
    assert!(bundle::finish(&folder, &bad_audio_traversal, 1, Kind::Window).is_err());

    let mut bad_ext = base;
    let txt = folder.join("frame-1.txt");
    bundle::write_new(&txt, b"not png").unwrap();
    bad_ext.pictures[0].png = txt;
    assert!(bundle::finish(&folder, &bad_ext, 1, Kind::Window).is_err());
}

#[cfg(unix)]
#[test]
fn bundle_rejects_symlinked_media() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join(bundle::BUNDLE);
    std::fs::create_dir(&folder).unwrap();
    let outside = temp.path().join("outside.png");
    bundle::write_new(&outside, b"\x89PNG\r\n\x1a\nsynthetic").unwrap();
    let mut clip = bundle::fixture(&folder);
    let link = folder.join("frame-1.png");
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    clip.pictures = vec![Picture {
        at_ms: 1000,
        png: link,
    }];
    assert!(bundle::finish(&folder, &clip, 1, Kind::Window).is_err());
}
