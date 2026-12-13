//! The locked segmented-control primitive: the `.seg` track and segment, plus the
//! compact `.k-seg` pair from the same benchmark sheet.
use super::tokens::{Elevation, Radius, Size, Space};
use crate::ui::theme::Palette;
use rune::{Cursor, El, TextStyle, row, text};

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

fn look(variant: SegmentedVariant) -> SegmentLook {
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
            selected_fill: |p| p.card,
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
            selected_fill: |p| p.bg,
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

/// One segment. The caller supplies the label element (so keys and roles stay with
/// the screen) and any trailing mark, then chains press and focus wiring.
pub fn segment(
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
        segment = segment
            .fill((look.selected_fill)(p))
            .box_shadow(Elevation::drop(p.shadow));
    }
    segment
}

/// A plain segment label at the variant's size. Selected labels are semibold ink;
/// the rest are regular soft.
pub fn segment_label(
    label: impl Into<String>,
    selected: bool,
    variant: SegmentedVariant,
    p: Palette,
) -> El {
    let look = look(variant);
    let weight = if selected { 600.0 } else { 400.0 };
    let ink = if selected { p.ink } else { p.soft };
    text(label.into())
        .font(TextStyle::new(look.font_size, weight).lh(look.font_lh))
        .color(ink)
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
                    segment_label("Notes", true, variant, p),
                    None,
                    true,
                    variant,
                    p,
                )
                .key("segment-on"),
                segment(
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
}
