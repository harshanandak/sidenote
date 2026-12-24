//! The locked chip primitive.
use super::tokens::{Elevation, Radius, Size, Space};
use crate::ui::roles;
use crate::ui::theme::Palette;
use rune::{El, TextStyle, row, text};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChipVariant {
    Regular,
    Quiet,
}

pub fn chip(label: impl Into<String>, variant: ChipVariant, p: Palette) -> El {
    let label = label.into();
    let (fill, ink) = match variant {
        ChipVariant::Regular => (p.card, p.ink),
        ChipVariant::Quiet => (p.chip, p.soft),
    };
    let mut chip = row()
        .h(Size::CHIP)
        .px(Space::X12)
        .items_center()
        .radius(Radius::CHIP)
        .fill(fill)
        .child(
            text(label.as_str())
                .font(roles::control_style(
                    TextStyle::new(12.0, 500.0).lh(Size::CHIP),
                ))
                .color(ink),
        )
        .label(label);
    if matches!(variant, ChipVariant::Regular) {
        for shadow in Elevation::card(p.line, p.shadow) {
            chip = chip.box_shadow(shadow);
        }
    }
    chip
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme;
    use rune::{Cx, Env, Runtime, col, text::TextSystem};

    fn text_system() -> TextSystem {
        TextSystem::new(theme::fonts(), (theme::SANS, "Inter"))
    }

    #[test]
    fn chip_geometry_reads_tokens() {
        let p = theme::palette(false);
        let view = |p: &Palette, _: &mut Cx<Palette>| {
            let p = *p;
            col()
                .child(chip("Release plan", ChipVariant::Regular, p).key("chip"))
                .child(chip("Quiet", ChipVariant::Quiet, p).key("quiet-chip"))
        };
        let mut rt = Runtime::with_text(p, view, (320.0, 120.0), Env::default(), text_system());
        rt.frame(0.0);
        for key in ["chip", "quiet-chip"] {
            let rect = rt.presented(key).expect(key).0;
            assert_eq!(rect[3], Size::CHIP, "{key}");
            let element = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(key))
                .expect(key);
            assert_eq!(element.radius, Radius::CHIP, "{key}");
        }
        let element = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("chip"))
            .expect("chip");
        assert_eq!(element.fill, p.card);
    }
}
