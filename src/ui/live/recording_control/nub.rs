//! The meeting nub: a small floating pill with the wave and the time, shown while SideNote
//! records and its window is not in front, and while there is a question about a call. It draws
//! and places what the capsule already knows; no recording decision is made here. Windows only
//! for now.
use super::{
    RecordingStatus, State, control_status, elapsed_text,
    meeting_state::{self, MeetingState},
};
use crate::ui::{
    annotations::MarkScreen,
    call_detection::NubPrompt,
    call_question, hex,
    kit::tokens::{Size, Space},
    window,
};
use rune::{
    Align, ContentSizing, Display, DisplayTarget, Drag, KeyPolicy, OverlayHandle, OverlayInput,
    OverlayOptions, OverlayPlacement, OverlaySpec, ScreenEdge, Tx,
};
use sidenote::core::{self, MovementMode};
use std::{
    cell::{OnceCell, RefCell},
    io::{self, Write},
    path::{Path, PathBuf},
    time::Duration,
};

#[path = "nub/act.rs"]
mod act;
#[path = "nub/bar.rs"]
mod bar;
#[path = "nub/menu.rs"]
mod menu;
#[path = "nub/notice.rs"]
mod notice;
#[path = "nub/tray.rs"]
pub(in crate::ui) mod tray;

use act::{Act, Answer, current};

const KEY: &str = "meeting-nub";
const HEIGHT: f32 = Size::LIVE_PILL;
/// The open bar's height. The overlay is always this tall, so opening never moves the pill.
const BAR: f32 = HEIGHT + Space::X6;
const MARGIN: f32 = Space::X12;
const CLICK_SLOP: f32 = 4.0;
const TICK: f64 = 0.5;
const FAILED_FOR: f64 = 6.0;
const DONE_FOR: f64 = 2.0;

enum Press {
    Start(u64),
    Stop(u64, String),
}

#[derive(Default)]
pub(in crate::ui) struct Feedback {
    pending: Option<Press>,
    warning: Option<(String, std::time::Instant)>,
}

impl State {
    pub(in crate::ui) fn shortcut_refused(&mut self, reason: String, front: bool, tx: &mut Tx) {
        if front {
            self.show_toast_for(reason, Duration::from_secs(4), tx);
        } else {
            let duration = Duration::from_secs_f64(FAILED_FOR);
            self.shortcut_feedback.warning = Some((reason, std::time::Instant::now() + duration));
            tx.wake_after(duration);
        }
    }

    pub(in crate::ui) fn shortcut_start(&mut self, front: bool, tx: &mut Tx) {
        let before = self.live.as_ref().map(|live| live.recording_id);
        self.start_meeting(false);
        if let Some(live) = &self.live
            && Some(live.recording_id) != before
        {
            self.shortcut_feedback.pending = Some(Press::Start(live.recording_id));
        } else {
            let reason = self
                .hex
                .error
                .or_else(|| hex::start_blocked(self))
                .unwrap_or("Could not start the built-in recording command.");
            self.shortcut_refused(reason.into(), front, tx);
        }
    }
}

pub(in crate::ui) fn poll_feedback(s: &mut State, front: bool, tx: &mut Tx) -> bool {
    let cleared = s
        .shortcut_feedback
        .warning
        .take_if(|(_, until)| front || std::time::Instant::now() >= *until)
        .is_some();
    let Some(press) = s.shortcut_feedback.pending.take() else {
        return cleared;
    };
    let result = match &press {
        Press::Start(id) => match &s.live {
            Some(live) if live.recording_id != *id => return cleared,
            Some(live) if !live.start_failed => {
                if live.phase == crate::ui::live::Phase::Starting {
                    None
                } else {
                    Some(Ok(()))
                }
            }
            _ => Some(Err(s
                .hex
                .error
                .unwrap_or("Could not start the built-in recording command.")
                .to_owned())),
        },
        Press::Stop(id, meeting) => {
            if s.live.as_ref().is_none_or(|live| live.recording_id != *id) {
                return cleared;
            }
            if s.hex_stop_pending() {
                None
            } else if let Some(face) =
                running(s).filter(|face| face.meeting.as_ref() == Some(meeting))
            {
                Act::Stop.outcome(&face)
            } else {
                Some(Ok(()))
            }
        }
    };
    match result {
        None => s.shortcut_feedback.pending = Some(press),
        Some(Err(reason)) => {
            s.shortcut_refused(reason, front, tx);
            return true;
        }
        Some(Ok(())) => {}
    }
    cleared
}

/// Where the nub rests: a screen, its left or right side, and how far down it sits (0 top, 1 bottom).
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Spot {
    left: bool,
    height: f32,
    screen: Option<String>,
}

impl Spot {
    /// A missing or damaged file gives the default spot.
    fn load(path: &Path) -> Self {
        core::file_reads::read(path, 4096)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Self>(&bytes).ok())
            .filter(|spot| (0.0..=1.0).contains(&spot.height))
            .unwrap_or(Self {
                left: false,
                height: 0.5,
                screen: None,
            })
    }

    fn low(&self) -> bool {
        self.height > 0.5
    }

    fn save(&self, path: &Path) -> io::Result<()> {
        let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        std::fs::create_dir_all(dir)?;
        let mut temp = tempfile::NamedTempFile::new_in(dir)?;
        temp.write_all(&serde_json::to_vec(self)?)?;
        temp.as_file().sync_all()?;
        sidenote::platform::replace_file(&temp.into_temp_path(), path)
    }
}

fn scale(screen: &Display) -> f32 {
    screen.scale as f32
}

fn work(screen: &Display) -> [f32; 4] {
    let ((x, y), (w, h)) = screen.work_area();
    [x as f32, y as f32, w as f32, h as f32]
}

/// Points the nub can move between its highest and lowest place.
fn travel(screen: &Display) -> f32 {
    (work(screen)[3] / scale(screen) - BAR - 2.0 * MARGIN).max(1.0)
}

fn from_edge(edge: ScreenEdge, margin: f32, inset: f32) -> OverlayPlacement {
    OverlayPlacement::Edge {
        edge,
        margin,
        align: Align::Start,
        inset,
    }
}

/// Held by the nearer end of the screen's side, so a panel beside the bar grows inward.
fn resting(screen: &Display, spot: &Spot) -> OverlayPlacement {
    let edge = if spot.left {
        ScreenEdge::Left
    } else {
        ScreenEdge::Right
    };
    let height = spot.height.clamp(0.0, 1.0);
    let (align, share) = if spot.low() {
        (Align::End, 1.0 - height)
    } else {
        (Align::Start, height)
    };
    OverlayPlacement::Edge {
        edge,
        margin: MARGIN,
        align,
        inset: MARGIN + share * travel(screen),
    }
}

/// The remembered screen, or the main one while the remembered screen is gone.
fn home<'a>(screens: &'a [Display], spot: &Spot) -> Option<&'a Display> {
    screens
        .iter()
        .find(|screen| spot.screen.is_some() && screen.name == spot.screen)
        .or_else(|| screens.iter().find(|screen| screen.primary))
}

/// The spot a nub let go with its middle at `x`, `y` moves to: the nearest side of that screen.
fn settle(screens: &[Display], [x, y]: [f32; 2]) -> Option<Spot> {
    let distance = |screen: &Display| {
        let [left, top, w, h] = work(screen);
        (x - x.clamp(left, left + w)).hypot(y - y.clamp(top, top + h))
    };
    let screen = screens
        .iter()
        .min_by(|a, b| distance(a).total_cmp(&distance(b)))?;
    let [left, top, w, _] = work(screen);
    let inset = (y - top) / scale(screen) - BAR / 2.0 - MARGIN;
    Some(Spot {
        left: x < left + w / 2.0,
        height: (inset / travel(screen)).clamp(0.0, 1.0),
        screen: screen.name.clone(),
    })
}

#[derive(Clone, Debug, PartialEq)]
struct Face {
    warning: Option<String>,
    screen: Option<crate::ui::screen_recording::Sign>,
    /// The meeting every button here acts on.
    meeting: Option<String>,
    status: RecordingStatus,
    time: String,
    movement: MovementMode,
    in_captures: bool,
    /// The recorder hears nothing from the microphone.
    silent: bool,
    saving_failed: bool,
    busy: bool,
    stopping: bool,
    /// Why the recording cannot be paused, resumed or stopped right now.
    off: Option<&'static str>,
    error: Option<&'static str>,
    /// Hex's screen recording; `None` when Hex cannot make one.
    mark: Option<MarkScreen>,
    mark_error: Option<String>,
    /// The question about a call. It comes before everything else the nub shows.
    question: Option<NubPrompt>,
    /// No meeting runs, so the nub shows the question alone.
    alone: bool,
    /// The Settings switch lets agents read this meeting while it runs.
    shared: bool,
}

impl Face {
    /// The nub without a meeting.
    fn alone(s: &State) -> Self {
        Self {
            warning: None,
            screen: None,
            meeting: None,
            status: RecordingStatus::Paused,
            time: String::new(),
            movement: s.movement_mode,
            in_captures: s.config.meeting_icon_in_captures,
            silent: false,
            saving_failed: false,
            busy: false,
            stopping: false,
            off: None,
            error: None,
            mark: None,
            mark_error: None,
            question: None,
            alone: true,
            shared: false,
        }
    }

    /// The time of the screen recording under way.
    fn marking(&self) -> Option<&str> {
        match &self.mark {
            Some(MarkScreen::Recording(time)) => Some(time),
            _ => None,
        }
    }
}

/// Why this meeting's buttons are off, in the words the app already uses.
fn off(s: &State, view: &meeting_state::MeetingView) -> Option<&'static str> {
    if view.id.is_none() {
        return Some("The recording is still starting.");
    }
    if view.state == MeetingState::Recording {
        return hex::stop_blocked(s);
    }
    let other = meeting_state::elsewhere(s, view.id.as_deref())?;
    matches!(
        other.state,
        MeetingState::Recording | MeetingState::Starting
    )
    .then_some("Another meeting is recording")
}

/// What the nub shows now, or `None` while it stays hidden.
fn face(s: &State, in_front: bool) -> Option<Face> {
    let screen = s.screen_recording.sign();
    let enabled = !in_front && s.config.meeting_icon_enabled;
    let warning = s
        .shortcut_feedback
        .warning
        .as_ref()
        .filter(|_| !in_front)
        .map(|(text, _)| text.clone());
    if !enabled && screen.is_none() && warning.is_none() {
        return None;
    }
    let question = s.call_detection.prompt.filter(|_| enabled);
    let face = (enabled || screen.is_some())
        .then(|| running(s))
        .flatten()
        .or_else(|| {
            (screen.is_some() || question.is_some() || warning.is_some()).then(|| Face::alone(s))
        })?;
    Some(Face {
        warning,
        screen,
        question,
        ..face
    })
}

/// The meeting SideNote records or holds paused now.
fn running(s: &State) -> Option<Face> {
    let live = s.live.as_ref()?;
    let view = meeting_state::derive(s, live.session.as_ref().map(|m| m.id.as_str()));
    let shown = match view.state {
        MeetingState::Recording => s.native_backend_owns(),
        MeetingState::Paused => true,
        _ => false,
    };
    let stopping = s.hex_stop_pending();
    let status = if stopping {
        RecordingStatus::Paused
    } else {
        control_status(s, &view)
    };
    shown.then(|| Face {
        warning: None,
        screen: None,
        meeting: view.id.clone(),
        saving_failed: s
            .native_live_snapshot()
            .is_some_and(|live| live.saving_failed),
        silent: status != RecordingStatus::Paused && s.microphone_silent(),
        status,
        time: elapsed_text(&view),
        movement: s.movement_mode,
        in_captures: s.config.meeting_icon_in_captures,
        busy: view.busy,
        stopping,
        off: off(s, &view),
        error: s.hex.error,
        mark: s.mark_screen(),
        mark_error: s.mark_screen_refusal().map(str::to_owned),
        question: None,
        alone: false,
        shared: s.config.live_transcript_for_agents,
    })
}

/// Whether SideNote is in use: its window is not minimised and `foreground`, the process whose
/// window is in front, is this one.
pub(in crate::ui) fn window_in_front(shown: bool, foreground: u32) -> bool {
    shown && foreground == std::process::id()
}

struct Grab {
    screen: Option<Display>,
    start: (i32, i32),
    /// The press point inside the pill, and the pill's width, in points.
    grip: [f32; 2],
    width: f32,
    moved: bool,
}

/// A button's press on its way through the app, until the recorder has answered it.
struct Asked {
    act: Act,
    meeting: String,
    taken: bool,
}

impl Asked {
    fn new(act: Act, meeting: String) -> Self {
        Self {
            act,
            meeting,
            taken: false,
        }
    }
}

/// A short message the nub shows by itself and then drops.
struct Said {
    text: &'static str,
    reason: Option<String>,
    /// It worked, so this waits behind every other message.
    good: bool,
    lasts: f64,
    until: Option<f64>,
}

struct Nub {
    face: Face,
    shown: bool,
    spot: Spot,
    path: PathBuf,
    grab: Option<Grab>,
    ticked: f64,
    /// The pointer has rested on the nub, or a screen reader asked for the controls.
    inside: bool,
    /// More was pressed. The menu closes with the bar.
    menu: bool,
    asked: Option<Asked>,
    said: Option<Said>,
    /// The answer to the question, on its way through the app.
    answered: Option<call_question::Answer>,
}

impl Nub {
    fn new(face: Face, path: PathBuf) -> Self {
        Self {
            face,
            shown: true,
            spot: Spot::load(&path),
            path,
            grab: None,
            ticked: f64::NEG_INFINITY,
            inside: false,
            menu: false,
            asked: None,
            said: None,
            answered: None,
        }
    }

    /// Takes what to show. The bar never opens under a pointer that has just answered a question.
    fn turn(&mut self, face: Option<Face>) {
        self.shown = face.is_some();
        let Some(face) = face else {
            self.inside = false;
            self.menu = false;
            self.said = None;
            self.rest(&rune::displays());
            return;
        };
        if face.meeting != self.face.meeting {
            self.said = None;
            self.menu = false;
        }
        if self.face.question.is_some() && face.question.is_none() {
            self.inside = false;
            self.menu = false;
        }
        self.face = face;
        self.check_asked();
    }

    fn open(&self) -> bool {
        self.inside && !self.face.stopping && self.face.question.is_none()
    }

    fn menu_open(&self) -> bool {
        self.menu && self.open() && self.grab.is_none()
    }

    /// The bar's full height is in use: it is open, asks a question or times a screen recording.
    fn tall(&self) -> bool {
        self.face.screen.is_some()
            || self.open()
            || self.face.question.is_some()
            || self.face.marking().is_some()
    }

    fn waiting(&self) -> bool {
        self.face.busy || self.asked.as_ref().is_some_and(|asked| !asked.taken)
    }

    /// Notices an accepted press that the recorder refused later.
    fn check_asked(&mut self) {
        let taken = self.asked.as_ref().filter(|asked| asked.taken);
        let Some(result) = taken.and_then(|asked| asked.act.outcome(&self.face)) else {
            return;
        };
        let Some(asked) = self.asked.take() else {
            return;
        };
        let same = self.face.meeting.as_ref() == Some(&asked.meeting);
        if let Err(reason) = result
            && same
        {
            self.fail(asked.act, Some(reason));
        }
    }

    fn done(&mut self, text: &'static str) {
        self.said = Some(Said {
            text,
            reason: None,
            good: true,
            lasts: DONE_FOR,
            until: None,
        });
    }

    /// Takes the clipboard's answer to a copy made for `meeting`.
    fn copied(&mut self, meeting: &str, worked: bool) {
        if !self.shown || self.face.meeting.as_deref() != Some(meeting) {
            return;
        }
        if worked {
            self.done("Copied");
            return;
        }
        self.said = Some(Said {
            text: "Couldn\u{2019}t copy",
            reason: None,
            good: false,
            lasts: FAILED_FOR,
            until: None,
        });
    }

    fn fail(&mut self, act: Act, reason: Option<String>) {
        self.said = Some(Said {
            text: act.failed(self.face.marking().is_some()),
            reason,
            good: false,
            lasts: FAILED_FOR,
            until: None,
        });
    }

    /// Takes the app's answer to a press.
    fn hear(&mut self, act: Act, answer: Answer) {
        match (answer, &mut self.asked) {
            (Some(Ok(())), _) if act == Act::Highlight => {
                self.asked = None;
                self.done("Highlighted");
            }
            (Some(Ok(())), Some(asked)) => asked.taken = true,
            (Some(Err(reason)), _) => {
                self.asked = None;
                self.fail(act, reason);
            }
            _ => self.asked = None,
        }
    }

    /// Drops a message whose time is up; otherwise says how long it has left. A question hides
    /// the message, so its time starts over after that.
    fn expire(&mut self, clock: f64) -> Option<f64> {
        let said = self.said.as_mut()?;
        if self.face.question.is_some() {
            said.until = None;
            return None;
        }
        let left = *said.until.get_or_insert(clock + said.lasts) - clock;
        if left <= 0.0 {
            self.said = None;
            return None;
        }
        Some(left)
    }

    /// The gap between the overlay's top and the top of the pill or bar drawn in it.
    fn strip(&self) -> f32 {
        if self.tall() {
            0.0
        } else {
            (BAR - HEIGHT) / 2.0
        }
    }

    /// Drops an unfinished drag and goes back to the remembered spot, always fully on a screen.
    fn rest(&mut self, screens: &[Display]) {
        self.grab = None;
        if let Some(screen) = home(screens, &self.spot) {
            place(Some(screen), resting(screen, &self.spot));
        }
    }

    /// Follows the pointer once it leaves the press point; from then on this is not a click.
    /// Returns the middle of the moved pill in desktop pixels.
    fn pull(&mut self, pointer: Option<(i32, i32)>) -> Option<[f32; 2]> {
        let strip = self.strip();
        let grab = self.grab.as_mut()?;
        let ((x, y), screen) = (pointer?, grab.screen.as_ref()?);
        let (dx, dy) = (x - grab.start.0, y - grab.start.1);
        grab.moved |= (dx as f32).hypot(dy as f32) > CLICK_SLOP * scale(screen);
        if !grab.moved {
            return None;
        }
        let left = x as f32 - grab.grip[0] * scale(screen);
        let top = y as f32 - (grab.grip[1] + strip) * scale(screen);
        let [x, y, ..] = work(screen).map(|side| side / scale(screen));
        let (margin, inset) = (left / scale(screen) - x, top / scale(screen) - y);
        place(None, from_edge(ScreenEdge::Left, margin, inset));
        let half = scale(screen) / 2.0;
        Some([left + grab.width * half, top + BAR * half])
    }

    /// Ends a press. A drag settles on the nearest side and is remembered; true means a click.
    fn release(&mut self, screens: &[Display], pointer: Option<(i32, i32)>) -> bool {
        let middle = self.pull(pointer);
        let Some(grab) = self.grab.take() else {
            return false;
        };
        if let Some(spot) = middle.and_then(|middle| settle(screens, middle)) {
            self.spot = spot;
            let _ = self.spot.save(&self.path);
        }
        if grab.moved {
            self.rest(screens);
        }
        !grab.moved
    }
}

fn drag(nub: &mut Nub, d: &mut Drag, _: &mut Tx) {
    match d.phase {
        rune::Phase::Down => {
            let start = d.screen_point();
            nub.grab = Some(Grab {
                screen: start.and_then(|_| home(&rune::displays(), &nub.spot).cloned()),
                start: start.unwrap_or_default(),
                grip: [d.x, d.y],
                width: d.w,
                moved: false,
            });
        }
        rune::Phase::Move => {
            nub.pull(d.screen_point());
        }
        rune::Phase::Up if d.cancelled() => nub.rest(&rune::displays()),
        rune::Phase::Up => {
            let click = nub.release(&rune::displays(), d.screen_point());
            if click && !nub.open() && nub.face.question.is_none() {
                open_note();
            }
        }
    }
}

/// Wakes the app while the shown time runs, so it moves on while the main window draws nothing.
fn tick(nub: &mut Nub, clock: f64, tx: &mut Tx) -> bool {
    let said = nub.said.is_some();
    if let Some(left) = nub.expire(clock) {
        tx.wake_after(Duration::from_secs_f64(left));
    }
    let marking = matches!(
        nub.face.mark,
        Some(MarkScreen::Starting | MarkScreen::Recording(_) | MarkScreen::Finishing)
    );
    if nub.shown
        && (nub
            .face
            .screen
            .as_ref()
            .is_some_and(|sign| sign.failure.is_none())
            || marking
            || nub.face.status != RecordingStatus::Paused)
    {
        if clock - nub.ticked >= TICK {
            nub.ticked = clock;
            if let Some(app) = window::handle() {
                app.wake();
            }
        }
        let left = (TICK - (clock - nub.ticked)).clamp(0.0, TICK);
        tx.wake_after(Duration::from_secs_f64(left));
    }
    said && nub.said.is_none()
}

/// An overlay that never takes the keyboard and is left out of screen captures unless asked for.
fn spec(nub: &Nub) -> OverlaySpec<Nub> {
    let screens = rune::displays();
    let screen = home(&screens, &nub.spot);
    let spec = OverlaySpec::new(KEY, (BAR, BAR), bar::view);
    #[cfg(target_os = "windows")]
    let spec = spec.renderer(rune::RendererKind::Cpu);
    spec.interactive(true)
        .options(OverlayOptions {
            placement: screen.map(|screen| resting(screen, &nub.spot)),
            display: screen.map_or(DisplayTarget::Primary, target),
            exclude_from_capture: !nub.face.in_captures,
            keys: KeyPolicy::None,
            input: OverlayInput::All,
            ..OverlayOptions::default()
        })
        .sizing(ContentSizing::Fit)
        .poll(tick)
        .release_gpu_when_hidden()
}

fn show_note(s: &mut State, tx: &mut Tx) {
    if s.live.is_none() {
        return;
    }
    s.open_live();
    s.ask_hidden = true;
    s.toggle_ask_hidden(tx);
}

/// Opens the live note with Ask set to this meeting, whatever it was set to. Asks nothing.
fn show_ask(s: &mut State, tx: &mut Tx) {
    show_note(s, tx);
    s.set_ask_scope(false);
}

/// Ask live, for the meeting its row was drawn for.
fn ask_live(nub: &mut Nub) {
    nub.menu = false;
    let (Some(meeting), Some(app)) = (nub.face.meeting.clone(), window::handle()) else {
        return;
    };
    app.update(move |s: &mut State, tx: &mut Tx| {
        if current(s) == Some(meeting.as_str()) {
            show_ask(s, tx);
            app.open();
        }
    });
}

/// What an agent needs to follow this meeting. It grants nothing: only the Settings switch does.
fn agent_text(meeting: &str) -> String {
    format!(
        "Use Sidenote's live_transcript tool to follow the meeting being recorded. Call it without a cursor first, then pass nextCursor each time. Pass \"{meeting}\" as meeting_id."
    )
}

/// Share live with an agent, for the meeting its row was drawn for.
fn share_live(nub: &mut Nub, tx: &mut Tx) {
    nub.menu = false;
    nub.said = None;
    let Some(meeting) = nub.face.meeting.clone() else {
        return;
    };
    tx.copy_then(agent_text(&meeting), move |nub: &mut Nub, result, _| {
        nub.copied(&meeting, result.is_ok());
    });
}

fn open_note() {
    if let Some(app) = window::handle() {
        app.update(show_note);
        app.open();
    }
}

/// Sends a button's press to the app, for the meeting the button was drawn for.
fn press(nub: &mut Nub, act: Act) {
    let Some(meeting) = nub.face.meeting.clone() else {
        if act == Act::Stop {
            crate::ui::hex::StopSource::Pill.reject("refused reason=no-meeting");
            nub.fail(act, None);
        }
        return;
    };
    nub.said = None;
    nub.menu = false;
    nub.asked = Some(Asked::new(act, meeting.clone()));
    if let Some(app) = window::handle() {
        app.update(move |s: &mut State, _: &mut Tx| send(s, act, &meeting));
    }
}

/// Sends an answer to the app, for the question its button was drawn for.
fn answer(nub: &mut Nub, answer: call_question::Answer) {
    nub.answered = Some(answer);
    if let Some(app) = window::handle() {
        app.update(move |s: &mut State, _: &mut Tx| {
            answer.give(s);
            if let Some(nub) = made() {
                nub.update(|nub, _| nub.answered = None);
            }
        });
    }
}

/// Runs `act` in the app and gives the nub its answer. A hidden nub keeps no message for later;
/// the app's notice says it instead.
fn send(s: &mut State, act: Act, meeting: &str) {
    let _ = send_from(s, act, meeting, crate::ui::hex::StopSource::Pill);
}

fn send_from(s: &mut State, act: Act, meeting: &str, source: crate::ui::hex::StopSource) -> Answer {
    let mut answer = act.perform_from(s, meeting, source);
    if act == Act::Stop && answer.is_none() {
        source.reject("refused reason=changed");
        let message = "The meeting changed. Stop was not sent.";
        s.notice = Some(message.into());
        answer = Some(Err(Some(message.into())));
    }
    let shown = SEEN.with_borrow(Option::is_some);
    notice::hear(s, act, meeting, &answer, shown);
    if let Some(nub) = made() {
        let reply = answer.clone();
        nub.update(move |nub, _| {
            if nub.shown {
                nub.hear(act, reply);
            } else {
                nub.asked = None;
            }
        });
    }
    answer
}

thread_local! {
    static NUB: OnceCell<OverlayHandle<Nub>> = const { OnceCell::new() };
    static SEEN: RefCell<Option<Face>> = const { RefCell::new(None) };
}

fn made() -> Option<OverlayHandle<Nub>> {
    NUB.with(|nub| nub.get().cloned())
}

fn target(screen: &Display) -> DisplayTarget {
    let id = screen.id.clone();
    id.map_or(DisplayTarget::Primary, DisplayTarget::Id)
}

fn place(screen: Option<&Display>, placement: OverlayPlacement) {
    if let Some(nub) = made() {
        if let Some(screen) = screen {
            nub.set_display(target(screen));
        }
        nub.set_placement(Some(placement));
    }
}

/// Makes the overlay, the first time there is something to show.
fn make(face: Face) -> Option<OverlayHandle<Nub>> {
    let nub = window::handle()?.overlay(move || {
        let nub = Nub::new(face, core::state_dir().join("local/meeting-nub.json"));
        (spec(&nub), nub)
    });
    NUB.with(|cell| cell.set(nub.clone())).ok()?;
    Some(nub)
}

/// Brings the nub in line with the app. Runs on every app poll and stops early when nothing changed.
/// Returns whether the app has something new to draw.
pub(in crate::ui) fn sync(s: &mut State, in_front: bool) -> bool {
    let told = follow(s, in_front);
    let on_nub = SEEN.with_borrow(|face| face.as_ref().is_some_and(|face| face.question.is_some()));
    let moved = std::mem::replace(&mut s.call_question.on_nub, on_nub) != on_nub;
    told || moved
}

fn follow(s: &mut State, in_front: bool) -> bool {
    let next = face(s, in_front);
    let told = notice::follow(s, next.is_some());
    if SEEN.with_borrow(|last| *last == next) {
        return told;
    }
    let Some(nub) = made().or_else(|| make(next.clone()?)) else {
        if let Some((reason, _)) = s.shortcut_feedback.warning.take() {
            s.notice = Some(reason);
            return true;
        }
        return told;
    };
    let warning = s.shortcut_feedback.warning.clone();
    let last = SEEN.replace(next.clone());
    if let Some(face) = &next {
        nub.set_exclude_from_capture(!face.in_captures);
    }
    let (was, shown) = (last.is_some(), next.is_some());
    nub.update(move |nub, _| nub.turn(next));
    match (was, shown) {
        (false, true) => nub.show(),
        (true, false) => nub.hide(),
        _ => {}
    }
    if let Some((reason, until)) = warning
        && last.as_ref().and_then(|f| f.warning.as_ref()) != Some(&reason)
    {
        nub.after_presented(move |_, outcome, _| {
            if !outcome.is_presented()
                && let Some(app) = window::handle()
            {
                app.update(move |s: &mut State, _: &mut Tx| {
                    if s.shortcut_feedback
                        .warning
                        .as_ref()
                        .is_some_and(|(_, end)| *end == until)
                    {
                        s.notice = Some(reason);
                    }
                });
            }
        });
    }
    if let Some(id) = call_question::unseen(s)
        .filter(|_| SEEN.with_borrow(|face| face.as_ref().is_some_and(|f| f.question.is_some())))
    {
        nub.after_presented(move |_, outcome, _| {
            if let Some(app) = window::handle().filter(|_| outcome.is_presented()) {
                app.update(move |s: &mut State, _: &mut Tx| call_question::seen(s, id));
            }
        });
    }
    told
}

/// Keeps the nub on a screen when one is added, removed, resized or rescaled.
pub(in crate::ui) fn displays_changed() {
    if let Some(nub) = made() {
        nub.update(|nub, _| nub.rest(&rune::displays()));
    }
}

#[cfg(test)]
#[path = "nub/tests.rs"]
mod tests;
