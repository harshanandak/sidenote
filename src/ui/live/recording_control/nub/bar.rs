//! How the nub looks: the resting pill, the open bar, a question and the panel beside the bar.
use super::super::{Palette, RecordingStatus, pill, roles, wave_graphic};
use super::{
    Act, BAR, HEIGHT, KEY, Nub, answer, drag,
    menu::{menu, more_button},
    open_note, press,
};
use crate::ui::{
    annotations::MarkScreen,
    call_question::{Choice, Question, question},
    icons,
    kit::tokens::{Radius, Size, Space},
    theme,
    widgets::ButtonDisabled,
};
use rune::{Color, Cx, El, Transition, Tx, a11y, col, el, row, text};
use sidenote::core::MovementMode;
use std::time::Duration;

const PAD: f32 = Space::X5;
pub(super) const BUTTON: f32 = Size::CONTROL;
/// Puts the time where the resting pill has it, so opening moves neither the time nor the wave.
const LEAD: f32 = HEIGHT + Space::X4 - PAD - BUTTON;
const SILENT: &str = "Mic is silent";
const SAVING: &str = "Saving\u{2026}";
pub(super) const PANEL: f32 = 278.0;
const OPEN_AFTER: Duration = Duration::from_millis(150);
const CLOSE_AFTER: Duration = Duration::from_millis(300);

pub(super) fn shade(hex: &str) -> Color {
    rune::hex(hex).unwrap_or(Color::BLACK)
}

/// The nub's own colours, the same in every theme.
pub(super) fn palette() -> Palette {
    Palette {
        ink: shade("#fcfbf8"),
        soft: shade("#bcb9b0"),
        warn: shade("#e3aa55"),
        ..theme::palette(true)
    }
}

/// The one message beside the time, first match wins. A question about a call replaces it.
fn message(nub: &Nub, p: Palette) -> Option<(&'static str, Color)> {
    let good = nub.said.as_ref().filter(|said| said.good);
    if let (Some(said), None) = (&nub.said, good) {
        return Some((said.text, p.warn));
    }
    if nub.face.stopping {
        return Some(("Stopping\u{2026}", p.soft));
    }
    if nub.face.saving_failed {
        return Some(("Audio not saving. Stop and restart.", p.warn));
    }
    if nub.face.silent {
        return Some((SILENT, p.warn));
    }
    if nub.face.computer_silent {
        return Some((super::super::COMPUTER_SILENT, p.warn));
    }
    match nub.face.mark {
        Some(MarkScreen::Finishing) => Some((SAVING, p.soft)),
        Some(MarkScreen::Recording(_)) => None,
        _ => good.map(|said| (said.text, p.ink)),
    }
}

fn shape(height: f32, radius: f32) -> El {
    row()
        .key(KEY)
        .h(height)
        .items_center()
        .radius(radius)
        .fill(shade("#1e1e1c"))
        .border(Space::X1, shade("#3d3d39"))
        .transition(Transition::none())
}

fn time(nub: &Nub, p: Palette) -> El {
    let ink = match nub.face.status {
        RecordingStatus::Unknown => p.warn,
        RecordingStatus::Paused => p.soft,
        _ => p.ink,
    };
    text(nub.face.time.clone())
        .key("meeting-nub-time")
        .font(roles::NAME.style().features("'tnum' 1"))
        .color(ink)
}

pub(super) fn button(key: &'static str, label: impl Into<String>, glyph: El) -> El {
    let label: String = label.into();
    row()
        .key(key)
        .size(BUTTON, BUTTON)
        .radius(BUTTON / 2.0)
        .items_center()
        .justify_center()
        .role("button")
        .label(label)
        .hover_fill(shade("#33332f"))
        .preserve_focus_on_press(true)
        .transition(Transition::none())
        .child(glyph.a11y_hidden().inert())
}

/// A button that asks the app to do `act`, or says why it can't right now.
fn act_button(nub: &Nub, act: Act, key: &'static str, label: &'static str, glyph: El) -> El {
    let button = button(key, label, glyph).on_press(move |nub: &mut Nub| press(nub, act));
    let button = match nub.face.off {
        Some(reason) => button.description(reason),
        None => button,
    };
    button.button_disabled(nub.face.off.is_some() || nub.waiting())
}

fn glyph(icon: &'static rune::Icon, size: f32) -> El {
    icons::draw(icon, size, shade("#cbc8bf"))
}

fn divider() -> El {
    el().size(Space::X1, Space::X18).fill(shade("#3f3f3b"))
}

/// Pause or Resume and the time, where the resting pill has the wave and the time.
fn lead(nub: &Nub, p: Palette) -> El {
    let first = if nub.face.status == RecordingStatus::Paused {
        let play = glyph(icons::PLAY, icons::INLINE);
        act_button(nub, Act::Resume, "meeting-nub-resume", "Resume", play)
    } else {
        let bars = pill::pause_bars(p);
        act_button(nub, Act::Pause, "meeting-nub-pause", "Pause", bars)
    };
    let time = time(nub, p)
        .role("button")
        .label("Open the live note")
        .preserve_focus_on_press(true)
        .on_press(|_: &mut Nub| open_note());
    row().items_center().gap(LEAD).child(first).child(time)
}

/// The wave and the time at rest, held by the taller bar.
fn held(nub: &Nub, p: Palette, reduced: bool) -> El {
    row()
        .items_center()
        .gap(Space::X4)
        .child(wave_graphic(p, nub.face.status, reduced))
        .child(time(nub, p))
}

fn mark_button(nub: &Nub) -> Option<El> {
    let mark = nub.face.mark.as_ref()?;
    let icon = glyph(&icons::ANNOTATIONS, icons::INLINE);
    let button = button("meeting-nub-mark", "Mark the screen", icon)
        .on_press(|nub: &mut Nub| press(nub, Act::Mark));
    let button = match mark {
        MarkScreen::Finishing => button.description("Saving the pictures."),
        _ => button,
    };
    Some(button.button_disabled(*mark != MarkScreen::Start || nub.waiting()))
}

/// While the screen is recorded the bar shows that recording's time and its Stop. The meeting's
/// own Stop is not drawn, so there is never a choice between two.
fn marking_bar(nub: &Nub, p: Palette, reduced: bool, screen_time: &str) -> El {
    let (words, ink) = match message(nub, p) {
        Some((words, ink)) => (words.to_owned(), ink),
        None => (format!("Screen {screen_time}"), p.warn),
    };
    let words = text(words)
        .key("meeting-nub-message")
        .font(roles::NAV.medium().style().features("'tnum' 1"))
        .color(ink);
    let stop = glyph(&icons::STOP, icons::INLINE);
    let stop = button("meeting-nub-stop-marking", "Stop marking the screen", stop)
        .on_press(|nub: &mut Nub| press(nub, Act::StopMark))
        .button_disabled(nub.waiting());
    let (first, pad) = if nub.open() {
        (lead(nub, p), PAD)
    } else {
        (held(nub, p, reduced), Space::X0)
    };
    whole_bar(nub, pad, vec![first, divider(), words, stop])
        .label(format!("Marking the screen, {}", nub.face.status.label()))
}

/// One answer to a question: its words on a chip, or a close icon.
fn choice_button(choice: Choice, off: bool) -> El {
    let button = if let Some(words) = choice.text {
        let (fill, ink) = if choice.main {
            ("#fcfbf8", "#1e1e1c")
        } else {
            ("#33332f", "#fcfbf8")
        };
        let words = text(words).font(roles::NAV.bold().style());
        row()
            .key(choice.key)
            .h(BUTTON)
            .px(Space::X12)
            .radius(BUTTON / 2.0)
            .items_center()
            .role("button")
            .label(choice.label)
            .fill(shade(fill))
            .preserve_focus_on_press(true)
            .transition(Transition::none())
            .child(words.color(shade(ink)).a11y_hidden().inert())
    } else {
        button(choice.key, choice.label, glyph(&icons::X, icons::INLINE))
    };
    let given = choice.answer;
    button
        .on_press(move |nub: &mut Nub| answer(nub, given))
        .button_disabled(off)
}

/// The question about a call, after the wave while a meeting runs. A screen reader hears its
/// words when they appear.
fn question_bar(nub: &Nub, p: Palette, reduced: bool, ask: Question) -> El {
    let off = ask.pending() || nub.answered.is_some();
    let ink = if ask.failed() { p.warn } else { p.ink };
    let words = text(ask.words)
        .key("call-question")
        .font(roles::NAV.medium().style())
        .color(ink)
        .role("status");
    let (wave, pad) = if nub.face.alone {
        (None, Space::X14)
    } else {
        (Some(wave_graphic(p, nub.face.status, reduced)), Space::X0)
    };
    let mut parts: Vec<El> = wave.into_iter().collect();
    parts.extend([words, divider()]);
    let choices = ask.choices.into_iter();
    parts.extend(choices.map(|choice| choice_button(choice, off)));
    whole_bar(nub, pad, parts).label("Question about a call")
}

/// The open bar. On the right side of the screen the buttons sit left of Pause and the time, so
/// Pause opens under the pointer there too and Stop is always the furthest button.
fn bar(nub: &Nub, p: Palette) -> El {
    let stop = glyph(&icons::STOP, icons::INLINE);
    let label = if nub.face.screen.is_some() {
        "Stop meeting"
    } else {
        "Stop"
    };
    let stop = act_button(nub, Act::Stop, "meeting-nub-stop", label, stop);
    let bookmark = glyph(icons::HIGHLIGHT, icons::INLINE);
    let highlight = act_button(
        nub,
        Act::Highlight,
        "meeting-nub-highlight",
        "Highlight this moment",
        bookmark,
    );
    let mut parts = vec![lead(nub, p), divider(), highlight];
    parts.extend(mark_button(nub));
    parts.push(more_button(nub));
    parts.push(divider());
    parts.push(stop);
    whole_bar(nub, PAD, parts).label("Meeting controls")
}

/// Lays `parts` out from the wave towards the middle of the screen. `pad` goes before the wave.
fn whole_bar(nub: &Nub, pad: f32, mut parts: Vec<El>) -> El {
    let (start, end) = if nub.spot.left {
        (pad, PAD)
    } else {
        parts.reverse();
        (PAD, Space::X12)
    };
    shape(BAR, BAR / 2.0)
        .role("group")
        .gap(Space::X6)
        .pl(start)
        .pr(end)
        .children(parts)
}

fn resting(nub: &Nub, p: Palette, reduced: bool) -> El {
    let face = &nub.face;
    let mut label = format!("{}, {}", face.status.label(), face.time);
    let message = message(nub, p).map(|(words, ink)| {
        label = format!("{label}, {words}");
        text(words)
            .key("meeting-nub-message")
            .font(roles::NAV.medium().style())
            .color(ink)
            .pl(Space::X4)
            .a11y_hidden()
            .inert()
    });
    shape(HEIGHT, Radius::LIVE_PILL)
        .gap(Space::X4)
        .pr(Space::X12)
        .role("button")
        .label(label)
        .a11y_actions(&[a11y::Action::Click])
        .a11y_action("controls", "Show the controls", |nub: &mut Nub, _| {
            nub.inside = true;
        })
        .child(wave_graphic(p, face.status, reduced))
        .child(time(nub, p).a11y_hidden().inert())
        .children(message)
}

/// Says in full, beside the open bar, what the bar has no room for.
fn panel(nub: &Nub, p: Palette) -> Option<El> {
    if !nub.open() || nub.grab.is_some() {
        return None;
    }
    let (words, ink) = match (&nub.said, nub.face.off) {
        (Some(said), _) if !said.good => {
            let reason = said.reason.as_deref().unwrap_or("Try again.");
            (format!("{}. {reason}", said.text), p.warn)
        }
        _ if nub.face.saving_failed => (
            "Audio is not being saved. Stop and start a new recording.".into(),
            p.warn,
        ),
        _ if nub.face.silent => (
            format!("{SILENT}. Check that it is connected and not muted."),
            p.warn,
        ),
        _ if nub.face.computer_silent => (super::super::COMPUTER_SILENT.into(), p.warn),
        (good, reason) => {
            let saving = nub.face.mark == Some(MarkScreen::Finishing);
            let saving = saving.then_some("Saving the pictures\u{2026}");
            let good = good.as_ref().map(|said| said.text);
            (reason.or(saving).or(good)?.to_owned(), p.soft)
        }
    };
    Some(
        col()
            .key("meeting-nub-panel")
            .w(PANEL)
            .px(Space::X14)
            .py(Space::X9)
            .radius(Radius::NOTICE)
            .fill(shade("#1e1e1c"))
            .border(Space::X1, shade("#3d3d39"))
            .role("status")
            .label(words.clone())
            .transition(Transition::none())
            .child(roles::NAV.wrap(words, ink).a11y_hidden()),
    )
}

fn screen_rows(nub: &Nub, p: Palette, sign: &crate::ui::screen_recording::Sign) -> Vec<El> {
    let mut rows = Vec::new();
    if sign.active() {
        let dot = el()
            .key("screen-dot")
            .size(Space::X8, Space::X8)
            .radius(Space::X4)
            .fill(p.danger);
        let time = format!("Screen {}", super::super::stamp(sign.elapsed));
        let mut parts = vec![
            dot,
            text(time)
                .key("screen-time")
                .font(roles::NAME.style())
                .color(p.ink),
        ];
        if sign.saving {
            parts.push(roles::NAV.line(SAVING, p.soft).key("screen-saving"));
        } else {
            let id = sign.id();
            let stop = button(
                "screen-stop",
                "Stop screen recording",
                glyph(&icons::STOP, icons::INLINE),
            )
            .on_press(move |_: &mut Nub| {
                if let Some(app) = super::window::handle() {
                    let id = id.clone();
                    app.update(move |s: &mut super::State, _: &mut Tx| s.stop_screen(&id));
                }
            });
            parts.push(stop);
        }
        rows.push(
            whole_bar(nub, Space::X12, parts)
                .key("screen-recording")
                .label("Screen recording")
                .on_drag(drag)
                .claims_drag_axis(true),
        );
    }
    let failed = sign
        .failure
        .as_ref()
        .map(|reason| format!("Screen recording failed. {reason}"));
    for words in failed.into_iter().chain(sign.warning.iter().cloned()) {
        rows.push(
            col()
                .w(PANEL)
                .px(Space::X14)
                .py(Space::X9)
                .radius(Radius::NOTICE)
                .fill(shade("#1e1e1c"))
                .role("status")
                .label(words.clone())
                .child(roles::NAV.wrap(words, p.warn)),
        );
    }
    rows
}

pub(super) fn view(nub: &Nub, cx: &mut Cx<Nub>) -> El {
    let movement = nub.face.movement;
    let reduced = movement.is_reduced(cx.is_reduced_motion());
    if movement != MovementMode::System {
        cx.reduced_motion(reduced);
    }
    let p = palette();
    let mut parts = Vec::new();
    if let Some(sign) = &nub.face.screen {
        parts.extend(screen_rows(nub, p, sign));
    }
    if !nub.face.alone || nub.face.question.is_some() {
        let shown = if let Some(prompt) = nub.face.question {
            question_bar(nub, p, reduced, question(prompt))
        } else if let Some(screen_time) = nub.face.marking() {
            marking_bar(nub, p, reduced, screen_time)
        } else if nub.open() || nub.face.screen.is_some() {
            bar(nub, p)
        } else {
            resting(nub, p, reduced)
        };
        let shown = row()
            .on_drag(drag)
            .claims_drag_axis(false)
            .child(shown.on_drag(drag).claims_drag_axis(true));
        parts.push(row().h(BAR).items_center().child(shown));
    }
    parts.extend(menu(nub, p).or_else(|| panel(nub, p)));
    if nub.spot.low() {
        parts.reverse();
    }
    let whole = col().gap(Space::X8).children(parts);
    let whole = if nub.spot.left {
        whole.items_start()
    } else {
        whole.items_end()
    };
    whole
        .hover_delays(OPEN_AFTER, CLOSE_AFTER)
        .on_hover_change(|nub: &mut Nub, inside, _: &mut Tx| {
            nub.inside = inside;
            nub.menu &= inside;
        })
        .on_a11y_action(|nub: &mut Nub, key, action, _| {
            let click = key == KEY && action == a11y::Action::Click;
            let open = click && nub.face.question.is_none();
            if open {
                open_note();
            }
            open
        })
}
