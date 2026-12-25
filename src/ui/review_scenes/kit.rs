use super::Scene;
use crate::ui::kit::ControlState;
use crate::ui::kit::ask_pill::ask_pill;
use crate::ui::kit::avatar::{avatar, avatar_stack};
use crate::ui::kit::button::{ButtonVariant, button_with_state};
use crate::ui::kit::card::CardVariant;
use crate::ui::kit::chip::{ChipVariant, chip};
use crate::ui::kit::icon_button::icon_button_with_state;
use crate::ui::kit::list_row::{ListRowState, ListRowVariant, list_row as kit_list_row};
use crate::ui::kit::live_pill::live_pill;
use crate::ui::kit::menu::{menu_item, menu_separator, menu_surface};
use crate::ui::kit::nav_item::{ICON_SLOT, NavItemState, nav_item as kit_nav_item};
use crate::ui::kit::notice::{NoticeVariant, notice};
use crate::ui::kit::search_field::search_field;
use crate::ui::kit::segmented::{SegmentedVariant, segment, segment_label, segmented_track};
use crate::ui::kit::sheet::{SheetVariant, sheet};
use crate::ui::kit::switch::switch;
use crate::ui::kit::tabs::{tab, tabs_row};
use crate::ui::kit::toast::toast;
use crate::ui::kit::tokens::Space;
#[cfg(windows)]
use crate::ui::live;
use crate::ui::{State, cards, hex, icons, nav, roles, theme, theme::Palette, widgets};
use rune::{Cx, El, col, el, row};
use std::cell::Cell;

#[derive(Clone, Copy)]
pub(in crate::ui) enum Gallery {
    Button,
    Card,
    ListRow,
    NavItem,
    SettingsRow,
    EmptyState,
    Chip,
    Segmented,
    Tabs,
    Menu,
    Sheet,
    Notice,
    Toast,
    Switch,
    Avatar,
    SearchField,
    AskPill,
    LivePill,
    #[cfg(windows)]
    Nub {
        open: bool,
    },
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
    ("kit-chip", chip_scene),
    ("kit-segmented", segmented_scene),
    ("kit-tabs", tabs_scene),
    ("kit-menu", menu_scene),
    ("kit-sheet", sheet_scene),
    ("kit-notice", notice_scene),
    ("kit-toast", toast_scene),
    ("kit-switch", switch_scene),
    ("kit-avatar", avatar_scene),
    ("kit-search-field", search_field_scene),
    ("kit-ask-pill", ask_pill_scene),
    ("kit-live-pill", live_pill_scene),
];

fn select(gallery: Gallery) {
    GALLERY.with(|selected| selected.set(Some(gallery)));
}

pub(in crate::ui) fn gallery_for(_: &State) -> Option<Gallery> {
    GALLERY.with(|selected| selected.get())
}

pub(super) fn scene(s: &mut State, gallery: Gallery) {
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

fn chip_scene(s: &mut State) {
    scene(s, Gallery::Chip);
}

fn segmented_scene(s: &mut State) {
    scene(s, Gallery::Segmented);
}

fn tabs_scene(s: &mut State) {
    scene(s, Gallery::Tabs);
}

fn menu_scene(s: &mut State) {
    scene(s, Gallery::Menu);
}

fn sheet_scene(s: &mut State) {
    scene(s, Gallery::Sheet);
}

fn notice_scene(s: &mut State) {
    scene(s, Gallery::Notice);
}

fn toast_scene(s: &mut State) {
    scene(s, Gallery::Toast);
}

fn switch_scene(s: &mut State) {
    scene(s, Gallery::Switch);
}

fn avatar_scene(s: &mut State) {
    scene(s, Gallery::Avatar);
}

fn search_field_scene(s: &mut State) {
    scene(s, Gallery::SearchField);
}

fn ask_pill_scene(s: &mut State) {
    scene(s, Gallery::AskPill);
}

fn live_pill_scene(s: &mut State) {
    scene(s, Gallery::LivePill);
}

pub(in crate::ui) fn render(gallery: Gallery, s: &State, cx: &mut Cx<State>, p: Palette) -> El {
    match gallery {
        Gallery::Button => button_gallery(p),
        Gallery::Card => card_gallery(p),
        Gallery::ListRow => list_row_gallery(p),
        Gallery::NavItem => nav_item_gallery(s, s.theme_mode.is_dark(cx.system_dark()), p),
        Gallery::SettingsRow => settings_row_gallery(p),
        Gallery::EmptyState => empty_state_gallery(p),
        Gallery::Chip => chip_gallery(p),
        Gallery::Segmented => segmented_gallery(p),
        Gallery::Tabs => tabs_gallery(p),
        Gallery::Menu => menu_gallery(p),
        Gallery::Sheet => sheet_gallery(p),
        Gallery::Notice => notice_gallery(p),
        Gallery::Toast => toast_gallery(p),
        Gallery::Switch => switch_gallery(p),
        Gallery::Avatar => avatar_gallery(p),
        Gallery::SearchField => search_field_gallery(p),
        Gallery::AskPill => ask_pill_gallery(p),
        Gallery::LivePill => live_pill_gallery(p),
        #[cfg(windows)]
        Gallery::Nub { open } => row()
            .w_full()
            .h_full()
            .items_start()
            .padding(Space::X16)
            .fill(p.bg)
            .children(live::nub::scene(s, open, cx.is_reduced_motion())),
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

const MENU_GALLERY_WIDTH: f32 = 300.0;
const NOTICE_GALLERY_WIDTH: f32 = 420.0;
const ASK_PILL_GALLERY_WIDTH: f32 = 480.0;

const PREVIEW_STATES: [(&str, ControlState); 5] = [
    ("Rest", ControlState::Rest),
    ("Hover", ControlState::Hover),
    ("Pressed", ControlState::Pressed),
    ("Focus", ControlState::Focus),
    ("Disabled", ControlState::Disabled),
];

fn button_variant(role: widgets::ButtonRole) -> ButtonVariant {
    match role {
        widgets::ButtonRole::Primary => ButtonVariant::Primary,
        widgets::ButtonRole::Secondary | widgets::ButtonRole::Ghost => ButtonVariant::Neutral,
        widgets::ButtonRole::Destructive => ButtonVariant::Danger,
    }
}

fn button_variant_group(title: &str, slug: &str, role: widgets::ButtonRole, p: Palette) -> El {
    let mut controls = row().flex_wrap().gap(Space::X8);
    for (label, state) in PREVIEW_STATES {
        let key = format!("kit-button-{slug}-{}", label.to_lowercase());
        let control = button_with_state(label, button_variant(role), state, p).key(key);
        controls = controls.child(control);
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
        let control = icon_button_with_state(
            &icons::ARROW_RIGHT,
            "Continue",
            ButtonVariant::Neutral,
            state,
            p,
        )
        .key(key);
        controls = controls.child(control);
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

fn list_row_sample(variant: ListRowVariant, state: ListRowState, tall: bool, p: Palette) -> El {
    let title = roles::NAME.wrap("Send the revised timeline", p.ink);
    let meta = roles::META.line("Release plan · You · Today", p.faint);
    let mut copy = col().gap(roles::META_GAP).child(title);
    if tall {
        copy = copy.child(roles::META.line("Update the plan with the team's feedback.", p.soft));
    }
    copy = copy.child(meta);
    let tick = icons::draw(&icons::CIRCLE, icons::ROW, p.soft);
    kit_list_row([tick, copy], variant, state, p)
}

fn list_row_gallery(p: Palette) -> El {
    let content = col()
        .w_full()
        .gap(roles::SECTION_GAP)
        .child(section(
            "Regular",
            list_row_sample(ListRowVariant::Regular, ListRowState::Rest, false, p),
            p,
        ))
        .child(section(
            "Tall",
            list_row_sample(ListRowVariant::Tall, ListRowState::Rest, true, p),
            p,
        ))
        .child(section(
            "Selected",
            list_row_sample(ListRowVariant::Regular, ListRowState::Selected, false, p),
            p,
        ));
    page("List row", content, p)
}

fn nav_item_gallery(s: &State, dark: bool, p: Palette) -> El {
    let sidebar_p = theme::sidebar_palette_for(dark, s.light_theme, s.dark_theme, p);
    let mut layer = Vec::new();
    let wide = nav::sidebar(s, sidebar_p, p, true, &mut layer);
    let compact = col()
        .w(nav::WIDE)
        .gap(roles::META_GAP)
        .child(kit_nav_item(
            "Notes",
            Some(icons::draw(&icons::MEETINGS, ICON_SLOT, sidebar_p.soft)),
            None,
            NavItemState::Rest,
            true,
            sidebar_p,
        ))
        .child(kit_nav_item(
            "Tasks",
            Some(icons::draw(&icons::TASKS, ICON_SLOT, sidebar_p.ink)),
            None,
            NavItemState::Selected,
            true,
            sidebar_p,
        ));
    let panes = row()
        .w_full()
        .grow(1.0)
        .min_h(Space::X0)
        .gap(roles::SECTION_GAP)
        .items_start()
        .child(
            col()
                .h_full()
                .gap(roles::META_GAP)
                .child(roles::GROUP.wrap("Rest, hover target and selected", p.soft))
                .child(col().grow(1.0).min_h(Space::X0).child(wide)),
        )
        .child(
            col()
                .gap(roles::META_GAP)
                .child(roles::GROUP.wrap("Muted", p.soft))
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

fn chip_gallery(p: Palette) -> El {
    let regular = row()
        .flex_wrap()
        .gap(Space::X8)
        .child(chip("Release plan", ChipVariant::Regular, p))
        .child(chip("Today", ChipVariant::Regular, p))
        .child(chip("Maya Chen", ChipVariant::Regular, p));
    let quiet = row()
        .flex_wrap()
        .gap(Space::X8)
        .child(chip("All", ChipVariant::Quiet, p))
        .child(chip("Mine", ChipVariant::Quiet, p))
        .child(chip("Shared", ChipVariant::Quiet, p));
    let content = col()
        .w_full()
        .gap(roles::SECTION_GAP)
        .child(section("Regular", regular, p))
        .child(section("Quiet", quiet, p));
    page("Chip", content, p)
}

fn segmented_sample(group: &str, variant: SegmentedVariant, p: Palette) -> El {
    row().child(segmented_track(
        [
            segment(
                group,
                segment_label("Summary", true, variant, p),
                None,
                true,
                variant,
                p,
            )
            .label("Summary"),
            segment(
                group,
                segment_label("Transcript", false, variant, p),
                None,
                false,
                variant,
                p,
            )
            .label("Transcript"),
            segment(
                group,
                segment_label("Steps", false, variant, p),
                None,
                false,
                variant,
                p,
            )
            .label("Steps"),
        ],
        variant,
        p,
    ))
}

fn segmented_gallery(p: Palette) -> El {
    let content = col()
        .w_full()
        .gap(roles::SECTION_GAP)
        .child(section(
            "Regular",
            segmented_sample("regular", SegmentedVariant::Regular, p),
            p,
        ))
        .child(section(
            "Compact",
            segmented_sample("compact", SegmentedVariant::Compact, p),
            p,
        ));
    page("Segmented", content, p)
}

fn tabs_gallery(p: Palette) -> El {
    let content = col().w_full().gap(roles::SECTION_GAP).child(section(
        "Tabs",
        tabs_row([
            tab("tabs", "Summary", None::<String>, true, p),
            tab("tabs", "Transcript", Some("12"), false, p),
            tab("tabs", "Steps", None::<String>, false, p),
        ]),
        p,
    ));
    page("Tabs", content, p)
}

fn menu_gallery(p: Palette) -> El {
    let menu = menu_surface(p)
        .w(MENU_GALLERY_WIDTH)
        .child(
            menu_item(
                "Rename",
                None,
                Some(&icons::ARROW_RIGHT),
                Some("F2"),
                false,
                p,
            )
            .w_full(),
        )
        .child(menu_item("Share", None, None, None, false, p).w_full())
        .child(menu_separator(p))
        .child(
            menu_item(
                "Delete meeting",
                Some("Moves the meeting and its notes to trash."),
                Some(&icons::TRASH),
                None,
                true,
                p,
            )
            .w_full(),
        );
    page("Menu", section("Menu", menu, p), p)
}

fn sheet_gallery(p: Palette) -> El {
    let sheet_sample = sheet(
        [
            roles::NAME.wrap("Share this meeting", p.ink),
            roles::SMALL
                .wrap("Anyone with the link can read the summary.", p.soft)
                .mt(Space::X4),
            row()
                .gap(Space::X8)
                .mt(Space::X12)
                .child(widgets::quiet_button("Cancel", "kit-sheet-cancel", p))
                .child(widgets::quiet_button("Copy link", "kit-sheet-copy", p)),
        ],
        SheetVariant::Sheet,
        p,
    );
    let dialog_sample = sheet(
        [
            roles::NAME.wrap("Delete this meeting?", p.ink),
            roles::SMALL
                .wrap("The summary, transcript and tasks move to trash.", p.soft)
                .mt(Space::X4),
            row()
                .gap(Space::X8)
                .mt(Space::X16)
                .child(widgets::quiet_button("Cancel", "kit-dialog-cancel", p))
                .child(widgets::quiet_button("Delete", "kit-dialog-delete", p)),
        ],
        SheetVariant::Dialog,
        p,
    );
    let content = col()
        .w_full()
        .gap(roles::SECTION_GAP)
        .child(section("Sheet", sheet_sample, p))
        .child(section("Dialog", dialog_sample, p));
    page("Sheet", content, p)
}

fn notice_gallery(p: Palette) -> El {
    let info = notice(
        Some(icons::draw(&icons::INFO, 16.0, p.soft)),
        "Saved on this device",
        Some("Changes sync when the listener reconnects."),
        Some(widgets::notice_action("Undo", p)),
        NoticeVariant::Info,
        p,
    );
    let problem = notice(
        Some(icons::draw(&icons::WARNING, 16.0, p.warn)),
        "Could not reach the listener",
        Some("Your recording is safe on this device."),
        None,
        NoticeVariant::Problem,
        p,
    );
    let banner_sample = widgets::banner(
        "Notes are ready",
        "Generated from the recording with the local model.",
        widgets::BannerKind::Info,
        p,
    );
    let content = col()
        .w_full()
        .gap(roles::SECTION_GAP)
        .child(section("Notice", info.w(NOTICE_GALLERY_WIDTH), p))
        .child(section(
            "Problem notice",
            problem.w(NOTICE_GALLERY_WIDTH),
            p,
        ))
        .child(section("Banner surface", banner_sample, p));
    page("Notice", content, p)
}

fn toast_gallery(p: Palette) -> El {
    let plain = toast(
        "Meeting restored",
        Some(widgets::label("\u{2713}", 13.0, 700.0, p.ok)),
        None,
        p,
    );
    let with_action = toast(
        "Change undone",
        None,
        Some(roles::CONTROL.bold().wrap("Redo", p.bg)),
        p,
    );
    let content = col()
        .w_full()
        .gap(roles::SECTION_GAP)
        .items_start()
        .child(section("Toast", row().child(plain), p))
        .child(section("Toast with action", row().child(with_action), p));
    page("Toast", content, p)
}

fn switch_gallery(p: Palette) -> El {
    let row_for = |label: &str, on: bool, key: &str| {
        row()
            .gap(Space::X12)
            .items_center()
            .child(switch(on, p).key(key.to_string()))
            .child(roles::CONTROL.line(label, p.ink))
    };
    let content = col().w_full().gap(roles::SECTION_GAP).child(section(
        "Switch",
        col()
            .gap(Space::X12)
            .child(row_for("Keep audio on this device", true, "kit-switch-on"))
            .child(row_for(
                "Stop forgotten recordings",
                false,
                "kit-switch-off",
            )),
        p,
    ));
    page("Switch", content, p)
}

fn avatar_gallery(p: Palette) -> El {
    let content = col()
        .w_full()
        .gap(roles::SECTION_GAP)
        .child(section("Avatar", avatar("SL", p), p))
        .child(section(
            "Avatar stack",
            avatar_stack(["SL".into(), "MC".into(), "JK".into()], p),
            p,
        ));
    page("Avatar", content, p)
}

fn search_field_gallery(p: Palette) -> El {
    let content = col().w_full().gap(roles::SECTION_GAP).child(section(
        "Search field",
        search_field(
            "Search meetings",
            Some(icons::draw(&icons::SEARCH, 14.0, p.faint)),
            p,
        ),
        p,
    ));
    page("Search field", content, p)
}

fn ask_pill_sample(focused: bool, p: Palette) -> El {
    ask_pill(
        [
            roles::CONTROL.line("Ask anything", p.faint).grow(1.0),
            icon_button_with_state(
                &icons::ARROW_RIGHT,
                "Send",
                ButtonVariant::Neutral,
                ControlState::Rest,
                p,
            ),
        ],
        focused,
        p,
    )
    .w(ASK_PILL_GALLERY_WIDTH)
}

fn ask_pill_gallery(p: Palette) -> El {
    let content = col()
        .w_full()
        .gap(roles::SECTION_GAP)
        .child(section("Ask pill", ask_pill_sample(false, p), p))
        .child(section("Ask pill focused", ask_pill_sample(true, p), p));
    page("Ask pill", content, p)
}

fn live_pill_gallery(p: Palette) -> El {
    let dot = el()
        .size(Space::X8, Space::X8)
        .radius(Space::X8 / 2.0)
        .fill(p.danger);
    let sample = live_pill(
        [
            dot,
            roles::CONTROL.bold().line("12:47", p.ink),
            roles::CONTROL.line("Recording", p.soft),
        ],
        p,
    )
    .px(Space::X10)
    .gap(Space::X6);
    let content =
        col()
            .w_full()
            .gap(roles::SECTION_GAP)
            .child(section("Live pill", row().child(sample), p));
    page("Live pill", content, p)
}
