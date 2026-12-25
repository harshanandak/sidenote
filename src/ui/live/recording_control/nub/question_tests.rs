//! The questions about calls: on the nub, in the window, and one call from its offer to its Stop.
use super::super::tray::{items, picked};
use super::*;
use crate::ui::{
    call_detection::PromptState,
    call_question::{Answer, bar, follow, question, seen, unseen},
    isolated_process,
};
use rune::TrayItem;
use sidenote::hex_install::Installation;
use sidenote_recorder::capture::app_sessions::{AudioSessions, Flow, RunningProcess};
use sidenote_recorder::detection::{CallScanner, EndId, OfferId};
use std::{
    sync::{OnceLock, atomic::AtomicU64, mpsc},
    time::Instant,
};

const WORDS: &str = "call-question";
const STATES: [PromptState; 3] = [PromptState::Open, PromptState::Pending, PromptState::Failed];

/// Zoom on the microphone. Each scan takes ten seconds of the scanner's clock.
#[derive(Clone, Default)]
struct Sounds {
    in_call: Arc<AtomicBool>,
    seconds: Arc<AtomicU64>,
}

impl AudioSessions for Sounds {
    fn active_pids(&self, flow: Flow) -> Result<Vec<u32>, String> {
        if flow == Flow::Playback {
            return Ok(Vec::new());
        }
        self.seconds.fetch_add(10, Ordering::SeqCst);
        let in_call = self.in_call.load(Ordering::SeqCst);
        Ok(if in_call { vec![10] } else { Vec::new() })
    }

    fn processes(&self) -> Result<Vec<RunningProcess>, String> {
        Ok(vec![RunningProcess {
            pid: 10,
            parent: 4,
            name: "zoom.exe".into(),
            started: Some(1),
        }])
    }

    fn started(&self, _: u32) -> Option<u64> {
        None
    }

    fn app_id(&self, _: u32) -> Option<String> {
        None
    }

    fn own_pid(&self) -> u32 {
        9_000
    }
}

struct Call {
    sounds: Sounds,
    wakes: mpsc::Receiver<()>,
}

impl Call {
    /// Zoom is in a call and `s`, without Hex, looks for calls.
    fn new(s: &mut State) -> Self {
        let sounds = Sounds::default();
        sounds.in_call.store(true, Ordering::SeqCst);
        let (wake, wakes) = mpsc::channel();
        s.waker = Some(Arc::new(move || {
            let _ = wake.send(());
        }));
        s.hex.installation = Installation::Missing;
        let (base, seconds) = (Instant::now(), sounds.seconds.clone());
        let clock = move || base + Duration::from_secs(seconds.load(Ordering::SeqCst));
        let scanner = || CallScanner::start_with(sounds.clone(), clock).ok();
        s.update_call_detection(true, scanner, Instant::now());
        Self { sounds, wakes }
    }

    fn prompt(&self, s: &mut State, wanted: impl Fn(NubPrompt) -> bool) -> NubPrompt {
        loop {
            update(s);
            if let Some(prompt) = s.call_detection.prompt.filter(|prompt| wanted(*prompt)) {
                return prompt;
            }
            let wake = self.wakes.recv_timeout(Duration::from_secs(10));
            wake.expect("a wake");
        }
    }

    fn offer(&self, s: &mut State) -> OfferId {
        match self.prompt(s, |prompt| matches!(prompt, NubPrompt::Offer { .. })) {
            NubPrompt::Offer { id, .. } => id,
            NubPrompt::CallOver { .. } => unreachable!(),
        }
    }

    /// The scanner hears the recorded call, which then ends.
    fn end(&self, s: &mut State) -> EndId {
        self.sounds.in_call.store(true, Ordering::SeqCst);
        self.wait(20);
        self.sounds.in_call.store(false, Ordering::SeqCst);
        match self.prompt(s, |prompt| matches!(prompt, NubPrompt::CallOver { .. })) {
            NubPrompt::CallOver { id, .. } => id,
            NubPrompt::Offer { .. } => unreachable!(),
        }
    }

    /// Lets `seconds` of the scanner's clock pass.
    fn wait(&self, seconds: u64) {
        let begun = self.sounds.seconds.load(Ordering::SeqCst);
        while self.sounds.seconds.load(Ordering::SeqCst) < begun + seconds {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

fn update(s: &mut State) {
    s.update_call_detection(true, || None, Instant::now());
}

fn in_state(mut prompt: NubPrompt, new: PromptState) -> NubPrompt {
    let (NubPrompt::Offer { state, .. } | NubPrompt::CallOver { state, .. }) = &mut prompt;
    *state = new;
    prompt
}

fn state_of(s: &State) -> Option<PromptState> {
    let prompt = s.call_detection.prompt?;
    let (NubPrompt::Offer { state, .. } | NubPrompt::CallOver { state, .. }) = prompt;
    Some(state)
}

fn quiet() -> State {
    let mut s = recording(false);
    s.live = None;
    s.hex.native_recorder = None;
    s
}

/// The recording `PART`, begun from an accepted offer.
fn recorded(refuses: bool) -> (State, Call) {
    let mut s = quiet();
    let call = Call::new(&mut s);
    let id = call.offer(&mut s);
    let scanner = s.call_detection.scanner.as_ref().unwrap();
    let part = RecordingId::new(PART).unwrap();
    scanner.accept(id).unwrap().started(part.clone());
    let mut running = recording_with(false, refuses);
    s.live = running.live.take();
    s.hex.native_recorder = running.hex.native_recorder.take();
    s.call_detection.recording = Some(part);
    s.call_detection.prompt = None;
    (s, call)
}

/// Both questions, with real ids.
fn prompts() -> [NubPrompt; 2] {
    static PROMPTS: OnceLock<[NubPrompt; 2]> = OnceLock::new();
    *PROMPTS.get_or_init(|| {
        let mut s = quiet();
        let call = Call::new(&mut s);
        call.offer(&mut s);
        let offer = s.call_detection.prompt.unwrap();
        let (mut s, call) = recorded(false);
        call.end(&mut s);
        [offer, s.call_detection.prompt.unwrap()]
    })
}

fn asking(prompt: NubPrompt, alone: bool) -> (Nub, tempfile::TempDir) {
    let (mut nub, dir) = nub(RecordingStatus::Recording);
    if alone {
        nub.face = Face::alone(&recording(false));
    }
    nub.face.question = Some(prompt);
    (nub, dir)
}

fn drawn<S: 'static>(state: S, view: fn(&S, &mut Cx<S>) -> El, env: Env) -> Runtime<S> {
    let mut rt = Runtime::new(state, view, (640.0, 200.0), env);
    rt.frame(0.0);
    rt
}

fn count<S: 'static>(rt: &Runtime<S>, key: &str) -> usize {
    let elements = rt.elements().into_iter();
    elements
        .filter(|element| !element.exiting && element.key.as_deref() == Some(key))
        .count()
}

fn only<S: 'static>(rt: &Runtime<S>, key: &str) -> ElementInfo {
    assert_eq!(count(rt, key), 1, "{key}");
    element(rt, key)
}

fn window(s: &State, _: &mut Cx<State>) -> El {
    row().children(bar(s, theme::palette(true)))
}

#[test]
fn nub_draws_both_questions_in_every_state_theme_scale_and_place() {
    for (prompt, state) in prompts()
        .into_iter()
        .flat_map(|prompt| STATES.map(|state| (in_state(prompt, state), state)))
    {
        for (dark, scale, left, alone) in [
            (false, 1.0, false, true),
            (true, 1.0, true, true),
            (false, 1.5, true, false),
            (true, 1.5, false, false),
            (false, 1.5, false, true),
            (true, 1.0, false, false),
        ] {
            let context = format!("{prompt:?} dark={dark} {scale} left={left} alone={alone}");
            let (mut nub, _dir) = asking(prompt, alone);
            nub.spot.left = left;
            let rt = drawn(nub, view, Env::new(dark, scale));
            let bar = only(&rt, KEY);
            assert_eq!([bar.rect[3], bar.radius], [38.0, 19.0], "{context}");
            assert_eq!(bar.fill, shade("#1e1e1c"), "{context}");
            assert_eq!(bar.border_color, Some(shade("#3d3d39")), "{context}");
            assert_eq!(count(&rt, "meeting-nub-time"), 0, "{context}");
            assert_eq!(count(&rt, "meeting-nub-stop"), 0, "{context}");
            let waves = rt.elements().into_iter().any(|element| {
                let key = element.key.unwrap_or_default();
                key.starts_with("recording-pill-wave")
            });
            assert_eq!(waves, !alone, "{context}");

            let words = only(&rt, WORDS);
            assert_eq!(words.role, "status", "{context}");
            let failed = state == PromptState::Failed;
            let ink = if failed { "#e3aa55" } else { "#fcfbf8" };
            assert_eq!(words.text_color, Some(shade(ink)), "{context}");
            let ask = question(prompt);
            assert_eq!(words.text, Some(ask.words), "{context}");
            for choice in ask.choices {
                let button = only(&rt, choice.key);
                assert_eq!(button.role, "button", "{context}");
                assert!(button.label.unwrap().contains("Zoom"), "{context}");
                assert_eq!(button.disabled, state == PromptState::Pending, "{context}");
                assert_eq!(button.rect[3], 28.0, "{context}");
                assert!(button.rect[0] > bar.rect[0], "{context}");
                let end = button.rect[0] + button.rect[2];
                assert!(end < bar.rect[0] + bar.rect[2], "{context}");
            }
        }
    }
}

#[test]
fn call_questions_say_what_is_happening() {
    let [offer, over] = prompts();
    let words = |prompt, state| question(in_state(prompt, state)).words;
    let keys = |prompt, state| {
        let choices = question(in_state(prompt, state)).choices;
        choices.iter().map(|one| one.key).collect::<Vec<_>>()
    };
    let [open, pending, failed] = STATES;
    assert_eq!(words(offer, open), "Record this Zoom call?");
    assert_eq!(words(offer, pending), "Starting the recording\u{2026}");
    assert_eq!(
        words(offer, failed),
        "Couldn\u{2019}t record this Zoom call"
    );
    assert_eq!(words(over, open), "Call ended?");
    assert_eq!(words(over, pending), "Stopping the recording\u{2026}");
    assert_eq!(words(over, failed), "Couldn\u{2019}t stop the recording");
    assert_eq!(keys(offer, open), ["call-record", "call-close"]);
    assert_eq!(keys(over, open), ["call-keep", "call-stop"]);
    assert_eq!(keys(offer, failed), ["call-close"]);
    assert_eq!(keys(over, failed), ["call-close"]);
}

#[test]
fn nub_question_answers_carry_their_id_and_never_take_focus() {
    for prompt in prompts() {
        for choice in question(prompt).choices {
            let (nub, _dir) = asking(prompt, false);
            assert_eq!(spec(&nub).options.keys, KeyPolicy::None);
            let mut rt = drawn(nub, view, Env::new(true, 1.0));
            let [x, y, w, h] = only(&rt, choice.key).rect;
            let (x, y) = (x + w / 2.0, y + h / 2.0);
            rt.pointer_move(x, y);
            rt.pointer_down(x, y);
            rt.pointer_move(x + 20.0, y);
            rt.pointer_up(x + 20.0, y);
            rt.frame(0.0);
            assert_eq!(rt.state.answered, None, "dragged from {}", choice.key);
            rt.click(choice.key);
            assert_eq!(rt.state.answered, Some(choice.answer));
            rt.frame(0.1);
            assert!(only(&rt, choice.key).disabled, "one press is enough");
            assert!(rt.elements().iter().all(|element| !element.focused));
        }
    }
}

#[test]
fn nub_question_comes_before_every_message_and_the_controls() {
    let (mut nub, _dir) = asking(prompts()[1], false);
    nub.inside = true;
    nub.face.silent = true;
    nub.face.mark = Some(MarkScreen::Recording("0:42".into()));
    nub.fail(Act::Pause, None);
    assert!(!nub.open());
    assert!(nub.expire(10.0).is_none() && nub.said.is_some(), "it waits");
    let mut rt = drawn(nub, view, Env::new(true, 1.0));
    assert_eq!(count(&rt, WORDS), 1);
    assert_eq!(count(&rt, "meeting-nub-message"), 0);
    assert_eq!(count(&rt, "meeting-nub-panel"), 0);
    rt.update(|nub, _| nub.turn(Some(sample(RecordingStatus::Recording))));
    rt.frame(0.1);
    assert!(!rt.state.open(), "no control opens under the pointer");
    let message = only(&rt, "meeting-nub-message").text;
    assert_eq!(message.as_deref(), Some("Couldn\u{2019}t pause"));
}

#[test]
fn nub_shows_an_offer_without_a_meeting_and_drops_a_withdrawn_one() {
    let mut s = quiet();
    assert_eq!(face(&s, false), None);
    s.call_detection.prompt = Some(prompts()[0]);
    let shown = face(&s, false).unwrap();
    assert!(shown.alone && !shown.in_captures && shown.meeting.is_none());
    assert_eq!(face(&s, true), None, "the window is in front");
    s.config.meeting_icon_in_captures = true;
    assert!(face(&s, false).unwrap().in_captures);
    s.config.meeting_icon_enabled = false;
    assert_eq!(face(&s, false), None, "the setting is off");
    s.config.meeting_icon_enabled = true;

    let (mut nub, _dir) = nub(RecordingStatus::Recording);
    nub.turn(face(&s, false));
    let ticked = nub.ticked;
    let mut rt = drawn(nub, view, Env::new(true, 1.0));
    rt.update(|nub, tx| {
        tick(nub, 10.0, tx);
    });
    assert_eq!(rt.state.ticked, ticked, "a question alone never ticks");
    s.call_detection.prompt = None;
    assert_eq!(face(&s, false), None, "withdrawn");
}

/// The question hides the nub's own Stop marking, so the tray has to offer it all along.
#[test]
fn tray_stops_marking_while_the_nub_asks_a_call_question() {
    for prompt in prompts() {
        let mut s = recording(false);
        s.config.features.annotations = true;
        s.hex.status = Some(Ok(crate::ui::ask_switch_tests::hex_engine_recording()));
        s.annotation_recording_available(true);
        s.annotation_capture_fixture(Some(42_000));
        s.call_detection.prompt = Some(prompt);
        let shown = face(&s, false).unwrap();
        assert_eq!(shown.question, Some(prompt));
        assert_eq!(shown.marking(), Some("0:42"));

        let id = "stop-marking:nub-meeting";
        let row = TrayItem::action(id, "Stop marking the screen");
        assert!(items(&running(&s).unwrap()).contains(&row));
        picked(&mut s, id, &mut Tx::default());
        assert_eq!(s.annotation_capture_requests(), [true]);
        assert_eq!(s.call_detection.prompt, Some(prompt), "it still asks");
    }
}

#[test]
fn call_question_is_in_the_window_only_while_the_nub_does_not_ask() {
    for prompt in prompts() {
        let mut s = quiet();
        s.call_detection.prompt = Some(prompt);
        assert!(!sync(&mut s, true), "the window asked already");
        assert!(!s.call_question.on_nub);
        s.config.meeting_icon_enabled = false;
        assert!(!sync(&mut s, false), "the floating pill is turned off");
        assert!(!s.call_question.on_nub);
        let mut rt = drawn(s, window, Env::new(true, 1.0));
        assert_eq!(only(&rt, WORDS).role, "status");
        rt.update(|s, _| s.call_question.on_nub = true);
        rt.frame(0.1);
        assert!(bar(&rt.state, theme::palette(true)).is_none());
        assert_eq!(count(&rt, WORDS), 0, "never both");
        rt.update(|s, _| assert!(sync(s, true), "it moved to the window"));
        rt.frame(0.2);
        assert_eq!(count(&rt, WORDS), 1);
        rt.update(|s, _| s.call_detection.prompt = None);
        rt.frame(0.3);
        assert_eq!(count(&rt, "call-question-bar"), 0, "withdrawn");
    }
}

#[test]
fn window_draws_every_question_on_any_page() {
    for prompt in prompts() {
        for (state, dark, scale) in [
            (PromptState::Open, false, 1.0),
            (PromptState::Pending, true, 1.5),
            (PromptState::Failed, false, 1.5),
            (PromptState::Open, true, 1.0),
        ] {
            for hex_open in [false, true] {
                let mut s = quiet();
                s.call_detection.prompt = Some(in_state(prompt, state));
                if hex_open {
                    s.open_hex();
                }
                let env = Env::new(dark, scale);
                let mut rt = Runtime::new(s, crate::ui::view, (1280.0, 900.0), env);
                rt.frame(0.0);
                let ask = question(in_state(prompt, state));
                assert_eq!(only(&rt, WORDS).text, Some(ask.words));
                for choice in ask.choices {
                    let button = only(&rt, choice.key);
                    assert_eq!(button.label, Some(choice.label));
                    assert_eq!(button.disabled, state == PromptState::Pending);
                }
            }
        }
    }
}

#[test]
fn window_answers_without_taking_focus() {
    let mut s = quiet();
    let call = Call::new(&mut s);
    call.offer(&mut s);
    let mut rt = drawn(s, window, Env::new(true, 1.0));
    rt.click("call-close");
    rt.frame(0.1);
    assert_eq!(rt.state.call_detection.prompt, None);
    assert!(rt.elements().iter().all(|element| !element.focused));
    call.wait(20);
    update(&mut rt.state);
    assert_eq!(rt.state.call_detection.prompt, None, "never asked again");
    assert!(rt.state.live.is_none() && rt.state.hex_start_sequence().is_none());

    call.sounds.in_call.store(false, Ordering::SeqCst);
    call.wait(80);
    call.sounds.in_call.store(true, Ordering::SeqCst);
    call.offer(&mut rt.state);
}

#[test]
fn call_offer_time_starts_once_and_only_when_it_is_visible() {
    let mut s = quiet();
    let call = Call::new(&mut s);
    let id = call.offer(&mut s);
    let mut rt = drawn(s, window, Env::new(true, 1.0));
    rt.update(|s, tx| {
        assert!(!follow(s, false, tx), "the window is behind");
        s.call_question.on_nub = true;
        assert!(!follow(s, true, tx), "the nub asks");
        s.call_question.on_nub = false;
        assert!(follow(s, true, tx));
    });
    let s = &mut rt.state;
    let later = Instant::now() + Duration::from_secs(3600);
    let (_, left) = s.update_call_detection(true, || None, later);
    assert_eq!(left, None, "drawn, but not on screen yet");
    assert_eq!(unseen(s), Some(id));

    seen(s, id);
    let at = Instant::now();
    assert_eq!(unseen(s), None);
    s.call_question.on_nub = true;
    seen(s, id);
    let (_, left) = s.update_call_detection(true, || None, at + Duration::from_secs(20));
    assert!(left.is_some_and(|left| left <= Duration::from_secs(10)));
    s.update_call_detection(true, || None, at + Duration::from_secs(31));
    assert_eq!(s.call_detection.prompt, None);
    Answer::Record(id).give(s);
    assert_eq!(s.call_detection.prompt, None, "an old button does nothing");
    assert!(s.live.is_none() && s.hex_start_sequence().is_none());
}

fn accept(s: &mut State, id: OfferId) {
    sidenote::recorder::set_native_ready_for_tests(Some(true));
    Answer::Record(id).give(s);
    sidenote::recorder::set_native_ready_for_tests(None);
}

/// Runs the app until the answer on its way has been carried out or refused.
fn settle_answer(s: &mut State) {
    update(s);
    while state_of(s) == Some(PromptState::Pending) {
        let event = s.events_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        s.apply_event(event);
        update(s);
    }
}

#[test]
fn call_refused_record_shows_as_failed_and_can_be_closed() {
    let _scoped = crate::test_paths::scoped();
    let mut s = quiet();
    crate::ui::hex::notes_stop_tests::set_listener_ready(&mut s, true);
    let call = Call::new(&mut s);
    let id = call.offer(&mut s);
    s.hex.native_recorder = Some(Arc::new(Recorder {
        stopped: true.into(),
        ..Default::default()
    }));
    accept(&mut s, id);
    assert_eq!(state_of(&s), Some(PromptState::Pending));
    settle_answer(&mut s);
    assert_eq!(state_of(&s), Some(PromptState::Failed));
    assert!(!s.native_recording_active());
    assert_eq!(
        face(&s, false).unwrap().question,
        s.call_detection.prompt,
        "the nub says so"
    );
    Answer::Decline(id).give(&mut s);
    assert_eq!(s.call_detection.prompt, None);
}

#[test]
fn call_refused_stop_shows_as_failed_and_keeps_recording() {
    let _scoped = crate::test_paths::scoped();
    let (mut s, call) = recorded(true);
    let id = call.end(&mut s);
    Answer::Stop(id).give(&mut s);
    assert_eq!(state_of(&s), Some(PromptState::Pending));
    settle_answer(&mut s);
    assert_eq!(state_of(&s), Some(PromptState::Failed));
    assert!(s.native_recording_active());
    let shown = face(&s, false).unwrap();
    assert!(!shown.alone && shown.question == s.call_detection.prompt);
    Answer::Keep(id).give(&mut s);
    assert_eq!(s.call_detection.prompt, None);
    assert!(s.native_recording_active());
}

#[test]
fn one_call_from_its_offer_to_its_stop() {
    let name =
        "ui::live::recording_control::nub::tests::questions::one_call_from_its_offer_to_its_stop";
    if isolated_process::run("SIDENOTE_CALL_QUESTION_TEST", name, |_| {}) {
        return;
    }
    let mut s = quiet();
    crate::ui::hex::notes_stop_tests::set_listener_ready(&mut s, true);
    let recorder = Arc::new(Recorder {
        stopped: true.into(),
        create_part: Some(OnceLock::new()),
        ..Default::default()
    });
    s.hex.native_recorder = Some(recorder.clone());

    let call = Call::new(&mut s);
    let offer = call.offer(&mut s);
    assert!(face(&s, false).unwrap().alone);
    assert!(s.live.is_none() && !s.native_recording_active());
    s.selected = Some("other-meeting".into());
    accept(&mut s, offer);
    let shown = face(&s, false).unwrap();
    assert!(question(shown.question.unwrap()).pending());
    settle_answer(&mut s);
    assert_eq!(s.call_detection.prompt, None);
    while face(&s, false).is_none_or(|face| face.off.is_some() || face.busy) {
        let event = s.events_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        s.apply_event(event);
    }
    let (part, _) = recorder.create_part.as_ref().unwrap().get().unwrap();
    let id = s
        .live
        .as_ref()
        .unwrap()
        .session
        .as_ref()
        .unwrap()
        .id
        .clone();
    assert!(s.native_recording_active());
    assert!(!s.on_live() && s.selected.as_deref() == Some("other-meeting"));
    let shown = face(&s, false).unwrap();
    assert!(!shown.alone && shown.question.is_none());
    assert_eq!(shown.status, RecordingStatus::Recording);

    let first = call.end(&mut s);
    let later = Instant::now() + Duration::from_secs(3600);
    s.update_call_detection(true, || None, later);
    assert_eq!(state_of(&s), Some(PromptState::Open));
    assert!(s.native_recording_active(), "no answer keeps recording");
    Answer::Keep(first).give(&mut s);
    assert!(s.native_recording_active());

    let second = call.end(&mut s);
    Answer::Stop(first).give(&mut s);
    assert!(!s.hex_stop_pending(), "the old question's button");
    Answer::Stop(second).give(&mut s);
    assert_eq!(state_of(&s), Some(PromptState::Pending));
    while s.hex_stop_pending() {
        let event = s.events_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        s.apply_event(event);
    }
    update(&mut s);
    assert_eq!(s.call_detection.prompt, None);
    assert!(!s.native_recording_active());
    let meeting = sidenote::core::meeting_parts::read(&core::state_dir(), &id);
    let parts = meeting.unwrap().unwrap().parts;
    let parts: Vec<_> = parts.iter().map(|part| part.id.as_str()).collect();
    assert_eq!(parts, [part.as_str()]);
    isolated_process::acknowledge_pass();
}

fn screen_fake(ticks: usize) -> sidenote::screen::Fake {
    let mut fake = sidenote::screen::Fake::recording();
    for _ in 0..ticks {
        assert!(fake.tick());
    }
    fake
}

fn screen_drawn(s: &State, front: bool) -> Runtime<Nub> {
    let (mut nub, _dir) = nub(RecordingStatus::Recording);
    nub.face = face(s, front).unwrap();
    drawn(nub, view, Env::new(true, 1.0))
}

#[test]
fn screen_sign_outlasts_stop_even_without_a_meeting_or_the_meeting_pill() {
    let _scoped = crate::test_paths::scoped();
    let mut s = recording(false);
    s.live = None;
    s.config.meeting_icon_enabled = false;
    assert!(face(&s, false).is_none());
    assert!(tray::menu(&s).is_none());
    for ticks in [2, 4] {
        s.screen_recording.install(screen_fake(ticks));
        for front in [true, false] {
            let rt = screen_drawn(&s, front);
            only(&rt, "screen-dot");
            only(&rt, "screen-stop");
            let expected = if ticks == 2 {
                "Screen 00:00"
            } else {
                "Screen 01:05"
            };
            assert_eq!(only(&rt, "screen-time").text.as_deref(), Some(expected));
            assert_eq!(count(&rt, "meeting-nub-stop"), 0);
        }
    }
    let id = format!("screen:{}", s.screen_recording.sign().unwrap().id());
    assert_eq!(
        tray::menu(&s).unwrap(),
        [TrayItem::action(id.clone(), "Stop screen recording")]
    );
    picked(&mut s, &id, &mut Tx::default());
    assert!(s.screen_recording.sign().unwrap().saving);
    for ticks in [5, 6] {
        if ticks == 6 {
            s.screen_recording.install(screen_fake(ticks));
        }
        let rt = screen_drawn(&s, false);
        only(&rt, "screen-dot");
        only(&rt, "screen-saving");
        assert_eq!(count(&rt, "screen-stop"), 0);
        assert!(matches!(
            &tray::menu(&s).unwrap()[..],
            [TrayItem::Action { enabled: false, .. }]
        ));
    }
    s.screen_recording.install(screen_fake(7));
    assert!(face(&s, false).is_none());
    assert!(tray::menu(&s).is_none());
}

#[test]
fn screen_stop_survives_a_question_and_never_stops_another_recording() {
    let _scoped = crate::test_paths::scoped();
    let mut s = recording(false);
    assert_eq!(tray::menu(&s), Some(items(&running(&s).unwrap())));
    s.screen_recording.install(screen_fake(4));
    let old = s.screen_recording.sign().unwrap().id();
    s.screen_recording.install(screen_fake(4));
    s.stop_screen(&old);
    assert!(!s.screen_recording.sign().unwrap().saving);
    let rt = screen_drawn(&s, true);
    only(&rt, "meeting-nub-stop");
    only(&rt, "screen-stop");
    s.call_detection.prompt = Some(prompts()[0]);
    let rt = screen_drawn(&s, false);
    only(&rt, "call-question");
    only(&rt, "screen-stop");
    let id = format!("screen:{}", s.screen_recording.sign().unwrap().id());
    let menu = tray::menu(&s).unwrap();
    assert!(menu.contains(&TrayItem::action(id.clone(), "Stop screen recording")));
    assert!(menu.contains(&TrayItem::action("stop:nub-meeting", "Stop meeting")));
    picked(&mut s, &id, &mut Tx::default());
    assert!(s.screen_recording.sign().unwrap().saving);
    assert!(running(&s).is_some());
    assert_eq!(s.call_detection.prompt, Some(prompts()[0]));
}

#[test]
fn screen_stop_drawn_before_a_warning_still_stops() {
    use sidenote::screen::{Fake, Screen, View};
    let _scoped = crate::test_paths::scoped();
    let mut s = recording(false);
    let now = screen_fake(4).view().clone();
    let warned = View {
        revision: now.revision + 1,
        warning: Some("Microphone unavailable".into()),
        ..now.clone()
    };
    let stopping = View {
        revision: now.revision + 2,
        stopping: true,
        ..now.clone()
    };
    let mut fake = Fake::new(now, [warned, stopping]);
    s.screen_recording.install(fake.clone());
    let sign = s.screen_recording.sign().unwrap();
    assert!(fake.tick());
    s.screen_recording.replace(fake);
    assert_ne!(s.screen_recording.sign().unwrap().id(), sign.id());
    s.stop_screen(&sign.id());
    assert!(s.screen_recording.sign().unwrap().saving);
}

#[test]
fn screen_failure_and_warning_are_visible_with_the_window_hidden() {
    let _scoped = crate::test_paths::scoped();
    use sidenote::screen::{Fake, Screen};
    let mut s = recording(false);
    s.live = None;
    let mut warning = screen_fake(4).view().clone();
    warning.warning = Some("Microphone unavailable".into());
    s.screen_recording.install(Fake::new(warning, []));
    let rt = screen_drawn(&s, false);
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("Microphone unavailable"))
    );
    let mut failed = Fake::fails_starting();
    for _ in 0..3 {
        assert!(failed.tick());
    }
    s.screen_recording.install(failed);
    let rt = screen_drawn(&s, false);
    assert!(rt.elements().iter().any(|e| {
        e.text
            .as_deref()
            .is_some_and(|t| t.contains("That window closed"))
    }));
    assert_eq!(count(&rt, "screen-dot"), 0);
    assert!(tray::menu(&s).is_none());
}

#[test]
fn shortcut_refusal_follows_visibility_even_without_a_pill() {
    let _scoped = crate::test_paths::scoped();
    let mut s = quiet();
    s.config.meeting_icon_enabled = false;
    crate::ui::hex::notes_stop_tests::set_listener_ready(&mut s, false);
    let mut tx = Tx::default();
    let reason = crate::ui::nav::start_meeting_block(&s)
        .unwrap()
        .0
        .to_owned();
    crate::ui::nav::meeting_shortcut_at(&mut s, true, &mut tx);
    assert_eq!(s.toast.take().unwrap().0, reason);
    assert!(face(&s, false).is_none());
    crate::ui::nav::meeting_shortcut_at(&mut s, false, &mut tx);
    assert_eq!(face(&s, false).unwrap().warning, Some(reason.clone()));
    only(&screen_drawn(&s, false), "shortcut-warning");
    assert!(face(&s, true).is_none());
    s.shortcut_feedback.warning.as_mut().unwrap().1 = Instant::now();
    assert!(poll_feedback(&mut s, false, &mut tx));
    assert!(face(&s, false).is_none());
    let event = rune::KeyEvent {
        key: rune::Key::Command('n'),
        mods: rune::Mods {
            ctrl: true,
            ..Default::default()
        },
    };
    assert!(crate::ui::on_key(&mut s, &event, &mut tx));
    assert_eq!(s.toast.take().unwrap().0, reason);
    assert!(face(&s, false).is_none());
}

#[test]
fn shortcut_warning_keeps_the_controls() {
    let _scoped = crate::test_paths::scoped();
    let mut s = recording(false);
    s.screen_recording.install(screen_fake(4));
    s.shortcut_refused("Working".into(), false, &mut Tx::default());
    let rt = screen_drawn(&s, false);
    only(&rt, "shortcut-warning");
    only(&rt, "meeting-nub-stop");
    only(&rt, "screen-stop");
    s.call_detection.prompt = Some(prompts()[0]);
    let rt = screen_drawn(&s, false);
    only(&rt, "shortcut-warning");
    only(&rt, "call-question");
    only(&rt, "screen-stop");
}

#[test]
fn shortcut_start_tracks_only_its_own_failure() {
    let _scoped = crate::test_paths::scoped();
    let mut s = quiet();
    let mut tx = Tx::default();
    s.live = Some(Live::scene(Phase::Starting, None));
    let id = s.live.as_ref().unwrap().recording_id;
    s.shortcut_feedback.pending = Some(Press::Start(id));
    assert!(!poll_feedback(&mut s, false, &mut tx));
    s.hex_retire_start("Could not save meeting before recording.");
    assert!(poll_feedback(&mut s, false, &mut tx));
    assert_eq!(face(&s, false).unwrap().warning.as_deref(), s.hex.error);
    assert!(poll_feedback(&mut s, true, &mut tx));
    s.shortcut_feedback.pending = Some(Press::Start(id));
    s.live = Some(Live::scene(Phase::Starting, None));
    s.live.as_mut().unwrap().start_failed = true;
    assert!(!poll_feedback(&mut s, false, &mut tx));
    assert!(face(&s, false).is_none());
}
