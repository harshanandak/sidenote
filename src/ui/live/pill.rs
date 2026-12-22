use super::{El, Palette, RecordingStatus, State, roles};
use crate::ui::widgets::{ASK_HEIGHT, ButtonRole, button};
use rune::{Icon, el, icon, text};

const HEIGHT: f32 = crate::ui::kit::tokens::Size::LIVE_PILL;
/// Height of the recording capsule: the Ask bar's height, so the capsule
/// and the bar share one baseline and one top edge.
pub(super) const CAPSULE_HEIGHT: f32 = ASK_HEIGHT;
pub(super) const MARK_SIZE: f32 = 22.0;
const GLYPH_SIZE: f32 = 14.0;
const GLYPH_OFFSET: f32 = (MARK_SIZE - GLYPH_SIZE) / 2.0;
pub(super) const LEADING: f32 = 8.0;
const TRAILING: f32 = 10.0;
const TIMER_START: f32 = LEADING + MARK_SIZE + 6.0;
const SAMPLE_WIDTH: f32 = 77.0;

static WAVE: Icon = Icon {
    name: "recording-pill-wave",
    view: 15.0,
    body: r#"<path transform="translate(-0.796 -2.5)"
        d="M3 10 L3.42 9.89 L3.83 9.49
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
static PAUSE_BARS: Icon = Icon {
    name: "recording-pill-pause",
    view: 24.0,
    body: r#"<g fill="currentColor"><rect x="5" y="3" width="5" height="18" rx="1.6"/><rect x="14" y="3" width="5" height="18" rx="1.6"/></g>"#,
};
static PLAY_MARK: Icon = Icon {
    name: "recording-pill-play",
    view: 24.0,
    body: r#"<g fill="currentColor"><path d="M3 5.0329L3 18.9671C3 21.2763 5.53435 22.736 7.59662 21.6145L20.4086 14.6474C22.5305 13.4935 22.5305 10.5065 20.4086 9.35258L7.59661 2.38548C5.53435 1.26402 3 2.72368 3 5.0329Z"/></g>"#,
};

pub(super) fn wave_icon(p: Palette, status: RecordingStatus) -> El {
    icon(&WAVE, MARK_SIZE)
        .key(WAVE.name)
        .color(if status == RecordingStatus::Unknown {
            p.warn
        } else {
            p.ink
        })
}

pub(super) fn tip_icon(p: Palette, status: RecordingStatus) -> El {
    let wave = matches!(
        status,
        RecordingStatus::Recording | RecordingStatus::Unknown
    );
    icon(&TIP, MARK_SIZE).color(p.warn.alpha(if wave { 1.0 } else { 0.6 }))
}

pub(super) fn pause_bars(p: Palette) -> El {
    el().key(PAUSE_BARS.name)
        .size(MARK_SIZE, MARK_SIZE)
        .a11y_hidden()
        .inert()
        .child(
            icon(&PAUSE_BARS, GLYPH_SIZE)
                .color(p.ink)
                .absolute(GLYPH_OFFSET, GLYPH_OFFSET),
        )
}

fn play_mark(p: Palette, height: f32) -> El {
    el().key("recording-pill-mark")
        .size(MARK_SIZE, MARK_SIZE)
        .a11y_hidden()
        .inert()
        .child(
            icon(&PLAY_MARK, GLYPH_SIZE)
                .key(PLAY_MARK.name)
                .color(p.accent)
                .absolute(GLYPH_OFFSET, GLYPH_OFFSET),
        )
        .absolute(LEADING, (height - MARK_SIZE) / 2.0)
}

fn idle_mark(p: Palette, height: f32) -> El {
    el().key("recording-pill-mark")
        .size(MARK_SIZE, MARK_SIZE)
        .a11y_hidden()
        .inert()
        .child(
            icon(&LINE, MARK_SIZE)
                .key(LINE.name)
                .color(p.ink)
                .absolute(0.0, 0.0),
        )
        .child(tip_icon(p, RecordingStatus::Paused).absolute(0.0, 0.0))
        .absolute(LEADING, (height - MARK_SIZE) / 2.0)
}

fn mark(p: Palette, status: RecordingStatus, height: f32) -> El {
    let wave = matches!(
        status,
        RecordingStatus::Recording | RecordingStatus::Unknown
    );
    if !wave {
        return play_mark(p, height);
    }
    el().key("recording-pill-mark")
        .size(MARK_SIZE, MARK_SIZE)
        .a11y_hidden()
        .inert()
        .child(wave_icon(p, status).absolute(0.0, 0.0))
        .child(tip_icon(p, status).absolute(0.0, 0.0))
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
    child: El,
) -> El {
    button("", key, ButtonRole::Ghost, p)
        .size(HEIGHT, CAPSULE_HEIGHT)
        .radius(HEIGHT / 2.0)
        .px(0.0)
        .label(label)
        .help(help)
        .help_above()
        .child(child)
}

pub(super) fn logo(p: Palette, paused: bool, status: RecordingStatus) -> El {
    if paused {
        logo_button(
            p,
            "meeting-resume",
            "Resume",
            "Resume",
            mark(p, status, CAPSULE_HEIGHT),
        )
    } else {
        logo_button(
            p,
            "meeting-pause",
            "Pause recording",
            "Pause",
            mark(p, status, CAPSULE_HEIGHT),
        )
    }
}

/// The pre-recording capsule: the same mark, flat and without a timer.
pub(super) fn start_logo(p: Palette) -> El {
    logo_button(
        p,
        "meeting-start",
        "Start recording",
        "Start recording",
        idle_mark(p, CAPSULE_HEIGHT),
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
#[derive(Clone, PartialEq, Eq)]
pub(super) enum TimeTap {
    /// Opens the live meeting.
    OpenLive,
    /// Resumes the paused meeting.
    Resume(String),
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
    let resume_tap = matches!(tap, TimeTap::Resume(_));
    let style = roles::CONTROL.bold().style().lh(16.0).tracking(0.0);
    let (text_width, _) = rune::text::measure(&elapsed, &[], style, None);
    let natural_width = TIMER_START + text_width + TRAILING;
    let (width, style) = if elapsed.len() <= 5 {
        let tracking = (SAMPLE_WIDTH - natural_width).min(0.0) / elapsed.chars().count() as f32;
        (SAMPLE_WIDTH, style.tracking(tracking))
    } else {
        (natural_width, style)
    };
    let time_label = if open_live {
        "Open the live meeting"
    } else if resume_tap {
        "Resume"
    } else {
        ""
    };
    let time = text(elapsed)
        .key("recording-pill-time")
        .font(style)
        .color(match status {
            RecordingStatus::Recording => p.ink,
            RecordingStatus::Unknown => p.warn,
            _ => p.soft,
        })
        .label(time_label)
        .help(time_label)
        .preserve_focus_on_press(true);
    let time = match tap {
        TimeTap::OpenLive => time.on_press(|s: &mut State| s.open_live()),
        TimeTap::Resume(id) => time.on_press(move |s: &mut State| {
            if let Some(live) = s.live.as_mut() {
                live.generate_refused = None;
            }
            s.meeting_resume_for(Some(id.as_str()));
        }),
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
    use super::{
        CAPSULE_HEIGHT, LINE, PAUSE_BARS, PLAY_MARK, SAMPLE_WIDTH, TimeTap, WAVE, logo, view,
    };
    use crate::ui::{State, live::RecordingStatus, theme};
    use rune::{Cx, Env, Runtime, text::TextSystem};

    #[test]
    fn paused_line_is_straight_from_x3_to_the_tip() {
        assert!(LINE.body.contains(r#"d="M3 10 L12.153 10""#));
        assert_eq!(LINE.body.matches(" d=\"").count(), 1);
    }

    #[test]
    fn wave_has_no_hooked_left_end() {
        assert!(WAVE.body.contains(r#"d="M3 10 "#));
        assert!(!WAVE.body.contains("M2.438"));
        assert!(!WAVE.body.contains("10.883"));
    }

    #[test]
    fn pause_and_play_icons_are_filled_shapes() {
        assert!(PAUSE_BARS.body.contains(r#"fill="currentColor""#));
        assert_eq!(PAUSE_BARS.body.matches("<rect ").count(), 2);
        assert!(PLAY_MARK.body.contains(r#"fill="currentColor""#));
        assert_eq!(PLAY_MARK.body.matches("<path ").count(), 1);
    }

    #[test]
    fn capsule_keeps_one_size_across_states_and_resume_label() {
        fn recording_view(_: &State, _: &mut Cx<State>) -> super::El {
            let p = theme::palette(false);
            view(
                p,
                RecordingStatus::Recording,
                "12:40".into(),
                logo(p, false, RecordingStatus::Recording),
                TimeTap::KeepFocus,
            )
        }
        fn paused_view(_: &State, _: &mut Cx<State>) -> super::El {
            let p = theme::palette(false);
            view(
                p,
                RecordingStatus::Paused,
                "12:40".into(),
                logo(p, true, RecordingStatus::Paused),
                TimeTap::KeepFocus,
            )
        }
        let mut sizes = Vec::new();
        for (paused, view_fn) in [
            (
                false,
                recording_view as fn(&State, &mut Cx<State>) -> super::El,
            ),
            (true, paused_view as fn(&State, &mut Cx<State>) -> super::El),
        ] {
            let mut rt = Runtime::with_text(
                State::new(),
                view_fn,
                (200.0, 80.0),
                Env::default(),
                TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
            );
            rt.frame(0.0);
            let rect = rt.presented("recording-logo-pill").unwrap().0;
            sizes.push((rect[2], rect[3]));
            if paused {
                let btn = rt
                    .elements()
                    .into_iter()
                    .find(|e| e.key.as_deref() == Some("meeting-resume"))
                    .unwrap();
                assert_eq!(btn.label.as_deref(), Some("Resume"));
                assert_eq!(btn.help.as_deref(), Some("Resume"));
            }
        }
        assert_eq!(sizes[0], (SAMPLE_WIDTH, CAPSULE_HEIGHT));
        assert_eq!(sizes[1], sizes[0]);
    }
}
