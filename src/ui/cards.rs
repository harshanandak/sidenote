//! Shared Settings and page list geometry.
use super::{icons, roles, theme::Palette};
use rune::{El, Icon, col, row};

pub fn panel(p: Palette) -> El {
    super::kit::card::surface(p).padding(1.0)
}

pub fn icon_tile(icon: &'static Icon, p: Palette) -> El {
    col()
        .w(34.0)
        .h(34.0)
        .center()
        .radius(super::kit::tokens::corner(super::kit::tokens::Radius::ROW))
        .fill(p.chip)
        .child(icons::draw(icon, 18.0, p.soft))
}

pub fn row_shell() -> El {
    super::kit::list_row::shell(super::kit::list_row::ListRowVariant::Tall)
}

pub fn settings_row(_has_help: bool) -> El {
    super::kit::settings_row::shell()
}

pub fn settings_copy(name: &str, p: Palette) -> El {
    settings_copy_with_title(settings_title(name, p))
}

pub fn settings_title(name: &str, p: Palette) -> El {
    let role = roles::Role {
        size: 13.0,
        lh: 19.0,
        ..roles::NAV.medium()
    };
    rune::text(name)
        .font(role.style())
        .color(p.ink)
        .wrap()
        .min_w(0.0)
}

pub fn settings_copy_with_title(title: El) -> El {
    col()
        .grow(1.0)
        .min_w(120.0)
        .gap(super::kit::tokens::Space::X1)
        .child(title)
}

pub fn copy(title: El, help: &str, p: Palette) -> El {
    col()
        .grow(1.0)
        .min_w(170.0)
        .gap(4.0)
        .child(title)
        .child(roles::SMALL.wrap(help, p.soft))
}

/// The text column of a row whose lines the caller adds. It may shrink to nothing, so an
/// ellipsis name never pushes the row wider than its card.
pub fn copy_column() -> El {
    col().grow(1.0).min_w(0.0).gap(4.0)
}

pub fn fold_control(title: &str, key: &str, open: bool, p: Palette) -> El {
    super::widgets::pressable(
        row()
            .w_full()
            .items_center()
            .gap(8.0)
            .py(12.0)
            .child(icons::draw(
                if open {
                    &icons::CHEVRON_DOWN
                } else {
                    &icons::CHEVRON_RIGHT
                },
                icons::INLINE,
                p.soft,
            ))
            .child(roles::NAME.line(title, p.ink)),
    )
    .key(key)
    .label(title)
    .role("button")
    .expanded(open)
}

#[cfg(test)]
mod soft_card_tests {
    use super::*;
    use crate::ui::kit::tokens::{Elevation, Radius, Size, Space};
    use rune::{Cx, text::TextSystem};

    fn text_system() -> TextSystem {
        TextSystem::new(
            super::super::theme::fonts(),
            (super::super::theme::SANS, "Inter Variable"),
        )
    }

    fn fixture(_: &Palette, _: &mut Cx<Palette>) -> El {
        let p = super::super::theme::palette(false);
        col().w_full().child(
            panel(p)
                .key("soft-card")
                .child(
                    settings_row(false)
                        .key("soft-row")
                        .child(settings_copy("Keep audio", p).key("soft-row-text"))
                        .child(
                            rune::el()
                                .key("soft-row-control")
                                .w(120.0)
                                .h(30.0)
                                .fill(p.card),
                        ),
                )
                .child(
                    settings_row(true)
                        .key("soft-row-help")
                        .child(
                            settings_copy("Stop forgotten recordings", p)
                                .child(roles::META.wrap("Helper line", p.soft))
                                .key("soft-row-help-text"),
                        )
                        .child(
                            rune::el()
                                .key("soft-row-help-control")
                                .w(120.0)
                                .h(30.0)
                                .fill(p.card),
                        ),
                ),
        )
    }

    #[test]
    fn settings_labels_wrap_clear_of_the_control_in_both_themes() {
        const TITLE: &str = "Automatically stop recordings after everyone leaves the meeting";
        const HELP: &str = "Keep the notes when recording stops.";
        let view = |p: &Palette, _: &mut Cx<Palette>| {
            col()
                .w_full()
                .child(
                    settings_row(false)
                        .key("short")
                        .child(settings_copy("Keep audio", *p)),
                )
                .child(
                    settings_row(true)
                        .child(settings_copy(TITLE, *p).child(roles::META.wrap(HELP, p.soft)))
                        .child(rune::el().key("control").size(120.0, 30.0).fill(p.card)),
                )
        };
        for dark in [false, true] {
            let p = super::super::theme::palette(dark);
            for width in [1320.0, 360.0] {
                let mut rt = rune::Runtime::with_text(
                    p,
                    view,
                    (width, 400.0),
                    rune::Env::default(),
                    text_system(),
                );
                rt.frame(0.0);
                let nodes = rt.elements();
                let label = |value: &str| {
                    nodes
                        .iter()
                        .find(|e| !e.exiting && e.text.as_deref() == Some(value))
                        .unwrap()
                };
                let title = label(TITLE);
                let help = label(HELP);
                let style = title.text_style.as_ref().unwrap();
                assert_eq!(style.family.as_deref(), Some("Figtree"));
                assert_eq!(
                    (style.size, style.weight, style.line_height),
                    (13.0, 500.0, 19.0)
                );
                assert_eq!(title.text_color, Some(p.ink));
                assert_eq!(help.text_color, Some(p.soft));
                assert_eq!(help.rect[1] - title.rect[1] - title.rect[3], 1.0);
                assert_eq!(title.rect[3] > 19.0, width == 360.0);
                assert_eq!(rt.presented("short").unwrap().0[3], 44.0);
                let [cx, cy, cw, ch] = rt.presented("control").unwrap().0;
                assert!(cx >= 0.0 && cx + cw <= width && cy >= 0.0 && cy + ch <= 400.0);
                for line in [title, help] {
                    let [x, y, w, h] = line.rect;
                    assert!(
                        !line.text_cut && x >= 0.0 && x + w <= width && y >= 0.0 && y + h <= 400.0
                    );
                    assert!(x + w <= cx || y + h <= cy);
                }
            }
        }
    }

    #[test]
    fn soft_card_matches_the_approved_ring_and_small_shadow() {
        let p = super::super::theme::palette(false);
        let mut rt = rune::Runtime::with_text(
            p,
            fixture,
            (500.0, 400.0),
            rune::Env::default(),
            text_system(),
        );
        rt.frame(0.0);
        let nodes = rt.elements();
        let card = nodes
            .iter()
            .find(|e| e.key.as_deref() == Some("soft-card"))
            .expect("soft card");
        assert_eq!(card.radius, Radius::CARD);
        assert_eq!(card.fill, p.card);
        let [drop, ring] = Elevation::card(p.line, p.shadow);
        assert_eq!(
            (drop.y, drop.blur, drop.spread, drop.color),
            (Elevation::CARD_Y, Elevation::CARD_BLUR, 0.0, p.shadow)
        );
        assert_eq!(
            (ring.blur, ring.spread, ring.color),
            (0.0, Elevation::RING_SPREAD, p.line)
        );
        let card_src = include_str!("kit/card.rs");
        assert!(
            card_src.contains(".clip_rounded(corner(Radius::CARD))"),
            "soft card clips"
        );
        assert!(
            card_src.contains("Elevation::card(p.line, p.shadow)"),
            "soft card uses the token ring and small shadow"
        );
        let src = include_str!("cards.rs");
        let start = src.find("pub fn panel").expect("panel fn");
        let rest = &src[start..];
        let end = rest
            .find("\npub fn ")
            .map(|i| start + i)
            .unwrap_or(src.len());
        let panel_fn = &src[start..end];
        assert!(
            panel_fn.contains("super::kit::card::surface(p)"),
            "panel is a card primitive wrapper"
        );
        // No element is keyed as a divider or tile; the helpers are gone (see below).
        assert!(
            !nodes.iter().any(|e| e
                .key
                .as_deref()
                .is_some_and(|k| k.contains("divider") || k.contains("tile"))),
            "divider or tile key remains"
        );
        for (key, text_key, control_key) in [
            ("soft-row", "soft-row-text", "soft-row-control"),
            (
                "soft-row-help",
                "soft-row-help-text",
                "soft-row-help-control",
            ),
        ] {
            let row = nodes
                .iter()
                .find(|e| e.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("missing {key}"));
            let text = nodes
                .iter()
                .find(|e| e.key.as_deref() == Some(text_key))
                .unwrap_or_else(|| panic!("missing {text_key}"));
            let control = nodes
                .iter()
                .find(|e| e.key.as_deref() == Some(control_key))
                .unwrap_or_else(|| panic!("missing {control_key}"));
            let content_h = text.rect[3].max(control.rect[3]);
            let want_h = (content_h + 2.0 * Space::X9).max(Size::SETTINGS_ROW);
            assert_eq!(row.rect[3], want_h, "{key} height");
            assert!(
                (text.rect[0] - row.rect[0] - Space::X16).abs() < 0.5,
                "{key} x"
            );
        }
    }
}
