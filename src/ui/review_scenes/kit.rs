use super::Scene;
use crate::ui::kit::card::CardVariant;
use crate::ui::kit::tokens::{Radius, Space};
use crate::ui::{State, cards, hex, icons, nav, roles, rows, theme, theme::Palette, widgets};
use rune::{Cx, El, col, el, row};
use sidenote::core::Urgency;
use std::{cell::Cell, rc::Rc};

#[derive(Clone, Copy)]
pub(in crate::ui) enum Gallery {
    Button,
    Card,
    ListRow,
    NavItem,
    SettingsRow,
    EmptyState,
}

thread_local! {
    static GALLERY: Cell<Option<Gallery>> = const { Cell::new(None) };
}

pub(in crate::ui) const SCENES: &[Scene] = &[
    ("kit-button", button),
    ("kit-card", card),
    ("kit-list-row", list_row),
    ("kit-nav-item", nav_item),
    ("kit-settings-row", settings_row),
    ("kit-empty-state", empty_state),
];

fn select(gallery: Gallery) {
    GALLERY.with(|selected| selected.set(Some(gallery)));
}

pub(in crate::ui) fn gallery_for(_: &State) -> Option<Gallery> {
    GALLERY.with(|selected| selected.get())
}

fn scene(s: &mut State, gallery: Gallery) {
    s.row_sheet = true;
    select(gallery);
}

fn button(s: &mut State) {
    scene(s, Gallery::Button);
}

fn card(s: &mut State) {
    scene(s, Gallery::Card);
}

fn list_row(s: &mut State) {
    scene(s, Gallery::ListRow);
}

fn nav_item(s: &mut State) {
    scene(s, Gallery::NavItem);
    hex::scene(s, true);
}

fn settings_row(s: &mut State) {
    scene(s, Gallery::SettingsRow);
}

fn empty_state(s: &mut State) {
    scene(s, Gallery::EmptyState);
}

pub(in crate::ui) fn render(gallery: Gallery, s: &State, cx: &mut Cx<State>, p: Palette) -> El {
    match gallery {
        Gallery::Button => button_gallery(p),
        Gallery::Card => card_gallery(p),
        Gallery::ListRow => list_row_gallery(cx.is_reduced_motion(), p),
        Gallery::NavItem => nav_item_gallery(s, s.theme_mode.is_dark(cx.system_dark()), p),
        Gallery::SettingsRow => settings_row_gallery(p),
        Gallery::EmptyState => empty_state_gallery(p),
    }
}

fn section(title: &str, content: El, p: Palette) -> El {
    col()
        .w_full()
        .gap(roles::META_GAP)
        .child(roles::GROUP.wrap(title, p.soft))
        .child(content)
}

fn page(title: &str, content: El, p: Palette) -> El {
    col()
        .key("kit-gallery")
        .w_full()
        .h_full()
        .fill(p.bg)
        .padding(widgets::SIDE_GUTTER)
        .gap(roles::SECTION_GAP)
        .child(roles::TITLE.wrap(title, p.ink).key("kit-gallery-title"))
        .child(widgets::scroll(
            content.key("kit-gallery-content"),
            "kit-gallery-scroll",
        ))
}

#[derive(Clone, Copy)]
enum PreviewState {
    Rest,
    Hover,
    Pressed,
    Focus,
    Disabled,
}

const PREVIEW_STATES: [(&str, PreviewState); 5] = [
    ("Rest", PreviewState::Rest),
    ("Hover", PreviewState::Hover),
    ("Pressed", PreviewState::Pressed),
    ("Focus", PreviewState::Focus),
    ("Disabled", PreviewState::Disabled),
];

fn apply_preview_state(
    control: El,
    role: widgets::ButtonRole,
    state: PreviewState,
    radius: f32,
    p: Palette,
) -> El {
    match state {
        PreviewState::Rest => control,
        PreviewState::Hover | PreviewState::Pressed => {
            let overlay = if matches!(role, widgets::ButtonRole::Primary) {
                if matches!(state, PreviewState::Hover) {
                    p.button_primary_hover
                } else {
                    p.button_primary_pressed
                }
            } else if matches!(state, PreviewState::Hover) {
                p.button_hover
            } else {
                p.button_pressed
            };
            control.child(
                el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .fill(overlay)
                    .radius(radius),
            )
        }
        PreviewState::Focus => control.outline(Space::X2, Space::X2, p.accent),
        PreviewState::Disabled => control.disabled(true).inert().dim(0.5),
    }
}

fn button_variant_group(title: &str, slug: &str, role: widgets::ButtonRole, p: Palette) -> El {
    let mut controls = row().flex_wrap().gap(Space::X8);
    for (label, state) in PREVIEW_STATES {
        let key = format!("kit-button-{slug}-{}", label.to_lowercase());
        let control = widgets::button(label, &key, role, p);
        controls = controls.child(apply_preview_state(control, role, state, Radius::BUTTON, p));
    }
    col()
        .gap(roles::META_GAP)
        .child(roles::GROUP.wrap(title, p.soft))
        .child(controls)
}

fn icon_button_group(p: Palette) -> El {
    let mut controls = row().flex_wrap().gap(Space::X8);
    for (label, state) in PREVIEW_STATES {
        let key = format!("kit-button-icon-{}", label.to_lowercase());
        let control = widgets::icon_button(
            &icons::ARROW_RIGHT,
            "Continue",
            &key,
            widgets::ButtonRole::Ghost,
            p,
        );
        controls = controls.child(apply_preview_state(
            control,
            widgets::ButtonRole::Ghost,
            state,
            Radius::ICON_BUTTON,
            p,
        ));
    }
    col()
        .gap(roles::META_GAP)
        .child(roles::GROUP.wrap("Icon button", p.soft))
        .child(controls)
}

fn button_gallery(p: Palette) -> El {
    let content = col()
        .w_full()
        .gap(roles::SECTION_GAP)
        .child(button_variant_group(
            "Primary",
            "primary",
            widgets::ButtonRole::Primary,
            p,
        ))
        .child(button_variant_group(
            "Neutral",
            "neutral",
            widgets::ButtonRole::Secondary,
            p,
        ))
        .child(button_variant_group(
            "Danger",
            "danger",
            widgets::ButtonRole::Destructive,
            p,
        ))
        .child(icon_button_group(p));
    page("Button", content, p)
}

fn card_sample(title: &str, compact: bool, p: Palette) -> El {
    let copy = cards::copy(
        cards::settings_title(title, p),
        "Related settings and actions stay inside one surface.",
        p,
    );
    let action = widgets::quiet_button(
        "Open",
        if compact {
            "kit-card-compact-open"
        } else {
            "kit-card-open"
        },
        p,
    );
    let content = if compact {
        cards::row_shell().child(copy).child(action)
    } else {
        cards::settings_row(true).child(copy).child(action)
    };
    let variant = if compact {
        CardVariant::Compact
    } else {
        CardVariant::Regular
    };
    crate::ui::kit::card::card([content], variant, p)
}

fn card_gallery(p: Palette) -> El {
    let content = col()
        .w_full()
        .gap(roles::SECTION_GAP)
        .child(section("Card", card_sample("Card", false, p), p))
        .child(section(
            "Compact card",
            card_sample("Compact card", true, p),
            p,
        ));
    page("Card", content, p)
}

fn task_sample(cursor: rows::Cursor, tall: bool, reduced: bool, p: Palette) -> El {
    let toggle: rows::Action = Rc::new(|_| {});
    let task = rows::Task {
        row: rows::Row {
            title: "Send the revised timeline",
            cursor,
            interactive: true,
            ..rows::Row::default()
        },
        description: tall.then_some("Update the plan with the team's feedback."),
        project: tall.then_some("Release plan"),
        owner: tall.then_some("You"),
        due: tall.then_some(("Today", Urgency::Today, false)),
        status: rows::Status::Open,
        toggle: Some(toggle),
    };
    let item = rows::task_row(task, rows::Density::List, widgets::WIDE_WIDTH, reduced, p);
    if tall {
        item.min_h(widgets::ASK_HEIGHT)
    } else {
        item
    }
}

fn list_row_gallery(reduced: bool, p: Palette) -> El {
    let mut content = col().w_full().gap(roles::SECTION_GAP);
    for (label, cursor) in [
        ("Rest", rows::Cursor::Rest),
        ("Hover", rows::Cursor::Hover),
        ("Focus", rows::Cursor::Keyboard),
        ("Selected", rows::Cursor::Selected),
    ] {
        content = content.child(section(label, task_sample(cursor, false, reduced, p), p));
    }
    content = content.child(section(
        "Tall",
        task_sample(rows::Cursor::Rest, true, reduced, p),
        p,
    ));
    page("List row", content, p)
}

fn nav_item_gallery(s: &State, dark: bool, p: Palette) -> El {
    let sidebar_p = theme::sidebar_palette(dark, p);
    let mut layer = Vec::new();
    let wide = nav::sidebar(s, sidebar_p, p, true, &mut layer);
    let compact = nav::sidebar(s, sidebar_p, p, false, &mut layer);
    let panes = row()
        .w_full()
        .grow(1.0)
        .min_h(Space::X0)
        .gap(roles::SECTION_GAP)
        .items_start()
        .child(
            col()
                .gap(roles::META_GAP)
                .child(roles::GROUP.wrap("Rest, hover target and selected", p.soft))
                .child(wide),
        )
        .child(
            col()
                .gap(roles::META_GAP)
                .child(roles::GROUP.wrap("Compact", p.soft))
                .child(compact),
        );
    col()
        .key("kit-gallery")
        .w_full()
        .h_full()
        .fill(p.bg)
        .padding(widgets::SIDE_GUTTER)
        .gap(roles::SECTION_GAP)
        .child(
            roles::TITLE
                .wrap("Nav item", p.ink)
                .key("kit-gallery-title"),
        )
        .child(panes)
}

fn settings_sample(title: &str, help: Option<&str>, key: &str, p: Palette) -> El {
    let heading = cards::settings_title(title, p);
    let copy = if let Some(help) = help {
        cards::copy(heading, help, p)
    } else {
        cards::copy_column().child(heading)
    };
    cards::settings_row(help.is_some())
        .child(copy)
        .child(widgets::quiet_button("Change", key, p))
}

fn settings_row_gallery(p: Palette) -> El {
    let card = cards::panel(p)
        .child(settings_sample(
            "Keep audio",
            None,
            "kit-settings-change",
            p,
        ))
        .child(widgets::hairline(p))
        .child(settings_sample(
            "Stop forgotten recordings",
            Some("End a recording when no one is speaking."),
            "kit-settings-help-change",
            p,
        ));
    page("Settings row", section("Rest", card, p), p)
}

fn empty_state_gallery(p: Palette) -> El {
    let content = col()
        .w_full()
        .gap(roles::SECTION_GAP)
        .child(section(
            "Empty state",
            widgets::state::empty_state(
                "No meetings yet",
                "Summaries and tasks will appear here after the first recording.",
                None,
                p,
            ),
            p,
        ))
        .child(section(
            "Empty state with action",
            widgets::state::empty_state(
                "Nothing selected",
                "Choose a meeting to read its summary.",
                Some(widgets::quiet_button(
                    "Open Meetings",
                    "kit-empty-open-meetings",
                    p,
                )),
                p,
            ),
            p,
        ));
    page("Empty state", content, p)
}
