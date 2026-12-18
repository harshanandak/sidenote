use super::{El, Palette, RecordingStatus, State, roles};
use crate::ui::widgets::{ASK_HEIGHT, ButtonRole, button};
use rune::{Icon, el, icon, text};

const HEIGHT: f32 = crate::ui::kit::tokens::Size::LIVE_PILL;
/// Height of the recording capsule: the Ask bar's height, so the capsule
/// and the bar share one baseline and one top edge.
pub(super) const CAPSULE_HEIGHT: f32 = ASK_HEIGHT;
const MARK_SIZE: f32 = 22.0;
const LEADING: f32 = 8.0;
const TRAILING: f32 = 10.0;
const TIMER_START: f32 = LEADING + MARK_SIZE + 6.0;
const SAMPLE_WIDTH: f32 = 77.0;

static WAVE: Icon = Icon {
    name: "recording-pill-wave",
    view: 15.0,
    body: r#"<path transform="translate(-0.796 -2.5)"
        d="M2.438 10.883 C2.749 10.883 3 10.632 3 10.321 L3 10 L3.42 9.89 L3.83 9.49
        L4.25 8.99 L4.66 8.72 L5.08 8.88 L5.50 9.44 L5.91 10.13 L6.33 10.79 L6.74 11.39
        L7.16 11.84 L7.58 12.05 L7.99 11.90 L8.41 11.28 L8.82 10.20 L9.24 8.91 L9.66 7.89
        L10.07 7.65 L10.49 8.21 L10.91 9.15 L11.32 9.87 L11.74 10.06 L12.153 10"
        fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
static LINE: Icon = Icon {
    name: "recording-pill-line",
    view: 15.0,
    body: r#"<path transform="translate(-0.796 -2.5)"
        d="M3 10 L12.153 10"
        fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
static TIP: Icon = Icon {
    name: "recording-pill-tip",
    view: 15.0,
    body: r#"<path transform="translate(-0.796 -2.5)" d="M12.153 10 H14.153"
        fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#,
};

fn mark(p: Palette, status: RecordingStatus, height: f32) -> El {
    let wave = matches!(
        status,
        RecordingStatus::Recording | RecordingStatus::Unknown
    );
    el().key("recording-pill-mark")
        .size(MARK_SIZE, MARK_SIZE)
        .a11y_hidden()
        .inert()
        .child(
            icon(if wave { &WAVE } else { &LINE }, MARK_SIZE)
                .key(if wave { WAVE.name } else { LINE.name })
                .color(if status == RecordingStatus::Unknown {
                    p.warn
                } else {
                    p.ink
                })
                .absolute(0.0, 0.0),
        )
        .child(
            icon(&TIP, MARK_SIZE)
                .color(p.warn.alpha(if wave { 1.0 } else { 0.6 }))
                .absolute(0.0, 0.0),
        )
        .absolute(LEADING, (height - MARK_SIZE) / 2.0)
}

pub(super) fn held_logo(p: Palette, status: RecordingStatus) -> El {
    el().size(HEIGHT, HEIGHT).child(mark(p, status, HEIGHT))
}

fn logo_button(
    p: Palette,
    key: &'static str,
    label: &'static str,
    help: &'static str,
    status: RecordingStatus,
) -> El {
    button("", key, ButtonRole::Ghost, p)
        .size(HEIGHT, CAPSULE_HEIGHT)
        .radius(HEIGHT / 2.0)
        .px(0.0)
        .label(label)
        .help(help)
        .help_above()
        .child(mark(p, status, CAPSULE_HEIGHT))
}

pub(super) fn logo(p: Palette, paused: bool, status: RecordingStatus) -> El {
    if paused {
        logo_button(p, "meeting-resume", "Resume recording", "Resume", status)
    } else {
        logo_button(p, "meeting-pause", "Pause recording", "Pause", status)
    }
}

/// The pre-recording capsule: the same mark, flat and without a timer.
pub(super) fn start_logo(p: Palette) -> El {
    logo_button(
        p,
        "meeting-start",
        "Start recording",
        "Start recording",
        RecordingStatus::Paused,
    )
}

/// A capsule containing only its logo control.
pub(super) fn logo_only(logo: El, p: Palette) -> El {
    crate::ui::kit::live_pill::live_capsule([logo], p)
        .key("recording-logo-pill")
        .box_shadow(crate::ui::kit::tokens::Elevation::edge_fade(p.bg))
        .transition(rune::Transition::none())
}

/// What a press on the capsule's clock does.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TimeTap {
    /// Opens the live meeting.
    OpenLive,
    /// Swallows the press so the focused Ask draft keeps focus.
    KeepFocus,
    /// Leaves the press to an enclosing pressable.
    PassThrough,
}

pub(super) fn view(
    p: Palette,
    status: RecordingStatus,
    elapsed: String,
    logo: El,
    tap: TimeTap,
) -> El {
    let open_live = tap == TimeTap::OpenLive;
    let style = roles::CONTROL.bold().style().lh(16.0).tracking(0.0);
    let (text_width, _) = rune::text::measure(&elapsed, &[], style, None);
    let natural_width = TIMER_START + text_width + TRAILING;
    let (width, style) = if elapsed.len() <= 5 {
        let tracking = (SAMPLE_WIDTH - natural_width).min(0.0) / elapsed.chars().count() as f32;
        (SAMPLE_WIDTH, style.tracking(tracking))
    } else {
        (natural_width, style)
    };
    let time = text(elapsed)
        .key("recording-pill-time")
        .font(style)
        .color(match status {
            RecordingStatus::Recording => p.ink,
            RecordingStatus::Unknown => p.warn,
            _ => p.soft,
        })
        .label(if open_live {
            "Open the live meeting"
        } else {
            ""
        })
        .help(if open_live {
            "Open the live meeting"
        } else {
            ""
        })
        .preserve_focus_on_press(true);
    let time = match tap {
        TimeTap::OpenLive => time.on_press(|s: &mut State| s.open_live()),
        TimeTap::KeepFocus => time.on_press(|_: &mut State| {}),
        TimeTap::PassThrough => time,
    };
    crate::ui::kit::live_pill::live_capsule([logo, time], p)
        .key("recording-logo-pill")
        .w(width)
        .gap(TIMER_START - HEIGHT)
        .box_shadow(crate::ui::kit::tokens::Elevation::edge_fade(p.bg))
        .transition(rune::Transition::none())
}

#[cfg(test)]
mod tests {
    use super::LINE;

    #[test]
    fn paused_line_is_straight_from_x3_to_the_tip() {
        assert!(LINE.body.contains(r#"d="M3 10 L12.153 10""#));
        assert_eq!(LINE.body.matches(" d=\"").count(), 1);
    }
}
