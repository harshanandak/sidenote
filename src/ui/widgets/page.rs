//! Shared geometry for reading pages and their headers.
use crate::ui::kit::tokens::Size;
use crate::ui::theme::{PAGE_TITLE, Palette, display};
use rune::{El, col, row};

const SHELL_KEY: &str = "page-shell";
pub(in crate::ui) const COLUMN: f32 = 640.0;
pub(in crate::ui) const RAIL_GAP: f32 = 48.0;
pub(in crate::ui) const WIDE_GUTTER: f32 = Size::PAGE_GUTTER;
pub(in crate::ui) const SIDE_GUTTER: f32 = 16.0;
const STACK_GAP: f32 = 24.0;
pub(in crate::ui) const WIDE_WIDTH: f32 = Size::PAGE_MAX;
pub(in crate::ui) const HOME_COLUMN: f32 = 920.0;
const HOME_FRAME_MAX: f32 = HOME_COLUMN + 2.0 * WIDE_GUTTER;
pub(in crate::ui) const RAIL: f32 = WIDE_WIDTH - 2.0 * WIDE_GUTTER - RAIL_GAP - COLUMN;

/// Whether the measured shell has room for both desktop gutters and the rail.
pub(in crate::ui) fn shell_is_wide() -> bool {
    rune::memo::layout_with(SHELL_KEY, |rect| rect[2] >= WIDE_WIDTH).unwrap_or(false)
}

/// Reserve room for both desktop gutters before moving the rail beside the body.
pub(in crate::ui) fn page_shell(body: El, rail: Option<El>, p: Palette) -> El {
    let wide = rail.is_some() && shell_is_wide();
    let frame = match rail {
        Some(rail) if wide => row()
            .w_full()
            .max_w(WIDE_WIDTH)
            .px(WIDE_GUTTER)
            .gap(RAIL_GAP)
            .items_start()
            .child(body.w_full().w(COLUMN))
            .child(rail.w(RAIL)),
        rail => col()
            .w_full()
            .max_w(COLUMN + 2.0 * SIDE_GUTTER)
            .pl(SIDE_GUTTER)
            .pr(SIDE_GUTTER)
            .gap(STACK_GAP)
            .child(body.w_full())
            .children(rail.map(El::w_full)),
    };
    shell(frame, p)
}

/// Home uses the 920 px reading width and stacks columns when the pane is under 780 px.
pub(in crate::ui) fn home_page_shell(
    narrow: bool,
    body: impl FnOnce(bool) -> El,
    p: Palette,
) -> El {
    home_page_shell_with_outset(narrow, body, p, 0.0)
}

/// [`home_page_shell`] with a body `outset` points wider on each side, for rows whose fill
/// reaches past the text column. The body insets everything else by the same amount.
pub(in crate::ui) fn home_page_shell_with_outset(
    narrow: bool,
    body: impl FnOnce(bool) -> El,
    p: Palette,
    outset: f32,
) -> El {
    let wide = rune::memo::layout_with(SHELL_KEY, |rect| rect[2] >= 780.0).unwrap_or(!narrow);
    let gutter = if wide { Size::PAGE_GUTTER } else { SIDE_GUTTER };
    let frame = col()
        .w_full()
        .max_w(HOME_FRAME_MAX)
        .px(gutter - outset)
        .child(body(wide).w_full());
    shell(frame, p)
}

/// Memory uses the full pane width up to the page maximum, with the narrow gutter under 780 px.
pub(in crate::ui) fn wide_page_shell(narrow: bool, body: El, p: Palette) -> El {
    wide_page_shell_with_outset(narrow, body, p, 0.0)
}

pub(in crate::ui) fn wide_page_shell_with_outset(
    narrow: bool,
    body: El,
    p: Palette,
    outset: f32,
) -> El {
    let wide = rune::memo::layout_with(SHELL_KEY, |rect| rect[2] >= 780.0).unwrap_or(!narrow);
    let gutter = if wide { Size::PAGE_GUTTER } else { SIDE_GUTTER };
    let frame = col()
        .w_full()
        .max_w(Size::PAGE_MAX)
        .px(gutter - outset)
        .child(body.w_full());
    shell(frame, p)
}

fn shell(frame: El, p: Palette) -> El {
    col()
        .key(SHELL_KEY)
        .w_full()
        .items_center()
        .fill(p.bg)
        .child(frame.key("page-frame"))
}

/// A display title above the optional metadata and actions, with room before the body.
pub(in crate::ui) fn screen_header(
    title: El,
    meta: Option<El>,
    actions: Vec<El>,
    p: Palette,
) -> El {
    header(title, meta, actions, [4.0, 8.0, 14.0], 0.0, true, p)
}

/// [`screen_header`] for a non-text container title such as a row, skipping text `.wrap()`.
pub(in crate::ui) fn screen_header_row(
    title: El,
    meta: Option<El>,
    actions: Vec<El>,
    p: Palette,
) -> El {
    header(title, meta, actions, [4.0, 8.0, 14.0], 0.0, false, p)
}

/// [`screen_header`] whose box also owns a leading gutter of `gutter` points.
pub(in crate::ui) fn screen_header_gutter(
    title: El,
    meta: Option<El>,
    actions: Vec<El>,
    gutter: f32,
    p: Palette,
) -> El {
    header(title, meta, actions, [4.0, 8.0, 14.0], gutter, false, p)
}

pub(in crate::ui) fn reading_screen_header(
    title: El,
    meta: Option<El>,
    actions: Vec<El>,
    p: Palette,
) -> El {
    header(title, meta, actions, [4.0, 14.0, 16.0], 0.0, false, p)
}

/// [`reading_screen_header`] whose box also owns a leading gutter of `gutter` points.
pub(in crate::ui) fn reading_screen_header_gutter(
    title: El,
    meta: Option<El>,
    actions: Vec<El>,
    gutter: f32,
    p: Palette,
) -> El {
    header(title, meta, actions, [4.0, 14.0, 16.0], gutter, false, p)
}

pub(in crate::ui) fn home_screen_header(title: El, meta: El, p: Palette) -> El {
    header(
        title,
        Some(meta),
        Vec::new(),
        [4.0, 8.0, 28.0],
        0.0,
        true,
        p,
    )
}

fn header(
    title: El,
    meta: Option<El>,
    actions: Vec<El>,
    [meta_gap, action_gap, body_gap]: [f32; 3],
    leading: f32,
    wrap_title: bool,
    p: Palette,
) -> El {
    let mut title = title.font(display(PAGE_TITLE).lh(32.0)).color(p.ink);
    if wrap_title {
        title = title.wrap();
    }
    let mut stack = col().key("screen-header").pb(body_gap);
    stack = if leading > 0.0 {
        stack.ml(-leading).pl(leading)
    } else {
        stack.w_full()
    };
    stack
        .child(title)
        .children(meta.map(|meta| meta.mt(meta_gap)))
        .children((!actions.is_empty()).then(|| {
            row()
                .mt(action_gap)
                .items_center()
                .flex_wrap()
                .gap(8.0)
                .children(actions)
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{State, nav, theme};
    use rune::{Env, Runtime, el, text, text::TextSystem};

    #[test]
    fn page_shell_matches_op10_geometry() {
        let mut state = State::new();
        state.hex_open = false;
        state.sidebar_open.set(true);
        state.narrow.set(false);
        state.app_w.set(1320.0);
        let view = |_: &State, _: &mut rune::Cx<State>| {
            page_shell(
                el().key("body").h(100.0),
                Some(el().key("rail").h(80.0)),
                theme::palette(false),
            )
        };
        let pane_width = 1320.0 - nav::width(&state);
        let mut rt = Runtime::new(state, view, (pane_width, 400.0), Env::default());
        rt.frame(0.0);
        let rect = |rt: &Runtime<State>, key| rt.presented(key).unwrap().0;
        let frame = rect(&rt, "page-frame");
        let body = rect(&rt, "body");
        let rail = rect(&rt, "rail");
        assert_eq!(
            frame,
            [
                (pane_width - Size::PAGE_MAX) / 2.0,
                0.0,
                Size::PAGE_MAX,
                100.0
            ]
        );
        assert_eq!(body, [frame[0] + Size::PAGE_GUTTER, 0.0, 640.0, 100.0]);
        assert_eq!(rail, [body[0] + 640.0 + 48.0, 0.0, 288.0, 80.0]);
        assert_eq!(frame[0] + frame[2] - (rail[0] + rail[2]), Size::PAGE_GUTTER);

        for (pane_width, rail_y) in [(Size::PAGE_MAX, 0.0), (Size::PAGE_MAX - 1.0, 124.0)] {
            rt.set_viewport((pane_width, 400.0), 1.0);
            rt.update(|s, _| s.app_w.set(pane_width + nav::width(s)));
            rt.settle_all();
            rt.frame(0.0);
            assert_eq!(rect(&rt, "rail")[1], rail_y);
        }

        rt.set_viewport((360.0, 400.0), 1.0);
        rt.update(|s, _| {
            s.app_w.set(360.0);
            s.narrow.set(true);
        });
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(rect(&rt, "body"), [16.0, 0.0, 328.0, 100.0]);
        assert_eq!(rect(&rt, "rail"), [16.0, 124.0, 328.0, 80.0]);
    }

    fn assert_rail_stacks(window_width: f32, slot_width: f32, scale: f32) {
        let view = |&width: &f32, _: &mut rune::Cx<f32>| {
            let shell = page_shell(
                el().key("body").h(100.0),
                Some(el().key("rail").h(80.0)),
                theme::palette(false),
            );
            col().w_full().child(col().w(width).child(shell))
        };
        let viewport = (window_width, 400.0);
        let mut rt = Runtime::new(slot_width, view, viewport, Env::default());
        rt.set_viewport(viewport, scale);
        rt.frame(0.0);
        let body = rt.presented("body").unwrap().0;
        let rail = rt.presented("rail").unwrap().0;
        assert_eq!(rail[1], body[1] + body[3] + STACK_GAP);
        assert_eq!((rail[0], rail[2]), (body[0], body[2]));
    }

    #[test]
    fn page_shell_stacks_rail_in_a_narrow_slot() {
        assert_rail_stacks(1320.0, 900.0, 1.0);
    }

    #[test]
    fn page_shell_stacks_rail_just_below_the_breakpoint() {
        assert_rail_stacks(1244.8, Size::PAGE_MAX - 0.2, 1.25);
    }

    #[test]
    fn header_gaps_match_op41() {
        let view = |&meta: &bool, _: &mut rune::Cx<bool>| {
            let header = screen_header(
                text("Sample page").key("title"),
                meta.then(|| el().key("meta").h(18.0)),
                vec![el().key("first-action").size(72.0, 28.0)],
                theme::palette(false),
            );
            col().child(header).child(el().key("section").h(20.0))
        };
        for width in [640.0, 328.0] {
            let mut rt = Runtime::with_text(
                true,
                view,
                (width, 200.0),
                Env::default(),
                TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
            );
            rt.frame(0.0);
            let rect = |rt: &Runtime<bool>, key| rt.presented(key).unwrap().0;
            let title = rect(&rt, "title");
            let meta = rect(&rt, "meta");
            let action = rect(&rt, "first-action");
            let section = rect(&rt, "section");
            assert_eq!(title[3], 32.0);
            assert_eq!(meta[1] - (title[1] + title[3]), 4.0);
            assert_eq!(action[1] - (meta[1] + meta[3]), 8.0);
            assert_eq!(section[1] - (action[1] + action[3]), 14.0);

            rt.update(|meta, _| *meta = false);
            rt.frame(0.0);
            assert!(rt.find("meta").is_none());
            assert_eq!(rect(&rt, "first-action")[1] - (title[1] + title[3]), 8.0);
        }
    }

    #[test]
    fn screen_header_wraps_long_text_titles() {
        let view = |_: &(), _: &mut rune::Cx<()>| {
            screen_header(
                text("A long sample page title that wraps onto a second line").key("title"),
                None,
                Vec::new(),
                theme::palette(false),
            )
        };
        let mut rt = Runtime::with_text(
            (),
            view,
            (200.0, 200.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.frame(0.0);
        let title = rt.presented("title").unwrap().0;
        assert!(
            title[3] > 32.0,
            "expected wrapped title height > 32, got {}",
            title[3]
        );
    }
}
