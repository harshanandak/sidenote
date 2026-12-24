//! The More button and the small menu it opens beside the bar.
use super::super::{Palette, roles};
use super::{
    Nub, ask_live,
    bar::{BUTTON, PANEL, button, shade},
};
use crate::ui::{
    icons,
    kit::tokens::{Radius, Size, Space},
};
use rune::{El, Icon, Transition, col, row};

static CHAT: Icon = Icon {
    name: "solar-chat-round-dots",
    view: 24.0,
    body: r#"<path d="M22 12A10 10 0 1 1 2 12A10 10 0 1 1 22 12Z" fill="none" stroke="currentColor" stroke-width="1.8"/><path d="M8 12H8.01M12 12H12.01M16 12H16.01" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round"/>"#,
};

pub(super) fn more_button(nub: &Nub) -> El {
    let shown = nub.menu_open();
    let ink = shade(if shown { "#1e1e1c" } else { "#cbc8bf" });
    let glyph = icons::draw(&icons::MORE, icons::INLINE, ink);
    let more = button("meeting-nub-more", "More", glyph)
        .expanded(shown)
        .on_press(|nub: &mut Nub| nub.menu = !nub.menu);
    if shown {
        let fill = shade("#fcfbf8");
        return more.fill(fill).hover_fill(fill);
    }
    more
}

fn item(key: &'static str, label: &'static str, icon: &'static Icon, p: Palette) -> El {
    row()
        .key(key)
        .w_full()
        .min_h(Size::CONTROL + Space::X6)
        .px(Space::X9)
        .py(Space::X6)
        .gap(Space::X9)
        .items_center()
        .radius(BUTTON / 2.0)
        .role("menuitem")
        .label(label)
        .hover_fill(shade("#33332f"))
        .preserve_focus_on_press(true)
        .transition(Transition::none())
        .child(icons::draw(icon, icons::INLINE, shade("#cbc8bf")).inert())
        .child(roles::NAV.medium().line(label, p.ink).a11y_hidden().inert())
}

/// The rows More opens, or `None` while it is closed.
pub(super) fn menu(nub: &Nub, p: Palette) -> Option<El> {
    if !nub.menu_open() {
        return None;
    }
    let ask = item("meeting-nub-ask", "Ask live", &CHAT, p).on_press(ask_live);
    Some(
        col()
            .key("meeting-nub-menu")
            .w(PANEL)
            .px(Space::X5)
            .py(Space::X5)
            .radius(Radius::NOTICE)
            .fill(shade("#1e1e1c"))
            .border(Space::X1, shade("#3d3d39"))
            .role("menu")
            .label("More")
            .transition(Transition::none())
            .child(ask),
    )
}
