use super::{El, Kit, Palette, State, Switch, appearance, card, col, highlight, roles, row};
use crate::ui::cards::{self, panel};
use crate::ui::icons;
use crate::ui::kit::{
    list_row::{ListRowState, ListRowVariant, list_row},
    segmented::{SegmentedVariant, segment, segment_label, segmented_track},
    tokens::{Elevation, Radius, Space, corner},
};
use crate::ui::theme::{PAGE_TITLE, title_font_family};
use crate::ui::widgets::{ButtonRole, button};
use rune::{TextStyle, el, text};
use sidenote::core::{
    AppFont, IconLines, MAX_CORNERS, MAX_LINE_HEIGHT_TENTHS, MAX_SIDEBAR_WIDTH,
    MAX_TEXT_SIZE_TENTHS, MIN_LINE_HEIGHT_TENTHS, MIN_SIDEBAR_WIDTH, MIN_TEXT_SIZE_TENTHS,
    MovementMode, RowHeight, TitleFont,
};

const TEXT_SIZE_STEP_TENTHS: u16 = 5;
const LINE_HEIGHT_STEP_TENTHS: u16 = 1;
const CORNERS_STEP: u16 = 2;
const SIDEBAR_WIDTH_STEP: u16 = 4;

/// Every row on this tab, as key, name and hint. Settings search lists the same rows.
pub(super) const ROWS: [(&str, &str, Option<&str>); 10] = [
    ("look-row-app-font", "App font", None),
    ("look-row-title-font", "Title font", None),
    ("look-row-text-size", "Text size", None),
    ("look-row-line-height", "Line height", None),
    ("look-row-corners", "Corners", None),
    ("look-row-row-height", "Row height", None),
    ("look-row-sidebar-width", "Sidebar width", None),
    ("look-row-icon-lines", "Icon lines", None),
    ("look-row-shadows", "Shadows", None),
    (
        "look-row-movement",
        "Movement",
        Some("Off keeps the waves and menus still"),
    ),
];

const APP_FONTS: [(AppFont, &str, &str); 2] = [
    (AppFont::Figtree, "look-app-font-figtree", "Figtree"),
    (AppFont::Inter, "look-app-font-inter", "Inter"),
];

const TITLE_FONTS: [(TitleFont, &str, &str); 3] = [
    (TitleFont::Fraunces, "look-title-font-fraunces", "Fraunces"),
    (TitleFont::Figtree, "look-title-font-figtree", "Figtree"),
    (TitleFont::Inter, "look-title-font-inter", "Inter"),
];

const ROW_HEIGHTS: [(RowHeight, &str, &str); 3] = [
    (RowHeight::Compact, "look-row-height-compact", "Compact"),
    (RowHeight::Normal, "look-row-height-normal", "Normal"),
    (RowHeight::Roomy, "look-row-height-roomy", "Roomy"),
];

const ICON_LINES: [(IconLines, &str, &str); 3] = [
    (IconLines::Thin, "look-icon-lines-thin", "Thin"),
    (IconLines::Regular, "look-icon-lines-regular", "Regular"),
    (IconLines::Bold, "look-icon-lines-bold", "Bold"),
];

const MOVEMENTS: [(MovementMode, &str, &str); 3] = [
    (
        MovementMode::System,
        "look-movement-system",
        appearance::SYSTEM_MODE_LABEL,
    ),
    (MovementMode::On, "look-movement-on", "On"),
    (MovementMode::Off, "look-movement-off", "Off"),
];

fn format_tenths(value: u16) -> String {
    let whole = value / 10;
    let frac = value % 10;
    if frac == 0 {
        format!("{whole}")
    } else {
        format!("{whole}.{frac}")
    }
}

fn preview_card(s: &State, p: Palette) -> El {
    let look = appearance::look_shape(s);
    let title_style = TextStyle::new(PAGE_TITLE, 400.0)
        .family(title_font_family(look.title_font))
        .lh(32.0);
    let body_base = roles::READ.base_style();
    let body_style = roles::apply_text_prefs_to_style(
        body_base,
        look.app_font,
        look.text_size_tenths,
        look.line_height_tenths,
    );
    let generate_label = row()
        .items_center()
        .gap(Space::X6)
        .child(icons::draw_weight(
            icons::AGENTS,
            icons::INLINE,
            p.button_ink,
            look.icon_lines,
        ))
        .child(
            text("Generate notes")
                .font(roles::CONTROL.medium().style())
                .color(p.button_ink),
        );
    let generate_btn = row()
        .key("look-sample-generate")
        .role("button")
        .label("Generate notes preview")
        .items_center()
        .px(Space::X12)
        .py(Space::X6)
        .radius(corner(Radius::ROW))
        .fill(p.button_fill)
        .child(generate_label);
    let share_btn = row()
        .key("look-sample-share")
        .items_center()
        .px(Space::X12)
        .py(Space::X6)
        .radius(corner(Radius::ROW))
        .fill(p.chip)
        .border(Elevation::RING_SPREAD, p.line)
        .child(
            text("Share")
                .font(roles::CONTROL.medium().style())
                .color(p.ink),
        );
    let sidebar_tag = row()
        .key("look-sample-sidebar-row")
        .items_center()
        .gap(Space::X6)
        .px(Space::X10)
        .py(Space::X6)
        .radius(corner(Radius::ROW))
        .fill(p.chip)
        .child(icons::draw_weight(
            icons::HOME,
            icons::INLINE,
            p.soft,
            look.icon_lines,
        ))
        .child(
            text("Clinic pilot")
                .font(roles::SMALL.style())
                .color(p.soft),
        );
    let sample_row = list_row(
        [
            roles::NAME.line("Vendor pilot review", p.ink).grow(1.0),
            roles::META.line("Today", p.faint),
        ],
        ListRowVariant::Regular,
        ListRowState::Selected,
        p,
    )
    .key("look-sample-list-row");
    let mut card = panel(p)
        .key("look-sample-card")
        .w_full()
        .min_w(Space::X0)
        .px(Space::X18)
        .py(Space::X16)
        .gap(Space::X10)
        .child(
            text("Vendor pilot sync")
                .key("look-sample-title")
                .font(title_style)
                .color(p.ink)
                .wrap(),
        )
        .child(
            text("Pilot price stays at the current rate until March, then both sides review it.")
                .key("look-sample-body")
                .font(body_style)
                .color(p.soft)
                .wrap(),
        )
        .child(
            row()
                .w_full()
                .min_w(Space::X0)
                .flex_wrap()
                .items_center()
                .gap(Space::X8)
                .child(generate_btn)
                .child(share_btn)
                .child(sidebar_tag),
        );
    card = card.child(sample_row);
    if look.shadows_enabled {
        for shadow in Elevation::card(p.line, p.shadow) {
            card = card.box_shadow(shadow);
        }
    }
    card
}

fn setting_row(s: &State, key: &'static str, control: El, p: Palette) -> El {
    let (_, title, hint) = ROWS
        .into_iter()
        .find(|(row, _, _)| *row == key)
        .expect("every row is in ROWS");
    let copy =
        cards::settings_copy(title, p).children(hint.map(|hint| roles::META.wrap(hint, p.soft)));
    cards::settings_row(hint.is_some())
        .key(key)
        .fill(highlight(s, key, p))
        .child(copy)
        .child(control)
}

/// One choice from a short list, with the current one marked.
pub(super) fn choice_buttons<T: Copy + Eq + 'static>(
    group_key: &'static str,
    group_label: &'static str,
    options: &[(T, &'static str, &'static str)],
    current: T,
    p: Palette,
    on_pick: fn(&mut State, T),
) -> El {
    let variant = SegmentedVariant::Regular;
    let segments = options
        .iter()
        .enumerate()
        .map(|(index, &(value, key, label))| {
            let selected = current == value;
            segment(
                group_key,
                segment_label(label, selected, variant, p),
                None,
                selected,
                variant,
                p,
            )
            .key(key)
            .label(label)
            .position_in_set(index + 1, options.len())
            .focus_selected(selected)
            .focus_ring(2.0, 1.0, p.accent)
            .hover(p.button_hover)
            .on_press(move |s: &mut State| on_pick(s, value))
        });
    segmented_track(segments, variant, p)
        .key(group_key)
        .label(group_label)
}

fn choice_menu<T: Copy + Eq + 'static>(
    s: &State,
    key: &'static str,
    name: &'static str,
    choices: &'static [(T, &'static str, &'static str)],
    current: T,
    pick: fn(&mut State, T),
) -> super::Select {
    let labels: Vec<_> = choices.iter().map(|choice| choice.2).collect();
    let selected = choices
        .iter()
        .find(|choice| choice.0 == current)
        .map(|choice| choice.2);
    super::work_select(s, key, name, &labels, selected).on_choose(
        move |s: &mut State, value: &str, _| {
            s.hex.select_open = None;
            if let Some(choice) = choices.iter().find(|choice| choice.2 == value) {
                pick(s, choice.0);
            }
        },
    )
}

/// Minus and plus around a value. `setting` names both buttons for screen readers and their keys.
fn stepper(
    setting: &str,
    display_value: String,
    p: Palette,
    on_minus: fn(&mut State),
    on_plus: fn(&mut State),
) -> El {
    let key = |part: &str| format!("look-{}-{part}", setting.replace(' ', "-"));
    row()
        .items_center()
        .gap(Space::X8)
        .child(
            button("-", &key("minus"), ButtonRole::Secondary, p)
                .label(format!("Decrease {setting}"))
                .on_press(on_minus),
        )
        .child(
            text(display_value)
                .key(key("value"))
                .font(roles::CONTROL.medium().style())
                .color(p.ink),
        )
        .child(
            button("+", &key("plus"), ButtonRole::Secondary, p)
                .label(format!("Increase {setting}"))
                .on_press(on_plus),
        )
}

fn group_card(title: &'static str, rows: Vec<El>, p: Palette) -> El {
    card(title, col().w_full().children(rows), p).key(title)
}

fn pick_app_font(s: &mut State, font: AppFont) {
    let mut look = appearance::look_shape(s);
    look.app_font = font;
    appearance::set_look_shape(s, look);
}

fn pick_title_font(s: &mut State, font: TitleFont) {
    let mut look = appearance::look_shape(s);
    look.title_font = font;
    appearance::set_look_shape(s, look);
}

fn pick_row_height(s: &mut State, height: RowHeight) {
    let mut look = appearance::look_shape(s);
    look.row_height = height;
    appearance::set_look_shape(s, look);
}

fn step_corners(s: &mut State, grow: bool) {
    let mut look = appearance::look_shape(s);
    look.corners = if grow {
        (look.corners + CORNERS_STEP).min(MAX_CORNERS)
    } else {
        look.corners.saturating_sub(CORNERS_STEP)
    };
    appearance::set_look_shape(s, look);
}

fn pick_icon_lines(s: &mut State, lines: IconLines) {
    let mut look = appearance::look_shape(s);
    look.icon_lines = lines;
    appearance::set_look_shape(s, look);
}

fn pick_movement(s: &mut State, mode: MovementMode) {
    let mut look = appearance::look_shape(s);
    look.movement_mode = mode;
    appearance::set_look_shape(s, look);
}

fn toggle_shadows(s: &mut State) {
    let mut look = appearance::look_shape(s);
    look.shadows_enabled = !look.shadows_enabled;
    appearance::set_look_shape(s, look);
}

fn step_text_size(s: &mut State, grow: bool) {
    let mut look = appearance::look_shape(s);
    look.text_size_tenths = if grow {
        (look.text_size_tenths + TEXT_SIZE_STEP_TENTHS).min(MAX_TEXT_SIZE_TENTHS)
    } else {
        look.text_size_tenths
            .saturating_sub(TEXT_SIZE_STEP_TENTHS)
            .max(MIN_TEXT_SIZE_TENTHS)
    };
    appearance::set_look_shape(s, look);
}

fn step_line_height(s: &mut State, grow: bool) {
    let mut look = appearance::look_shape(s);
    look.line_height_tenths = if grow {
        (look.line_height_tenths + LINE_HEIGHT_STEP_TENTHS).min(MAX_LINE_HEIGHT_TENTHS)
    } else {
        look.line_height_tenths
            .saturating_sub(LINE_HEIGHT_STEP_TENTHS)
            .max(MIN_LINE_HEIGHT_TENTHS)
    };
    appearance::set_look_shape(s, look);
}

fn step_sidebar_width(s: &mut State, grow: bool) {
    let mut look = appearance::look_shape(s);
    look.sidebar_width = if grow {
        (look.sidebar_width + SIDEBAR_WIDTH_STEP).min(MAX_SIDEBAR_WIDTH)
    } else {
        look.sidebar_width
            .saturating_sub(SIDEBAR_WIDTH_STEP)
            .max(MIN_SIDEBAR_WIDTH)
    };
    appearance::set_look_shape(s, look);
}

pub(super) fn tab(s: &State, k: &Kit, p: Palette, layer: &mut Vec<El>) -> El {
    let look = appearance::look_shape(s);
    let is_default = look == appearance::LookShape::default();

    let text_card = group_card(
        "Text",
        vec![
            setting_row(
                s,
                "look-row-app-font",
                super::fit_select(
                    s,
                    choice_menu(
                        s,
                        "look-app-font-group",
                        "App font",
                        &APP_FONTS,
                        look.app_font,
                        pick_app_font,
                    ),
                    k,
                    p,
                    layer,
                ),
                p,
            ),
            setting_row(
                s,
                "look-row-title-font",
                super::fit_select(
                    s,
                    choice_menu(
                        s,
                        "look-title-font-group",
                        "Title font",
                        &TITLE_FONTS,
                        look.title_font,
                        pick_title_font,
                    ),
                    k,
                    p,
                    layer,
                ),
                p,
            ),
            setting_row(
                s,
                "look-row-text-size",
                stepper(
                    "text size",
                    format_tenths(look.text_size_tenths),
                    p,
                    |s| step_text_size(s, false),
                    |s| step_text_size(s, true),
                ),
                p,
            ),
            setting_row(
                s,
                "look-row-line-height",
                stepper(
                    "line height",
                    format_tenths(look.line_height_tenths),
                    p,
                    |s| step_line_height(s, false),
                    |s| step_line_height(s, true),
                ),
                p,
            ),
        ],
        p,
    );

    let shape_card = group_card(
        "Shape",
        vec![
            setting_row(
                s,
                "look-row-corners",
                stepper(
                    "corners",
                    look.corners.to_string(),
                    p,
                    |s| step_corners(s, false),
                    |s| step_corners(s, true),
                ),
                p,
            ),
            setting_row(
                s,
                "look-row-row-height",
                choice_buttons(
                    "look-row-height-group",
                    "Row height",
                    &ROW_HEIGHTS,
                    look.row_height,
                    p,
                    pick_row_height,
                ),
                p,
            ),
            setting_row(
                s,
                "look-row-sidebar-width",
                stepper(
                    "sidebar width",
                    look.sidebar_width.to_string(),
                    p,
                    |s| step_sidebar_width(s, false),
                    |s| step_sidebar_width(s, true),
                ),
                p,
            ),
            setting_row(
                s,
                "look-row-icon-lines",
                choice_buttons(
                    "look-icon-lines-group",
                    "Icon lines",
                    &ICON_LINES,
                    look.icon_lines,
                    p,
                    pick_icon_lines,
                ),
                p,
            ),
            setting_row(
                s,
                "look-row-shadows",
                Switch::new(look.shadows_enabled)
                    .label("Shadows")
                    .hide_label()
                    .on_toggle(toggle_shadows)
                    .build(k)
                    .key("look-shadows-switch"),
                p,
            ),
        ],
        p,
    );

    let motion_card = group_card(
        "Motion",
        vec![setting_row(
            s,
            "look-row-movement",
            super::fit_select(
                s,
                choice_menu(
                    s,
                    "look-movement-group",
                    "Movement",
                    &MOVEMENTS,
                    look.movement_mode,
                    pick_movement,
                ),
                k,
                p,
                layer,
            ),
            p,
        )],
        p,
    );

    let reset_row = row()
        .mt(Space::X16)
        .w_full()
        .min_w(Space::X0)
        .px(Space::X4)
        .child(
            button("Reset text and shape", "look-reset", ButtonRole::Ghost, p).on_press(
                |s: &mut State| {
                    appearance::reset_look_shape(s);
                },
            ),
        );

    col()
        .key("sidenote-look-shape-tab")
        .w_full()
        .min_w(Space::X0)
        .mt(Space::X14)
        .children(appearance::save_failed_alert(s, p).map(|alert| alert.mb(Space::X14)))
        .child(preview_card(s, p))
        .child(text_card)
        .child(shape_card)
        .child(motion_card)
        .children((!is_default).then_some(reset_row))
        .child(el().h(Space::X4).a11y_hidden())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{page_palette, theme};
    use rune::{Cx, Env, Runtime, text::TextSystem};
    use sidenote::core::{MIN_CORNERS, UiPrefs};

    fn test_state() -> (tempfile::TempDir, State) {
        let dir = tempfile::tempdir().unwrap();
        let store = sidenote::core::StateStore::new(dir.path().to_path_buf());
        let mut s = State::new_in(Some(store), false);
        appearance::load(&mut s);
        (dir, s)
    }

    fn text_system() -> TextSystem {
        TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable"))
    }

    #[test]
    fn the_current_choice_is_marked_and_the_mark_moves() {
        let (_dir, s) = test_state();
        let mut rt = Runtime::with_text(
            s,
            |st: &State, _: &mut Cx<State>| {
                let p = page_palette(st, false);
                let mut layer = Vec::new();
                col()
                    .child(tab(st, &theme::kit(&p), p, &mut layer))
                    .children(layer)
            },
            (1280.0, 1200.0),
            Env::default(),
            text_system(),
        );
        for current in [AppFont::Figtree, AppFont::Inter] {
            rt.update(|s, _| {
                pick_app_font(s, current);
                s.hex.select_open = Some("look-app-font-group".into());
            });
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            for (font, key, label) in APP_FONTS {
                let item = rt
                    .elements()
                    .into_iter()
                    .find(|e| {
                        e.key.as_deref().is_some_and(|k| k.starts_with("option"))
                            && e.label.as_deref() == Some(label)
                    })
                    .expect(key);
                assert_eq!(item.item_selected, font == current, "{key}");
            }
        }
    }

    #[test]
    fn defaults_match_existing_central_values() {
        let (_dir, s) = test_state();
        let base_read = roles::READ.style();
        let applied = roles::apply_text_prefs_to_style(
            base_read,
            s.app_font,
            s.text_size_tenths,
            s.line_height_tenths,
        );
        assert_eq!(applied.size, base_read.size);
        assert_eq!(applied.line_height, base_read.line_height);
        assert_eq!(applied.weight, base_read.weight);
        assert!(matches!(
            title_font_family(s.title_font),
            rune::Family::Named("Fraunces")
        ));
        assert!(s.shadows_enabled);
        assert_eq!(s.corners, sidenote::core::DEFAULT_CORNERS);
        assert_eq!(s.row_height, RowHeight::Normal);
        assert_eq!(s.sidebar_width, sidenote::core::DEFAULT_SIDEBAR_WIDTH);
        assert_ne!(page_palette(&s, false).shadow, rune::Color::TRANSPARENT);
        assert_eq!(s.movement_mode, MovementMode::System);
        assert!(!s.movement_mode.is_reduced(false));
        assert!(s.movement_mode.is_reduced(true));
    }

    #[test]
    fn changes_persist_undo_reset_and_update_central_points() {
        let (dir, mut s) = test_state();
        pick_app_font(&mut s, AppFont::Inter);
        pick_title_font(&mut s, TitleFont::Figtree);
        step_text_size(&mut s, true);
        step_line_height(&mut s, true);
        step_corners(&mut s, true);
        pick_row_height(&mut s, RowHeight::Roomy);
        step_sidebar_width(&mut s, true);
        pick_icon_lines(&mut s, IconLines::Bold);
        toggle_shadows(&mut s);
        pick_movement(&mut s, MovementMode::Off);

        assert_eq!(s.app_font, AppFont::Inter);
        assert_eq!(s.title_font, TitleFont::Figtree);
        assert_eq!(s.text_size_tenths, 140);
        assert_eq!(s.line_height_tenths, 17);
        assert_eq!(s.corners, 14);
        assert_eq!(s.row_height, RowHeight::Roomy);
        assert_eq!(s.sidebar_width, 208);
        assert_eq!(s.icon_lines, IconLines::Bold);
        assert!(!s.shadows_enabled);
        assert_eq!(s.movement_mode, MovementMode::Off);
        assert_eq!(page_palette(&s, false).shadow, rune::Color::TRANSPARENT);
        assert!(s.movement_mode.is_reduced(false));
        assert_eq!(roles::text_prefs(), (AppFont::Inter, 140, 17));
        assert_eq!(
            crate::ui::kit::tokens::shape_prefs(),
            (14, RowHeight::Roomy)
        );
        assert_eq!(theme::active_title_font(), TitleFont::Figtree);
        assert_eq!(icons::active_icon_weight(), icons::IconWeight::Bold);

        let reloaded = UiPrefs::load(dir.path());
        assert_eq!(reloaded.app_font, AppFont::Inter);
        assert_eq!(reloaded.title_font, TitleFont::Figtree);
        assert_eq!(reloaded.text_size_tenths, 140);
        assert_eq!(reloaded.line_height_tenths, 17);
        assert_eq!(reloaded.corners, 14);
        assert_eq!(reloaded.row_height, RowHeight::Roomy);
        assert_eq!(reloaded.sidebar_width, 208);
        assert_eq!(reloaded.icon_lines, IconLines::Bold);
        assert!(!reloaded.shadows_enabled);
        assert_eq!(reloaded.movement_mode, MovementMode::Off);

        assert!(appearance::undo(&mut s));
        assert_eq!(s.movement_mode, MovementMode::System);

        assert!(appearance::reset_look_shape(&mut s));
        assert_eq!(appearance::look_shape(&s), appearance::LookShape::default());
        assert!(appearance::undo(&mut s));
        assert_eq!(s.app_font, AppFont::Inter);
        assert_eq!(s.title_font, TitleFont::Figtree);
        assert_eq!(s.text_size_tenths, 140);
        assert_eq!(s.line_height_tenths, 17);
        assert_eq!(s.corners, 14);
        assert_eq!(s.row_height, RowHeight::Roomy);
        assert_eq!(s.sidebar_width, 208);
        assert_eq!(s.icon_lines, IconLines::Bold);
        assert!(!s.shadows_enabled);
        assert_eq!(s.movement_mode, MovementMode::System);
    }

    #[test]
    fn every_text_and_icon_choice_refreshes_cached_pages() {
        let (_dir, mut s) = test_state();
        let p = theme::palette(false);
        let start = appearance::look_shape(&s);
        let before = theme::palette_epoch(&p);
        for change in [
            |look: &mut appearance::LookShape| look.app_font = AppFont::Inter,
            |look: &mut appearance::LookShape| look.title_font = TitleFont::Figtree,
            |look: &mut appearance::LookShape| look.text_size_tenths = MAX_TEXT_SIZE_TENTHS,
            |look: &mut appearance::LookShape| look.line_height_tenths = MAX_LINE_HEIGHT_TENTHS,
            |look: &mut appearance::LookShape| look.icon_lines = IconLines::Bold,
            |look: &mut appearance::LookShape| look.corners = MAX_CORNERS,
            |look: &mut appearance::LookShape| look.row_height = RowHeight::Roomy,
        ] {
            let mut look = start;
            change(&mut look);
            assert!(appearance::set_look_shape(&mut s, look));
            assert_ne!(theme::palette_epoch(&p), before);
            assert!(appearance::set_look_shape(&mut s, start));
            assert_eq!(theme::palette_epoch(&p), before);
        }
    }

    #[test]
    fn stepper_buttons_name_the_setting_they_change() {
        let mut rt = Runtime::with_text(
            (),
            |_: &(), _: &mut Cx<()>| {
                let p = theme::palette(false);
                col().child(stepper("text size", "13.5".into(), p, |_| {}, |_| {}))
            },
            (240.0, 80.0),
            Env::default(),
            text_system(),
        );
        rt.frame(0.0);
        let elements = rt.elements();
        for (key, label) in [
            ("look-text-size-minus", "Decrease text size"),
            ("look-text-size-plus", "Increase text size"),
        ] {
            let button = elements
                .iter()
                .find(|e| e.key.as_deref() == Some(key))
                .expect(key);
            assert_eq!(button.label.as_deref(), Some(label));
        }
    }

    #[test]
    fn text_and_line_height_steps_clamp_at_their_bounds() {
        let (_dir, mut s) = test_state();
        s.text_size_tenths = MAX_TEXT_SIZE_TENTHS;
        s.line_height_tenths = MAX_LINE_HEIGHT_TENTHS;
        s.corners = MAX_CORNERS;
        s.sidebar_width = MAX_SIDEBAR_WIDTH;
        step_text_size(&mut s, true);
        step_line_height(&mut s, true);
        step_corners(&mut s, true);
        step_sidebar_width(&mut s, true);
        assert_eq!(s.text_size_tenths, MAX_TEXT_SIZE_TENTHS);
        assert_eq!(s.line_height_tenths, MAX_LINE_HEIGHT_TENTHS);
        assert_eq!(s.corners, MAX_CORNERS);
        assert_eq!(s.sidebar_width, MAX_SIDEBAR_WIDTH);

        s.text_size_tenths = MIN_TEXT_SIZE_TENTHS;
        s.line_height_tenths = MIN_LINE_HEIGHT_TENTHS;
        s.corners = MIN_CORNERS;
        s.sidebar_width = MIN_SIDEBAR_WIDTH;
        step_text_size(&mut s, false);
        step_line_height(&mut s, false);
        step_corners(&mut s, false);
        step_sidebar_width(&mut s, false);
        assert_eq!(s.text_size_tenths, MIN_TEXT_SIZE_TENTHS);
        assert_eq!(s.line_height_tenths, MIN_LINE_HEIGHT_TENTHS);
        assert_eq!(s.corners, MIN_CORNERS);
        assert_eq!(s.sidebar_width, MIN_SIDEBAR_WIDTH);
    }

    #[test]
    fn sample_follows_settings_and_tab_fits_narrow_and_wide_windows() {
        let changed = roles::apply_text_prefs_to_style(
            roles::READ.style(),
            AppFont::Inter,
            MAX_TEXT_SIZE_TENTHS,
            MAX_LINE_HEIGHT_TENTHS,
        );
        assert!(changed.size > roles::READ.size);
        assert!(changed.line_height > roles::READ.lh);
        assert!(matches!(
            title_font_family(TitleFont::Figtree),
            rune::Family::Named("Figtree")
        ));
        assert!(matches!(
            title_font_family(TitleFont::Inter),
            rune::Family::Named("Inter Variable")
        ));

        for (width, dark) in [
            (390.0, false),
            (390.0, true),
            (1280.0, false),
            (1280.0, true),
        ] {
            let (_dir, mut s) = test_state();
            let mut look = appearance::look_shape(&s);
            look.text_size_tenths = MAX_TEXT_SIZE_TENTHS;
            look.line_height_tenths = MAX_LINE_HEIGHT_TENTHS;
            look.app_font = AppFont::Inter;
            look.title_font = TitleFont::Figtree;
            look.icon_lines = IconLines::Bold;
            assert!(appearance::set_look_shape(&mut s, look));
            s.theme_mode = if dark {
                sidenote::core::ThemeMode::Dark
            } else {
                sidenote::core::ThemeMode::Light
            };
            let mut rt = Runtime::with_text(
                s,
                |st: &State, _cx: &mut Cx<State>| {
                    let dark = st.theme_mode.is_dark(false);
                    let p = page_palette(st, dark);
                    let k = theme::kit(&p);
                    tab(st, &k, p, &mut Vec::new())
                },
                (width, 1200.0),
                Env::default(),
                text_system(),
            );
            rt.frame(0.0);
            assert!(
                rt.presented("look-sample-share").unwrap().0[1]
                    < rt.presented("look-sample-list-row").unwrap().0[1]
            );
            for key in [
                "look-app-font-group-trigger",
                "look-title-font-group-trigger",
                "look-movement-group-trigger",
            ] {
                assert!(rt.presented(key).is_some(), "{key}");
            }
            let preview = rt.presented("look-sample-card").unwrap().0;
            let title = rt.presented("look-sample-title").unwrap().0;
            let cards = ["look-sample-card", "Text", "Shape", "Motion"]
                .map(|key| rt.presented(key).expect(key).0);
            for pair in cards.windows(2) {
                let gap = pair[1][1] - (pair[0][1] + pair[0][3]);
                assert!((gap - Space::X16).abs() <= 1.0, "{gap}");
            }
            assert!((title[0] - preview[0] - Space::X18).abs() <= 1.0);
            let root = rt.presented("sidenote-look-shape-tab").expect("tab").0;
            assert!(
                root[0] + root[2] <= width + 0.5,
                "tab overflows {width} dark={dark}: {root:?}"
            );
            for key in [
                "look-sample-card",
                "look-sample-list-row",
                "look-row-app-font",
                "look-row-title-font",
                "look-row-text-size",
                "look-row-line-height",
                "look-row-corners",
                "look-row-row-height",
                "look-row-sidebar-width",
                "look-row-icon-lines",
                "look-row-shadows",
                "look-row-movement",
            ] {
                let rect = rt.presented(key).expect(key).0;
                assert!(
                    rect[0] + rect[2] <= width + 0.5,
                    "{key} overflows {width} dark={dark}: {rect:?}"
                );
            }
            if width == 1280.0 {
                let body = rt.presented("look-sample-body").expect("sample body").0;
                assert!(
                    body[3] < 45.0,
                    "sample body applies the text preferences more than once: {body:?}"
                );
            }
        }
    }

    #[test]
    fn preview_card_and_list_row_follow_corners_and_row_height() {
        use crate::ui::kit::{
            avatar::avatar,
            button::{ButtonVariant, button},
            nav_item::{NavItemState, ROW_H as NAV_ROW_H, nav_item},
            switch::switch,
            tokens::{Radius, Size, set_shape_prefs},
        };
        use sidenote::core::DEFAULT_CORNERS;

        fn view(st: &State, _: &mut Cx<State>) -> El {
            let dark = st.theme_mode.is_dark(false);
            let p = page_palette(st, dark);
            set_shape_prefs(st.corners, st.row_height);
            col()
                .child(preview_card(st, p))
                .child(avatar("AL", p).key("probe-avatar"))
                .child(switch(true, p).key("probe-switch"))
                .child(button("Save", ButtonVariant::Neutral, p).key("probe-button"))
                .child(nav_item("Home", None, None, NavItemState::Rest, false, p).key("probe-nav"))
        }

        for dark in [false, true] {
            for (corners, row_height, card_r, row_h) in [
                (MIN_CORNERS, RowHeight::Compact, 0.0, Size::ROW - 4.0),
                (DEFAULT_CORNERS, RowHeight::Normal, Radius::CARD, Size::ROW),
                (MAX_CORNERS, RowHeight::Roomy, 24.0, Size::ROW + 6.0),
            ] {
                let (_dir, mut s) = test_state();
                let mut look = appearance::look_shape(&s);
                look.corners = corners;
                look.row_height = row_height;
                appearance::set_look_shape(&mut s, look);
                assert!(!s.theme_choice_save_failed);
                assert_eq!((s.corners, s.row_height), (corners, row_height));
                s.theme_mode = if dark {
                    sidenote::core::ThemeMode::Dark
                } else {
                    sidenote::core::ThemeMode::Light
                };
                let mut rt =
                    Runtime::with_text(s, view, (1280.0, 900.0), Env::default(), text_system());
                rt.frame(0.0);
                let els = rt.elements();
                let find = |k: &str| els.iter().find(|e| e.key.as_deref() == Some(k)).expect(k);
                assert_eq!(find("look-sample-card").radius, card_r, "dark={dark}");
                assert_eq!(find("look-sample-list-row").rect[3], row_h, "dark={dark}");
                assert_eq!(find("probe-avatar").radius, Radius::PILL, "dark={dark}");
                assert_eq!(find("probe-switch").radius, Radius::SWITCH, "dark={dark}");
                assert_eq!(find("probe-button").radius, Radius::BUTTON, "dark={dark}");
                assert_eq!(find("probe-nav").rect[3], NAV_ROW_H, "dark={dark}");
            }
        }
        set_shape_prefs(DEFAULT_CORNERS, RowHeight::Normal);
    }

    #[test]
    fn largest_text_size_fits_inside_compact_row() {
        use crate::ui::kit::tokens::Size;
        use crate::ui::kit::tokens::row_height;
        use crate::ui::kit::tokens::set_shape_prefs;
        use sidenote::core::DEFAULT_CORNERS;

        set_shape_prefs(DEFAULT_CORNERS, RowHeight::Compact);
        let scaled = roles::apply_text_prefs_to_style(
            roles::NAME.base_style(),
            AppFont::Figtree,
            MAX_TEXT_SIZE_TENTHS,
            sidenote::core::DEFAULT_LINE_HEIGHT_TENTHS,
        );
        assert!(scaled.line_height <= row_height(Size::ROW));
        set_shape_prefs(DEFAULT_CORNERS, RowHeight::Normal);
    }
}
