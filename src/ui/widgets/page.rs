//! Shared geometry for reading pages and their headers.
use crate::ui::{
    State, nav,
    theme::{PAGE_TITLE, Palette, display},
};
use rune::{El, col, row};

const COLUMN: f32 = 640.0;
const RAIL: f32 = 304.0;
const RAIL_GAP: f32 = 48.0;
const WIDE_GUTTER: f32 = 44.0;
const SIDE_GUTTER: f32 = 16.0;
const STACK_GAP: f32 = 24.0;
const WIDE_WIDTH: f32 = COLUMN + RAIL_GAP + RAIL + 2.0 * WIDE_GUTTER;

/// Reserve room for both desktop gutters before moving the rail beside the body.
pub(in crate::ui) fn page_shell(s: &State, body: El, rail: Option<El>, p: Palette) -> El {
    let frame = match rail {
        Some(rail) if s.app_w.get() - nav::width(s) >= WIDE_WIDTH => row()
            .w_full()
            .max_w(WIDE_WIDTH)
            .px(WIDE_GUTTER)
            .gap(RAIL_GAP)
            .items_start()
            .child(body.w(COLUMN))
            .child(rail.w(RAIL)),
        rail => col()
            .w_full()
            .max_w(COLUMN + 2.0 * SIDE_GUTTER)
            .px(SIDE_GUTTER)
            .gap(STACK_GAP)
            .child(body.w_full())
            .children(rail.map(El::w_full)),
    };
    col()
        .key("page-shell")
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
    let title = title.font(display(PAGE_TITLE).lh(32.0)).color(p.ink).wrap();
    col()
        .key("screen-header")
        .w_full()
        .pb(14.0)
        .child(title)
        .children(meta.map(|meta| meta.mt(4.0)))
        .children((!actions.is_empty()).then(|| {
            row()
                .mt(8.0)
                .items_center()
                .flex_wrap()
                .gap(8.0)
                .children(actions)
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme;
    use rune::{Env, Runtime, el, text, text::TextSystem};

    #[test]
    fn page_shell_matches_op10_geometry() {
        let mut state = State::new();
        state.hex_open = false;
        state.sidebar_open.set(true);
        state.narrow.set(false);
        state.app_w.set(1320.0);
        let view = |s: &State, _: &mut rune::Cx<State>| {
            page_shell(
                s,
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
        assert_eq!(frame, [(pane_width - 1080.0) / 2.0, 0.0, 1080.0, 100.0]);
        assert_eq!(body, [frame[0] + 44.0, 0.0, 640.0, 100.0]);
        assert_eq!(rail, [body[0] + 640.0 + 48.0, 0.0, 304.0, 80.0]);
        assert_eq!(frame[0] + frame[2] - (rail[0] + rail[2]), 44.0);

        for (pane_width, rail_y) in [(1080.0, 0.0), (1079.0, 124.0)] {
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
                TextSystem::new(theme::fonts(), (theme::SANS, "Inter")),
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
}
