//! Shared header layout for note reading pages.
use super::Palette;
use crate::ui::{
    kit::tokens::{Size, Space},
    theme::{PAGE_TITLE, display},
    widgets::{
        reading_screen_header, reading_screen_header_gutter, screen_header_gutter,
        screen_header_row,
    },
};
use rune::{El, col, row, text};

pub(super) fn title_style() -> rune::TextStyle {
    display(PAGE_TITLE)
}

pub(in crate::ui) struct NoteFrame<'a> {
    pub key_prefix: &'a str,
    pub title: &'a str,
    pub back: El,
    pub title_action: El,
    pub align_action_to_top: bool,
    pub back_overhang: Option<f32>,
    pub reading_rhythm: bool,
    pub gutter: f32,
    pub facts: Vec<El>,
    pub tabs: El,
    pub sections: Option<El>,
    pub status: Option<El>,
}

impl NoteFrame<'_> {
    pub(in crate::ui) fn build(self, p: Palette) -> El {
        let key = |part| format!("{}-{part}", self.key_prefix);
        let back = self.back.mt(1.0);
        let action = if self.align_action_to_top {
            self.title_action
        } else {
            self.title_action.self_center()
        };
        let title = text(self.title);
        let mut title_text = if self.key_prefix == "meeting" {
            title.font(title_style().lh(31.0)).label(self.title)
        } else {
            title.font(title_style())
        }
        .color(p.ink)
        .wrap()
        .wrap_anywhere()
        .max_lines(2)
        .key(key("title"))
        .help(self.title)
        .focusable(true)
        .tab_index(-1)
        .grow(1.0)
        .shrink()
        .min_w(0.0);
        if let Some(overhang) = self.back_overhang {
            title_text = title_text.ml(overhang - (Size::NAV + Space::X8));
        }
        let mut title = row()
            .key(key("title-row"))
            .gap(8.0)
            .items_start()
            .child(back)
            .child(title_text)
            .child(action);
        title = match self.back_overhang {
            Some(overhang) => title.ml(-overhang),
            None => title.w_full(),
        };
        let facts = (!self.facts.is_empty()).then(|| {
            row()
                .key(key("facts-row"))
                .w_full()
                .flex_wrap()
                .gaps(2.0, 14.0)
                .items_center()
                .children(self.facts)
        });
        let tabs = row()
            .key(key("view-row"))
            .w_full()
            .flex_wrap()
            .gaps(6.0, 6.0)
            .items_center()
            .child(self.tabs)
            .child(row().key(key("sections-slot")).children(self.sections));
        let controls = col()
            .key(key("controls"))
            .w_full()
            .child(tabs)
            .child(col().key(key("status-slot")).w_full().children(self.status));
        let header = match (self.reading_rhythm, self.back_overhang) {
            (true, Some(overhang)) => {
                reading_screen_header_gutter(title, facts, vec![controls], overhang, p)
            }
            (true, None) => reading_screen_header(title, facts, vec![controls], p),
            (false, Some(overhang)) => {
                screen_header_gutter(title, facts, vec![controls], overhang, p)
            }
            (false, None) => screen_header_row(title, facts, vec![controls], p),
        };
        let outer_extra = self
            .back_overhang
            .map_or(0.0, |overhang| (overhang - self.gutter).max(0.0));
        let mut outer = col()
            .key(key("header"))
            .pl(self.gutter + outer_extra)
            .pr(self.gutter);
        outer = match self.back_overhang {
            Some(_) => outer.ml(-outer_extra),
            None => outer.w_full(),
        };
        outer.child(header)
    }
}

pub(in crate::ui) fn tab_group(p: Palette) -> El {
    crate::ui::kit::segmented::segmented_track(
        Vec::<El>::new(),
        crate::ui::kit::segmented::SegmentedVariant::Regular,
        p,
    )
}

#[cfg(test)]
mod tests {
    use super::NoteFrame;
    use crate::ui::{State, hex, scene_agents, theme, view};
    use rune::{Env, Runtime, el, text::TextSystem};
    use sidenote::core::{Meeting, StateStore};

    #[test]
    fn note_frame_clamps_the_mock_title_and_keeps_the_full_tooltip() {
        const TITLE: &str = "Northwind Board workshop planning: paper prototypes, pilot timeline, pricing questions, courier";
        let mut rt = Runtime::with_text(
            (),
            |_, _| {
                NoteFrame {
                    key_prefix: "note",
                    title: TITLE,
                    back: el().size(30.0, 30.0),
                    title_action: el(),
                    align_action_to_top: false,
                    back_overhang: None,
                    reading_rhythm: false,
                    gutter: 16.0,
                    facts: Vec::new(),
                    tabs: el(),
                    sections: None,
                    status: None,
                }
                .build(theme::palette(false))
            },
            (240.0, 330.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.frame(0.0);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let title = rt
            .elements()
            .into_iter()
            .find(|el| el.key.as_deref() == Some("note-title"))
            .unwrap();
        assert_eq!(title.rect[3], 64.0);
        assert_eq!(title.help.as_deref(), Some(TITLE));
        rt.key(rune::Key::Tab.into());
        rt.frame(0.0);
        assert!(!rt.elements().into_iter().any(|el| el.focused));
        rt.update(|_, tx| tx.focus("note-title", true));
        rt.frame(0.0);
        assert!(
            rt.elements()
                .into_iter()
                .any(|el| el.focused && el.key.as_deref() == Some("note-title"))
        );
    }

    fn meeting_page(
        store: &StateStore,
        meeting: &Meeting,
        width: f32,
        desktop: bool,
    ) -> Runtime<State> {
        let detect = hex::SKIP_INSTALL_DETECT.replace(true);
        let mut state = State::new_in(Some(store.clone()), false);
        hex::SKIP_INSTALL_DETECT.set(detect);
        state.meeting_ui.tabs = false;
        state.sidebar_open.set(desktop);
        state.config.features.projects = false;
        scene_agents(&mut state, &["codex"]);
        state.meetings = vec![meeting.clone()];
        state.selected = Some(meeting.id.clone());
        state.load_saved();
        let mut rt = Runtime::with_text(
            state,
            view,
            (width, 600.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.settle_all();
        rt.frame(0.0);
        rt
    }

    #[test]
    fn meeting_note_frame_matches_the_pinned_desktop_and_phone_rectangles() {
        // Keep this meeting out of the catalog shared by other UI tests.
        let root = tempfile::tempdir().unwrap();
        let store = StateStore::new(root.path().join("state"));
        let id = "1700000001234-337";
        let folder = root.path().join(id);
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(
            folder.join("manifest.json"),
            r#"{"title":"Library open house","status":"complete","created_at_ms":1700000001234,"duration_ms":1320000}"#,
        )
        .unwrap();
        // The English-only chip uses the 18 px SMALL line plus 4 px padding on each side.
        for (stamp, status_height) in [("routed", 0.0), ("english_only", 26.0)] {
            std::fs::write(
                folder.join("english-summary.json"),
                serde_json::json!({
                    "title": "Library open house",
                    "made_by": {"language_passes": stamp},
                    "context": ["Set up the library open house."],
                })
                .to_string(),
            )
            .unwrap();
            let meeting = Meeting::load(&folder).unwrap();
            for (width, desktop) in [(1320.0, true), (390.0, false)] {
                let rt = meeting_page(&store, &meeting, width, desktop);

                let elements = rt.elements();
                let element = |key: &str| {
                    elements
                        .iter()
                        .find(|element| element.key.as_deref() == Some(key))
                        .unwrap_or_else(|| panic!("{width}, {stamp}: missing {key}"))
                };
                let rect = |key: &str| element(key).rect;
                let pane = rect("meeting-pane");
                let (left, content_width, title_y, back_x, title_x) = if desktop {
                    let content_width = 640.0;
                    let left = pane[0] + (pane[2] - content_width) / 2.0;
                    (left, content_width, 48.0, left - 38.0, left)
                } else {
                    let left = pane[0] + 16.0;
                    (left, pane[2] - 32.0, 48.0, left, left + 38.0)
                };
                let more_x = left + content_width - 28.0;
                let view_y = title_y + 31.0 + 4.0 + 20.0 + 14.0;
                let status_y = view_y + 26.0;
                let status = [left, status_y, content_width, status_height];
                let (header_x, header_width) = if desktop {
                    (left - 38.0, content_width + 38.0)
                } else {
                    (pane[0], pane[2])
                };
                let (row_x, row_w) = if desktop {
                    (left - 38.0, content_width + 38.0)
                } else {
                    (left, content_width)
                };

                for (key, expected) in [
                    (
                        "meeting-header",
                        [
                            header_x,
                            48.0,
                            header_width,
                            status_y + status_height + 16.0 - 48.0,
                        ],
                    ),
                    ("meeting-title-row", [row_x, title_y, row_w, 31.0]),
                    ("meeting-back", [back_x, title_y + 1.0, 30.0, 30.0]),
                    (
                        "meeting-title",
                        [title_x, title_y, more_x - title_x - 8.0, 31.0],
                    ),
                    (
                        "meeting-facts-row",
                        [left, title_y + 35.0, content_width, 20.0],
                    ),
                    ("meeting-view-row", [left, view_y, content_width, 26.0]),
                    ("meeting-status-slot", status),
                ] {
                    assert_eq!(rect(key), expected, "{width}, {stamp}: {key}");
                }
                let more_y = title_y + if desktop { (31.0 - 28.0) / 2.0 } else { 0.0 };
                assert_eq!(
                    rect(&format!("more-meeting-{id}-button")),
                    [more_x, more_y, 28.0, 28.0]
                );
                let view = rect("meeting-view");
                assert_eq!((view[0], view[1], view[3]), (left, view_y, 26.0));
                assert!(rt.find("segment1").is_none());
                assert!(rt.find("meeting-view-label-1").is_none());
                let label_width: f32 = [0, 2]
                    .into_iter()
                    .map(|index| rect(&format!("meeting-view-label-{index}"))[2])
                    .sum();
                let view_width = label_width + 2.0 * 20.0 + 4.0 + 1.0;
                assert!((view[2] - view_width).abs() < 0.01, "{width}: {view:?}");

                if status_height > 0.0 {
                    let chip = element("meeting-status");
                    assert_eq!(chip.rect, status);
                    assert_eq!(chip.visible, status);
                } else {
                    assert!(rt.find("meeting-status").is_none());
                }
            }
        }
    }
}
