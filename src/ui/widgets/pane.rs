//! Shared layout for list pages with an optional detail pane and Ask bar.
#[cfg(test)]
use crate::ui::theme::Palette;
#[cfg(test)]
use rune::{
    Color, El, Shadow,
    color::{srgb_decode, srgb_encode},
    el,
};

const PANE_WIDTH: f32 = 372.0;
// Keep the existing split threshold for the usable page width after navigation.
const SPLIT_WIDTH: f32 = 780.0;
const ASK_WIDTH: f32 = 480.0;
pub(in crate::ui) const ORDINARY_ASK_WIDTH: f32 = 640.0;
pub(in crate::ui) const ASK_HEIGHT: f32 = 48.0;
const ASK_GUTTER: f32 = 16.0;
const ASK_BOTTOM: f32 = 20.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaneRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaneLayout {
    pub list: Option<PaneRect>,
    pub detail: Option<PaneRect>,
    pub ask: PaneRect,
}

/// Coordinates are relative to the page body, after navigation and the page header.
/// When detail takes the whole page, Ask sits under the detail content.
pub fn pane_layout(width: f32, height: f32, narrow: bool, detail_open: bool) -> PaneLayout {
    let width = width.max(0.0);
    let height = height.max(0.0);
    let split = detail_open && !narrow && width >= SPLIT_WIDTH;
    let list_visible = !detail_open || split;
    let ask_column_width = if split { width - PANE_WIDTH } else { width };
    let ask_bottom = if ask_column_width <= ASK_WIDTH {
        ASK_GUTTER
    } else {
        ASK_BOTTOM
    };
    let ask_end = (height - ask_bottom).max(0.0);
    let ask_height = ASK_HEIGHT.min(ask_end);
    let ask_width = ASK_WIDTH.min((ask_column_width - 2.0 * ASK_GUTTER).max(0.0));
    let ask = PaneRect {
        x: (ask_column_width - ask_width) / 2.0,
        y: ask_end - ask_height,
        width: ask_width,
        height: ask_height,
    };
    PaneLayout {
        list: list_visible.then_some(PaneRect {
            x: 0.0,
            y: 0.0,
            width: ask_column_width,
            height: ask.y,
        }),
        detail: detail_open.then_some(if split {
            PaneRect {
                x: ask_column_width,
                y: 0.0,
                width: PANE_WIDTH,
                height,
            }
        } else {
            PaneRect {
                x: 0.0,
                y: 0.0,
                width,
                height: ask.y,
            }
        }),
        ask,
    }
}

/// Paint the side pane's tint, left shadow and solid divider.
// The side-pane lane will be the first production consumer.
#[cfg(test)]
pub fn pane_edge(pane: El, p: Palette) -> El {
    // Rune stores colors in linear light, and the design mixes the two fills in sRGB.
    let channel = |bg, sel| srgb_decode(0.8 * srgb_encode(bg) + 0.2 * srgb_encode(sel));
    let tint = Color {
        r: channel(p.bg.r, p.sel.r),
        g: channel(p.bg.g, p.sel.g),
        b: channel(p.bg.b, p.sel.b),
        ..p.bg
    };
    pane.fill(tint)
        .box_shadow(Shadow {
            x: -16.0,
            y: 0.0,
            blur: 22.0,
            spread: -18.0,
            color: p.shadow,
            inset: false,
        })
        .child(
            el().key("detail-pane-edge")
                .pin(Some(0.0), Some(0.0), None, Some(0.0))
                .w(1.0)
                .fill(p.line.alpha(p.line.a * 0.75))
                .inert()
                .a11y_hidden(),
        )
}

#[cfg(test)]
mod tests {
    use crate::ui::{
        theme::palette,
        widgets::{PaneLayout, PaneRect, pane_edge, pane_layout},
    };
    use rune::{
        Color, Cx, El, Env, Runtime, Shadow, el,
        render::{KIND_RECT, KIND_SHADOW},
    };

    fn rect(x: f32, y: f32, width: f32, height: f32) -> PaneRect {
        PaneRect {
            x,
            y,
            width,
            height,
        }
    }

    fn disjoint(a: PaneRect, b: PaneRect) -> bool {
        a.x + a.width <= b.x
            || b.x + b.width <= a.x
            || a.y + a.height <= b.y
            || b.y + b.height <= a.y
    }

    #[test]
    fn split_pane_has_fixed_width_and_ask_fits_beside_it() {
        assert_eq!(super::ORDINARY_ASK_WIDTH, 640.0);
        for (width, list_w, ask_x, ask_y, ask_w) in [
            (1320.0, 948.0, 234.0, 752.0, 480.0),
            (1024.0, 652.0, 86.0, 752.0, 480.0),
            (853.0, 481.0, 16.0, 752.0, 449.0),
            (852.0, 480.0, 16.0, 756.0, 448.0),
            (820.0, 448.0, 16.0, 756.0, 416.0),
            (780.0, 408.0, 16.0, 756.0, 376.0),
        ] {
            let layout = pane_layout(width, 820.0, false, true);
            let list = layout.list.unwrap();
            let detail = layout.detail.unwrap();
            assert_eq!(list, rect(0.0, 0.0, list_w, ask_y));
            assert_eq!(detail, rect(list_w, 0.0, 372.0, 820.0));
            assert_eq!(layout.ask, rect(ask_x, ask_y, ask_w, 48.0));
            assert!(disjoint(list, detail));
            assert!(disjoint(layout.ask, detail));
            assert!(disjoint(layout.ask, list));
        }
    }

    #[test]
    fn narrow_detail_replaces_list_and_ask_uses_the_page() {
        for (width, narrow, ask_x, ask_y, ask_w) in [
            (820.0, true, 170.0, 712.0, 480.0),
            (779.0, false, 149.5, 712.0, 480.0),
            (481.0, true, 16.0, 712.0, 449.0),
            (480.0, true, 16.0, 716.0, 448.0),
            (390.0, true, 16.0, 716.0, 358.0),
            (360.0, true, 16.0, 716.0, 328.0),
        ] {
            let layout = pane_layout(width, 780.0, narrow, true);
            let detail = layout.detail.unwrap();
            assert_eq!(layout.list, None);
            assert_eq!(detail, rect(0.0, 0.0, width, ask_y));
            assert_eq!(layout.ask, rect(ask_x, ask_y, ask_w, 48.0));
            assert!(disjoint(layout.ask, detail));

            let closed = pane_layout(width, 780.0, narrow, false);
            assert_eq!(closed.detail, None);
            assert_eq!(closed.list, Some(detail));
            assert_eq!(closed.ask, layout.ask);
        }
    }

    #[test]
    fn ask_stays_inside_a_short_page() {
        assert_eq!(
            pane_layout(360.0, 40.0, true, false),
            PaneLayout {
                list: Some(rect(0.0, 0.0, 360.0, 0.0)),
                detail: None,
                ask: rect(16.0, 0.0, 328.0, 24.0),
            }
        );
    }

    #[test]
    fn edge_paints_solid_tint_and_divider_with_a_left_shadow_and_passes_presses() {
        fn view(_: &usize, _: &mut Cx<usize>) -> El {
            let mut p = palette(false);
            p.bg = Color::BLACK;
            p.sel = Color::WHITE;
            let pane = el()
                .key("detail-pane")
                .size(372.0, 120.0)
                .on_press(|hits: &mut usize| *hits += 1);
            el().child(pane_edge(pane, p).absolute(32.0, 0.0))
        }
        let mut runtime = Runtime::new(0, view, (404.0, 120.0), Env::default());
        runtime.frame(0.0);
        let elements = runtime.elements();
        let element = |key| {
            elements
                .iter()
                .find(|element| element.key.as_deref() == Some(key))
                .unwrap()
        };
        let p = palette(false);
        let pane = element("detail-pane");
        let edge = element("detail-pane-edge");
        assert_eq!(pane.fill.hex(), "#333333ff");
        assert_eq!(edge.rect, [32.0, 0.0, 1.0, 120.0]);
        assert_eq!(edge.visible, edge.rect);
        assert_eq!(edge.fill, p.line.alpha(0.75));
        assert!(edge.inert);
        assert_eq!(
            runtime.presented_pose("detail-pane").unwrap().shadows(),
            &[Shadow {
                x: -16.0,
                y: 0.0,
                blur: 22.0,
                spread: -18.0,
                color: p.shadow,
                inset: false,
            }]
        );
        assert!(runtime.instances.iter().any(|instance| {
            instance.params[1] == KIND_SHADOW
                && instance.params[2] == 11.0
                && instance.rect == [34.0, 18.0, 336.0, 84.0]
        }));
        let paint: Vec<_> = runtime
            .instances
            .iter()
            .filter(|instance| instance.params[1] != KIND_SHADOW)
            .map(|instance| (instance.params[1], instance.rect, instance.fade))
            .collect();
        assert_eq!(
            paint,
            [
                (KIND_RECT, [32.0, 0.0, 372.0, 120.0], [0; 4]),
                (KIND_RECT, [32.0, 0.0, 1.0, 120.0], [0; 4]),
            ]
        );
        runtime.pointer_move(32.5, 60.0);
        runtime.pointer_down(32.5, 60.0);
        runtime.pointer_up(32.5, 60.0);
        runtime.frame(0.0);
        assert_eq!(runtime.state, 1);
    }
}
