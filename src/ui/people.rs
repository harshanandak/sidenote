//! People is a projection of the meeting roster, with device-local side corrections.
use super::kit::button::{ButtonVariant, button as kit_button};
use super::kit::motion;
use super::kit::segmented::{SegmentedVariant, segment, segment_label, segmented_track};
use super::kit::tabs::{tab, tabs_row};
use super::kit::tokens::{Elevation, Motion, Radius, Size, Space};
use super::widgets::{
    COLUMN, SIDE_GUTTER, pressable, spaced_caps,
    state::{empty_state, error_state, loading_state},
    wide_page_shell_with_outset,
};
use super::{
    State, cards, icons, nav, roles, tasks, teams,
    theme::{PAGE_TITLE, Palette, display},
};
use crate::ui::kit::line_input::LineInput;
use crate::ui::widgets::{
    ButtonDisabled, keycap, menu_row, menu_separator, menu_surface, menu_trigger, plain_enter,
};
use rune::{Align, El, Side as Edge, TextEdit, TextStyle, col, row};
use rune_kit::{Kit, TextInput};
use sidenote::core::{
    self,
    people::{Person, Side},
};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[cfg(test)]
mod fixture;

#[cfg(test)]
pub(super) fn tap_menu_item(rt: &mut rune::Runtime<State>, key: &str) {
    fixture::tap(rt, "people-grouping");
    fixture::tap(rt, key);
}

mod pane;

#[cfg(all(test, feature = "tear-model"))]
#[path = "people/tear_model_tests.rs"]
mod tear_model_tests;
#[cfg(test)]
mod vanish_tests;

use pane::short_day;
pub(super) use pane::{
    close_detail, close_vanished_detail, focus_search_after, hold_detail, reveal_search,
    view as pane,
};

const UNASSIGNED_KEY: &str = "unassigned";
const UNASSIGNED_LABEL: &str = "Unassigned (no team)";
const TABLE_ROW_PADDING: f32 = 12.0;
const TABLE_ROW_GAP: f32 = 8.0;
const PERSON_MIN: f32 = 138.0;
const COMPANY_CELL: f32 = 88.0;
const LAST_CELL: f32 = 80.0;
const MEETINGS_CELL: f32 = 46.0;
const TASKS_CELL: f32 = 46.0;
const LAST_SEEN_CELL: f32 = 56.0;
const OPEN_CELL: f32 = 30.0;
// The saved Our team and External tabs are 0 and 1. The retired import tab was 2.
const EVERYONE: usize = 3;
pub(super) const TO_CONFIRM: usize = 4;
const TAB_ORDER: [usize; 4] = [EVERYONE, 0, 1, TO_CONFIRM];
const CONFLICTING_SIDES_REASON: &str = "Saved answers disagree on our team or external";
const MIXED_DOMAINS_REASON: &str = "Email addresses include both team and other company domains";

pub(super) fn neighbour_tab(tab: usize, back: bool) -> usize {
    let at = TAB_ORDER.iter().position(|&t| t == tab).unwrap_or(0);
    let step = if back { TAB_ORDER.len() - 1 } else { 1 };
    TAB_ORDER[(at + step) % TAB_ORDER.len()]
}

fn on_tab(person: &Person, tab: usize, ask_when_unsure: bool) -> bool {
    match tab {
        EVERYONE => true,
        TO_CONFIRM => ask_when_unsure && person.suggested,
        0 => person.side == Some(Side::OurTeam),
        1 => person.side == Some(Side::External),
        _ => false,
    }
}

fn team_group_key(id: &str, name: &str) -> String {
    if id.is_empty() {
        format!("name-{}", core::people::key(name))
    } else {
        format!("id-{id}")
    }
}

pub struct TeamEditor {
    pub original: Option<core::Team>,
    pub advanced: bool,
    pub remove_confirm: bool,
    pub member_search: TextEdit,
}
#[derive(Clone, Copy)]
pub struct TeamExpansion {
    limit: Option<usize>,
    folded: bool,
}
pub struct PeopleUi {
    roster_cache: std::cell::RefCell<Option<Box<CachedRoster>>>,
    history_pages: std::cell::RefCell<pane::HistoryPages>,
    pub affiliations: core::people::Affiliations,
    pub tab: usize,
    pub search: TextEdit,
    pub prefs: core::UiPrefs,
    pub team_editor: Option<TeamEditor>,
    pub notice: Option<String>,
    unsaved_side: Option<String>,
    pub(super) detail: Option<String>,
    /// The open person as last known, while a refresh could not be trusted to list them.
    held: Option<Person>,
    pub(super) team_editor_hidden: bool,
    pub(super) team_editor_origin: Option<teams::EditorOrigin>,
    covering: Cell<bool>,
    opener_visible: Cell<bool>,
    pub(super) teams_open: bool,
    pub(super) grouping: Grouping,
    visible_per_team: BTreeMap<String, usize>,
    folded_teams: BTreeSet<String>,
}
fn freeze(
    root: &Path,
    meetings: &[core::Meeting],
    prefs: &mut core::UiPrefs,
    config: &core::Config,
) -> Option<String> {
    let failed = config.features.people
        && core::people::initialize(prefs, meetings)
        && prefs.save(root).is_err();
    failed.then(|| {
        prefs.people_existing_meetings = None;
        "Could not remember the existing meetings. People will stay hidden until this can be saved."
            .into()
    })
}

impl PeopleUi {
    /// Records the meetings that existed before People, once the real catalog is known.
    pub fn freeze_existing(
        &mut self,
        root: &Path,
        meetings: &[core::Meeting],
        config: &core::Config,
    ) {
        if !config.features.people
            || (self.prefs.people_existing_meetings.is_some()
                && self.prefs.people_since_ms.is_some())
        {
            return;
        }
        let mut prefs = core::UiPrefs::load(root);
        self.notice = freeze(root, meetings, &mut prefs, config).or(self.notice.take());
        self.prefs.people_existing_meetings = prefs.people_existing_meetings;
        self.prefs.people_since_ms = prefs.people_since_ms;
    }

    /// `meetings` is `None` while a launch preview stands in for the catalog.
    pub fn load(
        root: &Path,
        meetings: Option<&[core::Meeting]>,
        prefs: &mut core::UiPrefs,
        config: &core::Config,
    ) -> Self {
        let notice = meetings.and_then(|meetings| freeze(root, meetings, prefs, config));
        Self {
            roster_cache: Default::default(),
            history_pages: Default::default(),
            affiliations: core::people::Affiliations::identity(config),
            tab: prefs
                .settings_tabs
                .get("People")
                .copied()
                .filter(|&tab| matches!(tab, 0 | 1 | EVERYONE | TO_CONFIRM))
                .unwrap_or(EVERYONE),
            search: TextEdit::default(),
            prefs: prefs.clone(),
            team_editor: None,
            notice,
            unsaved_side: None,
            detail: None,
            held: None,
            team_editor_hidden: false,
            team_editor_origin: None,
            covering: Cell::new(false),
            opener_visible: Cell::new(false),
            teams_open: false,
            grouping: Grouping::Team,
            visible_per_team: BTreeMap::new(),
            folded_teams: BTreeSet::new(),
        }
    }

    fn notice_in_card(&self) -> bool {
        self.unsaved_side.is_some()
            && self.unsaved_side == self.detail
            && !self.team_editor_visible()
    }

    pub(super) fn team_editor_visible(&self) -> bool {
        self.tab != 2 && self.team_editor.is_some() && !self.team_editor_hidden
    }

    /// What a team shows now, so a rename (which can change its key) can carry it over.
    pub(super) fn team_expansion(&self, team: &core::Team) -> Option<TeamExpansion> {
        let key = team_group_key(&team.id, &team.name);
        let expansion = TeamExpansion {
            limit: self.visible_per_team.get(&key).copied(),
            folded: self.folded_teams.contains(&key),
        };
        (expansion.limit.is_some() || expansion.folded).then_some(expansion)
    }

    pub(super) fn reconcile_team_expansion(
        &mut self,
        teams: &core::Teams,
        renamed: Option<(String, TeamExpansion)>,
    ) {
        if let Some((new_name, expansion)) = renamed
            && let Some(team) = teams.teams.iter().find(|team| team.name == new_name)
        {
            let key = team_group_key(&team.id, &team.name);
            if let Some(limit) = expansion.limit {
                self.visible_per_team.insert(key.clone(), limit);
            }
            if expansion.folded {
                self.folded_teams.insert(key);
            }
        }
        let mut live = BTreeSet::from([UNASSIGNED_KEY.to_owned(), String::new()]);
        live.extend(teams.teams.iter().map(|t| team_group_key(&t.id, &t.name)));
        let keep = |key: &String| {
            !(key.starts_with("id-") || key.starts_with("name-")) || live.contains(key)
        };
        self.visible_per_team.retain(|key, _| keep(key));
        self.folded_teams.retain(keep);
    }
}

impl State {
    pub fn open_people(&mut self) {
        if !self.config.features.people {
            return;
        }
        self.go_home();
        self.people.detail = None;
        if self.people.team_editor.is_none() {
            self.people.team_editor_origin = None;
        }
        self.view = tasks::View::People;
        self.nav_done();
    }

    pub fn open_people_tab(&mut self, tab: usize) {
        if !self.config.features.people {
            return;
        }
        if self.view != tasks::View::People {
            self.open_people();
        }
        self.people.detail = None;
        self.people.tab = if matches!(tab, EVERYONE | TO_CONFIRM) {
            tab
        } else {
            tab.min(1)
        };
        if rune::tooling::headless_run().is_none() || super::isolated() {
            let mut prefs = core::UiPrefs::load(&self.store.root);
            prefs.settings_tabs.insert("People".into(), self.people.tab);
            let _ = prefs.save(&self.store.root);
        }
        super::scene_scroll(self, "people-title");
    }

    fn set_person_side(&mut self, person: &str, side: Option<Side>) -> bool {
        if !self.config.features.people {
            return false;
        }
        let mut prefs = self.people.prefs.clone();
        match prefs.save_person_side(
            &self.store.root,
            person,
            &self.tasks.teams,
            &self.people.affiliations,
            side,
        ) {
            Ok(()) => {
                self.people.prefs.people_sides = prefs.people_sides;
                self.people.prefs.relay_people_base = prefs.relay_people_base;
                self.people.notice = None;
                self.people.unsaved_side = None;
                true
            }
            Err(_) => {
                self.people.notice =
                    Some("Could not save this person's side. Your previous choice is kept.".into());
                self.people.unsaved_side = Some(core::people::key(person));
                false
            }
        }
    }
}
pub(super) fn side_control(person: &Person, p: Palette) -> El {
    let id = core::people::key(&person.name);
    let group = format!("person-side-{id}");
    let options = [
        ("Our team", Some(Side::OurTeam)),
        ("External", Some(Side::External)),
    ];
    let segments = options.iter().enumerate().map(|(index, (label, side))| {
        let name = person.name.clone();
        let side = *side;
        let selected = person.side == side;
        let pick = move |s: &mut State, _: &mut rune::Tx| {
            s.set_person_side(&name, side);
        };
        segment(
            &group,
            segment_label(*label, selected, SegmentedVariant::Compact, p),
            None,
            selected,
            SegmentedVariant::Compact,
            p,
        )
        .key(format!("{group}-{index}"))
        .label(format!("{label} for {}", person.name))
        .checked(selected)
        .position_in_set(index + 1, options.len())
        .focus_selected(selected)
        .focus_ring(Space::X2, Space::X1, p.accent)
        .hover(p.button_hover)
        .on_press(pick.clone())
        .on_key(plain_enter(pick))
    });
    segmented_track(segments, SegmentedVariant::Compact, p)
        .key(group)
        .label(format!("Side for {}", person.name))
}
pub(super) fn avatar_sized(name: &str, size: f32, p: Palette) -> El {
    let initials = name
        .split_whitespace()
        .take(2)
        .filter_map(|n| n.chars().next())
        .flat_map(char::to_uppercase)
        .collect::<String>();
    let glyph = if size <= 26.0 {
        rune::text(initials)
            .font(TextStyle::new(10.0, 600.0).lh(10.0))
            .color(p.ink)
    } else if size > 38.0 {
        roles::TITLE.bold().line(initials, p.ink)
    } else {
        roles::NAME.line(initials, p.soft)
    };
    col()
        .size(size, size)
        .center()
        .radius(Radius::PILL)
        .fill(p.chip)
        .child(glyph)
}
fn set_side_from_menu(s: &mut State, tx: &mut rune::Tx, name: &str, side: Option<Side>) {
    s.more_menu = None;
    if s.set_person_side(name, side) && s.people.tab == 1 && side != Some(Side::External) {
        tx.focus("settings-tab-1", tx.by_keys() || tx.focus_visible());
    }
}

fn person_menu(
    s: &State,
    person: &Person,
    k: &Kit,
    p: Palette,
    layer: &mut Vec<El>,
    reveal_on_hover: bool,
) -> El {
    let id = core::people::key(&person.name);
    let key = format!("person-menu-{id}");
    let toggle = key.clone();
    let open = s.more_menu.as_deref() == Some(key.as_str());
    let trigger_key = format!("person-more-{id}");
    let trigger = pressable(icons::draw(&icons::MORE, icons::ROW, p.soft).padding(8.0))
        .key(&trigger_key)
        .label(format!("More actions for {}", person.name))
        .disabled(s.edit_busy)
        .radius(6.0)
        .hover(p.chip);
    let trigger = menu_trigger(trigger, open, p, move |s| {
        s.more_menu = if s.more_menu.as_deref() == Some(&toggle) {
            None
        } else {
            Some(toggle.clone())
        };
    });
    let trigger = if reveal_on_hover && !open {
        trigger.group_opacity(0.0, 1.0)
    } else {
        trigger
    };
    if !open {
        return trigger;
    }
    let email = super::companies::person_email(s, &person.name);
    let name = person.name.clone();
    let edit_name = name.clone();
    let item = |name| menu_row(name, p, None, None, None);
    let mut menu = col()
        .child(
            item(if email.is_some() {
                "Edit email"
            } else {
                "Add email"
            })
            .button_disabled(s.company_edit_blocked())
            .on_press(move |s: &mut State| {
                s.more_menu = None;
                s.edit_person_company(&name);
            }),
        )
        .child(
            item("Edit person")
                .key(format!("person-edit-{id}"))
                .button_disabled(s.company_edit_blocked())
                .on_press(move |s: &mut State| {
                    s.more_menu = None;
                    s.edit_person_company(&edit_name);
                }),
        );
    if s.page() == nav::Page::People {
        for (label, side) in [
            ("Set as Our team", Side::OurTeam),
            ("Set as External", Side::External),
        ] {
            let name = person.name.clone();
            menu = menu.child(item(label).button_disabled(s.edit_busy).on_press(
                move |s: &mut State, tx: &mut rune::Tx| {
                    set_side_from_menu(s, tx, &name, Some(side))
                },
            ));
        }
    }
    if (s.people.tab == 1 || (s.people.tab == EVERYONE && person.side != Some(Side::OurTeam)))
        && !s.companies.open
        && !(person.manual_side && person.side == Some(Side::External))
        && let Some(id) = linked_id(s, person)
    {
        menu = menu.child(item("Open company").on_press(move |s: &mut State| {
            s.more_menu = None;
            s.open_company(Some(id.clone()));
        }));
    }
    if let Some(email) = email {
        menu = menu.child(
            item("Copy email").on_press(move |s: &mut State, tx: &mut rune::Tx| {
                s.more_menu = None;
                tx.copy(email.clone());
            }),
        );
    }
    if person.manual_side {
        let name = person.name.clone();
        let danger = Palette { ink: p.danger, ..p };
        menu = menu.child(menu_separator(p)).child(
            menu_row("Reset to automatic", danger, None, None, None)
                .key(format!("person-reset-side-{id}"))
                .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                    set_side_from_menu(s, tx, &name, None)
                }),
        );
    }
    menu_surface(
        k,
        p,
        layer,
        menu,
        (&key, &trigger_key, Edge::Bottom, Align::End, 240.0),
        |s| s.more_menu = None,
    );
    trigger
}

/// Lets a row's highlight reach past the text edge, so its avatar lines up with the title.
fn outset(key: String, line: El) -> El {
    col().key(key).mx(-Space::X10).child(line)
}

fn roster_line(line: El, person: El, last: El, meetings: El, tasks: El, menu: El) -> El {
    line.px(Space::X10)
        .py(0.0)
        .items_center()
        .hover_group()
        .child(person.grow(1.0).min_w(0.0))
        .child(last.w(LAST_CELL))
        .child(row().w(MEETINGS_CELL).justify_end().child(meetings))
        .child(row().w(TASKS_CELL).justify_end().child(tasks))
        .child(menu.w(Size::ICON_BUTTON))
}

pub fn heading(compact: bool, affiliation: Option<bool>, p: Palette) -> El {
    if compact {
        return col();
    }
    cards::row_shell()
        .px(TABLE_ROW_PADDING)
        .gap(TABLE_ROW_GAP)
        .pt(10.0)
        .pb(0.0)
        .mb(8.0)
        .child(
            roles::META
                .line("Person", p.faint)
                .grow(1.0)
                .min_w(PERSON_MIN),
        )
        .children(affiliation.map(|external| {
            roles::META
                .line(if external { "Company" } else { "Team" }, p.faint)
                .w(COMPANY_CELL)
        }))
        .child(roles::META.line("Meetings", p.faint).w(52.0))
        .child(roles::META.line("Last seen", p.faint).w(LAST_SEEN_CELL))
        .child(roles::META.line("Open", p.faint).w(OPEN_CELL))
        .child(roles::META.line("Relationship", p.faint).w(168.0))
        .child(col().w(32.0))
}

pub fn person_row(
    s: &State,
    person: &Person,
    k: &Kit,
    compact: bool,
    p: Palette,
    layer: &mut Vec<El>,
) -> El {
    let id = core::people::key(&person.name);
    let on_people_page = s.page() == nav::Page::People;
    if on_people_page && s.people.detail.as_deref() == Some(&id) {
        s.people.opener_visible.set(true);
    }
    let open_person = {
        let id = id.clone();
        move |s: &mut State, tx: &mut rune::Tx| {
            s.more_menu = None;
            s.people.detail = Some(id.clone());
            tx.focus("people-panel-close", tx.by_keys() || tx.focus_visible());
        }
    };
    let email = super::companies::person_email(s, &person.name);
    let mut name_text = if on_people_page {
        roles::TITLE.line(person.name.clone(), p.ink)
    } else {
        roles::TITLE.wrap(person.name.clone(), p.ink).max_lines(2)
    };
    name_text = name_text.help(&person.name);
    let name = if on_people_page {
        pressable(name_text)
            .key(format!("person-open-{id}"))
            .label(format!("Open {}", person.name))
            .button_disabled(s.people.team_editor_visible())
            .on_press(open_person.clone())
            .on_key(plain_enter(open_person.clone()))
    } else {
        name_text
    };
    let mut name_line = row().items_center().child(name);
    if on_people_page && person.is_self {
        name_line = name_line
            .gap(Space::X6)
            .child(roles::META.line("You", p.soft));
    }
    let mut name = col().grow(1.0).min_w(0.0).gap(3.0).child(name_line);
    if !on_people_page {
        if person.is_self {
            name = name.child(roles::META.line("You", p.soft));
        }
        if let Some(company_name) = company_name(s, person) {
            name = name.child(roles::META.line(company_name, p.soft));
        }
        if !person.aliases.is_empty() {
            name =
                name.child(roles::META.line(format!("also {}", person.aliases.join(", ")), p.soft));
        }
        if let Some(email) = email {
            name = name.child(
                roles::META
                    .line(email, p.soft)
                    .key(format!("person-email-value-{id}")),
            );
        }
    }
    if !on_people_page {
        let evidence = person
            .suggestion
            .as_ref()
            .filter(|_| s.config.ask_when_unsure);
        match evidence {
            Some(core::people::SuggestionEvidence::RosterName(_)) => {
                let person_name = person.name.clone();
                name = name.child(
                    row()
                        .flex_wrap()
                        .gap(8.0)
                        .items_center()
                        .child(
                            roles::META
                                .wrap("Suggested: Our team", p.soft)
                                .shrink()
                                .key(format!("person-suggestion-{id}")),
                        )
                        .child(
                            super::widgets::button(
                                "Confirm",
                                &format!("person-confirm-{id}"),
                                super::widgets::ButtonRole::Ghost,
                                p,
                            )
                            .h(28.0)
                            .button_disabled(s.edit_busy)
                            .on_press(move |s: &mut State| {
                                s.set_person_side(&person_name, Some(Side::OurTeam));
                            }),
                        ),
                );
            }
            Some(core::people::SuggestionEvidence::ConflictingSides) => {
                name = name.child(roles::META.wrap(CONFLICTING_SIDES_REASON, p.soft));
            }
            Some(core::people::SuggestionEvidence::MixedDomains) => {
                name = name.child(roles::META.wrap(MIXED_DOMAINS_REASON, p.soft));
            }
            None if person.side.is_none() => {
                name = name.child(roles::META.line("Relationship not set", p.faint));
            }
            None => {}
        }
    }
    let (avatar_name, size) = if on_people_page {
        let first = person.name.split_whitespace().next();
        (first.unwrap_or_default(), 24.0)
    } else {
        (person.name.as_str(), 34.0)
    };
    let identity = row()
        .min_w(if compact { 190.0 } else { PERSON_MIN })
        .grow(1.0)
        .gap(Space::X12)
        .items_center()
        .child(avatar_sized(avatar_name, size, p))
        .child(name);
    let date = person
        .last_seen
        .map(|d| {
            if on_people_page {
                short_day(d, chrono::Local::now().date_naive())
            } else {
                d.format("%-d %b").to_string()
            }
        })
        .unwrap_or_else(|| "Unknown".into());
    let menu = person_menu(s, person, k, p, layer, on_people_page && !compact);
    let mut line = cards::row_shell().key(format!("person-{id}"));
    if on_people_page && !s.people.team_editor_visible() {
        line = line.on_press(open_person).focusable(false);
    }
    if on_people_page && !compact {
        let count = person.open;
        let tasks = if count == 0 {
            "·".into()
        } else {
            count.to_string()
        };
        line = roster_line(
            line.min_h(crate::ui::kit::tokens::row_height(Size::ROW)),
            identity,
            roles::TIME
                .line(date, p.soft)
                .key(format!("person-last-{id}")),
            roles::COUNT.line(person.meetings.to_string(), p.faint),
            roles::COUNT.line(tasks, p.faint),
            menu,
        );
    } else if compact {
        line = line
            .flex_wrap()
            .child(identity)
            .child(menu)
            .children((!on_people_page).then(|| side_control(person, p)));
        let meeting_noun = if person.meetings == 1 {
            "meeting"
        } else {
            "meetings"
        };
        let mut meta_line = format!("{} {} \u{b7} {}", person.meetings, meeting_noun, date);
        if person.open > 0 {
            meta_line.push_str(&format!(" \u{b7} {} open", person.open));
        }
        line = line.child(
            roles::META
                .wrap(meta_line, p.soft)
                .w_full()
                .pl(size + Space::X12),
        );
    } else {
        let open = person.open.to_string();
        line = line
            .px(TABLE_ROW_PADDING)
            .gap(TABLE_ROW_GAP)
            .child(identity)
            .child(
                roles::META
                    .line(person.meetings.to_string(), p.soft)
                    .w(52.0),
            )
            .child(roles::META.line(date, p.soft).w(LAST_SEEN_CELL))
            .child(roles::META.line(open, p.soft).w(OPEN_CELL))
            .child(side_control(person, p))
            .child(menu.w(Size::ICON_BUTTON));
    }
    if on_people_page {
        if s.people.detail.as_deref() == Some(&id) {
            line = line
                .fill(p.sel)
                .radius(crate::ui::kit::tokens::corner(Radius::ROW));
        } else {
            line = line
                .hover(p.chip)
                .radius(crate::ui::kit::tokens::corner(Radius::ROW));
        }
    }
    let mut out = col().w_full().child(line);
    if s.companies.person.as_deref() == Some(&person.name)
        && (!on_people_page || s.people.detail.as_deref() != Some(&id))
    {
        out = out.child(super::companies::person_editor(s, k, p, None));
    }
    out
}

fn linked_id(s: &State, person: &Person) -> Option<String> {
    match super::companies::company_link(s, &person.name) {
        core::people::ResolvedName::Value(id) => id,
        core::people::ResolvedName::Unset | core::people::ResolvedName::Conflict => None,
    }
}

fn person_company_parts<'a>(s: &'a State, person: &'a Person) -> Option<(&'a str, String)> {
    if let Some(id) = linked_id(s, person)
        && let Some(org) = s.orgs.orgs.get(&id)
    {
        return Some((
            &org.data.name,
            s.orgs
                .effective_aliases(&id)
                .into_iter()
                .collect::<Vec<_>>()
                .join(" "),
        ));
    }
    legacy_company(s, person).map(|c| company_parts(s, c))
}

fn legacy_company<'a>(s: &'a State, person: &'a Person) -> Option<&'a core::companies::Company> {
    let fallback = || {
        person
            .company
            .as_deref()
            .and_then(|name| s.companies.data.find(name))
    };
    match super::companies::company_link_raw(s, &person.name) {
        core::people::ResolvedName::Conflict | core::people::ResolvedName::Value(None) => None,
        core::people::ResolvedName::Value(Some(id)) => {
            s.companies.data.catalog.records.get(&id).or_else(fallback)
        }
        core::people::ResolvedName::Unset => fallback(),
    }
}

fn company_parts<'a>(s: &'a State, company: &'a core::companies::Company) -> (&'a str, String) {
    let canon = s.orgs.resolve_org_id(&company.id).0;
    if let Some(org) = s.orgs.orgs.get(&canon) {
        let aliases = s
            .orgs
            .effective_aliases(&canon)
            .into_iter()
            .collect::<Vec<_>>()
            .join(" ");
        (org.data.name.as_str(), aliases)
    } else {
        (company.name.as_str(), company.aliases.join(" "))
    }
}

fn company_name<'a>(s: &'a State, person: &'a Person) -> Option<&'a str> {
    let unknown = !matches!(
        super::companies::company_link(s, &person.name),
        core::people::ResolvedName::Unset
    );
    let name = person_company_parts(s, person)
        .map(|parts| parts.0)
        .or_else(|| (!unknown).then_some(person.company.as_deref()).flatten());
    name.filter(|_| !(person.manual_side && person.side == Some(Side::External)))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Grouping {
    Team,
    Organization,
    LastSeen,
    Tasks,
    Meetings,
    None,
}

impl Grouping {
    const OPTIONS: [(Self, &'static str); 6] = [
        (Self::Team, "Team"),
        (Self::Organization, "Organization"),
        (Self::LastSeen, "Last seen"),
        (Self::Tasks, "Tasks"),
        (Self::Meetings, "Meetings"),
        (Self::None, "None"),
    ];
    fn label(self) -> &'static str {
        Self::OPTIONS[self as usize].1
    }

    fn bucket<'a>(
        self,
        s: &'a State,
        person: &'a Person,
        today: chrono::NaiveDate,
    ) -> (u8, &'a str, String) {
        use chrono::Datelike;
        match self {
            Self::Team => match &person.team {
                Some(team) => (0, &team.name, team_group_key(&team.id, &team.name)),
                None if s.people.tab == 1 => (1, "External", UNASSIGNED_KEY.into()),
                None => (1, UNASSIGNED_LABEL, UNASSIGNED_KEY.into()),
            },
            Self::Organization => {
                match company_name(s, person).filter(|name| !name.trim().is_empty()) {
                    Some(name) => (0, name, format!("org-name-{name}")),
                    None => (1, "Unassigned", "org-missing".into()),
                }
            }
            Self::LastSeen => match person.last_seen {
                Some(d) if d >= today.week(chrono::Weekday::Mon).first_day() => {
                    (0, "This week", "seen-week".into())
                }
                Some(d) if (d.year(), d.month()) == (today.year(), today.month()) => {
                    (1, "This month", "seen-month".into())
                }
                Some(_) => (2, "Earlier", "seen-earlier".into()),
                None => (3, "Never", "seen-never".into()),
            },
            Self::Tasks if person.open > 0 => (0, "Open tasks", "tasks-open".into()),
            Self::Tasks => (1, "No open tasks", "tasks-none".into()),
            Self::Meetings => match person.meetings {
                10.. => (0, "10+", "meetings-10".into()),
                3..=9 => (1, "3-9", "meetings-3".into()),
                1..=2 => (2, "1-2", "meetings-1".into()),
                0 => (3, "None", "meetings-none".into()),
            },
            Self::None => (0, "", String::new()),
        }
    }
}

type Buckets<'a> = BTreeMap<(u8, String, &'a str, String), Vec<&'a Person>>;

fn buckets<'a>(
    s: &'a State,
    grouping: Grouping,
    filtered: impl IntoIterator<Item = &'a Person>,
    today: chrono::NaiveDate,
) -> Buckets<'a> {
    let mut groups = Buckets::new();
    for person in filtered {
        let (rank, label, key) = grouping.bucket(s, person, today);
        groups
            .entry((rank, label.to_lowercase(), label, key))
            .or_default()
            .push(person);
    }
    groups
}

fn confirm_tab(label: &str, count: usize, selected: bool, p: Palette) -> El {
    let ink = if selected { p.ink } else { p.soft };
    let mut out = row()
        .h(Size::CONTROL)
        .px(Space::X11)
        .gap(Space::X6)
        .items_center()
        .radius(Radius::TAB)
        .role("tab")
        .focusable(true)
        .cursor(rune::Cursor::Pointer);
    if count > 0 {
        out = out.child(
            col()
                .key("people-confirm-dot")
                .size(6.0, 6.0)
                .radius(Radius::PILL)
                .fill(p.warn)
                .a11y_hidden(),
        );
    }
    out = out.child(
        rune::text(label)
            .font(roles::control_style(
                TextStyle::new(12.5, 500.0).lh(Size::CONTROL),
            ))
            .color(ink),
    );
    out = if selected {
        motion::selected(out, "people", Radius::TAB, p.sel)
    } else {
        out.hover(p.chip)
    };
    out.child(
        rune::text(count.to_string())
            .font(roles::control_style(TextStyle::new(11.5, 400.0).lh(16.0)))
            .color(p.faint),
    )
    .label(label)
}

fn tabs(s: &State, p: Palette, people: &[Person]) -> El {
    tabs_row(TAB_ORDER.map(|tab_value| {
        let label = match tab_value {
            EVERYONE => "Everyone",
            TO_CONFIRM => "To confirm",
            0 => "Our team",
            _ => "External",
        };
        let count = people
            .iter()
            .filter(|person| on_tab(person, tab_value, s.config.ask_when_unsure))
            .count();
        let selected = s.people.tab == tab_value;
        let noun = if count == 1 { "person" } else { "people" };
        let base = if tab_value == TO_CONFIRM {
            confirm_tab(label, count, selected, p)
        } else {
            tab("people", label, Some(count.to_string()), selected, p)
        };
        base.key(format!("settings-tab-{tab_value}"))
            .description(format!("{count} {noun}"))
            .focus_selected(selected)
            .focus_ring(2.0, 1.0, p.accent)
            .on_press(move |s: &mut State| s.open_people_tab(tab_value))
            .on_key(plain_enter(move |s, _| s.open_people_tab(tab_value)))
    }))
    .flex_wrap()
    .key("settings-tabs")
    .role("tablist")
    .label("People sections")
    .focus_group()
}

fn manage_actions(s: &State, p: Palette) -> El {
    let teams_open = s.people.teams_open || s.people.team_editor.is_some();
    let toggle = move |s: &mut State, tx: &mut rune::Tx| {
        if s.edit_busy {
            return;
        }
        s.more_menu = None;
        if teams_open {
            teams::cancel(s);
        }
        s.people.teams_open = !teams_open;
        tx.focus("people-grouping", tx.by_keys());
    };
    let companies = |s: &mut State, _: &mut rune::Tx| {
        s.more_menu = None;
        s.open_company(None);
    };
    col()
        .child(
            menu_row("Teams", p, None, None, None)
                .key("people-teams")
                .expanded(teams_open)
                .button_disabled(s.edit_busy)
                .on_press(toggle)
                .on_key(plain_enter(toggle)),
        )
        .child(
            menu_row("All companies", p, None, None, None)
                .key("people-companies")
                .on_press(companies)
                .on_key(plain_enter(companies)),
        )
        .child(menu_separator(p))
}

const CONFIRM_NAME: roles::Role = roles::Role {
    lh: 19.0,
    ..roles::COMPACT_READ.medium()
};
const CONFIRM_ROW_H: f32 = 42.0;
pub(super) static CONFIRM_ICON: rune::Icon = rune::Icon {
    name: "people-confirm",
    view: 24.0,
    body: r#"<g fill="none" stroke="currentColor" stroke-linecap="round" stroke-width="1.8"><circle cx="9" cy="7" r="4"/><path d="M2 20c.6-3.5 3.3-6 7-6 1.6 0 3 .5 4.1 1.3M15 19l2 2 5-5"/></g>"#,
};

pub(super) fn confirm_reason(evidence: &core::people::SuggestionEvidence) -> String {
    match evidence {
        core::people::SuggestionEvidence::RosterName(roster_name) => {
            format!("Team roster lists {roster_name} by first name only")
        }
        core::people::SuggestionEvidence::ConflictingSides => CONFLICTING_SIDES_REASON.to_owned(),
        core::people::SuggestionEvidence::MixedDomains => MIXED_DOMAINS_REASON.to_owned(),
    }
}

pub(super) fn answer_person(s: &mut State, tx: &mut rune::Tx, name: &str, side: Side, next: &str) {
    if s.set_person_side(name, Some(side)) {
        tx.focus(next.to_owned(), tx.by_keys() || tx.focus_visible());
        if next.starts_with("confirm-our-") {
            tx.scroll_into_view_in("people-scroll", next.to_owned());
        }
    }
}

pub(super) fn confirm_side_key(event: &rune::KeyEvent) -> Option<Side> {
    if event.mods.cmd || event.mods.alt || event.mods.ctrl || event.mods.logo {
        return None;
    }
    let rune::Key::Text(key) = &event.key else {
        return None;
    };
    if key.eq_ignore_ascii_case("o") {
        Some(Side::OurTeam)
    } else if key.eq_ignore_ascii_case("x") {
        Some(Side::External)
    } else {
        None
    }
}

pub(super) fn confirm_button(
    s: &State,
    person: &Person,
    prefix: &str,
    side: Side,
    next_focus: &str,
    p: Palette,
) -> El {
    let id = core::people::key(&person.name);
    let (label, cap) = match side {
        Side::OurTeam => ("Our team", "O"),
        Side::External => ("External", "X"),
    };
    let name = person.name.clone();
    let next = next_focus.to_owned();
    let answer = move |s: &mut State, tx: &mut rune::Tx| {
        answer_person(s, tx, &name, side, &next);
    };
    let fill = match side {
        Side::OurTeam => p.chip,
        Side::External => rune::Color::TRANSPARENT,
    };
    let mut out = row()
        .h(Size::CHIP)
        .px(Space::X10)
        .gap(Space::X6)
        .center()
        .radius(Radius::BUTTON)
        .child(icons::styled(label, roles::META.medium().style(), p.ink).max_lines(1))
        .child(keycap(cap, p))
        .role("button")
        .label(format!("Mark {} as {label} ({cap})", person.name))
        .focusable(true)
        .cursor(rune::Cursor::Pointer)
        .fill(fill)
        .hover(p.button_hover)
        .press(p.button_pressed)
        .press_scale(Motion::PRESS)
        .focus_ring(2.0, 2.0, p.accent);
    if side == Side::External {
        out = out.border(Elevation::RING_SPREAD, p.line);
    }
    out.key(format!(
        "{prefix}-{}-{id}",
        match side {
            Side::OurTeam => "our",
            Side::External => "external",
        }
    ))
    .button_disabled(s.edit_busy)
    .on_press(answer.clone())
    .on_key(plain_enter(answer))
}

fn confirm_row(s: &State, person: &Person, reason: &str, next_focus: &str, p: Palette) -> El {
    let id = core::people::key(&person.name);
    let name = person.name.clone();
    let next = next_focus.to_owned();
    row()
        .key(format!("confirm-person-{id}"))
        .w_full()
        .min_h(crate::ui::kit::tokens::row_height(CONFIRM_ROW_H))
        .gap(Space::X10)
        .items_center()
        .radius(crate::ui::kit::tokens::corner(Radius::ROW))
        .role("group")
        .label(format!(
            "Confirm whether {} is on our team or external",
            person.name
        ))
        .focusable(true)
        .focus_ring(2.0, 1.0, p.accent)
        .child(avatar_sized(&person.name, 24.0, p))
        .child(
            col()
                .grow(1.0)
                .min_w(Space::X0)
                .child(CONFIRM_NAME.line(person.name.as_str(), p.ink))
                .child(roles::META.line(reason, p.faint)),
        )
        .child(confirm_button(
            s,
            person,
            "confirm",
            Side::OurTeam,
            next_focus,
            p,
        ))
        .child(confirm_button(
            s,
            person,
            "confirm",
            Side::External,
            next_focus,
            p,
        ))
        .on_key(move |s: &mut State, event, tx| {
            if s.edit_busy || tx.key_repeat() {
                return false;
            }
            let Some(side) = confirm_side_key(event) else {
                return false;
            };
            answer_person(s, tx, &name, side, &next);
            true
        })
        .border_sides([Elevation::RING_SPREAD, 0.0, 0.0, 0.0], p.line)
}

fn confirm_box(s: &State, people: &[&Person], p: Palette) -> El {
    let rows_with_evidence: Vec<_> = people
        .iter()
        .filter_map(|&person| {
            person
                .suggestion
                .as_ref()
                .map(|evidence| (person, evidence))
        })
        .collect();
    let count = rows_with_evidence.len();
    let meta = format!("{count} to confirm · Sidenote asks only when it cannot tell");
    let head = row()
        .h(Size::ICON_BUTTON)
        .gap(Space::X8)
        .items_center()
        .child(icons::draw(&CONFIRM_ICON, 15.0, p.warn).a11y_hidden())
        .child(roles::GROUP.line("Our team or external?", p.ink))
        .child(rune::el().grow(1.0))
        .child(roles::META.line(meta, p.faint));
    let mut rows = col().w_full();
    for (index, (person, evidence)) in rows_with_evidence.iter().copied().enumerate() {
        let next_focus = rows_with_evidence.get(index + 1).copied().map_or_else(
            || format!("settings-tab-{TO_CONFIRM}"),
            |(next, _)| format!("confirm-our-{}", core::people::key(&next.name)),
        );
        let reason = confirm_reason(evidence);
        rows = rows.child(confirm_row(s, person, &reason, &next_focus, p));
    }
    col()
        .key("people-confirm-box")
        .w_full()
        .pt(Space::X6)
        .px(Space::X14)
        .pb(Space::X8)
        .radius(crate::ui::kit::tokens::corner(Radius::CARD))
        .fill(p.card)
        .border(Elevation::RING_SPREAD, p.line)
        .child(head)
        .child(rows)
}

fn filtered_people<'a>(
    s: &State,
    people: &'a [Person],
    tab: usize,
    query: &str,
) -> Vec<&'a Person> {
    people
        .iter()
        .filter(|person| {
            let company = person_company_parts(s, person)
                .filter(|_| !(person.manual_side && person.side == Some(Side::External)))
                .map(|(name, aliases)| format!("{name} {aliases}"))
                .unwrap_or_default();
            let searchable = format!(
                "{} {} {} {} {}",
                person.name,
                person.aliases.join(" "),
                person
                    .team
                    .as_ref()
                    .map_or(UNASSIGNED_LABEL, |team| team.name.as_str()),
                person.company.as_deref().unwrap_or(""),
                company
            );
            on_tab(person, tab, s.config.ask_when_unsure)
                && (query.is_empty() || core::normalize_search_text(&searchable).contains(query))
        })
        .collect()
}

/// `held` is the page's room beside an open pane, when the pane opens beside the list. The header
/// always keeps to that room, so opening or closing the pane never moves its buttons. The list
/// below keeps to it when a full column fits there, else only while the pane is open.
fn list(
    s: &State,
    k: &Kit,
    p: Palette,
    (width, held, open): (f32, Option<f32>, bool),
    people: &[Person],
    card_edit: bool,
    layer: &mut Vec<El>,
) -> El {
    let tab = s.people.tab;
    let body = held.filter(|room| open || *room >= COLUMN);
    let compact = body.map_or(width, |room| room + 2.0 * SIDE_GUTTER) < COLUMN + 2.0 * SIDE_GUTTER;
    let query = core::normalize_search_text(&s.people.search.text);
    let filtered = filtered_people(s, people, tab, &query);
    let count = filtered.len();
    let teams = filtered
        .iter()
        .filter_map(|person| person.team.as_ref())
        .map(|team| (&team.id, &team.name))
        .collect::<BTreeSet<_>>()
        .len();
    let grouping = if s.people.grouping == Grouping::None {
        "ungrouped".to_owned()
    } else {
        format!("grouped by {}", s.people.grouping.label().to_lowercase())
    };
    let people_label = if count == 1 { "person" } else { "people" };
    let team_label = if teams == 1 { "team" } else { "teams" };
    let meta_text = if teams == 0 {
        format!("{count} {people_label} · {grouping}")
    } else {
        format!("{count} {people_label} · {teams} {team_label} · {grouping}")
    };
    let meta = roles::SMALL.wrap(meta_text, p.soft);
    let title = rune::text("People")
        .key("people-title")
        .font(display(PAGE_TITLE).lh(32.0))
        .color(p.ink)
        .wrap();
    let head = col()
        .key("screen-header")
        .w_full()
        .items_start()
        .child(title)
        .child(meta.key("people-meta").mt(3.0))
        .children(
            (!nav::shows_titlebar_new(s))
                .then(|| super::list::new_note("people-new", p, s.narrow.get())),
        );
    let head = head.max_w(held.unwrap_or(Size::PAGE_MAX));
    let doc = col()
        .px(Space::X10)
        .pt(Space::X8)
        .pb(32.0)
        .child(head.mb(Space::X14))
        .child(section(
            s,
            k,
            p,
            people,
            filtered,
            Frame { compact, card_edit },
            layer,
        ));
    let doc = doc.max_w(body.map_or(Size::PAGE_MAX, |room| room + 2.0 * Space::X10));
    let page = wide_page_shell_with_outset(width < 780.0, doc, p, Space::X10);
    let page = col().key("people-page").child(page);
    let page = if held.is_some() {
        page.w(width).min_w(width)
    } else {
        page.w_full()
    };
    super::widgets::scroll(page, "people-scroll")
}

pub(super) fn waiting_count(s: &State) -> usize {
    if !s.config.ask_when_unsure {
        return 0;
    }
    cached_roster(s)
        .iter()
        .filter(|person| person.suggested)
        .count()
}

struct RosterMeeting {
    id: String,
    device: Option<String>,
    started: Option<chrono::DateTime<chrono::Local>>,
    people: Vec<String>,
}

struct CachedRoster {
    meetings: Vec<RosterMeeting>,
    owners: Vec<String>,
    teams: Vec<core::Team>,
    existing: Option<BTreeSet<String>>,
    since: Option<i64>,
    sides: BTreeMap<String, Side>,
    affiliations: core::people::Affiliations,
    domains: Vec<String>,
    links: BTreeMap<String, core::companies::PersonLink>,
    people: std::rc::Rc<[Person]>,
}

fn open_owners(s: &State) -> impl Iterator<Item = &String> {
    s.tasks
        .all
        .iter()
        .filter(|t| !t.done)
        .filter_map(|t| t.owner.as_ref())
}

impl CachedRoster {
    fn matches(&self, s: &State) -> bool {
        let prefs = &s.people.prefs;
        self.since == prefs.people_since_ms
            && self.existing == prefs.people_existing_meetings
            && self.sides == prefs.people_sides
            && self.domains == s.config.team_domains
            && self.links == s.companies.data.catalog.people
            && self.teams == s.tasks.teams.teams
            && self.affiliations == s.people.affiliations
            && self.meetings.len() == s.meetings.len()
            && self.meetings.iter().zip(&s.meetings).all(|(old, m)| {
                old.id == m.id
                    && old.device == m.device
                    && old.started == m.started
                    && old.started.map(|d| d.date_naive()) == m.started.map(|d| d.date_naive())
                    && old.people == m.summary.people
            })
            && self.owners.iter().eq(open_owners(s))
    }
}

fn cached_roster(s: &State) -> std::rc::Rc<[Person]> {
    cached_roster_with(s, roster)
}

fn cached_roster_with(
    s: &State,
    build: impl FnOnce(&State) -> Vec<Person>,
) -> std::rc::Rc<[Person]> {
    let mut slot = s.people.roster_cache.borrow_mut();
    if let Some(cache) = slot.as_ref()
        && cache.matches(s)
    {
        return cache.people.clone();
    }
    let people: std::rc::Rc<[Person]> = build(s).into();
    let prefs = &s.people.prefs;
    *slot = Some(Box::new(CachedRoster {
        meetings: s
            .meetings
            .iter()
            .map(|m| RosterMeeting {
                id: m.id.clone(),
                device: m.device.clone(),
                started: m.started,
                people: m.summary.people.clone(),
            })
            .collect(),
        owners: open_owners(s).cloned().collect(),
        teams: s.tasks.teams.teams.clone(),
        existing: prefs.people_existing_meetings.clone(),
        since: prefs.people_since_ms,
        sides: prefs.people_sides.clone(),
        affiliations: s.people.affiliations.clone(),
        domains: s.config.team_domains.clone(),
        links: s.companies.data.catalog.people.clone(),
        people: people.clone(),
    }));
    people
}

pub(super) fn roster_for(
    s: &State,
    meetings: &[core::Meeting],
    tasks: &[core::TaskItem],
) -> Vec<Person> {
    core::people::roster_with_domains(
        meetings,
        &s.tasks.teams,
        tasks,
        &s.people.prefs,
        &s.people.affiliations,
        &s.config.team_domains,
        |name| super::companies::person_emails(s, name),
    )
}

pub(super) fn roster(s: &State) -> Vec<Person> {
    roster_for(s, &s.meetings, &s.tasks.all)
}

/// Layout choices for the People section.
struct Frame {
    compact: bool,
    card_edit: bool,
}

fn section<'a>(
    s: &State,
    k: &Kit,
    p: Palette,
    people: &'a [Person],
    filtered: Vec<&'a Person>,
    frame: Frame,
    layer: &mut Vec<El>,
) -> El {
    let Frame { compact, card_edit } = frame;
    s.people.opener_visible.set(false);
    let tab = s.people.tab;
    let query = core::normalize_search_text(&s.people.search.text);
    let grouped = s.people.grouping != Grouping::None;
    let label = format!("Group: {}", s.people.grouping.label());
    let open = s.more_menu.as_deref() == Some("people-group-menu");
    if open {
        let mut menu = manage_actions(s, p);
        for (choice, name) in Grouping::OPTIONS {
            let select = move |s: &mut State, tx: &mut rune::Tx| {
                s.people.grouping = choice;
                s.more_menu = None;
                tx.focus("people-grouping", tx.by_keys());
            };
            menu = menu.child(
                menu_row(
                    name,
                    p,
                    None,
                    (choice == s.people.grouping).then_some(&icons::CHECK),
                    None,
                )
                .key(format!("people-choice-{name}"))
                .checked(choice == s.people.grouping)
                .on_press(select)
                .on_key(plain_enter(select)),
            );
        }
        menu_surface(
            k,
            p,
            layer,
            menu,
            (
                "people-group-menu",
                "people-grouping",
                Edge::Bottom,
                Align::End,
                Size::SEARCH_W,
            ),
            |s| s.more_menu = None,
        );
    }
    let group = super::widgets::group_button("people-grouping", label, grouped, p);
    let group = menu_trigger(group, open, p, move |s| {
        s.more_menu = (!open).then(|| "people-group-menu".into())
    });
    let mut search_input = TextInput::new(&s.people.search)
        .leading_icon(&icons::SEARCH)
        .leading_icon_size(icons::INLINE)
        .plain()
        .placeholder("Search people")
        .label("Search people")
        .on_line_edit(|s: &mut State| &mut s.people.search)
        .on_key(|s: &mut State, e, tx| {
            if e.key == rune::Key::Escape {
                s.people.search = TextEdit::default();
                tx.blur();
                true
            } else {
                false
            }
        })
        .height(Size::CONTROL)
        .build(k)
        .key("people-search")
        .radius(Radius::ROW)
        .fill(p.chip)
        .w(170.0);
    if p.is_dark() {
        search_input = search_input.border(Elevation::RING_SPREAD, p.field_line);
    }
    let mut tabs = tabs(s, p, people);
    let mut controls = row().w_full().gap(Space::X6).items_center();
    if compact {
        tabs = tabs.w_full();
        controls = controls.flex_wrap();
    }
    let controls = controls
        .child(tabs)
        .child(rune::el().grow(1.0))
        .child(group)
        .child(search_input);
    let unsure: Vec<_> = if s.config.ask_when_unsure {
        people.iter().filter(|person| person.suggested).collect()
    } else {
        Vec::new()
    };
    let mut out = col().key("people-roster").w_full().child(controls);
    if s.page() == nav::Page::People && !unsure.is_empty() {
        out = out.child(confirm_box(s, &unsure, p).mt(Space::X10).mb(Space::X8));
    }
    let in_card = s.page() == nav::Page::People && s.people.notice_in_card();
    if let Some(message) = s.people.notice.as_ref().filter(|_| !in_card) {
        out = out.child(error_state("Could not update People", message, None, p).mt(Space::X12));
    }
    let teams_open = s.people.teams_open || s.people.team_editor.is_some();
    out = out
        .children(s.edit_busy.then(|| {
            loading_state("Saving changes...", s, p)
                .role("status")
                .mt(Space::X12)
        }))
        .children(teams_open.then(|| teams::section(s, k, p).mt(Space::X12)))
        .children(
            (!card_edit)
                .then(|| super::companies::company_notice(s, p).map(|notice| notice.mt(Space::X12)))
                .flatten(),
        );
    let mut out = col()
        .self_stretch()
        .mx(-Space::X10)
        .px(Space::X10)
        .child(out);
    if filtered.is_empty() {
        let (title, body, action) = if !query.is_empty() {
            (
                "No matching people",
                "Try a different search.",
                Some(
                    kit_button("Clear search", ButtonVariant::Neutral, p)
                        .key("people-clear-search")
                        .mt(Space::X6)
                        .on_press(|s: &mut State| s.people.search = TextEdit::default()),
                ),
            )
        } else if tab == TO_CONFIRM {
            (
                "No one to confirm",
                if s.config.ask_when_unsure {
                    "Sidenote asks here only when it cannot tell whether someone is on our team or external."
                } else {
                    "Turn on Ask me when unsure in Settings to review suggested people here."
                },
                None,
            )
        } else if tab == 0 {
            (
                "No teammates yet",
                "People show up here after your first new meetings. You can also set up teams now.",
                (!teams_open).then(|| {
                    kit_button("Set up teams", ButtonVariant::Primary, p)
                        .key("people-empty-teams")
                        .mt(Space::X6)
                        .button_disabled(s.edit_busy)
                        .on_press(|s: &mut State| s.people.teams_open = true)
                }),
            )
        } else if tab == 1 {
            (
                "No external people yet",
                "Go to Everyone and mark someone as External.",
                Some(
                    kit_button("View companies", ButtonVariant::Neutral, p)
                        .key("people-empty-companies")
                        .mt(Space::X6)
                        .on_press(|s: &mut State| s.open_company(None)),
                ),
            )
        } else {
            (
                "No people yet",
                "People show up here after your first new meetings. You can set up your teams ahead of time.",
                (!teams_open).then(|| {
                    kit_button("Set up teams", ButtonVariant::Primary, p)
                        .key("people-empty-teams")
                        .mt(Space::X6)
                        .button_disabled(s.edit_busy)
                        .on_press(|s: &mut State| s.people.teams_open = true)
                }),
            )
        };
        out = out.child(empty_state(title, body, action, p).mt(Space::X12));
    } else {
        out = out.children((!compact).then(|| {
            outset(
                "people-columns".into(),
                roster_line(
                    cards::row_shell().min_h(Size::CHIP),
                    spaced_caps("Person", p).pl(36.0),
                    spaced_caps("Last", p),
                    spaced_caps("Mtgs", p).label("Meetings").help("Meetings"),
                    spaced_caps("Tasks", p)
                        .description("Open tasks")
                        .help("Open tasks"),
                    col(),
                ),
            )
            .mt(Space::X12)
        }));
        let groups = buckets(
            s,
            s.people.grouping,
            filtered,
            chrono::Local::now().date_naive(),
        );
        for ((rank, _, label, key), group) in groups {
            let limit = if query.is_empty() {
                s.people.visible_per_team.get(&key).copied().unwrap_or(10)
            } else {
                group.len()
            };
            let prefix = if s.people.grouping == Grouping::Team
                && rank == 0
                && label.eq_ignore_ascii_case(UNASSIGNED_LABEL)
            {
                "Team: "
            } else {
                ""
            };
            let expanded = !query.is_empty() || !s.people.folded_teams.contains(key.as_str());
            if grouped {
                let display = format!("{prefix}{label}");
                let noun = if group.len() == 1 { "person" } else { "people" };
                let fold_key = key.clone();
                let toggle_fold = move |s: &mut State, _: &mut rune::Tx| {
                    if !s.people.folded_teams.remove(&fold_key) {
                        s.people.folded_teams.insert(fold_key.clone());
                    }
                };
                out = out.child(
                    pressable(
                        row()
                            .w_full()
                            .h(Size::NAV)
                            .px(Space::X6)
                            .gap(Space::X6)
                            .items_center()
                            .radius(Radius::ROW)
                            .hover(p.chip)
                            .child(icons::draw(
                                if expanded {
                                    &icons::CHEVRON_DOWN
                                } else {
                                    &icons::CHEVRON_RIGHT
                                },
                                12.0,
                                p.faint,
                            ))
                            .child(
                                roles::CAPTION
                                    .line(
                                        if key == UNASSIGNED_KEY {
                                            display.clone()
                                        } else {
                                            display.to_uppercase()
                                        },
                                        p.ink,
                                    )
                                    .shrink(),
                            )
                            .child(roles::META.line(group.len().to_string(), p.faint)),
                    )
                    .mx(-Space::X6)
                    .mt(Space::X8)
                    .key(format!("people-group-{key}"))
                    .label(format!("{display}, {} {noun}", group.len()))
                    .expanded(expanded)
                    .on_press(toggle_fold.clone())
                    .on_key(plain_enter(toggle_fold)),
                );
            }
            let show_rows = !grouped || expanded;
            for person in group.iter().take(if show_rows { limit } else { 0 }) {
                let outset_key = format!("person-outset-{}", core::people::key(&person.name));
                out = out.child(outset(
                    outset_key,
                    person_row(s, person, k, compact, p, layer),
                ));
            }
            if show_rows && limit < group.len() {
                let next = if limit == 10 { 25 } else { limit + 25 };
                let button_key = format!("people-more-{key}");
                let focus = format!("person-{}", core::people::key(&group[limit].name));
                let expand = move |s: &mut State, tx: &mut rune::Tx| {
                    s.people.visible_per_team.insert(key.clone(), next);
                    tx.focus(focus.clone(), tx.by_keys() || tx.focus_visible());
                    tx.scroll_into_view_in("people-scroll", focus.clone());
                };
                out = out.child(row().child({
                    let label = format!("Show {} more", next.min(group.len()) - limit);
                    pressable(
                        row()
                            .h(Size::NAV)
                            .items_center()
                            .px(Space::X6)
                            .radius(Radius::ROW)
                            .hover(p.chip)
                            .child(roles::CONTROL.line(label.clone(), p.link.unwrap_or(p.ink))),
                    )
                    .key(&button_key)
                    .label(label)
                    .button_disabled(s.edit_busy)
                    .on_press(expand.clone())
                    .on_key(plain_enter(expand))
                }));
            }
        }
    }
    out = out.child(
        col().key("people-import").mt(Space::X16).child(
            roles::META
                .wrap(
                    "People from older meetings appear when you meet them again.",
                    p.faint,
                )
                .key("people-history-note"),
        ),
    );

    out
}

#[cfg(test)]
mod tests {
    use super::fixture::{fixture, settle, tap};
    use super::*;
    use crate::ui::{Event, edit_worker::Job};
    use rune::{Key, Runtime};
    use std::time::{Duration, Instant};

    fn inferred_company_editor() -> (tempfile::TempDir, Runtime<State>) {
        let root = tempfile::tempdir().unwrap();
        let mut rt = fixture(1320.0, 900.0);
        rt.update(|s, _| {
            fn register<T>(data: T) -> meetings_domain::entity::Register<T> {
                meetings_domain::entity::Register::new(meetings_domain::PERSONAL_WORKSPACE_ID, data)
            }
            let mut orgs = core::orgs::OrgsSnapshot::default();
            for (id, name, domain) in [("a", "Acme", "acme.co"), ("b", "Bolt", "bolt.co")] {
                orgs.orgs.insert(
                    id.into(),
                    register(core::orgs::Organization {
                        name: name.into(),
                        domains: vec![domain.into()],
                        ..Default::default()
                    }),
                );
            }
            s.orgs = std::sync::Arc::new(orgs);
            s.companies.data = core::companies::Companies::link(
                root.path(),
                "Tamsin Vale",
                core::companies::LinkIntent::Keep,
                Some("tamsin@acme.co".into()),
            )
            .unwrap();
            s.open_people_tab(EVERYONE);
            s.edit_person_company("Tamsin Vale");
        });
        rt.settle_all();
        rt.frame(0.0);
        (root, rt)
    }

    fn automatic_choice<'a>(
        elements: &'a [rune::ElementInfo],
        id: &str,
    ) -> Option<&'a rune::ElementInfo> {
        let key = format!("person-company-automatic-{id}");
        elements
            .iter()
            .find(|e| e.key.as_deref() == Some(key.as_str()))
    }

    fn deliver_company_read(
        rt: &mut Runtime<State>,
        companies: Option<core::companies::Companies>,
    ) {
        rt.update(|s, _| {
            let _pin = crate::ui::pin_mutation_generation();
            let options = s.refresh_options();
            let mut data = crate::ui::refresh::Data::read(options);
            data.companies = companies;
            data.meetings = s.meetings.clone();
            data.profile = None;
            s.apply_event(Event::Refreshed(crate::ui::refresh::Result {
                transcript: None,
                generation: crate::ui::mutation_generation(),
                options,
                data: Some(Box::new(data)),
            }));
        });
        rt.settle_all();
        rt.frame(0.0);
    }

    fn confirm_fixture(width: f32, height: f32) -> (tempfile::TempDir, Runtime<State>) {
        let root = tempfile::tempdir().unwrap();
        let mut rt = fixture(width, height);
        rt.update(|s, _| {
            s.store.root = root.path().into();
            let store_root = s.store.root.clone();
            s.people.prefs.save(&store_root).unwrap();
            s.people.affiliations = core::people::Affiliations::with_roster(
                &s.config,
                "| Person | Role |\n|---|---|\n| Jamie | Designer |\n| Robin | Engineer |",
            );
            for meeting in &mut s.meetings {
                meeting.summary.people.push("Jamie".into());
                meeting.summary.people.push("Robin".into());
            }
        });
        settle(&mut rt);
        (root, rt)
    }

    #[test]
    fn external_lists_and_counts_only_explicitly_external_people() {
        let _scoped = crate::test_paths::scoped();
        let mut rt = fixture(1320.0, 900.0);
        rt.update(|s, _| {
            s.tasks.teams = core::Teams::default();
            for meeting in &mut s.meetings {
                meeting.summary.people = vec!["Zindle".into(), "Vembo".into(), "Quori".into()];
            }
            s.people
                .prefs
                .people_sides
                .insert("zindle".into(), Side::OurTeam);
            s.people
                .prefs
                .people_sides
                .insert("vembo".into(), Side::External);
            s.open_people_tab(1);
        });
        settle(&mut rt);
        let tree = rt.accessibility_tree();
        for (id, count) in [
            ("settings-tab-3", "3 people"),
            ("settings-tab-1", "1 person"),
        ] {
            assert_eq!(
                tree.nodes
                    .iter()
                    .find(|(_, node)| node.author_id() == Some(id))
                    .and_then(|(_, node)| node.description()),
                Some(count)
            );
        }
        assert!(rt.find("person-vembo").is_some());
        assert!(rt.find("person-zindle").is_none());
        assert!(rt.find("person-quori").is_none());
        tap(&mut rt, "settings-tab-3");
        for id in ["person-vembo", "person-zindle", "person-quori"] {
            assert!(rt.find(id).is_some(), "{id}");
        }
    }

    #[test]
    fn resetting_last_external_person_keeps_everyone_reachable() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let mut rt = fixture(1320.0, 900.0);
        rt.update(|s, _| {
            s.store.root = root.path().into();
            s.people
                .prefs
                .people_sides
                .insert("tamsin vale".into(), Side::External);
            s.people.prefs.save(&s.store.root).unwrap();
            s.open_people_tab(1);
        });
        settle(&mut rt);
        tap(&mut rt, "person-more-tamsin vale");
        tap(&mut rt, "person-reset-side-tamsin vale");
        assert!(super::fixture::focused(&rt, "settings-tab-1"));
        assert!(rt.find("person-tamsin vale").is_none());
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("No external people yet"))
        );
        tap(&mut rt, "settings-tab-3");
        assert!(rt.find("person-tamsin vale").is_some());
    }

    #[test]
    fn to_confirm_tab_lists_unsure_people_with_roster_reasons() {
        let (_root, mut rt) = confirm_fixture(1320.0, 900.0);
        let tree = rt.accessibility_tree();
        let tab = tree
            .nodes
            .iter()
            .find(|(_, node)| node.author_id() == Some("settings-tab-4"))
            .and_then(|(_, node)| node.description());
        assert_eq!(tab, Some("2 people"));
        assert!(rt.find("people-confirm-dot").is_some());
        for text in [
            "Our team or external?",
            "2 to confirm · Sidenote asks only when it cannot tell",
            "Team roster lists Jamie by first name only",
            "Team roster lists Robin by first name only",
        ] {
            assert!(
                rt.elements()
                    .iter()
                    .any(|e| e.text.as_deref() == Some(text)),
                "missing {text}"
            );
        }
        let elements = rt.elements();
        let button = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("confirm-our-jamie"))
            .expect("Our team button");
        assert_eq!(button.label.as_deref(), Some("Mark Jamie as Our team (O)"));

        tap(&mut rt, "settings-tab-4");
        assert_eq!(rt.state.people.tab, TO_CONFIRM);
        for key in ["person-jamie", "person-robin"] {
            assert!(rt.find(key).is_some(), "missing {key}");
        }
        assert!(rt.find("person-tamsin vale").is_none());
    }

    #[test]
    fn to_confirm_tab_survives_restart_and_retired_import_tab_falls_back() {
        let root = tempfile::tempdir().unwrap();
        for (saved, expected) in [(TO_CONFIRM, TO_CONFIRM), (2, EVERYONE)] {
            let mut prefs = core::UiPrefs::default();
            prefs.settings_tabs.insert("People".into(), saved);
            let ui = PeopleUi::load(root.path(), None, &mut prefs, &core::Config::default());
            assert_eq!(ui.tab, expected);
        }
    }

    #[test]
    fn group_choice_survives_turning_people_off_and_on() {
        crate::test_paths::isolate();
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("config.json"),
            r#"{"version":1,"features":{"people":true},"notes":{}}"#,
        )
        .unwrap();
        let mut state = State::new();
        state.store.root = root.path().to_path_buf();
        state.config = core::Config::load_in(root.path()).unwrap();
        state.people.grouping = Grouping::None;
        for on in [false, true] {
            state.toggle_feature(core::Feature::People);
            assert_eq!(state.config.features.people, on);
        }
        assert_eq!(state.people.grouping, Grouping::None);
    }

    #[test]
    fn confirm_answers_save_remove_people_and_survive_reload() {
        let (_root, mut rt) = confirm_fixture(1320.0, 900.0);
        rt.update(|_, tx| tx.focus("confirm-person-jamie", true));
        settle(&mut rt);
        rt.key(rune::KeyEvent {
            key: Key::Text("o".into()),
            mods: rune::Mods::default(),
        });
        settle(&mut rt);
        assert_eq!(rt.state.people.prefs.people_sides["jamie"], Side::OurTeam);
        assert!(rt.find("confirm-person-jamie").is_none());
        assert!(super::fixture::focused(&rt, "confirm-our-robin"));
        let saved = core::UiPrefs::load(&rt.state.store.root);
        assert_eq!(saved.people_sides["jamie"], Side::OurTeam);

        rt.update(|s, _| {
            let prefs = core::UiPrefs::load(&s.store.root);
            s.people.prefs = prefs;
        });
        settle(&mut rt);
        assert!(rt.find("confirm-person-jamie").is_none());

        rt.key(rune::KeyEvent {
            key: Key::Text("x".into()),
            mods: rune::Mods::default(),
        });
        settle(&mut rt);
        assert_eq!(rt.state.people.prefs.people_sides["robin"], Side::External);
        assert!(rt.find("confirm-person-robin").is_none());
        assert!(rt.find("people-confirm-box").is_none());
        assert!(rt.find("people-confirm-dot").is_none());
        assert!(super::fixture::focused(&rt, "settings-tab-4"));

        tap(&mut rt, "settings-tab-4");
        for text in [
            "No one to confirm",
            "Sidenote asks here only when it cannot tell whether someone is on our team or external.",
        ] {
            assert!(
                rt.elements()
                    .iter()
                    .any(|e| e.text.as_deref() == Some(text)),
                "missing {text}"
            );
        }
    }

    #[test]
    fn failed_confirm_save_keeps_the_person_and_existing_error() {
        let (root, mut rt) = confirm_fixture(1320.0, 900.0);
        let blocked = root.path().join("blocked-store");
        std::fs::write(&blocked, "not a directory").unwrap();
        rt.update(|s, _| s.store.root = blocked);
        settle(&mut rt);
        tap(&mut rt, "confirm-external-jamie");
        assert!(!rt.state.people.prefs.people_sides.contains_key("jamie"));
        assert!(rt.find("confirm-person-jamie").is_some());
        assert!(
            rt.elements().iter().any(|e| e.text.as_deref()
                == Some("Could not save this person's side. Your previous choice is kept.")),
            "missing existing save error"
        );
    }

    #[test]
    fn confirm_shortcuts_ignore_text_fields_and_modifiers() {
        let (_root, mut rt) = confirm_fixture(1320.0, 900.0);
        rt.update(|_, tx| tx.focus("people-search", true));
        for key in ["o", "x"] {
            rt.key(rune::KeyEvent {
                key: Key::Text(key.into()),
                mods: rune::Mods::default(),
            });
            settle(&mut rt);
        }
        assert!(rt.state.people.prefs.people_sides.is_empty());

        for mods in [
            rune::Mods {
                cmd: true,
                ..rune::Mods::default()
            },
            rune::Mods {
                ctrl: true,
                ..rune::Mods::default()
            },
            rune::Mods {
                alt: true,
                ..rune::Mods::default()
            },
            rune::Mods {
                logo: true,
                ..rune::Mods::default()
            },
        ] {
            assert_eq!(
                confirm_side_key(&rune::KeyEvent {
                    key: Key::Text("o".into()),
                    mods,
                }),
                None
            );
        }
        rt.update(|_, tx| tx.focus("confirm-person-jamie", true));
        settle(&mut rt);
        for mods in [
            rune::Mods {
                ctrl: true,
                ..rune::Mods::default()
            },
            rune::Mods {
                alt: true,
                ..rune::Mods::default()
            },
            rune::Mods {
                logo: true,
                ..rune::Mods::default()
            },
        ] {
            rt.key(rune::KeyEvent {
                key: Key::Text("o".into()),
                mods,
            });
            settle(&mut rt);
        }
        assert!(rt.state.people.prefs.people_sides.is_empty());
    }

    #[test]
    fn conflicting_saved_sides_show_reason_and_settle_after_answering() {
        let (_root, mut rt) = confirm_fixture(1320.0, 900.0);
        rt.update(|s, _| {
            s.tasks.teams.teams.push(core::Team {
                id: "conflict".into(),
                name: "Conflict".into(),
                members: vec!["Avery Reed".into()],
                aliases: BTreeMap::from([
                    ("Avery".into(), "Avery Reed".into()),
                    ("Avery R".into(), "Avery Reed".into()),
                ]),
            });
            s.people
                .prefs
                .people_sides
                .insert(core::people::key("Avery"), Side::OurTeam);
            s.people
                .prefs
                .people_sides
                .insert(core::people::key("Avery R"), Side::External);
            s.people.prefs.save(&s.store.root).unwrap();
            for meeting in &mut s.meetings {
                meeting.summary.people.push("Avery Reed".into());
            }
        });
        settle(&mut rt);
        let tree = rt.accessibility_tree();
        let tab = tree
            .nodes
            .iter()
            .find(|(_, node)| node.author_id() == Some("settings-tab-4"))
            .and_then(|(_, node)| node.description());
        assert_eq!(tab, Some("3 people"));
        assert!(rt.find("confirm-person-avery reed").is_some());
        assert!(
            rt.elements().iter().any(
                |e| e.text.as_deref() == Some("Saved answers disagree on our team or external")
            ),
            "missing conflict reason"
        );
        rt.update(|_, tx| tx.focus("confirm-person-avery reed", true));
        settle(&mut rt);
        rt.key(rune::KeyEvent {
            key: Key::Text("x".into()),
            mods: rune::Mods::default(),
        });
        settle(&mut rt);
        assert!(rt.find("confirm-person-avery reed").is_none());
        assert_eq!(
            rt.state.people.prefs.people_sides["avery reed"],
            Side::External
        );
        assert!(!rt.state.people.prefs.people_sides.contains_key("avery"));
        assert!(!rt.state.people.prefs.people_sides.contains_key("avery r"));

        rt.update(|s, _| {
            s.people.prefs = core::UiPrefs::load(&s.store.root);
        });
        settle(&mut rt);
        assert!(rt.find("confirm-person-avery reed").is_none());
    }

    #[test]
    fn confirm_box_rows_fit_wide_and_narrow_layouts() {
        let (_root, mut rt) = confirm_fixture(1320.0, 900.0);
        rt.update(|s, _| {
            s.people.affiliations = core::people::Affiliations::with_roster(
                &s.config,
                "| Person | Role |\n|---|---|\n| Jamie | Designer |\n| Robin | Engineer |\n| Maristellavanderbrook | Designer |",
            );
            for meeting in &mut s.meetings {
                meeting.summary.people.push("Maristellavanderbrook".into());
            }
        });
        for width in [1320.0, 390.0, 360.0] {
            rt.set_viewport((width, 900.0), 1.0);
            rt.settle_all();
            rt.frame(0.0);
            let rect = |key| {
                rt.presented(key)
                    .unwrap_or_else(|| panic!("missing {key}"))
                    .0
            };
            let outer = rect("people-confirm-box");
            for row in ["confirm-person-jamie", "confirm-person-robin"] {
                let row_rect = rect(row);
                assert!(row_rect[3] >= CONFIRM_ROW_H, "{row} at width {width}");
                assert!(row_rect[0] >= outer[0], "{row} left at width {width}");
                assert!(
                    row_rect[0] + row_rect[2] <= outer[0] + outer[2] + 0.5,
                    "{row} right at width {width}"
                );
            }
            let [x, y, w, h] = rect("confirm-person-maristellavanderbrook");
            let our = rect("confirm-our-maristellavanderbrook");
            let external = rect("confirm-external-maristellavanderbrook");
            assert!(h >= CONFIRM_ROW_H);
            for [left, top, bw, bh] in [our, external] {
                assert!(left >= x && left + bw <= x + w + 0.5);
                assert!(top >= y && top + bh <= y + h + 0.5);
            }
            assert!((external[0] - our[0] - our[2] - Space::X10).abs() <= 0.5);
            let reason = rt
                .elements()
                .into_iter()
                .find(|e| {
                    !e.exiting
                        && e.text.as_deref()
                            == Some("Team roster lists Maristellavanderbrook by first name only")
                })
                .expect("long confirmation reason");
            assert_eq!(reason.rect[3], roles::META.lh);
            let button = rect("confirm-external-robin");
            assert!(
                button[0] + button[2] <= outer[0] + outer[2] + 0.5,
                "button right at width {width}"
            );
        }
    }

    #[test]
    fn inferred_email_membership_selects_an_automatic_company_choice() {
        let (_root, rt) = inferred_company_editor();
        let elements = rt.elements();
        let automatic = automatic_choice(&elements, "a").expect("automatic company choice");
        assert_eq!(
            automatic.label.as_deref(),
            Some("Automatic: Acme (from email)")
        );
        let selected = [false, true].map(|dark| crate::ui::theme::palette(dark).sel);
        assert!(selected.contains(&automatic.fill));
        let none = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("person-company-none"))
            .expect("no company choice");
        assert!(!selected.contains(&none.fill));
    }

    #[test]
    fn automatic_company_choice_follows_the_draft_email() {
        let (_root, mut rt) = inferred_company_editor();
        rt.update(|s, _| s.companies.email = TextEdit::new("tamsin@bolt.co"));
        rt.settle_all();
        rt.frame(0.0);
        let elements = rt.elements();
        assert!(automatic_choice(&elements, "a").is_none());
        let automatic = automatic_choice(&elements, "b").expect("updated automatic choice");
        assert_eq!(
            automatic.label.as_deref(),
            Some("Automatic: Bolt (from email)")
        );

        rt.update(|s, _| s.companies.email = TextEdit::default());
        rt.settle_all();
        rt.frame(0.0);
        assert!(!rt.elements().iter().any(|e| {
            e.key
                .as_deref()
                .is_some_and(|key| key.starts_with("person-company-automatic-"))
        }));
    }

    #[test]
    fn people_show_company_read_warning_until_retry_succeeds() {
        let root = tempfile::tempdir().unwrap();
        let state_root = root.path().join("state");
        std::fs::write(&state_root, "Blocked catalog path").unwrap();
        let mut rt = fixture(1320.0, 900.0);
        rt.update(|s, _| {
            s.store.root = state_root.clone();
            s.scan_tx = Some(crate::ui::refresh::observing_handle().0);
            s.companies = crate::ui::companies::CompanyUi::load(&state_root);
            s.companies.selected = Some("previous-company".into());
            s.people
                .prefs
                .people_sides
                .insert("tamsin vale".into(), Side::External);
            s.companies.person = Some("Tamsin Vale".into());
            s.open_people_tab(1);
        });
        rt.settle_all();
        rt.frame(0.0);
        let shows = |rt: &Runtime<State>, text| {
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some(text))
        };
        assert!(shows(&rt, "Could not read companies"));
        assert!(rt.find("company-read-retry").is_some());
        let actions = ["person-company-none", "person-company-save"];
        let disabled = |rt: &Runtime<State>, key| {
            rt.elements()
                .iter()
                .find(|e| e.key.as_deref() == Some(key))
                .unwrap()
                .inert
        };
        assert!(actions.iter().all(|key| disabled(&rt, key)));
        let menu = "person-more-tamsin vale";
        let edit = "person-edit-tamsin vale";
        tap(&mut rt, menu);
        assert!(disabled(&rt, edit));
        step(&mut rt, Key::Escape);

        rt.update(|s, _| s.companies.notice = Some("Fixture edit failed".into()));
        rt.settle_all();
        rt.frame(0.0);
        assert!(!shows(&rt, "Company error"));

        std::fs::remove_file(&state_root).unwrap();
        std::fs::create_dir(&state_root).unwrap();
        tap(&mut rt, "company-read-retry");
        assert!(shows(&rt, "Reading companies..."));
        assert!(shows(&rt, "Could not read companies"));
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.key.as_deref() == Some("company-read-retry") && e.inert)
        );
        assert!(actions.iter().all(|key| disabled(&rt, key)));

        let companies = core::companies::Companies::migrate(&state_root).unwrap();
        deliver_company_read(&mut rt, Some(companies));
        assert!(rt.find("company-read-retry").is_none());
        assert!(!shows(&rt, "Reading companies..."));
        assert!(!shows(&rt, "Could not read companies"));
        assert!(shows(&rt, "Fixture edit failed"));
        assert!(rt.find("people-roster").is_some());
        assert_eq!(rt.state.people.tab, 1);
        assert!(actions.iter().all(|key| !disabled(&rt, key)));
        tap(&mut rt, menu);
        assert!(!disabled(&rt, edit));
        rt.update(|s, _| s.companies.person = None);
        rt.settle_all();
        rt.frame(0.2);
        assert!(rt.find("person-company-editor").is_none());
        tap(&mut rt, edit);
        assert!(rt.find("person-company-editor").is_some());
    }

    #[test]
    fn people_company_names_and_search_resolve_merged_orgs_with_legacy_fallback() {
        let mut rt = fixture(1320.0, 900.0);
        rt.update(|s, _| {
            fn register<T>(data: T) -> meetings_domain::entity::Register<T> {
                meetings_domain::entity::Register::new(meetings_domain::PERSONAL_WORKSPACE_ID, data)
            }
            let mut orgs = core::orgs::OrgsSnapshot::default();
            orgs.orgs.insert(
                "keep".into(),
                register(core::orgs::Organization {
                    name: "Acme".into(),
                    aliases: vec!["Acme Group".into()],
                    ..Default::default()
                }),
            );
            orgs.orgs.insert(
                "old".into(),
                register(core::orgs::Organization {
                    name: "Old Acme".into(),
                    aliases: vec!["Old A".into()],
                    ..Default::default()
                }),
            );
            orgs.merges.insert(
                "old".into(),
                register(core::orgs::OrgMerge {
                    into_org_id: "keep".into(),
                    op_id: "op".into(),
                    active: true,
                    updated_at: String::new(),
                }),
            );
            s.orgs = std::sync::Arc::new(orgs);
            s.companies.data.catalog.records.insert(
                "old".into(),
                core::companies::Company {
                    id: "old".into(),
                    name: "Legacy Acme".into(),
                    aliases: vec!["Legacy OA".into()],
                    ..Default::default()
                },
            );
            s.companies.data.catalog.people.insert(
                core::people::key("Tamsin Vale"),
                core::companies::PersonLink {
                    explicitly_unlinked: false,
                    company_id: Some("old".into()),
                    email: None,
                },
            );
        });
        let s = &rt.state;
        let roster = core::people::roster_with_domains(
            &s.meetings,
            &s.tasks.teams,
            &s.tasks.all,
            &s.people.prefs,
            &s.people.affiliations,
            &[],
            |_| Vec::new(),
        );
        let person = roster
            .iter()
            .find(|person| person.name == "Tamsin Vale")
            .unwrap();
        assert_eq!(company_name(s, person), Some("Acme"));
        let legacy = legacy_company(s, person).unwrap();
        let (name, aliases) = company_parts(s, legacy);
        assert_eq!(name, "Acme");
        for expected in ["Acme Group", "Old Acme", "Old A"] {
            assert!(
                aliases.contains(expected),
                "missing {expected} in {aliases}"
            );
        }

        rt.update(|s, _| {
            s.people.tab = EVERYONE;
            s.people.search = TextEdit::new("Old A");
        });
        rt.frame(0.0);
        assert!(rt.find("person-tamsin vale").is_some());

        rt.update(|s, _| {
            s.orgs = std::sync::Arc::new(core::orgs::OrgsSnapshot::default());
            s.people.search = TextEdit::new("Legacy OA");
        });
        rt.frame(0.0);
        assert!(rt.find("person-tamsin vale").is_some());
        let s = &rt.state;
        let roster = core::people::roster_with_domains(
            &s.meetings,
            &s.tasks.teams,
            &s.tasks.all,
            &s.people.prefs,
            &s.people.affiliations,
            &[],
            |_| Vec::new(),
        );
        let person = roster
            .iter()
            .find(|person| person.name == "Tamsin Vale")
            .unwrap();
        assert_eq!(company_name(s, person), Some("Legacy Acme"));
    }

    #[test]
    fn roster_suggestion_moves_from_the_person_row_to_the_confirm_box() {
        let (_root, mut rt) = confirm_fixture(1320.0, 900.0);
        assert!(rt.find("person-suggestion-jamie").is_none());
        assert!(rt.find("confirm-person-jamie").is_some());
        tap(&mut rt, "confirm-our-jamie");
        assert_eq!(rt.state.people.prefs.people_sides["jamie"], Side::OurTeam);
    }

    #[test]
    fn a_company_row_stops_asking_when_asking_is_off() {
        let (_root, mut rt) = confirm_fixture(1320.0, 900.0);
        rt.update(|s, _| {
            let mut orgs = core::orgs::OrgsSnapshot::default();
            orgs.orgs.insert(
                "northwind".into(),
                meetings_domain::entity::Register::new(
                    meetings_domain::PERSONAL_WORKSPACE_ID,
                    core::orgs::Organization {
                        name: "Northwind".into(),
                        ..Default::default()
                    },
                ),
            );
            s.orgs = std::sync::Arc::new(orgs);
            s.companies.data.catalog.people.insert(
                "jamie".into(),
                core::companies::PersonLink {
                    explicitly_unlinked: false,
                    company_id: Some("northwind".into()),
                    email: None,
                },
            );
            s.companies.open = true;
            s.companies.selected = Some("northwind".into());
            s.companies.tab = 1;
        });
        settle(&mut rt);
        assert!(rt.find("person-confirm-jamie").is_some());

        rt.update(|s, _| s.config.ask_when_unsure = false);
        settle(&mut rt);
        assert!(rt.find("person-jamie").is_some());
        assert!(rt.find("person-suggestion-jamie").is_none());
        assert!(rt.find("person-confirm-jamie").is_none());
        assert!(rt.find("person-side-jamie").is_some());
    }

    #[test]
    fn company_person_row_controls_fit_without_overlap_at_just_fit_width() {
        let (_root, mut rt) = confirm_fixture(671.0, 900.0);
        rt.update(|s, _| {
            s.app_w.set(671.0);
            let mut orgs = core::orgs::OrgsSnapshot::default();
            orgs.orgs.insert(
                "northwind".into(),
                meetings_domain::entity::Register::new(
                    meetings_domain::PERSONAL_WORKSPACE_ID,
                    core::orgs::Organization {
                        name: "Northwind".into(),
                        domains: vec!["northwind.example".into()],
                        ..Default::default()
                    },
                ),
            );
            s.orgs = std::sync::Arc::new(orgs);
            s.companies.data.catalog.people.insert(
                "jamie".into(),
                core::companies::PersonLink {
                    explicitly_unlinked: false,
                    company_id: Some("northwind".into()),
                    email: Some("jamie@northwind.example".into()),
                },
            );
            s.companies.open = true;
            s.companies.selected = Some("northwind".into());
            s.companies.tab = 1;
        });
        settle(&mut rt);
        assert!(
            !rt.elements()
                .iter()
                .any(|e| !e.exiting && e.text.as_deref() == Some("Relationship")),
            "table header should be hidden below COLUMN width"
        );

        rt.set_viewport((672.0, 900.0), 1.0);
        rt.update(|s, _| s.app_w.set(672.0));
        settle(&mut rt);
        let elements = rt.elements();
        assert!(
            elements
                .iter()
                .any(|e| !e.exiting && e.text.as_deref() == Some("Relationship")),
            "table header should show at the just-fit width"
        );
        let find = |key: &str| {
            elements
                .iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("missing {key}"))
        };
        let row = find("person-jamie").rect;
        let email = find("person-email-value-jamie");
        assert_eq!(email.text.as_deref(), Some("jamie@northwind.example"));
        let controls = [
            find("person-suggestion-jamie"),
            find("person-confirm-jamie"),
            find("person-side-jamie"),
            find("person-more-jamie"),
        ];
        for control in controls {
            let rect = control.rect;
            assert!(
                rect[2] > 0.0 && rect[3] > 0.0,
                "{:?} has empty rect {rect:?}",
                control.key
            );
            assert!(
                !control.inert && control.opacity > 0.0 && control.visible[3] > 0.0,
                "{:?} is not visible: inert={} opacity={} visible={:?}",
                control.key,
                control.inert,
                control.opacity,
                control.visible
            );
            assert!(
                rect[0] >= row[0] - 0.5
                    && rect[0] + rect[2] <= row[0] + row[2] + 0.5
                    && rect[1] >= row[1] - 0.5
                    && rect[1] + rect[3] <= row[1] + row[3] + 0.5,
                "{:?} {rect:?} escapes row {row:?}",
                control.key
            );
        }
        for (i, left) in controls.iter().enumerate() {
            for right in &controls[i + 1..] {
                let a = left.rect;
                let b = right.rect;
                let separated = a[0] + a[2] <= b[0] + 0.5
                    || b[0] + b[2] <= a[0] + 0.5
                    || a[1] + a[3] <= b[1] + 0.5
                    || b[1] + b[3] <= a[1] + 0.5;
                assert!(
                    separated,
                    "{:?} {a:?} overlaps {:?} {b:?}",
                    left.key, right.key
                );
            }
        }
    }

    #[test]
    fn external_row_controls_fit_without_overlap_at_just_fit_width() {
        let _scoped = crate::test_paths::scoped();
        let mut rt = fixture(671.0, 900.0);
        rt.update(|s, _| {
            s.app_w.set(671.0);
            s.people
                .prefs
                .people_sides
                .insert("tamsin vale".into(), Side::External);
            s.open_people_tab(1);
        });
        settle(&mut rt);
        assert!(rt.find("people-columns").is_none());

        rt.set_viewport((672.0, 900.0), 1.0);
        rt.update(|s, _| s.app_w.set(672.0));
        settle(&mut rt);
        assert!(rt.find("people-columns").is_some());
        let elements = rt.elements();
        let find = |key: &str| {
            elements
                .iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("missing {key}"))
        };
        let row = find("person-tamsin vale").rect;
        let controls = [
            find("person-open-tamsin vale"),
            find("person-last-tamsin vale"),
            find("person-more-tamsin vale"),
        ];
        for control in controls {
            let rect = control.rect;
            assert!(
                rect[2] > 0.0 && rect[3] > 0.0,
                "{:?} has empty rect {rect:?}",
                control.key
            );
            assert!(!control.inert, "{:?} should not be inert", control.key);
            assert!(
                rect[0] >= row[0] - 0.5
                    && rect[0] + rect[2] <= row[0] + row[2] + 0.5
                    && rect[1] >= row[1] - 0.5
                    && rect[1] + rect[3] <= row[1] + row[3] + 0.5,
                "{:?} {rect:?} escapes row {row:?}",
                control.key
            );
        }
        for (i, left) in controls.iter().enumerate() {
            for right in &controls[i + 1..] {
                let a = left.rect;
                let b = right.rect;
                let separated = a[0] + a[2] <= b[0] + 0.5
                    || b[0] + b[2] <= a[0] + 0.5
                    || a[1] + a[3] <= b[1] + 0.5
                    || b[1] + b[3] <= a[1] + 0.5;
                assert!(
                    separated,
                    "{:?} {a:?} overlaps {:?} {b:?}",
                    left.key, right.key
                );
            }
        }
    }

    #[test]
    fn people_page_uses_the_shared_shell_header_and_states() {
        let mut rt = fixture(1320.0, 900.0);
        assert_eq!(rt.presented("page-frame").unwrap().0[2], 1040.0);
        assert_eq!(rt.presented("people-title").unwrap().0[3], 32.0);

        rt.update(|s, _| {
            s.people.search = TextEdit::new("no matching fixture person");
            s.people.notice = Some("The fixture edit could not be saved.".into());
            s.edit_busy = true;
        });
        rt.frame(0.0);
        let elements = rt.elements();
        let rect = |text| {
            elements
                .iter()
                .find(|e| e.text.as_deref() == Some(text))
                .unwrap()
                .rect
        };
        let [title, body] = ["No matching people", "Try a different search."].map(rect);
        assert_eq!(title[3], 20.0);
        assert_eq!(
            body[1] - (title[1] + title[3]),
            crate::ui::kit::tokens::Space::X6
        );
        rect("Could not update People");
        rect("The fixture edit could not be saved.");
        rect("Saving changes...");
    }

    #[test]
    fn roster_diagnostic_stays_off_the_people_page() {
        let mut rt = fixture(1320.0, 900.0);
        rt.update(|s, _| {
            s.config.knowledge_base.people_roster_source = "people.md".into();
            s.people.affiliations.notice =
                Some("Could not read the configured Markdown team roster.".into());
        });
        rt.frame(0.0);
        let texts: Vec<_> = rt
            .elements()
            .iter()
            .filter_map(|e| e.text.clone())
            .collect();
        assert!(
            !texts
                .iter()
                .any(|t| t.contains("Could not read the team roster")),
            "roster diagnostic must not appear on the People page"
        );
        assert!(
            rt.state
                .people
                .affiliations
                .notice
                .as_deref()
                .unwrap()
                .contains("Could not read"),
            "diagnostic stays reachable from Settings state"
        );
        assert!(rt.find("people-roster").is_some());
    }

    /// The texts inside a group header, which must be a button.
    fn header_texts(rt: &Runtime<State>, key: &str) -> Vec<String> {
        let elements = rt.elements();
        let header = elements.iter().find(|e| e.key.as_deref() == Some(key));
        let header = header.unwrap_or_else(|| panic!("missing {key}"));
        assert_eq!(header.role, "button", "{key}");
        let prefix = format!("{}/", header.path);
        let inside = elements.iter().filter(|e| e.path.starts_with(&prefix));
        inside.filter_map(|e| e.text.clone()).collect()
    }

    fn press(rt: &mut Runtime<State>, key: &str, action: Key) {
        rt.update(|_, tx| tx.focus(key, true));
        rt.frame(0.2);
        step(rt, action);
    }

    fn step(rt: &mut Runtime<State>, action: Key) {
        rt.key(action.into());
        rt.settle_all();
        rt.frame(0.2);
    }

    fn visible_focus(rt: &Runtime<State>) -> rune::ElementInfo {
        rt.elements()
            .into_iter()
            .find(|e| e.focused && e.focus_visible && e.visible[3] > 0.0)
            .expect("visible keyboard focus")
    }

    #[test]
    fn team_reconcile_keeps_other_grouping_bucket_state() {
        let mut rt = fixture(1320.0, 900.0);
        let ui = &mut rt.state.people;
        ui.visible_per_team.clear();
        ui.folded_teams.clear();
        for key in ["seen-week", "org-name-Alpha", "id-gone"] {
            ui.visible_per_team.insert(key.into(), 25);
            ui.folded_teams.insert(key.into());
        }
        ui.reconcile_team_expansion(&core::Teams::default(), None);
        let kept: Vec<_> = ui.visible_per_team.keys().cloned().collect();
        assert_eq!(kept, ["org-name-Alpha", "seen-week"]);
        assert_eq!(ui.folded_teams.iter().cloned().collect::<Vec<_>>(), kept);
    }

    #[test]
    fn directory_buckets_have_stable_order_and_counts() {
        let rt = fixture(1320.0, 900.0);
        let s = &rt.state;
        let today = chrono::NaiveDate::from_ymd_opt(2026, 12, 19).unwrap();
        let mut people = roster(s);
        people.truncate(6);
        for (i, person) in people.iter_mut().enumerate() {
            person.name = format!("Sample {i}");
            person.company = Some(if i == 0 { "Beta" } else { "Alpha" }.into());
            person.manual_side = i == 1;
            person.side = Some(Side::External);
            person.meetings = [0, 1, 2, 3, 9, 10][i];
            person.last_seen = [None, Some(0), Some(5), Some(6), Some(18), Some(19)][i]
                .map(|days| today - chrono::Duration::days(days));
            person.open = usize::from(i == 0);
        }
        for (choice, _) in Grouping::OPTIONS {
            assert!(buckets(s, choice, [], today).is_empty());
        }
        let check = |choice, expected: &[(&str, usize)]| {
            let groups = buckets(s, choice, &people, today);
            let actual: Vec<_> = groups
                .iter()
                .map(|((_, _, _, key), rows)| (key.as_str(), rows.len()))
                .collect();
            assert_eq!(actual, expected);
        };
        check(
            Grouping::Organization,
            &[
                ("org-name-Alpha", 4),
                ("org-name-Beta", 1),
                ("org-missing", 1),
            ],
        );
        check(
            Grouping::LastSeen,
            &[
                ("seen-week", 2),
                ("seen-month", 2),
                ("seen-earlier", 1),
                ("seen-never", 1),
            ],
        );
        check(Grouping::Tasks, &[("tasks-open", 1), ("tasks-none", 5)]);
        check(
            Grouping::Meetings,
            &[
                ("meetings-10", 1),
                ("meetings-3", 2),
                ("meetings-1", 2),
                ("meetings-none", 1),
            ],
        );
        check(Grouping::None, &[("", 6)]);
    }

    #[test]
    fn directory_toolbar_stays_on_one_line_and_filters_before_grouping() {
        let mut rt = fixture(1320.0, 900.0);
        rt.update(|s, _| s.people.grouping = Grouping::Organization);
        rt.frame(0.2);
        let [tabs, search, group] = ["settings-tabs", "people-search", "people-grouping"]
            .map(|key| rt.presented(key).unwrap().0);
        for rect in [tabs, search] {
            assert!(((rect[1] + rect[3] / 2.0) - (group[1] + group[3] / 2.0)).abs() < 1.0);
        }
        assert!(tabs[0] + tabs[2] <= group[0] && group[0] + group[2] <= search[0]);
        rt.update(|s, _| {
            s.people.grouping = Grouping::Meetings;
            s.people.search = TextEdit::new("Design Person 30");
            s.open_people_tab(0);
        });
        rt.frame(0.2);
        assert_eq!(rt.state.people.grouping, Grouping::Meetings);
        assert_eq!(header_texts(&rt, "people-group-meetings-1"), ["1-2", "1"]);
    }

    #[test]
    fn knowledge_base_alias_counts_once_after_people_navigation() {
        let mut rt = fixture(1320.0, 900.0);
        rt.update(|s, _| {
            s.tasks.teams = core::Teams::default();
            s.people.affiliations = core::people::Affiliations::with_roster(
                &s.config,
                "| Person | Role | Aliases |\n|---|---|---|\n| Avery Reed | Engineer | Avery R |",
            );
            s.meetings[0].summary.people = vec!["Avery Reed".into()];
            s.meetings[1].summary.people = vec!["Avery R".into()];
            s.people.prefs.people_existing_meetings = Some(Default::default());
            s.people.prefs.people_since_ms = Some(0);
            s.people.search = TextEdit::default();
            s.go_meetings();
            s.sidebar_open.set(true);
        });
        rt.settle_all();
        rt.frame(0.2);
        tap(&mut rt, "nav-people");
        let tree = rt.accessibility_tree();
        let descriptions = [
            "settings-tab-3",
            "settings-tab-0",
            "settings-tab-1",
            "settings-tab-4",
        ]
        .map(|id| {
            tree.nodes
                .iter()
                .find(|(_, n)| n.author_id() == Some(id))
                .and_then(|(_, n)| n.description())
        });
        assert_eq!(
            descriptions,
            [
                Some("1 person"),
                Some("1 person"),
                Some("0 people"),
                Some("0 people"),
            ]
        );
        assert!(rt.find("person-avery reed").is_some());
        assert!(rt.find("person-avery r").is_none());
    }

    #[test]
    fn knowledge_base_alias_search_finds_person_and_keeps_alias_company_link() {
        let mut rt = fixture(1320.0, 900.0);
        rt.update(|s, _| {
            s.tasks.teams = core::Teams::default();
            s.people.affiliations = core::people::Affiliations::with_roster(
                &s.config,
                "| Person | Role | Aliases |\n|---|---|---|\n| Avery Reed | Engineer | Avery R / A. Reed |",
            );
            s.meetings[0].summary.people = vec!["Avery Reed".into()];
            s.meetings[1].summary.people = vec!["A. Reed".into()];
            s.people.prefs.people_existing_meetings = Some(Default::default());
            s.people.prefs.people_since_ms = Some(0);
            s.companies.data.catalog.records.insert(
                "north".into(),
                core::companies::Company {
                    id: "north".into(),
                    name: "Northwind".into(),
                    ..Default::default()
                },
            );
            s.companies.data.catalog.records.insert(
                "south".into(),
                core::companies::Company {
                    id: "south".into(),
                    name: "Southwind".into(),
                    ..Default::default()
                },
            );
            s.companies.data.catalog.people.insert(
                core::people::key("Avery R"),
                core::companies::PersonLink {
                    explicitly_unlinked: false,
                    company_id: Some("north".into()),
                    email: None,
                },
            );
        });
        let s = &rt.state;
        let roster = core::people::roster_with_domains(
            &s.meetings,
            &s.tasks.teams,
            &s.tasks.all,
            &s.people.prefs,
            &s.people.affiliations,
            &[],
            |_| Vec::new(),
        );
        let found = filtered_people(s, &roster, EVERYONE, "a. reed");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "Avery Reed");
        assert_eq!(linked_id(s, found[0]).as_deref(), Some("north"));

        rt.update(|s, _| {
            s.companies.data.catalog.people.insert(
                core::people::key("A. Reed"),
                core::companies::PersonLink {
                    explicitly_unlinked: false,
                    company_id: Some("south".into()),
                    email: None,
                },
            );
        });
        assert_eq!(linked_id(&rt.state, found[0]), None);

        rt.update(|s, _| {
            s.companies.data.catalog.people.insert(
                core::people::key("Avery Reed"),
                core::companies::PersonLink {
                    explicitly_unlinked: true,
                    company_id: None,
                    email: None,
                },
            );
        });
        assert_eq!(linked_id(&rt.state, found[0]), None);
    }

    #[test]
    fn person_row_and_menu_use_resolved_alias_email_and_company() {
        let mut rt = fixture(1320.0, 900.0);
        rt.update(|s, _| {
            s.tasks.teams = core::Teams::default();
            s.people.affiliations = core::people::Affiliations::with_roster(
                &s.config,
                "| Person | Role | Aliases |\n|---|---|---|\n| Avery Reed | Engineer | Avery R / A. Reed |",
            );
            s.meetings[0].summary.people = vec!["Avery Reed".into()];
            s.people.prefs.people_existing_meetings = Some(Default::default());
            s.people.prefs.people_since_ms = Some(0);
            let store = core::TaskStore::new(s.store.root.clone());
            store
                .update_org("north", |o| o.name = "Northwind".into())
                .unwrap();
            s.orgs = store.orgs_snapshot().unwrap();
            s.companies.data.catalog.people.insert(
                core::people::key("Avery R"),
                core::companies::PersonLink {
                    explicitly_unlinked: false,
                    company_id: Some("north".into()),
                    email: Some("  avery@north.example  ".into()),
                },
            );
            s.open_people_tab(EVERYONE);
            s.more_menu = Some("person-menu-avery reed".into());
        });
        rt.settle_all();
        rt.frame(0.0);
        let texts: Vec<_> = rt.elements().into_iter().filter_map(|el| el.text).collect();
        assert!(texts.iter().any(|t| t == "Edit email"));
        assert!(texts.iter().any(|t| t == "Copy email"));
        assert!(texts.iter().all(|t| t != "Add email"));

        rt.update(|s, _| {
            s.more_menu = None;
            s.go_home();
            s.companies.open = true;
            s.companies.selected = Some("north".into());
            s.companies.tab = 1;
        });
        rt.settle_all();
        rt.frame(0.0);
        let row_email = rt
            .elements()
            .into_iter()
            .find(|el| el.key.as_deref() == Some("person-email-value-avery reed"))
            .and_then(|el| el.text);
        assert_eq!(row_email.as_deref(), Some("avery@north.example"));

        rt.update(|s, _| {
            s.companies.data.catalog.people.insert(
                core::people::key("A. Reed"),
                core::companies::PersonLink {
                    explicitly_unlinked: false,
                    company_id: None,
                    email: Some("other@north.example".into()),
                },
            );
            s.companies.open = false;
            s.open_people_tab(EVERYONE);
            s.more_menu = Some("person-menu-avery reed".into());
        });
        rt.settle_all();
        rt.frame(0.0);
        let texts: Vec<_> = rt.elements().into_iter().filter_map(|el| el.text).collect();
        assert!(texts.iter().any(|t| t == "Add email"));
        assert!(texts.iter().all(|t| t != "Copy email"));
    }

    #[test]
    fn conflicting_alias_links_hide_fallback_company_name_and_are_not_unlinked() {
        let mut rt = fixture(1320.0, 900.0);
        rt.update(|s, _| {
            s.tasks.teams = core::Teams::default();
            let mut affiliations = core::people::Affiliations::with_roster(
                &s.config,
                "| Person | Role | Aliases |\n|---|---|---|\n| Avery Reed | Engineer | Avery R / A. Reed |",
            );
            affiliations.company = Some("Northwind".into());
            s.people.affiliations = affiliations;
            s.meetings[0].summary.people = vec!["Avery Reed".into()];
            s.people.prefs.people_existing_meetings = Some(Default::default());
            s.people.prefs.people_since_ms = Some(0);
            s.companies.data.catalog.records.insert(
                "north".into(),
                core::companies::Company {
                    id: "north".into(),
                    name: "Northwind".into(),
                    ..Default::default()
                },
            );
            s.companies.data.catalog.people.insert(
                core::people::key("Avery R"),
                core::companies::PersonLink {
                    explicitly_unlinked: false,
                    company_id: Some("a".into()),
                    email: None,
                },
            );
            s.companies.data.catalog.people.insert(
                core::people::key("A. Reed"),
                core::companies::PersonLink {
                    explicitly_unlinked: false,
                    company_id: Some("b".into()),
                    email: None,
                },
            );
            s.companies.data.catalog.people.insert(
                core::people::key("Avery Reed"),
                core::companies::PersonLink {
                    explicitly_unlinked: false,
                    company_id: None,
                    email: Some("avery@north.example".into()),
                },
            );
        });
        let s = &rt.state;
        let roster = core::people::roster_with_domains(
            &s.meetings,
            &s.tasks.teams,
            &s.tasks.all,
            &s.people.prefs,
            &s.people.affiliations,
            &[],
            |_| Vec::new(),
        );
        let person = roster
            .iter()
            .find(|person| person.name == "Avery Reed")
            .unwrap();
        assert_ne!(
            super::super::companies::company_link(s, &person.name),
            core::people::ResolvedName::Value(None)
        );
        assert_eq!(linked_id(s, person), None);
        assert_eq!(legacy_company(s, person).map(|c| c.name.as_str()), None);
        assert_eq!(company_name(s, person), None);
    }

    #[test]
    fn alias_link_to_legacy_only_company_shows_on_canonical_person() {
        let mut rt = fixture(1320.0, 900.0);
        rt.update(|s, _| {
            s.tasks.teams = core::Teams::default();
            s.people.affiliations = core::people::Affiliations::with_roster(
                &s.config,
                "| Person | Role | Aliases |\n|---|---|---|\n| Avery Reed | Engineer | Avery R |",
            );
            s.meetings[0].summary.people = vec!["Avery Reed".into()];
            s.people.prefs.people_existing_meetings = Some(Default::default());
            s.people.prefs.people_since_ms = Some(0);
            s.companies.data.catalog.records.insert(
                "legacy-north".into(),
                core::companies::Company {
                    id: "legacy-north".into(),
                    name: "Northwind".into(),
                    ..Default::default()
                },
            );
            s.companies.data.catalog.people.insert(
                core::people::key("Avery R"),
                core::companies::PersonLink {
                    explicitly_unlinked: false,
                    company_id: Some("legacy-north".into()),
                    email: None,
                },
            );
        });
        let s = &rt.state;
        let roster = core::people::roster_with_domains(
            &s.meetings,
            &s.tasks.teams,
            &s.tasks.all,
            &s.people.prefs,
            &s.people.affiliations,
            &[],
            |_| Vec::new(),
        );
        let person = roster
            .iter()
            .find(|person| person.name == "Avery Reed")
            .unwrap();
        assert_eq!(
            legacy_company(s, person).map(|c| c.name.as_str()),
            Some("Northwind")
        );
        assert_eq!(company_name(s, person), Some("Northwind"));
    }

    #[test]
    fn people_tabs_and_grouping_are_reachable_from_navigation() {
        use crate::ui::isolated_process;
        let name = "ui::people::tests::people_tabs_and_grouping_are_reachable_from_navigation";
        if isolated_process::run("SIDENOTE_PEOPLE_LIST_TEST", name, |_| {}) {
            return;
        }
        let mut rt = fixture(1320.0, 1200.0);
        rt.on_key = Some(crate::ui::on_key);
        rt.set_tab_visits_controls(true);
        rt.update(|s, _| {
            s.go_meetings();
            s.sidebar_open.set(true);
        });
        rt.settle_all();
        rt.frame(0.2);
        tap(&mut rt, "nav-people");
        let focus = |rt: &Runtime<State>, label| {
            assert_eq!(visible_focus(rt).label.as_deref(), Some(label));
        };
        press(&mut rt, "settings-tab-0", Key::Left);
        focus(&rt, "Everyone");
        assert_eq!(rt.state.people.tab, EVERYONE);
        let tree = rt.accessibility_tree();
        let descriptions = [
            "settings-tab-3",
            "settings-tab-0",
            "settings-tab-1",
            "settings-tab-4",
        ]
        .map(|id| {
            tree.nodes
                .iter()
                .find(|(_, n)| n.author_id() == Some(id))
                .and_then(|(_, n)| n.description())
        });
        assert_eq!(
            descriptions,
            [
                Some("42 people"),
                Some("41 people"),
                Some("0 people"),
                Some("0 people"),
            ]
        );
        for id in ["person-delivery person 00", "person-tamsin vale"] {
            assert!(rt.find(id).is_some());
        }
        let elements = rt.elements();
        for text in [
            "42 people · 6 teams · grouped by team",
            "PERSON",
            "LAST",
            "MTGS",
            "TASKS",
            "DELIVERY",
            "DESIGN",
            "Unassigned (no team)",
        ] {
            assert!(
                elements.iter().any(|e| e.text.as_deref() == Some(text)),
                "missing {text}"
            );
        }
        let mtgs_header = elements
            .iter()
            .find(|e| e.text.as_deref() == Some("MTGS"))
            .expect("MTGS column header");
        assert_eq!(mtgs_header.label.as_deref(), Some("Meetings"));
        assert_eq!(mtgs_header.help.as_deref(), Some("Meetings"));
        let tasks_header = elements
            .iter()
            .find(|e| e.text.as_deref() == Some("TASKS"))
            .expect("TASKS column header");
        assert_eq!(tasks_header.help.as_deref(), Some("Open tasks"));
        step(&mut rt, Key::Right);
        focus(&rt, "Our team");
        assert!(rt.find("person-tamsin vale").is_none());
        step(&mut rt, Key::Right);
        focus(&rt, "External");
        assert!(rt.find("person-delivery person 00").is_none());
        press(&mut rt, "settings-tab-3", Key::Text(" ".into()));
        assert_eq!(rt.state.people.tab, EVERYONE);
        step(&mut rt, Key::Tab);
        focus(&rt, "Group: Team");
        step(&mut rt, Key::Tab);
        focus(&rt, "Search people");
        rt.update(|_, tx| tx.focus("people-grouping", true));
        settle(&mut rt);
        let checked = |rt: &Runtime<State>, id: &str| {
            rt.accessibility_tree()
                .nodes
                .iter()
                .find(|(_, node)| node.author_id() == Some(id))
                .and_then(|(_, node)| node.toggled())
        };
        use rune::rune_a11y::Toggled;
        step(&mut rt, Key::Enter);
        assert_eq!(checked(&rt, "people-choice-Team"), Some(Toggled::True));
        assert_eq!(checked(&rt, "people-choice-None"), Some(Toggled::False));
        step(&mut rt, Key::End);
        step(&mut rt, Key::Enter);
        focus(&rt, "Group: None");
        assert!(rt.find("people-group-id-0").is_none());
        assert!(rt.find("people-more-").is_some());
        for id in ["person-delivery person 00", "person-design person 00"] {
            assert!(rt.find(id).is_some());
        }
        assert_eq!(rt.state.people.grouping, Grouping::None);
        crate::ui::people::tap_menu_item(&mut rt, "people-companies");
        assert!(rt.state.companies.open);
        step(&mut rt, Key::Escape);
        assert!(rt.find("people-roster").is_some());
        assert_eq!(rt.state.people.tab, EVERYONE);
        let prefs = core::UiPrefs::load(&rt.state.store.root);
        assert_eq!(prefs.settings_tabs.get("People"), Some(&EVERYONE));
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn people_management_menu_supports_keyboard_and_returns_focus() {
        let mut rt = fixture(1320.0, 900.0);
        rt.on_key = Some(crate::ui::on_key);
        rt.set_tab_visits_controls(true);
        for open in [true, false] {
            press(&mut rt, "people-grouping", Key::Enter);
            step(&mut rt, Key::Home);
            assert_eq!(visible_focus(&rt).label.as_deref(), Some("Teams"));
            step(&mut rt, Key::Enter);
            assert_eq!(rt.find("team-add").is_some(), open);
            assert!(fixture::focused(&rt, "people-grouping"));
        }
        step(&mut rt, Key::Enter);
        step(&mut rt, Key::Home);
        step(&mut rt, Key::Down);
        assert_eq!(visible_focus(&rt).label.as_deref(), Some("All companies"));
        step(&mut rt, Key::Enter);
        assert!(rt.state.companies.open);
        assert!(rt.find("companies-title").is_some());
    }

    #[test]
    fn people_group_by_resolved_team_with_unassigned_and_stable_keys() {
        for (width, height) in [(1320.0, 900.0), (390.0, 600.0)] {
            let mut rt = fixture(width, height);
            let headers: Vec<_> = rt
                .elements()
                .into_iter()
                .filter(|e| {
                    e.key
                        .as_deref()
                        .is_some_and(|key| key.starts_with("people-group-"))
                })
                .collect();
            assert_eq!(headers.len(), 6);
            assert_eq!(headers[0].key.as_deref(), Some("people-group-id-1"));
            assert_eq!(headers[0].role, "button");
            assert_eq!(
                header_texts(&rt, "people-group-id-1"),
                vec!["DELIVERY".to_string(), "2".to_string()]
            );
            assert_eq!(headers[5].key.as_deref(), Some("people-group-name-support"));
            assert!(
                headers
                    .iter()
                    .all(|e| e.rect[0] >= 0.0 && e.rect[0] + e.rect[2] <= width)
            );
            assert!(rt.find("team-add").is_none());
            crate::ui::people::tap_menu_item(&mut rt, "people-teams");
            assert!(rt.find("team-add").is_some());
            rt.update(|s, _| {
                s.tasks.teams.teams[0].name = "Research".into();
                s.people.search = TextEdit::new("Design Person 30");
            });
            rt.frame(0.2);
            assert!(rt.find("people-group-id-0").is_some());
            rt.update(|s, _| {
                s.people
                    .prefs
                    .people_sides
                    .insert("tamsin vale".into(), Side::External);
                s.people.search = TextEdit::default();
                s.open_people_tab(1);
            });
            rt.frame(0.2);
            assert!(rt.find("people-group-unassigned").is_some());
            assert!(rt.find("person-tamsin vale").is_some());
        }
    }

    #[test]
    fn external_people_without_a_team_use_the_tab_label() {
        let mut rt = fixture(1320.0, 900.0);
        rt.update(|s, _| {
            s.people
                .prefs
                .people_sides
                .insert("tamsin vale".into(), Side::External);
            s.open_people_tab(1);
        });
        settle(&mut rt);
        let heading = header_texts(&rt, "people-group-unassigned");
        assert_eq!(heading[0], "External");
        assert!(rt.find("person-tamsin vale").is_some());
    }

    #[test]
    fn people_distinguish_unassigned_team_from_no_team() {
        let mut rt = fixture(1320.0, 900.0);
        rt.update(|s, _| {
            s.people
                .prefs
                .people_sides
                .insert("tamsin vale".into(), Side::OurTeam);
        });
        for (name, heading, count) in [
            ("Unassigned", "Unassigned", "2"),
            ("Unassigned (no team)", "Team: Unassigned (no team)", "2"),
            ("UNASSIGNED (NO TEAM)", "Team: UNASSIGNED (NO TEAM)", "2"),
        ] {
            rt.update(|s, _| s.tasks.teams.teams[5].name = name.into());
            rt.frame(0.2);
            let named = format!("people-group-name-{}", name.to_lowercase());
            for (key, texts) in [
                (&*named, [heading, count]),
                ("people-group-unassigned", ["Unassigned (no team)", "1"]),
            ] {
                assert_eq!(
                    header_texts(&rt, key),
                    if key == "people-group-unassigned" {
                        texts.map(str::to_owned)
                    } else {
                        texts.map(str::to_uppercase)
                    },
                    "{key}"
                );
            }
        }
    }

    #[test]
    fn people_list_groups_by_team_with_flat_rows_and_show_more() {
        let rt = fixture(1320.0, 900.0);
        let elements = rt.elements();
        // Benchmark people-tp: team headers with a count, plain 36px rows, no cards.
        assert!(
            !elements.iter().any(|e| e
                .key
                .as_deref()
                .is_some_and(|k| k.starts_with("people-card-"))),
            "list rows are flat, not in cards"
        );
        for (key, name, count) in [
            ("people-group-id-1", "Delivery", "2"),
            ("people-group-id-0", "Design", "31"),
        ] {
            assert_eq!(
                header_texts(&rt, key),
                [name, count].map(str::to_uppercase),
                "{key}"
            );
        }
        assert!(rt.find("person-delivery person 00").is_some());
        // The 31st Design row waits behind the group's show-more control.
        assert!(rt.find("person-design person 30").is_none());
        assert!(rt.find("people-more-id-0").is_some());
        let row = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("person-design person 01"))
            .unwrap();
        assert_eq!(row.rect[3], 36.0);
    }

    #[test]
    fn roster_highlights_fit_inside_the_page_at_both_widths() {
        for width in [390.0, 1280.0] {
            let rt = fixture(width, 900.0);
            let warnings = rt.overflow_warnings();
            assert!(warnings.is_empty(), "{width} {warnings:?}");
        }
    }

    #[test]
    fn people_title_tabs_first_avatar_share_left_edge_and_rows_touch() {
        let rt = fixture(1320.0, 900.0);
        let rect = |key: &str| rt.presented(key).unwrap().0;
        let title_x = rect("people-title")[0];
        assert_eq!(rect("settings-tab-3")[0], title_x);
        let elements = rt.elements();
        let row = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("person-delivery person 00"))
            .unwrap();
        assert_eq!(row.rect[0], title_x - 10.0);
        assert_eq!(row.rect[2], rect("people-roster")[2] + 20.0);
        let prefix = format!("{}/", row.path);
        let avatar = elements
            .iter()
            .find(|e| e.path.starts_with(&prefix) && e.rect[2] == 24.0 && e.rect[3] == 24.0)
            .expect("first avatar");
        assert_eq!(avatar.rect[0], title_x);
        let avatar_prefix = format!("{}/", avatar.path);
        assert!(elements.iter().any(|e| {
            !e.exiting && e.path.starts_with(&avatar_prefix) && e.text.as_deref() == Some("D")
        }));
        let first = rect("person-delivery person 00");
        let second = rect("person-delivery person 01");
        assert_eq!(first[3], 36.0);
        assert_eq!(second[1] - first[1], 36.0);
        assert_eq!(second[1], first[1] + first[3]);
    }

    #[test]
    fn people_team_folds_by_click_and_keyboard_and_search_shows_matches() {
        let mut rt = fixture(1320.0, 1200.0);
        let group = "people-group-id-1";
        let row = "person-delivery person 00";
        assert!(rt.find(row).is_some());
        tap(&mut rt, group);
        assert!(rt.find(row).is_none());
        let heading = |rt: &Runtime<State>| {
            rt.elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(group))
                .unwrap()
        };
        assert_eq!(heading(&rt).expanded, Some(false));
        assert_eq!(heading(&rt).label.as_deref(), Some("Delivery, 2 people"));
        press(&mut rt, group, Key::Text(" ".into()));
        assert!(rt.find(row).is_some());
        assert_eq!(heading(&rt).expanded, Some(true));
        press(&mut rt, group, Key::Enter);
        assert!(rt.find(row).is_none());
        rt.update(|s, _| s.people.search = TextEdit::new("Delivery Person 01"));
        rt.frame(0.2);
        assert!(rt.find("person-delivery person 01").is_some());
        assert_eq!(heading(&rt).expanded, Some(true));
        rt.update(|s, _| s.people.search = TextEdit::default());
        rt.frame(0.2);
        assert!(rt.find(row).is_none());
    }

    #[test]
    fn people_long_name_elides_and_nothing_exceeds_the_phone_page() {
        let mut rt = fixture(360.0, 900.0);
        let long_name = "Alexandrina Featherstonehaugh Longname Person";
        rt.update(|s, _| {
            s.meetings[0].summary.people.push(long_name.into());
            s.people.search = TextEdit::new(long_name);
            s.open_people_tab(EVERYONE);
        });
        rt.frame(0.2);
        let id = core::people::key(long_name);
        let row_key = format!("person-{id}");
        let name_key = format!("person-open-{id}");
        assert!(rt.find(&row_key).is_some());
        let elements = rt.elements();
        let name = elements
            .iter()
            .find(|e| e.key.as_deref() == Some(name_key.as_str()))
            .unwrap();
        assert_eq!(name.help.as_deref(), Some(long_name));
        let row = elements
            .iter()
            .find(|e| e.key.as_deref() == Some(row_key.as_str()))
            .unwrap();
        assert!(name.rect[0] + name.rect[2] <= row.rect[0] + row.rect[2]);
        for element in &elements {
            assert!(
                element.rect[0] >= 0.0 && element.rect[0] + element.rect[2] <= 360.5,
                "{:?} {:?}",
                element.key,
                element.rect
            );
        }
    }

    #[test]
    fn wide_rows_center_cells_on_the_name_block() {
        let rt = fixture(1320.0, 900.0);
        let centre = |rect: [f32; 4]| rect[1] + rect[3] / 2.0;
        for (id, meetings) in [("design person 00", "2"), ("design person 01", "1")] {
            let row_key = format!("person-{id}");
            let row = rt.presented(&row_key).unwrap().0;
            let row_centre = centre(row);
            for key in [format!("person-last-{id}"), format!("person-more-{id}")] {
                let cell_centre = centre(rt.presented(&key).unwrap().0);
                assert!(
                    (cell_centre - row_centre).abs() <= 1.0,
                    "{key} centre {cell_centre} row centre {row_centre}"
                );
            }
            let elements = rt.elements();
            let row_el = elements
                .iter()
                .find(|e| e.key.as_deref() == Some(row_key.as_str()))
                .unwrap();
            let prefix = format!("{}/", row_el.path);
            for text in [meetings, "\u{b7}"] {
                let cell = elements
                    .iter()
                    .find(|e| e.path.starts_with(&prefix) && e.text.as_deref() == Some(text))
                    .unwrap_or_else(|| panic!("missing {text} in {id}"));
                assert!(
                    (centre(cell.rect) - row_centre).abs() <= 1.0,
                    "{text} centre {} row centre {row_centre}",
                    centre(cell.rect)
                );
            }
        }
    }

    #[test]
    fn phone_meta_aligns_with_name_and_uses_one_meeting() {
        let rt = fixture(360.0, 900.0);
        let elements = rt.elements();
        let find = |key: &str| {
            elements
                .iter()
                .find(|e| e.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("missing {key}"))
        };
        let row = find("person-design person 01");
        let prefix = format!("{}/", row.path);
        let meta = elements
            .iter()
            .find(|e| {
                e.path.starts_with(&prefix)
                    && e.text
                        .as_deref()
                        .is_some_and(|text| text.starts_with("1 meeting \u{b7}"))
            })
            .expect("phone meta line");
        assert!(
            !meta.text.as_deref().unwrap().contains("0 open"),
            "meta line omits a zero open count: {}",
            meta.text.as_deref().unwrap()
        );
        let name = find("person-open-design person 01");
        let meta_x = meta.rect[0] + meta.inset[0];
        let name_x = name.rect[0] + name.inset[0];
        assert!(
            (meta_x - name_x).abs() <= 0.5,
            "meta x {meta_x} name x {name_x}"
        );
    }

    #[test]
    fn people_empty_states_name_the_active_filter() {
        let mut rt = fixture(1320.0, 900.0);
        rt.update(|s, _| s.people.search = TextEdit::new("no matching fixture person"));
        rt.frame(0.2);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("No matching people"))
        );
        rt.update(|s, _| {
            s.meetings.clear();
            s.people.search = TextEdit::default();
        });
        for (tab, expected) in [
            (0, "No teammates yet"),
            (1, "No external people yet"),
            (EVERYONE, "No people yet"),
        ] {
            rt.update(|s, _| s.open_people_tab(tab));
            rt.frame(0.2);
            assert!(
                rt.elements()
                    .iter()
                    .any(|e| e.text.as_deref() == Some(expected)),
                "{expected}"
            );
        }
    }

    #[test]
    fn people_search_expands_matches_and_show_more_counts_exactly() {
        let more = "people-more-id-0";
        let check = |rt: &Runtime<State>, label| {
            let button = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(more))
                .unwrap();
            assert_eq!(button.role, "button");
            assert_eq!(button.label.as_deref(), Some(label));
            let dark = rt
                .state
                .theme_mode
                .is_dark(rune::Env::default().system_dark);
            let p = crate::ui::page_palette(&rt.state, dark);
            let prefix = format!("{}/", button.path);
            assert!(rt.elements().iter().any(|e| {
                !e.exiting
                    && e.path.starts_with(&prefix)
                    && e.text.as_deref() == Some(label)
                    && e.text_color == Some(p.link.unwrap_or(p.ink))
            }));
            assert_eq!(button.rect[3], 30.0);
            assert!(button.rect[2] < Size::SEARCH_W);
        };
        for (width, tab) in [(1320.0, 0), (1320.0, 1), (390.0, 0)] {
            let mut rt = fixture(width, 3000.0);
            rt.set_tab_visits_controls(true);
            if tab == 1 {
                rt.update(|s, _| {
                    let members = &s.tasks.teams.teams[0].members;
                    s.people.prefs.people_sides.extend(
                        members
                            .iter()
                            .map(|name| (core::people::key(name), Side::External)),
                    );
                    s.open_people_tab(1);
                });
                rt.frame(0.2);
            }
            let expand = |rt: &mut Runtime<State>, index| {
                let key = format!("person-design person {index}");
                press(rt, more, Key::Text(" ".into()));
                let elements = rt.elements();
                let row = elements
                    .iter()
                    .find(|e| e.key.as_deref() == Some(&key))
                    .expect("Space mounted the first new row");
                let prefix = format!("{}/", row.path);
                let first = elements
                    .iter()
                    .find(|e| e.focusable && !e.inert && e.path.starts_with(&prefix))
                    .unwrap();
                assert_eq!(
                    visible_focus(rt).path,
                    first.path,
                    "focus after mounting {key}"
                );
                let opener = format!("person-open-design person {index}");
                assert_eq!(first.key.as_deref(), Some(opener.as_str()));
                rt.key(Key::Tab.into());
                rt.frame(0.2);
                let next = visible_focus(rt);
                let more_key = format!("person-more-design person {index}");
                assert_eq!(next.key.as_deref(), Some(more_key.as_str()));
                assert!(next.path.starts_with(&prefix));
                for key in [Key::Enter, Key::Home, Key::Down, Key::Down] {
                    step(rt, key);
                }
                assert_eq!(visible_focus(rt).label.as_deref(), Some("Set as Our team"));
                step(rt, Key::Escape);
            };
            check(&rt, "Show 15 more");
            assert!(rt.find("person-design person 10").is_none());
            expand(&mut rt, 10);
            check(&rt, "Show 6 more");
            assert!(rt.find("person-design person 24").is_some());
            assert!(rt.find("person-design person 25").is_none());
            rt.update(|s, _| s.people.search = TextEdit::new("Design Person"));
            rt.frame(0.2);
            assert!(rt.find("person-design person 30").is_some());
            assert!(rt.find(more).is_none());
            rt.update(|s, _| s.people.search = TextEdit::default());
            rt.frame(0.2);
            check(&rt, "Show 6 more");
            expand(&mut rt, 25);
            assert!(rt.find("person-design person 30").is_some());
            assert!(rt.find(more).is_none());
        }
        let mut rt = fixture(1320.0, 3000.0);
        press(&mut rt, more, Key::Enter);
        assert!(rt.find("person-design person 10").is_some());
    }

    fn next_event(s: &State, deadline: Instant) -> Event {
        let time_left = deadline.saturating_duration_since(Instant::now());
        s.events_rx.recv_timeout(time_left).expect("team work hung")
    }

    fn finish_work(rt: &mut Runtime<State>, action: impl FnOnce(&mut State, Instant)) {
        rt.update(|s, _| {
            let deadline = Instant::now() + Duration::from_secs(60);
            action(s, deadline);
            while s.edit_busy || s.areas.refresh_pending {
                let event = next_event(s, deadline);
                s.apply_event(event);
            }
        });
        rt.frame(0.2);
    }

    fn refresh_teams(rt: &mut Runtime<State>, teams: &core::Teams) {
        finish_work(rt, |s, _| {
            s.tasks.store.save_teams(teams).unwrap();
            s.refresh_areas();
        });
    }

    fn team_store_fixture() -> (tempfile::TempDir, Runtime<State>) {
        let root = tempfile::tempdir().unwrap();
        let mut rt = fixture(1320.0, 3000.0);
        rt.update(|s, _| s.tasks.store = core::TaskStore::new(root.path().to_path_buf()));
        (root, rt)
    }

    fn edit_team(
        rt: &mut Runtime<State>,
        original: Option<core::Team>,
        replacement: Option<core::Team>,
    ) {
        finish_work(rt, |s, deadline| {
            let rename = matches!((&original, &replacement), (Some(_), Some(_)));
            s.publish_edit(Job::TeamEdit {
                store: s.tasks.store.clone(),
                original,
                replacement,
            });
            if rename {
                // Let refresh observe the saved rename before the editor completion does.
                let saved = loop {
                    let event = next_event(s, deadline);
                    if matches!(event, Event::Edited(_)) {
                        break event;
                    }
                    s.apply_event(event);
                };
                s.refresh_areas();
                while s.areas.refresh_pending {
                    let event = next_event(s, deadline);
                    s.apply_event(event);
                }
                assert_eq!(s.tasks.teams.teams[0].name, "Research");
                s.apply_event(saved);
            }
        });
        assert_eq!(rt.state.tasks.teams_notice.as_deref(), Some("Teams saved"));
    }

    fn legacy_team_fixture() -> (tempfile::TempDir, Runtime<State>, core::Team, core::Team) {
        let (root, mut rt) = team_store_fixture();
        let mut teams = rt.state.tasks.teams.clone();
        teams.teams[0].id.clear();
        refresh_teams(&mut rt, &teams);
        let original = rt.state.tasks.teams.teams[0].clone();
        let mut renamed = original.clone();
        renamed.name = "Research".into();
        (root, rt, original, renamed)
    }

    #[test]
    fn people_rename_keeps_a_folded_team_folded_without_a_visible_limit() {
        let (_root, mut rt, original, renamed) = legacy_team_fixture();
        tap(&mut rt, "people-group-name-design");
        assert!(rt.state.people.folded_teams.contains("name-design"));
        assert!(!rt.state.people.visible_per_team.contains_key("name-design"));
        edit_team(&mut rt, Some(original), Some(renamed.clone()));
        assert_eq!(
            rt.state.people.folded_teams.iter().collect::<Vec<_>>(),
            ["name-research"]
        );
        assert!(rt.find("person-design person 00").is_none());
        edit_team(&mut rt, Some(renamed.clone()), None);
        edit_team(&mut rt, None, Some(renamed));
        assert!(rt.state.people.folded_teams.is_empty());
        assert!(rt.find("person-design person 00").is_some());
    }

    #[test]
    fn people_rename_keeps_a_folded_team_folded_with_a_visible_limit() {
        let (_root, mut rt, original, renamed) = legacy_team_fixture();
        tap(&mut rt, "people-more-name-design");
        tap(&mut rt, "people-group-name-design");
        edit_team(&mut rt, Some(original), Some(renamed.clone()));
        assert!(rt.state.people.folded_teams.contains("name-research"));
        assert!(
            rt.state
                .people
                .visible_per_team
                .contains_key("name-research")
        );
        assert!(!rt.state.people.folded_teams.contains("name-design"));
        edit_team(&mut rt, Some(renamed.clone()), None);
        edit_team(&mut rt, None, Some(renamed));
        assert!(rt.state.people.folded_teams.is_empty());
        assert!(rt.state.people.visible_per_team.is_empty());
    }

    #[test]
    fn people_expansion_follows_saved_legacy_rename_and_resets_after_recreation() {
        let (_root, mut rt) = team_store_fixture();
        let mut teams = rt.state.tasks.teams.clone();
        teams.teams[0].id.clear();
        refresh_teams(&mut rt, &teams);
        tap(&mut rt, "people-more-name-design");
        assert!(rt.find("person-design person 24").is_some());
        let original = rt.state.tasks.teams.teams[0].clone();
        let mut renamed = original.clone();
        renamed.name = "Research".into();
        edit_team(&mut rt, Some(original), Some(renamed.clone()));
        assert!(rt.find("people-more-name-research").is_some());
        assert!(rt.find("person-design person 24").is_some());
        edit_team(&mut rt, Some(renamed.clone()), None);
        assert!(rt.find("people-group-name-research").is_none());
        edit_team(&mut rt, None, Some(renamed));
        assert!(rt.find("person-design person 09").is_some());
        assert!(rt.find("person-design person 10").is_none());
    }

    #[test]
    fn people_refresh_forgets_expansion_for_a_deleted_team() {
        let (_root, mut rt) = team_store_fixture();
        let teams = rt.state.tasks.teams.clone();
        refresh_teams(&mut rt, &teams);
        tap(&mut rt, "people-more-id-0");
        assert!(rt.find("person-design person 24").is_some());
        let mut deleted = teams.clone();
        deleted.teams.remove(0);
        refresh_teams(&mut rt, &deleted);
        assert!(rt.find("people-group-id-0").is_none());
        assert!(!rt.state.people.visible_per_team.contains_key("id-0"));
        refresh_teams(&mut rt, &teams);
        assert!(rt.find("person-design person 09").is_some());
        assert!(rt.find("person-design person 10").is_none());
    }

    #[test]
    fn people_refresh_keeps_expansion_after_a_failed_teams_read() {
        let (root, mut rt) = team_store_fixture();
        let teams = rt.state.tasks.teams.clone();
        refresh_teams(&mut rt, &teams);
        tap(&mut rt, "people-more-id-0");
        assert!(rt.find("person-design person 24").is_some());

        std::fs::write(root.path().join("teams.json"), b"{").unwrap();
        assert!(rt.state.tasks.store.load_teams().is_err());
        finish_work(&mut rt, |s, _| s.refresh_areas());
        assert!(rt.find("people-group-id-0").is_none());

        refresh_teams(&mut rt, &teams);
        assert!(
            rt.find("person-design person 24").is_some(),
            "Design should retain its expansion after a failed teams read"
        );
    }

    #[test]
    fn people_grouping_preserves_manual_side_alias_and_history_rules() {
        let mut rt = fixture(1320.0, 900.0);
        rt.update(|s, _| {
            s.people
                .prefs
                .people_sides
                .insert("design person 00".into(), Side::External);
            s.people.search = TextEdit::new("Grove Short");
        });
        rt.frame(0.2);
        assert!(rt.find("person-design person 00").is_none());
        rt.update(|s, _| s.open_people_tab(1));
        rt.frame(0.2);
        assert!(rt.find("people-group-id-0").is_some());
        assert!(rt.find("person-design person 00").is_some());
        assert!(rt.find("person-grove short").is_none());
        assert!(rt.elements().iter().any(|e| e.text.as_deref() == Some("2")));
        rt.update(|s, _| s.people.search = TextEdit::new("Earlier Only"));
        rt.frame(0.2);
        assert!(rt.find("person-earlier only").is_none());
        assert!(rt.find("people-group-unassigned").is_none());
    }

    #[test]
    fn company_breadcrumb_opens_external_tab_after_our_team() {
        let mut rt = fixture(1320.0, 900.0);
        rt.update(|s, _| {
            let mut orgs = core::orgs::OrgsSnapshot::default();
            orgs.orgs.insert(
                "acme".into(),
                meetings_domain::entity::Register::new(
                    meetings_domain::PERSONAL_WORKSPACE_ID,
                    core::orgs::Organization {
                        name: "Acme".into(),
                        ..Default::default()
                    },
                ),
            );
            s.orgs = std::sync::Arc::new(orgs);
            s.open_people_tab(0);
            s.open_company(Some("acme".into()));
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.state.companies.open);
        tap(&mut rt, "company-breadcrumb-parent");
        assert!(!rt.state.companies.open);
        assert_eq!(rt.state.view, tasks::View::People);
        assert_eq!(rt.state.people.tab, 1);
    }

    #[test]
    fn people_header_totals_follow_search_filter() {
        let mut rt = fixture(1320.0, 900.0);
        rt.update(|s, _| s.open_people_tab(EVERYONE));
        rt.frame(0.0);
        let shows = |rt: &Runtime<State>, text| {
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some(text))
        };
        assert!(shows(&rt, "42 people · 6 teams · grouped by team"));

        rt.update(|s, _| s.people.search = TextEdit::new("Design Person 30"));
        rt.frame(0.0);
        assert!(shows(&rt, "1 person · 1 team · grouped by team"));
        assert!(!shows(&rt, "42 people · 6 teams · grouped by team"));

        rt.update(|s, _| s.people.search = TextEdit::new("No Such Person"));
        rt.frame(0.0);
        assert!(shows(&rt, "0 people · grouped by team"));
    }

    #[test]
    fn people_search_ignores_extra_spaces() {
        let mut rt = fixture(1320.0, 900.0);
        rt.update(|s, _| {
            for meeting in &mut s.meetings {
                meeting.summary.people.push("Quill  Marsh".into());
            }
            s.open_people_tab(EVERYONE);
        });
        let shown = |rt: &Runtime<State>, key: &str| {
            rt.elements()
                .iter()
                .any(|e| !e.exiting && e.key.as_deref() == Some(key))
        };
        for (typed, person, all) in [
            (" tamsin", "tamsin vale", false),
            ("tamsin  vale", "tamsin vale", false),
            ("quill marsh", "quill marsh", false),
            ("Quill   Marsh", "quill marsh", false),
            ("   ", "quill marsh", true),
        ] {
            rt.update(|s, _| s.people.search = TextEdit::new(typed));
            rt.settle_all();
            rt.frame(0.0);
            assert!(shown(&rt, &format!("person-{person}")), "{typed:?}");
            assert_eq!(shown(&rt, "person-design person 00"), all, "{typed:?}");
            let total = if all { "43 people" } else { "1 person" };
            assert!(
                rt.elements()
                    .iter()
                    .any(|e| e.text.as_deref().is_some_and(|t| t.starts_with(total))),
                "{typed:?}"
            );
        }
        rt.update(|s, _| {
            s.meetings.clear();
            s.open_people_tab(EVERYONE);
            s.people.search = TextEdit::new("   ");
        });
        rt.settle_all();
        rt.frame(0.0);
        let says = |text: &str| {
            rt.elements()
                .iter()
                .any(|e| !e.exiting && e.text.as_deref() == Some(text))
        };
        assert!(says("No people yet") && !says("No matching people"));
    }

    #[test]
    fn people_header_fits_and_the_only_new_note_reports_listener_status() {
        use rune::{Key, KeyEvent, Mods};
        use sidenote::core::ThemeMode;
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let mut desktop = None;
            for width in [1320.0, 1280.0, 390.0, 360.0] {
                let mut rt = fixture(width, 900.0);
                rt.update(|s, _| {
                    s.theme_mode = mode;
                    s.narrow.set(width < 600.0);
                    s.app_w.set(width);
                });
                rt.settle_all();
                rt.frame(0.0);
                let matches = rt
                    .elements()
                    .into_iter()
                    .filter(|e| {
                        e.role == "button"
                            && e.label
                                .as_deref()
                                .is_some_and(|label| label.starts_with("New note"))
                    })
                    .count();
                assert_eq!(matches, 1, "mode={mode:?} width={width}");
                let btn = rt.presented(nav::TITLEBAR_NEW_MEETING).unwrap().0;
                assert!(btn[2] > 0.0 && btn[3] > 0.0);
                assert!(btn[0] + btn[2] <= width + 0.5);
                let keys = [
                    "people-title",
                    "people-meta",
                    "settings-tab-3",
                    "settings-tab-0",
                    "settings-tab-1",
                    "settings-tab-4",
                    "people-grouping",
                    "people-search",
                ];
                let sizes = keys.map(|key| {
                    let [_, _, w, h] = rt.presented(key).unwrap().0;
                    [w.round(), h.round()]
                });
                assert_eq!(*desktop.get_or_insert(sizes), sizes, "header at {width}");
                for key in keys {
                    let [x, y, w, h] = rt.presented(key).unwrap().0;
                    assert!(
                        x >= 0.0
                            && x + w <= width + 0.5
                            && w > 0.0
                            && h > 0.0
                            && y >= btn[1] + btn[3] - 0.5,
                        "{key} at {width}"
                    );
                }
                assert_eq!(rt.presented("people-search").unwrap().0[2], 170.0);
            }
        }
        for trigger in [None, Some(Key::Enter), Some(Key::Text(" ".into()))] {
            let mut rt = fixture(1280.0, 900.0);
            rt.update(|s, _| {
                crate::ui::updates::settings_fixture(s);
                s.listener_probed(
                    Some(sidenote::updates::ListenerStatus {
                        ready: false,
                        preparing: true,
                        error: None,
                    }),
                    None,
                );
            });
            rt.settle_all();
            rt.frame(0.0);
            match trigger {
                None => tap(&mut rt, nav::TITLEBAR_NEW_MEETING),
                Some(ref k) => {
                    rt.update(|_, tx| tx.focus(nav::TITLEBAR_NEW_MEETING, true));
                    rt.key(KeyEvent {
                        key: k.clone(),
                        mods: Mods::default(),
                    });
                    rt.settle_all();
                    rt.frame(0.0);
                }
            }
            assert!(rt.state.more_menu.is_none());
            assert!(rt.find("notes-new-actions-menu").is_none());
            assert_eq!(
                rt.elements()
                    .iter()
                    .filter(|e| e.text.as_deref() == Some("Checking the meeting listener"))
                    .count(),
                1,
                "trigger={trigger:?}"
            );
            assert!(!rt.state.hex_record_busy() && !rt.state.on_live());
        }
    }
}
