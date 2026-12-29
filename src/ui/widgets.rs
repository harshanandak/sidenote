//! Small shared pieces: text, chips, links, headings, bullets and the drawn icons.
mod page;
mod pane;
pub(super) mod state;
pub(super) use page::{
    home_page_shell, home_page_shell_with_outset, home_screen_header, page_shell,
    reading_screen_header, reading_screen_header_gutter, screen_header, screen_header_gutter,
    wide_page_shell, wide_page_shell_with_outset,
};
pub(super) use pane::{ASK_HEIGHT, ORDINARY_ASK_WIDTH, pane_edge, pane_layout, pane_open};
#[cfg(test)]
pub use pane::{PaneLayout, PaneRect};

use super::{
    State, ToastKind, icons, roles,
    theme::{BODY_LH, Palette},
};
use rune::{
    Align, Color, Cursor, El, Icon, Key, Link, LinkPaint, ScrollSpec, Side, Span, TextStyle, col,
    el, row, text,
};
use rune_kit::Kit;
use sidenote::core::{self, Point};

pub(in crate::ui) use page::{COLUMN, RAIL, RAIL_GAP, SIDE_GUTTER, WIDE_GUTTER, WIDE_WIDTH};

/// A glyph or icon character (a tick, a chevron, a close cross) at its own size. Words use the
/// roles in `roles.rs` instead.
pub fn label(s: impl Into<String>, size: f32, weight: f32, ink: Color) -> El {
    super::icons::styled(
        s,
        TextStyle::new(size, weight).lh((size * 1.55).round()),
        ink,
    )
}

pub fn spaced_caps(s: &str, p: Palette) -> El {
    roles::CAPTION.wrap(s.to_uppercase(), p.faint)
}

/// A section heading in the reading column, with an optional count pill after it.
pub fn heading(s: &str, count: Option<usize>, key: &str, p: Palette) -> El {
    roles::section(s, count, p).key(key.to_string())
}

/// A quiet outlined chip for facts about a meeting.
pub fn chip(s: impl Into<String>, p: Palette) -> El {
    roles::META
        .wrap(s, p.soft)
        .px(10.0)
        .py(2.0)
        .radius(999.0)
        .border(1.0, p.line)
}

pub fn pressable(e: El) -> El {
    e.role("button")
        .focusable(true)
        .press_on_return()
        .cursor(Cursor::Pointer)
}

pub(super) fn plain_enter(
    open: impl Fn(&mut State, &mut rune::Tx) + 'static,
) -> impl Fn(&mut State, &rune::KeyEvent, &mut rune::Tx) -> bool + 'static {
    move |s, event, tx| {
        let enter = event.key == rune::Key::Enter && event.mods == rune::Mods::default();
        if enter && !tx.key_repeat() {
            open(s, tx);
        }
        enter
    }
}

pub(super) fn group_button(key: &'static str, label: String, grouped: bool, p: Palette) -> El {
    use super::kit::{
        button::{ButtonVariant, paint as button_paint, stateful_shell},
        tokens::{Radius, Size, Space},
    };
    let group_paint = button_paint(ButtonVariant::Neutral, p);
    let group_ink = if grouped { p.ink } else { p.soft };
    stateful_shell(
        pressable(
            row()
                .h(Size::CONTROL)
                .px(Space::X10)
                .gap(Space::X6)
                .items_center()
                .radius(Radius::BUTTON)
                .child(icons::draw(
                    &icons::CHEVRONS_UP_DOWN,
                    icons::INLINE,
                    p.faint,
                ))
                .child(roles::CONTROL.medium().line(label.clone(), group_ink)),
        ),
        super::kit::ControlState::Rest,
        &group_paint,
        Radius::BUTTON,
        p,
    )
    .key(key)
    .label(label)
}

pub fn menu_trigger(
    button: El,
    open: bool,
    p: Palette,
    toggle: impl Fn(&mut State) + Clone + 'static,
) -> El {
    button
        .expanded(open)
        .focus_ring(1.0, 0.0, p.line)
        .on_press(toggle.clone())
        .on_key(move |s, event, tx| {
            if event.key != Key::Enter || event.mods != rune::Mods::default() {
                return false;
            }
            if !tx.key_repeat() {
                toggle(s);
            }
            true
        })
}

pub fn menu_surface(
    k: &Kit,
    p: Palette,
    layer: &mut Vec<El>,
    rows: El,
    (key, trigger, side, align, width): (&str, &str, Side, Align, f32),
    close: fn(&mut State),
) {
    let rows = rune_kit::popover::fit_scroll(rows);
    let scroll = rune_kit::scroll_bar(k, &format!("{key}-scroll-area"), "scroll", rows)
        .w_full()
        .shrink()
        .min_h(0.0);
    let frame = super::kit::menu::menu_surface(p)
        .key(format!("{key}-menu"))
        .w(width.clamp(220.0, 300.0))
        .role("menu")
        .label(if key == "profile-menu" {
            "Profile menu"
        } else {
            "Actions"
        })
        .focus_group()
        .child(scroll)
        .anchored_fit(trigger, side, align, 6.0)
        .transition(super::kit::motion::popover(side, align))
        .token_motion(k.motion.overlay)
        .focus_return(trigger)
        .modal(true, close);
    layer.push(rune_kit::scrim(format!("{key}-scrim"), close));
    layer.push(frame);
}

pub fn menu_separator(p: Palette) -> El {
    super::kit::menu::menu_separator(p)
}

pub(super) fn scope_list_row(
    name: String,
    kind: &str,
    date: Option<&str>,
    icon: &'static Icon,
    selected: bool,
    ink: Color,
    p: Palette,
) -> El {
    use super::kit::tokens::{Radius, Space};
    let role = if selected {
        roles::COMPACT_SECTION
    } else {
        roles::COMPACT_SECTION.regular()
    };
    let title = role.choice_name(&name, ink);
    let content = if let Some(date) = date {
        col()
            .gap(Space::X1)
            .child(title)
            .child(roles::META.line(format!("{kind} · {date}"), p.faint))
    } else {
        title
    };
    pressable(
        row()
            .w_full()
            .h(Space::X32)
            .items_center()
            .px(Space::X10)
            .gap(Space::X10)
            .child(icons::draw(icon, icons::ROW, p.soft).a11y_hidden())
            .child(content.grow(1.0).shrink().min_w(Space::X0).a11y_hidden())
            .children(
                (date.is_none() && !kind.is_empty())
                    .then(|| roles::META.line(kind, p.faint).a11y_hidden()),
            ),
    )
    .role("option")
    .checked(selected)
    .radius(Radius::ROW)
    .hover(p.chip)
}

pub fn menu_row(
    name: impl Into<String>,
    p: Palette,
    detail: Option<&str>,
    icon: Option<&'static Icon>,
    shortcut: Option<&str>,
) -> El {
    menu_row_base(name, p, detail, icon, shortcut).focus_highlight(p.chip)
}

pub(super) fn menu_row_base(
    name: impl Into<String>,
    p: Palette,
    detail: Option<&str>,
    icon: Option<&'static Icon>,
    shortcut: Option<&str>,
) -> El {
    super::kit::menu::menu_item(name, detail, icon, shortcut, false, p)
}

/// Disabled push controls retain their role but never take pointer or keyboard input.
pub trait ButtonDisabled {
    fn button_disabled(self, disabled: bool) -> Self;
}
impl ButtonDisabled for El {
    fn button_disabled(self, disabled: bool) -> Self {
        if disabled {
            super::kit::button::disabled_look(self)
        } else {
            self
        }
    }
}

/// A text link with a quiet hover.
pub fn link(s: impl Into<String>, p: Palette) -> El {
    pressable(
        roles::CONTROL
            .icon_label(s, p.ink)
            .px(4.0)
            .radius(crate::ui::kit::tokens::corner(5.0)),
    )
    .hover(p.chip)
}

/// Drill-down navigation has one parent and one current item.
pub fn breadcrumb(
    parent: &str,
    current: &str,
    key: &str,
    p: Palette,
    back: impl Fn(&mut State) + 'static,
) -> El {
    let style = roles::text_style(TextStyle::new(13.0, 400.0).lh(20.0));
    row()
        .key(key)
        .role("navigation")
        .label("Breadcrumb")
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(7.0)
        .child(
            text(parent)
                .font(style)
                .color(p.soft)
                .truncate()
                .min_w(0.0)
                .max_w(160.0)
                .key(format!("{key}-parent"))
                .link(
                    Link::new(0..parent.len(), "parent")
                        .hover(LinkPaint::new().color(p.soft).underline(p.soft)),
                )
                .on_link(move |s: &mut State, _, _| back(s)),
        )
        .child(super::icons::draw(
            &super::icons::CHEVRON_RIGHT,
            14.0,
            p.soft,
        ))
        .child(
            text(current)
                .font(TextStyle {
                    weight: 500.0,
                    ..style
                })
                .color(p.ink)
                .truncate()
                .min_w(0.0)
                .grow(1.0)
                .key(format!("{key}-current")),
        )
}

#[derive(Clone, Copy)]
pub enum ButtonRole {
    Primary,
    Secondary,
    Ghost,
    Destructive,
}

pub fn button_role(name: &str, primary: bool) -> ButtonRole {
    if name.starts_with("Remove") || name.starts_with("Delete") || name.starts_with("Forget") {
        ButtonRole::Destructive
    } else if primary {
        ButtonRole::Primary
    } else {
        ButtonRole::Ghost
    }
}

/// All push buttons share geometry and state paint. Navigation uses `link`.
pub fn button(name: impl Into<String>, key: &str, role: ButtonRole, p: Palette) -> El {
    button_state(name.into(), key, role, rune_kit::State::Rest, p)
}

pub fn row_button(name: impl Into<String>, key: &str, role: ButtonRole, p: Palette) -> El {
    button(name, key, role, p)
}

pub fn row_action(name: impl Into<String>, key: &str, p: Palette) -> El {
    let name = name.into();
    let role = button_role(&name, false);
    row_button(name, key, role, p)
}

fn kit_button_variant(role: ButtonRole) -> super::kit::button::ButtonVariant {
    match role {
        ButtonRole::Primary => super::kit::button::ButtonVariant::Primary,
        ButtonRole::Secondary | ButtonRole::Ghost => super::kit::button::ButtonVariant::Neutral,
        ButtonRole::Destructive => super::kit::button::ButtonVariant::Danger,
    }
}

fn button_state(
    name: String,
    key: &str,
    role: ButtonRole,
    state: rune_kit::State,
    p: Palette,
) -> El {
    let mut button =
        super::kit::button::button_with_state(name, kit_button_variant(role), state, p);
    if !key.is_empty() {
        button = button.key(key);
    }
    button
}

pub fn icon_button(
    icon: &'static rune::Icon,
    label: &str,
    key: &str,
    role: ButtonRole,
    p: Palette,
) -> El {
    let mut button = super::kit::icon_button::icon_button(icon, label, kit_button_variant(role), p);
    if !key.is_empty() {
        button = button.key(key);
    }
    button
}

pub fn action(name: impl Into<String>, p: Palette) -> El {
    let name = name.into();
    let role = button_role(&name, false);
    button(name, "", role, p)
}

pub fn quiet_button(s: &str, key: &str, p: Palette) -> El {
    button(s, key, ButtonRole::Ghost, p)
}

pub fn button_sheet(p: Palette) -> El {
    use rune_kit::State::*;
    let mut sheet = col()
        .w_full()
        .padding(16.0)
        .gap(12.0)
        .child(roles::TITLE.wrap("Quiet ink buttons", p.ink));
    for (name, role) in [
        ("Primary", ButtonRole::Primary),
        ("Secondary", ButtonRole::Secondary),
        ("Ghost", ButtonRole::Ghost),
        ("Remove", ButtonRole::Destructive),
    ] {
        let mut group = col().gap(8.0).child(roles::GROUP.wrap(name, p.ink));
        let mut buttons = row().flex_wrap().gap(8.0);
        for (label, state) in [
            ("Rest", Rest),
            ("Hover", Hover),
            ("Pressed", Pressed),
            ("Focus", Focus),
            ("Disabled", Disabled),
        ] {
            buttons = buttons.child(button_state(
                label.into(),
                &format!("sheet-{name}-{label}"),
                role,
                state,
                p,
            ));
        }
        group = group.child(buttons).child(
            button("Compact 28 px", &format!("compact-{name}"), role, p)
                .h(28.0)
                .self_start(),
        );
        sheet = sheet.child(group.child(row().gap(8.0).items_center().child(icon_button(
            &super::icons::ARROW_RIGHT,
            "Continue",
            &format!("icon-{name}"),
            role,
            p,
        ))));
    }
    scroll(sheet, "button-sheet-scroll")
}

pub fn hairline(p: Palette) -> El {
    el().w_full().h(1.0).fill(p.line)
}

#[derive(Clone, Copy)]
pub enum BannerKind {
    Info,
    Working,
    Problem,
}

/// Shared page-column notices. Actions and optional details are added by the caller.
pub fn banner(title: &str, body: impl Into<String>, kind: BannerKind, p: Palette) -> El {
    let problem = matches!(kind, BannerKind::Problem);
    let ink = if problem { p.warn } else { p.ink };
    let mark = match kind {
        BannerKind::Problem => super::icons::draw(&super::icons::WARNING, 16.0, ink),
        BannerKind::Info => roles::NAME.wrap("i", p.soft),
        BannerKind::Working => dot(6.0, ink),
    };
    super::kit::notice::notice_surface(
        if problem {
            super::kit::notice::NoticeVariant::Problem
        } else {
            super::kit::notice::NoticeVariant::Info
        },
        p,
    )
    .gap(super::kit::tokens::Space::X12)
    .role(if problem { "alert" } else { "status" })
    .child(
        row()
            .gap(10.0)
            .items_center()
            .child(mark)
            .child(roles::NAME.wrap(title, ink).grow(1.0).min_w(0.0)),
    )
    .child(roles::SMALL.wrap(body, p.ink))
}

pub fn notice_action(name: &str, p: Palette) -> El {
    pressable(
        roles::CONTROL
            .bold()
            .wrap(name, p.ink)
            .spans([Span::new(0, name.len()).underline(p.ink)]),
    )
    .focus_ring(2.0, 2.0, p.accent)
}

/// A retry that is running stays focusable and dimmed, but takes no second press, so keyboard
/// focus is not lost when it starts.
pub fn retry_action(action: El, running: bool, on_press: impl Fn(&mut State) + 'static) -> El {
    if running {
        action.dim(0.5)
    } else {
        action.on_press(on_press)
    }
}

pub fn inline_notice(message: &str, action: El, p: Palette) -> El {
    row()
        .gap(6.0)
        .items_center()
        .flex_wrap()
        .child(icons::draw(&icons::WARNING, 14.0, p.warn))
        .child(roles::CONTROL.wrap(message, p.soft).role("status"))
        .child(action)
}

pub fn scroll(content: El, key: &str) -> El {
    col()
        .key(key.to_string())
        .grow(1.0)
        .min_h(0.0)
        .min_w(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(content)
}

/// The bullet column of a point. Colour carries the kind, the shape stays small.
fn bullet(kind: &str, number: Option<usize>, p: Palette) -> El {
    let glyph = |g: &str, ink: Color, weight: f32| {
        text(g.to_string())
            .font(roles::text_style(TextStyle::new(14.0, weight).lh(BODY_LH)))
            .color(ink)
    };
    let line = roles::READ.style().line_height;
    let icon =
        |icon, ink| super::icons::draw(icon, 16.0, ink).mt(((line - BODY_LH) / 2.0).max(0.0));
    let mark = match (number, kind) {
        (Some(n), _) => glyph(&format!("{n}."), p.ok, 600.0),
        (None, "decided") => icon(&super::icons::FLAG, p.ok),
        (None, "concern") => icon(&super::icons::WARNING, p.warn),
        (None, "open") => icon(&super::icons::HELP, p.open),
        (None, "response") => el()
            .size(6.0, 6.0)
            .radius(3.0)
            .border(1.3, p.faint)
            .mt(line / 2.0),
        _ => el().size(5.0, 5.0).radius(2.5).fill(p.mark).mt(line / 2.0),
    };
    col().w(22.0).items_center().child(mark)
}

/// Recording positions keep a minutes field even before the first minute.
pub fn recording_time(at: &str) -> String {
    core::seconds(at).map_or_else(
        || at.to_string(),
        |seconds| format!("{}:{:02}", seconds / 60, seconds % 60),
    )
}

/// The timestamp that opens the transcript at its line.
pub fn stamp(at: &[String], origin: &str, p: Palette) -> Option<El> {
    let first = at.first()?.clone();
    let origin = origin.to_string();
    let shown = format!("\u{b7} {} in recording", recording_time(&first));
    Some(
        pressable(text(shown.clone()).font(roles::TIME.style()).color(p.faint))
            .key(format!("stamp-{origin}"))
            .label(format!("Open the transcript at {}", recording_time(&first)))
            .help("Time in the recording. Open the transcript.")
            .px(5.0)
            .py(1.0)
            .radius(crate::ui::kit::tokens::corner(4.0))
            .hover(p.chip)
            .on_press(move |s: &mut State, tx: &mut rune::Tx| s.jump(&first, origin.clone(), tx)),
    )
}

/// A point: bullet, text with the speaker, and a timestamp link. Decisions are bold, open
/// questions are softer, and responses sit one level in, under the point they answer.
pub fn point_row(pt: &Point, key: String, number: Option<usize>, from: bool, p: Palette) -> El {
    // Decided points are the key items of a topic, in bold. The numbered Decisions list is
    // all decisions, so it uses a lighter weight to stay readable.
    let decided = pt.kind == "decided";
    let weight = match (decided, number) {
        (true, None) => 600.0,
        (_, Some(_)) => 500.0,
        _ => 400.0,
    };
    let ink = if pt.kind == "open" { p.soft } else { p.ink };
    let mut content = pt.text.clone();
    let mut spans = Vec::new();
    if let Some(who) = &pt.who {
        content.push_str("  ");
        let start = content.len();
        // Non-breaking spaces keep the speaker on one line.
        content.push_str(&format!("\u{b7}\u{a0}{}", who.replace(' ', "\u{a0}")));
        spans.push(
            Span::new(start, content.len())
                .weight(400.0)
                .size(roles::META.style().size)
                .color(p.faint),
        );
    }
    let mut body = row()
        .flex_wrap()
        .items_center()
        .gaps(4.0, 0.0)
        .grow(1.0)
        .min_w(0.0)
        .child(
            text(content)
                .font(
                    roles::Role {
                        weight,
                        ..roles::READ
                    }
                    .style(),
                )
                .color(ink)
                .wrap()
                .spans(spans)
                .min_w(0.0)
                .shrink(),
        );
    if let Some(at) = pt.at.first() {
        let at = at.clone();
        let origin = key.clone();
        let time = recording_time(&at);
        let caption = format!("at\u{a0}{time}");
        let link = Link::new(0..caption.len(), "source")
            .label(format!("Open the transcript at {time}"))
            .help("Read this in the transcript")
            .hover(LinkPaint::new().color(p.ink).bg(p.chip));
        body = body.child(
            roles::TIME
                .wrap(caption, p.faint)
                .key(format!("{key}-time"))
                .min_w(0.0)
                .shrink()
                .link(link)
                .on_link(move |s: &mut State, _, tx| s.jump(&at, origin.clone(), tx)),
        );
    }
    let mut r = row()
        .key(key)
        .gap(8.0)
        .py(3.0)
        .pr(6.0)
        .radius(crate::ui::kit::tokens::corner(8.0))
        .child(bullet(&pt.kind, number, p))
        .child(body);
    if pt.kind == "response" {
        r = r.pl(26.0);
    }
    if from {
        r = r.fill(p.hit);
    }
    r
}

/// Highlighted text from byte ranges into `text`.
pub fn highlighted(
    text_: &str,
    ranges: &[std::ops::Range<usize>],
    role: roles::Role,
    ink: Color,
    mark_bg: Color,
) -> El {
    let spans: Vec<Span> = ranges
        .iter()
        .map(|r| Span::new(r.start, r.end).weight(600.0).bg(mark_bg, 1.5))
        .collect();
    role.wrap(text_, ink).spans(spans)
}

fn notice_row(note: &str, p: Palette, icon: Option<&'static rune::Icon>) -> El {
    row()
        .px(24.0)
        .py(8.0)
        .gap(12.0)
        .items_center()
        .fill(p.warnbg)
        .children(icon.map(|icon| super::icons::draw(icon, 16.0, p.warn)))
        .child(roles::CONTROL.wrap(note, p.warn).grow(1.0))
}
/// A persistent status strip using the same geometry as dismissible notices.
pub fn status_notice(note: &str, icon: &'static rune::Icon, p: Palette) -> El {
    notice_row(note, p, Some(icon)).role("alert")
}
/// A warning strip above a page, with a Dismiss link.
pub fn notice_bar(note: &str, p: Palette) -> El {
    notice_row(note, p, None).child(
        action("Dismiss", p)
            .key("notice-dismiss")
            .on_press(|s: &mut State| s.notice = None),
    )
}

/// The key of the strips above a page and the gap below them, for pages that measure the room left.
pub const PAGE_NOTICES: &str = "page-notices";

/// The strips above a page, in order, with one gap below the last. Nothing without a strip.
/// The gap has no fill, so it shows the page behind it.
pub fn page_notices(strips: impl IntoIterator<Item = El>) -> Option<El> {
    let mut strips = strips.into_iter().peekable();
    strips.peek().is_some().then(|| {
        col()
            .key(PAGE_NOTICES)
            .w_full()
            .pb(super::kit::tokens::Space::X12)
            .children(strips)
    })
}

/// The rect of the page's dismissible strip.
#[cfg(test)]
pub(in crate::ui) fn notice_bounds<S: 'static>(rt: &rune::Runtime<S>) -> [f32; 4] {
    let elements = rt.elements();
    let dismiss = elements
        .iter()
        .find(|el| !el.exiting && el.key.as_deref() == Some("notice-dismiss"))
        .expect("a dismissible strip");
    let (strip, _) = dismiss.path.rsplit_once('/').unwrap();
    elements.iter().find(|el| el.path == strip).unwrap().rect
}

/// A small rounded label on a tint: a status, a kind of change.
pub fn badge(s: impl Into<String>, ink: Color, bg: Option<Color>) -> El {
    let s: String = s.into();
    let b = text(s)
        .font(roles::META.bold().style())
        .color(ink)
        .px(8.0)
        .py(1.0)
        .radius(999.0);
    match bg {
        Some(f) => b.fill(f),
        None => b,
    }
}

/// A filled dot, as the mark of a severity or a project.
pub fn dot(size: f32, ink: Color) -> El {
    el().size(size, size).radius(size / 2.0).fill(ink)
}

/// Where a list page and its right-hand panel sit: the list's width with the panel open, the
/// panel's width, and whether the panel covers the list because there is no room for both.
pub fn split_geometry(s: &State, panel_open: bool) -> (f32, f32, bool) {
    let width = (s.app_w.get() - super::nav::width(s)).max(0.0);
    // Callers also probe the mode before deciding whether they have a panel to render.
    let layout = pane_layout(width, s.pane_h.get(), false, true);
    let list = layout
        .list
        .filter(|_| panel_open)
        .map_or(width, |r| r.width);
    let detail = layout.detail.expect("an open pane has a detail rect");
    (list, detail.width, layout.list.is_none())
}

/// The panel's top strip: a caption, the way back on a narrow window, and the close button.
pub fn panel_top(title: &str, back: &str, overlay: bool, close: fn(&mut State), p: Palette) -> El {
    panel_top_with(title, back, overlay, close, |control| control, p)
}

/// `panel_top` for a panel opened beside Ask: its mouse presses leave the caret in the question box.
pub(super) fn panel_top_beside_ask(
    s: &State,
    title: &str,
    back: &str,
    overlay: bool,
    close: fn(&mut State),
    p: Palette,
) -> El {
    let keep = |control| super::ask::keep_caret(s, control);
    panel_top_with(title, back, overlay, close, keep, p)
}

fn panel_top_with(
    title: &str,
    back: &str,
    overlay: bool,
    close: fn(&mut State),
    control: impl Fn(El) -> El,
    p: Palette,
) -> El {
    let shut = icon_button(
        &super::icons::X,
        "Close the panel (Escape)",
        "panel-close",
        ButtonRole::Ghost,
        p,
    )
    .on_press(move |s: &mut State, tx: &mut rune::Tx| {
        close(s);
        super::ask::blur_other(tx);
    });
    let top = row().w_full().h(48.0).pr(12.0).gap(8.0).items_center();
    let top = if overlay {
        top.pl(12.0)
            .child(control(
                pressable(
                    roles::CONTROL
                        .medium()
                        .icon_label(format!("\u{2039}  {back}"), p.soft),
                )
                .key("panel-back")
                .label(format!("Back to {back} (Escape)"))
                .px(10.0)
                .py(4.0)
                .radius(crate::ui::kit::tokens::corner(8.0))
                .hover(p.chip)
                .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                    close(s);
                    super::ask::blur_other(tx);
                }),
            ))
            .child(el().grow(1.0))
    } else {
        top.pl(24.0)
            .child(roles::META.line(title, p.faint).grow(1.0))
    };
    top.child(control(shut))
}

/// A panel's frame: top strip, scrolling body, hairline, footer.
pub fn panel_frame(key: &str, top: El, viewport: El, foot: El, p: Palette) -> El {
    col()
        .key(key.to_string())
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .fill(p.card)
        .child(top)
        .child(viewport)
        .child(hairline(p))
        .child(foot)
}

/// The list and panel side by side, or the panel alone when it covers the list.
pub fn list_and_panel(
    list: El,
    panel: Option<El>,
    panel_w: f32,
    overlay: bool,
    column: &str,
    p: Palette,
) -> El {
    let body = row().w_full().grow(1.0).min_h(0.0).min_w(0.0);
    match panel {
        None => body.child(list),
        Some(panel) if overlay => body.child(panel.grow(1.0)),
        Some(panel) => body
            .child(list)
            .child(pane_edge(panel, p, column).w(panel_w)),
    }
}

/// A key cap, as in "Ctrl K": a small outlined label for a shortcut.
pub fn keycap(s: impl Into<String>, p: Palette) -> El {
    roles::CAPTION
        .wrap(s, p.faint)
        .px(6.0)
        .py(1.0)
        .radius(crate::ui::kit::tokens::corner(5.0))
        .border(1.0, p.line)
}

/// A short message, pinned above the bottom controls. It slides in and fades; Rune shortens
/// that to a fade when the system asks for reduced motion. Only a finished action has the tick.
///
/// `on_toast` is the palette of the opposite theme: the toast's ground is the page's ink, so its
/// mark and `action` take colours made for that ground. The kit toast keeps its message on one
/// line, so a long one is broken here to fit the window.
pub fn toast(
    text_: &str,
    kind: ToastKind,
    action: Option<El>,
    (window_w, bottom): (f32, f32),
    p: Palette,
    on_toast: Palette,
) -> El {
    const MAX_TEXT: f32 = 420.0;
    const GUTTERS: f32 = 24.0;
    const PADDING: f32 = 28.0;
    const MARK_AND_GAP: f32 = 30.0;
    const ACTION_AND_GAP: f32 = 84.0;
    let action_w = if action.is_some() {
        ACTION_AND_GAP
    } else {
        0.0
    };
    let mark = (kind == ToastKind::Done)
        .then(|| label("\u{2713}", 13.0, 700.0, on_toast.ok).key("toast-tick"));
    let mark_w = if mark.is_some() { MARK_AND_GAP } else { 0.0 };
    let room = (window_w - GUTTERS - PADDING - mark_w - action_w).clamp(80.0, MAX_TEXT);
    let style = roles::text_style(TextStyle::new(12.5, 500.0).lh(18.0));
    let message = rune::text::measure_line_metrics(text_, style, Some(room))
        .into_iter()
        .map(|line| text_[line.range].trim_end())
        .collect::<Vec<_>>()
        .join("\n");
    col()
        .key("toast")
        .pin(Some(0.0), None, Some(0.0), Some(bottom))
        .px(12.0)
        .items_center()
        .transition(super::kit::motion::toast())
        .child(super::kit::toast::toast(message, mark, action, p))
}

#[cfg(test)]
mod tests {
    use super::recording_time;

    #[test]
    fn a_toast_without_the_tick_gives_its_width_to_the_words() {
        use super::toast;
        use crate::ui::{ToastKind, theme};
        use rune::{Cx, El, Env, Runtime, col};

        fn view(kind: &ToastKind, _: &mut Cx<ToastKind>) -> El {
            let p = theme::palette(false);
            let words = "to be or not to be ".repeat(8);
            let shown = toast(&words, *kind, None, (300.0, 0.0), p, theme::palette(true));
            col().w(300.0).h(400.0).child(shown)
        }
        let measure = |kind| {
            let mut rt = Runtime::new(kind, view, (300.0, 400.0), Env::default());
            rt.frame(0.0);
            let elements = rt.elements();
            let tick = elements
                .iter()
                .any(|e| e.key.as_deref() == Some("toast-tick"));
            let words = elements
                .iter()
                .find(|e| e.text.as_deref().is_some_and(|text| text.contains("to be")))
                .expect("the message");
            (tick, words.rect[2])
        };
        let (done_tick, done_width) = measure(ToastKind::Done);
        let (problem_tick, problem_width) = measure(ToastKind::Problem);
        assert!(done_tick && !problem_tick);
        assert!(problem_width > done_width, "{problem_width} {done_width}");
    }

    #[test]
    fn points_and_their_labels_follow_the_text_settings() {
        use super::{Point, breadcrumb, point_row, roles};
        use crate::ui::theme;
        use rune::{Cx, El, Env, Runtime, col, text::TextSystem};
        use sidenote::core::{
            AppFont, DEFAULT_LINE_HEIGHT_TENTHS, DEFAULT_TEXT_SIZE_TENTHS, MAX_LINE_HEIGHT_TENTHS,
            MAX_TEXT_SIZE_TENTHS,
        };

        const KINDS: [(&str, Option<usize>); 4] = [
            ("fact", None),
            ("decided", None),
            ("open", None),
            ("decided", Some(1)),
        ];
        fn view(_: &(), _: &mut Cx<()>) -> El {
            let p = theme::palette(false);
            col()
                .children(KINDS.iter().enumerate().map(|(i, (kind, number))| {
                    let point = Point {
                        kind: (*kind).into(),
                        text: format!("Point {i}"),
                        ..Default::default()
                    };
                    point_row(&point, format!("row-{i}"), *number, false, p)
                }))
                .child(breadcrumb("Notes", "Current page", "crumb", p, |_| {}))
        }
        let measure = || {
            let mut rt = Runtime::with_text(
                (),
                view,
                (480.0, 400.0),
                Env::default(),
                TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
            );
            rt.frame(0.0);
            let elements = rt.elements();
            ["Point 0", "Point 1", "Point 2", "Point 3", "Notes", "1."].map(|words| {
                elements
                    .iter()
                    .find(|e| e.text.as_deref() == Some(words))
                    .expect(words)
                    .rect
            })
        };
        let before = measure();
        roles::set_text_prefs(
            AppFont::Figtree,
            MAX_TEXT_SIZE_TENTHS,
            MAX_LINE_HEIGHT_TENTHS,
        );
        let larger = measure();
        roles::set_text_prefs(
            AppFont::Inter,
            DEFAULT_TEXT_SIZE_TENTHS,
            DEFAULT_LINE_HEIGHT_TENTHS,
        );
        let inter = measure();
        for i in 0..before.len() {
            assert!(larger[i][2] > before[i][2], "text {i} keeps its size");
            assert!(
                larger[i][3] > before[i][3],
                "text {i} keeps its line height"
            );
            if i < 5 {
                assert_ne!(inter[i][2], before[i][2], "text {i} keeps its font");
            }
        }
    }

    #[test]
    fn page_strips_share_one_gap_and_no_strip_leaves_the_page_in_place() {
        use super::{PAGE_NOTICES, notice_bar, notice_bounds, page_notices, status_notice};
        use crate::ui::{icons, theme};
        use rune::{Color, Cx, El, Env, Runtime, col, el};
        fn view(count: &usize, _: &mut Cx<usize>) -> El {
            let p = theme::palette(false);
            let strips = [
                notice_bar("The example was not saved.", p),
                status_notice("The example is out of date.", &icons::FLAG, p).key("status"),
            ];
            col()
                .w_full()
                .h_full()
                .fill(p.bg)
                .children(page_notices(strips.into_iter().take(*count)))
                .child(el().key("page").w_full().grow(1.0))
        }
        let rect = |rt: &Runtime<usize>, key: &str| rt.presented(key).expect(key).0;
        let near = |a: f32, b: f32| (a - b).abs() < 0.1;

        let settle = |rt: &mut Runtime<usize>| {
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
        };

        let mut rt = Runtime::new(0, view, (480.0, 400.0), Env::default());
        settle(&mut rt);
        assert!(rt.find(PAGE_NOTICES).is_none());
        assert_eq!(rect(&rt, "page")[1], 0.0);

        rt.update(|count, _| *count = 1);
        settle(&mut rt);
        let [_, y, _, h] = notice_bounds(&rt);
        assert_eq!(y, 0.0);
        assert!(near(rect(&rt, "page")[1] - (y + h), 12.0));
        let elements = rt.elements();
        let strips = elements
            .iter()
            .find(|el| el.key.as_deref() == Some(PAGE_NOTICES))
            .unwrap();
        assert_eq!(strips.fill, Color::TRANSPARENT);

        rt.update(|count, _| *count = 2);
        settle(&mut rt);
        let [_, y, _, h] = notice_bounds(&rt);
        let [_, second, _, second_h] = rect(&rt, "status");
        assert!(near(second, y + h));
        assert!(near(rect(&rt, "page")[1] - (second + second_h), 12.0));
    }

    #[test]
    fn disabled_buttons_reject_pointer_and_keyboard_even_with_a_handler() {
        use super::{ButtonDisabled, ButtonRole, button};
        use rune::{Cx, El, Env, Key, KeyEvent, Mods, Runtime};
        #[derive(Default)]
        struct Clicks {
            disabled: bool,
            count: usize,
        }
        fn view(s: &Clicks, _: &mut Cx<Clicks>) -> El {
            button(
                "Example",
                "example",
                ButtonRole::Secondary,
                crate::ui::theme::palette(false),
            )
            .button_disabled(s.disabled)
            .on_press(|s: &mut Clicks| s.count += 1)
        }
        let mut runtime = Runtime::new(
            Clicks {
                disabled: true,
                count: 0,
            },
            view,
            (180.0, 80.0),
            Env::default(),
        );
        runtime.frame(0.0);
        runtime.pointer_move(20.0, 16.0);
        runtime.pointer_down(20.0, 16.0);
        runtime.pointer_up(20.0, 16.0);
        runtime.set_full_keyboard_access(true);
        for key in [Key::Tab, Key::Enter] {
            runtime.key(KeyEvent {
                key,
                mods: Mods::default(),
            });
            runtime.frame(1.0 / 60.0);
        }
        assert_eq!(runtime.state.count, 0);
        runtime.update(|s, _| s.disabled = false);
        runtime.frame(1.0 / 60.0);
        let bounds = runtime
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("example"))
            .unwrap()
            .rect;
        let (x, y) = (bounds[0] + bounds[2] / 2.0, bounds[1] + bounds[3] / 2.0);
        runtime.pointer_move(x, y);
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert_eq!(runtime.state.count, 1);
    }

    #[test]
    fn enter_and_space_each_press_a_focused_button_once() {
        use super::{group_button, notice_action, pressable};
        use crate::ui::{
            kit::nav_item::{NavItemState, nav_item},
            theme,
        };
        use rune::{Cx, El, Env, Key, Runtime, col, text};
        #[derive(Default)]
        struct Presses {
            count: usize,
            window_enter: usize,
        }
        fn view(_: &Presses, _: &mut Cx<Presses>) -> El {
            let p = theme::palette(false);
            let press = |s: &mut Presses| s.count += 1;
            let nav = nav_item("Northwind", None, None, NavItemState::Rest, false, p);
            col()
                .child(pressable(text("Open")).key("row").on_press(press))
                .child(
                    pressable(text("Done"))
                        .key("tick")
                        .role("checkbox")
                        .on_press(press),
                )
                .child(nav.key("nav").on_press(press))
                .child(notice_action("Retry", p).key("notice").on_press(press))
                .child(group_button("group", "Group".into(), false, p).on_press(press))
        }
        for key in ["row", "tick", "nav", "notice", "group"] {
            let mut rt = Runtime::new(Presses::default(), view, (400.0, 400.0), Env::default());
            rt.on_key = Some(|s, event, _| {
                let enter = event.key == Key::Enter;
                s.window_enter += usize::from(enter);
                enter
            });
            rt.frame(0.0);
            rt.update(|_, tx| tx.focus(key, true));
            rt.frame(0.0);
            rt.repeat_key(Key::Enter.into());
            rt.frame(0.0);
            assert_eq!(rt.state.count, 0, "{key} pressed on key repeat");
            rt.key(Key::Enter.into());
            rt.frame(0.0);
            assert_eq!(rt.state.count, 1, "{key} on Enter");
            rt.key(Key::Text(" ".into()).into());
            rt.frame(0.0);
            assert_eq!(rt.state.count, 2, "{key} on Space");
            assert_eq!(rt.state.window_enter, 0, "{key} let Enter reach the window");
        }
    }

    #[test]
    fn link_enter_and_space_each_activate_once() {
        use super::link;
        use rune::{Cx, El, Env, Key, KeyEvent, Mods, Runtime};
        #[derive(Default)]
        struct Clicks {
            count: usize,
            window_enter: usize,
        }
        fn view(_: &Clicks, _: &mut Cx<Clicks>) -> El {
            link("Open Tasks", crate::ui::theme::palette(false))
                .key("open-tasks")
                .on_press(|s: &mut Clicks| s.count += 1)
        }
        let mut runtime = Runtime::new(Clicks::default(), view, (180.0, 80.0), Env::default());
        runtime.on_key = Some(|s, event, _| {
            if event.key == Key::Enter {
                s.window_enter += 1;
                return true;
            }
            false
        });
        runtime.frame(0.0);
        runtime.update(|_, tx| tx.focus("open-tasks", true));
        runtime.frame(0.0);
        for key in [Key::Enter, Key::Text(" ".into())] {
            runtime.key(KeyEvent {
                key,
                mods: Mods::default(),
            });
            runtime.frame(0.0);
        }
        assert_eq!(runtime.state.count, 2);
        assert_eq!(runtime.state.window_enter, 0);
    }

    #[test]
    fn recording_times_keep_minutes_when_the_source_omits_hours() {
        for (source, shown) in [
            ("00:00:24", "0:24"),
            ("00:24", "0:24"),
            ("00:04:10", "4:10"),
            ("04:10", "4:10"),
            ("01:04:10", "64:10"),
            ("01:02.520", "1:02"),
        ] {
            assert_eq!(recording_time(source), shown);
        }
    }
}
