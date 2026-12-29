use super::bar::{shade, view};
use super::*;
use crate::ui::live::{Live, Phase};
use crate::ui::theme;
use rune::{Cx, El, ElementInfo, Env, Runtime, a11y, row};
use sidenote::core::meeting_parts::{Meeting, Part, Phase as SavedPhase};
use sidenote_recorder::{
    Availability, BackendKind, Levels, RecorderBackend, RecorderError, RecorderStatus, RecordingId,
    StartRequest, StopReport, warning::TrackWarning,
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

const PART: &str = "1765262400000-7";
const STARTED_MS: u64 = 1_765_262_400_000;

#[derive(Default)]
struct Recorder {
    ended: bool,
    finishing: AtomicBool,
    stops: std::sync::atomic::AtomicUsize,
    silent: AtomicBool,
    computer_silent: AtomicBool,
    saving: Option<(u64, bool)>,
    paused: AtomicBool,
    stopped: AtomicBool,
    refuses: bool,
    /// The recording a Start makes, and when it began.
    starts: Option<(String, u64)>,
    create_part: Option<std::sync::OnceLock<(String, u64)>>,
    /// A Stop waits here until the test lets it through.
    held_stop: Option<std::sync::Mutex<std::sync::mpsc::Receiver<()>>>,
}

impl Recorder {
    fn create_recording() -> (String, u64) {
        let at = chrono::Utc::now().timestamp_millis();
        let part = format!("{at}-7");
        let folder = core::meetings_dir().join(&part);
        std::fs::create_dir_all(&folder).unwrap();
        let manifest =
            serde_json::json!({"status": "complete", "created_at_ms": at, "duration_ms": 60_000});
        std::fs::write(folder.join("manifest.json"), manifest.to_string()).unwrap();
        (part, at as u64)
    }

    fn started_part(&self) -> Option<&(String, u64)> {
        self.starts
            .as_ref()
            .or_else(|| self.create_part.as_ref()?.get())
    }

    fn set(&self, flag: &AtomicBool, on: bool) -> Result<(), RecorderError> {
        if self.refuses {
            return Err(RecorderError::NotRecording);
        }
        flag.store(on, Ordering::SeqCst);
        Ok(())
    }
}

impl RecorderBackend for Recorder {
    fn capture_ended(&self, _: &RecordingId) -> bool {
        self.ended
    }
    fn saving_progress(&self, _: &RecordingId) -> Option<(u64, bool)> {
        self.saving
    }
    fn kind(&self) -> BackendKind {
        BackendKind::Native
    }

    fn availability(&self) -> Availability {
        Availability::Ready
    }

    fn start(&self, _: &StartRequest) -> Result<RecordingId, RecorderError> {
        if let Some(part) = &self.create_part {
            part.get_or_init(Self::create_recording);
        }
        let (id, _) = self.started_part().ok_or(RecorderError::Busy)?;
        self.set(&self.stopped, false)?;
        Ok(RecordingId::new(id.clone()).unwrap())
    }

    fn stop(&self, id: &RecordingId) -> Result<StopReport, RecorderError> {
        self.stops.fetch_add(1, Ordering::SeqCst);
        if let Some(held) = &self.held_stop {
            let _ = held.lock().unwrap().recv();
        }
        self.set(&self.stopped, true)?;
        Ok(StopReport {
            id: id.clone(),
            duration_ms: Some(self.saving.map_or(754_000, |(ms, _)| ms)),
            capture_interrupted: false,
            capture_unclosed: false,
            no_speech: false,
        })
    }

    fn pause(&self, _: &RecordingId) -> Result<(), RecorderError> {
        self.set(&self.paused, true)
    }

    fn resume(&self, _: &RecordingId) -> Result<(), RecorderError> {
        self.set(&self.paused, false)
    }

    fn is_paused(&self, _: &RecordingId) -> bool {
        self.paused.load(Ordering::SeqCst)
    }

    fn status(&self) -> Result<RecorderStatus, RecorderError> {
        if self.stopped.load(Ordering::SeqCst) {
            return Ok(RecorderStatus::Idle);
        }
        if self.finishing.load(Ordering::SeqCst) {
            return Ok(RecorderStatus::Finishing(RecordingId::new(PART).unwrap()));
        }
        let made = self.started_part();
        let (id, started_at_ms) = made.map_or((PART, STARTED_MS), |(id, at)| (id, *at));
        Ok(RecorderStatus::Recording {
            id: RecordingId::new(id).unwrap(),
            started_at_ms,
        })
    }

    fn levels(&self) -> Result<Option<Levels>, RecorderError> {
        Ok(None)
    }

    fn computer_silent(&self, _: &RecordingId) -> bool {
        self.computer_silent.load(Ordering::SeqCst)
    }

    fn warning(&self) -> Option<TrackWarning> {
        let silent = self.silent.load(Ordering::SeqCst);
        silent.then_some(TrackWarning::DigitalSilence)
    }
}

fn recording(paused: bool) -> State {
    recording_with(paused, false)
}

fn recording_with(paused: bool, refuses: bool) -> State {
    crate::test_paths::isolate();
    let previous = crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);
    let mut s = State::new();
    crate::ui::hex::SKIP_INSTALL_DETECT.set(previous);
    let mut live = Live::scene(Phase::Recording, None);
    live.session = Some(Meeting {
        id: "nub-meeting".into(),
        phase: SavedPhase::Recording,
        parts: vec![Part {
            id: PART.into(),
            started_ms: STARTED_MS as i64,
            duration_ms: 754_000,
        }],
        ..Default::default()
    });
    s.live = Some(live);
    s.hex.native_recorder = Some(Arc::new(Recorder {
        paused: paused.into(),
        refuses,
        ..Default::default()
    }));
    s.hex.native_live = None;
    s.config.meeting_icon_enabled = true;
    s.config.meeting_icon_in_captures = false;
    s
}

fn sample(status: RecordingStatus) -> Face {
    Face {
        screen: None,
        status,
        time: "12:34".into(),
        movement: MovementMode::System,
        in_captures: false,
        meeting: Some("nub-meeting".into()),
        silent: false,
        computer_silent: false,
        saving_failed: false,
        busy: false,
        stopping: false,
        off: None,
        error: None,
        mark: Some(MarkScreen::Start),
        mark_error: None,
        question: None,
        alone: false,
        shared: false,
    }
}

fn nub(status: RecordingStatus) -> (Nub, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let nub = Nub::new(sample(status), dir.path().join("local/meeting-nub.json"));
    (nub, dir)
}

fn screen(name: &str, x: i32, size: (u32, u32), scale: f64) -> Display {
    Display {
        id: None,
        name: Some(name.into()),
        position: (x, 0),
        size,
        scale,
        primary: x == 0,
    }
}

fn element<S: 'static>(rt: &Runtime<S>, key: &str) -> ElementInfo {
    rt.elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("{key} is missing"))
}

fn grab(nub: &mut Nub, screens: &[Display], start: (i32, i32)) {
    nub.grab = Some(Grab {
        screen: home(screens, &nub.spot).cloned(),
        start,
        grip: [20.0, 16.0],
        width: 84.0,
        moved: false,
    });
}

#[test]
fn nub_shows_only_while_sidenote_records_out_of_sight() {
    let mut s = recording(false);
    assert_eq!(face(&s, false).unwrap().status, RecordingStatus::Recording);
    assert_eq!(face(&s, true), None, "the window is in front");
    s.config.meeting_icon_enabled = false;
    assert_eq!(face(&s, false), None, "the setting is off");

    let mut s = recording(true);
    assert_eq!(face(&s, false).unwrap().status, RecordingStatus::Paused);
    assert_eq!(face(&s, true), None);
    s.hex.native_recorder = None;
    let live = s.live.as_mut().unwrap();
    live.phase = Phase::Paused;
    live.session.as_mut().unwrap().phase = SavedPhase::Ended;
    assert_eq!(face(&s, false), None, "the meeting ended");
    s.live = None;
    assert_eq!(face(&s, false), None);
}

#[test]
fn nub_hides_for_a_recording_sidenote_does_not_make() {
    let mut s = recording(false);
    s.hex.native_recorder = None;
    assert_eq!(face(&s, false), None);
}

#[test]
fn nub_window_in_front_needs_our_unminimised_window() {
    let ours = std::process::id();
    assert!(window_in_front(true, ours));
    assert!(!window_in_front(false, ours), "minimised");
    assert!(!window_in_front(true, ours.wrapping_add(1)), "behind");
    assert!(!window_in_front(true, 0), "nothing in front");
}

#[test]
fn nub_matches_the_in_app_capsule() {
    fn capsule(s: &State, _: &mut Cx<State>) -> El {
        super::super::parts_control(s, theme::palette(true)).unwrap_or_else(row)
    }
    for paused in [false, true] {
        let s = recording(paused);
        let shown = face(&s, false).unwrap();
        let (meeting, _) = super::super::meeting_views(&s);
        assert_eq!(shown.status, control_status(&s, &meeting));
        let mut capsule = Runtime::new(s, capsule, (600.0, 80.0), Env::new(true, 1.0));
        capsule.frame(0.0);
        let time = element(&capsule, "recording-pill-time").text;
        assert!(time.is_some());
        assert_eq!(Some(shown.time.clone()), time, "paused={paused}");

        let (mut nub, _dir) = nub(shown.status);
        nub.face = shown;
        let mut rt = Runtime::new(nub, view, (120.0, 32.0), Env::new(true, 1.0));
        rt.frame(0.0);
        assert_eq!(element(&rt, "meeting-nub-time").text, time);
        let waving = rt
            .elements()
            .iter()
            .any(|element| element.key.as_deref() == Some("recording-pill-wave-motion"));
        assert_eq!(waving, !paused);
    }
}

#[test]
fn nub_pill_looks_the_same_in_every_theme_and_scale() {
    for (status, ink) in [
        (RecordingStatus::Recording, shade("#fcfbf8")),
        (RecordingStatus::Paused, shade("#bcb9b0")),
        (RecordingStatus::Unknown, shade("#e3aa55")),
    ] {
        for dark in [false, true] {
            for scale in [1.0, 1.5] {
                let context = format!("{status:?} dark={dark} scale={scale}");
                let (nub, _dir) = nub(status);
                let env = Env::new(dark, scale);
                let mut rt = Runtime::new(nub, view, (240.0, 32.0), env);
                rt.frame(0.0);
                let pill = element(&rt, KEY);
                assert_eq!(pill.rect[3], 32.0, "{context}");
                assert_eq!(pill.radius, 16.0, "{context}");
                assert_eq!(pill.fill, shade("#1e1e1c"), "{context}");
                assert_eq!(pill.border_color, Some(shade("#3d3d39")), "{context}");
                let time = element(&rt, "meeting-nub-time");
                assert_eq!(time.text.as_deref(), Some("12:34"), "{context}");
                assert_eq!(time.text_color, Some(ink), "{context}");
                let end = time.rect[0] + time.rect[2];
                assert!(end < pill.rect[0] + pill.rect[2], "{context}");
            }
        }
    }
}

#[test]
fn nub_is_a_button_named_by_its_state_and_time() {
    for (status, label) in [
        (RecordingStatus::Recording, "Recording, 12:34"),
        (RecordingStatus::Paused, "Paused, 12:34"),
    ] {
        let (nub, _dir) = nub(status);
        let mut rt = Runtime::new(nub, view, (240.0, 32.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let pill = element(&rt, KEY);
        assert_eq!(pill.role, "button");
        assert_eq!(pill.label.as_deref(), Some(label));
        assert!(rt.accessibility_action(KEY, a11y::Action::Click, None));
    }
}

#[test]
fn nub_wave_is_still_with_reduced_motion() {
    let moves = |system: bool, movement: MovementMode| {
        let (mut nub, _dir) = nub(RecordingStatus::Recording);
        nub.face.movement = movement;
        let mut rt = Runtime::new(nub, view, (240.0, 32.0), Env::new(true, 1.0));
        rt.set_system_reduced_motion(system);
        rt.frame(0.0);
        rt.frame(0.1);
        rt.elements()
            .iter()
            .any(|element| element.key.as_deref() == Some("recording-pill-wave-1"))
    };
    assert!(moves(false, MovementMode::System));
    assert!(!moves(true, MovementMode::System));
    assert!(!moves(false, MovementMode::Off));
}

#[test]
fn nub_overlay_takes_no_keys_and_follows_capture_preferences() {
    let _scoped = crate::test_paths::scoped();
    let mut s = recording(false);
    let mut legacy = serde_json::to_value(sidenote::core::Config::default()).unwrap();
    legacy
        .as_object_mut()
        .unwrap()
        .remove("floating_pill_in_captures");
    legacy["meeting_icon_in_captures"] = serde_json::json!(false);
    s.config = serde_json::from_value(legacy).unwrap();
    let (mut nub, _dir) = nub(RecordingStatus::Recording);
    nub.turn(face(&s, false));
    let options = spec(&nub).options;
    assert_eq!(options.keys, KeyPolicy::None);
    assert!(!options.exclude_from_capture);
    s.config.meeting_icon_in_captures = false;
    nub.turn(face(&s, false));
    assert!(spec(&nub).options.exclude_from_capture);
}

#[test]
fn nub_wakes_the_app_only_while_the_time_runs() {
    for (status, shown, wakes) in [
        (RecordingStatus::Recording, true, true),
        (RecordingStatus::Paused, true, false),
        (RecordingStatus::Recording, false, false),
    ] {
        let (mut nub, _dir) = nub(status);
        nub.shown = shown;
        let mut rt = Runtime::new(nub, view, (240.0, 32.0), Env::new(true, 1.0));
        rt.update(|nub, tx| {
            tick(nub, 10.0, tx);
            tick(nub, 10.2, tx);
        });
        assert_eq!(rt.state.ticked == 10.0, wakes, "{status:?} shown={shown}");
    }
}

#[test]
fn nub_snaps_to_the_nearest_side_and_remembers_it() {
    let screens = [
        screen("A", 0, (1920, 1040), 1.0),
        screen("B", 1920, (2880, 1620), 1.5),
    ];
    for (middle, name, left) in [
        ([300.0, 520.0], "A", true),
        ([1500.0, 520.0], "A", false),
        ([2100.0, 810.0], "B", true),
        ([4700.0, 810.0], "B", false),
    ] {
        let spot = settle(&screens, middle).unwrap();
        assert_eq!(spot.screen.as_deref(), Some(name));
        assert_eq!(spot.left, left, "{middle:?}");
        assert!((spot.height - 0.5).abs() < 0.001, "{spot:?}");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("local/meeting-nub.json");
        spot.save(&path).unwrap();
        assert_eq!(Spot::load(&path), spot);
    }
    assert_eq!(settle(&screens, [300.0, -90.0]).unwrap().height, 0.0);
    assert_eq!(settle(&screens, [300.0, 5000.0]).unwrap().height, 1.0);
    assert_eq!(settle(&[], [0.0, 0.0]), None);
}

fn inset(screen: &Display, spot: &Spot) -> f32 {
    let OverlayPlacement::Edge {
        margin,
        align,
        inset,
        ..
    } = resting(screen, spot)
    else {
        panic!("the nub rests on an edge");
    };
    assert_eq!(margin, MARGIN);
    match align {
        Align::End => work(screen)[3] / scale(screen) - inset - BAR,
        _ => inset,
    }
}

#[test]
fn nub_returns_fully_on_screen_after_the_screens_change() {
    let spot = Spot {
        left: true,
        height: 1.0,
        screen: Some("B".into()),
    };
    let both = [
        screen("A", 0, (1920, 1040), 1.0),
        screen("B", 1920, (2880, 1620), 1.5),
    ];
    assert_eq!(home(&both, &spot), Some(&both[1]));
    assert_eq!(home(&both[..1], &spot), Some(&both[0]), "B was removed");
    assert_eq!(home(&[], &spot), None);
    for size in [(1920, 1040), (1280, 680), (800, 560)] {
        for scale in [1.0, 1.5] {
            let changed = screen("B", 1920, size, scale);
            let bottom = inset(&changed, &spot) + BAR;
            assert!(bottom <= size.1 as f32 / scale as f32, "{size:?} {scale}");
        }
    }
}

#[test]
fn nub_starts_right_and_centred_without_a_usable_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("meeting-nub.json");
    let spot = Spot::load(&path);
    assert!(!spot.left);
    assert_eq!((spot.height, spot.screen.as_ref()), (0.5, None));
    for damaged in [
        "",
        "{\"left\":tr",
        "{\"left\":true,\"height\":7,\"screen\":null}",
    ] {
        std::fs::write(&path, damaged).unwrap();
        assert_eq!(Spot::load(&path), spot, "{damaged}");
    }
}

#[test]
fn nub_drag_moves_it_and_a_press_in_place_is_a_click() {
    let screens = [screen("A", 0, (1920, 1040), 1.0)];
    let (mut nub, _dir) = nub(RecordingStatus::Recording);
    let before = nub.spot.clone();

    grab(&mut nub, &screens, (1850, 520));
    nub.pull(Some((1852, 521)));
    assert!(nub.release(&screens, Some((1852, 521))), "a click");
    assert_eq!(nub.spot, before);

    grab(&mut nub, &screens, (1850, 520));
    nub.pull(Some((200, 300)));
    assert!(!nub.release(&screens, Some((200, 300))), "a drag");
    assert!(nub.spot.left);
    assert_eq!(Spot::load(&nub.path), nub.spot);

    grab(&mut nub, &screens, (50, 300));
    nub.pull(Some((900, 300)));
    assert!(
        !nub.release(&screens, Some((50, 300))),
        "back where it began"
    );

    let settled = nub.spot.clone();
    grab(&mut nub, &screens, (50, 300));
    nub.pull(Some((1800, 900)));
    nub.rest(&screens);
    assert!(!nub.release(&screens, Some((1800, 900))), "cancelled");
    assert_eq!(nub.spot, settled);
}

#[test]
fn nub_can_be_pressed_on_the_wave_and_the_time() {
    let (nub, _dir) = nub(RecordingStatus::Recording);
    let mut rt = Runtime::new(nub, view, (240.0, 32.0), Env::new(true, 1.0));
    rt.frame(0.0);
    let time = element(&rt, "meeting-nub-time").rect;
    for x in [element(&rt, KEY).rect[0] + 16.0, time[0] + time[2] / 2.0] {
        rt.pointer_down(x, 16.0);
        rt.frame(0.0);
        assert!(rt.state.grab.is_some(), "pressed at {x}");
        rt.pointer_up(x, 16.0);
        rt.frame(0.0);
        assert!(rt.state.grab.is_none(), "let go at {x}");
    }
}

#[test]
fn nub_click_opens_the_live_note_with_the_ask_bar_ready() {
    fn blank(_: &State, _: &mut Cx<State>) -> El {
        row()
    }
    for hidden in [false, true] {
        let mut s = recording(false);
        s.ask_hidden = hidden;
        assert!(!s.on_live());
        let mut rt = Runtime::new(s, blank, (600.0, 80.0), Env::new(true, 1.0));
        rt.update(show_note);
        assert!(rt.state.on_live());
        assert!(!rt.state.ask_hidden);
        assert!(rt.state.question.focused);
        rt.state.live = None;
        rt.state.live_open = false;
        rt.update(show_note);
        assert!(!rt.state.on_live(), "no meeting to open");
    }
}

#[path = "highlight_tests.rs"]
mod highlighting;
#[path = "message_tests.rs"]
mod messages;
#[path = "menu_tests.rs"]
mod more;
#[path = "bar_tests.rs"]
mod open_bar;
#[path = "question_tests.rs"]
mod questions;
#[path = "share_tests.rs"]
mod sharing;
#[path = "tray_tests.rs"]
mod tray_menu;

mod blocked_stop {
    use super::*;
    use sidenote_recorder::{
        Chunk, LanguageHint, Source, TranscribeError, Transcriber, Transcript,
        capture::{AudioSource, FixtureSource, SourceEvent},
        session::{NativeRecorder, SourcePair},
    };
    use std::sync::mpsc;

    const CUT_SHORT: &str = "The recording was cut short. Audio saved up to that point is kept. If the microphone stays on, restart Sidenote.";

    struct Silent;

    impl Transcriber for Silent {
        fn id(&self) -> &str {
            "fixture"
        }
        fn supports(&self, _: &str) -> bool {
            true
        }
        fn transcribe(
            &mut self,
            _: &Chunk<'_>,
            _: &LanguageHint,
        ) -> Result<Transcript, TranscribeError> {
            Ok(Transcript::default())
        }
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Fault {
        BlockedClose,
        BlockedCapture,
        FailedDevice,
    }

    struct Held {
        audio: FixtureSource,
        fault: Fault,
        arrived: mpsc::Sender<()>,
        release: mpsc::Receiver<()>,
    }

    impl Held {
        fn wait(&self) {
            let _ = self.arrived.send(());
            let _ = self.release.recv_timeout(Duration::from_secs(45));
        }
    }

    impl AudioSource for Held {
        fn source(&self) -> Source {
            Source::Microphone
        }
        fn recv(&mut self, timeout: Duration) -> SourceEvent {
            let event = self.audio.recv(timeout);
            match self.fault {
                Fault::BlockedCapture if event == SourceEvent::Ended => self.wait(),
                Fault::FailedDevice if event == SourceEvent::Ended => {
                    let _ = self.arrived.send(());
                    return SourceEvent::Failed("device unplugged".into());
                }
                _ => {}
            }
            event
        }
        fn stop(&mut self) {
            self.audio.stop();
        }
    }

    impl Drop for Held {
        fn drop(&mut self) {
            if self.fault == Fault::BlockedClose {
                self.wait();
            }
        }
    }

    fn exercise(fault: Fault, notice: &str) {
        let mut s = recording(false);
        let (arrived, waiting) = mpsc::channel();
        let (release, held) = mpsc::channel();
        let mut mic = Some(Held {
            audio: FixtureSource::new(Source::Microphone, 16_000, &vec![0.2; 32_000], 1600),
            fault,
            arrived,
            release: held,
        });
        let recorder = Arc::new(NativeRecorder::with_factories(
            core::meetings_dir(),
            Box::new(|| Ok(Box::new(Silent))),
            Box::new(move |_, _| {
                Ok(SourcePair {
                    microphone: mic.take().map(|m| Box::new(m) as Box<dyn AudioSource>),
                    system: None,
                })
            }),
        ));
        let id = recorder.start(&StartRequest::default()).unwrap();
        let folder = core::meetings_dir().join(id.as_str());
        let meeting = s.live.as_mut().unwrap().session.as_mut().unwrap();
        meeting.id = "1765262400000-903".into();
        meeting.parts[0].id = id.as_str().to_owned();
        s.hex.native_recorder = Some(recorder.clone());
        waiting.recv_timeout(Duration::from_secs(10)).unwrap();
        s.hex_record_stop(Some(id.as_str().to_owned()));
        assert!(s.hex_stop_pending());
        while s.hex_stop_pending() {
            let event = s.events_rx.recv_timeout(Duration::from_secs(20)).unwrap();
            s.apply_event(event);
        }
        let _ = release.send(());
        assert_eq!(recorder.status().unwrap(), RecorderStatus::Idle);
        assert!(!s.hex_stop_pending());
        assert!(
            s.live
                .as_ref()
                .is_none_or(|live| live.phase != Phase::Recording)
        );
        assert_eq!(s.notice.as_deref(), Some(notice));
        let manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(folder.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(manifest["status"], "interrupted");
        assert_eq!(manifest["microphone"]["samples"], 32_000);
        assert!(
            std::fs::metadata(folder.join("microphone.wav"))
                .unwrap()
                .len()
                >= 64_000
        );
    }

    #[test]
    fn stop_with_blocked_close_keeps_audio_and_warns() {
        let _scoped = crate::test_paths::scoped();
        exercise(Fault::BlockedClose, CUT_SHORT);
    }

    #[test]
    fn stop_with_blocked_capture_keeps_audio_and_warns() {
        let _scoped = crate::test_paths::scoped();
        exercise(Fault::BlockedCapture, CUT_SHORT);
    }

    #[test]
    fn stop_after_a_device_error_says_audio_may_be_missing() {
        let _scoped = crate::test_paths::scoped();
        exercise(
            Fault::FailedDevice,
            "Part of the recording may be missing. The saved audio is kept.",
        );
    }

    fn stop_log() -> Vec<String> {
        std::fs::read_to_string(core::log_path())
            .unwrap_or_default()
            .lines()
            .filter_map(|line| line.split_once("recorder stop "))
            .map(|(_, event)| event.to_owned())
            .collect()
    }

    fn paused_during_an_update() -> State {
        let mut s = recording(false);
        s.hex.native_recorder = None;
        let live = s.live.as_mut().unwrap();
        live.phase = Phase::Paused;
        live.session.as_mut().unwrap().phase = SavedPhase::Paused;
        s.updates.applying = true;
        s
    }

    #[test]
    fn generate_notes_with_nothing_recording_is_not_a_stop() {
        let _scoped = crate::test_paths::scoped();
        let mut s = paused_during_an_update();
        s.meeting_generate_for("nub-meeting");
        assert_eq!(
            s.notice.as_deref(),
            Some("Wait for the update to finish, then try again.")
        );
        assert_eq!(stop_log(), Vec::<String>::new());
    }

    #[test]
    fn a_refused_pill_stop_is_logged_even_when_the_meeting_looks_paused() {
        let _scoped = crate::test_paths::scoped();
        let mut s = paused_during_an_update();
        s.meeting_generate_from("nub-meeting", crate::ui::hex::StopSource::Pill);
        assert_eq!(
            s.notice.as_deref(),
            Some("Wait for the update to finish, then try again.")
        );
        let refused = [
            "source=Pill received",
            "source=Pill refused reason=updating",
        ];
        assert_eq!(stop_log(), refused);
    }

    #[test]
    fn generate_notes_while_recording_keeps_the_stop_wording() {
        let _scoped = crate::test_paths::scoped();
        let mut s = recording(false);
        s.updates.applying = true;
        s.meeting_generate_for("nub-meeting");
        assert_eq!(
            s.notice.as_deref(),
            Some("Wait for the update to finish before stopping.")
        );
        let refused = [
            "source=Page received",
            "source=Page refused reason=updating",
        ];
        assert_eq!(stop_log(), refused);
    }

    #[test]
    fn generate_notes_during_another_meetings_stop_is_not_a_stop() {
        let _scoped = crate::test_paths::scoped();
        let mut s = recording(false);
        let (release, held) = mpsc::channel();
        s.hex.native_recorder = Some(Arc::new(Recorder {
            held_stop: Some(held.into()),
            ..Default::default()
        }));
        s.meeting_generate_for("nub-meeting");
        assert!(s.hex_stop_pending());
        let refusals = || {
            let log = stop_log();
            log.iter().filter(|line| line.contains("refused")).count()
        };
        s.meeting_generate_for("1765262400000-904");
        assert_eq!(
            s.notice.as_deref(),
            Some("Another recording is still stopping. Try again when it finishes.")
        );
        assert_eq!(refusals(), 0);
        s.meeting_generate_for("nub-meeting");
        assert_eq!(s.notice.as_deref(), Some("Stopping recording…"));
        assert_eq!(refusals(), 1);
        release.send(()).unwrap();
    }

    #[test]
    fn stop_refusals_log_only_source_and_reason() {
        let _scoped = crate::test_paths::scoped();
        let mut s = recording(false);
        s.hex_record_stop(Some("private-title/path".into()));
        assert!(s.hex.error.unwrap().contains("changed"));
        s.hex.native_recorder = Some(Arc::new(Recorder {
            stopped: true.into(),
            ..Default::default()
        }));
        s.hex_record_stop(None);
        assert_eq!(s.hex.error, Some("No built-in recording is active."));
        let (release, held) = mpsc::channel();
        s.hex.native_recorder = Some(Arc::new(Recorder {
            held_stop: Some(held.into()),
            ..Default::default()
        }));
        s.hex_record_stop(Some(PART.into()));
        s.hex_record_stop(Some(PART.into()));
        release.send(()).unwrap();
        let log = std::fs::read_to_string(core::log_path()).unwrap();
        let events: Vec<_> = log
            .lines()
            .filter_map(|line| line.split_once("recorder stop ").map(|(_, event)| event))
            .collect();
        for reason in ["changed", "inactive", "pending"] {
            let expected = format!("source=Page refused reason={reason}");
            assert!(
                events
                    .windows(2)
                    .any(|pair| pair[0] == "source=Page received" && pair[1] == expected)
            );
        }
        assert!(
            events
                .iter()
                .all(|line| !line.contains(PART) && !line.contains("private-title"))
        );
    }
}
