use super::{El, Palette, State, UiPrefs, col, group_highlight, roles, row};
use crate::ui::theme::{palette_for, sidebar_palette_for};
use rune::{Key, Mods, el};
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

pub(super) fn mode_picker(s: &State, p: Palette, system_dark: bool) -> El {
    let control = row()
        .key("sidenote-theme-options")
        .role("radiogroup")
        .label("Sidenote theme mode")
        .focus_group()
        .w_full()
        .equal_columns(MODES.len())
        .gap(12.0)
        .px(4.0)
        .py(14.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], p.line)
        .children(
            MODES
                .into_iter()
                .enumerate()
                .map(|(index, (mode, key, label))| {
                    let selected = s.theme_mode == mode;
                    let dark = mode.is_dark(system_dark);
                    let preview = palette_for(dark, s.light_theme, s.dark_theme);
                    let preview_side =
                        sidebar_palette_for(dark, s.light_theme, s.dark_theme, preview);
                    radio_tile(
                        key,
                        label,
                        index,
                        MODES.len(),
                        selected,
                        preview,
                        preview_side,
                        84.0,
                        p,
                        move |s: &mut State| select_mode(s, mode),
                    )
                }),
        );
    let mode_section = col()
        .key("sidenote-theme-mode")
        .w_full()
        .min_w(0.0)
        .mt(16.0)
        .gap(6.0)
        .fill(group_highlight(s, "sidenote-theme-mode", p))
        .child(roles::CONTROL.bold().line("Mode", p.soft).ml(4.0))
        .child(control)
        .children(s.hex.shell.theme_mode_save_failed.then(|| {
            roles::SMALL
                .wrap("Could not save the theme. Try again.", p.warn)
                .role("alert")
        }));
    let light_section = theme_group(
        "sidenote-light-theme",
        "sidenote-light-theme-options",
        "When it is light",
        "Light theme",
        LIGHT_THEMES
            .into_iter()
            .map(|(theme, key, label)| {
                let preview = palette_for(false, theme, s.dark_theme);
                let preview_side = sidebar_palette_for(false, theme, s.dark_theme, preview);
                (theme, key, label, preview, preview_side)
            })
            .collect(),
        s.light_theme,
        p,
        select_light_theme,
    );
    let dark_section = theme_group(
        "sidenote-dark-theme",
        "sidenote-dark-theme-options",
        "When it is dark",
        "Dark theme",
        DARK_THEMES
            .into_iter()
            .map(|(theme, key, label)| {
                let preview = palette_for(true, s.light_theme, theme);
                let preview_side = sidebar_palette_for(true, s.light_theme, theme, preview);
                (theme, key, label, preview, preview_side)
            })
            .collect(),
        s.dark_theme,
        p,
        select_dark_theme,
    );
    col()
        .w_full()
        .min_w(0.0)
        .child(mode_section)
        .child(light_section)
        .child(dark_section)
        .children(s.theme_choice_save_failed.then(|| {
            roles::SMALL
                .wrap("Could not save the theme. Try again.", p.warn)
                .role("alert")
        }))
}

#[allow(clippy::too_many_arguments)]
fn theme_group<T: Copy + Eq + 'static>(
    section_key: &'static str,
    group_key: &'static str,
    heading: &'static str,
    group_label: &'static str,
    options: Vec<(T, &'static str, &'static str, Palette, Palette)>,
    current: T,
    page: Palette,
    on_select: fn(&mut State, T),
) -> El {
    let total = options.len();
    let control = row()
        .key(group_key)
        .role("radiogroup")
        .label(group_label)
        .focus_group()
        .w_full()
        .equal_columns(total)
        .gap(12.0)
        .px(4.0)
        .py(14.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], page.line)
        .children(options.into_iter().enumerate().map(
            |(index, (theme, key, label, preview, preview_side))| {
                let selected = current == theme;
                radio_tile(
                    key,
                    label,
                    index,
                    total,
                    selected,
                    preview,
                    preview_side,
                    60.0,
                    page,
                    move |s: &mut State| on_select(s, theme),
                )
            },
        ));
    col()
        .key(section_key)
        .w_full()
        .min_w(0.0)
        .mt(16.0)
        .gap(6.0)
        .child(roles::CONTROL.bold().line(heading, page.soft).ml(4.0))
        .child(control)
}

#[allow(clippy::too_many_arguments)]
fn radio_tile(
    key: &'static str,
    label: &'static str,
    index: usize,
    total: usize,
    selected: bool,
    preview: Palette,
    preview_side: Palette,
    height: f32,
    page: Palette,
    on_pick: impl Fn(&mut State) + Clone + 'static,
) -> El {
    let on_enter = on_pick.clone();
    col()
        .key(key)
        .role("radio")
        .label(label)
        .position_in_set(index + 1, total)
        .focusable(true)
        .focus_selected(selected)
        .focus_ring(2.0, 1.0, page.accent)
        .cursor(rune::Cursor::Pointer)
        .items_center()
        .gap(6.0)
        .child(mode_preview(
            key,
            preview,
            preview_side,
            height,
            selected,
            page,
        ))
        .child(
            roles::CONTROL
                .line(label, page.ink)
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

fn select_mode(s: &mut State, mode: ThemeMode) {
    s.hex.shell.theme_mode_save_failed = UiPrefs::save_theme_mode(&s.store.root, mode).is_err();
    if !s.hex.shell.theme_mode_save_failed {
        s.theme_mode = mode;
    }
}

fn select_light_theme(s: &mut State, theme: LightTheme) {
    s.theme_choice_save_failed = UiPrefs::save_light_theme(&s.store.root, theme).is_err();
    if !s.theme_choice_save_failed {
        s.light_theme = theme;
    }
}

fn select_dark_theme(s: &mut State, theme: DarkTheme) {
    s.theme_choice_save_failed = UiPrefs::save_dark_theme(&s.store.root, theme).is_err();
    if !s.theme_choice_save_failed {
        s.dark_theme = theme;
    }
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
