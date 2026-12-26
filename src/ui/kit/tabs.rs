//! The locked tab primitive: a filled selected tab, no underline.
use super::motion;
use super::tokens::{Radius, Size, Space, corner};
use crate::ui::roles;
use crate::ui::theme::Palette;
use rune::{Cursor, El, IntoTextStr, TextStyle, row, text};

/// One tab of `group`. The selected fill slides over from the tab selected before.
pub fn tab(
    group: &str,
    label: impl Into<String>,
    detail: Option<impl IntoTextStr>,
    selected: bool,
    p: Palette,
) -> El {
    let label = label.into();
    let ink = if selected { p.ink } else { p.soft };
    let radius = corner(Radius::TAB);
    let mut tab = row()
        .h(Size::CONTROL)
        .px(Space::X11)
        .gap(Space::X6)
        .items_center()
        .radius(radius)
        .role("tab")
        .focusable(true)
        .cursor(Cursor::Pointer)
        .child(
            text(label.as_str())
                .font(roles::control_style(
                    TextStyle::new(12.5, 500.0).lh(Size::CONTROL),
                ))
                .color(ink),
        )
        .label(label);
    if selected {
        tab = motion::selected(tab, group, radius, p.sel);
    } else {
        tab = tab.hover(p.chip);
    }
    if let Some(detail) = detail {
        tab = tab.child(
            text(detail)
                .font(roles::control_style(TextStyle::new(11.5, 400.0).lh(16.0)))
                .color(p.faint),
        );
    }
    tab
}

pub fn tabs_row(tabs: impl IntoIterator<Item = El>) -> El {
    row()
        .flex_wrap()
        .gap(Space::X2)
        .items_center()
        .children(tabs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme;
    use rune::{Cx, Env, Runtime, col, text::TextSystem};

    fn text_system() -> TextSystem {
        TextSystem::new(theme::fonts(), (theme::SANS, "Inter"))
    }

    #[test]
    fn tab_geometry_reads_tokens() {
        let p = theme::palette(false);
        let view = |p: &Palette, _: &mut Cx<Palette>| {
            let p = *p;
            col().child(
                tabs_row([
                    tab("demo", "Summary", None::<String>, true, p).key("tab-on"),
                    tab("demo", "Transcript", Some("3"), false, p).key("tab-off"),
                ])
                .key("tabs"),
            )
        };
        let mut rt = Runtime::with_text(p, view, (380.0, 80.0), Env::default(), text_system());
        rt.frame(0.0);
        for key in ["tab-on", "tab-off"] {
            let rect = rt.presented(key).expect(key).0;
            assert_eq!(rect[3], Size::CONTROL, "{key}");
            let element = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(key))
                .expect(key);
            assert_eq!(element.radius, Radius::TAB, "{key}");
        }
        let on = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("demo-selected"))
            .expect("selected pill");
        assert_eq!(on.fill, p.sel);
        assert_eq!(on.radius, Radius::TAB);
        assert_eq!(on.rect, rt.presented("tab-on").expect("tab-on").0);
        let off = rt.presented("tab-off").expect("tab-off").0;
        let on_rect = rt.presented("tab-on").expect("tab-on").0;
        assert_eq!(off[0] - (on_rect[0] + on_rect[2]), Space::X2);
    }

    #[test]
    fn tabs_row_wraps_when_narrow_and_stays_inline_when_wide() {
        let p = theme::palette(false);
        let view = |p: &Palette, _: &mut Cx<Palette>| {
            let p = *p;
            col().w_full().child(
                tabs_row([
                    tab("wrap-demo", "Overview", None::<String>, true, p).key("t-0"),
                    tab("wrap-demo", "Meetings", Some("12"), false, p).key("t-1"),
                    tab("wrap-demo", "Tasks", Some("11"), false, p).key("t-2"),
                    tab("wrap-demo", "Decisions", Some("10"), false, p).key("t-3"),
                ])
                .key("tabs"),
            )
        };
        let mut rt = Runtime::with_text(p, view, (328.0, 120.0), Env::default(), text_system());
        rt.frame(0.0);
        let warnings = rt.overflow_warnings();
        assert!(warnings.is_empty(), "{warnings:?}");
        let first = rt.presented("t-0").expect("t-0").0;
        let last = rt.presented("t-3").expect("t-3").0;
        assert!(last[1] >= first[1] + Size::CONTROL, "{first:?} {last:?}");
        for key in ["t-0", "t-1", "t-2", "t-3"] {
            let rect = rt.presented(key).expect(key).0;
            assert!(
                rect[0] >= 0.0 && rect[0] + rect[2] <= 328.5,
                "{key}: {rect:?}"
            );
        }

        rt.set_viewport((480.0, 120.0), 1.0);
        rt.frame(0.0);
        let rects = ["t-0", "t-1", "t-2", "t-3"].map(|key| rt.presented(key).expect(key).0);
        for pair in rects.windows(2) {
            assert_eq!(pair[0][1], pair[1][1]);
            assert!((pair[1][0] - (pair[0][0] + pair[0][2]) - Space::X2).abs() <= 0.5);
        }
    }
}
