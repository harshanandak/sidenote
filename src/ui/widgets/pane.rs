//! Shared layout for list pages with an optional detail pane and Ask bar.
use crate::ui::{State, nav::Page, theme::Palette};
use rune::{
    Color, El, Shadow,
    color::{srgb_decode, srgb_encode},
    el,
};

pub(in crate::ui) const PANE_WIDTH: f32 = 372.0;
// Keep the existing split threshold for the usable page width after navigation.
const SPLIT_WIDTH: f32 = 780.0;
pub(in crate::ui) const ORDINARY_ASK_WIDTH: f32 = 640.0;
const ASK_WIDTH: f32 = ORDINARY_ASK_WIDTH;
pub(in crate::ui) const ASK_HEIGHT: f32 = crate::ui::kit::tokens::Size::ASK;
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

/// Whether the current page has opened a detail pane beside or over its list.
pub(in crate::ui) fn pane_open(s: &State) -> bool {
    match s.page() {
        Page::Check => s.finding_panel_target().is_some(),
        Page::Memory => s.memory.panel_target().is_some(),
        Page::Tasks => s.tasks.panel.is_some(),
        _ => false,
    }
}

/// Paint the side pane's tint, left shadow and solid divider.
pub fn pane_edge(pane: El, p: Palette, column: &str) -> El {
    let right = rune::memo::window_layout_with(column, |r| r[0] + r[2]);
    let split = rune::memo::window_layout_with("detail-pane-edge", |r| r[0]);
    let shadow = Shadow {
        x: -16.0,
        y: 0.0,
        blur: 22.0,
        spread: -18.0,
        color: p.shadow,
        inset: false,
    };
    let reach = shadow.blur * 1.5 + 1.0 + shadow.spread - shadow.x;
    let room = split.zip(right).is_some_and(|(x, end)| x - end >= reach);

    // Rune stores colors in linear light, and the design mixes the two fills in sRGB.
    let channel = |bg, sel| srgb_decode(0.8 * srgb_encode(bg) + 0.2 * srgb_encode(sel));
    let tint = Color {
        r: channel(p.bg.r, p.sel.r),
        g: channel(p.bg.g, p.sel.g),
        b: channel(p.bg.b, p.sel.b),
        ..p.bg
    };
    let pane = pane.fill(tint);
    let pane = if room { pane.box_shadow(shadow) } else { pane };
    pane.child(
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
        State,
        check::CheckState,
        memory, nav, tasks,
        theme::{self, palette},
        widgets::{PaneLayout, PaneRect, pane_layout, pane_open, split_geometry},
    };
    use rune::{
        Color, Cx, El, Env, Runtime, Shadow, el,
        render::{KIND_RECT, KIND_SHADOW},
        text::TextSystem,
    };
    use serde_json::json;
    use sidenote::core;
    use std::path::Path;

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
            (1320.0, 948.0, 154.0, 752.0, 640.0),
            (1044.0, 672.0, 16.0, 752.0, 640.0),
            (1024.0, 652.0, 16.0, 752.0, 620.0),
            (1013.0, 641.0, 16.0, 752.0, 609.0),
            (1012.0, 640.0, 16.0, 756.0, 608.0),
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
            (820.0, true, 90.0, 712.0, 640.0),
            (779.0, false, 69.5, 712.0, 640.0),
            (641.0, true, 16.0, 712.0, 609.0),
            (640.0, true, 16.0, 716.0, 608.0),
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

    fn detail_state(page: nav::Page, root: &Path) -> State {
        let mut s = State::new();
        match page {
            nav::Page::Check => {
                s.check_open = true;
                s.check.report_open = true;
                s.check.report = Some(serde_json::from_value(json!({
                    "schema_version": 2, "date": "2026-11-01", "runner": "Synthetic fixture",
                    "prompt_bytes": 0, "elapsed_seconds": 0, "meeting_count": 0, "task_count": 0,
                    "kb": {"revision": "synthetic", "captured_at": "", "path": "", "stale": false},
                    "warnings": [], "memory_updated": false,
                    "findings": [{"id": "demo-finding", "kind": "missing_followup", "severity": "high",
                        "title": "Confirm the date", "explanation": "Synthetic finding", "evidence": []}]
                })).unwrap());
                s.open_finding("demo-finding");
            }
            nav::Page::Memory => {
                s.memory_open = true;
                s.memory.migrated = true;
                s.memory.records.push(serde_json::from_value(json!({
                    "id": "demo-record", "type": "decision", "text": "Synthetic decision", "project": "Demo",
                    "people": [], "sources": [], "first_seen": null, "last_confirmed": null,
                    "status": "active", "basis": "source_supported", "supersedes": null,
                    "updated_at": "2026-11-01T00:00:00Z", "source_fingerprint": "synthetic"
                })).unwrap());
                s.open_record("demo-record");
            }
            nav::Page::Meetings => {
                let id = "1800000000001-1";
                let folder = root.join(id);
                std::fs::create_dir_all(&folder).unwrap();
                std::fs::write(
                    folder.join("english-summary.json"),
                    json!({
                        "title": "Demo meeting",
                        "context": ["Synthetic summary"],
                        "verify": ["Check room capacity."],
                        "todo": [{"task": "Confirm the date"}],
                    })
                    .to_string(),
                )
                .unwrap();
                std::fs::write(
                    folder.join("english-transcript.md"),
                    "[00:00:06.000] Demo (English): Synthetic transcript.\n",
                )
                .unwrap();
                s.meetings = vec![core::Meeting::load(&folder).unwrap()];
                s.selected = Some(id.into());
                s.meeting_ui.side_panel_open = true;
            }
            _ => unreachable!(),
        }
        s
    }

    fn detail_runtime(s: State) -> Runtime<State> {
        s.sidebar_sized.set(true);
        s.app_w.set(1320.0);
        let mut rt = Runtime::with_text(
            s,
            crate::ui::view,
            (1320.0, 820.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.frame(0.0);
        rt
    }

    #[test]
    fn fractional_app_width_reaches_meeting_breakpoints() {
        use crate::ui::{
            meeting,
            widgets::{COLUMN, RAIL, RAIL_GAP, WIDE_GUTTER, WIDE_WIDTH},
        };
        let root = tempfile::tempdir().unwrap();
        let mut rt = detail_runtime(detail_state(nav::Page::Meetings, root.path()));
        rt.update(|s, _| s.sidebar_open.set(true));
        let sidebar = nav::width(&rt.state);
        let strip = COLUMN + 2.0 * WIDE_GUTTER;
        for edge in [strip, WIDE_WIDTH] {
            for width in [sidebar + edge - 0.2, sidebar + edge] {
                rt.set_viewport((width, 820.0), 1.25);
                rt.settle_all();
                rt.frame(0.0);
                assert_eq!(rt.state.app_w.get(), width);
                let has_strip = width >= sidebar + strip;
                let wide = width >= sidebar + WIDE_WIDTH;
                assert_eq!(meeting::strip(&rt.state), has_strip);
                assert_eq!(meeting::wide(&rt.state), wide);
                assert!(
                    !pane_open(&rt.state),
                    "Reading uses its own rail at {width}"
                );

                let elements = rt.elements();
                let visible = |key: &str| {
                    let el = elements
                        .iter()
                        .find(|e| !e.exiting && e.key.as_deref() == Some(key))
                        .unwrap_or_else(|| panic!("missing {key} at {width}"));
                    assert!(
                        el.visible[2] > 0.0 && el.visible[3] > 0.0,
                        "hidden {key} at {width}"
                    );
                    el
                };
                let pane = visible("meeting-pane");
                for (key, text) in [
                    ("meeting-title", "Demo meeting"),
                    ("ctx-0", "Synthetic summary"),
                    ("meeting-next-step-title-0", "Confirm the date"),
                ] {
                    let el = visible(key);
                    assert!(
                        el.path.starts_with(&format!("{}/", pane.path)),
                        "{key} at {width}"
                    );
                    assert_eq!(el.text.as_deref(), Some(text), "{key} at {width}");
                }
                assert_eq!(
                    rt.find("meeting-sections").is_some(),
                    !has_strip,
                    "at {width}"
                );
                assert_eq!(
                    rt.find("section-mark-sec-context").is_some(),
                    has_strip,
                    "at {width}"
                );
                assert_eq!(
                    rt.find("meeting-side-panel-toggle").is_some(),
                    wide,
                    "at {width}"
                );
                let actions = visible("meeting-actions");
                let everyone = visible("meeting-everyone-toggle");
                assert!(
                    everyone.path.starts_with(&format!("{}/", actions.path)),
                    "at {width}"
                );
                let column = if wide {
                    let main = visible("meeting-main").rect;
                    let rail = visible("meeting-tasks-column");
                    assert_eq!(rail.rect[2], RAIL, "at {width}");
                    assert_eq!(rail.rect[0] - main[0] - main[2], RAIL_GAP, "at {width}");
                    rail
                } else {
                    assert!(rt.find("meeting-tasks-column").is_none(), "at {width}");
                    let steps = visible("meeting-next-steps").rect;
                    assert!(actions.rect[1] >= steps[1] + steps[3], "at {width}");
                    visible("meeting-scroll")
                };
                assert!(
                    actions.path.starts_with(&format!("{}/", column.path)),
                    "at {width}"
                );
            }
        }
    }

    #[test]
    fn memory_shadow_stays_out_of_the_reading_column() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = detail_runtime(detail_state(nav::Page::Memory, root.path()));
        rt.update(|s, _| s.sidebar_open.set(false));
        for width in [900.0, 1320.0] {
            rt.set_viewport((width, 820.0), 1.0);
            rt.settle_all();
            rt.frame(0.0);
            let column = rt.presented("memory-top").unwrap().0;
            let edge = rt.presented("detail-pane-edge").unwrap().0;
            assert_eq!((edge[0], edge[2]), (width - 372.0, 1.0));
            let pose = rt.presented_pose("memory-panel").unwrap();
            if width == 900.0 {
                assert_eq!(edge[0] - column[0] - column[2], 16.0);
                assert!(pose.shadows().is_empty());
            } else {
                assert!(edge[0] - column[0] - column[2] >= 32.0);
                let [shadow] = pose.shadows() else {
                    panic!("expected the pane shadow")
                };
                assert_eq!(
                    (shadow.x, shadow.y, shadow.blur, shadow.spread),
                    (-16.0, 0.0, 22.0, -18.0)
                );
            }
        }
    }

    #[test]
    fn split_geometry_uses_the_372_pane() {
        let root = tempfile::tempdir().unwrap();
        for (page, page_key, panel_key) in [
            (nav::Page::Check, "check-pane", "check-panel"),
            (nav::Page::Memory, "memory-pane", "memory-panel"),
        ] {
            let s = detail_state(page, root.path());
            s.sidebar_open.set(true);
            let mut rt = detail_runtime(s);
            let sidebar = nav::width(&rt.state);
            for (width, expected_detail, docked) in [
                (1320.0, 372.0, true),
                (1172.0 + sidebar, 372.0, true),
                (1072.0 + sidebar, 372.0, true),
                (780.0 + sidebar, 372.0, true),
                (779.0 + sidebar, 779.0, true),
                (780.0 + sidebar, 372.0, true),
                (780.0, 372.0, false),
                (779.0, 779.0, false),
                (780.0, 372.0, false),
                (360.0, 360.0, false),
            ] {
                rt.update(|s, _| s.sidebar_open.set(docked));
                rt.set_viewport((width, 820.0), 1.0);
                rt.settle_all();
                rt.frame(0.0);
                let page_rect = rt.presented(page_key).unwrap().0;
                let detail = rt
                    .presented(panel_key)
                    .unwrap_or_else(|| panic!("{panel_key} at {width}"))
                    .0;
                assert_eq!(detail[2], expected_detail, "{panel_key} at {width}");
                assert_eq!(
                    detail[0] + detail[2],
                    page_rect[0] + page_rect[2],
                    "{panel_key} at {width}"
                );
                let divider_key = match page {
                    nav::Page::Check | nav::Page::Memory => Some("detail-pane-edge"),
                    _ => None,
                };
                if let Some(key) = divider_key {
                    let edge = rt.presented(key).map(|pose| pose.0);
                    assert_eq!(
                        edge,
                        (expected_detail == 372.0)
                            .then_some([detail[0], detail[1], 1.0, detail[3]]),
                        "{key} at {width}"
                    );
                }
                if page == nav::Page::Memory {
                    assert!(rt.presented("panel-divider").is_none(), "at {width}");
                }
                if page == nav::Page::Memory && expected_detail == 372.0 {
                    let list = rt.presented("memory-scroll").unwrap().0;
                    let budget = split_geometry(&rt.state, true).0;
                    assert_eq!(list[2], budget, "Memory list at {width}");
                    assert_eq!(list[0] + list[2], detail[0], "Memory divider at {width}");
                }
            }
        }
    }

    #[test]
    fn pane_open_reports_each_detail_pane() {
        let root = tempfile::tempdir().unwrap();
        let mut check = detail_state(nav::Page::Check, root.path());
        assert!(pane_open(&check));
        check.close_finding();
        assert!(!check.check.panel && !pane_open(&check));

        let meeting = detail_state(nav::Page::Meetings, root.path());
        assert!(meeting.page() == nav::Page::Meetings);
        assert_eq!(meeting.current().unwrap().id, "1800000000001-1");
        assert!(!pane_open(&meeting));
        let mut s = detail_state(nav::Page::Memory, root.path());
        s.meetings = meeting.meetings;
        assert!(pane_open(&s));
        s.close_record();
        assert!(!pane_open(&s));
        s.open_record("demo-record");

        s.view = tasks::View::Tasks;
        assert!(!pane_open(&s), "the Memory flag is still set");
        s.open_add();
        assert!(pane_open(&s));
        let t = &mut s.tasks;
        t.items = core::build_tasks(
            &s.meetings,
            &t.pipeline,
            &t.projects,
            &t.overrides,
            &t.checked,
        );
        assert!(s.open_task("1800000000001-1", 0));
        assert!(pane_open(&s));
        s.view = tasks::View::People;
        assert!(!pane_open(&s), "the Tasks flag is still set");
    }

    #[test]
    fn pane_open_follows_the_view_when_a_target_disappears() {
        let root = tempfile::tempdir().unwrap();
        let mut check = detail_runtime(detail_state(nav::Page::Check, root.path()));
        assert!(check.find("check-panel").is_some() && pane_open(&check.state));
        check.update(|s, _| s.check.apply_refresh(CheckState::read_refresh(None)));
        check.frame(0.0);
        assert!(check.state.check.panel && check.find("check-panel").is_none());
        assert!(!pane_open(&check.state));

        let mut memory = detail_runtime(detail_state(nav::Page::Memory, root.path()));
        assert!(memory.find("memory-panel").is_some() && pane_open(&memory.state));
        memory.update(|s, _| {
            s.memory_edit_start("demo-record");
            s.set_memory_view(memory::Tab::Review);
            assert_eq!(s.memory.tab, memory::Tab::All);
            assert!(s.memory.editing);
        });
        memory.frame(0.0);
        assert!(memory.find("memory-panel").is_some() && pane_open(&memory.state));
        memory.update(|s, _| {
            s.cancel_memory_edit();
            s.memory.replace_entries(Default::default());
        });
        memory.frame(0.0);
        assert!(memory.state.memory.panel && memory.find("memory-panel").is_none());
        assert!(!pane_open(&memory.state));
    }

    #[test]
    fn pane_edge_draws_tint_shadow_and_divider() {
        fn view(_: &usize, _: &mut Cx<usize>) -> El {
            let mut p = palette(false);
            p.bg = Color::BLACK;
            p.sel = Color::WHITE;
            let pane = el()
                .key("detail-pane")
                .size(372.0, 120.0)
                .on_press(|hits: &mut usize| *hits += 1);
            el().child(el().key("reading-column").size(0.0, 120.0))
                .child(super::pane_edge(pane, p, "reading-column").absolute(32.0, 0.0))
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
