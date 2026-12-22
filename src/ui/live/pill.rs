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

pub(super) const WAVE_FRAME_COUNT: usize = 12;

static WAVE_FRAMES: [Icon; WAVE_FRAME_COUNT] = [
    Icon {
        name: "recording-pill-wave",
        view: 15.0,
        body: r#"<path transform="translate(-0.796 -2.5)" d="M3.00 10.00 L3.42 9.89 L3.83 9.49 L4.25 8.99 L4.66 8.72 L5.08 8.88 L5.50 9.44 L5.91 10.13 L6.33 10.79 L6.74 11.39 L7.16 11.84 L7.58 12.05 L7.99 11.90 L8.41 11.28 L8.82 10.20 L9.24 8.91 L9.66 7.89 L10.07 7.65 L10.49 8.21 L10.91 9.15 L11.32 9.87 L11.74 10.06 L12.15 10.00" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>"#,
    },
    Icon {
        name: "recording-pill-wave-1",
        view: 15.0,
        body: r#"<path transform="translate(-0.796 -2.5)" d="M3.00 10.00 L3.42 10.15 L3.83 10.02 L4.25 9.11 L4.66 7.89 L5.08 7.06 L5.50 7.04 L5.91 7.82 L6.33 8.96 L6.74 10.18 L7.16 11.21 L7.58 11.97 L7.99 12.47 L8.41 12.72 L8.82 12.64 L9.24 12.08 L9.66 10.87 L10.07 9.21 L10.49 8.23 L10.91 8.38 L11.32 9.12 L11.74 9.78 L12.15 10.00" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>"#,
    },
    Icon {
        name: "recording-pill-wave-2",
        view: 15.0,
        body: r#"<path transform="translate(-0.796 -2.5)" d="M3.00 10.00 L3.42 10.26 L3.83 10.90 L4.25 11.39 L4.66 10.80 L5.08 8.89 L5.50 7.14 L5.91 6.49 L6.33 6.54 L6.74 7.19 L7.16 8.45 L7.58 10.01 L7.99 11.32 L8.41 12.15 L8.82 12.58 L9.24 12.74 L9.66 12.63 L10.07 11.98 L10.49 10.88 L10.91 9.86 L11.32 9.51 L11.74 9.78 L12.15 10.00" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>"#,
    },
    Icon {
        name: "recording-pill-wave-3",
        view: 15.0,
        body: r#"<path transform="translate(-0.796 -2.5)" d="M3.00 10.00 L3.42 10.07 L3.83 10.66 L4.25 11.74 L4.66 12.79 L5.08 13.20 L5.50 12.19 L5.91 9.74 L6.33 7.43 L6.74 6.31 L7.16 6.07 L7.58 6.46 L7.99 7.61 L8.41 9.49 L8.82 11.32 L9.24 12.46 L9.66 12.94 L10.07 12.74 L10.49 12.01 L10.91 11.11 L11.32 10.35 L11.74 10.01 L12.15 10.00" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>"#,
    },
    Icon {
        name: "recording-pill-wave-4",
        view: 15.0,
        body: r#"<path transform="translate(-0.796 -2.5)" d="M3.00 10.00 L3.42 9.84 L3.83 9.72 L4.25 10.25 L4.66 11.63 L5.08 13.16 L5.50 13.99 L5.91 13.93 L6.33 13.10 L6.74 10.98 L7.16 8.11 L7.58 6.35 L7.99 5.77 L8.41 5.85 L8.82 6.65 L9.24 8.52 L9.66 10.99 L10.07 12.44 L10.49 12.44 L10.91 11.68 L11.32 10.79 L11.74 10.18 L12.15 10.00" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>"#,
    },
    Icon {
        name: "recording-pill-wave-5",
        view: 15.0,
        body: r#"<path transform="translate(-0.796 -2.5)" d="M3.00 10.00 L3.42 9.75 L3.83 9.22 L4.25 8.87 L4.66 9.14 L5.08 10.27 L5.50 11.89 L5.91 13.14 L6.33 13.83 L6.74 13.98 L7.16 13.54 L7.58 12.05 L7.99 9.26 L8.41 6.82 L8.82 5.79 L9.24 5.60 L9.66 6.01 L10.07 7.65 L10.49 10.07 L10.91 11.20 L11.32 10.89 L11.74 10.27 L12.15 10.00" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>"#,
    },
    Icon {
        name: "recording-pill-wave-6",
        view: 15.0,
        body: r#"<path transform="translate(-0.796 -2.5)" d="M3.00 10.00 L3.42 9.80 L3.83 9.10 L4.25 8.21 L4.66 7.63 L5.08 7.80 L5.50 8.84 L5.91 10.26 L6.33 11.60 L6.74 12.68 L7.16 13.38 L7.58 13.66 L7.99 13.46 L8.41 12.51 L8.82 10.41 L9.24 7.83 L9.66 6.27 L10.07 6.13 L10.49 7.01 L10.91 8.42 L11.32 9.73 L11.74 10.12 L12.15 10.00" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>"#,
    },
    Icon {
        name: "recording-pill-wave-7",
        view: 15.0,
        body: r#"<path transform="translate(-0.796 -2.5)" d="M3.00 10.00 L3.42 10.17 L3.83 10.03 L4.25 8.98 L4.66 7.64 L5.08 6.74 L5.50 6.69 L5.91 7.51 L6.33 8.80 L6.74 10.21 L7.16 11.39 L7.58 12.25 L7.99 12.80 L8.41 13.06 L8.82 12.98 L9.24 12.38 L9.66 11.01 L10.07 9.08 L10.49 8.00 L10.91 8.21 L11.32 9.03 L11.74 9.76 L12.15 10.00" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>"#,
    },
    Icon {
        name: "recording-pill-wave-8",
        view: 15.0,
        body: r#"<path transform="translate(-0.796 -2.5)" d="M3.00 10.00 L3.42 10.23 L3.83 10.82 L4.25 11.23 L4.66 10.69 L5.08 9.04 L5.50 7.47 L5.91 6.84 L6.33 6.89 L6.74 7.52 L7.16 8.66 L7.58 10.01 L7.99 11.14 L8.41 11.88 L8.82 12.28 L9.24 12.42 L9.66 12.32 L10.07 11.73 L10.49 10.76 L10.91 9.88 L11.32 9.58 L11.74 9.80 L12.15 10.00" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>"#,
    },
    Icon {
        name: "recording-pill-wave-9",
        view: 15.0,
        body: r#"<path transform="translate(-0.796 -2.5)" d="M3.00 10.00 L3.42 10.03 L3.83 10.36 L4.25 11.03 L4.66 11.70 L5.08 11.87 L5.50 11.17 L5.91 9.87 L6.33 8.60 L6.74 7.81 L7.16 7.60 L7.58 7.93 L7.99 8.71 L8.41 9.74 L8.82 10.69 L9.24 11.33 L9.66 11.64 L10.07 11.53 L10.49 11.11 L10.91 10.59 L11.32 10.18 L11.74 10.00 L12.15 10.00" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>"#,
    },
    Icon {
        name: "recording-pill-wave-10",
        view: 15.0,
        body: r#"<path transform="translate(-0.796 -2.5)" d="M3.00 10.00 L3.42 9.92 L3.83 9.87 L4.25 10.11 L4.66 10.78 L5.08 11.64 L5.50 12.21 L5.91 12.16 L6.33 11.56 L6.74 10.45 L7.16 9.11 L7.58 8.06 L7.99 7.57 L8.41 7.65 L8.82 8.27 L9.24 9.32 L9.66 10.45 L10.07 11.19 L10.49 11.26 L10.91 10.88 L11.32 10.40 L11.74 10.09 L12.15 10.00" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>"#,
    },
    Icon {
        name: "recording-pill-wave-11",
        view: 15.0,
        body: r#"<path transform="translate(-0.796 -2.5)" d="M3.00 10.00 L3.42 9.87 L3.83 9.63 L4.25 9.48 L4.66 9.62 L5.08 10.12 L5.50 10.84 L5.91 11.51 L6.33 11.97 L6.74 12.10 L7.16 11.76 L7.58 10.92 L7.99 9.68 L8.41 8.47 L8.82 7.70 L9.24 7.51 L9.66 7.89 L10.07 8.92 L10.49 10.03 L10.91 10.55 L11.32 10.45 L11.74 10.14 L12.15 10.00" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>"#,
    },
];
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
    wave_frame(0, p, status)
}

pub(super) fn wave_frame(frame: usize, p: Palette, status: RecordingStatus) -> El {
    let icon_def = &WAVE_FRAMES[frame];
    icon(icon_def, MARK_SIZE)
        .key(icon_def.name)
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
        CAPSULE_HEIGHT, LINE, PAUSE_BARS, PLAY_MARK, SAMPLE_WIDTH, TimeTap, WAVE_FRAMES, logo, view,
    };
    use crate::ui::{State, live::RecordingStatus, theme};
    use rune::{Cx, Env, Runtime, text::TextSystem};

    #[test]
    fn paused_line_is_straight_from_x3_to_the_tip() {
        assert!(LINE.body.contains(r#"d="M3 10 L12.153 10""#));
        assert_eq!(LINE.body.matches(" d=\"").count(), 1);
    }

    #[test]
    fn wave_has_no_hooked_left_end_and_joins_tip_on_every_frame() {
        for frame in &WAVE_FRAMES {
            assert!(
                frame.body.contains(r#"d="M3.00 10.00 "#),
                "{} left end",
                frame.name
            );
            assert!(
                frame.body.contains(r#" L12.15 10.00""#),
                "{} tip join",
                frame.name
            );
            assert!(!frame.body.contains("M2.438"), "{}", frame.name);
            assert!(!frame.body.contains("10.883"), "{}", frame.name);
        }
        assert_ne!(WAVE_FRAMES[0].body, WAVE_FRAMES[5].body);
        assert_ne!(WAVE_FRAMES[0].body, WAVE_FRAMES[WAVE_FRAMES.len() - 1].body);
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
