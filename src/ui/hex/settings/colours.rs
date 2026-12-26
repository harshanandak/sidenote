use super::{
    El, Kit, Palette, State, Switch, TextEdit, TextInput, appearance, card, col, colour_picker,
    highlight, roles, row, row_field_kit,
};
use crate::ui::cards;
use crate::ui::kit::tokens::{Elevation, Radius, Size, Space, corner};
use crate::ui::theme::{
    ColourGroup, ColourToken, MIN_READABLE_ACCENT_CONTRAST, accent_color, format_hex_accent,
    nearest_readable_rgb, palette_for, parse_hex_accent, text_contrast_ratio,
};
use crate::ui::widgets::{ButtonRole, button};
use rune::{Align, Key, Mods, ScrollSpec, Side, el};

const TWO_COL_AT: f32 = 560.0;
const PICKER_W: f32 = 188.0;

fn editing_dark(s: &State, system_dark: bool) -> bool {
    s.hex
        .shell
        .appearance
        .editing_dark
        .unwrap_or_else(|| s.theme_mode.is_dark(system_dark))
}

fn contrast_bg_token(token: ColourToken) -> Option<ColourToken> {
    match token {
        ColourToken::ButtonInk => Some(ColourToken::Accent),
        ColourToken::SideInk | ColourToken::SideSoft => Some(ColourToken::SideBg),
        ColourToken::Accent | ColourToken::Link => Some(ColourToken::Bg),
        t if matches!(t.group(), ColourGroup::Text | ColourGroup::Status) => Some(ColourToken::Bg),
        _ => None,
    }
}

fn contrast_surface_words(token: ColourToken) -> &'static str {
    match token {
        ColourToken::ButtonInk => "on this accent",
        ColourToken::SideInk | ColourToken::SideSoft => "on this sidebar",
        _ => "on this page",
    }
}

fn select_mode(s: &mut State, dark: bool) {
    let ui = &mut s.hex.shell.appearance;
    ui.editing_dark = Some(dark);
    ui.token_error = false;
    ui.picker_drag_origin = None;
    let selected = ui.selected_token;
    if let Some(token) = selected {
        let rgb = appearance::current_token_rgb(s, dark, token);
        let hex = format_hex_accent(rgb);
        let ui = &mut s.hex.shell.appearance;
        ui.token_input = TextEdit::new(&hex);
        ui.picker_hsv = Some(colour_picker::rgb_to_hsv(rgb, 0.0));
    }
}

fn toggle_token(s: &mut State, dark: bool, token: ColourToken) {
    let ui = &mut s.hex.shell.appearance;
    ui.token_error = false;
    ui.picker_drag_origin = None;
    if ui.selected_token == Some(token) {
        ui.selected_token = None;
        ui.picker_hsv = None;
        return;
    }
    ui.selected_token = Some(token);
    ui.editing_dark = Some(dark);
    let rgb = appearance::current_token_rgb(s, dark, token);
    let hex = format_hex_accent(rgb);
    let ui = &mut s.hex.shell.appearance;
    ui.token_input = TextEdit::new(&hex);
    ui.picker_hsv = Some(colour_picker::rgb_to_hsv(rgb, 0.0));
}

pub(super) fn row_key(token: ColourToken) -> String {
    format!("colour-row-{}", token.id())
}

/// Also used when search opens a row, because an open picker can cover it.
pub(super) fn close_picker(s: &mut State) {
    let ui = &mut s.hex.shell.appearance;
    ui.token_error = false;
    ui.picker_drag_origin = None;
    ui.picker_hsv = None;
    ui.selected_token = None;
}

fn apply_token_input(s: &mut State, system_dark: bool) {
    let dark = editing_dark(s, system_dark);
    let Some(token) = s.hex.shell.appearance.selected_token else {
        return;
    };
    let text = s.hex.shell.appearance.token_input.text.clone();
    let Some(rgb) = parse_hex_accent(&text) else {
        s.hex.shell.appearance.token_error = true;
        return;
    };
    s.hex.shell.appearance.token_error = false;
    appearance::set_token_colour(s, dark, token, rgb);
}

fn base_rgb_for(s: &State, dark: bool, token: ColourToken) -> [u8; 3] {
    let base_page = palette_for(dark, s.light_theme, s.dark_theme);
    let base_side =
        crate::ui::theme::sidebar_palette_for(dark, s.light_theme, s.dark_theme, base_page);
    crate::ui::theme::token_rgb(token, base_page, base_side)
}

pub(super) fn tab(s: &State, k: &Kit, p: Palette, system_dark: bool, layer: &mut Vec<El>) -> El {
    let ui = &s.hex.shell.appearance;
    let dark = editing_dark(s, system_dark);
    let has_my = appearance::my_theme_active(s, dark);
    let heading_title = if has_my {
        "My theme"
    } else {
        appearance::base_label(s, dark)
    };
    let heading_sub = if has_my {
        format!("from {}", appearance::base_label(s, dark))
    } else {
        "Built-in theme. First change makes My theme.".into()
    };
    let mode_switch = super::look_shape::choice_buttons(
        "colour-mode-toggle",
        "Editing light or dark colours",
        &[
            (false, "colour-mode-light", "Light"),
            (true, "colour-mode-dark", "Dark"),
        ],
        dark,
        p,
        select_mode,
    );
    let header = row()
        .key("colours-header")
        .w_full()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(Space::X10)
        .mt(Space::X14)
        .px(Space::X4)
        .min_h(Space::X32)
        .child(
            row()
                .items_center()
                .flex_wrap()
                .grow(1.0)
                .min_w(Space::X0)
                .gap(Space::X8)
                .child(
                    roles::CONTROL
                        .bold()
                        .line(heading_title, p.ink)
                        .key("colours-name"),
                )
                .child(roles::SMALL.wrap(heading_sub, p.soft).key("colours-base")),
        )
        .child(
            row()
                .items_center()
                .gap(Space::X8)
                .child(mode_switch)
                .children(has_my.then(|| {
                    button("Reset all", "colours-reset-all", ButtonRole::Ghost, p).on_press(
                        move |s: &mut State| {
                            appearance::reset_all_colours(s, editing_dark(s, system_dark));
                        },
                    )
                })),
        );
    let width = rune::memo::layout_with("colours-grid", |rect| rect[2]).unwrap_or(560.0);
    let left = col()
        .w_full()
        .min_w(Space::X0)
        .gap(Space::X16)
        .child(group_card(s, p, dark, ColourGroup::Page))
        .child(group_card(s, p, dark, ColourGroup::Text))
        .child(preview_card(p, crate::ui::page_palette(s, dark)));
    let right = col()
        .w_full()
        .min_w(Space::X0)
        .gap(Space::X16)
        .child(group_card(s, p, dark, ColourGroup::Accent))
        .child(group_card(s, p, dark, ColourGroup::Sidebar))
        .child(group_card(s, p, dark, ColourGroup::Status));
    let grid = if width >= TWO_COL_AT {
        row()
            .key("colours-grid")
            .w_full()
            .min_w(Space::X0)
            .equal_columns(2)
            .gap(Space::X20)
            .child(left)
            .child(right)
    } else {
        col()
            .key("colours-grid")
            .w_full()
            .min_w(Space::X0)
            .gap(Space::X16)
            .child(left)
            .child(right)
    };
    if let Some(token) = ui.selected_token {
        let row = row_key(token);
        let picker = picker_panel(s, k, p, dark, token, system_dark).on_escape({
            let row = row.clone();
            move |s: &mut State, tx: &mut rune::Tx| {
                close_picker(s);
                tx.focus(&row, true);
            }
        });
        if width >= TWO_COL_AT {
            layer.push(picker.anchored_fit(row, Side::Right, Align::Start, Space::X10));
        } else {
            let edge = Some(Space::X0);
            layer.push(
                col()
                    .key("colour-picker-overlay")
                    .pin(edge, edge, edge, edge)
                    .padding(Space::X16)
                    .items_end()
                    .justify_end()
                    .child(picker.focus_return(row).modal(true, close_picker)),
            );
        }
    }
    col()
        .key("sidenote-colours-tab")
        .w_full()
        .min_w(Space::X0)
        .gap(Space::X16)
        .child(header)
        .children(appearance::save_failed_alert(s, p))
        .child(grid)
}

fn group_card(s: &State, p: Palette, dark: bool, group: ColourGroup) -> El {
    let rows = ColourToken::ALL
        .into_iter()
        .filter(|token| token.group() == group)
        .map(|token| token_row(s, p, dark, token));
    card(group.title(), col().w_full().children(rows), p).mt(Space::X0)
}

fn token_row(s: &State, p: Palette, dark: bool, token: ColourToken) -> El {
    let ui = &s.hex.shell.appearance;
    let rgb = appearance::current_token_rgb(s, dark, token);
    let hex = format_hex_accent(rgb);
    let changed = appearance::token_is_changed(s, dark, token);
    let selected = ui.selected_token == Some(token);
    let row_key = row_key(token);
    let fill = if selected {
        p.sel
    } else {
        highlight(s, &row_key, p)
    };
    let a11y_label = if changed {
        format!("{} {}, changed", token.label(), hex)
    } else {
        format!("{} {}", token.label(), hex)
    };
    let swatch = el()
        .w(Space::X18)
        .h(Space::X18)
        .radius(Space::X6)
        .fill(accent_color(rgb))
        .border(Space::X1, p.line)
        .a11y_hidden();
    let dot = changed.then(|| {
        el().key(format!("colour-dot-{}", token.id()))
            .w(Space::X6)
            .h(Space::X6)
            .radius(Space::X6)
            .fill(p.button_fill)
            .a11y_hidden()
    });
    row()
        .key(row_key)
        .role("button")
        .label(a11y_label)
        .focusable(true)
        .focus_ring(Space::X2, Space::X1, p.accent)
        .cursor(rune::Cursor::Pointer)
        .w_full()
        .min_w(Space::X0)
        .items_center()
        .justify_between()
        .gap(Space::X8)
        .px(Space::X10)
        .h(Size::TO_CLOSE_ROW)
        .radius(corner(Radius::ROW))
        .fill(fill)
        .on_press(move |s: &mut State| toggle_token(s, dark, token))
        .on_key(move |s, event, tx| {
            if event.key != Key::Enter || event.mods != Mods::default() {
                return false;
            }
            if !tx.key_repeat() {
                toggle_token(s, dark, token);
            }
            true
        })
        .child(
            row()
                .grow(1.0)
                .min_w(Space::X0)
                .items_center()
                .gap(Space::X8)
                .child(swatch)
                .child(roles::CONTROL.line(token.label(), p.ink).a11y_hidden())
                .children(dot),
        )
        .child(
            row()
                .items_center()
                .gap(Space::X8)
                .child(roles::SMALL.line(&hex, p.soft).a11y_hidden())
                .children(changed.then(|| {
                    button(
                        "Reset",
                        &format!("colour-reset-{}", token.id()),
                        ButtonRole::Ghost,
                        p,
                    )
                    .on_press(move |s: &mut State| {
                        appearance::reset_token_colour(s, dark, token);
                    })
                })),
        )
}

/// Draws the samples in `shown`, the colours being edited, under a heading in the page's own `p`.
fn preview_card(p: Palette, shown: Palette) -> El {
    let sample = |e: El| {
        e.focusable(false)
            .inert()
            .cursor(rune::Cursor::Default)
            .a11y_hidden()
    };
    let card = cards::panel(shown)
        .key("colours-preview")
        .w_full()
        .px(Space::X10)
        .py(Space::X14)
        .child(
            row()
                .key("colours-preview-content")
                .role("img")
                .label("Preview of buttons and tags")
                .w_full()
                .flex_wrap()
                .items_center()
                .gap(Space::X12)
                .inert()
                .child(sample(button(
                    "Generate notes",
                    "colours-preview-primary",
                    ButtonRole::Primary,
                    shown,
                )))
                .child(sample(button(
                    "Share",
                    "colours-preview-secondary",
                    ButtonRole::Secondary,
                    shown,
                )))
                .child(sample(
                    Switch::new(true)
                        .build(&crate::ui::theme::kit(&shown))
                        .key("colours-preview-switch"),
                ))
                .child(sample(
                    row()
                        .key("colours-preview-tag")
                        .items_center()
                        .px(Space::X7)
                        .py(Space::X2)
                        .radius(Space::X10)
                        .fill(shown.button_fill)
                        .child(roles::SMALL.line("Current", shown.button_ink)),
                )),
        );
    col()
        .w_full()
        .min_w(Space::X0)
        .gap(Space::X6)
        .child(
            roles::CONTROL
                .bold()
                .line("How it looks", p.soft)
                .ml(Space::X4),
        )
        .child(card)
}

fn picker_panel(
    s: &State,
    k: &Kit,
    p: Palette,
    dark: bool,
    token: ColourToken,
    system_dark: bool,
) -> El {
    let ui = &s.hex.shell.appearance;
    let rgb = appearance::current_token_rgb(s, dark, token);
    let hsv = colour_picker::current_hsv(s, dark, token);
    let display_rgb = if ui.picker_drag_origin.is_some() {
        colour_picker::hsv_to_rgb(hsv)
    } else {
        rgb
    };
    let hex = format_hex_accent(display_rgb);
    let changed = appearance::token_is_changed(s, dark, token);
    let base_hex = format_hex_accent(base_rgb_for(s, dark, token));
    let contrast_bg = contrast_bg_token(token)
        .map(|bg_token| accent_color(appearance::current_token_rgb(s, dark, bg_token)));
    let ratio = contrast_bg.map(|bg| text_contrast_ratio(display_rgb, bg));
    let low_contrast = ratio.is_some_and(|r| r < MIN_READABLE_ACCENT_CONTRAST);
    let suggestion = if low_contrast {
        contrast_bg
            .and_then(|bg| nearest_readable_rgb(display_rgb, bg, MIN_READABLE_ACCENT_CONTRAST))
    } else {
        None
    };
    let surface_words = contrast_surface_words(token);
    let swatch = el()
        .key("colour-picker-swatch")
        .w(Space::X20)
        .h(Space::X20)
        .radius(Space::X6)
        .fill(accent_color(display_rgb))
        .border(Space::X1, p.line)
        .a11y_hidden();
    let input = TextInput::new(&ui.token_input)
        .height(Size::CONTROL)
        .label(format!("{} colour code", token.label()))
        .placeholder(&hex)
        .on_edit(|s: &mut State| &mut s.hex.shell.appearance.token_input)
        .on_submit(move |s: &mut State, _| apply_token_input(s, system_dark))
        .build(&row_field_kit(k, p))
        .key("colour-picker-input")
        .grow(1.0)
        .min_w(Space::X0);
    col()
        .key("colour-picker")
        .role("group")
        .label(format!("{} colour", token.label()))
        .w(PICKER_W)
        .shrink()
        .min_h(Space::X0)
        .radius(corner(Radius::NOTICE))
        .fill(p.raised)
        .shadow(Elevation::FLOAT_Y, Elevation::FLOAT_BLUR, p.shadow)
        .box_shadow(Elevation::ring(p.line))
        .child(
            col()
                .key("colour-picker-scroll")
                .w_full()
                .shrink()
                .min_h(Space::X0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(
                    col()
                        .w_full()
                        .min_w(Space::X0)
                        .padding(Space::X12)
                        .gap(Space::X10)
                        .child(colour_picker::sv_square(hsv, p, dark, token))
                        .child(colour_picker::hue_bar(hsv, p, dark, token))
                        .child(
                            row()
                                .w_full()
                                .items_center()
                                .gap(Space::X6)
                                .child(input)
                                .child(
                                    button(
                                        "Apply",
                                        "colour-picker-apply",
                                        ButtonRole::Secondary,
                                        p,
                                    )
                                    .on_press(
                                        move |s: &mut State| {
                                            apply_token_input(s, system_dark);
                                        },
                                    ),
                                ),
                        )
                        .child(
                            row()
                                .w_full()
                                .items_center()
                                .gap(Space::X8)
                                .child(swatch)
                                .child(
                                    roles::SMALL
                                        .wrap(token.picker_name(), p.soft)
                                        .key("colour-picker-name"),
                                ),
                        )
                        .children(ui.token_error.then(|| {
                            roles::SMALL
                                .wrap("Use six hex digits, like #5B7F3A.", p.warn)
                                .key("colour-picker-error")
                                .role("alert")
                        }))
                        .children(low_contrast.then(|| {
                            row()
                        .w_full()
                        .flex_wrap()
                        .items_center()
                        .gap(Space::X8)
                        .child(
                            roles::SMALL
                                .wrap(
                                    format!(
                                        "This colour is hard to read {surface_words} (below 4.5:1)."
                                    ),
                                    p.warn,
                                )
                                .key("colour-picker-contrast-warning")
                                .role("status"),
                        )
                        .children(suggestion.map(|suggested| {
                            let label = format!(
                                "Use {}",
                                format_hex_accent(suggested).to_ascii_uppercase()
                            );
                            row()
                                .items_center()
                                .gap(Space::X6)
                                .child(
                                    el().key("colour-picker-suggest-swatch")
                                        .w(Space::X12)
                                        .h(Space::X12)
                                        .radius(Space::X4)
                                        .fill(accent_color(suggested))
                                        .border(Space::X1, p.line)
                                        .a11y_hidden(),
                                )
                                .child(
                                    button(
                                        label,
                                        "colour-picker-suggest",
                                        ButtonRole::Secondary,
                                        p,
                                    )
                                    .on_press(
                                        move |s: &mut State| {
                                            appearance::set_token_colour(s, dark, token, suggested);
                                        },
                                    ),
                                )
                        }))
                        }))
                        .children((!low_contrast).then_some(ratio).flatten().map(|r| {
                            roles::SMALL
                                .wrap(format!("Easy to read, {r:.1} to 1."), p.soft)
                                .key("colour-picker-contrast-ok")
                                .role("status")
                        }))
                        .children(changed.then(|| {
                            button(
                                format!("Back to {base_hex}"),
                                "colour-picker-reset",
                                ButtonRole::Ghost,
                                p,
                            )
                            .self_start()
                            .on_press(move |s: &mut State| {
                                appearance::reset_token_colour(s, dark, token);
                            })
                        })),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::page_palette;
    use crate::ui::theme::{palette_for, sidebar_palette_for};
    use rune::KeyEvent;
    use sidenote::core::{DarkTheme, LightTheme, ThemeMode, UiPrefs};

    fn with_layer(s: &State, k: &Kit, p: Palette, system_dark: bool) -> El {
        let mut layer = Vec::new();
        let page = tab(s, k, p, system_dark, &mut layer);
        col().w_full().h_full().child(page).children(layer)
    }

    fn test_state() -> (tempfile::TempDir, State) {
        let dir = tempfile::tempdir().unwrap();
        let store = sidenote::core::StateStore::new(dir.path().to_path_buf());
        let mut s = State::new_in(Some(store), false);
        s.theme_mode = ThemeMode::Light;
        s.light_theme = LightTheme::Olive;
        s.dark_theme = DarkTheme::OliveCharcoal;
        appearance::load(&mut s);
        (dir, s)
    }

    #[test]
    fn colours_tab_changes_page_and_sidebar_keeps_modes_apart_and_survives_restart() {
        let (dir, mut s) = test_state();
        let base_page = palette_for(false, LightTheme::Olive, DarkTheme::OliveCharcoal);
        let base_side = sidebar_palette_for(
            false,
            LightTheme::Olive,
            DarkTheme::OliveCharcoal,
            base_page,
        );

        toggle_token(&mut s, false, ColourToken::Bg);
        assert_eq!(s.hex.shell.appearance.selected_token, Some(ColourToken::Bg));
        s.hex.shell.appearance.token_input = TextEdit::new("#eef2e4");
        apply_token_input(&mut s, false);
        assert_eq!(page_palette(&s, false).bg, accent_color([0xee, 0xf2, 0xe4]));
        assert_eq!(
            page_palette(&s, true).bg,
            palette_for(true, LightTheme::Olive, DarkTheme::OliveCharcoal).bg
        );
        assert_eq!(
            palette_for(false, LightTheme::Olive, DarkTheme::OliveCharcoal).bg,
            base_page.bg
        );

        select_mode(&mut s, true);
        toggle_token(&mut s, true, ColourToken::SideBg);
        s.hex.shell.appearance.token_input = TextEdit::new("#182030");
        apply_token_input(&mut s, false);
        let dark_page = page_palette(&s, true);
        let dark_side = crate::ui::sidebar_palette_for_state(&s, true, dark_page);
        assert_eq!(dark_side.side, accent_color([0x18, 0x20, 0x30]));
        let light_page = page_palette(&s, false);
        let light_side = crate::ui::sidebar_palette_for_state(&s, false, light_page);
        assert_eq!(light_side.side, base_side.side);

        let rebuilt = State::new_in(
            Some(sidenote::core::StateStore::new(dir.path().to_path_buf())),
            false,
        );
        assert_eq!(
            page_palette(&rebuilt, false).bg,
            accent_color([0xee, 0xf2, 0xe4])
        );
        let rebuilt_dark_page = page_palette(&rebuilt, true);
        let rebuilt_dark_side =
            crate::ui::sidebar_palette_for_state(&rebuilt, true, rebuilt_dark_page);
        assert_eq!(rebuilt_dark_side.side, accent_color([0x18, 0x20, 0x30]));
    }

    #[test]
    fn code_field_stays_on_the_dark_colour_when_the_system_is_dark() {
        let (_dir, mut s) = test_state();
        s.theme_mode = ThemeMode::System;
        assert!(editing_dark(&s, true));

        toggle_token(&mut s, true, ColourToken::Bg);
        s.hex.shell.appearance.token_input = TextEdit::new("#182030");
        for _ in 0..2 {
            apply_token_input(&mut s, true);
            assert_eq!(
                appearance::current_token_rgb(&s, true, ColourToken::Bg),
                [0x18, 0x20, 0x30]
            );
            assert!(
                s.hex
                    .shell
                    .appearance
                    .token_input
                    .text
                    .eq_ignore_ascii_case("#182030")
            );
        }
        assert!(!appearance::token_is_changed(&s, false, ColourToken::Bg));
    }

    #[test]
    fn bad_code_changes_nothing_and_ctrl_z_respects_focused_picker_input() {
        let (dir, mut s) = test_state();
        let before = UiPrefs::load(dir.path());
        toggle_token(&mut s, false, ColourToken::Ink);
        s.hex.shell.appearance.token_input = TextEdit::new("not-a-hex");
        apply_token_input(&mut s, false);
        assert!(s.hex.shell.appearance.token_error);
        assert_eq!(UiPrefs::load(dir.path()), before);

        s.hex.shell.appearance.token_input = TextEdit::new("#112233");
        apply_token_input(&mut s, false);
        assert!(!s.hex.shell.appearance.token_error);
        assert!(appearance::token_is_changed(&s, false, ColourToken::Ink));

        let ctrl_z = KeyEvent {
            key: Key::Command('z'),
            mods: Mods {
                cmd: true,
                ctrl: !cfg!(target_os = "macos"),
                logo: cfg!(target_os = "macos"),
                ..Default::default()
            },
        };
        s.hex.shell.appearance.token_input.focused = true;
        let tx = crate::ui::Tx::default();
        assert!(!appearance::on_key(&mut s, &ctrl_z, &tx));
        assert!(appearance::token_is_changed(&s, false, ColourToken::Ink));

        s.hex.shell.appearance.token_input.focused = false;
        assert!(appearance::on_key(&mut s, &ctrl_z, &tx));
        assert!(!appearance::token_is_changed(&s, false, ColourToken::Ink));
    }

    #[test]
    fn contrast_warning_and_reset_one_and_reset_all_work_with_undo() {
        let (_dir, mut s) = test_state();
        let page_bg = page_palette(&s, false).bg;
        assert!(text_contrast_ratio([245, 245, 235], page_bg) < MIN_READABLE_ACCENT_CONTRAST);
        assert!(text_contrast_ratio([31, 33, 24], page_bg) >= MIN_READABLE_ACCENT_CONTRAST);

        assert!(appearance::set_token_colour(
            &mut s,
            false,
            ColourToken::Ink,
            [245, 245, 235]
        ));
        assert!(appearance::set_token_colour(
            &mut s,
            false,
            ColourToken::Ok,
            [20, 120, 160]
        ));
        assert!(appearance::reset_token_colour(
            &mut s,
            false,
            ColourToken::Ink
        ));
        assert!(!appearance::token_is_changed(&s, false, ColourToken::Ink));
        assert!(appearance::token_is_changed(&s, false, ColourToken::Ok));

        assert!(appearance::reset_all_colours(&mut s, false));
        assert!(!appearance::token_is_changed(&s, false, ColourToken::Ok));
        assert!(appearance::undo(&mut s));
        assert!(appearance::token_is_changed(&s, false, ColourToken::Ok));
    }

    #[test]
    fn button_ink_and_sidebar_text_use_their_own_backgrounds_and_suggestion_joins_undo() {
        let (_dir, mut s) = test_state();
        assert_eq!(
            contrast_bg_token(ColourToken::ButtonInk),
            Some(ColourToken::Accent)
        );
        assert_eq!(
            contrast_bg_token(ColourToken::SideInk),
            Some(ColourToken::SideBg)
        );
        assert_eq!(
            contrast_bg_token(ColourToken::SideSoft),
            Some(ColourToken::SideBg)
        );
        assert_eq!(contrast_bg_token(ColourToken::Bg), None);

        let accent = accent_color(appearance::current_token_rgb(
            &s,
            false,
            ColourToken::Accent,
        ));
        let bad = [100, 115, 70];
        let suggested = nearest_readable_rgb(bad, accent, MIN_READABLE_ACCENT_CONTRAST).unwrap();
        assert!(text_contrast_ratio(suggested, accent) >= MIN_READABLE_ACCENT_CONTRAST);
        assert!(appearance::set_token_colour(
            &mut s,
            false,
            ColourToken::ButtonInk,
            suggested
        ));
        assert_eq!(
            appearance::current_token_rgb(&s, false, ColourToken::ButtonInk),
            suggested
        );
        assert!(appearance::undo(&mut s));
        assert!(!appearance::token_is_changed(
            &s,
            false,
            ColourToken::ButtonInk
        ));
    }

    #[test]
    fn handles_follow_reset_undo_row_change_and_mode_switch() {
        let (_dir, mut s) = test_state();
        toggle_token(&mut s, false, ColourToken::Accent);
        let original = s.hex.shell.appearance.picker_hsv.unwrap();

        assert!(appearance::set_token_colour(
            &mut s,
            false,
            ColourToken::Accent,
            [20, 40, 200]
        ));
        let updated = s.hex.shell.appearance.picker_hsv.unwrap();
        assert_ne!(updated, original);

        assert!(appearance::undo(&mut s));
        assert_eq!(
            colour_picker::hsv_to_rgb(s.hex.shell.appearance.picker_hsv.unwrap()),
            appearance::current_token_rgb(&s, false, ColourToken::Accent)
        );

        assert!(appearance::set_token_colour(
            &mut s,
            false,
            ColourToken::Accent,
            [20, 40, 200]
        ));
        assert!(appearance::reset_token_colour(
            &mut s,
            false,
            ColourToken::Accent
        ));
        assert_eq!(
            colour_picker::hsv_to_rgb(s.hex.shell.appearance.picker_hsv.unwrap()),
            appearance::current_token_rgb(&s, false, ColourToken::Accent)
        );

        toggle_token(&mut s, false, ColourToken::Bg);
        assert_eq!(
            colour_picker::hsv_to_rgb(s.hex.shell.appearance.picker_hsv.unwrap()),
            appearance::current_token_rgb(&s, false, ColourToken::Bg)
        );

        select_mode(&mut s, true);
        assert_eq!(
            colour_picker::hsv_to_rgb(s.hex.shell.appearance.picker_hsv.unwrap()),
            appearance::current_token_rgb(&s, true, ColourToken::Bg)
        );
    }

    #[test]
    fn preview_controls_take_no_focus_and_warning_never_joins_ok_line() {
        use rune::{Cx, Env, Runtime};

        fn preview_view(_: &(), _: &mut Cx<()>) -> El {
            let p = palette_for(false, LightTheme::Olive, DarkTheme::OliveCharcoal);
            preview_card(p, p)
        }

        fn picker_only_view(s: &State, _: &mut Cx<State>) -> El {
            let p = palette_for(false, LightTheme::Olive, DarkTheme::OliveCharcoal);
            let k = crate::ui::theme::kit(&p);
            picker_panel(s, &k, p, false, ColourToken::Accent, false)
        }

        let mut rt = Runtime::new((), preview_view, (480.0, 200.0), Env::default());
        rt.frame(0.0);
        let elems = rt.elements();
        for key in [
            "colours-preview-primary",
            "colours-preview-secondary",
            "colours-preview-switch",
            "colours-preview-tag",
        ] {
            let el = elems
                .iter()
                .find(|item| item.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("missing {key}"));
            assert!(!el.focusable, "{key} must not be focusable");
        }
        let content = elems
            .iter()
            .find(|item| item.key.as_deref() == Some("colours-preview-content"))
            .expect("colours-preview-content");
        assert_eq!(
            content.label.as_deref(),
            Some("Preview of buttons and tags")
        );

        let (_dir, mut s) = test_state();
        toggle_token(&mut s, false, ColourToken::Accent);
        let mut picker_rt = Runtime::new(s, picker_only_view, (640.0, 400.0), Env::default());
        for rgb in [[245, 245, 235], [31, 33, 24]] {
            picker_rt.update(|state, _| {
                assert!(appearance::set_token_colour(
                    state,
                    false,
                    ColourToken::Accent,
                    rgb
                ));
            });
            picker_rt.frame(0.0);
            let items = picker_rt.elements();
            let shows = |key: &str| {
                items
                    .iter()
                    .any(|item| !item.exiting && item.key.as_deref() == Some(key))
            };
            let has_warn = shows("colour-picker-contrast-warning");
            let has_ok = shows("colour-picker-contrast-ok");
            assert_ne!(has_warn, has_ok);
        }
        picker_rt.update(|state, _| {
            let ui = &mut state.hex.shell.appearance;
            ui.picker_drag_origin = Some(colour_picker::rgb_to_hsv([31, 33, 24], 0.0));
            ui.picker_hsv = Some(colour_picker::rgb_to_hsv([245, 245, 235], 0.0));
        });
        picker_rt.frame(0.0);
        assert!(
            picker_rt.elements().iter().any(|item| {
                !item.exiting && item.key.as_deref() == Some("colour-picker-contrast-warning")
            }),
            "the contrast line describes the saved colour, not the one being dragged"
        );
    }

    #[test]
    fn preview_shows_the_mode_being_edited() {
        use rune::{Cx, Env, Runtime};

        fn light_app_view(s: &State, _: &mut Cx<State>) -> El {
            let p = page_palette(s, false);
            let k = crate::ui::theme::kit(&p);
            with_layer(s, &k, p, false)
        }

        let (_dir, s) = test_state();
        let mut rt = Runtime::new(s, light_app_view, (1280.0, 1200.0), Env::default());
        for dark in [false, true] {
            rt.update(|s, _| {
                select_mode(s, dark);
                assert!(appearance::set_token_colour(
                    s,
                    dark,
                    ColourToken::Accent,
                    [70, 90, 160]
                ));
            });
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            let shown = page_palette(&rt.state, dark);
            let other = page_palette(&rt.state, !dark);
            assert_ne!(shown.card, other.card);
            let items = rt.elements();
            let fill = |key: &str| {
                items
                    .iter()
                    .find(|item| item.key.as_deref() == Some(key))
                    .unwrap_or_else(|| panic!("missing {key}"))
                    .fill
            };
            let name = rt.presented("colours-name").unwrap().0;
            let base = rt.presented("colours-base").unwrap().0;
            assert!(base[0] >= name[0] + name[2]);
            assert!(base[1] < name[1] + name[3]);
            assert_eq!(fill("colours-preview"), shown.card);
            assert_eq!(fill("colours-preview-tag"), shown.button_fill);
        }
    }

    #[test]
    fn picker_and_preview_fit_at_390_and_1280_in_light_and_dark() {
        use rune::{Cx, Env, Runtime};

        fn light_tab_view(s: &State, _: &mut Cx<State>) -> El {
            let p = palette_for(false, LightTheme::Olive, DarkTheme::OliveCharcoal);
            let k = crate::ui::theme::kit(&p);
            with_layer(s, &k, p, false)
        }

        fn dark_tab_view(s: &State, _: &mut Cx<State>) -> El {
            let p = palette_for(true, LightTheme::Olive, DarkTheme::OliveCharcoal);
            let k = crate::ui::theme::kit(&p);
            with_layer(s, &k, p, true)
        }

        for width in [390.0, 1280.0] {
            for dark in [false, true] {
                let (_dir, mut s) = test_state();
                s.theme_mode = if dark {
                    ThemeMode::Dark
                } else {
                    ThemeMode::Light
                };
                toggle_token(&mut s, dark, ColourToken::Accent);
                let view: fn(&State, &mut Cx<State>) -> El =
                    if dark { dark_tab_view } else { light_tab_view };
                let mut rt = Runtime::new(s, view, (width, 1200.0), Env::default());
                rt.frame(0.0);
                let items = rt.elements();
                let find = |key: &str| {
                    items
                        .iter()
                        .find(|item| item.key.as_deref() == Some(key))
                        .unwrap_or_else(|| panic!("missing {key} at {width} dark={dark}"))
                };
                for key in [
                    "colour-picker-sv",
                    "colour-picker-hue",
                    "colour-picker",
                    "colours-preview",
                ] {
                    let rect = find(key).rect;
                    assert!(
                        rect[2] > 0.0 && rect[3] > 0.0,
                        "zero size for {key} at {width} dark={dark}: {rect:?}"
                    );
                    assert!(
                        rect[0] + rect[2] <= width + 1.0,
                        "{key} overflow at {width} dark={dark}: {rect:?}"
                    );
                }
                let sv = find("colour-picker-sv").rect;
                let hue = find("colour-picker-hue").rect;
                assert!(
                    sv[1] + sv[3] <= hue[1] + 0.5,
                    "sv and hue overlap at {width} dark={dark}: sv={sv:?} hue={hue:?}"
                );
            }
        }
    }
}
