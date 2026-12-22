use super::{El, Palette, State, UiPrefs, col, group_highlight, roles, row};
use crate::ui::theme::palette;
use rune::{Key, Mods, el};
use sidenote::core::ThemeMode;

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
                    let preview = match mode {
                        ThemeMode::Light => palette(false),
                        ThemeMode::Dark => palette(true),
                        ThemeMode::System => palette(system_dark),
                    };
                    col()
                        .key(key)
                        .role("radio")
                        .label(label)
                        .position_in_set(index + 1, MODES.len())
                        .focusable(true)
                        .focus_selected(selected)
                        .focus_ring(2.0, 1.0, p.accent)
                        .cursor(rune::Cursor::Pointer)
                        .items_center()
                        .gap(6.0)
                        .child(mode_preview(key, preview, selected, p))
                        .child(roles::CONTROL.line(label, p.ink).key("label").a11y_hidden())
                        .on_press(move |s: &mut State| select_mode(s, mode))
                        .on_key(move |s, event, tx| {
                            if event.key != Key::Enter || event.mods != Mods::default() {
                                return false;
                            }
                            if !tx.key_repeat() {
                                select_mode(s, mode);
                            }
                            true
                        })
                }),
        );
    col()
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
        }))
}

fn select_mode(s: &mut State, mode: ThemeMode) {
    s.hex.shell.theme_mode_save_failed = UiPrefs::save_theme_mode(&s.store.root, mode).is_err();
    if !s.hex.shell.theme_mode_save_failed {
        s.theme_mode = mode;
    }
}

fn mode_preview(key: &str, preview: Palette, selected: bool, page: Palette) -> El {
    let bar = |width, fill| el().w_frac(width).h(12.0).radius(4.0).fill(fill);
    let thumbnail = row()
        .key(format!("{key}-preview"))
        .w_full()
        .h(84.0)
        .radius(8.0)
        .clip_rounded(8.0)
        .fill(preview.bg)
        .border(1.0, preview.line)
        .border_layout()
        .child(el().w_frac(0.28).h_full().fill(preview.side))
        .child(
            col()
                .grow(1.0)
                .padding(10.0)
                .gap(6.0)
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
