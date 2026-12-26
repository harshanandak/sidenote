//! Text roles: the few sizes, weights and greys the app reads in. See docs/design/typography.md.
//! Page titles are capped in `theme::display`.
//! Pages use these instead of raw sizes, so every page keeps the same hierarchy.
use super::theme::{BODY, BODY_LH, Palette};
use rune::{Color, El, Family, TextStyle, row, text};
use sidenote::core::{AppFont, DEFAULT_LINE_HEIGHT_TENTHS, DEFAULT_TEXT_SIZE_TENTHS};
use std::cell::Cell;

thread_local! {
    static ACTIVE_APP_FONT: Cell<AppFont> = const { Cell::new(AppFont::Figtree) };
    static ACTIVE_TEXT_SIZE_TENTHS: Cell<u16> = const { Cell::new(DEFAULT_TEXT_SIZE_TENTHS) };
    static ACTIVE_LINE_HEIGHT_TENTHS: Cell<u16> = const { Cell::new(DEFAULT_LINE_HEIGHT_TENTHS) };
}

/// Updates the active text font, size and line-height preferences used by [`Role::style`].
pub(in crate::ui) fn set_text_prefs(font: AppFont, text_size_tenths: u16, line_height_tenths: u16) {
    ACTIVE_APP_FONT.set(font);
    ACTIVE_TEXT_SIZE_TENTHS.set(text_size_tenths);
    ACTIVE_LINE_HEIGHT_TENTHS.set(line_height_tenths);
}

/// Returns the active text font, size and line-height preferences.
pub(in crate::ui) fn text_prefs() -> (AppFont, u16, u16) {
    (
        ACTIVE_APP_FONT.get(),
        ACTIVE_TEXT_SIZE_TENTHS.get(),
        ACTIVE_LINE_HEIGHT_TENTHS.get(),
    )
}

/// Applies explicit text preferences to a role style without changing global state.
pub(in crate::ui) fn apply_text_prefs_to_style(
    style: TextStyle,
    font: AppFont,
    text_size_tenths: u16,
    line_height_tenths: u16,
) -> TextStyle {
    let mut out = style;
    if text_size_tenths != DEFAULT_TEXT_SIZE_TENTHS
        || line_height_tenths != DEFAULT_LINE_HEIGHT_TENTHS
    {
        let size_scale = text_size_tenths as f32 / DEFAULT_TEXT_SIZE_TENTHS as f32;
        let lh_scale = size_scale * (line_height_tenths as f32 / DEFAULT_LINE_HEIGHT_TENTHS as f32);
        let base_line_height = if out.line_height > 0.0 {
            out.line_height
        } else {
            out.size * 1.25
        };
        out.size *= size_scale;
        out.line_height = (base_line_height * lh_scale).round();
    }
    if font == AppFont::Inter {
        out = out.family(Family::Named("Inter Variable"));
    }
    out
}

/// The chosen font, size and line height on a style that no role covers.
pub(in crate::ui) fn text_style(style: TextStyle) -> TextStyle {
    let (font, size_tenths, lh_tenths) = text_prefs();
    apply_text_prefs_to_style(style, font, size_tenths, lh_tenths)
}

/// The chosen font and size on a label whose control has a fixed height.
pub(in crate::ui) fn control_style(style: TextStyle) -> TextStyle {
    text_style(style).lh(style.line_height)
}

/// A size, weight, line height and letter spacing. The colour comes from the caller's palette.
#[derive(Clone, Copy)]
pub struct Role {
    pub size: f32,
    pub weight: f32,
    pub lh: f32,
    pub tracking: f32,
    pub features: &'static str,
}

impl Role {
    const fn new(size: f32, weight: f32, lh: f32) -> Self {
        Self {
            size,
            weight,
            lh,
            tracking: 0.0,
            features: "",
        }
    }

    const fn tabular(self, tracking: f32) -> Self {
        Self {
            tracking,
            features: "'tnum' 1",
            ..self
        }
    }

    /// The same size at 600, for a name inside a dense row or a lead word.
    pub const fn bold(self) -> Role {
        Role {
            weight: 600.0,
            ..self
        }
    }

    /// The same size at 500, for controls and warnings that need a little weight.
    pub const fn medium(self) -> Role {
        Role {
            weight: 500.0,
            ..self
        }
    }

    /// The same size at 400.
    pub const fn regular(self) -> Role {
        Role {
            weight: 400.0,
            ..self
        }
    }

    pub(in crate::ui) fn base_style(self) -> TextStyle {
        TextStyle::new(self.size, self.weight)
            .lh(self.lh)
            .tracking(self.tracking)
            .features(self.features)
    }

    pub fn style(self) -> TextStyle {
        text_style(self.base_style())
    }

    /// Wrapping text in this role.
    pub fn wrap(self, s: impl Into<String>, ink: Color) -> El {
        let s: String = s.into();
        text(s).font(self.style()).color(ink).wrap()
    }

    /// A control caption containing a disclosure, back arrow or status mark.
    pub fn icon_label(self, s: impl Into<String>, ink: Color) -> El {
        super::icons::styled(s, self.style(), ink)
    }

    /// Keep both ends of names whose variants share a prefix.
    pub fn choice_name(self, name: &str, ink: Color) -> El {
        self.line(name, ink)
            .truncate_middle()
            .help_when_truncated(name)
    }

    /// One line that ends in an ellipsis when it does not fit.
    pub fn line(self, s: impl Into<String>, ink: Color) -> El {
        let s: String = s.into();
        text(s).font(self.style()).color(ink).truncate().min_w(0.0)
    }
}

/// Page sections: Decisions, To do, Needs attention, a settings group.
pub const SECTION: Role = TITLE;
/// Date headings and summaries in narrow reading views.
pub const COMPACT_SECTION: Role = Role::new(13.0, 600.0, 20.0);
pub const COMPACT_READ: Role = Role::new(13.0, 400.0, 21.0);
/// Item titles: a meeting in a list, a topic, a model card, a panel's subject.
pub const TITLE: Role = Role::new(13.5, 500.0, 20.0);
/// Reading text: summary points, to-dos, answers and live notes.
pub const READ: Role = Role::new(BODY, 400.0, BODY_LH);
/// Dense rows and descriptions: tasks, findings, transcript lines, form text.
pub const SMALL: Role = Role::new(12.0, 400.0, 18.0);
/// The name in a dense row: a setting, a finding, a memory claim, a sidebar place.
pub const NAME: Role = Role::new(12.5, 600.0, 19.0);
/// The wordmark beside the sidebar logo.
pub const WORDMARK: Role = Role::new(14.0, 600.0, 20.0);
/// Places in the sidebar and Settings list, and menu labels.
pub const NAV: Role = Role::new(12.5, 400.0, 18.0);
/// Tabs, buttons, links and menu items.
pub const CONTROL: Role = Role::new(12.0, 400.0, 17.0).tabular(0.05);
/// Dates, durations and other facts shown alongside a control.
pub const FACT: Role = META;
/// Fine print, sources and help text.
pub const META: Role = Role::new(11.5, 400.0, 16.0).tabular(0.1);
/// Recording positions.
pub const TIME: Role = META;
/// Counts accompanying a label.
pub const COUNT: Role = FACT;
pub const METRIC: Role = Role::new(24.0, 600.0, 30.0);
/// Group labels inside a section (Today, This week, Medium) and field labels.
pub const GROUP: Role = Role {
    tracking: 0.05,
    ..Role::new(12.5, 600.0, 18.0)
};
/// Panel captions in capitals, and the number in a count pill.
pub const CAPTION: Role = COMPACT_SECTION;

/// Space above a section heading. Sections are grouped by space first, lines second.
pub const SECTION_TOP: f32 = 28.0;
/// Space between a section heading and its first item.
pub const SECTION_GAP: f32 = 12.0;
/// Space above a group label inside a section.
pub const GROUP_TOP: f32 = 20.0;
/// Space between a title and its meta line.
pub const META_GAP: f32 = 2.0;

/// The " · " that joins facts on one meta line.
pub const DOT: &str = "  \u{b7}  ";

/// Meta text in the scanning grey.
pub fn meta(s: impl Into<String>, p: Palette) -> El {
    META.wrap(s, p.faint)
}

/// Several facts on one quiet line, joined by " · ". Empty parts are left out. Each fact keeps
/// its words together, so a narrow window breaks the line only between facts.
pub fn meta_line<S: AsRef<str>>(parts: &[S], p: Palette) -> El {
    let joined = parts
        .iter()
        .map(AsRef::as_ref)
        .filter(|s| !s.is_empty())
        .map(|s| s.replace(' ', "\u{a0}"))
        .collect::<Vec<_>>()
        .join(DOT);
    META.wrap(joined, p.faint)
}

/// A section heading: the role, the shared spacing and an optional count pill.
pub fn section(s: impl Into<String>, count_: Option<usize>, p: Palette) -> El {
    let mut r = row()
        .items_center()
        .gap(8.0)
        .mt(SECTION_TOP)
        .mb(SECTION_GAP)
        .child(SECTION.wrap(s, p.ink));
    if let Some(n) = count_ {
        r = r.child(count(n, p));
    }
    r
}

/// A number after a heading or tab, in a small pill.
pub fn count(n: usize, p: Palette) -> El {
    text(n.to_string())
        .font(COUNT.style())
        .color(p.faint)
        .px(7.0)
        .radius(999.0)
        .fill(p.chip)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_text_title_and_icon_choices_are_thread_local() {
        set_text_prefs(AppFont::Inter, 155, 18);
        crate::ui::theme::set_title_font(sidenote::core::TitleFont::Figtree);
        crate::ui::icons::set_icon_lines(sidenote::core::IconLines::Bold);

        let (text, title, icon) = std::thread::spawn(|| {
            let style = READ.style();
            assert_eq!((style.size, style.line_height), (13.5, 22.0));
            (
                text_prefs(),
                crate::ui::theme::active_title_font(),
                crate::ui::icons::active_icon_weight(),
            )
        })
        .join()
        .unwrap();

        assert_eq!(
            text,
            (
                AppFont::Figtree,
                DEFAULT_TEXT_SIZE_TENTHS,
                DEFAULT_LINE_HEIGHT_TENTHS
            )
        );
        assert_eq!(title, sidenote::core::TitleFont::Fraunces);
        assert_eq!(icon, crate::ui::icons::IconWeight::Regular);
        assert_eq!(text_prefs(), (AppFont::Inter, 155, 18));
        assert_eq!(
            crate::ui::theme::active_title_font(),
            sidenote::core::TitleFont::Figtree
        );
        assert_eq!(
            crate::ui::icons::active_icon_weight(),
            crate::ui::icons::IconWeight::Bold
        );
    }

    #[test]
    fn applying_text_prefs_preserves_the_whole_style() {
        let style = TextStyle::new(10.0, 500.0)
            .family(Family::Named("Fraunces"))
            .lh(20.0)
            .tracking(0.2)
            .features("'tnum' 1")
            .variations("'opsz' 12")
            .optical_size(12.0)
            .italic();

        let changed =
            apply_text_prefs_to_style(style, AppFont::Figtree, DEFAULT_TEXT_SIZE_TENTHS, 20);

        assert_eq!((changed.size, changed.line_height), (10.0, 25.0));
        assert_eq!(changed.family, Family::Named("Fraunces"));
        assert_eq!(changed.weight, 500.0);
        assert_eq!(changed.tracking, 0.2);
        assert_eq!(changed.features, "'tnum' 1");
        assert_eq!(changed.variations, "'opsz' 12");
        assert_eq!(changed.optical_size, rune::OpticalSize::Fixed(12.0));
        assert!(changed.italic);
    }

    #[test]
    fn roles_match_the_approved_type_scale() {
        for (name, role, expected) in [
            ("r-nav", NAV, (12.5, 18.0, 400.0, 0.0, "")),
            ("r-control", CONTROL, (12.0, 17.0, 400.0, 0.05, "'tnum' 1")),
            ("r-meta", META, (11.5, 16.0, 400.0, 0.1, "'tnum' 1")),
            ("r-small", SMALL, (12.0, 18.0, 400.0, 0.0, "")),
            ("r-name", NAME, (12.5, 19.0, 600.0, 0.0, "")),
            ("r-word", WORDMARK, (14.0, 20.0, 600.0, 0.0, "")),
            ("r-group", GROUP, (12.5, 18.0, 600.0, 0.05, "")),
            ("r-title", TITLE, (13.5, 20.0, 500.0, 0.0, "")),
            ("reading text", READ, (13.5, 22.0, 400.0, 0.0, "")),
            ("section title", SECTION, (13.5, 20.0, 500.0, 0.0, "")),
            (
                "r-group13 section",
                COMPACT_SECTION,
                (13.0, 20.0, 600.0, 0.0, ""),
            ),
            ("r-group13 caption", CAPTION, (13.0, 20.0, 600.0, 0.0, "")),
            ("tabular count", COUNT, (11.5, 16.0, 400.0, 0.1, "'tnum' 1")),
        ] {
            let style = role.style();
            assert_eq!(
                (
                    style.size,
                    style.line_height,
                    style.weight,
                    style.tracking,
                    style.features,
                ),
                expected,
                "{name}"
            );
        }
    }
}
