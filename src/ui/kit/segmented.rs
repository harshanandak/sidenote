//! The locked segmented-control primitive: the `.seg` track and segment, plus the
//! compact `.k-seg` pair from the same benchmark sheet.
use super::motion;
use super::tokens::{Elevation, Radius, Size, Space};
use crate::ui::roles;
use crate::ui::theme::Palette;
use rune::{Cursor, El, IntoTextStr, TextStyle, row, text};
use sidenote::core::DEFAULT_LINE_HEIGHT_TENTHS;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SegmentedVariant {
    Regular,
    Compact,
}

struct SegmentLook {
    height: f32,
    track_radius: f32,
    item_radius: f32,
    track_gap: f32,
    item_px: f32,
    item_height: f32,
    font_size: f32,
    font_lh: f32,
    selected_fill: fn(Palette) -> rune::Color,
}

const fn look(variant: SegmentedVariant) -> SegmentLook {
    match variant {
        SegmentedVariant::Regular => SegmentLook {
            height: Size::CONTROL,
            track_radius: Radius::SEGMENTED,
            item_radius: Radius::SEGMENT_ITEM,
            track_gap: Space::X2,
            item_px: Space::X12,
            item_height: Size::CONTROL - 2.0 * Space::X2,
            font_size: 12.0,
            font_lh: 24.0,
            selected_fill: |p| p.segment_on,
        },
        SegmentedVariant::Compact => SegmentLook {
            height: Size::SEGMENT_COMPACT,
            track_radius: Radius::SEGMENT_COMPACT,
            item_radius: Radius::SEGMENT_COMPACT_ITEM,
            track_gap: Space::X1,
            item_px: Space::X10,
            item_height: Size::SEGMENT_COMPACT - 2.0 * Space::X2,
            font_size: 11.5,
            font_lh: 22.0,
            selected_fill: |p| if p.is_dark() { p.segment_on } else { p.bg },
        },
    }
}

/// The track. Callers compose `segment` items inside it and chain radiogroup wiring.
pub fn segmented_track(
    segments: impl IntoIterator<Item = El>,
    variant: SegmentedVariant,
    p: Palette,
) -> El {
    let look = look(variant);
    row()
        .role("radiogroup")
        .focus_group()
        .h(look.height)
        .padding(Space::X2)
        .gap(look.track_gap)
        .radius(look.track_radius)
        .fill(p.chip)
        .children(segments)
}

/// One segment of `group`, whose selected fill slides between its segments. The caller
/// supplies the label element (so keys and roles stay with the screen) and any trailing
/// mark, then chains press and focus wiring.
pub fn segment(
    group: &str,
    label: El,
    trailing: Option<El>,
    selected: bool,
    variant: SegmentedVariant,
    p: Palette,
) -> El {
    let look = look(variant);
    let mut segment = row()
        .h(look.item_height)
        .px(look.item_px)
        .gap(Space::X6)
        .items_center()
        .radius(look.item_radius)
        .role("radio")
        .focusable(true)
        .cursor(Cursor::Pointer)
        .child(label);
    if let Some(trailing) = trailing {
        segment = segment.child(trailing);
    }
    if selected {
        let fill = (look.selected_fill)(p);
        segment = motion::selected_with(segment, group, look.item_radius, fill, |pill| {
            pill.box_shadow(Elevation::drop(p.shadow))
        });
    }
    segment
}

/// A plain segment label at the variant's size. Selected labels are semibold ink;
/// the rest are regular soft.
pub fn segment_label(
    label: impl IntoTextStr,
    selected: bool,
    variant: SegmentedVariant,
    p: Palette,
) -> El {
    let look = look(variant);
    let weight = if selected { 600.0 } else { 400.0 };
    let ink = if selected { p.ink } else { p.soft };
    let (font, size_tenths, _) = roles::text_prefs();
    let style = roles::apply_text_prefs_to_style(
        TextStyle::new(look.font_size, weight),
        font,
        size_tenths,
        DEFAULT_LINE_HEIGHT_TENTHS,
    );
    text(label).font(style.lh(look.font_lh)).color(ink)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme;
    use rune::{Cx, Env, Runtime, col, text::TextSystem};

    fn text_system() -> TextSystem {
        TextSystem::new(theme::fonts(), (theme::SANS, "Inter"))
    }

    fn track(variant: SegmentedVariant, p: Palette) -> El {
        segmented_track(
            [
                segment(
                    "demo",
                    segment_label("Notes", true, variant, p),
                    None,
                    true,
                    variant,
                    p,
                )
                .key("segment-on"),
                segment(
                    "demo",
                    segment_label("Steps", false, variant, p),
                    None,
                    false,
                    variant,
                    p,
                )
                .key("segment-off"),
            ],
            variant,
            p,
        )
        .key("track")
    }

    fn regular(p: &Palette, _: &mut Cx<Palette>) -> El {
        col().child(track(SegmentedVariant::Regular, *p))
    }

    fn compact(p: &Palette, _: &mut Cx<Palette>) -> El {
        col().child(track(SegmentedVariant::Compact, *p))
    }

    #[test]
    fn segmented_geometry_reads_tokens() {
        let p = theme::palette(false);
        for (variant, view, height, radius, item_height) in [
            (
                SegmentedVariant::Regular,
                regular as fn(&Palette, &mut Cx<Palette>) -> El,
                Size::CONTROL,
                Radius::SEGMENTED,
                24.0,
            ),
            (
                SegmentedVariant::Compact,
                compact as fn(&Palette, &mut Cx<Palette>) -> El,
                Size::SEGMENT_COMPACT,
                Radius::SEGMENT_COMPACT,
                22.0,
            ),
        ] {
            let mut rt = Runtime::with_text(p, view, (320.0, 120.0), Env::default(), text_system());
            rt.frame(0.0);
            let track_rect = rt.presented("track").expect("track").0;
            assert_eq!(track_rect[3], height, "{variant:?}");
            let on = rt.presented("segment-on").expect("on").0;
            assert_eq!(on[3], item_height, "{variant:?}");
            assert_eq!(
                (on[0] - track_rect[0], on[1] - track_rect[1]),
                (Space::X2, Space::X2)
            );
            let element = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some("track"))
                .expect("track");
            assert_eq!(element.radius, radius, "{variant:?}");
            assert_eq!(element.fill, p.chip, "{variant:?}");
        }
    }

    #[test]
    fn labels_follow_the_text_size_inside_the_same_track() {
        use sidenote::core::{
            AppFont, DEFAULT_TEXT_SIZE_TENTHS, MAX_LINE_HEIGHT_TENTHS, MAX_TEXT_SIZE_TENTHS,
        };
        for view in [
            regular as fn(&Palette, &mut Cx<Palette>) -> El,
            compact as fn(&Palette, &mut Cx<Palette>) -> El,
        ] {
            let measure = || {
                let p = theme::palette(false);
                let mut rt =
                    Runtime::with_text(p, view, (320.0, 120.0), Env::default(), text_system());
                rt.frame(0.0);
                let rect = |key: &str| rt.presented(key).expect(key).0;
                (rect("track")[3], rect("segment-on")[2])
            };
            let (height, width) = measure();
            roles::set_text_prefs(
                AppFont::Figtree,
                MAX_TEXT_SIZE_TENTHS,
                MAX_LINE_HEIGHT_TENTHS,
            );
            let (large_height, large_width) = measure();
            roles::set_text_prefs(
                AppFont::Figtree,
                DEFAULT_TEXT_SIZE_TENTHS,
                DEFAULT_LINE_HEIGHT_TENTHS,
            );
            assert_eq!(large_height, height);
            assert!(large_width > width);
        }
    }

    fn ratio(a: rune::Color, b: rune::Color) -> f32 {
        let (hi, lo) = (
            a.luminance().max(b.luminance()),
            a.luminance().min(b.luminance()),
        );
        (hi + 0.05) / (lo + 0.05)
    }

    fn rendered_fills(p: Palette, variant: SegmentedVariant) -> (rune::Color, rune::Color) {
        let view = match variant {
            SegmentedVariant::Regular => regular as fn(&Palette, &mut Cx<Palette>) -> El,
            SegmentedVariant::Compact => compact as fn(&Palette, &mut Cx<Palette>) -> El,
        };
        let mut rt = Runtime::with_text(p, view, (320.0, 120.0), Env::default(), text_system());
        rt.frame(0.0);
        let fill = |key: &str| {
            rt.elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(key))
                .expect(key)
                .fill
        };
        (fill("track"), fill("demo-selected"))
    }

    #[test]
    fn dark_selected_fill_clears_the_track_and_light_fills_are_unchanged() {
        let dark = theme::palette(true);
        for variant in [SegmentedVariant::Regular, SegmentedVariant::Compact] {
            let (track_fill, selected) = rendered_fills(dark, variant);
            assert_eq!(track_fill, dark.chip, "{variant:?}");
            assert_eq!(selected, dark.segment_on, "{variant:?}");
            let contrast = ratio(selected, track_fill);
            assert!(contrast >= 1.35, "{variant:?}: {contrast:.2}:1");
            assert!(
                ratio(dark.ink, selected) >= 4.5,
                "{variant:?} selected label"
            );
        }
        let light = theme::palette(false);
        for (variant, expected) in [
            (SegmentedVariant::Regular, light.card),
            (SegmentedVariant::Compact, light.bg),
        ] {
            let (_, selected) = rendered_fills(light, variant);
            assert_eq!(selected, expected, "{variant:?}");
        }
    }
}
