//! The meeting nub: a small floating pill with the wave and the time, shown while SideNote
//! records and its window is not in front. It draws and places what the capsule already knows;
//! no recording decision is made here. Windows only for now.
use super::{
    Palette, RecordingStatus, State, control_status, elapsed_text, meeting_state, roles,
    wave_graphic,
};
use crate::ui::{
    kit::tokens::{Radius, Size, Space},
    theme, window,
};
use rune::{
    Align, Color, ContentSizing, Cx, Display, DisplayTarget, Drag, El, KeyPolicy, OverlayHandle,
    OverlayInput, OverlayOptions, OverlayPlacement, OverlaySpec, ScreenEdge, Tx, a11y, row, text,
};
use sidenote::core::{self, MovementMode};
use std::{
    cell::{OnceCell, RefCell},
    io::{self, Write},
    path::{Path, PathBuf},
    time::Duration,
};

const KEY: &str = "meeting-nub";
const HEIGHT: f32 = Size::LIVE_PILL;
const MARGIN: f32 = Space::X12;
const CLICK_SLOP: f32 = 4.0;
const TICK: f64 = 0.5;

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
    (work(screen)[3] / scale(screen) - HEIGHT - 2.0 * MARGIN).max(1.0)
}

fn from_edge(edge: ScreenEdge, margin: f32, inset: f32) -> OverlayPlacement {
    OverlayPlacement::Edge {
        edge,
        margin,
        align: Align::Start,
        inset,
    }
}

fn resting(screen: &Display, spot: &Spot) -> OverlayPlacement {
    let edge = if spot.left {
        ScreenEdge::Left
    } else {
        ScreenEdge::Right
    };
    let inset = MARGIN + spot.height.clamp(0.0, 1.0) * travel(screen);
    from_edge(edge, MARGIN, inset)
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
    let inset = (y - top) / scale(screen) - HEIGHT / 2.0 - MARGIN;
    Some(Spot {
        left: x < left + w / 2.0,
        height: (inset / travel(screen)).clamp(0.0, 1.0),
        screen: screen.name.clone(),
    })
}

#[derive(Clone, Debug, PartialEq)]
struct Face {
    status: RecordingStatus,
    time: String,
    movement: MovementMode,
    in_captures: bool,
}

/// What the nub shows now, or `None` while it stays hidden.
fn face(s: &State, in_front: bool) -> Option<Face> {
    if in_front || !s.config.meeting_icon_enabled {
        return None;
    }
    let live = s.live.as_ref()?;
    let view = meeting_state::derive(s, live.session.as_ref().map(|m| m.id.as_str()));
    let shown = match view.state {
        meeting_state::MeetingState::Recording => s.native_backend_owns(),
        meeting_state::MeetingState::Paused => true,
        _ => false,
    };
    shown.then(|| Face {
        status: if s.hex_stop_pending() {
            RecordingStatus::Paused
        } else {
            control_status(s, &view)
        },
        time: elapsed_text(&view),
        movement: s.movement_mode,
        in_captures: s.config.meeting_icon_in_captures,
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

struct Nub {
    face: Face,
    shown: bool,
    spot: Spot,
    path: PathBuf,
    grab: Option<Grab>,
    ticked: f64,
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
        }
    }

    fn turn(&mut self, face: Option<Face>) {
        self.shown = face.is_some();
        match face {
            Some(face) => self.face = face,
            None => self.rest(&rune::displays()),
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
        let grab = self.grab.as_mut()?;
        let ((x, y), screen) = (pointer?, grab.screen.as_ref()?);
        let (dx, dy) = (x - grab.start.0, y - grab.start.1);
        grab.moved |= (dx as f32).hypot(dy as f32) > CLICK_SLOP * scale(screen);
        if !grab.moved {
            return None;
        }
        let left = x as f32 - grab.grip[0] * scale(screen);
        let top = y as f32 - grab.grip[1] * scale(screen);
        let [x, y, ..] = work(screen).map(|side| side / scale(screen));
        let (margin, inset) = (left / scale(screen) - x, top / scale(screen) - y);
        place(None, from_edge(ScreenEdge::Left, margin, inset));
        let half = scale(screen) / 2.0;
        Some([left + grab.width * half, top + HEIGHT * half])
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
            if nub.release(&rune::displays(), d.screen_point()) {
                open_note();
            }
        }
    }
}

/// Wakes the app while the shown time runs, so it moves on while the main window draws nothing.
fn tick(nub: &mut Nub, clock: f64, tx: &mut Tx) -> bool {
    if nub.shown && nub.face.status != RecordingStatus::Paused {
        if clock - nub.ticked >= TICK {
            nub.ticked = clock;
            if let Some(app) = window::handle() {
                app.wake();
            }
        }
        let left = (TICK - (clock - nub.ticked)).clamp(0.0, TICK);
        tx.wake_after(Duration::from_secs_f64(left));
    }
    false
}

fn shade(hex: &str) -> Color {
    rune::hex(hex).unwrap_or(Color::BLACK)
}

fn view(nub: &Nub, cx: &mut Cx<Nub>) -> El {
    let face = &nub.face;
    let reduced = face.movement.is_reduced(cx.is_reduced_motion());
    if face.movement != MovementMode::System {
        cx.reduced_motion(reduced);
    }
    let p = Palette {
        ink: shade("#fcfbf8"),
        ..theme::palette(true)
    };
    let ink = match face.status {
        RecordingStatus::Unknown => p.warn,
        RecordingStatus::Paused => p.soft,
        _ => p.ink,
    };
    let time = text(face.time.clone())
        .key("meeting-nub-time")
        .font(roles::NAME.style().features("'tnum' 1"))
        .color(ink)
        .a11y_hidden()
        .inert();
    let pill = row()
        .key(KEY)
        .h(HEIGHT)
        .items_center()
        .gap(Space::X4)
        .pr(Space::X12)
        .radius(Radius::LIVE_PILL)
        .fill(shade("#1e1e1c"))
        .border(Space::X1, shade("#3d3d39"))
        .role("button")
        .label(format!("{}, {}", face.status.label(), face.time))
        .a11y_actions(&[a11y::Action::Click])
        .on_drag(drag)
        .child(wave_graphic(p, face.status, reduced))
        .child(time);
    row()
        .on_a11y_action(|_: &mut Nub, key, action, _| {
            let open = key == KEY && action == a11y::Action::Click;
            if open {
                open_note();
            }
            open
        })
        .child(pill)
}

/// An overlay that never takes the keyboard and is left out of screen captures unless asked for.
fn spec(nub: &Nub) -> OverlaySpec<Nub> {
    let screens = rune::displays();
    let screen = home(&screens, &nub.spot);
    OverlaySpec::new(KEY, (HEIGHT, HEIGHT), view)
        .interactive(true)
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

fn open_note() {
    if let Some(app) = window::handle() {
        app.update(show_note);
        app.open();
    }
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
pub(in crate::ui) fn sync(s: &State, in_front: bool) {
    let next = face(s, in_front);
    if SEEN.with_borrow(|last| *last == next) {
        return;
    }
    let Some(nub) = made().or_else(|| make(next.clone()?)) else {
        return;
    };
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
}

/// Keeps the nub on a screen when one is added, removed, resized or rescaled.
pub(in crate::ui) fn displays_changed() {
    if let Some(nub) = made() {
        nub.update(|nub, _| nub.rest(&rune::displays()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::live::{Live, Phase};
    use rune::{ElementInfo, Env, Runtime};
    use sidenote::core::meeting_parts::{Meeting, Part, Phase as SavedPhase};
    use sidenote_recorder::{
        Availability, BackendKind, Levels, RecorderBackend, RecorderError, RecorderStatus,
        RecordingId, StartRequest, StopReport,
    };
    use std::sync::Arc;

    const PART: &str = "1765262400000-7";
    const STARTED_MS: u64 = 1_765_262_400_000;

    struct Recorder {
        paused: bool,
    }

    impl RecorderBackend for Recorder {
        fn kind(&self) -> BackendKind {
            BackendKind::Native
        }

        fn availability(&self) -> Availability {
            Availability::Ready
        }

        fn start(&self, _: &StartRequest) -> Result<RecordingId, RecorderError> {
            Err(RecorderError::Busy)
        }

        fn stop(&self, _: &RecordingId) -> Result<StopReport, RecorderError> {
            Err(RecorderError::NotRecording)
        }

        fn is_paused(&self, _: &RecordingId) -> bool {
            self.paused
        }

        fn status(&self) -> Result<RecorderStatus, RecorderError> {
            Ok(RecorderStatus::Recording {
                id: RecordingId::new(PART).unwrap(),
                started_at_ms: STARTED_MS,
            })
        }

        fn levels(&self) -> Result<Option<Levels>, RecorderError> {
            Ok(None)
        }
    }

    fn recording(paused: bool) -> State {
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
        s.hex.native_recorder = Some(Arc::new(Recorder { paused }));
        s.hex.native_live = None;
        s.config.meeting_icon_enabled = true;
        s.config.meeting_icon_in_captures = false;
        s
    }

    fn sample(status: RecordingStatus) -> Face {
        Face {
            status,
            time: "12:34".into(),
            movement: MovementMode::System,
            in_captures: false,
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
        let p = theme::palette(true);
        for (status, ink) in [
            (RecordingStatus::Recording, shade("#fcfbf8")),
            (RecordingStatus::Paused, p.soft),
            (RecordingStatus::Unknown, p.warn),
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
        assert_eq!(p.soft, shade("#bcb9b0"));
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
    fn nub_overlay_takes_no_keys_and_stays_out_of_captures_by_default() {
        let (mut nub, _dir) = nub(RecordingStatus::Recording);
        let options = spec(&nub).options;
        assert_eq!(options.keys, KeyPolicy::None);
        assert!(options.exclude_from_capture);
        nub.face.in_captures = true;
        assert!(!spec(&nub).options.exclude_from_capture);
        assert!(!sidenote::core::Config::default().meeting_icon_in_captures);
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
        let OverlayPlacement::Edge { margin, inset, .. } = resting(screen, spot) else {
            panic!("the nub rests on an edge");
        };
        assert_eq!(margin, MARGIN);
        inset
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
                let bottom = inset(&changed, &spot) + HEIGHT;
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
        for x in [16.0, time[0] + time[2] / 2.0] {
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
}
