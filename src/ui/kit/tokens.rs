//! Layout, radius, elevation and motion tokens from the approved benchmark.
//! Colours stay in `theme::Palette`; elevation functions only place those colours in the
//! benchmark's shadow geometry.
use rune::{Color, Shadow};
use rune_motion::{Spring, SpringPair};
use sidenote::core::{DEFAULT_CORNERS, MAX_CORNERS, MIN_CORNERS, RowHeight};
use std::cell::Cell;

thread_local! {
    static ACTIVE_CORNERS: Cell<u16> = const { Cell::new(DEFAULT_CORNERS) };
    static ACTIVE_ROW_HEIGHT: Cell<RowHeight> = const { Cell::new(RowHeight::Normal) };
}

/// Updates the active corner radius and list-row height preferences.
pub(in crate::ui) fn set_shape_prefs(corners: u16, row_height: RowHeight) {
    ACTIVE_CORNERS.set(corners.clamp(MIN_CORNERS, MAX_CORNERS));
    ACTIVE_ROW_HEIGHT.set(row_height);
}

/// Returns the active corner radius and list-row height preferences.
pub(in crate::ui) fn shape_prefs() -> (u16, RowHeight) {
    (ACTIVE_CORNERS.get(), ACTIVE_ROW_HEIGHT.get())
}

/// Scales a corner radius relative to the 12 pt card default. At the default it returns `base`.
pub(in crate::ui) fn corner(base: f32) -> f32 {
    let corners = ACTIVE_CORNERS.get();
    if corners == DEFAULT_CORNERS {
        return base;
    }
    base * f32::from(corners) / f32::from(DEFAULT_CORNERS)
}

/// Adjusts a list-row height for the active row-height choice. At Normal it returns `base`.
pub(in crate::ui) fn row_height(base: f32) -> f32 {
    match ACTIVE_ROW_HEIGHT.get() {
        RowHeight::Compact => (base - 4.0).max(0.0),
        RowHeight::Normal => base,
        RowHeight::Roomy => base + 6.0,
    }
}

/// Spacing scale, in points.
pub struct Space;

impl Space {
    pub const X0: f32 = 0.0;
    pub const X1: f32 = 1.0;
    pub const X2: f32 = 2.0;
    pub const X4: f32 = 4.0;
    pub const X5: f32 = 5.0;
    pub const X6: f32 = 6.0;
    pub const X7: f32 = 7.0;
    pub const X8: f32 = 8.0;
    pub const X9: f32 = 9.0;
    pub const X10: f32 = 10.0;
    pub const X11: f32 = 11.0;
    pub const X12: f32 = 12.0;
    pub const X14: f32 = 14.0;
    pub const X16: f32 = 16.0;
    pub const X18: f32 = 18.0;
    pub const X20: f32 = 20.0;
    pub const X26: f32 = 26.0;
    pub const X32: f32 = 32.0;
}

/// Corner-radius scale, in points.
pub struct Radius;

impl Radius {
    pub const ROW: f32 = 8.0;
    pub const NAV: f32 = 8.0;
    pub const TAB: f32 = 8.0;
    pub const MENU_ITEM: f32 = 8.0;
    pub const CARD: f32 = 12.0;
    pub const MENU: f32 = 12.0;
    pub const TOAST: f32 = 12.0;
    pub const CHIP: f32 = 13.0;
    pub const BUTTON: f32 = 14.0;
    pub const NOTICE: f32 = 14.0;
    pub const SHEET: f32 = 18.0;
    pub const DECK: f32 = 20.0;
    pub const ICON_BUTTON: f32 = 16.0;
    pub const NEXT_STEP: f32 = 15.0;
    pub const LIVE_PILL: f32 = 16.0;
    pub const ASK: f32 = 24.0;
    pub const SEGMENTED: f32 = 9.0;
    pub const SEGMENT_ITEM: f32 = 7.0;
    pub const SEGMENT_COMPACT: f32 = 8.0;
    pub const SEGMENT_COMPACT_ITEM: f32 = 6.0;
    pub const SWITCH: f32 = 10.0;
    pub const PILL: f32 = 999.0;
}

/// Control and page sizes, in points.
pub struct Size;

impl Size {
    pub const CONTROL: f32 = 28.0;
    pub const NAV: f32 = 30.0;
    pub const ROW: f32 = 36.0;
    pub const TO_CLOSE_ROW: f32 = 34.0;
    pub const ROW_TALL: f32 = 48.0;
    pub const SETTINGS_ROW: f32 = 44.0;
    pub const ASK: f32 = 48.0;
    pub const ICON_BUTTON: f32 = 32.0;
    pub const CHIP: f32 = 26.0;
    pub const SEGMENT_COMPACT: f32 = 26.0;
    pub const LIVE_PILL: f32 = 32.0;
    pub const NEXT_STEP: f32 = 30.0;
    pub const SWITCH_W: f32 = 34.0;
    pub const SWITCH_H: f32 = 20.0;
    pub const SWITCH_KNOB: f32 = 16.0;
    pub const AVATAR: f32 = 20.0;
    pub const SEARCH_W: f32 = 230.0;
    pub const DIALOG_W: f32 = 340.0;
    pub const SIDEBAR: f32 = 204.0;
    pub const PAGE_MAX: f32 = 1040.0;
    pub const PAGE_GUTTER: f32 = 32.0;
    pub const MEMORY_COL: f32 = 560.0;
    pub const MEMORY_ROW: f32 = 40.0;
    pub const MEMORY_KEPT_ROW: f32 = 34.0;
}

/// Box-shadow geometry. `ring` is the zero-blur one-point outline; `card` adds the small
/// drop shadow before it, and `float` is the larger overlay shadow with the same ring.
pub struct Elevation;

impl Elevation {
    pub const RING_SPREAD: f32 = 1.0;
    pub const CARD_Y: f32 = 1.0;
    pub const CARD_BLUR: f32 = 2.0;
    pub const FLOAT_Y: f32 = 8.0;
    pub const FLOAT_BLUR: f32 = 24.0;
    pub const FLOAT_UP_Y: f32 = -6.0;
    pub const FLOAT_UP_BLUR: f32 = 28.0;
    pub const EDGE_FADE_BLUR: f32 = 14.0;
    pub const EDGE_FADE_SPREAD: f32 = 4.0;
    pub const EDGE_FADE_ALPHA: f32 = 0.84;

    pub fn edge_fade(bg: Color) -> Shadow {
        Shadow {
            x: 0.0,
            y: 0.0,
            blur: Self::EDGE_FADE_BLUR,
            spread: Self::EDGE_FADE_SPREAD,
            color: bg.alpha(Self::EDGE_FADE_ALPHA),
            inset: false,
        }
    }

    pub const fn ring(line: Color) -> Shadow {
        Shadow {
            x: 0.0,
            y: 0.0,
            blur: 0.0,
            spread: Self::RING_SPREAD,
            color: line,
            inset: false,
        }
    }

    pub const fn card(line: Color, shadow: Color) -> [Shadow; 2] {
        [
            Shadow {
                x: 0.0,
                y: Self::CARD_Y,
                blur: Self::CARD_BLUR,
                spread: 0.0,
                color: shadow,
                inset: false,
            },
            Self::ring(line),
        ]
    }

    pub const fn float_drop(shadow: Color) -> Shadow {
        Shadow {
            x: 0.0,
            y: Self::FLOAT_Y,
            blur: Self::FLOAT_BLUR,
            spread: 0.0,
            color: shadow,
            inset: false,
        }
    }

    pub const fn drop(shadow: Color) -> Shadow {
        Shadow {
            x: 0.0,
            y: Self::CARD_Y,
            blur: Self::CARD_BLUR,
            spread: 0.0,
            color: shadow,
            inset: false,
        }
    }

    pub const fn float_up(line: Color, shadow: Color) -> [Shadow; 2] {
        [
            Shadow {
                x: 0.0,
                y: Self::FLOAT_UP_Y,
                blur: Self::FLOAT_UP_BLUR,
                spread: 0.0,
                color: shadow,
                inset: false,
            },
            Self::ring(line),
        ]
    }

    pub const fn float(line: Color, shadow: Color) -> [Shadow; 2] {
        [
            Shadow {
                x: 0.0,
                y: Self::FLOAT_Y,
                blur: Self::FLOAT_BLUR,
                spread: 0.0,
                color: shadow,
                inset: false,
            },
            Self::ring(line),
        ]
    }
}

/// Motion scale. The three control tokens match the benchmark kit's critically damped
/// springs; the named tokens are re-exported for entrances, settling and confirmations.
pub struct Motion;

impl Motion {
    pub const CONTROL: Spring = Spring::new(0.2, 0.0);
    pub const OVERLAY: Spring = Spring::new(0.24, 0.0);
    pub const DISCLOSURE: Spring = Spring::new(0.3, 0.0);
    pub const SNAP: Spring = rune_motion::tokens::SNAP;
    pub const SETTLE: Spring = rune_motion::tokens::SETTLE;
    pub const POP: Spring = rune_motion::tokens::POP;

    /// Enter and exit springs for [`super::motion`]. An exit is never the longer one.
    pub const POPOVER: SpringPair = SpringPair::new(Spring::new(0.16, 0.0), Spring::new(0.12, 0.0));
    pub const DIALOG: SpringPair = SpringPair::new(Self::CONTROL, Spring::new(0.15, 0.0));
    pub const TOAST: SpringPair = SpringPair::new(Self::DISCLOSURE, Self::CONTROL);
    pub const PANEL: SpringPair = rune_motion::tokens::pair::GLIDE;
    /// How far a button shrinks while it is held.
    pub const PRESS: f32 = 0.97;
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::color::hex;

    #[test]
    fn scales_match_the_benchmark() {
        assert_eq!(
            [
                Space::X1,
                Space::X2,
                Space::X4,
                Space::X5,
                Space::X6,
                Space::X7,
                Space::X8,
                Space::X9,
                Space::X10,
                Space::X11,
                Space::X12,
                Space::X14,
                Space::X16,
                Space::X18,
                Space::X20,
                Space::X26,
                Space::X32,
            ],
            [
                1.0, 2.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0, 11.0, 12.0, 14.0, 16.0, 18.0, 20.0,
                26.0, 32.0
            ]
        );
        assert_eq!(
            (
                Radius::ROW,
                Radius::CARD,
                Radius::TOAST,
                Radius::CHIP,
                Radius::BUTTON,
                Radius::NOTICE,
                Radius::SHEET,
                Radius::NEXT_STEP,
                Radius::LIVE_PILL,
            ),
            (8.0, 12.0, 12.0, 13.0, 14.0, 14.0, 18.0, 15.0, 16.0)
        );
        assert_eq!(
            (
                Radius::ASK,
                Radius::SEGMENTED,
                Radius::SEGMENT_ITEM,
                Radius::SEGMENT_COMPACT,
                Radius::SEGMENT_COMPACT_ITEM,
                Radius::SWITCH,
                Radius::PILL,
            ),
            (24.0, 9.0, 7.0, 8.0, 6.0, 10.0, 999.0)
        );
        assert_eq!(
            (
                Size::CONTROL,
                Size::NAV,
                Size::ROW,
                Size::TO_CLOSE_ROW,
                Size::ROW_TALL,
                Size::SETTINGS_ROW,
                Size::ASK,
                Size::ICON_BUTTON,
                Size::SIDEBAR,
                Size::PAGE_MAX,
                Size::PAGE_GUTTER,
            ),
            (
                28.0, 30.0, 36.0, 34.0, 48.0, 44.0, 48.0, 32.0, 204.0, 1040.0, 32.0
            )
        );
        assert_eq!(
            (
                Size::CHIP,
                Size::SEGMENT_COMPACT,
                Size::LIVE_PILL,
                Size::NEXT_STEP,
                Size::SWITCH_W,
                Size::SWITCH_H,
                Size::SWITCH_KNOB,
                Size::AVATAR,
                Size::SEARCH_W,
                Size::DIALOG_W,
            ),
            (26.0, 26.0, 32.0, 30.0, 34.0, 20.0, 16.0, 20.0, 230.0, 340.0)
        );
        let up = Elevation::float_up(hex("#112233").unwrap(), hex("#00000066").unwrap());
        assert_eq!(
            (up[0].y, up[0].blur),
            (Elevation::FLOAT_UP_Y, Elevation::FLOAT_UP_BLUR)
        );
        assert_eq!(
            Elevation::drop(hex("#00000066").unwrap()).blur,
            Elevation::CARD_BLUR
        );
    }

    #[test]
    fn elevation_and_motion_match_the_benchmark() {
        let line = hex("#112233").unwrap();
        let shadow = hex("#00000066").unwrap();
        let [drop, ring] = Elevation::card(line, shadow);
        assert_eq!(
            (
                drop.x,
                drop.y,
                drop.blur,
                drop.spread,
                drop.color,
                drop.inset
            ),
            (0.0, 1.0, 2.0, 0.0, shadow, false)
        );
        assert_eq!(
            (
                ring.x,
                ring.y,
                ring.blur,
                ring.spread,
                ring.color,
                ring.inset
            ),
            (0.0, 0.0, 0.0, 1.0, line, false)
        );
        let [float, _] = Elevation::float(line, shadow);
        assert_eq!((float.x, float.y, float.blur), (0.0, 8.0, 24.0));
        assert_eq!(
            (
                Motion::CONTROL.duration,
                Motion::OVERLAY.duration,
                Motion::DISCLOSURE.duration,
                Motion::CONTROL.bounce,
                Motion::OVERLAY.bounce,
                Motion::DISCLOSURE.bounce,
            ),
            (0.2, 0.24, 0.3, 0.0, 0.0, 0.0)
        );
        assert_eq!(Motion::SNAP, rune_motion::tokens::SNAP);
        assert_eq!(Motion::SETTLE, rune_motion::tokens::SETTLE);
        assert_eq!(Motion::POP, rune_motion::tokens::POP);
    }

    #[test]
    fn shape_helpers_return_exact_base_at_defaults_and_scale_otherwise() {
        set_shape_prefs(DEFAULT_CORNERS, RowHeight::Normal);
        for base in [0.0, 5.0, 8.0, 12.0, 14.0, 18.0, 36.0, 44.0, 48.0] {
            assert_eq!(corner(base).to_bits(), base.to_bits());
            assert_eq!(row_height(base).to_bits(), base.to_bits());
        }

        set_shape_prefs(MIN_CORNERS, RowHeight::Compact);
        assert_eq!(corner(Radius::CARD), 0.0);
        assert_eq!(corner(Radius::ROW), 0.0);
        assert_eq!(row_height(Size::ROW), 32.0);
        assert_eq!(row_height(Size::ROW_TALL), 44.0);
        assert_eq!(row_height(Size::SETTINGS_ROW), 40.0);
        assert_eq!(row_height(2.0), 0.0);

        set_shape_prefs(MAX_CORNERS, RowHeight::Roomy);
        assert_eq!(corner(Radius::CARD), 24.0);
        assert_eq!(corner(Radius::ROW), 16.0);
        assert_eq!(row_height(Size::ROW), 42.0);
        assert_eq!(row_height(Size::ROW_TALL), 54.0);
        assert_eq!(row_height(Size::SETTINGS_ROW), 50.0);

        let spawned = std::thread::spawn(shape_prefs).join().unwrap();
        assert_eq!(spawned, (DEFAULT_CORNERS, RowHeight::Normal));
        assert_eq!(shape_prefs(), (MAX_CORNERS, RowHeight::Roomy));
        set_shape_prefs(DEFAULT_CORNERS, RowHeight::Normal);
    }
}
