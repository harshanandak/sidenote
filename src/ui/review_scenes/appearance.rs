use super::Scene;
use crate::ui::hex::settings;

pub(in crate::ui) const SCENES: &[Scene] = &[
    (
        "settings-search-background",
        settings::scene_search_background,
    ),
    ("settings-search-corners", |s| {
        settings::scene_search_row(s, "look-row-corners")
    }),
    ("settings-search-colour", |s| {
        settings::scene_search_row(s, "colour-row-side_bg")
    }),
];
