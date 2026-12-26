//! The open bar and what its buttons do.
use super::super::bar::palette;
use super::*;

fn opened(status: RecordingStatus) -> (Nub, tempfile::TempDir) {
    let (mut nub, dir) = nub(status);
    nub.inside = true;
    (nub, dir)
}

fn drawn(nub: Nub, dark: bool, scale: f32) -> Runtime<Nub> {
    let mut rt = Runtime::new(nub, view, (320.0, 160.0), Env::new(dark, scale));
    rt.frame(0.0);
    rt
}

fn has(rt: &Runtime<Nub>, key: &str) -> bool {
    rt.elements()
        .iter()
        .any(|element| element.key.as_deref() == Some(key))
}

/// Runs the app until the recorder has answered the Stop on its way.
fn settle_stop(s: &mut State) {
    while s.hex_stop_pending() {
        let event = s.events_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        s.apply_event(event);
    }
}

#[test]
fn nub_bar_looks_the_same_in_every_theme_scale_and_place() {
    for dark in [false, true] {
        for scale in [1.0, 1.5] {
            for (left, height) in [(false, 0.0), (false, 1.0), (true, 0.0), (true, 1.0)] {
                let context = format!("dark={dark} scale={scale} left={left} at {height}");
                let (mut nub, _dir) = opened(RecordingStatus::Recording);
                nub.spot.left = left;
                nub.spot.height = height;
                let rt = drawn(nub, dark, scale);
                let bar = element(&rt, KEY);
                assert_eq!(bar.rect[3], 38.0, "{context}");
                assert_eq!(bar.radius, 19.0, "{context}");
                assert_eq!(bar.fill, shade("#1e1e1c"), "{context}");
                assert_eq!(bar.border_color, Some(shade("#3d3d39")), "{context}");
                let time = element(&rt, "meeting-nub-time");
                assert_eq!(time.text_color, Some(palette().ink), "{context}");
                for key in ["meeting-nub-pause", "meeting-nub-stop"] {
                    let [x, _, w, h] = element(&rt, key).rect;
                    assert_eq!([w, h], [28.0, 28.0], "{context}");
                    assert!(x > bar.rect[0], "{context}");
                    assert!(x + w < bar.rect[0] + bar.rect[2], "{context}");
                }
            }
        }
    }
}

#[test]
fn nub_opens_without_moving_the_wave_or_the_time() {
    for (left, height) in [(false, 0.0), (false, 1.0), (true, 0.0), (true, 1.0)] {
        let place = |open: bool| {
            let (mut nub, _dir) = nub(RecordingStatus::Recording);
            nub.spot.left = left;
            nub.spot.height = height;
            nub.inside = open;
            let rt = drawn(nub, true, 1.0);
            let pill = element(&rt, KEY).rect;
            let time = element(&rt, "meeting-nub-time").rect;
            let edge = if left { pill[0] } else { pill[0] + pill[2] };
            [time[0] - edge, time[1], edge, pill[1] + pill[3] / 2.0]
        };
        let (closed, open) = (place(false), place(true));
        for (was, is) in closed.iter().zip(open) {
            assert!((was - is).abs() <= 1.0, "left={left} {closed:?} {open:?}");
        }
    }
}

#[test]
fn nub_opens_after_a_short_rest_and_closes_after_leaving() {
    let (nub, _dir) = nub(RecordingStatus::Recording);
    let mut rt = drawn(nub, true, 1.0);
    let [x, y, w, h] = element(&rt, KEY).rect;
    rt.pointer_move(x + w / 2.0, y + h / 2.0);
    rt.frame(0.05);
    assert!(!rt.state.open(), "passing over it");
    rt.frame(0.5);
    rt.frame(0.6);
    assert!(rt.state.open());
    assert!(has(&rt, "meeting-nub-stop"));
    rt.pointer_leave();
    rt.frame(0.05);
    assert!(rt.state.open(), "just left");
    rt.frame(1.2);
    rt.frame(1.3);
    assert!(!rt.state.open());
    assert!(!has(&rt, "meeting-nub-stop"));
}

#[test]
fn nub_buttons_are_named_and_never_take_focus() {
    for key in ["meeting-nub-pause", "meeting-nub-mark", "meeting-nub-stop"] {
        let (nub, _dir) = opened(RecordingStatus::Recording);
        let mut rt = drawn(nub, true, 1.0);
        let button = element(&rt, key);
        assert_eq!(button.role, "button");
        assert!(button.label.is_some(), "{key}");
        rt.click(key);
        assert!(rt.state.asked.is_some(), "{key}");
        assert!(rt.elements().iter().all(|element| !element.focused));
    }
}

#[test]
fn nub_shows_the_controls_that_fit_the_meeting() {
    for (status, shown, hidden) in [
        (RecordingStatus::Recording, "pause", "resume"),
        (RecordingStatus::Unknown, "pause", "resume"),
        (RecordingStatus::Paused, "resume", "pause"),
    ] {
        let (nub, _dir) = opened(status);
        let rt = drawn(nub, true, 1.0);
        assert!(has(&rt, &format!("meeting-nub-{shown}")), "{status:?}");
        assert!(!has(&rt, &format!("meeting-nub-{hidden}")), "{status:?}");
        assert_eq!(rt.find_all_by_role("button", "Stop").len(), 1);
    }
    let (mut nub, _dir) = opened(RecordingStatus::Paused);
    nub.face.stopping = true;
    let rt = drawn(nub, true, 1.0);
    assert!(!has(&rt, "meeting-nub-stop"));
    let words = element(&rt, "meeting-nub-message").text;
    assert_eq!(words.as_deref(), Some("Stopping\u{2026}"));
}

#[test]
fn nub_button_that_is_off_says_why() {
    let why = "No built-in recording is active.";
    let (mut nub, _dir) = opened(RecordingStatus::Recording);
    nub.face.off = Some(why);
    let rt = drawn(nub, true, 1.0);
    for key in ["meeting-nub-pause", "meeting-nub-stop"] {
        assert!(element(&rt, key).disabled, "{key}");
    }
    let panel = element(&rt, "meeting-nub-panel");
    assert_eq!(panel.label.as_deref(), Some(why));
}

#[test]
fn nub_drag_from_a_button_is_never_a_press() {
    let (nub, _dir) = opened(RecordingStatus::Recording);
    let mut rt = drawn(nub, true, 1.0);
    let [x, y, w, h] = element(&rt, "meeting-nub-stop").rect;
    let (x, y) = (x + w / 2.0, y + h / 2.0);
    for (dx, dy) in [(20.0, 0.0), (0.0, 20.0)] {
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_move(x + dx, y + dy);
        rt.pointer_up(x + dx, y + dy);
        rt.frame(0.0);
        assert!(rt.state.asked.is_none(), "moved by {dx}, {dy}");
        assert!(rt.state.grab.is_none());
    }
    rt.click("meeting-nub-stop");
    let asked = rt.state.asked.as_ref().map(|asked| asked.act);
    assert_eq!(asked, Some(Act::Stop));
}

#[test]
fn nub_press_for_an_old_meeting_does_nothing() {
    for (paused, act) in [(false, Act::Pause), (true, Act::Resume), (false, Act::Stop)] {
        let mut s = recording(paused);
        assert_eq!(act.perform(&mut s, "earlier-meeting"), None);
        assert_eq!(s.native_paused(), paused);
        assert!(!s.hex_stop_pending());
        assert_eq!(s.hex.error, None);
    }
    let mut s = recording(true);
    assert_eq!(Act::Pause.perform(&mut s, "nub-meeting"), None);
}

#[test]
fn nub_pause_and_resume_change_the_recording() {
    let mut s = recording(false);
    assert_eq!(Act::Pause.perform(&mut s, "nub-meeting"), Some(Ok(())));
    assert_eq!(face(&s, false).unwrap().status, RecordingStatus::Paused);
    assert_eq!(Act::Resume.perform(&mut s, "nub-meeting"), Some(Ok(())));
    let status = face(&s, false).unwrap().status;
    assert_eq!(status, RecordingStatus::Recording);
}

#[test]
fn nub_resumes_while_another_meetings_page_is_open_and_leaves_it_open() {
    let mut s = recording(false);
    s.selected = Some("other-meeting".into());
    assert_eq!(Act::Pause.perform(&mut s, "nub-meeting"), Some(Ok(())));
    assert_eq!(face(&s, false).unwrap().status, RecordingStatus::Paused);
    assert_eq!(Act::Resume.perform(&mut s, "nub-meeting"), Some(Ok(())));
    let status = face(&s, false).unwrap().status;
    assert_eq!(status, RecordingStatus::Recording);
    assert_eq!(s.selected.as_deref(), Some("other-meeting"));
    assert_eq!(s.hex.error, None);
}

#[test]
fn nub_refused_pause_and_resume_show_as_failed() {
    let why = "No built-in recording is active.";
    for (paused, act, words) in [
        (false, Act::Pause, "Couldn\u{2019}t pause"),
        (true, Act::Resume, "Couldn\u{2019}t resume"),
    ] {
        let mut s = recording_with(paused, true);
        let answer = act.perform(&mut s, "nub-meeting");
        assert_eq!(answer, Some(Err(Some(why.into()))));
        assert_eq!(s.native_paused(), paused);

        let (mut nub, _dir) = opened(face(&s, false).unwrap().status);
        press(&mut nub, act);
        assert!(nub.waiting());
        nub.hear(act, answer);
        assert!(!nub.waiting());
        let mut rt = drawn(nub, true, 1.0);
        let label = element(&rt, "meeting-nub-panel").label.unwrap();
        assert_eq!(label, format!("{words}. {why}"));
        rt.update(|nub, _| nub.inside = false);
        rt.frame(0.1);
        let shown = element(&rt, "meeting-nub-message").text;
        assert_eq!(shown.as_deref(), Some(words));
        assert!(rt.state.expire(10.0).is_some());
        assert!(rt.state.expire(10.0 + FAILED_FOR).is_none());
        assert!(rt.state.said.is_none());
    }
}

#[test]
fn nub_stop_ends_the_meeting_and_asks_for_its_notes() {
    let mut s = recording(false);
    let (let_stop, held_stop) = std::sync::mpsc::channel();
    s.hex.native_recorder = Some(Arc::new(Recorder {
        held_stop: Some(held_stop.into()),
        ..Default::default()
    }));
    assert_eq!(Act::Stop.perform(&mut s, "nub-meeting"), Some(Ok(())));
    assert!(face(&s, false).unwrap().stopping);
    let_stop.send(()).unwrap();
    let makes_notes = |s: &State| {
        let live = s.live.as_ref().unwrap();
        live.generate_after_pause || live.phase == Phase::Making
    };
    while !makes_notes(&s) {
        let event = s.events_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        s.apply_event(event);
    }
    assert!(!s.native_recording_active());
}

#[test]
fn nub_stop_refused_later_shows_as_failed() {
    let mut s = recording_with(false, true);
    let (mut nub, _dir) = nub(RecordingStatus::Recording);
    press(&mut nub, Act::Stop);
    nub.hear(Act::Stop, Act::Stop.perform(&mut s, "nub-meeting"));
    nub.turn(face(&s, false));
    assert!(nub.said.is_none(), "still stopping");
    settle_stop(&mut s);
    nub.turn(face(&s, false));
    let said = nub.said.as_ref().map(|said| said.text);
    assert_eq!(said, Some("Couldn\u{2019}t stop"));
}

#[test]
fn shortcut_stop_reports_the_late_refusal_with_the_pill_off() {
    let _scoped = crate::test_paths::scoped();
    let mut s = recording_with(false, true);
    s.config.meeting_icon_enabled = false;
    let mut tx = Tx::default();
    s.shortcut_stop(false, &mut tx);
    assert!(s.hex_stop_pending());
    assert!(!poll_feedback(&mut s, false, &mut tx));
    settle_stop(&mut s);
    assert!(poll_feedback(&mut s, false, &mut tx));
    assert_eq!(face(&s, false).unwrap().warning.as_deref(), s.hex.error);
    assert!(s.native_recording_active());
}

#[test]
fn nub_stop_bypasses_a_blocked_note_writer() {
    let _scoped = crate::test_paths::scoped();
    let mut s = recording(false);
    let _held_queue = s.capture_live_work();
    assert_eq!(Act::Stop.perform(&mut s, "nub-meeting"), Some(Ok(())));
    assert!(s.hex_stop_pending());
    settle_stop(&mut s);
    assert!(!s.native_recording_active());
}

#[test]
fn ended_capture_with_saved_progress_submits_one_stop() {
    let _scoped = crate::test_paths::scoped();
    let mut s = recording(false);
    let (release, held) = std::sync::mpsc::channel();
    let recorder = Arc::new(Recorder {
        ended: true,
        saving: Some((60000, true)),
        held_stop: Some(held.into()),
        ..Default::default()
    });
    s.hex.native_recorder = Some(recorder.clone());
    for _ in 0..2 {
        let snapshot = s.native_live_snapshot().unwrap();
        s.apply_native_live(snapshot);
        assert!(s.hex_stop_pending());
        assert_eq!(
            s.notice.as_deref(),
            Some("Recording stopped unexpectedly. Check the saved audio.")
        );
    }
    release.send(()).unwrap();
    settle_stop(&mut s);
    assert_eq!(recorder.stops.load(Ordering::SeqCst), 1);
}

#[test]
fn finishing_retains_saved_minute_on_all_clocks() {
    let _scoped = crate::test_paths::scoped();
    let mut s = recording(false);
    let (release, held) = std::sync::mpsc::channel();
    let recorder = Arc::new(Recorder {
        saving: Some((60000, true)),
        held_stop: Some(held.into()),
        ..Default::default()
    });
    s.hex.native_recorder = Some(recorder.clone());
    let clocks = |s: &State| {
        assert_eq!(face(s, false).unwrap().time, "01:00");
        assert_eq!(crate::ui::nav::recording_clock(s).as_deref(), Some("1:00"));
        let view = crate::ui::live::derive(s, Some("nub-meeting"));
        assert_eq!(view.elapsed.unwrap().as_secs(), 60);
    };
    clocks(&s);
    assert_eq!(Act::Stop.perform(&mut s, "nub-meeting"), Some(Ok(())));
    recorder.finishing.store(true, Ordering::SeqCst);
    clocks(&s);
    release.send(()).unwrap();
    settle_stop(&mut s);
}

#[test]
fn cpu_paints_every_row_of_the_resting_pill_and_open_bar() {
    use rune::render::cpu_boot::{Scene, Target, paint};

    for scale in [1.0, 1.25, 1.5] {
        for open in [false, true] {
            let (mut nub, _dir) = nub(RecordingStatus::Paused);
            nub.inside = open;
            let mut rt = Runtime::new(nub, view, (320.0, BAR), Env::new(true, scale));
            rt.set_renderer_kind(rune::RendererKind::Cpu);
            rt.frame(0.0);
            let [x, y, w, h] = element(&rt, KEY).rect;
            assert_eq!(h, if open { BAR } else { HEIGHT });
            let width = (320.0 * scale) as u32;
            let height = (BAR * scale).round() as u32;
            let scene = Scene::new(
                &rt.instances,
                &rt.text.atlas,
                &rt.images,
                (width, height),
                [0.0; 4],
            );
            let mut pixels = vec![0; (width * height * 4) as usize];
            paint(&scene, &mut Target::new(&mut pixels, width, height), 1).unwrap();
            let left = (x * scale).round() as usize;
            let right = ((x + w) * scale).round() as usize;
            for row in (y * scale).round() as usize..((y + h) * scale).round() as usize {
                let start = row * width as usize;
                let strip = &pixels[(start + left) * 4..(start + right) * 4];
                assert!(
                    strip.iter().skip(3).step_by(4).any(|alpha| *alpha != 0),
                    "empty row {row} at scale {scale}, open={open}"
                );
            }
        }
    }
}
