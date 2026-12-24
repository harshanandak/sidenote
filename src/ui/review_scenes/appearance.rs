//! The corner and row height choices on real pages. A scene sets them on its own `State`, and the
//! app's view applies them on every frame, so the next scene starts from its own choices again.
use super::Scene;
use crate::ui::{State, hex, scene_filters, scene_sidebar};
use sidenote::core::{MAX_CORNERS, MIN_CORNERS, RowHeight};

pub(in crate::ui) const SCENES: &[Scene] = &[
    ("look-shape", |s| hex::settings::scene(s, "look-shape")),
    ("corners-small", |s| home(s, MIN_CORNERS)),
    ("corners-large", |s| home(s, MAX_CORNERS)),
    ("rows-compact", |s| meetings(s, RowHeight::Compact)),
    ("rows-roomy", |s| meetings(s, RowHeight::Roomy)),
];

/// The page of the `home-open` scene, which shows the default corners.
fn home(s: &mut State, corners: u16) {
    hex::scene(s, false);
    scene_filters(s);
    scene_sidebar(s, true);
    s.corners = corners;
}

/// The page of the `list` scene, which shows the default row height.
fn meetings(s: &mut State, height: RowHeight) {
    s.go_meetings();
    s.row_height = height;
}

#[cfg(test)]
mod tests {
    use super::super::calls::tests::{drawn, seed};
    use crate::ui::{isolated_process, kit::tokens::shape_prefs};
    use rune::ElementInfo;
    use sidenote::core::{DEFAULT_CORNERS, RowHeight};
    use std::path::Path;

    /// The render fixtures' settings and one of their made-up meetings.
    fn seed_meeting(state: &Path) {
        const MEETING: &str = "1793955600000-1";
        seed(state);
        let from = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tools/ui-fixtures/screens/meetings")
            .join(MEETING);
        let to = state.parent().unwrap().join("meetings").join(MEETING);
        std::fs::create_dir_all(&to).unwrap();
        for file in std::fs::read_dir(from).unwrap() {
            let file = file.unwrap();
            std::fs::copy(file.path(), to.join(file.file_name())).unwrap();
        }
    }

    fn find<'a>(elements: &'a [ElementInfo], name: &str, starts: &[&str]) -> &'a ElementInfo {
        let mut shown = elements.iter();
        let found = shown.find(|element| {
            let key = element.key.as_deref().unwrap_or_default();
            starts.iter().any(|start| key.starts_with(start))
        });
        found.unwrap_or_else(|| panic!("{name} has none of {starts:?}"))
    }

    #[test]
    fn shape_scenes_draw_their_choice_and_leave_none_behind() {
        const TEST: &str = "ui::review_scenes::appearance::tests::shape_scenes_draw_their_choice_and_leave_none_behind";
        if isolated_process::run("SIDENOTE_SHAPE_SCENES_TEST", TEST, seed_meeting) {
            return;
        }
        for dark in [true, false] {
            let tab = drawn("look-shape", dark);
            find(&tab, "look-shape", &["look-row-corners"]);
            find(&tab, "look-shape", &["look-row-height-group"]);

            let card = |name| {
                let page = drawn(name, dark);
                find(&page, name, &["home-meetings-tile", "home-quiet"]).radius
            };
            assert_eq!(card("corners-small"), 0.0);
            assert_eq!(card("corners-large"), 24.0);

            let row = |name| {
                let page = drawn(name, dark);
                find(&page, name, &["meeting-row-"]).rect[3]
            };
            let (compact, roomy) = (row("rows-compact"), row("rows-roomy"));
            let normal = row("list");
            assert!(compact < normal && normal < roomy);
            assert_eq!(shape_prefs(), (DEFAULT_CORNERS, RowHeight::Normal));
        }
        isolated_process::acknowledge_pass();
    }
}
