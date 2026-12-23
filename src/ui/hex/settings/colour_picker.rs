use super::{El, Palette, State, TextEdit, appearance};
use crate::ui::kit::tokens::{Radius, Space};
use crate::ui::theme::{ColourToken, format_hex_accent};
use rune::{Color, Cursor, Drag, Key, Phase, Shadow, el};

const SV_HEIGHT: f32 = 120.0;
const HUE_HEIGHT: f32 = Space::X12;
const HUE_RADIUS: f32 = Space::X6;
const HANDLE_SIZE: f32 = Space::X14;
const HANDLE_HALF: f32 = Space::X7;
const HANDLE_RING: f32 = Space::X2;
const DEFAULT_PICKER_W: f32 = 240.0;
const MAX_HUE_DEG: f32 = 359.0;

const WHITE: Color = Color {
    r: 1.0,
    g: 1.0,
    b: 1.0,
    a: 1.0,
};
const BLACK: Color = Color {
    r: 0.0,
    g: 0.0,
    b: 0.0,
    a: 1.0,
};
const HANDLE_OUTLINE: Shadow = Shadow {
    x: 0.0,
    y: 0.0,
    blur: 0.0,
    spread: 1.0,
    color: Color {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.4,
    },
    inset: false,
};
const HUE_STOPS: [(f32, Color); 7] = [
    (
        0.0,
        Color {
            r: 1.0,
            g: 0.0,
            b: 0.0,
            a: 1.0,
        },
    ),
    (
        1.0 / 6.0,
        Color {
            r: 1.0,
            g: 1.0,
            b: 0.0,
            a: 1.0,
        },
    ),
    (
        2.0 / 6.0,
        Color {
            r: 0.0,
            g: 1.0,
            b: 0.0,
            a: 1.0,
        },
    ),
    (
        3.0 / 6.0,
        Color {
            r: 0.0,
            g: 1.0,
            b: 1.0,
            a: 1.0,
        },
    ),
    (
        4.0 / 6.0,
        Color {
            r: 0.0,
            g: 0.0,
            b: 1.0,
            a: 1.0,
        },
    ),
    (
        5.0 / 6.0,
        Color {
            r: 1.0,
            g: 0.0,
            b: 1.0,
            a: 1.0,
        },
    ),
    (
        1.0,
        Color {
            r: 1.0,
            g: 0.0,
            b: 0.0,
            a: 1.0,
        },
    ),
];

pub(super) fn rgb_to_hsv(rgb: [u8; 3], fallback_hue: f32) -> [f32; 3] {
    let r = f32::from(rgb[0]) / 255.0;
    let g = f32::from(rgb[1]) / 255.0;
    let b = f32::from(rgb[2]) / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    let v = max;
    let s = if max > 0.0 { delta / max } else { 0.0 };
    let h = if delta == 0.0 {
        fallback_hue.rem_euclid(360.0)
    } else {
        let raw = if max == r {
            ((g - b) / delta).rem_euclid(6.0)
        } else if max == g {
            (b - r) / delta + 2.0
        } else {
            (r - g) / delta + 4.0
        };
        (raw * 60.0).rem_euclid(360.0)
    };
    [h, s, v]
}

pub(super) fn hsv_to_rgb(hsv: [f32; 3]) -> [u8; 3] {
    let h = hsv[0].rem_euclid(360.0);
    let s = hsv[1].clamp(0.0, 1.0);
    let v = hsv[2].clamp(0.0, 1.0);
    let c = v * s;
    let sector = h / 60.0;
    let x = c * (1.0 - (sector.rem_euclid(2.0) - 1.0).abs());
    let (r1, g1, b1) = match sector as u8 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = v - c;
    let to_u8 = |ch: f32| ((ch + m).clamp(0.0, 1.0) * 255.0).round() as u8;
    [to_u8(r1), to_u8(g1), to_u8(b1)]
}

pub(super) fn sync_hsv(prev: Option<[f32; 3]>, rgb: [u8; 3]) -> [f32; 3] {
    if let Some(p) = prev
        && hsv_to_rgb(p) == rgb
    {
        return p;
    }
    rgb_to_hsv(rgb, prev.map_or(0.0, |p| p[0]))
}

pub(super) fn current_hsv(s: &State, dark: bool, token: ColourToken) -> [f32; 3] {
    let ui = &s.hex.shell.appearance;
    if ui.picker_drag_origin.is_some()
        && let Some(preview) = ui.picker_hsv
    {
        return preview;
    }
    let rgb = appearance::current_token_rgb(s, dark, token);
    sync_hsv(s.hex.shell.appearance.picker_hsv, rgb)
}

fn pure_hue_color(hue: f32) -> Color {
    let [r, g, b] = hsv_to_rgb([hue, 1.0, 1.0]);
    crate::ui::theme::accent_color([r, g, b])
}

fn handle(key: &'static str, left: f32, top: f32) -> El {
    el().key(key)
        .size(HANDLE_SIZE, HANDLE_SIZE)
        .radius(HANDLE_HALF)
        .border(HANDLE_RING, WHITE)
        .box_shadow(HANDLE_OUTLINE)
        .pin(Some(left), Some(top), None, None)
        .inert()
        .a11y_hidden()
}

fn set_preview_hsv(s: &mut State, hsv: [f32; 3]) {
    let hex = format_hex_accent(hsv_to_rgb(hsv));
    let ui = &mut s.hex.shell.appearance;
    ui.picker_hsv = Some(hsv);
    ui.token_input = TextEdit::new(&hex);
    ui.token_error = false;
}

fn save_hsv(s: &mut State, dark: bool, token: ColourToken, hsv: [f32; 3]) {
    set_preview_hsv(s, hsv);
    let rgb = hsv_to_rgb(hsv);
    if rgb != appearance::current_token_rgb(s, dark, token)
        && !appearance::set_token_colour(s, dark, token, rgb)
    {
        show_saved_colour(s, dark, token, hsv);
    }
}

/// Puts the saved colour back in the picker, keeping the hue of `hsv` when that colour has none.
fn show_saved_colour(s: &mut State, dark: bool, token: ColourToken, hsv: [f32; 3]) {
    let saved = appearance::current_token_rgb(s, dark, token);
    let ui = &mut s.hex.shell.appearance;
    ui.picker_hsv = Some(sync_hsv(Some(hsv), saved));
    ui.token_input = TextEdit::new(&format_hex_accent(saved));
    ui.token_error = false;
}

fn handle_sv_drag(s: &mut State, dark: bool, token: ColourToken, d: &Drag) {
    let base = current_hsv(s, dark, token);
    let next = if d.w > 0.0 && d.h > 0.0 {
        let sat = (d.x / d.w).clamp(0.0, 1.0);
        let val = (1.0 - d.y / d.h).clamp(0.0, 1.0);
        [base[0], sat, val]
    } else {
        base
    };
    finish_or_preview_drag(s, dark, token, base, next, d);
}

fn handle_hue_drag(s: &mut State, dark: bool, token: ColourToken, d: &Drag) {
    let base = current_hsv(s, dark, token);
    let next = if d.w > 0.0 {
        let hue = ((d.x / d.w).clamp(0.0, 1.0) * MAX_HUE_DEG).clamp(0.0, MAX_HUE_DEG);
        [hue, base[1], base[2]]
    } else {
        base
    };
    finish_or_preview_drag(s, dark, token, base, next, d);
}

/// A drag whose origin is gone was ended by a mode switch, a new token or an undo, so the rest
/// of it changes nothing.
fn finish_or_preview_drag(
    s: &mut State,
    dark: bool,
    token: ColourToken,
    base: [f32; 3],
    next: [f32; 3],
    d: &Drag,
) {
    match d.phase {
        Phase::Down => {
            s.hex.shell.appearance.picker_drag_origin = Some(base);
            set_preview_hsv(s, next);
        }
        Phase::Move => {
            if s.hex.shell.appearance.picker_drag_origin.is_some() {
                set_preview_hsv(s, next);
            }
        }
        Phase::Up => {
            let Some(origin) = s.hex.shell.appearance.picker_drag_origin.take() else {
                return;
            };
            if d.cancelled() {
                show_saved_colour(s, dark, token, origin);
            } else {
                save_hsv(s, dark, token, next);
            }
        }
    }
}

fn step_sv(s: &mut State, dark: bool, token: ColourToken, key: &Key, shift: bool) -> bool {
    let step = if shift { 10 } else { 1 };
    let hsv = current_hsv(s, dark, token);
    let mut s_pct = (hsv[1] * 100.0).round() as i32;
    let mut v_pct = (hsv[2] * 100.0).round() as i32;
    match key {
        Key::Left => s_pct = (s_pct - step).clamp(0, 100),
        Key::Right => s_pct = (s_pct + step).clamp(0, 100),
        Key::Down => v_pct = (v_pct - step).clamp(0, 100),
        Key::Up => v_pct = (v_pct + step).clamp(0, 100),
        _ => return false,
    }
    save_hsv(
        s,
        dark,
        token,
        [hsv[0], s_pct as f32 / 100.0, v_pct as f32 / 100.0],
    );
    true
}

fn step_hue(s: &mut State, dark: bool, token: ColourToken, key: &Key, shift: bool) -> bool {
    let step = if shift { 10 } else { 1 };
    let hsv = current_hsv(s, dark, token);
    let cur = hsv[0].round() as i32;
    let max = MAX_HUE_DEG as i32;
    let next_deg = match key {
        Key::Left | Key::Down => (cur - step).clamp(0, max),
        Key::Right | Key::Up => (cur + step).clamp(0, max),
        _ => return false,
    };
    if next_deg == cur {
        return true;
    }
    save_hsv(s, dark, token, [next_deg as f32, hsv[1], hsv[2]]);
    true
}

pub(super) fn sv_square(hsv: [f32; 3], p: Palette, dark: bool, token: ColourToken) -> El {
    let width = rune::memo::layout_with("colour-picker-sv", |rect| rect[2])
        .unwrap_or(DEFAULT_PICKER_W)
        .max(Space::X1);
    let s_pct = (hsv[1].clamp(0.0, 1.0) * 100.0).round() as i32;
    let v_pct = (hsv[2].clamp(0.0, 1.0) * 100.0).round() as i32;
    let left = hsv[1].clamp(0.0, 1.0) * width - HANDLE_HALF;
    let top = (1.0 - hsv[2].clamp(0.0, 1.0)) * SV_HEIGHT - HANDLE_HALF;
    let surface = el()
        .w_full()
        .h(SV_HEIGHT)
        .radius(Radius::ROW)
        .clip_rounded(Radius::ROW)
        .linear_gradient(
            std::f32::consts::FRAC_PI_2,
            [(0.0, WHITE), (1.0, pure_hue_color(hsv[0]))],
        )
        .child(
            el().pin(
                Some(Space::X0),
                Some(Space::X0),
                Some(Space::X0),
                Some(Space::X0),
            )
            .gradient(Color::TRANSPARENT, BLACK),
        )
        .a11y_hidden();
    el().key("colour-picker-sv")
        .role("slider")
        .label(format!("{} saturation and brightness", token.label()))
        .range_value(f64::from(s_pct), 0.0, 100.0)
        .range_step(1.0)
        .a11y_value(format!("Saturation {s_pct}%, brightness {v_pct}%"))
        .focusable(true)
        .focus_ring(Space::X2, Space::X1, p.accent)
        .cursor(Cursor::Pointer)
        .w_full()
        .h(SV_HEIGHT)
        .radius(Radius::ROW)
        .child(surface)
        .child(handle("colour-picker-sv-handle", left, top))
        .on_drag(move |s: &mut State, d, _| handle_sv_drag(s, dark, token, d))
        .on_key(move |s, event, _| {
            if event.mods.ctrl || event.mods.alt || event.mods.logo {
                return false;
            }
            step_sv(s, dark, token, &event.key, event.mods.shift)
        })
}

pub(super) fn hue_bar(hsv: [f32; 3], p: Palette, dark: bool, token: ColourToken) -> El {
    let width = rune::memo::layout_with("colour-picker-hue", |rect| rect[2])
        .unwrap_or(DEFAULT_PICKER_W)
        .max(Space::X1);
    let hue = hsv[0].clamp(0.0, MAX_HUE_DEG);
    let hue_deg = hue.round() as i32;
    let left = (hue / MAX_HUE_DEG) * width - HANDLE_HALF;
    let track = el()
        .w_full()
        .h(HUE_HEIGHT)
        .radius(HUE_RADIUS)
        .clip_rounded(HUE_RADIUS)
        .linear_gradient(std::f32::consts::FRAC_PI_2, HUE_STOPS)
        .a11y_hidden();
    el().key("colour-picker-hue")
        .role("slider")
        .label(format!("{} hue", token.label()))
        .range_value(f64::from(hue_deg), 0.0, f64::from(MAX_HUE_DEG))
        .range_step(1.0)
        .a11y_value(format!("{hue_deg} degrees"))
        .focusable(true)
        .focus_ring(Space::X2, Space::X1, p.accent)
        .cursor(Cursor::Pointer)
        .w_full()
        .h(HUE_HEIGHT)
        .radius(HUE_RADIUS)
        .child(track)
        .child(handle("colour-picker-hue-handle", left, -Space::X1))
        .on_drag(move |s: &mut State, d, _| handle_hue_drag(s, dark, token, d))
        .on_key(move |s, event, _| {
            if event.mods.ctrl || event.mods.alt || event.mods.logo {
                return false;
            }
            step_hue(s, dark, token, &event.key, event.mods.shift)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme::{palette_for, sidebar_palette_for, token_rgb};
    use rune::KeyEvent;
    use sidenote::core::{DarkTheme, LightTheme, ThemeMode};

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

    fn picker_view(s: &State, _: &mut rune::Cx<State>) -> El {
        let p = crate::ui::theme::palette(false);
        let token = ColourToken::Accent;
        let hsv = current_hsv(s, false, token);
        rune::col()
            .w(240.0)
            .gap(8.0)
            .child(sv_square(hsv, p, false, token))
            .child(hue_bar(hsv, p, false, token))
    }

    #[test]
    fn rgb_hsv_round_trips_primaries_greys_black_white_and_all_builtin_tokens() {
        let samples = [
            [0, 0, 0],
            [255, 255, 255],
            [128, 128, 128],
            [42, 42, 42],
            [255, 0, 0],
            [255, 255, 0],
            [0, 255, 0],
            [0, 255, 255],
            [0, 0, 255],
            [255, 0, 255],
        ];
        for rgb in samples {
            assert_eq!(hsv_to_rgb(rgb_to_hsv(rgb, 137.0)), rgb);
        }
        for dark in [false, true] {
            for light in [
                LightTheme::Olive,
                LightTheme::OliveSoft,
                LightTheme::Sage,
                LightTheme::Lime,
                LightTheme::Rose,
            ] {
                for night in [
                    DarkTheme::OliveCharcoal,
                    DarkTheme::OliveLayers,
                    DarkTheme::Charcoal,
                    DarkTheme::Lime,
                    DarkTheme::Rose,
                ] {
                    let page = palette_for(dark, light, night);
                    let side = sidebar_palette_for(dark, light, night, page);
                    for token in ColourToken::ALL {
                        let rgb = token_rgb(token, page, side);
                        assert_eq!(hsv_to_rgb(rgb_to_hsv(rgb, 210.0)), rgb);
                    }
                }
            }
        }
    }

    #[test]
    fn hue_stays_put_through_grey_black_and_white() {
        let start = rgb_to_hsv([47, 100, 128], 0.0);
        assert!(start[0] > 180.0 && start[0] < 220.0);
        for achromatic in [[255, 255, 255], [128, 128, 128], [0, 0, 0]] {
            let kept = sync_hsv(Some(start), achromatic);
            assert_eq!(kept[0], start[0]);
            assert_eq!(hsv_to_rgb(kept), achromatic);
        }
    }

    #[test]
    fn drag_saves_once_on_release_and_one_undo_restores_and_cancel_saves_nothing() {
        let (_dir, mut s) = test_state();
        let token = ColourToken::Accent;
        let initial = appearance::current_token_rgb(&s, false, token);
        s.hex.shell.appearance.selected_token = Some(token);
        s.hex.shell.appearance.editing_dark = Some(false);

        let mut rt = rune::Runtime::new(s, picker_view, (320.0, 220.0), rune::Env::default());
        rt.frame(0.0);
        let sv = rt
            .elements()
            .into_iter()
            .find(|item| item.key.as_deref() == Some("colour-picker-sv"))
            .unwrap()
            .rect;
        rt.pointer_move(sv[0] + sv[2] * 0.2, sv[1] + sv[3] * 0.2);
        rt.pointer_down(sv[0] + sv[2] * 0.2, sv[1] + sv[3] * 0.2);
        rt.frame(0.0);
        assert_eq!(
            appearance::current_token_rgb(&rt.state, false, token),
            initial
        );

        rt.pointer_move(sv[0] + sv[2] * 0.8, sv[1] + sv[3] * 0.3);
        rt.frame(0.0);
        let shown = current_hsv(&rt.state, false, token);
        assert!((shown[1] - 0.8).abs() < 0.02 && (shown[2] - 0.7).abs() < 0.02);
        let knob = rt
            .elements()
            .into_iter()
            .find(|item| item.key.as_deref() == Some("colour-picker-sv-handle"))
            .unwrap()
            .rect;
        assert!((knob[0] + HANDLE_HALF - (sv[0] + sv[2] * 0.8)).abs() < 2.0);
        assert!((knob[1] + HANDLE_HALF - (sv[1] + sv[3] * 0.3)).abs() < 2.0);
        assert_eq!(
            appearance::current_token_rgb(&rt.state, false, token),
            initial
        );

        rt.pointer_up(sv[0] + sv[2] * 0.8, sv[1] + sv[3] * 0.3);
        rt.frame(0.0);
        let saved = appearance::current_token_rgb(&rt.state, false, token);
        assert_ne!(saved, initial);

        assert!(appearance::undo(&mut rt.state));
        assert_eq!(
            appearance::current_token_rgb(&rt.state, false, token),
            initial
        );
        assert!(!appearance::undo(&mut rt.state));

        rt.frame(0.0);
        let hue = rt
            .elements()
            .into_iter()
            .find(|item| item.key.as_deref() == Some("colour-picker-hue"))
            .unwrap()
            .rect;
        rt.pointer_move(hue[0] + hue[2] * 0.1, hue[1] + hue[3] * 0.5);
        rt.pointer_down(hue[0] + hue[2] * 0.1, hue[1] + hue[3] * 0.5);
        rt.frame(0.0);
        rt.pointer_move(hue[0] + hue[2] * 0.9, hue[1] + hue[3] * 0.5);
        rt.frame(0.0);
        rt.cancel_pointer();
        rt.frame(0.0);
        assert_eq!(
            appearance::current_token_rgb(&rt.state, false, token),
            initial
        );
        assert!(!appearance::undo(&mut rt.state));
    }

    #[test]
    fn a_failed_save_puts_the_saved_colour_back_in_the_picker() {
        let (dir, mut s) = test_state();
        let token = ColourToken::Accent;
        let saved = appearance::current_token_rgb(&s, false, token);
        let lock = dir.path().join("local").join("ui.lock");
        let _ = std::fs::remove_file(&lock);
        std::fs::create_dir_all(&lock).unwrap();
        save_hsv(&mut s, false, token, [300.0, 1.0, 1.0]);
        assert_eq!(appearance::current_token_rgb(&s, false, token), saved);
        let ui = &s.hex.shell.appearance;
        assert_eq!(ui.token_input.text, format_hex_accent(saved));
        assert_eq!(hsv_to_rgb(ui.picker_hsv.unwrap()), saved);
    }

    #[test]
    fn releasing_a_drag_that_was_already_ended_saves_nothing() {
        let (_dir, s) = test_state();
        let token = ColourToken::Accent;
        let initial = appearance::current_token_rgb(&s, false, token);
        let mut rt = rune::Runtime::new(s, picker_view, (320.0, 220.0), rune::Env::default());
        rt.frame(0.0);
        let sv = rt
            .elements()
            .into_iter()
            .find(|item| item.key.as_deref() == Some("colour-picker-sv"))
            .unwrap()
            .rect;
        rt.pointer_move(sv[0] + sv[2] * 0.2, sv[1] + sv[3] * 0.2);
        rt.pointer_down(sv[0] + sv[2] * 0.2, sv[1] + sv[3] * 0.2);
        rt.frame(0.0);
        rt.update(|s, _| {
            assert!(s.hex.shell.appearance.picker_drag_origin.take().is_some());
        });
        rt.frame(0.0);
        rt.pointer_move(sv[0] + sv[2] * 0.8, sv[1] + sv[3] * 0.3);
        rt.pointer_up(sv[0] + sv[2] * 0.8, sv[1] + sv[3] * 0.3);
        rt.frame(0.0);
        assert_eq!(
            appearance::current_token_rgb(&rt.state, false, token),
            initial
        );
        assert!(!appearance::undo(&mut rt.state));
    }

    #[test]
    fn a_change_that_keeps_the_colour_saves_nothing() {
        let (_dir, mut s) = test_state();
        let token = ColourToken::ButtonInk;
        let saved = appearance::current_token_rgb(&s, false, token);
        assert!(saved[0] == saved[1] && saved[1] == saved[2]);
        assert!(step_hue(&mut s, false, token, &Key::Right, true));
        assert_eq!(s.hex.shell.appearance.picker_hsv.unwrap()[0], 10.0);
        assert_eq!(current_hsv(&s, false, token)[0], 10.0);
        assert!(!appearance::my_theme_active(&s, false));
        assert!(!appearance::undo(&mut s));
    }

    #[test]
    fn arrow_keys_step_by_one_and_ten_and_stop_at_limits() {
        let (_dir, mut s) = test_state();
        let token = ColourToken::Accent;
        s.hex.shell.appearance.selected_token = Some(token);
        s.hex.shell.appearance.editing_dark = Some(false);
        save_hsv(&mut s, false, token, [120.0, 0.99, 0.01]);

        let right = KeyEvent {
            key: Key::Right,
            mods: rune::Mods::default(),
        };
        assert!(step_sv(&mut s, false, token, &right.key, false));
        assert_eq!(s.hex.shell.appearance.picker_hsv.unwrap()[1], 1.0);
        assert!(step_sv(&mut s, false, token, &right.key, false));
        assert_eq!(s.hex.shell.appearance.picker_hsv.unwrap()[1], 1.0);

        let down = KeyEvent {
            key: Key::Down,
            mods: rune::Mods::default(),
        };
        assert!(step_sv(&mut s, false, token, &down.key, true));
        assert_eq!(s.hex.shell.appearance.picker_hsv.unwrap()[2], 0.0);
        assert!(step_sv(&mut s, false, token, &down.key, false));
        assert_eq!(s.hex.shell.appearance.picker_hsv.unwrap()[2], 0.0);

        save_hsv(&mut s, false, token, [355.0, 0.5, 0.5]);
        assert!(step_hue(&mut s, false, token, &Key::Right, true));
        assert_eq!(s.hex.shell.appearance.picker_hsv.unwrap()[0], MAX_HUE_DEG);
        assert!(step_hue(&mut s, false, token, &Key::Left, true));
        assert_eq!(
            s.hex.shell.appearance.picker_hsv.unwrap()[0],
            MAX_HUE_DEG - 10.0
        );
    }
}
