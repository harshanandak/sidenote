use super::{
    El, Kit, Palette, State, TextEdit, TextInput, Tx, UiPrefs, col, group_highlight, roles, row,
    row_field_kit,
};
use crate::ui::cards::panel;
use crate::ui::kit::tokens::{Size, Space};
use crate::ui::theme::{
    accent_color, accent_is_readable, base_accent_rgb, format_hex_accent, palette_for,
    palette_for_custom, parse_hex_accent, sidebar_palette_for, sidebar_palette_for_custom,
};
use crate::ui::widgets::{ButtonRole, button};
use rune::{Key, KeyEvent, Mods, el};
use sidenote::core::{DarkTheme, LightTheme, ThemeMode};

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
enum LightChoice {
    BuiltIn(LightTheme),
    MyTheme,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DarkChoice {
    BuiltIn(DarkTheme),
    MyTheme,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
    accent_input: TextEdit,
    undo_stack: Vec<Snapshot>,
}

pub(super) fn load(s: &mut State) {
    let prefs = UiPrefs::load(&s.store.root);
    s.theme_mode = prefs.theme_mode;
    s.light_theme = prefs.resolved_light_theme();
    s.dark_theme = prefs.resolved_dark_theme();
    s.hex.shell.appearance = AppearanceUi {
        loaded: true,
        use_my_light_theme: prefs.is_my_light_active(),
        use_my_dark_theme: prefs.is_my_dark_active(),
        my_light_base: prefs.my_light_base,
        my_dark_base: prefs.my_dark_base,
        my_light_accent: prefs.custom_accent,
        my_dark_accent: prefs.my_dark_accent,
        accent_input: TextEdit::default(),
        undo_stack: Vec::new(),
    };
    sync_accent_input(s, false);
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
    }
}

fn apply_snapshot(s: &mut State, snap: Snapshot) {
    s.theme_mode = snap.theme_mode;
    s.light_theme = snap.light_theme;
    s.dark_theme = snap.dark_theme;
    let ui = &mut s.hex.shell.appearance;
    ui.use_my_light_theme = snap.use_my_light_theme;
    ui.use_my_dark_theme = snap.use_my_dark_theme;
    ui.my_light_base = snap.my_light_base;
    ui.my_dark_base = snap.my_dark_base;
    ui.my_light_accent = snap.my_light_accent;
    ui.my_dark_accent = snap.my_dark_accent;
}

fn persist_snapshot(s: &State, snap: Snapshot) -> std::io::Result<()> {
    let mut prefs = UiPrefs::load(&s.store.root);
    prefs.theme_mode = snap.theme_mode;
    prefs.light_theme = Some(snap.light_theme);
    prefs.dark_theme = Some(snap.dark_theme);
    prefs.use_my_light_theme = snap.use_my_light_theme;
    prefs.use_my_dark_theme = snap.use_my_dark_theme;
    prefs.my_light_base = snap.my_light_base;
    prefs.my_dark_base = snap.my_dark_base;
    prefs.custom_accent = snap.my_light_accent;
    prefs.my_dark_accent = snap.my_dark_accent;
    UiPrefs::save_my_theme_prefs(&s.store.root, &prefs)
}

fn active_light_accent(s: &State) -> Option<[u8; 3]> {
    let ui = &s.hex.shell.appearance;
    (ui.use_my_light_theme && ui.my_light_base.is_some())
        .then_some(ui.my_light_accent)
        .flatten()
}

fn active_dark_accent(s: &State) -> Option<[u8; 3]> {
    let ui = &s.hex.shell.appearance;
    (ui.use_my_dark_theme && ui.my_dark_base.is_some())
        .then_some(ui.my_dark_accent)
        .flatten()
}

fn current_accent_rgb(s: &State, dark: bool) -> [u8; 3] {
    let ui = &s.hex.shell.appearance;
    if dark {
        let base = ui.my_dark_base.unwrap_or(s.dark_theme);
        if ui.use_my_dark_theme && ui.my_dark_base.is_some() {
            ui.my_dark_accent
                .unwrap_or_else(|| base_accent_rgb(true, s.light_theme, base))
        } else {
            base_accent_rgb(true, s.light_theme, s.dark_theme)
        }
    } else {
        let base = ui.my_light_base.unwrap_or(s.light_theme);
        if ui.use_my_light_theme && ui.my_light_base.is_some() {
            ui.my_light_accent
                .unwrap_or_else(|| base_accent_rgb(false, base, s.dark_theme))
        } else {
            base_accent_rgb(false, s.light_theme, s.dark_theme)
        }
    }
}

fn sync_accent_input(s: &mut State, dark: bool) {
    let text = format_hex_accent(current_accent_rgb(s, dark));
    s.hex.shell.appearance.accent_input = TextEdit::new(&text);
}

fn commit_change(s: &mut State, next: Snapshot, dark: bool) -> bool {
    let prev = snapshot(s);
    if prev == next {
        return false;
    }
    let failed = persist_snapshot(s, next).is_err();
    s.theme_choice_save_failed = failed;
    if failed {
        return false;
    }
    s.hex.shell.appearance.undo_stack.push(prev);
    apply_snapshot(s, next);
    sync_accent_input(s, dark);
    true
}

pub(super) fn on_key(s: &mut State, e: &KeyEvent, tx: &Tx) -> bool {
    let is_undo = matches!(&e.key, Key::Text(t) if t.eq_ignore_ascii_case("z"))
        && e.mods.ctrl
        && !e.mods.shift
        && !e.mods.alt;
    if !is_undo || text_field_focused(s, tx.focused()) {
        return false;
    }
    undo(s)
}

fn text_field_focused(s: &State, focused_key: Option<&str>) -> bool {
    s.hex.filter.focused
        || s.question.focused
        || s.search.focused
        || s.hex.shell.appearance.accent_input.focused
        || matches!(focused_key, Some("my-theme-accent-input" | "ask-input"))
}

pub(super) fn undo(s: &mut State) -> bool {
    let Some(prev) = s.hex.shell.appearance.undo_stack.pop() else {
        return false;
    };
    let failed = persist_snapshot(s, prev).is_err();
    s.theme_choice_save_failed = failed;
    if failed {
        s.hex.shell.appearance.undo_stack.push(prev);
        return false;
    }
    apply_snapshot(s, prev);
    sync_accent_input(s, s.theme_mode == ThemeMode::Dark);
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
        .gap(Space::X12)
        .px(Space::X4)
        .py(Space::X14)
        .border_sides([1.0, 0.0, 0.0, 0.0], p.line)
        .children(
            MODES
                .into_iter()
                .enumerate()
                .map(|(index, (mode, key, label))| {
                    let selected = s.theme_mode == mode;
                    let dark = mode.is_dark(system_dark);
                    let light_base = if dark {
                        s.light_theme
                    } else if ui.use_my_light_theme {
                        ui.my_light_base.unwrap_or(s.light_theme)
                    } else {
                        s.light_theme
                    };
                    let dark_base = if dark && ui.use_my_dark_theme {
                        ui.my_dark_base.unwrap_or(s.dark_theme)
                    } else {
                        s.dark_theme
                    };
                    let accent = if dark {
                        active_dark_accent(s)
                    } else {
                        active_light_accent(s)
                    };
                    let preview = palette_for_custom(dark, light_base, dark_base, accent);
                    let preview_side =
                        sidebar_palette_for_custom(dark, light_base, dark_base, accent, preview);
                    radio_tile(
                        Tile {
                            key,
                            label,
                            index,
                            total: MODES.len(),
                            selected,
                            preview,
                            preview_side,
                            height: 84.0,
                            page: p,
                        },
                        move |s: &mut State| select_mode(s, mode, system_dark),
                    )
                }),
        );
    let mode_section = col()
        .key("sidenote-theme-mode")
        .w_full()
        .min_w(Space::X0)
        .mt(Space::X16)
        .gap(Space::X6)
        .fill(group_highlight(s, "sidenote-theme-mode", p))
        .child(roles::CONTROL.bold().line("Mode", p.soft).ml(Space::X4))
        .child(control)
        .children(s.hex.shell.theme_mode_save_failed.then(|| {
            roles::SMALL
                .wrap("Could not save the theme. Try again.", p.warn)
                .role("alert")
        }));
    let mut light_options: Vec<(LightChoice, &'static str, &'static str, Palette, Palette)> =
        LIGHT_THEMES
            .into_iter()
            .map(|(theme, key, label)| {
                let preview = palette_for(false, theme, s.dark_theme);
                let preview_side = sidebar_palette_for(false, theme, s.dark_theme, preview);
                (
                    LightChoice::BuiltIn(theme),
                    key,
                    label,
                    preview,
                    preview_side,
                )
            })
            .collect();
    if let Some(base) = ui.my_light_base {
        let preview = palette_for_custom(false, base, s.dark_theme, ui.my_light_accent);
        let preview_side =
            sidebar_palette_for_custom(false, base, s.dark_theme, ui.my_light_accent, preview);
        light_options.push((
            LightChoice::MyTheme,
            "theme-light-my",
            "My theme",
            preview,
            preview_side,
        ));
    }
    let light_current = if ui.use_my_light_theme && ui.my_light_base.is_some() {
        LightChoice::MyTheme
    } else {
        LightChoice::BuiltIn(s.light_theme)
    };
    let light_section = theme_group(ThemeGroup {
        section_key: "sidenote-light-theme",
        group_key: "sidenote-light-theme-options",
        heading: "When it is light",
        group_label: "Light theme",
        options: light_options,
        current: light_current,
        page: p,
        on_select: select_light_choice,
    });
    let mut dark_options: Vec<(DarkChoice, &'static str, &'static str, Palette, Palette)> =
        DARK_THEMES
            .into_iter()
            .map(|(theme, key, label)| {
                let preview = palette_for(true, s.light_theme, theme);
                let preview_side = sidebar_palette_for(true, s.light_theme, theme, preview);
                (
                    DarkChoice::BuiltIn(theme),
                    key,
                    label,
                    preview,
                    preview_side,
                )
            })
            .collect();
    if let Some(base) = ui.my_dark_base {
        let preview = palette_for_custom(true, s.light_theme, base, ui.my_dark_accent);
        let preview_side =
            sidebar_palette_for_custom(true, s.light_theme, base, ui.my_dark_accent, preview);
        dark_options.push((
            DarkChoice::MyTheme,
            "theme-dark-my",
            "My theme",
            preview,
            preview_side,
        ));
    }
    let dark_current = if ui.use_my_dark_theme && ui.my_dark_base.is_some() {
        DarkChoice::MyTheme
    } else {
        DarkChoice::BuiltIn(s.dark_theme)
    };
    let dark_section = theme_group(ThemeGroup {
        section_key: "sidenote-dark-theme",
        group_key: "sidenote-dark-theme-options",
        heading: "When it is dark",
        group_label: "Dark theme",
        options: dark_options,
        current: dark_current,
        page: p,
        on_select: select_dark_choice,
    });
    col()
        .w_full()
        .min_w(Space::X0)
        .child(mode_section)
        .child(light_section)
        .child(dark_section)
        .child(my_theme_section(s, k, p, showing_dark, system_dark))
        .children(s.theme_choice_save_failed.then(|| {
            roles::SMALL
                .wrap("Could not save the theme. Try again.", p.warn)
                .role("alert")
        }))
}

fn my_theme_section(s: &State, k: &Kit, p: Palette, showing_dark: bool, system_dark: bool) -> El {
    let ui = &s.hex.shell.appearance;
    let accent_rgb = current_accent_rgb(s, showing_dark);
    let accent_hex = format_hex_accent(accent_rgb);
    let (base_light, base_dark) = if showing_dark {
        (s.light_theme, ui.my_dark_base.unwrap_or(s.dark_theme))
    } else {
        (ui.my_light_base.unwrap_or(s.light_theme), s.dark_theme)
    };
    let page_preview = palette_for(showing_dark, base_light, base_dark);
    let low_contrast = !accent_is_readable(accent_rgb, page_preview.bg);
    let has_my_theme = if showing_dark {
        ui.my_dark_base.is_some()
    } else {
        ui.my_light_base.is_some()
    };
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
    let input = TextInput::new(&ui.accent_input)
        .height(Size::CONTROL)
        .label("Accent colour")
        .placeholder(&accent_hex)
        .on_edit(|s: &mut State| &mut s.hex.shell.appearance.accent_input)
        .on_submit(move |s: &mut State, _| apply_accent_input(s, system_dark))
        .build(&row_field_kit(k, p))
        .key("my-theme-accent-input")
        .w(112.0);
    let accent_row = col()
        .w_full()
        .border_sides([1.0, 0.0, 0.0, 0.0], p.line)
        .px(Space::X14)
        .py(Space::X12)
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
                        .child(roles::CONTROL.line("Accent colour", p.ink))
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
                        .children(has_my_theme.then(|| {
                            button("Reset", "my-theme-reset", ButtonRole::Ghost, p)
                                .on_press(move |s: &mut State| reset_accent(s, system_dark))
                        })),
                ),
        )
        .children(low_contrast.then(|| {
            roles::SMALL
                .wrap(
                    "This accent is hard to read on this page (below 4.5:1).",
                    p.warn,
                )
                .key("my-theme-contrast-warning")
                .role("status")
        }));
    col()
        .key("sidenote-my-theme")
        .w_full()
        .min_w(Space::X0)
        .mt(Space::X16)
        .gap(Space::X6)
        .child(roles::CONTROL.bold().line("Your own", p.soft).ml(Space::X4))
        .child(panel(p).w_full().child(customise_row).child(accent_row))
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
    preview: Palette,
    preview_side: Palette,
    height: f32,
    page: Palette,
}

fn theme_group<T: Copy + Eq + 'static>(group: ThemeGroup<T>) -> El {
    let total = group.options.len();
    let width = rune::memo::layout_with(group.group_key, |rect| rect[2]).unwrap_or(560.0);
    let columns = if width >= 560.0 {
        total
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
                    preview,
                    preview_side,
                    height: 60.0,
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
                .gap(Space::X12)
                .children(row_items),
        );
    }
    let control = col()
        .key(group.group_key)
        .role("radiogroup")
        .label(group.group_label)
        .focus_group()
        .w_full()
        .gap(Space::X12)
        .px(Space::X4)
        .py(Space::X14)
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
    col()
        .key(tile.key)
        .role("radio")
        .label(tile.label)
        .position_in_set(tile.index + 1, tile.total)
        .focusable(true)
        .focus_selected(tile.selected)
        .focus_ring(2.0, 1.0, tile.page.accent)
        .cursor(rune::Cursor::Pointer)
        .items_center()
        .gap(Space::X6)
        .child(mode_preview(
            tile.key,
            tile.preview,
            tile.preview_side,
            tile.height,
            tile.selected,
            tile.page,
        ))
        .child(
            roles::CONTROL
                .line(tile.label, tile.page.ink)
                .key("label")
                .a11y_hidden(),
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
        })
}

fn select_mode(s: &mut State, mode: ThemeMode, system_dark: bool) {
    let mut next = snapshot(s);
    next.theme_mode = mode;
    if snapshot(s) == next {
        s.hex.shell.theme_mode_save_failed = false;
        return;
    }
    let ok = commit_change(s, next, mode.is_dark(system_dark));
    s.hex.shell.theme_mode_save_failed = !ok;
}

fn select_light_choice(s: &mut State, choice: LightChoice) {
    let mut next = snapshot(s);
    match choice {
        LightChoice::BuiltIn(theme) => {
            next.light_theme = theme;
            next.use_my_light_theme = false;
        }
        LightChoice::MyTheme => {
            if next.my_light_base.is_some() {
                next.use_my_light_theme = true;
            }
        }
    }
    commit_change(s, next, s.theme_mode == ThemeMode::Dark);
}

fn select_dark_choice(s: &mut State, choice: DarkChoice) {
    let mut next = snapshot(s);
    match choice {
        DarkChoice::BuiltIn(theme) => {
            next.dark_theme = theme;
            next.use_my_dark_theme = false;
        }
        DarkChoice::MyTheme => {
            if next.my_dark_base.is_some() {
                next.use_my_dark_theme = true;
            }
        }
    }
    commit_change(s, next, s.theme_mode == ThemeMode::Dark);
}

fn customise_current(s: &mut State, system_dark: bool) {
    let dark = s.theme_mode.is_dark(system_dark);
    let mut next = snapshot(s);
    if dark {
        let base = next.dark_theme;
        next.my_dark_base = Some(base);
        next.my_dark_accent = Some(base_accent_rgb(true, next.light_theme, base));
        next.use_my_dark_theme = true;
    } else {
        let base = next.light_theme;
        next.my_light_base = Some(base);
        next.my_light_accent = Some(base_accent_rgb(false, base, next.dark_theme));
        next.use_my_light_theme = true;
    }
    commit_change(s, next, dark);
}

fn edit_accent(s: &mut State, dark: bool, rgb: [u8; 3]) -> bool {
    let mut next = snapshot(s);
    if dark {
        if !next.use_my_dark_theme || next.my_dark_base.is_none() {
            next.my_dark_base = Some(next.dark_theme);
            next.use_my_dark_theme = true;
        }
        next.my_dark_accent = Some(rgb);
    } else {
        if !next.use_my_light_theme || next.my_light_base.is_none() {
            next.my_light_base = Some(next.light_theme);
            next.use_my_light_theme = true;
        }
        next.my_light_accent = Some(rgb);
    }
    commit_change(s, next, dark)
}

fn apply_accent_input(s: &mut State, system_dark: bool) {
    let Some(rgb) = parse_hex_accent(&s.hex.shell.appearance.accent_input.text) else {
        return;
    };
    edit_accent(s, s.theme_mode.is_dark(system_dark), rgb);
}

fn reset_accent(s: &mut State, system_dark: bool) {
    let dark = s.theme_mode.is_dark(system_dark);
    let mut next = snapshot(s);
    if dark {
        let Some(base) = next.my_dark_base else {
            return;
        };
        next.my_dark_accent = Some(base_accent_rgb(true, next.light_theme, base));
    } else {
        let Some(base) = next.my_light_base else {
            return;
        };
        next.my_light_accent = Some(base_accent_rgb(false, base, next.dark_theme));
    }
    commit_change(s, next, dark);
}

fn mode_preview(
    key: &str,
    preview: Palette,
    preview_side: Palette,
    height: f32,
    selected: bool,
    page: Palette,
) -> El {
    let (pad, gap, bar_h) = if height < 80.0 {
        (8.0, 4.0, 8.0)
    } else {
        (10.0, 6.0, 12.0)
    };
    let bar = |width, fill| el().w_frac(width).h(bar_h).radius(4.0).fill(fill);
    let thumbnail = row()
        .key(format!("{key}-preview"))
        .w_full()
        .h(height)
        .radius(8.0)
        .clip_rounded(8.0)
        .fill(preview.bg)
        .border(1.0, preview.line)
        .border_layout()
        .child(el().w_frac(0.28).h_full().fill(preview_side.side))
        .child(
            col()
                .grow(1.0)
                .padding(pad)
                .gap(gap)
                .child(bar(1.0, preview.card))
                .child(bar(0.6, preview.card))
                .child(bar(0.4, preview.button_fill)),
        );
    col()
        .w_full()
        .a11y_hidden()
        .child(thumbnail)
        .children(selected.then(|| {
            el().key(format!("{key}-selection"))
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .radius(8.0)
                .border(2.0, page.accent)
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme::{palette_for, palette_for_custom};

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

        select_light_choice(&mut s, LightChoice::BuiltIn(LightTheme::Olive));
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

        reset_accent(&mut s, false);
        assert_eq!(s.hex.shell.appearance.my_light_accent, Some(base_accent));
        let custom = palette_for_custom(false, LightTheme::Rose, s.dark_theme, Some(base_accent));
        let base = palette_for(false, LightTheme::Rose, s.dark_theme);
        assert_eq!(custom.accent, base.accent);
    }

    #[test]
    fn undo_walks_back_through_pick_customise_and_accent_and_respects_text_focus() {
        let (_dir, mut s) = test_state();
        s.theme_mode = ThemeMode::Light;
        s.light_theme = LightTheme::Olive;

        select_light_choice(&mut s, LightChoice::BuiltIn(LightTheme::Sage));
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

        s.hex.shell.appearance.accent_input.focused = true;
        assert!(text_field_focused(&s, None));
        s.hex.shell.appearance.accent_input.focused = false;
        assert!(text_field_focused(&s, Some("my-theme-accent-input")));
        assert!(text_field_focused(&s, Some("ask-input")));
        assert!(!text_field_focused(&s, Some("theme-customise")));
    }

    #[test]
    fn contrast_check_flags_low_contrast_accent_and_clears_for_readable_accent() {
        let page = palette_for(false, LightTheme::Olive, DarkTheme::OliveCharcoal);
        assert!(!accent_is_readable([250, 250, 240], page.bg));
        assert!(accent_is_readable([40, 60, 20], page.bg));
    }
}
