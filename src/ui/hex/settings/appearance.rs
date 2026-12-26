use super::{
    El, Kit, Palette, State, TextEdit, TextInput, Tx, UiPrefs, col, highlight, panel, roles, row,
    row_field_kit,
};
use crate::ui::icons;
use crate::ui::kit::tokens::{Size, Space, corner};
use crate::ui::theme::{
    ColourToken, MIN_READABLE_ACCENT_CONTRAST, accent_color, base_accent_rgb, format_hex_accent,
    palette_for, palette_for_overrides, parse_hex_accent, sidebar_palette_for,
    sidebar_palette_for_overrides, text_contrast_ratio, token_rgb,
};
use crate::ui::widgets::{ButtonDisabled, ButtonRole, button};
use rune::{Key, KeyEvent, Mods, el};
use sidenote::core::{
    AppFont, DEFAULT_CORNERS, DEFAULT_LINE_HEIGHT_TENTHS, DEFAULT_SIDEBAR_WIDTH,
    DEFAULT_TEXT_SIZE_TENTHS, DarkTheme, IconLines, LightTheme, MovementMode, RowHeight, ThemeMode,
    TitleFont,
    theme_file::{self, ThemeColours, ThemeFile},
};
use std::collections::BTreeMap;

pub enum ThemeFileMsg {
    Opened(Result<Option<ThemeFile>, String>),
    Saved(Result<Option<()>, String>),
}

pub(super) const fn system_mode_label(windows: bool) -> &'static str {
    if windows {
        "Match Windows"
    } else {
        "Match system"
    }
}

pub(super) const SYSTEM_MODE_LABEL: &str = system_mode_label(cfg!(windows));

const MODES: [(ThemeMode, &str, &str); 3] = [
    (ThemeMode::Light, "theme-mode-light", "Light"),
    (ThemeMode::Dark, "theme-mode-dark", "Dark"),
    (ThemeMode::System, "theme-mode-system", SYSTEM_MODE_LABEL),
];

const LIGHT_THEMES: [(LightTheme, &str, &str); 5] = [
    (LightTheme::Olive, "theme-light-olive", "Olive"),
    (
        LightTheme::OliveSoft,
        "theme-light-olive-soft",
        "Olive soft",
    ),
    (LightTheme::Sage, "theme-light-sage", "Sage"),
    (LightTheme::Lime, "theme-light-lime", "Lime"),
    (LightTheme::Rose, "theme-light-rose", "Rose"),
];

const DARK_THEMES: [(DarkTheme, &str, &str); 5] = [
    (
        DarkTheme::OliveCharcoal,
        "theme-dark-olive-charcoal",
        "Olive charcoal",
    ),
    (
        DarkTheme::OliveLayers,
        "theme-dark-olive-layers",
        "Olive layers",
    ),
    (DarkTheme::Charcoal, "theme-dark-charcoal", "Charcoal"),
    (DarkTheme::Lime, "theme-dark-lime", "Lime"),
    (DarkTheme::Rose, "theme-dark-rose", "Rose"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Choice<T> {
    BuiltIn(T),
    MyTheme,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct LookShape {
    pub(super) app_font: AppFont,
    pub(super) title_font: TitleFont,
    pub(super) text_size_tenths: u16,
    pub(super) line_height_tenths: u16,
    pub(super) corners: u16,
    pub(super) row_height: RowHeight,
    pub(super) sidebar_width: u16,
    pub(super) icon_lines: IconLines,
    pub(super) shadows_enabled: bool,
    pub(super) movement_mode: MovementMode,
}

impl Default for LookShape {
    fn default() -> Self {
        Self {
            app_font: AppFont::default(),
            title_font: TitleFont::default(),
            text_size_tenths: DEFAULT_TEXT_SIZE_TENTHS,
            line_height_tenths: DEFAULT_LINE_HEIGHT_TENTHS,
            corners: DEFAULT_CORNERS,
            row_height: RowHeight::default(),
            sidebar_width: DEFAULT_SIDEBAR_WIDTH,
            icon_lines: IconLines::default(),
            shadows_enabled: true,
            movement_mode: MovementMode::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Snapshot {
    theme_mode: ThemeMode,
    light_theme: LightTheme,
    dark_theme: DarkTheme,
    use_my_light_theme: bool,
    use_my_dark_theme: bool,
    my_light_base: Option<LightTheme>,
    my_dark_base: Option<DarkTheme>,
    my_light_accent: Option<[u8; 3]>,
    my_dark_accent: Option<[u8; 3]>,
    my_light_colors: BTreeMap<String, [u8; 3]>,
    my_dark_colors: BTreeMap<String, [u8; 3]>,
    look: LookShape,
}

#[derive(Default)]
pub(super) struct AppearanceUi {
    pub(super) loaded: bool,
    use_my_light_theme: bool,
    use_my_dark_theme: bool,
    my_light_base: Option<LightTheme>,
    my_dark_base: Option<DarkTheme>,
    my_light_accent: Option<[u8; 3]>,
    my_dark_accent: Option<[u8; 3]>,
    my_light_colors: BTreeMap<String, [u8; 3]>,
    my_dark_colors: BTreeMap<String, [u8; 3]>,
    light_accent_input: TextEdit,
    dark_accent_input: TextEdit,
    accent_error: bool,
    pub(super) editing_dark: Option<bool>,
    pub(super) selected_token: Option<ColourToken>,
    pub(super) token_input: TextEdit,
    pub(super) token_error: bool,
    pub(super) picker_hsv: Option<[f32; 3]>,
    pub(super) picker_drag_origin: Option<[f32; 3]>,
    theme_file_busy: bool,
    theme_file_status: Option<(String, bool)>,
    undo_stack: Vec<Snapshot>,
}

pub(super) fn load(s: &mut State) {
    let prefs = UiPrefs::load(&s.store.root);
    let snap = Snapshot {
        theme_mode: prefs.theme_mode,
        light_theme: prefs.resolved_light_theme(),
        dark_theme: prefs.resolved_dark_theme(),
        use_my_light_theme: prefs.is_my_light_active(),
        use_my_dark_theme: prefs.is_my_dark_active(),
        my_light_base: prefs.my_light_base,
        my_dark_base: prefs.my_dark_base,
        my_light_accent: prefs.custom_accent,
        my_dark_accent: prefs.my_dark_accent,
        my_light_colors: prefs.my_light_colors,
        my_dark_colors: prefs.my_dark_colors,
        look: LookShape {
            app_font: prefs.app_font,
            title_font: prefs.title_font,
            text_size_tenths: prefs.text_size_tenths,
            line_height_tenths: prefs.line_height_tenths,
            corners: prefs.corners,
            row_height: prefs.row_height,
            sidebar_width: prefs.sidebar_width,
            icon_lines: prefs.icon_lines,
            shadows_enabled: prefs.shadows_enabled,
            movement_mode: prefs.movement_mode,
        },
    };
    s.hex.shell.appearance.loaded = true;
    s.hex.shell.appearance.undo_stack.clear();
    apply_snapshot(s, snap);
}

fn snapshot(s: &State) -> Snapshot {
    let ui = &s.hex.shell.appearance;
    Snapshot {
        theme_mode: s.theme_mode,
        light_theme: s.light_theme,
        dark_theme: s.dark_theme,
        use_my_light_theme: ui.use_my_light_theme,
        use_my_dark_theme: ui.use_my_dark_theme,
        my_light_base: ui.my_light_base,
        my_dark_base: ui.my_dark_base,
        my_light_accent: ui.my_light_accent,
        my_dark_accent: ui.my_dark_accent,
        my_light_colors: ui.my_light_colors.clone(),
        my_dark_colors: ui.my_dark_colors.clone(),
        look: look_shape(s),
    }
}

pub(super) fn look_shape(s: &State) -> LookShape {
    LookShape {
        app_font: s.app_font,
        title_font: s.title_font,
        text_size_tenths: s.text_size_tenths,
        line_height_tenths: s.line_height_tenths,
        corners: s.corners,
        row_height: s.row_height,
        sidebar_width: s.sidebar_width,
        icon_lines: s.icon_lines,
        shadows_enabled: s.shadows_enabled,
        movement_mode: s.movement_mode,
    }
}

pub(super) fn set_look_shape(s: &mut State, look: LookShape) -> bool {
    let mut next = snapshot(s);
    next.look = look;
    commit_change(s, next)
}

pub(super) fn reset_look_shape(s: &mut State) -> bool {
    set_look_shape(s, LookShape::default())
}

fn apply_snapshot(s: &mut State, snap: Snapshot) {
    s.theme_mode = snap.theme_mode;
    s.light_theme = snap.light_theme;
    s.dark_theme = snap.dark_theme;
    s.light_theme_accent = (snap.use_my_light_theme && snap.my_light_base.is_some())
        .then_some(snap.my_light_accent)
        .flatten();
    s.dark_theme_accent = (snap.use_my_dark_theme && snap.my_dark_base.is_some())
        .then_some(snap.my_dark_accent)
        .flatten();
    s.light_theme_colors = if snap.use_my_light_theme && snap.my_light_base.is_some() {
        snap.my_light_colors.clone()
    } else {
        BTreeMap::new()
    };
    s.dark_theme_colors = if snap.use_my_dark_theme && snap.my_dark_base.is_some() {
        snap.my_dark_colors.clone()
    } else {
        BTreeMap::new()
    };
    s.app_font = snap.look.app_font;
    s.title_font = snap.look.title_font;
    s.text_size_tenths = snap.look.text_size_tenths;
    s.line_height_tenths = snap.look.line_height_tenths;
    s.corners = snap.look.corners;
    s.row_height = snap.look.row_height;
    s.sidebar_width = snap.look.sidebar_width;
    s.icon_lines = snap.look.icon_lines;
    s.shadows_enabled = snap.look.shadows_enabled;
    s.movement_mode = snap.look.movement_mode;
    crate::ui::theme::set_title_font(snap.look.title_font);
    roles::set_text_prefs(
        snap.look.app_font,
        snap.look.text_size_tenths,
        snap.look.line_height_tenths,
    );
    crate::ui::kit::tokens::set_shape_prefs(snap.look.corners, snap.look.row_height);
    crate::ui::icons::set_icon_lines(snap.look.icon_lines);
    let ui = &mut s.hex.shell.appearance;
    ui.use_my_light_theme = snap.use_my_light_theme;
    ui.use_my_dark_theme = snap.use_my_dark_theme;
    ui.my_light_base = snap.my_light_base;
    ui.my_dark_base = snap.my_dark_base;
    ui.my_light_accent = snap.my_light_accent;
    ui.my_dark_accent = snap.my_dark_accent;
    ui.my_light_colors = snap.my_light_colors;
    ui.my_dark_colors = snap.my_dark_colors;
    ui.accent_error = false;
    ui.token_error = false;
    ui.theme_file_status = None;
    let picking = ui.selected_token.zip(ui.editing_dark);
    sync_accent_inputs(s);
    if let Some((token, dark)) = picking {
        let rgb = current_token_rgb(s, dark, token);
        let text = format_hex_accent(rgb);
        let ui = &mut s.hex.shell.appearance;
        ui.token_input = TextEdit::new(&text);
        ui.picker_hsv = Some(super::colour_picker::sync_hsv(ui.picker_hsv, rgb));
        ui.picker_drag_origin = None;
    } else {
        let ui = &mut s.hex.shell.appearance;
        ui.picker_hsv = None;
        ui.picker_drag_origin = None;
    }
}

fn appearance_prefs(snap: &Snapshot) -> UiPrefs {
    UiPrefs {
        theme_mode: snap.theme_mode,
        light_theme: Some(snap.light_theme),
        dark_theme: Some(snap.dark_theme),
        use_my_light_theme: snap.use_my_light_theme,
        use_my_dark_theme: snap.use_my_dark_theme,
        my_light_base: snap.my_light_base,
        my_dark_base: snap.my_dark_base,
        custom_accent: snap.my_light_accent,
        my_dark_accent: snap.my_dark_accent,
        my_light_colors: snap.my_light_colors.clone(),
        my_dark_colors: snap.my_dark_colors.clone(),
        app_font: snap.look.app_font,
        title_font: snap.look.title_font,
        text_size_tenths: snap.look.text_size_tenths,
        line_height_tenths: snap.look.line_height_tenths,
        corners: snap.look.corners,
        row_height: snap.look.row_height,
        sidebar_width: snap.look.sidebar_width,
        icon_lines: snap.look.icon_lines,
        shadows_enabled: snap.look.shadows_enabled,
        movement_mode: snap.look.movement_mode,
        ..UiPrefs::default()
    }
}

fn persist_snapshot(s: &State, before: &Snapshot, after: &Snapshot) -> std::io::Result<()> {
    UiPrefs::save_appearance_changes(
        &s.store.root,
        &appearance_prefs(before),
        &appearance_prefs(after),
    )
}

pub(super) fn current_token_rgb(s: &State, dark: bool, token: ColourToken) -> [u8; 3] {
    let (accent, overrides) = if dark {
        (s.dark_theme_accent, &s.dark_theme_colors)
    } else {
        (s.light_theme_accent, &s.light_theme_colors)
    };
    let page = if accent.is_none() && overrides.is_empty() {
        palette_for(dark, s.light_theme, s.dark_theme)
    } else {
        palette_for_overrides(dark, s.light_theme, s.dark_theme, accent, overrides)
    };
    let side = if accent.is_none() && overrides.is_empty() {
        sidebar_palette_for(dark, s.light_theme, s.dark_theme, page)
    } else {
        sidebar_palette_for_overrides(dark, s.light_theme, s.dark_theme, accent, overrides, page)
    };
    token_rgb(token, page, side)
}

pub(super) fn token_is_changed(s: &State, dark: bool, token: ColourToken) -> bool {
    let ui = &s.hex.shell.appearance;
    let (accent, colors) = if dark {
        (ui.my_dark_accent, &ui.my_dark_colors)
    } else {
        (ui.my_light_accent, &ui.my_light_colors)
    };
    my_theme_active(s, dark)
        && if token == ColourToken::Accent {
            accent.is_some_and(|rgb| rgb != base_accent_rgb(dark, s.light_theme, s.dark_theme))
        } else {
            colors.contains_key(token.id())
        }
}

fn current_accent_rgb(s: &State, dark: bool) -> [u8; 3] {
    current_token_rgb(s, dark, ColourToken::Accent)
}

fn sync_accent_inputs(s: &mut State) {
    let light_text = format_hex_accent(current_accent_rgb(s, false));
    let dark_text = format_hex_accent(current_accent_rgb(s, true));
    let ui = &mut s.hex.shell.appearance;
    ui.light_accent_input = TextEdit::new(&light_text);
    ui.dark_accent_input = TextEdit::new(&dark_text);
}

fn commit_change(s: &mut State, next: Snapshot) -> bool {
    let prev = snapshot(s);
    if prev == next {
        s.theme_choice_save_failed = false;
        s.hex.shell.appearance.accent_error = false;
        return false;
    }
    let failed = persist_snapshot(s, &prev, &next).is_err();
    s.theme_choice_save_failed = failed;
    if failed {
        return false;
    }
    s.hex.shell.appearance.undo_stack.push(prev);
    apply_snapshot(s, next);
    true
}

pub(super) fn on_key(s: &mut State, e: &KeyEvent, tx: &Tx) -> bool {
    let is_undo = e.is_command('z') && !e.mods.shift && !e.mods.alt;
    if !is_undo || text_field_focused(s, tx.focused()) {
        return false;
    }
    undo(s)
}

fn text_field_focused(s: &State, focused_key: Option<&str>) -> bool {
    let ui = &s.hex.shell.appearance;
    s.hex.filter.focused
        || s.question.focused
        || s.search.focused
        || ui.light_accent_input.focused
        || ui.dark_accent_input.focused
        || ui.token_input.focused
        || matches!(
            focused_key,
            Some("my-theme-accent-input" | "colour-picker-input" | "ask-input")
        )
}

pub(super) fn undo(s: &mut State) -> bool {
    let Some(prev) = s.hex.shell.appearance.undo_stack.pop() else {
        return false;
    };
    let failed = persist_snapshot(s, &snapshot(s), &prev).is_err();
    s.theme_choice_save_failed = failed;
    if failed {
        s.hex.shell.appearance.undo_stack.push(prev);
        return false;
    }
    apply_snapshot(s, prev);
    true
}

pub(super) fn mode_picker(s: &State, k: &Kit, p: Palette, system_dark: bool) -> El {
    let ui = &s.hex.shell.appearance;
    let showing_dark = s.theme_mode.is_dark(system_dark);
    let control = row()
        .key("sidenote-theme-options")
        .role("radiogroup")
        .label("Sidenote theme mode")
        .focus_group()
        .w_full()
        .equal_columns(MODES.len())
        .gap(Space::X4)
        .py(Space::X10)
        .border_sides([1.0, 0.0, 0.0, 0.0], p.line)
        .children(
            MODES
                .into_iter()
                .enumerate()
                .map(|(index, (mode, key, label))| {
                    let shown = |dark: bool| {
                        let (accent, overrides, use_my) = if dark {
                            (
                                s.dark_theme_accent,
                                &ui.my_dark_colors,
                                ui.use_my_dark_theme,
                            )
                        } else {
                            (
                                s.light_theme_accent,
                                &ui.my_light_colors,
                                ui.use_my_light_theme,
                            )
                        };
                        let empty = BTreeMap::new();
                        let overrides = if accent.is_some() || use_my {
                            overrides
                        } else {
                            &empty
                        };
                        let page = palette_for_overrides(
                            dark,
                            s.light_theme,
                            s.dark_theme,
                            accent,
                            overrides,
                        );
                        let side = sidebar_palette_for_overrides(
                            dark,
                            s.light_theme,
                            s.dark_theme,
                            accent,
                            overrides,
                            page,
                        );
                        (page, side)
                    };
                    let previews = match mode {
                        ThemeMode::Light => vec![shown(false)],
                        ThemeMode::Dark => vec![shown(true)],
                        ThemeMode::System => vec![shown(false), shown(true)],
                    };
                    radio_tile(
                        Tile {
                            key,
                            label,
                            index,
                            total: MODES.len(),
                            selected: s.theme_mode == mode,
                            previews,
                            height: 84.0,
                            page: p,
                        },
                        move |s: &mut State| select_mode(s, mode),
                    )
                }),
        );
    let mode_section = col()
        .key("sidenote-theme-mode")
        .w_full()
        .min_w(Space::X0)
        .mt(Space::X16)
        .gap(Space::X6)
        .fill(highlight(s, "sidenote-theme-mode", p))
        .child(roles::CONTROL.bold().line("Mode", p.soft).ml(Space::X4))
        .child(control)
        .children(s.hex.shell.theme_mode_save_failed.then(|| {
            roles::SMALL
                .wrap("Could not save the theme. Try again.", p.warn)
                .role("alert")
        }));
    let light_section = build_theme_group(
        PickerSpec {
            section_key: "sidenote-light-theme",
            group_key: "sidenote-light-theme-options",
            heading: "When it is light",
            group_label: "Light theme",
            my_key: "theme-light-my",
            builtins: &LIGHT_THEMES,
            current: s.light_theme,
            my_base: ui.my_light_base,
            my_accent: ui.my_light_accent,
            my_colors: &ui.my_light_colors,
            use_my: ui.use_my_light_theme,
            page: p,
            on_select: select_light_choice,
        },
        |theme, accent, colors| preview_pair(false, theme, s.dark_theme, accent, colors),
    );
    let dark_section = build_theme_group(
        PickerSpec {
            section_key: "sidenote-dark-theme",
            group_key: "sidenote-dark-theme-options",
            heading: "When it is dark",
            group_label: "Dark theme",
            my_key: "theme-dark-my",
            builtins: &DARK_THEMES,
            current: s.dark_theme,
            my_base: ui.my_dark_base,
            my_accent: ui.my_dark_accent,
            my_colors: &ui.my_dark_colors,
            use_my: ui.use_my_dark_theme,
            page: p,
            on_select: select_dark_choice,
        },
        |theme, accent, colors| preview_pair(true, s.light_theme, theme, accent, colors),
    );
    col()
        .w_full()
        .min_w(Space::X0)
        .child(mode_section)
        .child(light_section)
        .child(dark_section)
        .child(my_theme_section(s, k, p, showing_dark, system_dark))
        .children(save_failed_alert(s, p))
}

pub(super) fn save_failed_alert(s: &State, p: Palette) -> Option<El> {
    s.theme_choice_save_failed.then(|| {
        roles::SMALL
            .wrap("Could not save the theme. Try again.", p.warn)
            .key("theme-save-failed")
            .role("alert")
    })
}

struct PickerSpec<'a, T> {
    section_key: &'static str,
    group_key: &'static str,
    heading: &'static str,
    group_label: &'static str,
    my_key: &'static str,
    builtins: &'a [(T, &'static str, &'static str)],
    current: T,
    my_base: Option<T>,
    my_accent: Option<[u8; 3]>,
    my_colors: &'a BTreeMap<String, [u8; 3]>,
    use_my: bool,
    page: Palette,
    on_select: fn(&mut State, Choice<T>),
}

fn preview_pair(
    dark: bool,
    light: LightTheme,
    night: DarkTheme,
    accent: Option<[u8; 3]>,
    colors: &BTreeMap<String, [u8; 3]>,
) -> (Palette, Palette) {
    if accent.is_none() && colors.is_empty() {
        let preview = palette_for(dark, light, night);
        return (preview, sidebar_palette_for(dark, light, night, preview));
    }
    let preview = palette_for_overrides(dark, light, night, accent, colors);
    let side = sidebar_palette_for_overrides(dark, light, night, accent, colors, preview);
    (preview, side)
}

fn build_theme_group<T: Copy + Eq + 'static>(
    spec: PickerSpec<'_, T>,
    pair: impl Fn(T, Option<[u8; 3]>, &BTreeMap<String, [u8; 3]>) -> (Palette, Palette),
) -> El {
    let builtin_colors = BTreeMap::new();
    let mut options: Vec<(Choice<T>, &'static str, &'static str, Palette, Palette)> = spec
        .builtins
        .iter()
        .copied()
        .map(|(theme, key, label)| {
            let (preview, side) = pair(theme, None, &builtin_colors);
            (Choice::BuiltIn(theme), key, label, preview, side)
        })
        .collect();
    if let Some(base) = spec.my_base {
        let (preview, side) = pair(base, spec.my_accent, spec.my_colors);
        options.push((Choice::MyTheme, spec.my_key, "My theme", preview, side));
    }
    let current = if spec.use_my && spec.my_base.is_some() {
        Choice::MyTheme
    } else {
        Choice::BuiltIn(spec.current)
    };
    theme_group(ThemeGroup {
        section_key: spec.section_key,
        group_key: spec.group_key,
        heading: spec.heading,
        group_label: spec.group_label,
        options,
        current,
        page: spec.page,
        on_select: spec.on_select,
    })
}

fn my_theme_section(s: &State, k: &Kit, p: Palette, showing_dark: bool, system_dark: bool) -> El {
    let ui = &s.hex.shell.appearance;
    let accent_rgb = current_accent_rgb(s, showing_dark);
    let accent_hex = format_hex_accent(accent_rgb);
    let page_preview = palette_for(showing_dark, s.light_theme, s.dark_theme);
    let low_contrast =
        text_contrast_ratio(accent_rgb, page_preview.bg) < MIN_READABLE_ACCENT_CONTRAST;
    let accent_changed = token_is_changed(s, showing_dark, ColourToken::Accent);
    let customise_row = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(Space::X12)
        .px(Space::X14)
        .py(Space::X12)
        .child(
            col()
                .grow(1.0)
                .min_w(Space::X0)
                .gap(Space::X2)
                .child(roles::CONTROL.line("Make your own", p.ink))
                .child(roles::SMALL.wrap(
                    "Starts from the theme you picked. The built-in themes never change.",
                    p.soft,
                )),
        )
        .child(
            button("Customise", "theme-customise", ButtonRole::Secondary, p)
                .on_press(move |s: &mut State| customise_current(s, system_dark)),
        );
    let swatch = el()
        .key("my-theme-accent-swatch")
        .w(Space::X20)
        .h(Space::X20)
        .radius(Space::X6)
        .fill(accent_color(accent_rgb))
        .border(1.0, p.line)
        .a11y_hidden();
    let accent_input = if showing_dark {
        &ui.dark_accent_input
    } else {
        &ui.light_accent_input
    };
    let input = TextInput::new(accent_input)
        .height(Size::CONTROL)
        .label("Accent colour")
        .placeholder(&accent_hex)
        .on_edit(move |s: &mut State| {
            if showing_dark {
                &mut s.hex.shell.appearance.dark_accent_input
            } else {
                &mut s.hex.shell.appearance.light_accent_input
            }
        })
        .on_submit(move |s: &mut State, _| apply_accent_input(s, system_dark))
        .build(&row_field_kit(k, p))
        .key("my-theme-accent-input")
        .w(112.0);
    let accent_row = col()
        .w_full()
        .px(Space::X16)
        .py(Space::X9)
        .gap(Space::X8)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(Space::X12)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(Space::X0)
                        .gap(Space::X2)
                        .child(
                            roles::CONTROL
                                .line(format!("{} colour", ColourToken::Accent.label()), p.ink),
                        )
                        .child(roles::SMALL.wrap(
                            "Changes show straight away. Ctrl+Z takes back the last one.",
                            p.soft,
                        )),
                )
                .child(
                    row()
                        .items_center()
                        .gap(Space::X8)
                        .child(swatch)
                        .child(input)
                        .child(
                            button("Apply", "my-theme-accent-apply", ButtonRole::Secondary, p)
                                .on_press(move |s: &mut State| apply_accent_input(s, system_dark)),
                        )
                        .children(accent_changed.then(|| {
                            button("Reset", "my-theme-reset", ButtonRole::Ghost, p).on_press(
                                move |s: &mut State| {
                                    let dark = s.theme_mode.is_dark(system_dark);
                                    reset_token_colour(s, dark, ColourToken::Accent);
                                },
                            )
                        })),
                ),
        )
        .children(ui.accent_error.then(|| {
            roles::SMALL
                .wrap("Use six hex digits, like #5B7F3A.", p.warn)
                .key("my-theme-accent-error")
                .role("alert")
        }))
        .children(low_contrast.then(|| {
            roles::SMALL
                .wrap(
                    "This accent is hard to read on this page (below 4.5:1).",
                    p.warn,
                )
                .key("my-theme-contrast-warning")
                .role("status")
        }));
    let any_my_theme = ui.my_light_base.is_some() || ui.my_dark_base.is_some();
    let theme_file_row = col()
        .key("theme-file-row")
        .w_full()
        .px(Space::X16)
        .py(Space::X9)
        .gap(Space::X6)
        .child(
            row()
                .w_full()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(Space::X12)
                .child(
                    col()
                        .grow(Space::X1)
                        .min_w(Space::X0)
                        .gap(Space::X2)
                        .child(roles::CONTROL.line("Theme file", p.ink))
                        .child(roles::SMALL.wrap(
                            "Send your theme to someone, or open one they sent you",
                            p.soft,
                        )),
                )
                .child(
                    row()
                        .items_center()
                        .gap(Space::X8)
                        .child(
                            button("Open", "theme-file-open", ButtonRole::Ghost, p)
                                .button_disabled(ui.theme_file_busy)
                                .on_press(open_theme_file),
                        )
                        .child(
                            button("Save", "theme-file-save", ButtonRole::Ghost, p)
                                .button_disabled(ui.theme_file_busy || !any_my_theme)
                                .on_press(save_theme_file),
                        ),
                ),
        )
        .children((!any_my_theme).then(|| {
            roles::SMALL
                .wrap("Make My theme first to save it.", p.soft)
                .key("theme-file-save-hint")
        }))
        .children(ui.theme_file_status.as_ref().map(|(text, is_error)| {
            roles::SMALL
                .wrap(text, if *is_error { p.warn } else { p.soft })
                .key("theme-file-status")
                .role(if *is_error { "alert" } else { "status" })
        }));
    col()
        .key("sidenote-my-theme")
        .w_full()
        .min_w(Space::X0)
        .mt(Space::X16)
        .gap(Space::X6)
        .child(roles::CONTROL.bold().line("Your own", p.soft).ml(Space::X4))
        .child(
            panel(p)
                .w_full()
                .child(customise_row)
                .child(theme_file_row)
                .child(accent_row),
        )
}

struct ThemeGroup<T> {
    section_key: &'static str,
    group_key: &'static str,
    heading: &'static str,
    group_label: &'static str,
    options: Vec<(T, &'static str, &'static str, Palette, Palette)>,
    current: T,
    page: Palette,
    on_select: fn(&mut State, T),
}

struct Tile {
    key: &'static str,
    label: &'static str,
    index: usize,
    total: usize,
    selected: bool,
    /// A page and its sidebar. Two draw side by side, half each.
    previews: Vec<(Palette, Palette)>,
    height: f32,
    page: Palette,
}

fn theme_group<T: Copy + Eq + 'static>(group: ThemeGroup<T>) -> El {
    let total = group.options.len();
    let width = rune::memo::layout_with(group.group_key, |rect| rect[2]).unwrap_or(560.0);
    let columns = if width >= 560.0 {
        total.min(5)
    } else if width >= 360.0 {
        3
    } else {
        2
    };
    let on_select = group.on_select;
    let mut rows = Vec::new();
    let mut items = group.options.into_iter().enumerate();
    loop {
        let mut row_items: Vec<El> = Vec::new();
        for (index, (theme, key, label, preview, preview_side)) in items.by_ref().take(columns) {
            row_items.push(radio_tile(
                Tile {
                    key,
                    label,
                    index,
                    total,
                    selected: group.current == theme,
                    previews: vec![(preview, preview_side)],
                    height: 64.0,
                    page: group.page,
                },
                move |s: &mut State| on_select(s, theme),
            ));
        }
        if row_items.is_empty() {
            break;
        }
        while row_items.len() < columns {
            row_items.push(el().a11y_hidden());
        }
        rows.push(
            row()
                .w_full()
                .equal_columns(columns)
                .gap(Space::X4)
                .children(row_items),
        );
    }
    let control = col()
        .key(group.group_key)
        .role("radiogroup")
        .label(group.group_label)
        .focus_group()
        .w_full()
        .gap(Space::X4)
        .py(Space::X10)
        .border_sides([1.0, 0.0, 0.0, 0.0], group.page.line)
        .children(rows);
    col()
        .key(group.section_key)
        .w_full()
        .min_w(Space::X0)
        .mt(Space::X16)
        .gap(Space::X6)
        .child(
            roles::CONTROL
                .bold()
                .line(group.heading, group.page.soft)
                .ml(Space::X4),
        )
        .child(control)
}

fn radio_tile(tile: Tile, on_pick: impl Fn(&mut State) + Clone + 'static) -> El {
    let on_enter = on_pick.clone();
    let mark = Space::X12 + Space::X1;
    let radio = col()
        .key(tile.key)
        .role("radio")
        .label(tile.label)
        .position_in_set(tile.index + 1, tile.total)
        .focusable(true)
        .focus_selected(tile.selected)
        .focus_ring(2.0, 1.0, tile.page.accent)
        .cursor(rune::Cursor::Pointer)
        .w_full()
        .items_center()
        .gap(Space::X7)
        .child(col().w_full().px(Space::X4).child(mode_preview(
            tile.key,
            &tile.previews,
            tile.height,
        )))
        .child(
            row()
                .a11y_hidden()
                .items_center()
                .justify_center()
                .gap(Space::X5)
                .child(
                    roles::SMALL
                        .medium()
                        .line(tile.label, tile.page.ink)
                        .key("label"),
                )
                .child(if tile.selected {
                    icons::draw(&icons::CHECK, mark, tile.page.ink)
                        .key(format!("{}-check", tile.key))
                } else {
                    el().w(mark).h(mark)
                }),
        )
        .on_press(move |s: &mut State| on_pick(s))
        .on_key(move |s, event, tx| {
            if event.key != Key::Enter || event.mods != Mods::default() {
                return false;
            }
            if !tx.key_repeat() {
                on_enter(s);
            }
            true
        });
    col()
        .key(format!("{}-cell", tile.key))
        .py(Space::X4)
        .children(tile.selected.then(|| {
            el().key(format!("{}-selection", tile.key))
                .a11y_hidden()
                .pin(Some(Space::X0), Some(Space::X0), Some(Space::X0), None)
                .h(tile.height + Space::X8)
                .radius(corner(Space::X10) + Space::X4)
                .border(2.0, tile.page.ink)
        }))
        .child(radio)
}

fn select_mode(s: &mut State, mode: ThemeMode) {
    let mut next = snapshot(s);
    next.theme_mode = mode;
    if snapshot(s) == next {
        s.hex.shell.theme_mode_save_failed = false;
        s.hex.shell.appearance.accent_error = false;
        return;
    }
    let ok = commit_change(s, next);
    s.hex.shell.theme_mode_save_failed = !ok;
}

fn select_light_choice(s: &mut State, choice: Choice<LightTheme>) {
    let mut next = snapshot(s);
    match choice {
        Choice::BuiltIn(theme) => {
            next.light_theme = theme;
            next.use_my_light_theme = false;
        }
        Choice::MyTheme => {
            if let Some(base) = next.my_light_base {
                next.light_theme = base;
                next.use_my_light_theme = true;
            }
        }
    }
    commit_change(s, next);
}

fn select_dark_choice(s: &mut State, choice: Choice<DarkTheme>) {
    let mut next = snapshot(s);
    match choice {
        Choice::BuiltIn(theme) => {
            next.dark_theme = theme;
            next.use_my_dark_theme = false;
        }
        Choice::MyTheme => {
            if let Some(base) = next.my_dark_base {
                next.dark_theme = base;
                next.use_my_dark_theme = true;
            }
        }
    }
    commit_change(s, next);
}

fn begin_my_theme(next: &mut Snapshot, dark: bool) {
    let accent = Some(base_accent_rgb(dark, next.light_theme, next.dark_theme));
    if dark {
        next.my_dark_base = Some(next.dark_theme);
        next.my_dark_accent = accent;
        next.my_dark_colors.clear();
        next.use_my_dark_theme = true;
    } else {
        next.my_light_base = Some(next.light_theme);
        next.my_light_accent = accent;
        next.my_light_colors.clear();
        next.use_my_light_theme = true;
    }
}

fn customise_current(s: &mut State, system_dark: bool) {
    let mut next = snapshot(s);
    begin_my_theme(&mut next, s.theme_mode.is_dark(system_dark));
    commit_change(s, next);
}

pub(super) fn base_label(s: &State, dark: bool) -> &'static str {
    let ui = &s.hex.shell.appearance;
    let mine = my_theme_active(s, dark);
    if dark {
        let base = ui.my_dark_base.filter(|_| mine).unwrap_or(s.dark_theme);
        DARK_THEMES
            .iter()
            .find(|(t, _, _)| *t == base)
            .map_or("Olive charcoal", |(_, _, label)| *label)
    } else {
        let base = ui.my_light_base.filter(|_| mine).unwrap_or(s.light_theme);
        LIGHT_THEMES
            .iter()
            .find(|(t, _, _)| *t == base)
            .map_or("Olive", |(_, _, label)| *label)
    }
}

/// Whether My theme is the look in use for this mode, not only saved for later.
pub(super) fn my_theme_active(s: &State, dark: bool) -> bool {
    let ui = &s.hex.shell.appearance;
    if dark {
        ui.use_my_dark_theme && ui.my_dark_base.is_some()
    } else {
        ui.use_my_light_theme && ui.my_light_base.is_some()
    }
}

pub(super) fn set_token_colour(
    s: &mut State,
    dark: bool,
    token: ColourToken,
    rgb: [u8; 3],
) -> bool {
    let mut next = snapshot(s);
    if dark {
        if !next.use_my_dark_theme || next.my_dark_base.is_none() {
            begin_my_theme(&mut next, true);
        }
        if token == ColourToken::Accent {
            next.my_dark_accent = Some(rgb);
        } else {
            next.my_dark_colors.insert(token.id().into(), rgb);
        }
    } else {
        if !next.use_my_light_theme || next.my_light_base.is_none() {
            begin_my_theme(&mut next, false);
        }
        if token == ColourToken::Accent {
            next.my_light_accent = Some(rgb);
        } else {
            next.my_light_colors.insert(token.id().into(), rgb);
        }
    }
    commit_change(s, next)
}

pub(super) fn reset_token_colour(s: &mut State, dark: bool, token: ColourToken) -> bool {
    if !my_theme_active(s, dark) {
        return false;
    }
    let mut next = snapshot(s);
    if dark {
        let Some(base) = next.my_dark_base else {
            return false;
        };
        if token == ColourToken::Accent {
            next.my_dark_accent = Some(base_accent_rgb(true, next.light_theme, base));
        } else {
            next.my_dark_colors.remove(token.id());
        }
    } else {
        let Some(base) = next.my_light_base else {
            return false;
        };
        if token == ColourToken::Accent {
            next.my_light_accent = Some(base_accent_rgb(false, base, next.dark_theme));
        } else {
            next.my_light_colors.remove(token.id());
        }
    }
    commit_change(s, next)
}

pub(super) fn reset_all_colours(s: &mut State, dark: bool) -> bool {
    if !my_theme_active(s, dark) {
        return false;
    }
    let mut next = snapshot(s);
    if dark {
        let Some(base) = next.my_dark_base else {
            return false;
        };
        next.my_dark_accent = Some(base_accent_rgb(true, next.light_theme, base));
        next.my_dark_colors.clear();
    } else {
        let Some(base) = next.my_light_base else {
            return false;
        };
        next.my_light_accent = Some(base_accent_rgb(false, base, next.dark_theme));
        next.my_light_colors.clear();
    }
    commit_change(s, next)
}

fn current_theme_file(s: &State) -> Option<ThemeFile> {
    let ui = &s.hex.shell.appearance;
    let light = ui.my_light_base.map(|base| ThemeColours {
        base,
        accent: ui.my_light_accent,
        colors: ui.my_light_colors.clone(),
    });
    let dark = ui.my_dark_base.map(|base| ThemeColours {
        base,
        accent: ui.my_dark_accent,
        colors: ui.my_dark_colors.clone(),
    });
    (light.is_some() || dark.is_some()).then_some(ThemeFile { light, dark })
}

fn open_theme_file(s: &mut State) {
    if s.hex.shell.appearance.theme_file_busy {
        return;
    }
    s.hex.shell.appearance.theme_file_busy = true;
    let events = s.events_tx.clone();
    let wake = s.waker.clone();
    std::thread::spawn(move || {
        let picked = rfd::FileDialog::new()
            .set_title("Open a theme file")
            .add_filter("Sidenote theme", &["json"])
            .pick_file();
        let result = match picked {
            None => Ok(None),
            Some(path) => theme_file::read(&path)
                .map(Some)
                .map_err(|err| err.message().into()),
        };
        let _ = events.send(crate::ui::Event::ThemeFile(ThemeFileMsg::Opened(result)));
        if let Some(wake) = wake {
            wake();
        }
    });
}

fn save_theme_file(s: &mut State) {
    if s.hex.shell.appearance.theme_file_busy {
        return;
    }
    let Some(file) = current_theme_file(s) else {
        return;
    };
    s.hex.shell.appearance.theme_file_busy = true;
    let events = s.events_tx.clone();
    let wake = s.waker.clone();
    std::thread::spawn(move || {
        let picked = rfd::FileDialog::new()
            .set_title("Save theme file")
            .add_filter("Sidenote theme", &["json"])
            .set_file_name("my-theme.json")
            .save_file();
        let result = match picked {
            None => Ok(None),
            Some(path) => theme_file::write(&path, &file)
                .map(|()| Some(()))
                .map_err(|err| err.message().into()),
        };
        let _ = events.send(crate::ui::Event::ThemeFile(ThemeFileMsg::Saved(result)));
        if let Some(wake) = wake {
            wake();
        }
    });
}

pub fn theme_file_event(s: &mut State, msg: ThemeFileMsg) {
    s.hex.shell.appearance.theme_file_busy = false;
    match msg {
        ThemeFileMsg::Opened(Ok(None)) | ThemeFileMsg::Saved(Ok(None)) => {}
        ThemeFileMsg::Saved(Ok(Some(()))) => {
            s.hex.shell.appearance.theme_file_status = Some(("Theme file saved.".into(), false));
        }
        ThemeFileMsg::Saved(Err(err)) | ThemeFileMsg::Opened(Err(err)) => {
            s.hex.shell.appearance.theme_file_status = Some((err, true));
        }
        ThemeFileMsg::Opened(Ok(Some(file))) => {
            let mut next = snapshot(s);
            if let Some(light) = file.light {
                next.light_theme = light.base;
                next.my_light_base = Some(light.base);
                next.my_light_accent = light.accent;
                next.my_light_colors = light.colors;
                next.use_my_light_theme = true;
            }
            if let Some(dark) = file.dark {
                next.dark_theme = dark.base;
                next.my_dark_base = Some(dark.base);
                next.my_dark_accent = dark.accent;
                next.my_dark_colors = dark.colors;
                next.use_my_dark_theme = true;
            }
            commit_change(s, next);
            s.hex.shell.appearance.theme_file_status = Some(if s.theme_choice_save_failed {
                ("Could not save the opened theme. Try again.".into(), true)
            } else {
                ("Theme file opened.".into(), false)
            });
        }
    }
}

fn edit_accent(s: &mut State, dark: bool, rgb: [u8; 3]) -> bool {
    set_token_colour(s, dark, ColourToken::Accent, rgb)
}

fn apply_accent_input(s: &mut State, system_dark: bool) {
    let dark = s.theme_mode.is_dark(system_dark);
    let text = if dark {
        &s.hex.shell.appearance.dark_accent_input.text
    } else {
        &s.hex.shell.appearance.light_accent_input.text
    };
    let Some(rgb) = parse_hex_accent(text) else {
        s.hex.shell.appearance.accent_error = true;
        return;
    };
    s.hex.shell.appearance.accent_error = false;
    if rgb != current_accent_rgb(s, dark) {
        edit_accent(s, dark, rgb);
    }
}

fn mode_preview(key: &str, previews: &[(Palette, Palette)], height: f32) -> El {
    let radius = corner(Space::X10);
    let (first, _) = previews[0];
    let share = 1.0 / previews.len() as f32;
    let bar = |width, fill| el().w_frac(width).h(Space::X8).radius(Space::X4).fill(fill);
    row()
        .a11y_hidden()
        .key(format!("{key}-preview"))
        .w_full()
        .h(height)
        .radius(radius)
        .clip_rounded(radius)
        .fill(first.bg)
        .border(1.0, first.line)
        .border_layout()
        .children(previews.iter().enumerate().map(|(index, (shown, side))| {
            row()
                .key(format!("{key}-preview-{index}"))
                .w_frac(share)
                .h_full()
                .fill(shown.bg)
                .child(el().w_frac(0.28).h_full().fill(side.side))
                .child(
                    col()
                        .grow(1.0)
                        .h_full()
                        .padding(Space::X10)
                        .gap(Space::X6)
                        .child(bar(1.0, shown.sel))
                        .child(bar(0.65, shown.sel))
                        .child(el().grow(1.0))
                        .child(bar(0.38, shown.button_fill)),
                )
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::page_palette;
    use crate::ui::theme::palette_for;

    fn test_state() -> (tempfile::TempDir, State) {
        let dir = tempfile::tempdir().unwrap();
        let store = sidenote::core::StateStore::new(dir.path().to_path_buf());
        let mut s = State::new_in(Some(store), false);
        s.theme_mode = ThemeMode::Light;
        s.light_theme = LightTheme::Sage;
        s.dark_theme = DarkTheme::Charcoal;
        load(&mut s);
        (dir, s)
    }

    #[test]
    fn customise_copies_current_builtin_separately_and_leaves_builtins_unchanged() {
        let (dir, mut s) = test_state();
        s.theme_mode = ThemeMode::Light;
        s.light_theme = LightTheme::Sage;
        s.dark_theme = DarkTheme::Charcoal;
        let builtin_before = palette_for(false, LightTheme::Sage, DarkTheme::Charcoal);

        customise_current(&mut s, false);
        assert!(s.hex.shell.appearance.use_my_light_theme);
        assert_eq!(s.hex.shell.appearance.my_light_base, Some(LightTheme::Sage));
        assert!(!s.hex.shell.appearance.use_my_dark_theme);
        assert_eq!(s.hex.shell.appearance.my_dark_base, None);
        assert_eq!(
            s.hex.shell.appearance.my_light_accent,
            Some(base_accent_rgb(
                false,
                LightTheme::Sage,
                DarkTheme::Charcoal
            ))
        );

        assert!(edit_accent(&mut s, false, [18, 52, 86]));
        let builtin_after = palette_for(false, LightTheme::Sage, DarkTheme::Charcoal);
        assert_eq!(builtin_after.accent, builtin_before.accent);

        let reloaded = UiPrefs::load(dir.path());
        assert!(reloaded.is_my_light_active());
        assert_eq!(reloaded.my_light_base, Some(LightTheme::Sage));
        assert_eq!(reloaded.custom_accent, Some([18, 52, 86]));
        assert!(!reloaded.is_my_dark_active());

        select_light_choice(&mut s, Choice::BuiltIn(LightTheme::Olive));
        assert!(!s.hex.shell.appearance.use_my_light_theme);
        assert_eq!(s.light_theme, LightTheme::Olive);
        assert_eq!(s.hex.shell.appearance.my_light_base, Some(LightTheme::Sage));
        assert_eq!(s.hex.shell.appearance.my_light_accent, Some([18, 52, 86]));
    }

    #[test]
    fn editing_accent_on_builtin_makes_my_theme_and_reset_restores_base() {
        let (_dir, mut s) = test_state();
        s.theme_mode = ThemeMode::Light;
        s.light_theme = LightTheme::Rose;
        let base_accent = base_accent_rgb(false, LightTheme::Rose, s.dark_theme);

        assert!(edit_accent(&mut s, false, [20, 40, 200]));
        assert!(s.hex.shell.appearance.use_my_light_theme);
        assert_eq!(s.hex.shell.appearance.my_light_base, Some(LightTheme::Rose));
        assert_eq!(s.hex.shell.appearance.my_light_accent, Some([20, 40, 200]));

        reset_token_colour(&mut s, false, ColourToken::Accent);
        assert_eq!(s.hex.shell.appearance.my_light_accent, Some(base_accent));
        let base = palette_for(false, LightTheme::Rose, s.dark_theme);
        assert_eq!(page_palette(&s, false).accent, base.accent);
    }

    #[test]
    fn app_palette_uses_my_theme_across_restart_builtin_switch_and_undo() {
        let (dir, mut s) = test_state();
        s.theme_mode = ThemeMode::Light;
        s.light_theme = LightTheme::Sage;
        s.dark_theme = DarkTheme::Charcoal;

        assert!(edit_accent(&mut s, false, [18, 52, 86]));
        assert_eq!(page_palette(&s, false).accent, accent_color([18, 52, 86]));
        assert_eq!(
            page_palette(&s, true).accent,
            palette_for(true, LightTheme::Sage, DarkTheme::Charcoal).accent
        );

        assert!(edit_accent(&mut s, true, [200, 120, 40]));
        assert_eq!(page_palette(&s, true).accent, accent_color([200, 120, 40]));

        let rebuilt = State::new_in(
            Some(sidenote::core::StateStore::new(dir.path().to_path_buf())),
            false,
        );
        assert_eq!(
            page_palette(&rebuilt, false).accent,
            accent_color([18, 52, 86])
        );
        assert_eq!(
            page_palette(&rebuilt, true).accent,
            accent_color([200, 120, 40])
        );

        select_light_choice(&mut s, Choice::BuiltIn(LightTheme::Olive));
        assert_eq!(
            page_palette(&s, false).accent,
            palette_for(false, LightTheme::Olive, DarkTheme::Charcoal).accent
        );

        assert!(undo(&mut s));
        assert_eq!(page_palette(&s, false).accent, accent_color([18, 52, 86]));

        assert!(undo(&mut s));
        assert_eq!(
            page_palette(&s, true).accent,
            palette_for(true, LightTheme::Sage, DarkTheme::Charcoal).accent
        );
    }

    #[test]
    fn undo_walks_back_through_pick_customise_and_accent_and_respects_text_focus() {
        let (_dir, mut s) = test_state();
        s.theme_mode = ThemeMode::Light;
        s.light_theme = LightTheme::Olive;

        select_light_choice(&mut s, Choice::BuiltIn(LightTheme::Sage));
        customise_current(&mut s, false);
        assert!(edit_accent(&mut s, false, [10, 60, 120]));
        assert!(s.hex.shell.appearance.use_my_light_theme);
        assert_eq!(s.hex.shell.appearance.my_light_accent, Some([10, 60, 120]));

        assert!(undo(&mut s));
        assert!(s.hex.shell.appearance.use_my_light_theme);
        assert_eq!(
            s.hex.shell.appearance.my_light_accent,
            Some(base_accent_rgb(false, LightTheme::Sage, s.dark_theme))
        );

        assert!(undo(&mut s));
        assert!(!s.hex.shell.appearance.use_my_light_theme);
        assert_eq!(s.light_theme, LightTheme::Sage);
        assert_eq!(s.hex.shell.appearance.my_light_base, None);

        assert!(undo(&mut s));
        assert_eq!(s.light_theme, LightTheme::Olive);
        assert!(!undo(&mut s));

        s.hex.shell.appearance.light_accent_input.focused = true;
        assert!(text_field_focused(&s, None));
        s.hex.shell.appearance.light_accent_input.focused = false;
        s.hex.shell.appearance.dark_accent_input.focused = true;
        assert!(text_field_focused(&s, None));
        s.hex.shell.appearance.dark_accent_input.focused = false;
        assert!(text_field_focused(&s, Some("my-theme-accent-input")));
        assert!(text_field_focused(&s, Some("ask-input")));
        assert!(!text_field_focused(&s, Some("theme-customise")));
    }

    #[test]
    fn apply_without_editing_in_dark_mode_keeps_dark_accent() {
        let (dir, mut s) = test_state();
        let light_rgb = base_accent_rgb(false, LightTheme::Sage, DarkTheme::Charcoal);
        let dark_rgb = base_accent_rgb(true, LightTheme::Sage, DarkTheme::Charcoal);
        let mut prefs = UiPrefs::load(dir.path());
        prefs.theme_mode = ThemeMode::Dark;
        prefs.light_theme = Some(LightTheme::Sage);
        prefs.dark_theme = Some(DarkTheme::Charcoal);
        UiPrefs::save_appearance_prefs(dir.path(), &prefs).unwrap();

        load(&mut s);
        assert_eq!(
            s.hex.shell.appearance.dark_accent_input.text,
            format_hex_accent(dark_rgb)
        );
        assert_ne!(light_rgb, dark_rgb);

        apply_accent_input(&mut s, false);
        assert_eq!(current_accent_rgb(&s, true), dark_rgb);
        assert_ne!(current_accent_rgb(&s, true), light_rgb);
    }

    #[test]
    fn system_mode_on_dark_system_keeps_dark_accent_after_pick_and_undo() {
        let (dir, mut s) = test_state();
        let mut prefs = UiPrefs::load(dir.path());
        prefs.theme_mode = ThemeMode::System;
        prefs.light_theme = Some(LightTheme::Sage);
        prefs.dark_theme = Some(DarkTheme::Charcoal);
        UiPrefs::save_appearance_prefs(dir.path(), &prefs).unwrap();

        load(&mut s);
        select_dark_choice(&mut s, Choice::BuiltIn(DarkTheme::OliveLayers));
        let layers_accent = base_accent_rgb(true, LightTheme::Sage, DarkTheme::OliveLayers);
        assert_eq!(
            s.hex.shell.appearance.dark_accent_input.text,
            format_hex_accent(layers_accent)
        );
        apply_accent_input(&mut s, true);
        assert_eq!(current_accent_rgb(&s, true), layers_accent);

        assert!(undo(&mut s));
        let charcoal_accent = base_accent_rgb(true, LightTheme::Sage, DarkTheme::Charcoal);
        assert_eq!(
            s.hex.shell.appearance.dark_accent_input.text,
            format_hex_accent(charcoal_accent)
        );
        apply_accent_input(&mut s, true);
        assert_eq!(current_accent_rgb(&s, true), charcoal_accent);
    }

    #[test]
    fn invalid_accent_sets_error_without_writing_and_clears_on_apply_pick_or_undo() {
        let (dir, mut s) = test_state();
        let before = UiPrefs::load(dir.path());

        s.hex.shell.appearance.light_accent_input = TextEdit::new("not-hex");
        apply_accent_input(&mut s, false);
        assert!(s.hex.shell.appearance.accent_error);
        assert_eq!(UiPrefs::load(dir.path()), before);

        s.hex.shell.appearance.light_accent_input = TextEdit::new("#5B7F3A");
        apply_accent_input(&mut s, false);
        assert!(!s.hex.shell.appearance.accent_error);
        assert_eq!(s.light_theme_accent, Some([0x5b, 0x7f, 0x3a]));

        s.hex.shell.appearance.light_accent_input = TextEdit::new("#12345");
        apply_accent_input(&mut s, false);
        assert!(s.hex.shell.appearance.accent_error);
        select_light_choice(&mut s, Choice::BuiltIn(LightTheme::Olive));
        assert!(!s.hex.shell.appearance.accent_error);

        s.hex.shell.appearance.light_accent_input = TextEdit::new("zzzzzz");
        apply_accent_input(&mut s, false);
        assert!(s.hex.shell.appearance.accent_error);
        assert!(undo(&mut s));
        assert!(!s.hex.shell.appearance.accent_error);
    }

    #[test]
    fn contrast_check_flags_low_contrast_accent_and_clears_for_readable_accent() {
        let page = palette_for(false, LightTheme::Olive, DarkTheme::OliveCharcoal);
        assert!(text_contrast_ratio([250, 250, 240], page.bg) < MIN_READABLE_ACCENT_CONTRAST);
        assert!(text_contrast_ratio([40, 60, 20], page.bg) >= MIN_READABLE_ACCENT_CONTRAST);
    }

    #[test]
    fn token_set_reset_one_reset_all_undo_and_restart_keep_light_and_dark_apart() {
        let (dir, mut s) = test_state();
        s.theme_mode = ThemeMode::Light;
        s.light_theme = LightTheme::Olive;
        s.dark_theme = DarkTheme::OliveCharcoal;

        assert!(!token_is_changed(&s, false, ColourToken::Bg));
        assert!(!token_is_changed(&s, false, ColourToken::Accent));

        let light_bg = [240, 236, 224];
        let dark_bg = [20, 24, 18];
        let light_accent = [30, 80, 120];
        assert!(set_token_colour(&mut s, false, ColourToken::Bg, light_bg));
        assert!(s.hex.shell.appearance.use_my_light_theme);
        assert_eq!(
            s.hex.shell.appearance.my_light_base,
            Some(LightTheme::Olive)
        );
        assert!(token_is_changed(&s, false, ColourToken::Bg));
        assert!(!token_is_changed(&s, true, ColourToken::Bg));
        assert_eq!(current_token_rgb(&s, false, ColourToken::Bg), light_bg);

        assert!(set_token_colour(
            &mut s,
            false,
            ColourToken::Accent,
            light_accent
        ));
        assert!(set_token_colour(&mut s, true, ColourToken::Bg, dark_bg));
        assert_eq!(current_token_rgb(&s, false, ColourToken::Bg), light_bg);
        assert_eq!(current_token_rgb(&s, true, ColourToken::Bg), dark_bg);
        assert!(token_is_changed(&s, false, ColourToken::Accent));

        let mut reloaded = State::new_in(
            Some(sidenote::core::StateStore::new(dir.path().to_path_buf())),
            false,
        );
        load(&mut reloaded);
        assert_eq!(
            current_token_rgb(&reloaded, false, ColourToken::Bg),
            light_bg
        );
        assert_eq!(
            current_token_rgb(&reloaded, false, ColourToken::Accent),
            light_accent
        );
        assert_eq!(current_token_rgb(&reloaded, true, ColourToken::Bg), dark_bg);

        assert!(reset_token_colour(&mut s, false, ColourToken::Bg));
        assert!(!token_is_changed(&s, false, ColourToken::Bg));
        assert!(token_is_changed(&s, false, ColourToken::Accent));
        assert!(token_is_changed(&s, true, ColourToken::Bg));

        assert!(undo(&mut s));
        assert!(token_is_changed(&s, false, ColourToken::Bg));
        assert_eq!(current_token_rgb(&s, false, ColourToken::Bg), light_bg);

        assert!(reset_all_colours(&mut s, false));
        assert!(!token_is_changed(&s, false, ColourToken::Bg));
        assert!(!token_is_changed(&s, false, ColourToken::Accent));
        assert!(token_is_changed(&s, true, ColourToken::Bg));
        assert_eq!(current_token_rgb(&s, true, ColourToken::Bg), dark_bg);

        assert!(undo(&mut s));
        assert!(token_is_changed(&s, false, ColourToken::Bg));
        assert!(token_is_changed(&s, false, ColourToken::Accent));
    }

    #[test]
    fn my_theme_preview_shows_the_saved_colours() {
        let (_dir, s) = test_state();
        let empty = BTreeMap::new();
        let colors = BTreeMap::from([
            (ColourToken::Bg.id().to_owned(), [9, 9, 9]),
            (ColourToken::SideBg.id().to_owned(), [8, 8, 8]),
        ]);
        for dark in [false, true] {
            let pair =
                |colors| preview_pair(dark, s.light_theme, s.dark_theme, Some([1, 2, 3]), colors);
            let (page, side) = pair(&colors);
            assert_eq!(page.bg, accent_color([9, 9, 9]));
            assert_eq!(side.side, accent_color([8, 8, 8]));
            assert_ne!(pair(&empty).0.bg, page.bg);
        }
    }

    #[test]
    fn reset_on_a_builtin_theme_leaves_the_saved_my_theme_alone() {
        let (_dir, mut s) = test_state();
        for dark in [false, true] {
            assert!(set_token_colour(&mut s, dark, ColourToken::Bg, [9, 9, 9]));
            assert!(my_theme_active(&s, dark));
        }
        select_light_choice(&mut s, Choice::BuiltIn(LightTheme::Rose));
        select_dark_choice(&mut s, Choice::BuiltIn(DarkTheme::Lime));
        for dark in [false, true] {
            assert!(!my_theme_active(&s, dark));
            assert!(!reset_all_colours(&mut s, dark));
            assert!(!reset_token_colour(&mut s, dark, ColourToken::Bg));
        }
        let light = LIGHT_THEMES
            .iter()
            .find(|(t, _, _)| *t == LightTheme::Rose)
            .map(|t| t.2);
        let dark = DARK_THEMES
            .iter()
            .find(|(t, _, _)| *t == DarkTheme::Lime)
            .map(|t| t.2);
        assert_eq!(Some(base_label(&s, false)), light);
        assert_eq!(Some(base_label(&s, true)), dark);

        select_light_choice(&mut s, Choice::MyTheme);
        select_dark_choice(&mut s, Choice::MyTheme);
        for dark in [false, true] {
            assert_eq!(current_token_rgb(&s, dark, ColourToken::Bg), [9, 9, 9]);
            assert!(reset_all_colours(&mut s, dark));
        }
    }

    #[test]
    fn first_change_on_a_builtin_does_not_bring_back_an_older_my_theme() {
        let (_dir, mut s) = test_state();
        for dark in [false, true] {
            assert!(set_token_colour(&mut s, dark, ColourToken::Bg, [9, 9, 9]));
            assert!(set_token_colour(
                &mut s,
                dark,
                ColourToken::Accent,
                [8, 8, 8]
            ));
        }
        select_light_choice(&mut s, Choice::BuiltIn(LightTheme::Rose));
        select_dark_choice(&mut s, Choice::BuiltIn(DarkTheme::Lime));

        for dark in [false, true] {
            let bg = current_token_rgb(&s, dark, ColourToken::Bg);
            let accent = current_token_rgb(&s, dark, ColourToken::Accent);
            assert!(set_token_colour(&mut s, dark, ColourToken::Ink, [7, 7, 7]));
            assert_eq!(current_token_rgb(&s, dark, ColourToken::Bg), bg);
            assert_eq!(current_token_rgb(&s, dark, ColourToken::Accent), accent);
            assert!(undo(&mut s));
        }
        select_light_choice(&mut s, Choice::MyTheme);
        assert_eq!(current_token_rgb(&s, false, ColourToken::Bg), [9, 9, 9]);
    }

    #[test]
    fn opening_theme_file_replaces_my_theme_as_one_undo_step_and_cancel_changes_nothing() {
        let (dir, mut s) = test_state();
        assert!(set_token_colour(
            &mut s,
            false,
            ColourToken::Bg,
            [240, 236, 224]
        ));
        assert!(set_token_colour(
            &mut s,
            false,
            ColourToken::Accent,
            [30, 80, 120]
        ));

        let before = snapshot(&s);
        theme_file_event(&mut s, ThemeFileMsg::Opened(Ok(None)));
        assert_eq!(snapshot(&s), before);

        let opened = ThemeFile {
            light: Some(ThemeColours {
                base: LightTheme::Rose,
                accent: Some([120, 40, 80]),
                colors: BTreeMap::from([(ColourToken::Card.id().into(), [255, 248, 246])]),
            }),
            dark: Some(ThemeColours {
                base: DarkTheme::OliveLayers,
                accent: None,
                colors: BTreeMap::from([(ColourToken::SideBg.id().into(), [20, 24, 18])]),
            }),
        };
        theme_file_event(&mut s, ThemeFileMsg::Opened(Ok(Some(opened))));
        assert_eq!(s.hex.shell.appearance.my_light_base, Some(LightTheme::Rose));
        assert_eq!(s.hex.shell.appearance.my_light_accent, Some([120, 40, 80]));
        assert_eq!(
            s.hex.shell.appearance.my_dark_base,
            Some(DarkTheme::OliveLayers)
        );
        assert!(token_is_changed(&s, true, ColourToken::SideBg));
        let mut reloaded = State::new_in(
            Some(sidenote::core::StateStore::new(dir.path().to_path_buf())),
            false,
        );
        load(&mut reloaded);
        for state in [&s, &reloaded] {
            assert_eq!(state.light_theme, LightTheme::Rose);
            assert_eq!(state.dark_theme, DarkTheme::OliveLayers);
        }

        assert!(undo(&mut s));
        assert_eq!(snapshot(&s), before);
        assert_eq!(s.hex.shell.appearance.my_light_base, before.my_light_base);
        assert_eq!(
            s.hex.shell.appearance.my_light_accent,
            before.my_light_accent
        );
        assert_eq!(
            s.hex.shell.appearance.my_light_colors,
            before.my_light_colors
        );
        assert_eq!(s.hex.shell.appearance.my_dark_base, before.my_dark_base);
    }

    #[test]
    fn appearance_save_writes_theme_and_look_keeps_other_keys_and_undo_restores_both() {
        let (dir, mut s) = test_state();
        let file = dir.path().join("local").join("ui.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(
            &file,
            serde_json::to_vec(&serde_json::json!({
                "show_full_titles": true,
                "future_setting": "kept",
            }))
            .unwrap(),
        )
        .unwrap();

        let mut next = snapshot(&s);
        next.light_theme = LightTheme::Rose;
        next.look = LookShape {
            app_font: AppFont::Inter,
            title_font: TitleFont::Figtree,
            text_size_tenths: 155,
            line_height_tenths: 18,
            corners: 20,
            row_height: RowHeight::Roomy,
            sidebar_width: 228,
            icon_lines: IconLines::Bold,
            shadows_enabled: false,
            movement_mode: MovementMode::Off,
        };
        assert!(commit_change(&mut s, next));

        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(saved["light_theme"], "rose");
        assert_eq!(saved["app_font"], "inter");
        assert_eq!(saved["title_font"], "figtree");
        assert_eq!(saved["text_size_tenths"], 155);
        assert_eq!(saved["line_height_tenths"], 18);
        assert_eq!(saved["corners"], 20);
        assert_eq!(saved["row_height"], "roomy");
        assert_eq!(saved["sidebar_width"], 228);
        assert_eq!(saved["icon_lines"], "bold");
        assert_eq!(saved["shadows_enabled"], false);
        assert_eq!(saved["movement_mode"], "off");
        assert_eq!(saved["show_full_titles"], true);
        assert_eq!(saved["future_setting"], "kept");

        assert!(undo(&mut s));
        assert_eq!(s.light_theme, LightTheme::Olive);
        assert_eq!(s.app_font, AppFont::Figtree);
        assert_eq!(s.text_size_tenths, DEFAULT_TEXT_SIZE_TENTHS);
        assert_eq!(s.corners, DEFAULT_CORNERS);
        assert_eq!(s.row_height, RowHeight::Normal);
        assert_eq!(s.sidebar_width, DEFAULT_SIDEBAR_WIDTH);

        let restored: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(restored["light_theme"], "olive");
        assert_eq!(restored["app_font"], "figtree");
        assert_eq!(restored["text_size_tenths"], DEFAULT_TEXT_SIZE_TENTHS);
        assert_eq!(restored["corners"], DEFAULT_CORNERS);
        assert_eq!(restored["row_height"], "normal");
        assert_eq!(restored["sidebar_width"], DEFAULT_SIDEBAR_WIDTH);
        assert_eq!(restored["show_full_titles"], true);
        assert_eq!(restored["future_setting"], "kept");
    }

    #[test]
    fn failed_appearance_save_keeps_old_file_and_old_look() {
        let (dir, mut s) = test_state();
        let file = dir.path().join("local").join("ui.json");
        let lock = dir.path().join("local").join("ui.lock");

        let mut initial = snapshot(&s);
        initial.light_theme = LightTheme::Sage;
        initial.look = LookShape::default();
        assert!(commit_change(&mut s, initial));
        let before = std::fs::read(&file).unwrap();

        let _ = std::fs::remove_file(&lock);
        std::fs::create_dir_all(&lock).unwrap();

        let mut next = snapshot(&s);
        next.light_theme = LightTheme::Rose;
        next.look.app_font = AppFont::Inter;
        next.look.text_size_tenths = 160;
        next.look.sidebar_width = 240;
        assert!(!commit_change(&mut s, next));
        assert!(s.theme_choice_save_failed);
        assert_eq!(s.light_theme, LightTheme::Sage);
        assert_eq!(s.app_font, AppFont::Figtree);
        assert_eq!(s.text_size_tenths, DEFAULT_TEXT_SIZE_TENTHS);
        assert_eq!(s.corners, DEFAULT_CORNERS);
        assert_eq!(s.row_height, RowHeight::Normal);
        assert_eq!(s.sidebar_width, DEFAULT_SIDEBAR_WIDTH);
        assert_eq!(std::fs::read(&file).unwrap(), before);

        let opened = ThemeFile {
            light: Some(ThemeColours {
                base: LightTheme::Rose,
                accent: Some([120, 40, 80]),
                colors: BTreeMap::new(),
            }),
            dark: None,
        };
        theme_file_event(&mut s, ThemeFileMsg::Opened(Ok(Some(opened))));
        assert!(s.theme_choice_save_failed);
        assert_eq!(
            s.hex.shell.appearance.theme_file_status,
            Some(("Could not save the opened theme. Try again.".into(), true))
        );
        assert_eq!(std::fs::read(&file).unwrap(), before);

        std::fs::remove_dir(&lock).unwrap();
        let mut updated = snapshot(&s);
        updated.light_theme = LightTheme::Olive;
        updated.look.app_font = AppFont::Inter;
        assert!(commit_change(&mut s, updated));
        let after_update = std::fs::read(&file).unwrap();

        let _ = std::fs::remove_file(&lock);
        std::fs::create_dir_all(&lock).unwrap();
        assert!(!undo(&mut s));
        assert!(s.theme_choice_save_failed);
        assert_eq!(s.light_theme, LightTheme::Olive);
        assert_eq!(s.app_font, AppFont::Inter);
        assert_eq!(std::fs::read(&file).unwrap(), after_update);

        std::fs::remove_dir(&lock).unwrap();
        assert!(undo(&mut s));
        assert!(!s.theme_choice_save_failed);
        assert_eq!(s.light_theme, LightTheme::Sage);
        assert_eq!(s.app_font, AppFont::Figtree);
    }
}
