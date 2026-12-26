//! The left sidebar and the top-right actions.
//!
//! The sidebar holds places and project filters, with one profile button at its foot.
//! It folds to a recording rail during a call and hides fully otherwise.
//! Lucide entries live in icons.rs; the app mark keeps its original colours.
use super::{
    State, hex, icons,
    kit::{motion, tokens::Motion},
    roles,
    tasks::View,
    theme::Palette,
    widgets::{dot, menu_row, menu_separator, menu_surface, menu_trigger, pressable},
};
use chrono::{DateTime, Local};
use rune::{Color, El, GesturePhase, WheelEvent, col, el, row};
use sidenote::core::{self, UiPrefs};
use std::collections::HashMap;

/// The open sidebar, and the rail it folds to, in points.
pub const WIDE: f32 = crate::ui::kit::tokens::Size::SIDEBAR;
pub const RAIL: f32 = 56.0;
/// A window this wide or narrower starts with the sidebar folded.
pub const COLLAPSE_AT: f32 = 820.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Home,
    Companies,
    Meetings,
    Annotations,
    Tasks,
    People,
    TeamDetail,
    Projects,
    ProjectDetail,
    Chats,
    Memory,
    Check,
    Hex,
}

/// Active destination on the Slice 3.0 routing hub (populated by Slices `3c`, `4a`, `4b`, `5c`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HubPage {
    TeamDetail,
    Projects,
    ProjectDetail,
    Chats,
}

impl HubPage {
    pub fn page(self) -> Page {
        match self {
            Self::TeamDetail => Page::TeamDetail,
            Self::Projects => Page::Projects,
            Self::ProjectDetail => Page::ProjectDetail,
            Self::Chats => Page::Chats,
        }
    }
}

/// Selected entity IDs and active page for the Slice 3.0 routing hub.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HubNav {
    pub open: Option<HubPage>,
    pub team_id: Option<String>,
    pub project_id: Option<String>,
    pub chat_id: Option<String>,
}

const SWIPE_TRIGGER: f32 = 56.0;
const SWIPE_DECIDE: f32 = 8.0;
const SWIPE_HORIZONTAL: f32 = 1.5;
const SWIPE_QUIET: f64 = 0.25;

#[derive(Default)]
pub(super) struct SidebarSwipe {
    dx: f32,
    dy: f32,
    last: Option<f64>,
    fired: bool,
    phased: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum SwipeOutcome {
    Ignore,
    Consume,
    Release,
    Switch,
}

impl SidebarSwipe {
    fn reset(&mut self) {
        *self = Self::default();
    }

    fn new_gesture(&self, ev: &WheelEvent) -> bool {
        if ev.phase == GesturePhase::Began {
            return true;
        }
        if self.phased || ev.phase != GesturePhase::Moved {
            return false;
        }
        match (self.last, ev.time) {
            (Some(last), Some(now)) => now < last || now - last > SWIPE_QUIET,
            _ => false,
        }
    }

    fn wheel(&mut self, ev: WheelEvent) -> SwipeOutcome {
        if self.new_gesture(&ev) {
            self.reset();
            self.phased = ev.phase == GesturePhase::Began;
        }
        let ended = ev.phase == GesturePhase::Ended;
        let outcome = self.handle_delta(ev);
        if ended {
            self.reset();
        }
        outcome
    }

    fn handle_delta(&mut self, ev: WheelEvent) -> SwipeOutcome {
        if ev.cancelled {
            self.reset();
            return SwipeOutcome::Release;
        }
        if ev.notch || ev.page || !ev.mods.is_empty() {
            return SwipeOutcome::Ignore;
        }
        if !self.fired && !ev.touch && self.dx == 0.0 && ev.dx == 0.0 && ev.dy != 0.0 {
            return SwipeOutcome::Release;
        }
        if let Some(time) = ev.time.filter(|time| time.is_finite()) {
            self.last = Some(time);
        }
        if ev.momentum {
            return if self.fired {
                SwipeOutcome::Consume
            } else {
                SwipeOutcome::Ignore
            };
        }
        self.dx += ev.dx;
        self.dy += ev.dy;
        let horizontal = self.dx.abs() >= self.dy.abs() * SWIPE_HORIZONTAL;
        let deciding = self.dx.abs() + self.dy.abs() >= SWIPE_DECIDE;
        let switching = !self.fired && horizontal && self.dx.abs() >= SWIPE_TRIGGER;
        if switching {
            self.fired = true;
        }
        if switching {
            SwipeOutcome::Switch
        } else if self.fired || horizontal || !deciding {
            SwipeOutcome::Consume
        } else {
            self.reset();
            SwipeOutcome::Release
        }
    }
}

fn sidebar_wheel(s: &mut State, ev: WheelEvent, tx: &mut rune::Tx) -> bool {
    match s.sidebar_swipe.wheel(ev) {
        SwipeOutcome::Ignore => false,
        SwipeOutcome::Consume => {
            tx.live_only();
            true
        }
        SwipeOutcome::Release => {
            tx.release_wheel_owner();
            false
        }
        SwipeOutcome::Switch => {
            s.toggle_sidebar_mode();
            true
        }
    }
}

/// What the home list shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Filter {
    #[default]
    All,
    Short,
    /// Meetings whose to-dos mostly sit in this project.
    Project(String),
    Area(String),
    Areas,
    /// Meetings that came from another device.
    Peers,
}

/// Looked up once per rebuild, not per frame: each meeting's project, how many meetings and
/// the newest meeting in each project, and the meetings from other devices.
#[derive(Default)]
pub struct NavCache {
    pub meeting_project: HashMap<String, String>,
    pub project_counts: HashMap<String, usize>,
    /// When each project last met, to list the most recent ones first.
    pub project_latest: HashMap<String, DateTime<Local>>,
    pub peers: usize,
    /// "Show all" under Projects. Kept across rebuilds for the session, never saved.
    pub show_all: bool,
    pub profile_menu: bool,
}

impl State {
    pub fn page(&self) -> Page {
        if let Some(hub) = self.hub.open {
            return hub.page();
        }
        if self.companies.open {
            Page::Companies
        } else if self.annotations.open {
            Page::Annotations
        } else if self.view == View::Tasks {
            Page::Tasks
        } else if self.view == View::People {
            Page::People
        } else if self.on_memory() {
            Page::Memory
        } else if self.on_check() {
            Page::Check
        } else if self.on_hex() {
            Page::Hex
        } else if self.view == View::Home && self.selected.is_none() && !self.on_live() {
            Page::Home
        } else {
            Page::Meetings
        }
    }

    pub fn rebuild_nav(&mut self) {
        let mut cache = NavCache {
            show_all: self.nav.show_all,
            profile_menu: self.nav.profile_menu,
            ..NavCache::default()
        };
        for m in &self.meetings {
            if m.device.is_some() {
                cache.peers += 1;
            }
            let project = self
                .areas
                .meeting_projects
                .get(&m.id)
                .and_then(|v| v.name.clone());
            if let Some(name) = project {
                *cache.project_counts.entry(name.clone()).or_default() += 1;
                if let Some(started) = m.started {
                    let newest = cache.project_latest.entry(name.clone()).or_insert(started);
                    *newest = (*newest).max(started);
                }
                cache.meeting_project.insert(m.id.clone(), name);
            }
        }
        self.nav = cache;
        // A filter on a project that has gone away would show an empty list for nothing.
        if let Filter::Project(name) = &self.filter
            && !self.tasks.names.contains(name)
        {
            self.filter = Filter::All;
        }
        if self.filter == Filter::Peers && self.nav.peers == 0 {
            self.filter = Filter::All;
        }
    }

    pub fn matches_filter(&self, meeting: &core::Meeting) -> bool {
        match &self.filter {
            Filter::All => true,
            Filter::Short => false,
            Filter::Project(name) => self.nav.meeting_project.get(&meeting.id) == Some(name),
            Filter::Area(id) => self
                .areas
                .activity
                .meetings
                .get(&meeting.id)
                .is_some_and(|t| t.area_id == *id),
            Filter::Areas => true,
            Filter::Peers => meeting.device.is_some(),
        }
    }

    pub fn set_filter(&mut self, filter: Filter) {
        if matches!(filter, Filter::Project(_) | Filter::Area(_) | Filter::Areas)
            && !self.config.features.projects
            || filter == Filter::Peers && !self.config.features.other_devices
        {
            return;
        }
        self.reset_navigation();
        if matches!(filter, Filter::Area(_)) {
            self.areas.show_all = false;
        }
        self.filter = filter;
        self.cursor = 0;
        self.refresh_list();
        self.nav_done();
    }

    /// Meetings, with no filter.
    pub fn go_meetings(&mut self) {
        self.meetings_view = super::list::MeetingsView::All;
        self.meetings_facet = super::list::MeetingsFacet::Any;
        self.set_filter(Filter::All);
        self.discover_capture_roots();
    }

    pub(super) fn show_all_notes(&mut self) {
        self.notes_filter.clear();
        self.go_meetings();
    }

    /// Open: the full sidebar beside the page, or in a narrow window the drawer over it.
    pub fn sidebar_is_open(&self) -> bool {
        if self.on_hex() {
            return hex::nav_open(self);
        }
        if self.narrow.get() {
            self.drawer_open.get()
        } else {
            self.sidebar_open.get()
        }
    }

    /// Opens or folds the sidebar. A choice made in a wide window is remembered for next time;
    /// the drawer of a narrow window is not a preference.
    pub fn set_sidebar(&mut self, open: bool) {
        if self.narrow.get() {
            self.drawer_open.set(open);
            return;
        }
        self.sidebar_open.set(open);
        if rune::tooling::headless_run().is_none() {
            let mut prefs = UiPrefs::load(&self.store.root);
            prefs.sidebar_collapsed = Some(!open);
            // A preference is not worth an error: failing to save only loses the memory of it.
            let _ = prefs.save(&self.store.root);
        }
    }

    pub fn toggle_sidebar(&mut self) {
        if self.on_hex() {
            return hex::toggle_nav(self);
        }
        let open = !self.sidebar_is_open();
        self.set_sidebar(open);
    }

    /// Open beside the page, where it carries the toggle in its own top row. A drawer, a rail
    /// and a closed sidebar leave the toggle to the page header. On Hex Settings it is the
    /// settings list.
    pub fn sidebar_docked(&self) -> bool {
        if self.on_hex() {
            hex::nav_docked(self)
        } else {
            !self.narrow.get() && self.sidebar_open.get()
        }
    }

    /// After going somewhere: a narrow window's drawer closes over the page it opened.
    pub fn nav_done(&mut self) {
        self.drawer_open.set(false);
    }

    pub fn open_team_detail(&mut self, id: Option<String>) {
        if !self.config.features.people {
            return;
        }
        self.reset_navigation();
        self.hub.team_id = id;
        self.hub.open = Some(HubPage::TeamDetail);
        self.nav_done();
    }

    pub fn open_projects(&mut self) {
        if !self.config.features.projects {
            return;
        }
        self.cancel_rename();
        self.reset_navigation();
        self.project_workspace.action_error = None;
        self.sidebar_mode = core::SidebarMode::Projects;
        self.hub.open = Some(HubPage::Projects);
        self.nav_done();
    }

    pub fn open_project_detail(&mut self, id: Option<String>) {
        if !self.config.features.projects {
            return;
        }
        self.cancel_rename();
        self.reset_navigation();
        self.project_workspace.action_error = None;
        if self.hub.project_id != id {
            self.project_workspace.show_all_pictures = false;
        }
        self.project_workspace.close_link_picker();
        if let Some(id) = &id {
            let id = super::project_workspace::follow_project_redirects(self, id).to_owned();
            self.enter_project_ask(id);
        }
        self.sidebar_mode = core::SidebarMode::Projects;
        self.hub.project_id = id;
        self.hub.open = Some(HubPage::ProjectDetail);
        self.nav_done();
    }

    pub fn open_chats(&mut self, id: Option<String>) {
        self.reset_navigation();
        self.sidebar_mode = core::SidebarMode::Chats;
        self.hub.open = Some(HubPage::Chats);
        self.sync_active_chat(id);
        self.nav_done();
    }

    pub fn set_sidebar_mode(&mut self, mode: core::SidebarMode) {
        let resolved = if !self.config.features.projects {
            core::SidebarMode::Chats
        } else {
            mode
        };
        if self.sidebar_mode == resolved {
            return;
        }
        self.sidebar_mode = resolved;
        if rune::tooling::headless_run().is_none() {
            let _ = UiPrefs::save_sidebar_mode(&self.store.root, resolved);
        }
        if resolved == core::SidebarMode::Chats {
            self.request_refresh();
        }
    }

    pub fn toggle_sidebar_mode(&mut self) {
        let next = match self.sidebar_mode {
            core::SidebarMode::Projects => core::SidebarMode::Chats,
            core::SidebarMode::Chats => core::SidebarMode::Projects,
        };
        self.set_sidebar_mode(next);
    }
}

/// The open sidebar's width without its divider, clamped to the allowed range.
pub fn open_width(s: &State) -> f32 {
    f32::from(
        s.sidebar_width
            .clamp(core::MIN_SIDEBAR_WIDTH, core::MAX_SIDEBAR_WIDTH),
    )
}

/// The sidebar's width including its divider, for pages that size themselves from the window.
pub fn width(s: &State) -> f32 {
    if s.narrow.get() || !s.sidebar_open.get() {
        if s.hex_recording() || s.native_recording_active() {
            RAIL + 1.0
        } else {
            0.0
        }
    } else {
        open_width(s) + 1.0
    }
}

// ---- the sidebar ------------------------------------------------------------------------------

use super::kit::nav_item::{
    ICON_SLOT, ITEM_GAP, NavItemState, ROW_GAP, ROW_H, ROW_PAD, ROW_RADIUS, styled_nav_item,
};

const RAIL_ITEM_H: f32 = crate::ui::kit::tokens::Size::CONTROL;
const SIDEBAR_PAD: f32 = 8.0;
const PROFILE_BOTTOM: f32 = 8.0;
const AVATAR_D: f32 = 20.0;
const RAIL_ITEM_W: f32 = 36.0;
const SIGNAL_D: f32 = 6.0;
const SIGNAL_INSET: f32 = 10.0;

/// The fill and the hover fill. A selected row keeps its fill under the pointer.
fn fills(active: bool, p: Palette) -> (Color, Color) {
    if active {
        (p.sel, p.sel)
    } else {
        (p.side, p.chip)
    }
}

fn sidebar_count(n: usize, p: Palette) -> El {
    roles::Role {
        lh: 20.0,
        ..roles::CONTROL
    }
    .line(n.to_string(), p.faint)
    .shrink_by(0.0)
    .a11y_hidden()
}

fn project_count(open: usize, p: Palette) -> Option<El> {
    (open > 0).then(|| sidebar_count(open, p))
}

fn sidebar_item(
    label: impl Into<String>,
    leading: Option<El>,
    trailing: Option<El>,
    state: NavItemState,
    p: Palette,
) -> El {
    let ink = if state == NavItemState::Selected {
        p.ink
    } else {
        p.body
    };
    styled_nav_item(
        label,
        leading,
        trailing,
        state,
        roles::COMPACT_SECTION.regular(),
        ink,
        p,
    )
}

/// One of the places in the open sidebar: an icon and a name.
fn main_row(place: Place, icon: El, p: Palette) -> El {
    let trailing = place.count.map(|n| sidebar_count(n, p));
    let state = if place.active {
        NavItemState::Selected
    } else {
        NavItemState::Rest
    };
    sidebar_item(place.name, Some(icon), trailing, state, p)
        .key(place.key)
        .label(place.help)
        .help(place.name)
        .on_press(place.press)
}

/// A place or a tool in the rail: the icon alone, with the place's dot on its corner.
fn rail_item(place: Place, icon: El, p: Palette) -> El {
    let mut b = col().size(RAIL_ITEM_W, RAIL_ITEM_H).center().child(icon);
    if place.count.is_some() {
        b = b.child(
            dot(SIGNAL_D, p.warn)
                .absolute(RAIL_ITEM_W - SIGNAL_INSET - SIGNAL_D, 5.0)
                .border(1.5, p.side),
        );
    }
    let (bg, hover) = fills(place.active, p);
    pressable(b)
        .key(place.key)
        .label(place.help.clone())
        .help(place.help)
        .radius(crate::ui::kit::tokens::corner(
            crate::ui::kit::tokens::Radius::NAV,
        ))
        .fill(bg)
        .hover(hover)
        .on_press(place.press)
}

/// Opens or folds the sidebar. A toggle that had focus unmounts as it flips, so focus moves to
/// the one shown next. The page moves on the sidebar's own spring, so their shared edge stays
/// closed.
pub(super) fn press_toggle(s: &mut State, tx: &mut rune::Tx) {
    let on_toggle = matches!(tx.focused(), Some("sidebar-toggle" | "nav-collapse"));
    s.toggle_sidebar();
    tx.motion(if s.sidebar_is_open() {
        Motion::PANEL.enter
    } else {
        Motion::PANEL.exit
    });
    if on_toggle {
        let key = if s.sidebar_docked() {
            "nav-collapse"
        } else {
            "sidebar-toggle"
        };
        tx.focus_when_shown(key, tx.focus_visible());
    }
}

pub(super) fn toggle(s: &State, p: Palette) -> El {
    let open = s.sidebar_is_open();
    let name = if open {
        "Hide sidebar (Ctrl+\\)"
    } else {
        "Show sidebar (Ctrl+\\)"
    };
    super::widgets::icon_button(
        if open {
            &icons::PANEL_CLOSE
        } else {
            &icons::PANEL_OPEN
        },
        name,
        "sidebar-toggle",
        super::widgets::ButtonRole::Ghost,
        p,
    )
    .on_press(press_toggle)
}

/// A place or a tool: what it is called, where it goes and the one signal it may carry.
struct Place {
    key: &'static str,
    name: &'static str,
    help: String,
    active: bool,
    icon: &'static rune::Icon,
    count: Option<usize>,
    press: fn(&mut State),
}

impl Place {
    fn icon(&self, p: Palette, size: f32) -> El {
        let ink = if self.active { p.ink } else { p.soft };
        icons::draw(self.icon, size, ink)
    }
}

/// The main places and the filter for meetings from other devices, when there are any.
fn places(s: &State) -> (Vec<Place>, Option<Place>) {
    let page = s.page();
    let features = &s.config.features;
    let open_tasks = s.tasks.counts.open;
    let proposals = s.memory.proposals.len();
    let high = if features.daily_check && features.memory {
        s.check.latest.high
    } else {
        0
    };
    let mut places = vec![Place {
        key: "nav-home",
        name: "Home",
        help: if high > 0 {
            format!("Home, {high} open high-severity findings")
        } else {
            "Home".into()
        },
        active: page == Page::Home,
        icon: icons::HOME,
        count: None,
        press: |s| {
            s.go_home();
            if s.config.features.daily_check && s.config.features.memory {
                s.refresh_diary();
            }
            s.nav_done();
        },
    }];
    places.push(Place {
        key: "nav-meetings",
        name: "Notes",
        help: "Notes".into(),
        active: page == Page::Meetings && s.filter == Filter::All,
        icon: &icons::MEETINGS,
        count: None,
        press: State::go_meetings,
    });
    if features.daily_check && features.memory {
        places.push(Place {
            key: "nav-diary",
            name: "Diary",
            help: "Diary".into(),
            active: page == Page::Check,
            icon: &icons::DIARY,
            count: None,
            press: |s| {
                s.open_check();
                s.nav_done();
            },
        });
    }
    if features.tasks {
        places.push(Place {
            key: "view-tasks",
            name: "Tasks",
            help: format!(
                "Tasks, {open_tasks} open, {} mine",
                s.tasks.counts.mine_open
            ),
            active: page == Page::Tasks,
            icon: &icons::TASKS,
            count: None,
            press: |s| {
                s.set_view(View::Tasks);
                s.nav_done();
            },
        });
    }
    places.extend(features.people.then(|| Place {
        key: "nav-people",
        name: "People",
        help: "People".into(),
        active: page == Page::People,
        icon: &icons::PEOPLE,
        count: None,
        press: State::open_people,
    }));
    if features.memory {
        places.push(Place {
            key: "view-memory",
            name: "Memory",
            help: match proposals {
                0 => "Memory".into(),
                1 => "Memory, 1 proposal to review".into(),
                n => format!("Memory, {n} proposals to review"),
            },
            active: page == Page::Memory,
            icon: &icons::MEMORY,
            count: (proposals > 0).then_some(proposals),
            press: |s| {
                s.open_memory();
                s.nav_done();
            },
        });
    }
    places.extend(features.annotations.then(|| Place {
        key: "nav-annotations",
        name: "Annotations",
        help: "Annotations".into(),
        active: page == Page::Annotations,
        icon: &icons::ANNOTATIONS,
        count: None,
        press: |s| s.open_annotations(),
    }));
    let peers = (features.other_devices && s.nav.peers > 0).then(|| Place {
        key: "nav-peers",
        name: "Other devices",
        help: format!(
            "Show the {} meetings recorded on another device",
            s.nav.peers
        ),
        active: page == Page::Meetings && s.filter == Filter::Peers,
        icon: &icons::DEVICE,
        count: None,
        press: |s| s.set_filter(Filter::Peers),
    });
    (places, peers)
}

pub(super) fn search(p: Palette) -> El {
    super::widgets::icon_button(
        &icons::SEARCH,
        "Search (/ or Ctrl+K)",
        "nav-search",
        super::widgets::ButtonRole::Ghost,
        p,
    )
    .on_press(|s: &mut State| s.toggle_finder())
}

/// The sidebar. `wide` is the open sidebar; otherwise the rail of icons.
pub fn sidebar(s: &State, p: Palette, page: Palette, wide: bool, layer: &mut Vec<El>) -> El {
    if !wide && !s.hex_recording() && !s.native_recording_active() {
        return el().w(0.0).h_full();
    }
    let (places, peers) = places(s);

    let mut top = col().w_full().gap(ROW_GAP).items_center();
    for place in places {
        let icon = place.icon(p, if wide { ICON_SLOT } else { icons::ROW });
        top = top.child(if wide {
            main_row(place, icon, p)
        } else {
            rail_item(place, icon, p)
        });
    }

    let workspace_switcher = wide.then(|| workspace_switcher_section(s, p));

    let middle = col().grow(crate::ui::kit::tokens::Space::X1);

    let devices = peers.filter(|_| wide).map(|place| {
        let icon = place.icon(p, ICON_SLOT);
        let heading = roles::META.line(place.name, p.faint);
        col()
            .w_full()
            .mt(roles::SECTION_GAP)
            .child(row().h(ROW_H).px(ROW_PAD).items_center().child(heading))
            .child(main_row(place, icon, p))
    });
    let mut footer = col()
        .w_full()
        .pb(if wide { PROFILE_BOTTOM } else { SIDEBAR_PAD })
        .child(profile(s, p, page, wide, layer));
    if !wide && (s.hex_recording() || s.native_recording_active()) {
        footer = footer.items_center().child(
            pressable(
                col()
                    .size(RAIL_ITEM_W, RAIL_ITEM_H)
                    .center()
                    .child(icons::draw(&icons::MIC, icons::ROW, p.danger)),
            )
            .key("rail-recording")
            .label("Recording. Open live meeting")
            .help("Recording")
            .on_press(|s: &mut State| s.hex_line_press()),
        );
    }

    let mut pane = col()
        .key("nav")
        .transition(motion::drawer())
        .w(if wide { open_width(s) } else { RAIL })
        .h_full()
        .min_h(0.0)
        .fill(p.side)
        .px(SIDEBAR_PAD);
    if wide {
        pane = pane.on_wheel(sidebar_wheel);
        let controls = !s.narrow.get();
        pane = pane.child(
            workspace_header(p, controls, true)
                .w(open_width(s))
                .mx(-SIDEBAR_PAD),
        );
        let body = col()
            .w_full()
            .child(top)
            .children(workspace_switcher)
            .children(devices);
        pane = pane.child(super::widgets::scroll(body, "nav-scroll").w_full());
    } else {
        let header = if super::header_over_body(s) {
            super::header_height(s)
        } else {
            0.0
        };
        pane = pane.pt(10.0 + header).child(top).child(middle);
    }
    pane = pane.child(footer);
    if !wide {
        pane = pane.items_center();
    }
    pane
}

pub(crate) fn workspace_row(p: Palette, controls: bool) -> El {
    workspace_header(p, controls, false)
}

fn workspace_switcher_section(s: &State, p: Palette) -> El {
    use super::kit::{
        segmented::{SegmentedVariant, segment, segment_label, segmented_track},
        tokens::{Size, Space},
    };
    let projects_on = s.config.features.projects;
    let mode = if projects_on {
        s.sidebar_mode
    } else {
        core::SidebarMode::Chats
    };
    let seg_p = Palette {
        bg: p.sel,
        segment_on: p.sel,
        ..p
    };
    let header = if projects_on {
        let segs = [
            (core::SidebarMode::Projects, "Projects", "nav-mode-projects"),
            (core::SidebarMode::Chats, "Chats", "nav-mode-chats"),
        ]
        .into_iter()
        .map(|(target, label, key)| {
            let selected = mode == target;
            segment(
                "nav-workspace-mode",
                segment_label(label, selected, SegmentedVariant::Regular, seg_p),
                None,
                selected,
                SegmentedVariant::Compact,
                seg_p,
            )
            .key(key)
            .h(Size::CONTROL - 2.0 * Space::X2)
            .w(0.0)
            .grow(Space::X1)
            .justify_center()
            .help("Switch with Ctrl+Shift+L")
            .on_press(move |s: &mut State| s.set_sidebar_mode(target))
        });
        segmented_track(segs, SegmentedVariant::Compact, seg_p)
            .key("nav-workspace-track")
            .w_full()
            .h(Size::CONTROL)
            .gap(Space::X2)
    } else {
        row()
            .w_full()
            .h(ROW_H)
            .px(ROW_PAD)
            .items_center()
            .child(roles::META.line("Chats", p.faint))
    };

    let mut rows = Vec::with_capacity(4);
    let pad_rows = |rows: &mut Vec<El>| {
        while rows.len() < 4 {
            rows.push(el().w_full().h(ROW_H));
        }
    };
    let page = s.page();
    match mode {
        core::SidebarMode::Projects => {
            let entries = super::projects_page::project_entries(s);
            let total = entries.len();
            for entry in entries.iter().take(3) {
                let id = entry.id.clone();
                let selected =
                    page == Page::ProjectDetail && s.hub.project_id.as_deref() == Some(id.as_str());
                let dot_color =
                    super::projects_page::project_dot_color(entry.color_token.as_deref(), &id, p);
                let marker = super::theme::sidebar_marker(dot_color, selected, p);
                rows.push(
                    sidebar_item(
                        entry.name.clone(),
                        Some(dot(9.0, marker).a11y_hidden()),
                        project_count(entry.open_tasks, p),
                        if selected {
                            NavItemState::Selected
                        } else {
                            NavItemState::Rest
                        },
                        p,
                    )
                    .label(if entry.open_tasks > 0 {
                        format!(
                            "{}, {} open {}",
                            entry.name,
                            entry.open_tasks,
                            if entry.open_tasks == 1 {
                                "task"
                            } else {
                                "tasks"
                            }
                        )
                    } else {
                        entry.name.clone()
                    })
                    .key(format!("nav-project-{}", entry.id))
                    .on_press(move |s: &mut State| s.open_project_detail(Some(id.clone()))),
                );
            }
            let (all_count, all_label) = if total > 0 {
                (
                    Some(sidebar_count(total, p)),
                    format!("All projects {total}"),
                )
            } else {
                (None, "All projects".to_string())
            };
            rows.push(
                sidebar_item(
                    "All projects",
                    Some(icons::draw(&icons::FOLDER, ICON_SLOT, p.faint).a11y_hidden()),
                    all_count,
                    if page == Page::Projects {
                        NavItemState::Selected
                    } else {
                        NavItemState::Rest
                    },
                    p,
                )
                .key("nav-all-projects")
                .label(all_label)
                .on_press(State::open_projects),
            );
            pad_rows(&mut rows);
        }
        core::SidebarMode::Chats => {
            let threads = &s.chats_index.threads;
            let total = threads.len();
            for thread in threads.iter().take(3) {
                let id = thread.id.clone();
                let selected = page == Page::Chats && s.hub.chat_id.as_deref() == Some(id.as_str());
                rows.push(
                    sidebar_item(
                        thread.title.clone(),
                        Some(icons::draw(&icons::MESSAGE_SQUARE, ICON_SLOT, p.faint).a11y_hidden()),
                        None,
                        if selected {
                            NavItemState::Selected
                        } else {
                            NavItemState::Rest
                        },
                        p,
                    )
                    .key(format!("nav-chat-{}", thread.id))
                    .on_press(move |s: &mut State| s.open_chats(Some(id.clone()))),
                );
            }
            if total == 0 {
                let hint = "No chats yet. Ask anything below and the chat is kept here.";
                rows.push(
                    col().w_full().h(ROW_H * 4.0 + ROW_GAP * 3.0).child(
                        pressable(
                            col()
                                .w_full()
                                .px(ROW_PAD)
                                .py(Space::X6)
                                .child(roles::SMALL.wrap(hint, p.faint).key("nav-chats-empty")),
                        )
                        .key("nav-all-chats")
                        .label(format!("All chats. {hint}"))
                        .focus_ring(2.0, -2.0, p.accent)
                        .on_press(|s: &mut State| s.open_chats(None)),
                    ),
                );
            } else {
                rows.push(
                    sidebar_item(
                        "All chats",
                        Some(icons::draw(&icons::MESSAGE_SQUARE, ICON_SLOT, p.faint).a11y_hidden()),
                        Some(sidebar_count(total, p)),
                        if page == Page::Chats && s.hub.chat_id.is_none() {
                            NavItemState::Selected
                        } else {
                            NavItemState::Rest
                        },
                        p,
                    )
                    .key("nav-all-chats")
                    .label(format!("All chats {total}"))
                    .on_press(|s: &mut State| s.open_chats(None)),
                );
                pad_rows(&mut rows);
            }
        }
    }

    col()
        .key("nav-workspace-switcher")
        .w_full()
        .mt(roles::SECTION_GAP)
        .gap(Space::X4)
        .child(
            row()
                .key("nav-workspace-header")
                .w_full()
                .h(ROW_H)
                .items_center()
                .child(header),
        )
        .child(col().w_full().gap(ROW_GAP).children(rows))
}

fn workspace_header(p: Palette, controls: bool, in_sidebar: bool) -> El {
    let identity = row()
        .grow(1.0)
        .min_w(0.0)
        .h(ROW_H)
        .gap(if in_sidebar { ITEM_GAP - 1.0 } else { 8.0 })
        .px(if in_sidebar { 0.0 } else { 6.0 })
        .radius(9.0)
        .items_center()
        .child(logo(p).key("nav-logo").a11y_hidden())
        .child(roles::WORDMARK.line("Sidenote", p.ink).key("nav-name"));
    let mut out = row()
        .key("nav-workspace")
        .w_full()
        .h(48.0)
        .pl(if in_sidebar {
            SIDEBAR_PAD + ROW_PAD - 1.0
        } else {
            10.0
        })
        .pr(if in_sidebar { SIDEBAR_PAD } else { 10.0 })
        .gap(if in_sidebar { 0.0 } else { 2.0 })
        .items_center()
        .child(identity);
    out = if controls { out.window_drag() } else { out };
    if controls {
        let button = |button: El| {
            if in_sidebar {
                button
                    .size(28.0, 28.0)
                    .radius(crate::ui::kit::tokens::corner(ROW_RADIUS))
            } else {
                button
            }
        };
        out = out
            .child(button(collapse(p)))
            .child(button(search(p).focus_ring(2.0, -2.0, p.accent)));
    }
    out
}

pub(crate) fn compact_mark(p: Palette) -> El {
    logo(p).key("nav-logo").label("Sidenote").help("Sidenote")
}

/// The sidebar's collapse button. It lives in the workspace row and folds the sidebar.
pub(super) fn collapse(p: Palette) -> El {
    super::widgets::icon_button(
        &icons::PANEL_CLOSE,
        "Hide sidebar (Ctrl+\\)",
        "nav-collapse",
        super::widgets::ButtonRole::Ghost,
        p,
    )
    .on_press(press_toggle)
}

/// The sidebar scene with every project shown.
pub fn scene_all(s: &mut State) {
    s.nav.show_all = true;
}

// ---- the top right ----------------------------------------------------------------------------

pub(super) fn shown_live(s: &State) -> Option<&super::live::Live> {
    let live = s.live.as_ref()?;
    let selected = s.page() == Page::Meetings
        && !s.meeting_ui.tabs
        && live
            .session
            .as_ref()
            .is_some_and(|session| s.selected.as_ref() == Some(&session.id))
        && s.current().is_some();
    (s.on_live() || selected).then_some(live)
}

pub(super) fn recording_status(s: &State) -> super::live::RecordingStatus {
    use super::live::RecordingStatus::{self, *};
    match RecordingStatus::for_live(s, shown_live(s)) {
        Ended | Stopped | StartFailed | Unidentified if s.hex_recording() => {
            RecordingStatus::for_live(s, None)
        }
        status => status,
    }
}

/// The trailing titlebar actions. There is no recording chip here any more:
/// the recording pill sits beside the Ask bar on every page (issue 1175,
/// rule 3), so a second chip next to New meeting would repeat the state.
pub(super) fn actions(s: &State, p: Palette, narrow: bool) -> (Option<El>, Option<El>) {
    if s.annotations.open {
        return (
            None,
            s.annotations
                .on_list()
                .then(|| super::annotations::new_button(s, p, narrow)),
        );
    }
    (None, None)
}

pub(super) fn shows_titlebar_new(s: &State) -> bool {
    match s.page() {
        Page::Meetings => s.selected.is_none() && !s.on_live(),
        Page::Annotations => s.annotations.on_list(),
        _ => true,
    }
}

pub(super) const TITLEBAR_NEW_MEETING: &str = "titlebar-new-meeting";
pub(super) const TITLEBAR_LISTENER_POPOVER: &str = "titlebar-listener-error-popover";

pub(super) fn dismiss_titlebar_start_notice(s: &mut State, tx: &mut rune::Tx) -> bool {
    if s.updates.listener_open.get() != Some(TITLEBAR_LISTENER_POPOVER) {
        return false;
    }
    s.updates.listener_open.set(None);
    tx.focus(TITLEBAR_NEW_MEETING, tx.focus_visible());
    true
}

pub(super) fn titlebar_new_meeting(s: &State, p: Palette, narrow: bool, layer: &mut Vec<El>) -> El {
    use super::kit::{
        ControlState,
        button::{ButtonVariant, paint, stateful_shell},
        tokens::{Radius, Size, Space},
    };
    const NAME: &str = "New note";
    let paint = paint(ButtonVariant::Ghost, p);
    let base = row()
        .h(Size::CONTROL)
        .gap(Space::X6)
        .center()
        .radius(Radius::BUTTON)
        .child(icons::draw(&icons::PLUS, icons::INLINE, paint.ink))
        .role("button")
        .label(NAME)
        .help(NAME)
        .focusable(true)
        .cursor(rune::Cursor::Pointer);
    let base = if narrow {
        base.w(Size::CONTROL)
    } else {
        base.w_fit()
            .pl(Space::X9)
            .pr(Space::X14 - Space::X1)
            .child(roles::CONTROL.medium().line(NAME, paint.ink))
    };
    let button = stateful_shell(base, ControlState::Rest, &paint, Radius::BUTTON, p)
        .key(TITLEBAR_NEW_MEETING)
        .fill(p.chip)
        .no_window_drag()
        .focus_return("nav-search");
    let (button, block) = start_meeting_control(s, NAME, button);
    let button = button.children(
        block
            .filter(|(_, retry)| *retry)
            .map(|_| dot(6.0, p.warn).pin(None, Some(2.0), Some(2.0), None)),
    );
    // A fading trigger leaves the draggable titlebar exposed on its first frame.
    super::updates::listener_popover(s, button, block, p, layer, TITLEBAR_LISTENER_POPOVER)
        .instant_changes()
        .transition(rune::Transition::none())
}

/// The listener error the New meeting control should surface. While the automatic
/// self-heal is still running, the normal start-block copy explains the wait instead.
fn listener_error_block(error: Option<&str>, heal_unfinished: bool) -> Option<&str> {
    error.filter(|_| !heal_unfinished)
}

/// Why New meeting cannot start now, and whether the listener popover offers a retry.
pub(in crate::ui) fn start_meeting_block(s: &State) -> Option<(&str, bool)> {
    use super::live::Phase;
    let phase = s
        .live
        .as_ref()
        .filter(|live| {
            live.session
                .as_ref()
                .is_none_or(|session| session.phase != core::meeting_parts::Phase::Ended)
        })
        .map(|live| live.phase);
    let paused_ready = phase == Some(Phase::Paused) && super::live::paused_live_id(s).is_some();
    if cfg!(windows) && phase == Some(Phase::Paused) && !paused_ready && !s.hex_stop_pending() {
        return Some(("Finish the paused meeting first", false));
    }
    if let Some(error) = listener_error_block(
        super::updates::listener_problem(s),
        s.updates.listener_heal_unfinished(),
    ) {
        return Some((error, true));
    }
    hex::new_meeting_blocked(s)
        .or(match phase {
            Some(Phase::Starting | Phase::Recording) => Some("A meeting is already in progress"),
            _ => None,
        })
        .map(|reason| (reason, false))
}

#[cfg(any(windows, test))]
#[derive(Debug, PartialEq, Eq)]
enum Shortcut {
    Start,
    Stop,
    Refuse,
}

#[cfg(any(windows, test))]
fn shortcut_action(phase: Option<super::live::Phase>, owned: bool, blocked: bool) -> Shortcut {
    use super::live::Phase;
    match phase {
        Some(Phase::Recording | Phase::Paused) if owned => Shortcut::Stop,
        Some(Phase::Recording | Phase::Paused | Phase::Starting) => Shortcut::Refuse,
        _ if blocked => Shortcut::Refuse,
        _ => Shortcut::Start,
    }
}

#[cfg(windows)]
pub(super) fn meeting_shortcut(s: &mut State, tx: &mut rune::Tx) {
    use super::live::Phase;
    let live = s.live.as_ref().filter(|l| {
        l.session
            .as_ref()
            .is_none_or(|m| m.phase != core::meeting_parts::Phase::Ended)
    });
    let phase = live.map(|l| l.phase);
    let matches_part = || {
        s.native_active_recording_id().is_some_and(|id| {
            live.and_then(|l| l.session.as_ref())
                .and_then(|m| m.parts.last())
                .is_some_and(|part| part.id == id)
        })
    };
    let owned = match phase {
        Some(Phase::Recording) => super::recording_end::owns_recording(s) && matches_part(),
        Some(Phase::Paused) => {
            super::live::paused_live_id(s).is_some()
                && (!s.native_recording_active() || (s.native_paused() && matches_part()))
        }
        _ => false,
    };
    let reason = start_meeting_block(s).map(|(reason, _)| reason.to_owned());
    match shortcut_action(phase, owned, reason.is_some()) {
        Shortcut::Stop => s.shortcut_stop(tx),
        Shortcut::Refuse => {
            if matches!(
                phase,
                Some(Phase::Recording | Phase::Paused | Phase::Starting)
            ) {
                hex::StopSource::Shortcut.reject("refused reason=not-owned-or-starting");
            }
            s.show_toast_for(
                reason.unwrap_or_else(|| "Finish the current meeting first.".into()),
                std::time::Duration::from_secs(4),
                tx,
            );
        }
        Shortcut::Start => {
            s.updates.listener_open.set(None);
            s.start_meeting(false);
        }
    }
}

#[cfg(test)]
#[test]
fn shortcut_respects_phase_and_ownership() {
    use super::live::Phase::*;
    for phase in [None, Some(Making)] {
        assert_eq!(shortcut_action(phase, false, false), Shortcut::Start);
        assert_eq!(shortcut_action(phase, false, true), Shortcut::Refuse);
    }
    for phase in [Recording, Paused] {
        assert_eq!(shortcut_action(Some(phase), true, true), Shortcut::Stop);
        assert_eq!(shortcut_action(Some(phase), false, false), Shortcut::Refuse);
    }
    assert_eq!(
        shortcut_action(Some(Starting), true, false),
        Shortcut::Refuse
    );
}

/// Ctrl+N: the New meeting button's press, or a toast with the reason it is unavailable.
pub(super) fn start_meeting_key(s: &mut State, tx: &mut rune::Tx) {
    match start_meeting_block(s).map(|(reason, _)| reason.to_owned()) {
        Some(reason) => s.show_toast_for(reason, std::time::Duration::from_secs(4), tx),
        None => {
            s.updates.listener_open.set(None);
            s.new_meeting();
        }
    }
}

fn start_meeting_control<'a>(
    s: &'a State,
    name: &str,
    control: El,
) -> (El, Option<(&'a str, bool)>) {
    let block = start_meeting_block(s);
    if let Some((error, true)) = block {
        let trigger = control
            .label(format!("{name} ({error})"))
            .help(error)
            .aria_disabled(true)
            .aria_disabled_pressable(true)
            .focusable(true);
        return (trigger, block);
    }
    let control = match block.map(|(reason, _)| reason) {
        None => control.help("New note (Ctrl+N)").on_press(|s: &mut State| {
            s.updates.listener_open.set(None);
            s.new_meeting()
        }),
        Some(reason) => control
            .label(format!("{name} ({reason})"))
            .help(reason)
            .layer_opacity(if matches!(reason, hex::CHECKING | hex::WAIT_FOR_STOP) {
                1.0
            } else {
                super::kit::button::DISABLED_OPACITY
            })
            .aria_disabled(true)
            .aria_disabled_pressable(true)
            .focusable(true)
            .on_hover_change(|s: &mut State, inside, _| {
                if inside {
                    s.hex_trigger_probe();
                }
            }),
    };
    (control, block)
}

#[cfg(test)]
pub(super) fn recording_clock(s: &State) -> Option<String> {
    s.live
        .as_ref()
        .filter(|live| {
            s.pending_recording_start()
                || (live.phase == super::live::Phase::Recording
                    && (live.owns_observation(s) || live.transcript_evidence_recent()))
        })
        .and_then(|live| {
            live.session
                .as_ref()
                .filter(|m| !m.parts.is_empty())
                .map(|m| (live, m))
        })
        .map(|(live, m)| {
            let seconds = super::live::saved_elapsed_ms(s, m).map_or_else(
                || super::live::recording_elapsed_secs(live, m),
                |ms| ms / 1000,
            );
            format!("{}:{:02}", seconds / 60, seconds % 60)
        })
        .or_else(|| hex::recording_clock(s))
}

#[cfg(test)]
pub(super) fn recording_words(s: &State, narrow: bool) -> String {
    let status = recording_status(s);
    if status == super::live::RecordingStatus::Unknown {
        return if narrow {
            "Status unknown"
        } else {
            status.label()
        }
        .into();
    }
    if status != super::live::RecordingStatus::Recording {
        return status.label().into();
    }
    match (recording_clock(s), narrow) {
        (Some(c), true) => c,
        (Some(c), false) => format!("Recording {c}"),
        (None, _) => "Recording".into(),
    }
}

fn sentence_then(label: &str, action: &str) -> String {
    let end = if label.ends_with('.') || label.ends_with('\u{2026}') {
        ""
    } else {
        "."
    };
    format!("{label}{end} {action}")
}

#[cfg(test)]
pub(super) fn live_recording_dot(size: f32, reduced: bool, p: Palette) -> El {
    let dot = dot(size, p.danger);
    if reduced {
        dot
    } else {
        dot.looping(rune_motion::LoopSpec::opacity(1.8, 0.0, 0.55, 1.0))
    }
}

fn logo(p: Palette) -> El {
    const SIZE: f32 = 18.0;
    // Rune tints monochrome icons independently. Both paths are from assets/icon/free-18.svg.
    static CURVE: rune::Icon = rune::Icon {
        name: "sidenote-logo-curve",
        view: SIZE,
        body: r#"<path d="M 1.789 11.348 C 2.221 11.348 2.571 10.998 2.571 10.565 L 2.571 10.118 C 2.571 7.043 3.578 4.528 5.143 4.528 C 6.596 4.528 6.596 13.472 8.05 13.472 C 9.168 13.472 9.168 8.776 10.286 8.776 C 11.18 8.776 11.068 10.118 12.075 10.118 L 15.317 10.118" fill="none" stroke="currentColor" stroke-width="1.79" stroke-linejoin="round"/>
<circle cx="1.79" cy="11.35" r="0.89" fill="currentColor"/>"#,
    };
    static TIP: rune::Icon = rune::Icon {
        name: "sidenote-logo-tip",
        view: SIZE,
        body: r#"<path d="M 14.87 9.335 H 15.317 V 9.224 H 16.211 C 16.703 9.224 17.106 9.626 17.106 10.118 C 17.106 10.61 16.703 11.012 16.211 11.012 H 15.317 V 10.901 H 14.87 Z" fill="currentColor"/>"#,
    };
    el().size(SIZE, SIZE)
        .child(rune::icon(&CURVE, SIZE).color(p.ink).absolute(0.0, 0.0))
        .child(
            rune::icon(&TIP, SIZE)
                .color(p.logo_accent)
                .absolute(0.0, 0.0),
        )
}

fn profile_avatar(name: &str, p: Palette, size: f32) -> El {
    let initial = name
        .chars()
        .next()
        .unwrap_or('Y')
        .to_uppercase()
        .to_string();
    col()
        .size(size, size)
        .radius(size / 2.0)
        .fill(p.chip)
        .center()
        .child(roles::NAME.line(initial, p.ink))
}

fn profile(s: &State, p: Palette, page: Palette, wide: bool, layer: &mut Vec<El>) -> El {
    let name = s
        .ai_notes
        .settings
        .as_ref()
        .map(|settings| settings.your_name.trim())
        .filter(|name| !name.is_empty())
        .unwrap_or("You");
    let (_, status) = hex::short_status(s, p);
    let idle_status = status == hex::RecorderState::Ready.label()
        || status == hex::RecorderState::SettingUp.label();
    let helper_issue = s
        .ai_notes
        .settings
        .as_ref()
        .is_some_and(|settings| settings.engine == "app" && settings.helper.is_some())
        && (s.ai_notes.error.is_some()
            || s.ai_notes.test_results.values().any(|result| {
                !result.starts_with("Worked in ") && !result.starts_with("Claude Code replied")
            }));
    let status = if helper_issue && idle_status {
        "Meeting summary needs attention".into()
    } else {
        status
    };
    let update_ready = super::updates::footer(s, p, wide).is_some();
    let attention = update_ready
        || (helper_issue && idle_status)
        || !(idle_status || matches!(status.as_str(), "Recording" | "Dictating"))
            && !s.hex_recording()
            && !s.native_recording_active();
    let avatar = |p: Palette, size, dot_size| {
        let mut avatar = profile_avatar(name, p, size);
        if attention {
            avatar = avatar.child(dot(dot_size, p.warn).absolute(size - dot_size, 0.0));
        }
        avatar
    };
    let mut trigger = row()
        .w_full()
        .h(if wide { ROW_H } else { 40.0 })
        .px(if wide { ROW_PAD } else { SIDEBAR_PAD })
        .gap(ITEM_GAP)
        .items_center()
        .child(if wide {
            el().size(ICON_SLOT, ICON_SLOT)
        } else {
            avatar(p, 24.0, SIGNAL_D)
        });
    if wide {
        trigger = trigger
            .child(
                roles::COMPACT_SECTION
                    .regular()
                    .line(name, p.body)
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(avatar(p, AVATAR_D, SIGNAL_D).absolute(
                ROW_PAD + (ICON_SLOT - AVATAR_D) / 2.0,
                (ROW_H - AVATAR_D) / 2.0,
            ))
            .child(icons::draw(
                &icons::CHEVRONS_UP_DOWN,
                icons::INLINE,
                p.faint,
            ));
    }
    let trigger = menu_trigger(
        pressable(trigger)
            .key("profile-button")
            .label("Profile and settings")
            .radius(crate::ui::kit::tokens::corner(ROW_RADIUS))
            .hover(p.chip),
        s.nav.profile_menu,
        p,
        |s| s.nav.profile_menu = !s.nav.profile_menu,
    );
    let sync = s.last_updated.map(|at| {
        let minutes = at.elapsed().as_secs() / 60;
        if minutes == 0 {
            "Synced just now".to_string()
        } else {
            format!("Synced {minutes} min ago")
        }
    });
    let device = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "This PC".into());
    if s.nav.profile_menu {
        let p = page;
        let device_line = format!(
            "This PC: {device}{}",
            sync.as_ref()
                .map(|status| format!(". {status}"))
                .unwrap_or_default()
        );
        let mut menu = col()
            .child(
                row()
                    .h(40.0)
                    .px(8.0)
                    .gap(10.0)
                    .items_center()
                    .child(avatar(p, 24.0, SIGNAL_D))
                    .child(
                        col()
                            .grow(1.0)
                            .shrink()
                            .child(roles::NAV.line(name, p.ink).key("profile-menu-name"))
                            .child(
                                roles::META
                                    .line(device_line, p.faint)
                                    .key("profile-menu-device"),
                            ),
                    ),
            )
            .child(menu_separator(p));
        if update_ready {
            let label = if s.updates.has_install_problem() {
                s.updates.refusal_heading()
            } else {
                "Update ready".into()
            };
            menu = menu.child(profile_item(
                &label,
                "profile-update",
                &super::icons::UPDATES,
                p,
                |s| {
                    s.nav.profile_menu = false;
                    super::updates::settings_scene(s);
                },
            ));
            if let Some((text, color, role)) = super::updates::problem_text(s, p) {
                menu = menu.child(
                    col()
                        .w_full()
                        .px(SIDEBAR_PAD)
                        .child(roles::SMALL.wrap(text, color).role(role)),
                );
            }
        }
        if attention && !update_ready {
            let recorder = hex::recorder_state(s);
            let turn_on =
                recorder == hex::RecorderState::NeedsAttention(hex::RecorderAction::TurnOn);
            let recording_settings = matches!(recorder, hex::RecorderState::NeedsAttention(_));
            let summary_issue = helper_issue && idle_status;
            let name = match recorder {
                hex::RecorderState::NeedsAttention(
                    hex::RecorderAction::TurnOn
                    | hex::RecorderAction::Restart
                    | hex::RecorderAction::Unavailable,
                ) => status.clone(),
                _ => sentence_then(&status, recorder.action_label().unwrap_or("Fix")),
            };
            menu = menu.child(profile_item(
                &name,
                "profile-fix",
                &super::icons::WARNING,
                p,
                move |s| {
                    s.nav.profile_menu = false;
                    if turn_on {
                        s.enable_hex_meetings();
                    }
                    s.open_hex();
                    s.hex.section = if summary_issue {
                        hex::Section::Connect
                    } else if recording_settings {
                        hex::Section::Meetings
                    } else {
                        hex::Section::Dictation
                    };
                },
            ));
        }
        let menu = menu
            .child(profile_item(
                "Prompt library",
                "profile-menu-item2",
                &super::icons::PROMPTS,
                p,
                |s| {
                    s.nav.profile_menu = false;
                    s.open_hex();
                    s.hex.section = hex::Section::PromptLibrary;
                    super::scene_scroll(s, "agent-instructions");
                },
            ))
            .child(profile_item(
                "Help",
                "profile-menu-item3",
                &super::icons::HELP,
                p,
                |s| {
                    s.nav.profile_menu = false;
                    s.open_hex();
                    s.hex.section = super::hex::Section::Shortcuts;
                },
            ))
            .child(menu_separator(p))
            .child(
                menu_row("Settings", p, None, Some(&icons::SETTINGS), Some("Ctrl+,"))
                    .key("profile-menu-item4")
                    .help("Settings")
                    .on_press(|s: &mut State| {
                        s.nav.profile_menu = false;
                        s.open_hex();
                    }),
            );
        menu_surface(
            &super::theme::kit(&p),
            p,
            layer,
            menu,
            (
                "profile-menu",
                "profile-button",
                rune::Side::Top,
                rune::Align::Start,
                open_width(s) - 2.0 * SIDEBAR_PAD,
            ),
            |s| s.nav.profile_menu = false,
        );
    }
    trigger
}

fn profile_item(
    name: &str,
    key: &str,
    icon: &'static rune::Icon,
    p: Palette,
    action: impl Fn(&mut State) + 'static,
) -> El {
    menu_row(name, p, None, Some(icon), None)
        .key(key)
        .help(name)
        .on_press(action)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::kit::tokens::{Radius, Size, Space};
    use rune::{Env, Runtime, text::TextSystem};

    #[test]
    fn sidebar_label_leaves_room_for_three_digits() {
        use crate::ui::theme;
        const NAME: &str = "Moonflower project with an exceptionally long name";
        for width in [WIDE, f32::from(core::MIN_SIDEBAR_WIDTH)] {
            let view = |p: &Palette, _: &mut rune::Cx<Palette>| {
                assert!(project_count(0, *p).is_none());
                col().w_full().px(SIDEBAR_PAD).child(
                    sidebar_item(
                        NAME,
                        Some(dot(9.0, p.body)),
                        project_count(123, *p),
                        NavItemState::Selected,
                        *p,
                    )
                    .key("project"),
                )
            };
            let mut rt = Runtime::with_text(
                theme::palette(false),
                view,
                (width, 80.0),
                Env::default(),
                TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
            );
            rt.frame(0.0);
            let row = rt.presented("project").expect("project").0;
            let elements = rt.elements();
            let find = |name: &str| {
                elements
                    .iter()
                    .find(|e| !e.exiting && e.text.as_deref() == Some(name))
                    .expect("sidebar text")
            };
            let label = find(NAME);
            let count = find("123");
            for (element, size, weight) in [(label, 13.0, 600.0), (count, 12.0, 400.0)] {
                let style = element.text_style.as_ref().expect("text style");
                assert_eq!(
                    (style.size, style.weight, style.line_height),
                    (size, weight, 20.0)
                );
            }
            assert_eq!(row[3], 32.0);
            assert_eq!(label.rect[0] - row[0], 36.0);
            assert!(label.rect[0] + label.rect[2] + ITEM_GAP <= count.rect[0] + 0.5);
            assert!(count.rect[2] >= 18.0);
            assert!(count.rect[0] + count.rect[2] <= row[0] + row[2] - ROW_PAD + 0.5);
        }
    }

    fn new_meeting_runtime(width: f32, listener_preparing: bool) -> rune::Runtime<State> {
        use crate::ui::theme;
        use rune::{Env, Runtime, text::TextSystem};
        crate::test_paths::isolate();
        let mut state = State::new();
        state.go_home();
        state.config.features.annotations = false;
        crate::ui::updates::settings_fixture(&mut state);
        state.listener_probed(
            Some(sidenote::updates::ListenerStatus {
                ready: !listener_preparing,
                preparing: listener_preparing,
                error: None,
            }),
            None,
        );
        let mut rt = Runtime::with_text(
            state,
            crate::ui::view,
            (width, 900.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.settle_all();
        rt.frame(0.0);
        rt
    }

    fn swipe_event(dx: f32, dy: f32, phase: GesturePhase, time: f64) -> WheelEvent {
        WheelEvent::new(dx, dy)
            .phase(phase)
            .precise(true)
            .time(Some(time))
    }

    #[test]
    fn sidebar_swipe_needs_the_horizontal_threshold() {
        for direction in [-1.0, 1.0] {
            let mut swipe = SidebarSwipe::default();
            assert_eq!(
                swipe.wheel(swipe_event(30.0 * direction, 0.0, GesturePhase::Began, 0.0)),
                SwipeOutcome::Consume
            );
            assert_eq!(
                swipe.wheel(swipe_event(
                    25.9 * direction,
                    0.0,
                    GesturePhase::Moved,
                    0.05
                )),
                SwipeOutcome::Consume
            );
            assert_eq!(
                swipe.wheel(swipe_event(0.2 * direction, 0.0, GesturePhase::Moved, 0.1)),
                SwipeOutcome::Switch
            );
        }
    }

    #[test]
    fn sidebar_swipe_releases_slow_vertical_scrolls_immediately() {
        let mut swipe = SidebarSwipe::default();
        assert_eq!(
            swipe.wheel(swipe_event(0.0, 1.0, GesturePhase::Began, 0.0)),
            SwipeOutcome::Release
        );
    }

    #[test]
    fn sidebar_swipe_releases_mostly_vertical_scrolls() {
        let mut swipe = SidebarSwipe::default();
        assert_eq!(
            swipe.wheel(swipe_event(2.0, 3.0, GesturePhase::Began, 0.0)),
            SwipeOutcome::Consume
        );
        assert_eq!(
            swipe.wheel(swipe_event(2.0, 4.0, GesturePhase::Moved, 0.05)),
            SwipeOutcome::Release
        );
    }

    #[test]
    fn sidebar_swipe_fires_once_per_gesture() {
        let mut swipe = SidebarSwipe::default();
        assert_eq!(
            swipe.wheel(swipe_event(60.0, 0.0, GesturePhase::Began, 0.0)),
            SwipeOutcome::Switch
        );
        assert_eq!(
            swipe.wheel(swipe_event(40.0, 0.0, GesturePhase::Moved, 0.05)),
            SwipeOutcome::Consume
        );
        assert_eq!(
            swipe.wheel(swipe_event(0.0, 0.0, GesturePhase::Ended, 0.1)),
            SwipeOutcome::Consume
        );
        assert_eq!(
            swipe.wheel(swipe_event(60.0, 0.0, GesturePhase::Began, 0.2)),
            SwipeOutcome::Switch
        );
    }

    #[test]
    fn sidebar_swipe_keeps_a_touch_pan_claimed_before_the_threshold() {
        let mut swipe = SidebarSwipe::default();
        assert_eq!(
            swipe.wheel(swipe_event(0.0, 0.0, GesturePhase::Began, 0.0).touch(true)),
            SwipeOutcome::Consume
        );
        assert_eq!(
            swipe.wheel(swipe_event(30.0, 4.0, GesturePhase::Moved, 0.05).touch(true)),
            SwipeOutcome::Consume
        );
        assert_eq!(
            swipe.wheel(swipe_event(30.0, 4.0, GesturePhase::Moved, 0.1).touch(true)),
            SwipeOutcome::Switch
        );
    }

    #[test]
    fn sidebar_swipe_quiet_gap_only_rearms_unphased_input() {
        for (initial, expected) in [
            (GesturePhase::Began, SwipeOutcome::Consume),
            (GesturePhase::Moved, SwipeOutcome::Switch),
        ] {
            let mut swipe = SidebarSwipe::default();
            assert_eq!(
                swipe.wheel(swipe_event(60.0, 0.0, initial, 0.0)),
                SwipeOutcome::Switch
            );
            assert_eq!(
                swipe.wheel(swipe_event(60.0, 0.0, GesturePhase::Moved, 0.35)),
                expected
            );
        }
    }

    #[test]
    fn sidebar_swipe_debounce_resets_after_a_quiet_gap() {
        let mut swipe = SidebarSwipe::default();
        assert_eq!(
            swipe.wheel(swipe_event(60.0, 0.0, GesturePhase::Moved, 0.0)),
            SwipeOutcome::Switch
        );
        assert_eq!(
            swipe.wheel(swipe_event(30.0, 0.0, GesturePhase::Moved, 0.1)),
            SwipeOutcome::Consume
        );
        assert_eq!(
            swipe.wheel(swipe_event(60.0, 0.0, GesturePhase::Moved, 0.4)),
            SwipeOutcome::Switch
        );
    }

    #[test]
    fn recording_dot_is_static_and_idle_under_reduced_motion() {
        for reduced in [false, true] {
            let p = crate::ui::theme::palette(false);
            fn dot_view(
                s: &(bool, crate::ui::theme::Palette),
                _: &mut rune::Cx<(bool, crate::ui::theme::Palette)>,
            ) -> El {
                live_recording_dot(8.0, s.0, s.1).key("recording-dot")
            }
            let mut rt = Runtime::new((reduced, p), dot_view, (120.0, 80.0), Env::default());
            rt.frame(0.0);
            if reduced {
                for _ in 0..30 {
                    assert!(
                        !rt.frame(1.0 / 60.0),
                        "reduced recording dot keeps requesting frames"
                    );
                }
                assert_eq!(rt.presented("recording-dot").unwrap().1, 1.0);
            } else {
                for _ in 0..120 {
                    assert!(
                        rt.frame(1.0 / 60.0),
                        "recording dot loop stopped while recording"
                    );
                }
            }
        }
    }

    #[test]
    fn the_sidebar_and_page_slide_on_one_edge_then_the_window_idles() {
        const FRAME: f64 = 1.0 / 60.0;
        let mut rt = new_meeting_runtime(1334.0, true);
        let _prefs = own_prefs(&mut rt);
        rt.state.sidebar_open.set(true);
        settle(&mut rt);
        let (x, y) = rt.find("nav-collapse").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        let mut moving = 0;
        for _ in 0..60 {
            rt.frame(FRAME);
            let main = rt.presented("main").unwrap().0[0];
            let Some((nav, _)) = rt.presented("nav") else {
                break;
            };
            moving += usize::from(main > 1.0 && main < WIDE);
            let gap = main - (nav[0] + nav[2]);
            assert!((-2.0..=2.0).contains(&gap), "edge open by {gap}");
        }
        assert!(moving > 3, "the page jumped instead of sliding");
        settle(&mut rt);
        assert!(rt.presented("nav").is_none());
        assert_eq!(rt.presented("main").unwrap().0[0], 0.0);
    }

    fn set_recording(s: &mut State) {
        s.hex.status = Some(Ok(sidenote::hex_engine::EngineState {
            running: true,
            version: "test".into(),
            protocol: 1,
            recording: Some(sidenote::hex_engine::Recording {
                id: None,
                title: None,
                since: None,
                elapsed_seconds: Some(60),
                started_at_ms: None,
            }),
            meeting_state: "recording".into(),
            dictating: Some(false),
            capture_state: "idle".into(),
            model: sidenote::hex_engine::ModelState {
                id: None,
                name: None,
                language: None,
                installed: None,
                preparing: None,
                downloaded_bytes: None,
            },
            labs: Box::default(),
        }));
    }

    #[test]
    fn folding_the_sidebar_never_moves_the_page_up_or_down() {
        for rail in [false, true] {
            let mut rt = new_meeting_runtime(1334.0, true);
            let _prefs = own_prefs(&mut rt);
            rt.state.sidebar_open.set(true);
            if rail {
                rt.update(|s, _| set_recording(s));
            }
            settle(&mut rt);
            let tops = |rt: &rune::Runtime<State>| {
                ["page-header", "home-greeting"].map(|key| rt.presented(key).expect(key).0[1])
            };
            let rest = tops(&rt);
            for toggle in ["nav-collapse", "sidebar-toggle"] {
                let (x, y) = rt.find(toggle).unwrap();
                rt.pointer_down(x, y);
                rt.pointer_up(x, y);
                for frame in 0..40 {
                    rt.frame(1.0 / 60.0);
                    assert_eq!(tops(&rt), rest, "rail={rail} {toggle} frame {frame}");
                }
                settle(&mut rt);
            }
        }
    }

    #[test]
    fn changing_page_keeps_one_page_laid_out() {
        let mut rt = new_meeting_runtime(1334.0, true);
        rt.state.sidebar_open.set(true);
        rt.update(|s, _| s.go_meetings());
        settle(&mut rt);
        assert!(rt.presented("route-meetings").is_some());
        let (x, y) = rt.find("nav-home").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        assert!(rt.presented("route-meetings").is_none());
        assert!(rt.presented("route-home").is_some());
    }

    #[test]
    fn listener_check_status_never_moves_the_page() {
        for width in [1334.0, 390.0] {
            let mut rt = new_meeting_runtime(width, true);
            settle(&mut rt);
            assert_eq!(rt.find("listener-startup-status").is_some(), cfg!(windows));
            let before = el(&rt, "home-greeting").rect;
            rt.update(|s, _| {
                s.apply_event(super::super::Event::ListenerStartupStatus(
                    sidenote::updates::ListenerStatus {
                        ready: true,
                        ..Default::default()
                    },
                ));
            });
            settle(&mut rt);
            assert!(rt.find("listener-startup-status").is_none());
            assert_eq!(el(&rt, "home-greeting").rect, before, "at {width}");
        }
    }

    #[test]
    fn listener_check_status_never_moves_an_open_tasks_menu() {
        let mut rt = new_meeting_runtime(1334.0, true);
        rt.update(|s, _| {
            s.config.features.tasks = true;
            s.set_view(View::Tasks);
        });
        settle(&mut rt);
        tap(&mut rt, "tasks-filter-person");
        let anyone = |rt: &rune::Runtime<State>| {
            rt.elements()
                .into_iter()
                .find(|e| e.text.as_deref() == Some("Anyone"))
                .expect("the person menu is open")
                .rect
        };
        assert_eq!(rt.find("listener-startup-status").is_some(), cfg!(windows));
        let before = anyone(&rt);
        rt.update(|s, _| {
            s.apply_event(super::super::Event::ListenerStartupStatus(
                sidenote::updates::ListenerStatus {
                    ready: true,
                    ..Default::default()
                },
            ));
        });
        settle(&mut rt);
        assert!(rt.find("listener-startup-status").is_none());
        assert_eq!(anyone(&rt), before);
    }

    #[test]
    fn listener_check_status_keeps_navigation_available() {
        let mut rt = new_meeting_runtime(1334.0, true);
        rt.state.sidebar_open.set(true);
        rt.set_full_keyboard_access(true);
        settle(&mut rt);
        for key in ["nav-home", "nav-meetings", "nav-search"] {
            assert!(el(&rt, key).focusable, "{key}");
        }
        assert!(rt.find("home-greeting").is_some());
        if cfg!(windows) {
            assert_eq!(
                el(&rt, "listener-startup-status").text.as_deref(),
                Some("Checking the meeting listener…")
            );
        }
        let palette = super::super::theme::palette(false);
        if cfg!(target_os = "linux") {
            assert_eq!(
                hex::short_status(&rt.state, palette),
                (
                    palette.warn,
                    hex::RecorderState::NeedsAttention(hex::RecorderAction::Unavailable)
                        .label()
                        .into()
                )
            );
        } else {
            assert_eq!(
                hex::recorder_state(&rt.state),
                hex::RecorderState::SettingUp
            );
            assert_eq!(
                hex::short_status(&rt.state, palette),
                (palette.faint, hex::RecorderState::SettingUp.label().into())
            );
        }

        tap(&mut rt, TITLEBAR_NEW_MEETING);
        let reason = "Checking the meeting listener";
        start_notice(&rt, reason);
        assert!(!rt.state.hex_record_busy());
        assert!(!rt.state.on_live());
        assert_eq!(rt.find("listener-startup-status").is_some(), cfg!(windows));

        rt.on_key = crate::ui::spec().on_key;
        rt.key(rune::Key::Escape.into());
        settle(&mut rt);
        tap(&mut rt, "nav-search");
        assert!(rt.state.finder.is_some());
        rt.update(|s, _| {
            s.apply_event(super::super::Event::ListenerStartupStatus(
                sidenote::updates::ListenerStatus {
                    ready: true,
                    ..Default::default()
                },
            ));
        });
        settle(&mut rt);
        assert!(rt.state.finder.is_some(), "startup kept the open finder");
        assert!(rt.find("home-greeting").is_some());
        assert!(rt.find("listener-startup-status").is_none());
    }

    #[test]
    fn listener_error_only_blocks_while_the_heal_is_not_running() {
        assert_eq!(listener_error_block(Some("raw listener error"), true), None);
        assert_eq!(
            listener_error_block(Some("raw listener error"), false),
            Some("raw listener error")
        );
        assert_eq!(listener_error_block(None, true), None);
        assert_eq!(listener_error_block(None, false), None);
    }

    fn start_notice(rt: &rune::Runtime<State>, reason: &str) -> rune::ElementInfo {
        let notice = el(rt, "titlebar-listener-error-popover-content");
        let elements = rt.elements();
        let text = |words| {
            let mut lines = elements.iter().filter(|e| e.text.as_deref() == Some(words));
            let line = lines.next().unwrap();
            assert!(lines.next().is_none());
            assert!(line.path.starts_with(&notice.path));
            line
        };
        let label = text("Cannot start recording");
        let detail = text(reason);
        assert!(detail.rect[1] >= label.rect[1] + label.rect[3]);
        for axis in 0..2 {
            let end = notice.rect[axis] + notice.rect[axis + 2] + 0.5;
            assert!(detail.rect[axis] >= notice.rect[axis]);
            assert!(detail.rect[axis] + detail.rect[axis + 2] <= end);
        }
        detail.clone()
    }

    #[test]
    fn blocked_titlebar_new_meeting_shows_reason_in_popover() {
        use crate::ui::theme;

        let reason = "Checking the meeting listener";
        let label = format!("New note ({reason})");
        for width in [360.0, 1334.0] {
            let mut rt = new_meeting_runtime(width, true);
            let button = el(&rt, TITLEBAR_NEW_MEETING);
            assert!(button.path.starts_with(&el(&rt, "page-header").path));
            assert_eq!(button.label.as_deref(), Some(label.as_str()));
            assert_eq!(button.help.as_deref(), Some(reason));
            assert!(button.focusable);
            assert!(rt.accessibility_tree().nodes.iter().any(|(_, node)| {
                node.author_id() == Some(TITLEBAR_NEW_MEETING) && node.is_disabled()
            }));
            tap(&mut rt, TITLEBAR_NEW_MEETING);
            assert!(start_notice(&rt, reason).rect[1] >= crate::ui::TITLEBAR_H);
            assert!(rt.find("listener-retry").is_none());
            assert!(!rt.state.hex_record_busy() && !rt.state.on_live());
            if cfg!(windows) && width == 360.0 {
                assert_eq!(start_notice(&rt, reason).rect[3], roles::SMALL.lh);
                rt.update(|s, _| s.listener_probed(Some(Default::default()), None));
                settle(&mut rt);
                let unavailable = "Recording is unavailable. Restart Sidenote to retry.";
                let detail = start_notice(&rt, unavailable);
                let mut ts = TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable"));
                let full = ts.layout_rich(
                    unavailable,
                    &[],
                    roles::SMALL.style(),
                    1.0,
                    Some(detail.rect[2]),
                );
                assert!(detail.opacity > 0.0);
                assert_eq!(detail.visible, detail.rect);
                assert!(full.width() <= detail.visible[2] + 0.5);
                assert!(full.height() <= detail.visible[3] + 0.5);
            }
        }
    }

    fn not_running_meeting_runtime() -> rune::Runtime<State> {
        use sidenote::hex_engine::{HexError, sample_status};
        let mut rt = new_meeting_runtime(1334.0, false);
        rt.update(|s, _| {
            s.hex.parts_restore_checked = true;
            s.hex_apply(hex::Msg::ObservedStatus(sample_status(|| {
                Err(HexError::HexNotRunning)
            })));
        });
        settle(&mut rt);
        assert!(
            rt.state.live.is_none(),
            "no meeting was restored into the fixture"
        );
        assert_eq!(
            rt.state.hex.connection.trigger_probe_at(),
            None,
            "no trigger has requested a probe yet"
        );
        rt
    }

    #[test]
    fn hovering_disabled_new_meeting_while_not_running_requests_a_probe() {
        let mut rt = not_running_meeting_runtime();
        let (x, y) = rt
            .find(TITLEBAR_NEW_MEETING)
            .unwrap_or_else(|| panic!("missing {TITLEBAR_NEW_MEETING}"));
        rt.pointer_move(x, y);
        rt.frame(0.0);
        assert!(
            rt.state.hex.connection.trigger_probe_at().is_some(),
            "hovering the disabled New meeting button requests a probe"
        );
    }

    #[test]
    fn pressing_disabled_new_meeting_while_not_running_requests_a_probe_via_hover() {
        let mut rt = not_running_meeting_runtime();
        tap(&mut rt, TITLEBAR_NEW_MEETING);
        assert!(
            rt.state.hex.connection.trigger_probe_at().is_some(),
            "pressing the disabled New meeting button (hover enter) requests a probe"
        );
    }

    #[test]
    fn gaining_window_focus_while_not_running_requests_a_probe() {
        let mut rt = not_running_meeting_runtime();
        rt.window_focus(false);
        rt.frame(0.0);
        settle(&mut rt);
        assert_eq!(
            rt.state.hex.connection.trigger_probe_at(),
            None,
            "losing focus requests no probe"
        );
        rt.window_focus(true);
        rt.frame(0.0);
        assert!(
            rt.state.hex.connection.trigger_probe_at().is_some(),
            "gaining window focus requests a probe"
        );
    }

    #[cfg(windows)]
    #[test]
    fn blocked_titlebar_new_meeting_shows_hex_reason_at_360() {
        let mut rt = new_meeting_runtime(360.0, false);
        let reason = hex::NATIVE_UNAVAILABLE;
        let button = el(&rt, TITLEBAR_NEW_MEETING);
        assert_eq!(
            button.label.as_deref(),
            Some(format!("New note ({reason})").as_str())
        );
        assert_eq!(button.help.as_deref(), Some(reason));
        assert!(button.focusable);
        assert!(button.rect[0] >= 0.0 && button.rect[0] + button.rect[2] <= 360.0);
        tap(&mut rt, TITLEBAR_NEW_MEETING);
        start_notice(&rt, reason);
        rt.update(|s, _| hex::stop::scene(s, false));
        settle(&mut rt);
        assert!(rt.state.on_live() && rt.find(TITLEBAR_NEW_MEETING).is_none());
        rt.update(|s, _| s.go_meetings());
        settle(&mut rt);
        tap(&mut rt, TITLEBAR_NEW_MEETING);
        start_notice(&rt, hex::WAIT_FOR_STOP);
    }

    #[test]
    fn list_pages_keep_one_creation_action_with_sidebar_open_closed() {
        let mut rt = new_meeting_runtime(1320.0, false);
        rt.state.config.features.annotations = true;
        rt.state.config.features.tasks = true;
        rt.state.config.features.people = true;
        rt.state.config.features.memory = true;
        for page in [
            Page::Home,
            Page::Meetings,
            Page::Tasks,
            Page::People,
            Page::Memory,
        ] {
            rt.update(|s, _| match page {
                Page::Home => s.go_home(),
                Page::Meetings => s.go_meetings(),
                Page::Tasks => s.set_view(View::Tasks),
                Page::People => s.open_people(),
                _ => s.open_memory(),
            });
            assert!(rt.state.page() == page);
            for open in [false, true] {
                rt.state.sidebar_open.set(open);
                settle(&mut rt);
                assert_eq!(count(&rt, TITLEBAR_NEW_MEETING), 1);
                for key in [
                    "nav-new-menu",
                    "new-meeting",
                    "nav-new-annotation",
                    "new-annotation",
                ] {
                    assert_eq!(count(&rt, key), 0);
                }
            }
        }
    }

    #[test]
    fn detail_pages_have_no_titlebar_or_sidebar_new_action() {
        let sources =
            std::iter::once(TITLEBAR_NEW_MEETING).chain(cfg!(windows).then_some("listener-retry"));
        for source in sources {
            for detail in [
                "saved",
                "live",
                "annotation-capture",
                "notebook",
                "annotation-note",
            ] {
                let mut rt = new_meeting_runtime(1320.0, false);
                rt.on_key = crate::ui::spec().on_key;
                rt.set_full_keyboard_access(true);
                rt.update(|s, _| {
                    s.sidebar_open.set(true);
                    s.config.features.annotations = true;
                    match detail {
                        "saved" => {
                            s.meetings = vec![invented_meeting()];
                            s.rebuild_nav();
                            s.go_meetings();
                        }
                        "live" => {
                            super::super::live::scene_making(s, "transcribing");
                            s.go_meetings();
                        }
                        _ => super::super::annotations::notebooks::scene(s, "notebooks"),
                    }
                    s.listener_finished(Err("Synthetic listener error".into()));
                });
                settle(&mut rt);
                let notebook = rt
                    .elements()
                    .into_iter()
                    .filter_map(|e| e.key)
                    .find_map(|key| key.strip_prefix("notebook-row-").map(str::to_owned));
                tap(&mut rt, TITLEBAR_NEW_MEETING);
                assert!(rt.state.updates.listener_open.get().is_some());
                rt.update(|_, tx| tx.focus(source, true));
                settle(&mut rt);
                assert!(el(&rt, source).focused, "{detail} from {source}");
                rt.update(|s, tx| match detail {
                    "saved" => s.select(INVENTED_MEETING_ID, tx),
                    "live" => s.open_live(),
                    "annotation-capture" => s.select_annotation(0),
                    "notebook" => s.open_notebook(notebook.as_deref().unwrap()),
                    _ => super::super::annotations::scene(s, detail),
                });
                settle(&mut rt);
                assert!(rt.state.updates.listener_open.get().is_none());
                for key in [
                    TITLEBAR_NEW_MEETING,
                    "nav-new-menu",
                    "new-meeting",
                    "new-annotation",
                ] {
                    assert_eq!(count(&rt, key), 0, "{detail}");
                }
                assert!(el(&rt, "nav-search").focused, "{detail} from {source}");
                rt.key(rune::Key::Text(" ".into()).into());
                settle(&mut rt);
                assert!(rt.state.finder.is_some(), "{detail} from {source}");
                rt.key(rune::Key::Escape.into());
                rt.update(|s, _| s.go_meetings());
                settle(&mut rt);
                assert_eq!(count(&rt, TITLEBAR_NEW_MEETING), 1);
                assert!(rt.state.updates.listener_open.get().is_none());
                assert!(rt.find("titlebar-listener-error-popover-content").is_none());
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn titlebar_listener_retry_restores_focus_after_escape() {
        let mut rt = new_meeting_runtime(390.0, false);
        rt.on_key = crate::ui::spec().on_key;
        rt.set_full_keyboard_access(true);
        rt.update(|s, _| s.listener_finished(Err("Synthetic listener error".into())));
        settle(&mut rt);
        rt.update(|_, tx| tx.focus(TITLEBAR_NEW_MEETING, true));
        settle(&mut rt);
        for key in [rune::Key::Enter, rune::Key::Text(" ".into())] {
            rt.key(key.into());
            settle(&mut rt);
            assert!(el(&rt, "listener-retry").focusable);
            let (x, y) = rt.find("listener-retry").unwrap();
            rt.pointer_move(x, y);
            assert_eq!(rt.cursor(), rune::Cursor::Pointer);
            rt.update(|_, tx| tx.focus("listener-retry", true));
            rt.key(rune::Key::Escape.into());
            settle(&mut rt);
            assert!(rt.find("listener-retry").is_none());
            assert!(el(&rt, TITLEBAR_NEW_MEETING).focused);
        }
    }

    #[cfg(windows)]
    #[test]
    fn titlebar_recovery_escape_leaves_settings_drawer_open() {
        let mut rt = new_meeting_runtime(390.0, false);
        rt.on_key = crate::ui::spec().on_key;
        rt.update(|s, _| {
            s.open_hex();
            s.listener_finished(Err("Synthetic listener error".into()));
        });
        settle(&mut rt);
        tap(&mut rt, "sidebar-toggle");
        tap(&mut rt, TITLEBAR_NEW_MEETING);
        assert!(rt.find("listener-retry").is_some());
        rt.update(|_, tx| tx.focus(TITLEBAR_NEW_MEETING, true));
        rt.key(rune::Key::Escape.into());
        settle(&mut rt);
        assert!(rt.find("listener-retry").is_none());
        assert!(rt.find("settings-drawer").is_some());
        assert!(el(&rt, TITLEBAR_NEW_MEETING).focused);
    }

    #[cfg(windows)]
    #[test]
    fn opening_finder_from_titlebar_recovery_allows_first_click() {
        let mut rt = new_meeting_runtime(1320.0, false);
        rt.on_key = crate::ui::spec().on_key;
        rt.update(|s, _| {
            s.meetings = vec![invented_meeting()];
            s.listener_finished(Err("Synthetic listener error".into()));
        });
        settle(&mut rt);
        tap(&mut rt, TITLEBAR_NEW_MEETING);
        assert!(rt.find("listener-retry").is_some());
        rt.key(rune::KeyEvent {
            key: rune::Key::Command('k'),
            mods: rune::Mods {
                ctrl: true,
                ..Default::default()
            },
        });
        settle(&mut rt);
        assert!(rt.state.finder.is_some());
        assert!(rt.find("listener-retry").is_none());
        rt.key(rune::Key::Text("Invented identity standup".into()).into());
        settle(&mut rt);
        rt.update(|s, _| {
            assert_eq!(s.finder_query.text, "Invented identity standup");
            assert!(
                s.meetings
                    .iter()
                    .any(|meeting| meeting.id == INVENTED_MEETING_ID)
            );
            s.wait_for_finder();
        });
        let key = format!("finder-row-Meeting({INVENTED_MEETING_ID:?})");
        settle(&mut rt);
        assert_eq!(
            el(&rt, &key).label.as_deref(),
            Some("Invented identity standup")
        );
        tap(&mut rt, &key);
        assert_eq!(rt.state.selected.as_deref(), Some(INVENTED_MEETING_ID));
    }

    fn tap(rt: &mut rune::Runtime<State>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle(rt);
    }

    fn el(rt: &rune::Runtime<State>, key: &str) -> rune::ElementInfo {
        let mut list = rt.elements().into_iter();
        list.find(|e| e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing {key}"))
    }

    fn count(rt: &rune::Runtime<State>, key: &str) -> usize {
        let list = rt.elements();
        list.iter()
            .filter(|e| e.key.as_deref() == Some(key))
            .count()
    }

    fn settle(rt: &mut rune::Runtime<State>) {
        rt.settle_all();
        rt.frame(0.0);
        for _ in 0..200 {
            if !rt.elements().iter().any(|e| e.exiting) {
                break;
            }
            rt.frame(0.05);
        }
        rt.settle_all();
        rt.frame(0.0);
    }

    /// The window's own buttons take `trailing` px at the right edge and `height` px at the top.
    fn with_insets(rt: &mut rune::Runtime<State>, trailing: f32, height: f32) {
        let mut insets = rune::ChromeInsets::default();
        insets.trailing = trailing;
        insets.height = height;
        rt.set_chrome_insets(insets);
        settle(rt);
    }

    #[test]
    fn shell_divider_uses_the_page_line_outside_settings() {
        let mut rt = new_meeting_runtime(1334.0, false);
        rt.set_system_dark(false);
        settle(&mut rt);
        let p = crate::ui::theme::palette(false);
        let divider = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("sidebar-divider"))
            .expect("sidebar divider");
        assert_eq!(divider.fill, p.line);
    }

    #[test]
    fn sidebar_top_row_geometry() {
        let rt = new_meeting_runtime(1334.0, false);
        let (nav, header) = (el(&rt, "nav"), el(&rt, "page-header"));
        assert_eq!((nav.rect[1], nav.rect[2]), (0.0, 204.0));
        assert_eq!(width(&rt.state), 204.0 + 1.0);
        assert_eq!(el(&rt, "nav-meetings").rect[3], ROW_H);
        assert_eq!(el(&rt, "nav-workspace").rect[3], 48.0);
        for key in ["nav-search", "nav-collapse"] {
            let path = el(&rt, key).path;
            assert!(path.starts_with(&nav.path) && !path.starts_with(&header.path));
        }
        let counts = ["sidebar-toggle", "top-bar", "nav-search"].map(|k| count(&rt, k));
        assert_eq!(counts, [0, 0, 1]);
    }

    #[test]
    fn sidebar_notes_uses_the_visible_and_accessible_name() {
        let rt = new_meeting_runtime(1334.0, false);
        let notes = el(&rt, "nav-meetings");
        let prefix = format!("{}/", notes.path);
        assert!(
            rt.elements()
                .iter()
                .any(|e| { e.path.starts_with(&prefix) && e.text.as_deref() == Some("Notes") })
        );
        let tree = rt.accessibility_tree();
        let (_, button) = tree
            .nodes
            .iter()
            .find(|(_, node)| node.author_id() == Some("nav-meetings"))
            .expect("Notes accessibility node");
        assert_eq!(button.label(), Some("Notes"));
    }

    #[test]
    fn sidebar_drawer_notes_has_a_label_and_tooltip() {
        for width in [640.0, 360.0] {
            let mut rt = new_meeting_runtime(width, false);
            tap(&mut rt, "sidebar-toggle");
            let notes = el(&rt, "nav-meetings");
            assert_eq!(
                (notes.label.as_deref(), notes.help.as_deref()),
                (Some("Notes"), Some("Notes")),
                "drawer at {width}px"
            );
        }
    }

    #[test]
    fn sidebar_device_heading_aligns_with_device_icon() {
        let mut rt = new_meeting_runtime(1334.0, false);
        rt.update(|s, _| {
            let mut meeting = invented_meeting();
            meeting.device = Some("Fixture device".into());
            s.meetings = vec![meeting];
            s.config.features.other_devices = true;
            s.rebuild_nav();
        });
        settle(&mut rt);

        let sidebar = format!("{}/", el(&rt, "nav").path);
        let device_row = format!("{}/", el(&rt, "nav-peers").path);
        let elements = rt.elements();
        let heading = elements
            .iter()
            .find(|e| {
                e.text.as_deref() == Some("Other devices")
                    && e.path.starts_with(&sidebar)
                    && !e.path.starts_with(&device_row)
            })
            .expect("Other devices heading");
        let icon = elements
            .iter()
            .find(|e| e.path.starts_with(&device_row))
            .expect("device row icon");
        assert_eq!(heading.rect[0], icon.rect[0]);
    }

    #[test]
    fn sidebar_places_match_mock_spacing() {
        let mut rt = new_meeting_runtime(1334.0, false);
        rt.update(|s, _| {
            s.config.features.memory = true;
            s.config.features.annotations = true;
            s.config.features.daily_check = true;
        });
        settle(&mut rt);

        let [sx, sy, sw, sh] = el(&rt, "nav").rect;
        let [wx, wy, ww, wh] = el(&rt, "nav-workspace").rect;
        let [hx, hy, hw, hh] = el(&rt, "nav-home").rect;
        assert_eq!((sw, hx - sx, sx + sw - hx - hw), (204.0, 8.0, 8.0));
        assert_eq!(wh, 48.0);

        let [x, y, w, h] = el(&rt, "nav-search").rect;
        assert_eq!(
            (wx + ww - x - w, y - wy, w, h, hy - wy - wh),
            (SIDEBAR_PAD, 10.0, 28.0, 28.0, 0.0)
        );
        let [lx, _, lw, _] = el(&rt, "nav-logo").rect;
        let [nx, _, _, _] = el(&rt, "nav-name").rect;
        let [cx, cy, cw, ch] = el(&rt, "nav-collapse").rect;
        assert_eq!(
            (lx - wx, nx - lx - lw),
            (SIDEBAR_PAD + ROW_PAD - 1.0, ITEM_GAP - 1.0)
        );
        assert_eq!((cx + cw, cy, cw, ch), (x, y, w, h));

        let notes = el(&rt, "nav-meetings");
        assert_eq!(
            (hh, notes.rect[3], notes.rect[1] - hy - hh),
            (ROW_H, ROW_H, ROW_GAP)
        );
        let [_, my, _, mh] = el(&rt, "view-memory").rect;
        assert!(rt.find("view-check").is_none());
        assert_eq!(el(&rt, "nav-annotations").rect[1] - my - mh, ROW_GAP);
        let elements = rt.elements();
        let children = |parent: &rune::ElementInfo| {
            let parent = parent.path.clone();
            elements.iter().filter(move |e| {
                e.path
                    .rsplit_once('/')
                    .is_some_and(|(path, _)| path == parent)
            })
        };
        let mut entries = children(&notes);
        let [ix, _, iw, _] = entries.next().expect("Notes icon").rect;
        let [tx, _, _, _] = entries.next().expect("Notes text").rect;
        assert_eq!(
            (ix - notes.rect[0], iw, tx - ix - iw),
            (ROW_PAD, ICON_SLOT, ITEM_GAP)
        );

        let profile = el(&rt, "profile-button");
        let [px, py, _, ph] = profile.rect;
        let mut entries = children(&profile);
        let [ix, _, iw, _] = entries.next().expect("profile icon slot").rect;
        let [tx, _, _, _] = entries.next().expect("profile name").rect;
        let [ax, ay, aw, ah] = entries.next().expect("profile avatar").rect;
        assert_eq!((ph, sy + sh - py - ph), (ROW_H, PROFILE_BOTTOM));
        assert_eq!((ix - px, iw, tx - ix - iw), (ROW_PAD, ICON_SLOT, ITEM_GAP));
        assert_eq!((aw, ah), (AVATAR_D, AVATAR_D));
        assert_eq!(
            (ax + aw / 2.0, ay + ah / 2.0),
            (ix + iw / 2.0, py + ph / 2.0)
        );
        let spills: Vec<_> = rt
            .overflow_warnings()
            .into_iter()
            .filter(|warning| warning.path.contains("profile-button"))
            .collect();
        assert!(spills.is_empty(), "{spills:?}");
    }

    /// A page, with the key of an element that sits in or under its header.
    fn chrome_page(name: &str) -> (rune::Runtime<State>, &'static str) {
        let mut rt = new_meeting_runtime(1334.0, false);
        let title = match name {
            "home" => "home-greeting",
            "tasks" => "tasks-header",
            "hex" => "settings-title",
            _ => "meetings-title-row",
        };
        rt.update(|s, _| match name {
            "home" => s.go_home(),
            "tasks" => s.set_view(View::Tasks),
            "hex" => s.open_hex(),
            _ => s.go_meetings(),
        });
        settle(&mut rt);
        (rt, title)
    }

    #[test]
    fn idle_titlebar_has_the_new_meeting_action_and_no_extra_band() {
        for caption in [0.0, crate::ui::TITLEBAR_H] {
            for name in ["home", "tasks", "meetings"] {
                let (mut rt, title) = chrome_page(name);
                with_insets(&mut rt, 0.0, caption);
                let header = el(&rt, "page-header");
                let button = el(&rt, TITLEBAR_NEW_MEETING);
                assert!(
                    button.path.starts_with(&format!("{}/", header.path)),
                    "{name}"
                );
                assert_eq!(count(&rt, TITLEBAR_NEW_MEETING), 1, "{name}");
                assert_eq!(
                    (header.rect[1], header.rect[3]),
                    (0.0, crate::ui::TITLEBAR_H),
                    "{name}"
                );
                assert_eq!(count(&rt, "top-bar"), 0, "{name}");
                assert!(
                    el(&rt, title).rect[1] >= header.rect[1] + header.rect[3],
                    "{name}"
                );
            }
        }
    }

    #[test]
    fn titlebar_new_meeting_is_reachable_with_sidebar_open_and_closed() {
        let mut ts = TextSystem::new(
            crate::ui::theme::fonts(),
            (crate::ui::theme::SANS, "Inter Variable"),
        );
        let want = ts
            .measure("New note", roles::CONTROL.medium().style(), 1.0)
            .0;
        let right_pad = Space::X14 - Space::X1;
        let fitted = Space::X9 + icons::INLINE + Space::X6 + want + right_pad;
        for (width, dark) in [1320.0, 1280.0, 1100.0, 900.0]
            .into_iter()
            .flat_map(|w| [(w, false), (w, true)])
        {
            let mut rt = new_meeting_runtime(width, false);
            let _prefs = own_prefs(&mut rt);
            rt.set_system_dark(dark);
            with_insets(&mut rt, 138.0, crate::ui::TITLEBAR_H);
            for (open, toggle) in [(true, "nav-collapse"), (false, "sidebar-toggle")] {
                assert_eq!(rt.state.sidebar_is_open(), open);
                let button = el(&rt, TITLEBAR_NEW_MEETING);
                assert!(
                    button
                        .path
                        .starts_with(&format!("{}/", el(&rt, "page-header").path))
                );
                assert_eq!(button.rect[1], 10.0);
                assert_eq!(button.rect[3], Size::CONTROL);
                assert!((button.rect[2] - fitted).abs() <= 0.5, "{width}");
                let button_right = button.rect[0] + button.rect[2];
                assert!((button_right - (width - 138.0)).abs() <= 0.5, "{width}");
                assert_eq!(button.fill, crate::ui::theme::palette(dark).chip);
                assert_eq!(button.radius, Radius::BUTTON);
                let elements = rt.elements();
                let icon = elements
                    .iter()
                    .find(|e| e.role == "icon" && e.path.starts_with(&button.path))
                    .expect("New note icon");
                let text = elements
                    .iter()
                    .find(|e| {
                        e.text.as_deref() == Some("New note") && e.path.starts_with(&button.path)
                    })
                    .expect("New note label");
                assert_eq!(icon.rect[2], icons::INLINE);
                assert!((icon.rect[0] - button.rect[0] - Space::X9).abs() <= 0.5);
                assert!((text.rect[0] - icon.rect[0] - icon.rect[2] - Space::X6).abs() <= 0.5);
                assert!(text.rect[2] + 0.5 >= want);
                let text_right = text.rect[0] + text.rect[2];
                assert!((button_right - text_right - right_pad).abs() <= 0.5);
                assert_eq!(count(&rt, TITLEBAR_NEW_MEETING), 1);
                assert_eq!(count(&rt, "nav-new-menu"), 0);
                tap(&mut rt, toggle);
            }
        }
    }

    #[test]
    fn titlebar_new_meeting_clears_caption_controls_at_390_and_360() {
        for width in [390.0, 360.0] {
            for dark in [false, true] {
                let mut rt = new_meeting_runtime(width, false);
                rt.set_system_dark(dark);
                let mut insets = rune::ChromeInsets::default();
                insets.leading = 32.0;
                insets.trailing = 138.0;
                insets.height = crate::ui::TITLEBAR_H;
                rt.set_chrome_insets(insets);
                settle(&mut rt);
                for page in ["home", "annotations", "settings"] {
                    rt.update(|s, _| match page {
                        "annotations" => {
                            s.config.features.annotations = true;
                            s.annotations.open = true;
                        }
                        "settings" => s.open_hex(),
                        _ => s.go_home(),
                    });
                    settle(&mut rt);
                    for drawer in [false, true] {
                        assert_eq!(rt.state.sidebar_is_open(), drawer, "{page}");
                        let button = el(&rt, TITLEBAR_NEW_MEETING);
                        let header = el(&rt, "page-header");
                        assert_eq!(&button.rect[1..], &[10.0, 28.0, 28.0], "{page}");
                        assert!(button.path.starts_with(&format!("{}/", header.path)));
                        assert!(button.label.as_deref().unwrap().starts_with("New note"));
                        assert!(button.help.is_some());
                        let elements = rt.elements();
                        let icon = elements
                            .iter()
                            .find(|e| e.role == "icon" && e.path.starts_with(&button.path))
                            .expect("New note icon");
                        assert_eq!(icon.rect[2], icons::INLINE);
                        assert!((icon.rect[0] - button.rect[0] - Space::X7).abs() <= 0.5);
                        assert!((icon.rect[1] - button.rect[1] - Space::X7).abs() <= 0.5);
                        assert!(!elements.iter().any(|e| {
                            e.text.as_deref() == Some("New note")
                                && e.path.starts_with(&button.path)
                        }));
                        assert!(button.rect[0] >= 32.0);
                        assert!(el(&rt, "sidebar-toggle").rect[0] >= 32.0);
                        let right = if page == "annotations" {
                            let annotation = el(&rt, "new-annotation");
                            assert_eq!(&annotation.rect[1..], &[10.0, 28.0, 28.0]);
                            assert_eq!(annotation.label.as_deref(), Some("New annotation"));
                            assert!(button.rect[0] + button.rect[2] <= annotation.rect[0]);
                            annotation.rect[0] + annotation.rect[2]
                        } else {
                            button.rect[0] + button.rect[2]
                        };
                        assert_eq!(right, width - 138.0, "{page}");
                        tap(&mut rt, "sidebar-toggle");
                    }
                }
            }
        }
    }

    #[test]
    fn header_row_keeps_window_drag_and_caption_inset() {
        const CAPTION: f32 = 138.0;
        for name in ["home", "tasks", "meetings", "hex"] {
            let (mut rt, _) = chrome_page(name);
            with_insets(&mut rt, CAPTION, crate::ui::TITLEBAR_H);
            let header = el(&rt, "page-header");
            let prefix = format!("{}/", header.path);
            for e in rt.elements().iter().filter(|e| e.path.starts_with(&prefix)) {
                let right = e.rect[0] + e.rect[2];
                assert!(right <= 1334.0 - CAPTION + 0.5, "{name}: {:?}", e.key);
            }
            // A press in the header's empty middle moves the window.
            let (x, y) = (header.rect[0] + header.rect[2] / 2.0, 24.0);
            rt.pointer_move(x, y);
            rt.pointer_down(x, y);
            rt.pointer_move(x + 9.0, y);
            let action = rt.take_titlebar_action();
            assert_eq!(action, Some(rune::TitlebarAction::Drag), "{name}");
            rt.pointer_up(x, y);
        }
    }

    #[test]
    fn docked_sidebar_headers_drag_from_empty_space() {
        for (name, sidebar) in [("home", "nav"), ("hex", "settings-sidebar")] {
            let (mut rt, _) = chrome_page(name);
            let [x, y, w, _] = el(&rt, sidebar).rect;
            let (x, y) = (x + w / 2.0, y + 24.0);
            rt.pointer_down(x, y);
            rt.pointer_move(x + 9.0, y);
            assert_eq!(
                rt.take_titlebar_action(),
                Some(rune::TitlebarAction::Drag),
                "{name}"
            );
            rt.pointer_up(x, y);
            tap(&mut rt, "nav-search");
            assert_eq!(rt.take_titlebar_action(), None, "{name}");
            assert!(rt.state.finder.is_some(), "{name}");
        }
    }

    #[test]
    fn collapsing_docked_sidebar_preserves_content_path() {
        let (mut rt, _) = chrome_page("hex");
        let path = el(&rt, "hex-scroll").path;
        tap(&mut rt, "nav-collapse");
        assert_eq!(el(&rt, "hex-scroll").path, path);
        tap(&mut rt, "sidebar-toggle");
        assert_eq!(el(&rt, "hex-scroll").path, path);
    }

    /// A toggle saves the sidebar preference, which every other test's `State::new` reads from
    /// the shared folder. A test that toggles keeps its own folder.
    fn own_prefs(rt: &mut rune::Runtime<State>) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        rt.state.store.root = dir.path().to_owned();
        dir
    }

    fn ctrl_backslash(rt: &mut rune::Runtime<State>) {
        rt.update(|s, tx| {
            let mods = rune::Mods {
                ctrl: true,
                ..Default::default()
            };
            let key = rune::Key::Command('\\');
            assert!(crate::ui::on_key(s, &rune::KeyEvent { key, mods }, tx));
        });
        settle(rt);
    }

    #[test]
    fn the_toggles_and_ctrl_backslash_open_and_close_the_sidebar() {
        // Open: the toggle is in the sidebar. Closed: one toggle and one search at the top left.
        let mut rt = new_meeting_runtime(1334.0, false);
        let _prefs = own_prefs(&mut rt);
        // A hidden sidebar leaves no divider strip at the window's edge.
        let keys = [
            "nav-collapse",
            "sidebar-toggle",
            "top-bar",
            "nav-search",
            "sidebar-divider",
        ];
        let shown = |rt: &rune::Runtime<State>| keys.map(|k| count(rt, k));
        assert_eq!(shown(&rt), [1, 0, 0, 1, 1]);
        tap(&mut rt, "nav-collapse");
        assert_eq!(shown(&rt), [0, 1, 0, 1, 0]);
        assert!(el(&rt, "sidebar-toggle").rect[0] < 40.0);
        tap(&mut rt, "sidebar-toggle");
        assert_eq!(shown(&rt), [1, 0, 0, 1, 1]);
        for open in [false, true] {
            ctrl_backslash(&mut rt);
            assert_eq!(rt.state.sidebar_is_open(), open);
        }
    }

    #[test]
    fn hex_settings_toggle_and_ctrl_backslash_control_the_settings_list() {
        let (mut rt, _) = chrome_page("hex");
        let width = |rt: &rune::Runtime<State>| el(rt, "settings-sidebar").rect[2];
        assert!(width(&rt) > 0.0);
        tap(&mut rt, "nav-collapse");
        assert_eq!((width(&rt), count(&rt, "sidebar-divider")), (0.0, 0));
        assert!(el(&rt, "sidebar-toggle").rect[0] < 40.0);
        for shown in [true, false] {
            ctrl_backslash(&mut rt);
            assert_eq!(width(&rt) > 0.0, shown);
            assert_eq!(count(&rt, "sidebar-divider"), usize::from(shown));
        }
        tap(&mut rt, "sidebar-toggle");
        assert!(width(&rt) > 0.0);
    }

    #[test]
    fn focus_follows_the_toggle_that_unmounts() {
        let mut rt = new_meeting_runtime(1334.0, false);
        let _prefs = own_prefs(&mut rt);
        rt.update(|_, tx| tx.focus("nav-collapse", true));
        rt.frame(0.0);
        rt.update(press_toggle);
        settle(&mut rt);
        rt.update(|_, tx| assert_eq!(tx.focused(), Some("sidebar-toggle")));
    }

    #[test]
    fn the_sidebar_top_is_the_same_on_every_page() {
        let mut rt = new_meeting_runtime(1334.0, false);
        rt.update(|s, _| {
            s.config.features.people = true;
            s.config.features.memory = true;
        });
        type Open = fn(&mut State);
        let pages: [(&str, Open); 6] = [
            ("home", |s| s.go_home()),
            ("tasks", |s| s.set_view(View::Tasks)),
            ("people", |s| s.open_people()),
            ("companies", |s| s.companies.open = true),
            ("memory", |s| s.open_memory()),
            ("hex", |s| s.open_hex()),
        ];
        for (name, open) in pages {
            rt.update(|s, _| {
                s.companies.open = false;
                open(s);
            });
            settle(&mut rt);
            let list = rt.elements();
            let side = ["nav", "settings-sidebar", "page-header"];
            let tops = list
                .iter()
                .filter(|e| side.contains(&e.key.as_deref().unwrap_or_default()));
            assert!(tops.map(|e| e.rect[1]).all(|y| y == 0.0), "{name}");
            assert_eq!(count(&rt, "top-bar"), 0, "{name}");
        }
    }

    #[test]
    fn settings_sidebar_matches_the_main_sidebar() {
        for (width, height) in [(1334.0, 900.0), (390.0, 844.0)] {
            for dark in [false, true] {
                let mut rt = identity_rt(width, height, dark);
                ensure_open(&mut rt);
                rt.frame(0.0);
                let home = el(&rt, "nav");

                rt.update(|s, _| s.open_hex());
                settle(&mut rt);
                if width < 600.0 {
                    key_backslash(&mut rt);
                }
                rt.frame(0.0);

                let key = if width < 600.0 {
                    "settings-drawer"
                } else {
                    "settings-sidebar"
                };
                let settings = el(&rt, key);
                let context = format!("width {width}, dark {dark}");
                assert_eq!(settings.fill, home.fill, "{context}");
                assert_eq!(settings.rect[2], home.rect[2], "{context}");
                let workspace = el(&rt, "nav-workspace");
                let back = el(&rt, "settings-back");
                assert!(
                    workspace.path.starts_with(&format!("{}/", settings.path)),
                    "{context}"
                );
                assert_eq!(workspace.rect[1], settings.rect[1], "{context}");
                assert!(workspace.rect[1] < back.rect[1], "{context}");
            }
        }
    }

    #[test]
    fn logo_tip_follows_the_theme_accent() {
        for (dark, sidebar_tip, page_tip) in
            [(false, "#b8cf6c", "#55682a"), (true, "#b7ce64", "#b7ce64")]
        {
            let mut rt = chrome_page("hex").0;
            rt.set_system_dark(dark);
            settle(&mut rt);
            let logo = el(&rt, "nav-logo");
            assert_eq!(&logo.rect[2..], &[18.0, 18.0]);
            let workspace = el(&rt, "nav-workspace");
            let sidebar = el(&rt, "settings-sidebar");
            let header = el(&rt, "page-header");
            assert!(logo.path.starts_with(&format!("{}/", workspace.path)));
            assert!(workspace.path.starts_with(&format!("{}/", sidebar.path)));
            assert!(!logo.path.starts_with(&format!("{}/", header.path)));
            assert_eq!(workspace.rect[3], 48.0);
            let ink = el(&rt, "nav-name").text_color.expect("workspace label ink");
            let tip = rune::color::hex(sidebar_tip).expect("sidebar tip colour");
            assert_eq!(logo_tints(&rt, &logo.path), [ink, tip], "dark={dark}");

            let rt = identity_rt(390.0, 844.0, dark);
            let logo = el(&rt, "nav-logo");
            let header = el(&rt, "page-header");
            assert!(logo.path.starts_with(&format!("{}/", header.path)));
            let page = super::super::theme::palette(dark);
            let tip = rune::color::hex(page_tip).expect("page tip colour");
            assert_eq!(logo_tints(&rt, &logo.path), [page.ink, tip], "dark={dark}");
        }
    }

    fn logo_tints(rt: &rune::Runtime<State>, logo_path: &str) -> Vec<Color> {
        let elements = rt.elements();
        let prefix = format!("{logo_path}/");
        elements
            .iter()
            .filter(|e| e.path.starts_with(&prefix))
            .filter_map(|e| e.text_color)
            .collect()
    }

    const INVENTED_MEETING_ID: &str = "1800000000000-9";
    fn invented_meeting() -> sidenote::core::Meeting {
        let title = "Invented identity standup";
        sidenote::core::Meeting {
            source_device_id: None,
            folder: std::path::PathBuf::from(format!("synthetic/{INVENTED_MEETING_ID}")),
            device: None,
            id: INVENTED_MEETING_ID.into(),
            title: title.into(),
            diary_title: String::new(),
            summary: sidenote::core::Summary {
                title: title.into(),
                ..Default::default()
            },
            summary_raw: String::new(),
            draft_raw: String::new(),
            transcript_raw: String::new(),
            routed: None,
            routed_revision: String::new(),
            summary_language: None,
            interrupted: false,
            notes_freshness: Default::default(),
            notes: String::new(),
            lines: Default::default(),
            started: None,
            minutes: None,
            export_path: None,
            tags: Vec::new(),
            search: title.to_lowercase().into(),
        }
    }
    fn identity_rt(width: f32, height: f32, dark: bool) -> rune::Runtime<State> {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.go_home();
        let runner = sidenote::core::Runner {
            name: "Fixture runner".into(),
            program: "fixture-runner".into(),
            args: Vec::new(),
            stdin: false,
            tools: false,
            model: None,
        };
        state.runner = Some(runner.name.clone());
        state.runner_found = [runner.name.clone()].into_iter().collect();
        state.runners = vec![runner];
        state.runner_error = None;
        crate::ui::updates::settings_fixture(&mut state);
        let probed = sidenote::updates::ListenerStatus {
            ready: true,
            ..Default::default()
        };
        state.listener_probed(Some(probed), None);
        let mut rt = Runtime::with_text(
            state,
            crate::ui::view,
            (width, height),
            Env::default(),
            TextSystem::new(
                crate::ui::theme::fonts(),
                (crate::ui::theme::SANS, "Inter Variable"),
            ),
        );
        rt.on_key = Some(crate::ui::on_key);
        rt.set_system_dark(dark);
        settle(&mut rt);
        rt
    }
    fn key_backslash(rt: &mut rune::Runtime<State>) {
        rt.key(rune::KeyEvent {
            key: rune::Key::Command('\\'),
            mods: rune::Mods {
                ctrl: true,
                ..Default::default()
            },
        });
        settle(rt);
    }
    fn assert_full_identity(rt: &rune::Runtime<State>, width: f32) {
        let mut ts = TextSystem::new(
            crate::ui::theme::fonts(),
            (crate::ui::theme::SANS, "Inter Variable"),
        );
        let want = ts.measure("Sidenote", roles::WORDMARK.style(), 1.0).0;
        assert_eq!(count(rt, "nav-workspace"), 1);
        let workspace = el(rt, "nav-workspace");
        assert_eq!(workspace.rect[3], 48.0);
        assert_eq!(count(rt, "nav-logo"), 1);
        let logo = el(rt, "nav-logo");
        assert_eq!(&logo.rect[2..], &[18.0, 18.0]);
        assert!(logo.path.starts_with(&format!("{}/", workspace.path)));
        assert_eq!(count(rt, "nav-name"), 1);
        let name = el(rt, "nav-name");
        assert_eq!(name.text.as_deref(), Some("Sidenote"));
        assert!(name.path.starts_with(&format!("{}/", workspace.path)));
        assert!(name.rect[2] + 0.5 >= want);
        let right = name.rect[0] + name.rect[2];
        assert!(name.rect[0] >= workspace.rect[0] - 0.5);
        assert!(right <= workspace.rect[0] + workspace.rect[2] + 0.5);
        let header = el(rt, "page-header");
        assert!(!logo.path.starts_with(&format!("{}/", header.path)));
        let [ax, ay, aw, ah] = workspace.rect;
        let [bx, by, bw, bh] = header.rect;
        assert!(
            ax + aw <= bx + 0.5
                || bx + bw <= ax + 0.5
                || ay + ah <= by + 0.5
                || by + bh <= ay + 0.5
        );
        if width >= 600.0 {
            let collapse = el(rt, "nav-collapse");
            let search = el(rt, "nav-search");
            assert!(right <= collapse.rect[0] + 0.5);
            assert!(search.path.starts_with(&format!("{}/", workspace.path)));
            assert!(collapse.rect[0] + collapse.rect[2] <= search.rect[0] + 0.5);
        }
    }
    fn assert_compact_identity(rt: &rune::Runtime<State>) {
        assert_eq!(count(rt, "nav-workspace"), 0);
        assert_eq!(count(rt, "nav-logo"), 1);
        let logo = el(rt, "nav-logo");
        assert_eq!(&logo.rect[2..], &[18.0, 18.0]);
        let header = el(rt, "page-header");
        assert!(logo.path.starts_with(&format!("{}/", header.path)));
        assert_eq!(logo.label.as_deref(), Some("Sidenote"));
        assert_eq!(count(rt, "nav-caret"), 0);
    }
    fn ensure_open(rt: &mut rune::Runtime<State>) {
        if !rt.state.sidebar_is_open() {
            tap(rt, "sidebar-toggle");
        }
        assert!(rt.state.sidebar_is_open());
    }
    fn visit(rt: &mut rune::Runtime<State>, width: f32, key: &str, page: Page) {
        ensure_open(rt);
        tap(rt, key);
        assert!(rt.state.page() == page);
        ensure_open(rt);
        assert_full_identity(rt, width);
    }
    #[test]
    fn workspace_identity_is_in_the_sidebar_on_every_page() {
        use sidenote::hex_install::Installation::Missing;
        for (width, height) in [(1334.0, 900.0), (390.0, 844.0)] {
            for dark in [false, true] {
                let mut rt = identity_rt(width, height, dark);
                rt.update(|s, _| {
                    s.config.features.tasks = true;
                    s.config.features.people = true;
                    s.config.features.memory = true;
                    s.config.features.daily_check = true;
                    s.config.features.annotations = true;
                    // Other fixtures can leave scanned rows above the invented meeting.
                    s.meetings = vec![invented_meeting()];
                    s.refresh_list();
                    s.rebuild_nav();
                    s.hex.setup_on_missing = true;
                });
                visit(&mut rt, width, "view-tasks", Page::Tasks);
                rt.state.hex_installation_checked(Missing, None);
                assert!(rt.state.page() == Page::Tasks);
                visit(&mut rt, width, "nav-home", Page::Home);
                ensure_open(&mut rt);
                tap(&mut rt, "nav-meetings");
                assert!(rt.state.page() == Page::Meetings);
                assert!(rt.state.selected.is_none());
                // Navigation closes the phone drawer, exposing the meeting row to clicks.
                assert!(!rt.state.narrow.get() || !rt.state.sidebar_is_open());
                settle(&mut rt);
                tap(&mut rt, &format!("meeting-{INVENTED_MEETING_ID}"));
                assert_eq!(rt.state.selected.as_deref(), Some(INVENTED_MEETING_ID));
                assert!(rt.state.page() == Page::Meetings);
                ensure_open(&mut rt);
                assert_full_identity(&rt, width);
                visit(&mut rt, width, "nav-meetings", Page::Meetings);
                assert!(rt.state.selected.is_none());
                visit(&mut rt, width, "view-tasks", Page::Tasks);
                visit(&mut rt, width, "nav-people", Page::People);
                visit(&mut rt, width, "view-memory", Page::Memory);
                visit(&mut rt, width, "nav-annotations", Page::Annotations);
                rt.update(|s, _| s.open_check());
                rt.frame(0.0);
                rt.settle_all();
                rt.frame(0.0);
                assert!(rt.state.page() == Page::Check);
                ensure_open(&mut rt);
                tap(&mut rt, "profile-button");
                tap(&mut rt, "profile-menu-item4");
                assert!(rt.state.page() == Page::Hex);
                ensure_open(&mut rt);
                assert_full_identity(&rt, width);
                assert_eq!(count(&rt, "nav-collapse"), usize::from(width >= 600.0));
                assert_eq!(count(&rt, "sidebar-toggle"), usize::from(width < 600.0));
                assert_eq!(count(&rt, "nav-search"), 1);
            }
        }
    }
    #[test]
    fn workspace_has_no_switcher_caret_in_light_dark_and_phone_drawers() {
        for (width, height) in [(1320.0, 900.0), (390.0, 844.0)] {
            for dark in [false, true] {
                let mut rt = identity_rt(width, height, dark);
                let _prefs = own_prefs(&mut rt);
                rt.update(|s, _| {
                    s.config.features.tasks = true;
                    s.config.features.people = true;
                    s.config.features.memory = true;
                    s.config.features.annotations = true;
                    s.config.features.daily_check = true;
                    s.rebuild_nav();
                });
                let narrow = width < 600.0;
                let check = |rt: &rune::Runtime<State>, sidebar: &str, page: &str| {
                    let context = format!("{page}, width {width}, dark {dark}");
                    assert_eq!(count(rt, "nav-caret"), 0, "{context}");
                    assert!(
                        rt.accessibility_tree()
                            .nodes
                            .iter()
                            .all(|(_, node)| node.author_id() != Some("nav-caret")),
                        "{context}: caret reached the accessibility tree"
                    );
                    let sidebar = el(rt, sidebar);
                    let workspace = el(rt, "nav-workspace");
                    assert_eq!(sidebar.rect[2], 204.0, "{context}");
                    assert!(
                        workspace.path.starts_with(&format!("{}/", sidebar.path)),
                        "{context}"
                    );
                    let (toggle, other_toggle, parent) = if narrow {
                        ("sidebar-toggle", "nav-collapse", el(rt, "page-header"))
                    } else {
                        ("nav-collapse", "sidebar-toggle", workspace)
                    };
                    assert_eq!(count(rt, other_toggle), 0, "{context}");
                    for key in [toggle, "nav-search"] {
                        assert_eq!(count(rt, key), 1, "{context}: {key}");
                        assert!(
                            el(rt, key).path.starts_with(&format!("{}/", parent.path)),
                            "{context}: {key} left its parent"
                        );
                    }
                };
                for (key, page) in [
                    ("nav-home", Page::Home),
                    ("nav-meetings", Page::Meetings),
                    ("view-tasks", Page::Tasks),
                    ("nav-people", Page::People),
                    ("view-memory", Page::Memory),
                    ("nav-annotations", Page::Annotations),
                ] {
                    visit(&mut rt, width, key, page);
                    check(&rt, "nav", key);
                }
                rt.update(|s, _| s.open_check());
                rt.frame(0.0);
                rt.settle_all();
                rt.frame(0.0);
                ensure_open(&mut rt);
                check(&rt, "nav", "nav-home");
                tap(&mut rt, "profile-button");
                tap(&mut rt, "profile-menu-item4");
                assert!(rt.state.page() == Page::Hex);
                ensure_open(&mut rt);
                assert_full_identity(&rt, width);
                let settings = if narrow {
                    "settings-drawer"
                } else {
                    "settings-sidebar"
                };
                check(&rt, settings, "Settings");
            }
        }
    }

    #[test]
    fn workspace_identity_compacts_and_restores_through_toggle() {
        for (width, height) in [(1334.0, 900.0), (390.0, 844.0)] {
            for dark in [false, true] {
                let mut rt = identity_rt(width, height, dark);
                let _prefs = own_prefs(&mut rt);
                ensure_open(&mut rt);
                assert_full_identity(&rt, width);
                let open_toggle = if width >= 600.0 {
                    "nav-collapse"
                } else {
                    "sidebar-toggle"
                };
                rt.update(|_, tx| tx.focus(open_toggle, true));
                settle(&mut rt);
                key_backslash(&mut rt);
                assert!(!rt.state.sidebar_is_open());
                assert_compact_identity(&rt);
                rt.update(|_, tx| assert_eq!(tx.focused(), Some("sidebar-toggle")));
                assert!(el(&rt, "sidebar-toggle").focus_visible);
                key_backslash(&mut rt);
                assert!(rt.state.sidebar_is_open());
                assert_full_identity(&rt, width);
                rt.update(|_, tx| assert_eq!(tx.focused(), Some(open_toggle)));
                assert!(el(&rt, open_toggle).focus_visible);
                rt.update(|s, _| {
                    set_recording(s);
                });
                ensure_open(&mut rt);
                assert_full_identity(&rt, width);
                tap(&mut rt, open_toggle);
                assert_compact_identity(&rt);
                rt.update(|_, tx| assert_eq!(tx.focused(), Some("sidebar-toggle")));
                assert_eq!(count(&rt, "rail-recording"), 1);
                assert_eq!(el(&rt, "nav").rect[2], RAIL);
                let notes = el(&rt, "nav-meetings");
                assert_eq!(notes.label.as_deref(), Some("Notes"));
                assert_eq!(notes.help.as_deref(), Some("Notes"));
                tap(&mut rt, "sidebar-toggle");
                assert_full_identity(&rt, width);
                rt.update(|_, tx| assert_eq!(tx.focused(), Some(open_toggle)));
                assert_eq!(count(&rt, "rail-recording"), 0);
            }
        }
    }
    #[test]
    fn workspace_hover_does_not_take_editor_focus() {
        fn type_text(rt: &mut rune::Runtime<State>, text: &str) {
            rt.key(rune::KeyEvent {
                key: rune::Key::Text(text.into()),
                mods: rune::Mods::default(),
            });
            rt.frame(0.0);
        }
        fn hover(rt: &mut rune::Runtime<State>, key: &str) {
            let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
            rt.pointer_move(x, y);
            rt.frame(0.0);
        }
        for (width, height) in [(1334.0, 900.0), (390.0, 844.0)] {
            for dark in [false, true] {
                let mut rt = identity_rt(width, height, dark);
                tap(&mut rt, "ask-input");
                type_text(&mut rt, "invented ask probe 7Q");
                assert_eq!(rt.state.question.text, "invented ask probe 7Q");
                assert!(rt.state.question.focused);
                if !rt.state.sidebar_is_open() {
                    key_backslash(&mut rt);
                }
                assert!(rt.state.sidebar_is_open());
                hover(&mut rt, "nav-logo");
                hover(&mut rt, "nav-name");
                assert!(rt.state.question.focused);
                assert_eq!(rt.state.question.text, "invented ask probe 7Q");
                type_text(&mut rt, "-again");
                assert_eq!(rt.state.question.text, "invented ask probe 7Q-again");
                rt.update(|s, _| s.open_hex());
                settle(&mut rt);
                ensure_open(&mut rt);
                tap(&mut rt, "hex-filter");
                type_text(&mut rt, "invented settings probe 7Q");
                assert!(
                    rt.state
                        .hex
                        .filter
                        .text
                        .contains("invented settings probe 7Q")
                );
                assert!(rt.state.hex.filter.focused);
                hover(&mut rt, "nav-logo");
                hover(&mut rt, "nav-name");
                assert!(rt.state.hex.filter.focused);
                assert!(
                    rt.state
                        .hex
                        .filter
                        .text
                        .contains("invented settings probe 7Q")
                );
                type_text(&mut rt, "-again");
                assert!(
                    rt.state
                        .hex
                        .filter
                        .text
                        .contains("invented settings probe 7Q-again")
                );
            }
        }
    }

    fn profile_recorder_fixture(meetings_on: bool) -> Runtime<State> {
        use sidenote::hex_engine::{Feature, Support};
        crate::test_paths::isolate();
        let mut state = State::new();
        crate::ui::updates::settings_fixture(&mut state);
        state.listener_probed(
            Some(sidenote::updates::ListenerStatus {
                ready: true,
                preparing: false,
                error: None,
            }),
            None,
        );
        state.hex_set_caps(
            [
                (Feature::SettingsGet, Support::Supported),
                (Feature::SettingsSet, Support::Supported),
            ]
            .into(),
        );
        state.hex.settings = vec![
            serde_json::from_value(serde_json::json!({
                "key": "meetings.enabled", "value": meetings_on,
                "kind": "bool", "writable": true, "available": true
            }))
            .unwrap(),
        ];
        state.hex.installation = sidenote::hex_install::Installation::Installed {
            version: "test".into(),
            exe: "fixture/hex.exe".into(),
        };
        let mut status = hex::notes_stop_tests::status(false);
        status
            .labs
            .states
            .insert("meetings".into(), Some(meetings_on));
        state.hex.status = Some(Ok(status));
        state.hex.meetings_auto_failures = 2;
        state.ai_notes.settings = Some(sidenote::core::notes::NotesSettings {
            engine: "app".into(),
            helper: Some(sidenote::core::notes::Helper::Claude),
            ..Default::default()
        });
        state.ai_notes.error = Some("synthetic helper failure".into());
        state.nav.profile_menu = true;
        let view = |s: &State, _: &mut rune::Cx<State>| {
            let mut layer = Vec::new();
            let page = super::super::theme::palette(true);
            let sidebar = super::super::theme::sidebar_palette(true, page);
            let trigger = profile(s, sidebar, page, true, &mut layer);
            col().child(trigger).children(layer)
        };
        let mut rt = Runtime::new(state, view, (400.0, 600.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt
    }

    #[test]
    fn profile_summary_item_opens_the_connect_section() {
        sidenote::recorder::set_native_ready_for_tests(Some(true));
        let mut rt = profile_recorder_fixture(true);
        assert_eq!(hex::recorder_state(&rt.state), hex::RecorderState::Ready);
        assert_eq!(
            el(&rt, "profile-fix").label.as_deref(),
            Some("Meeting summary needs attention. Fix")
        );
        tap(&mut rt, "profile-fix");
        let section = rt.state.hex.section;
        let on_hex = rt.state.on_hex();
        sidenote::recorder::set_native_ready_for_tests(None);
        assert!(on_hex);
        assert_eq!(section, hex::Section::Connect);
    }

    #[test]
    fn profile_native_fix_item_opens_the_recording_settings() {
        let mut rt = profile_recorder_fixture(true);
        rt.state.ai_notes.error = None;
        settle(&mut rt);
        let want = if cfg!(target_os = "linux") {
            hex::RecorderState::NeedsAttention(hex::RecorderAction::Unavailable)
        } else {
            hex::RecorderState::NeedsAttention(hex::RecorderAction::Fix)
        };
        assert_eq!(hex::recorder_state(&rt.state), want);
        assert!(!want.label().contains("Hex"), "{}", want.label());
        assert!(!want.guidance().contains("Hex"), "{}", want.guidance());
        tap(&mut rt, "profile-fix");
        assert!(rt.state.on_hex());
        assert_eq!(rt.state.hex.section, hex::Section::Meetings);
    }

    #[test]
    fn profile_menu_accepts_enter_arrows_and_escape() {
        use rune::Key::{Down, Enter, Escape, Tab, Up};
        use rune::{Env, Runtime};
        crate::test_paths::isolate();
        let view = |s: &State, _: &mut rune::Cx<State>| {
            let mut layer = Vec::new();
            let page = super::super::theme::palette(true);
            let sidebar = super::super::theme::sidebar_palette(true, page);
            let trigger = profile(s, sidebar, page, true, &mut layer);
            col().child(trigger).children(layer)
        };
        let mut rt = Runtime::new(State::new(), view, (400.0, 600.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let keys = [Tab, Enter, Down, Down, Up, Escape];
        let [trigger, opened, first, next, back, closed] = keys.map(|key| {
            rt.key(key.into());
            rt.frame(0.016);
            rt.elements().into_iter().find(|e| e.focused).unwrap()
        });
        assert_eq!(trigger.key.as_deref(), Some("profile-button"));
        assert_eq!(opened.role, "menuitem");
        assert_ne!(first.key, next.key);
        assert_eq!(first.key, back.key);
        assert_eq!(closed.key, trigger.key);
        assert!(!rt.state.nav.profile_menu);
    }

    #[test]
    fn home_sidebar_has_the_approved_dimensions_and_place_order() {
        crate::test_paths::isolate();
        let mut s = State::new();
        s.config.features.tasks = true;
        s.config.features.people = true;
        s.config.features.annotations = true;
        s.config.features.memory = true;
        s.config.features.daily_check = true;

        s.config.features.other_devices = true;
        s.nav.peers = 1;
        let (places, peers) = places(&s);
        let names: Vec<_> = places.iter().map(|place| place.name).collect();
        let expected = "Home, Notes, Diary, Tasks, People, Memory, Annotations";
        assert_eq!(
            (Size::NAV, WIDE, names.join(", ").as_str()),
            (30.0, Size::SIDEBAR, expected)
        );

        let glyphs = [
            "solar-home-smile",
            "solar-document",
            "solar-calendar-minimalistic",
            "solar-check-circle",
            "solar-users-group-rounded",
            "solar-pin",
            "solar-pen",
        ];
        for (place, glyph) in places.iter().zip(glyphs) {
            icons::assert_solar_weights(place.icon, glyph);
        }
        icons::assert_solar_weights(peers.unwrap().icon, "solar-monitor-smartphone");
    }

    #[test]
    fn sidebar_places_annotations_after_memory_and_selects_home_for_check() {
        let mut s = State::new();
        s.config.features.tasks = true;
        s.config.features.people = true;
        s.config.features.annotations = true;
        s.config.features.memory = true;
        s.config.features.daily_check = true;
        s.open_check();
        s.check.latest.high = 2;
        assert!(s.page() == Page::Check);
        let (places, _) = places(&s);
        let keys: Vec<_> = places.iter().map(|place| place.key).collect();
        assert!(places.iter().any(|place| place.key == "nav-home"
            && !place.active
            && place.count.is_none()
            && place.help == "Home, 2 open high-severity findings"));
        assert!(
            places
                .iter()
                .any(|place| place.key == "nav-diary" && place.active)
        );
        let notes = keys.iter().position(|key| *key == "nav-meetings");
        let diary = keys.iter().position(|key| *key == "nav-diary");
        let memory = keys.iter().position(|key| *key == "view-memory");
        let annotations = keys.iter().position(|key| *key == "nav-annotations");
        assert_eq!(
            (notes, diary, memory, annotations),
            (Some(1), Some(2), Some(5), Some(6)),
            "{keys:?}"
        );
    }

    #[test]
    fn home_sidebar_hides_disabled_experiments() {
        let mut state = State::new();
        state.config.features.tasks = true;
        state.config.features.people = false;
        state.config.features.memory = false;
        state.config.features.daily_check = true;
        state.config.features.annotations = false;
        let (places, _) = places(&state);
        assert_eq!(
            places.iter().map(|place| place.name).collect::<Vec<_>>(),
            ["Home", "Notes", "Tasks"]
        );
    }

    fn patch_rect(rt: &rune::Runtime<State>) -> [f32; 4] {
        el(rt, "phone-drawer-titlebar-patch").rect
    }

    fn assert_patch_flush_and_sidebar_filled(rt: &rune::Runtime<State>, dark: bool, drawer: &str) {
        let context = format!("dark {dark}, {drawer}");
        let patch = patch_rect(rt);
        for (got, want) in patch.iter().zip([0.0, 0.0, WIDE, 48.0]) {
            assert!((got - want).abs() <= 0.5, "{context}: patch {patch:?}");
        }
        // The samples sit inside the patch and the drawer, away from the glyphs.
        assert!(patch[0] <= 10.0 && 10.0 <= patch[0] + patch[2], "{context}");
        assert!(patch[1] <= 10.0 && 10.0 <= patch[1] + patch[3], "{context}");
        let drawer_el = el(rt, drawer);
        assert!(
            drawer_el.rect[0] <= 10.0
                && 10.0 <= drawer_el.rect[0] + drawer_el.rect[2]
                && drawer_el.rect[1] <= 49.0
                && 49.0 <= drawer_el.rect[1] + drawer_el.rect[3],
            "{context}: drawer {:?}",
            drawer_el.rect
        );
        assert!(
            (drawer_el.rect[1] - 48.0).abs() <= 0.5,
            "{context}: drawer stays below the title bar, {:?}",
            drawer_el.rect
        );
        let page = super::super::theme::palette(dark);
        let sidebar = super::super::theme::sidebar_palette(dark, page);
        assert_eq!(
            el(rt, "phone-drawer-titlebar-patch").fill,
            drawer_el.fill,
            "{context}"
        );
        assert_eq!(drawer_el.fill, sidebar.side, "{context}");
        let header = el(rt, "page-header");
        let toggle = el(rt, "sidebar-toggle");
        assert!(
            toggle.path.starts_with(&format!("{}/", header.path)),
            "{context}: the toggle stays in the header"
        );
        assert!(toggle.rect[0] + toggle.rect[2] <= WIDE + 0.5, "{context}");
        let search = el(rt, "nav-search");
        assert!(
            search.path.starts_with(&format!("{}/", header.path)),
            "{context}: the search stays in the header"
        );
        assert!(search.rect[0] + search.rect[2] <= WIDE + 0.5, "{context}");
    }

    #[test]
    fn phone_drawer_continues_sidebar_colour_through_titlebar() {
        for dark in [false, true] {
            let mut rt = identity_rt(390.0, 844.0, dark);
            assert!(!rt.state.sidebar_is_open());
            assert_eq!(count(&rt, "phone-drawer-titlebar-patch"), 0);
            tap(&mut rt, "sidebar-toggle");
            assert!(rt.state.sidebar_is_open());
            assert_eq!(count(&rt, "phone-drawer-titlebar-patch"), 1);
            assert_eq!(count(&rt, "sidebar-toggle"), 1);
            assert_eq!(count(&rt, "nav-search"), 1);
            assert_patch_flush_and_sidebar_filled(&rt, dark, "nav");
            tap(&mut rt, "sidebar-toggle");
            assert!(!rt.state.sidebar_is_open());
            assert_eq!(count(&rt, "phone-drawer-titlebar-patch"), 0);
        }
    }

    #[test]
    fn phone_drawer_header_controls_keep_focus_and_caption_clearance() {
        for dark in [false, true] {
            for settings in [false, true] {
                let context = format!("dark {dark}, settings {settings}");
                let mut rt = identity_rt(390.0, 844.0, dark);
                if settings {
                    rt.update(|s, _| s.open_hex());
                    settle(&mut rt);
                }
                with_insets(&mut rt, 138.0, crate::ui::TITLEBAR_H);
                let check_clearance = |rt: &rune::Runtime<State>| {
                    let header = el(rt, "page-header");
                    let prefix = format!("{}/", header.path);
                    for e in rt.elements().iter().filter(|e| e.path.starts_with(&prefix)) {
                        let right = e.rect[0] + e.rect[2];
                        assert!(right <= 390.0 - 138.0 + 0.5, "{context}: {:?}", e.key);
                    }
                };
                check_clearance(&rt);
                assert_eq!(count(&rt, "phone-drawer-titlebar-patch"), 0, "{context}");
                tap(&mut rt, "sidebar-toggle");
                assert!(rt.state.sidebar_is_open(), "{context}");
                assert_eq!(count(&rt, "phone-drawer-titlebar-patch"), 1, "{context}");
                assert_eq!(count(&rt, "sidebar-toggle"), 1, "{context}");
                assert_eq!(count(&rt, "nav-search"), 1, "{context}");
                check_clearance(&rt);
                // A press in the patch's empty middle still drags the window.
                let (x, y) = (150.0, 24.0);
                rt.pointer_move(x, y);
                rt.pointer_down(x, y);
                rt.pointer_move(x + 9.0, y);
                assert_eq!(
                    rt.take_titlebar_action(),
                    Some(rune::TitlebarAction::Drag),
                    "{context}"
                );
                rt.pointer_up(x, y);
                // The real search control still opens the finder; a second press
                // on it closes the finder again while the drawer stays open.
                tap(&mut rt, "nav-search");
                assert!(rt.state.finder.is_some(), "{context}");
                tap(&mut rt, "nav-search");
                assert!(rt.state.finder.is_none(), "{context}");
                assert!(rt.state.sidebar_is_open(), "{context}");
                if settings {
                    rt.update(|_, tx| tx.focus("sidebar-toggle", true));
                    settle(&mut rt);
                    rt.key(rune::KeyEvent {
                        key: rune::Key::Escape,
                        mods: rune::Mods::default(),
                    });
                    settle(&mut rt);
                    assert!(!rt.state.sidebar_is_open(), "{context}");
                    assert_eq!(count(&rt, "phone-drawer-titlebar-patch"), 0, "{context}");
                    rt.update(|_, tx| {
                        assert_eq!(tx.focused(), Some("sidebar-toggle"), "{context}")
                    });
                } else {
                    rt.pointer_down(370.0, 200.0);
                    rt.pointer_up(370.0, 200.0);
                    settle(&mut rt);
                    assert!(!rt.state.sidebar_is_open(), "{context}");
                    assert_eq!(count(&rt, "phone-drawer-titlebar-patch"), 0, "{context}");
                }
                key_backslash(&mut rt);
                assert!(rt.state.sidebar_is_open(), "{context}");
                assert_eq!(count(&rt, "phone-drawer-titlebar-patch"), 1, "{context}");
                rt.update(|_, tx| tx.focus("sidebar-toggle", true));
                settle(&mut rt);
                tap(&mut rt, "sidebar-toggle");
                assert!(!rt.state.sidebar_is_open(), "{context}");
                assert_eq!(count(&rt, "phone-drawer-titlebar-patch"), 0, "{context}");
                rt.update(|_, tx| assert_eq!(tx.focused(), Some("sidebar-toggle"), "{context}"));
            }
        }
        // At desktop width the patch stays inactive through docked collapse and reopen.
        for dark in [false, true] {
            let mut rt = identity_rt(1334.0, 900.0, dark);
            let _prefs = own_prefs(&mut rt);
            assert!(rt.state.sidebar_is_open());
            assert_eq!(count(&rt, "phone-drawer-titlebar-patch"), 0);
            tap(&mut rt, "nav-collapse");
            assert!(!rt.state.sidebar_is_open());
            assert_eq!(count(&rt, "phone-drawer-titlebar-patch"), 0);
            assert_eq!(count(&rt, "sidebar-toggle"), 1);
            tap(&mut rt, "sidebar-toggle");
            assert!(rt.state.sidebar_is_open());
            assert_eq!(count(&rt, "phone-drawer-titlebar-patch"), 0);
        }
    }

    #[test]
    fn search_opens_once_from_each_sidebar_layout() {
        for dark in [false, true] {
            for width in [360.0, 1320.0] {
                let mut rt = identity_rt(width, 900.0, dark);
                own_prefs(&mut rt);
                rt.set_full_keyboard_access(true);
                for open in [false, true] {
                    if rt.state.sidebar_is_open() != open {
                        key_backslash(&mut rt);
                    }
                    assert_eq!(rt.state.sidebar_is_open(), open);
                    assert_eq!(count(&rt, "nav-search"), 1);
                    tap(&mut rt, "nav-search");
                    assert!(rt.state.finder.is_some());
                    rt.key(rune::Key::Escape.into());
                    settle(&mut rt);
                    assert!(rt.state.finder.is_none());
                    rt.update(|_, tx| tx.focus("nav-search", true));
                    settle(&mut rt);
                    assert!(el(&rt, "nav-search").focused);
                    rt.key(rune::Key::Enter.into());
                    settle(&mut rt);
                    assert!(rt.state.finder.is_some());
                    rt.key(rune::Key::Escape.into());
                    settle(&mut rt);
                    assert!(rt.state.finder.is_none());
                    rt.key(rune::KeyEvent {
                        key: rune::Key::Command('k'),
                        mods: rune::Mods {
                            ctrl: true,
                            ..Default::default()
                        },
                    });
                    settle(&mut rt);
                    assert!(rt.state.finder.is_some());
                    rt.key(rune::Key::Escape.into());
                    settle(&mut rt);
                    assert!(rt.state.finder.is_none());
                }
            }
        }
    }

    #[test]
    fn docked_search_button_shows_a_focus_ring() {
        for dark in [false, true] {
            let mut rt = identity_rt(1334.0, 900.0, dark);
            rt.set_full_keyboard_access(true);
            settle(&mut rt);
            for _ in 0..20 {
                let on_search = rt
                    .elements()
                    .into_iter()
                    .any(|e| e.focus_visible && e.key.as_deref() == Some("nav-search"));
                if on_search {
                    break;
                }
                rt.key(rune::Key::Tab.into());
                settle(&mut rt);
            }
            let field = rt
                .elements()
                .into_iter()
                .find(|e| e.focus_visible)
                .expect("a focused element");
            assert_eq!(field.key.as_deref(), Some("nav-search"), "dark={dark}");
            let ring = crate::ui::theme::palette(dark).accent.premul_srgb(1.0);
            let inside = |rect: [f32; 4]| {
                rect[0] >= field.rect[0] - 1.0
                    && rect[1] >= field.rect[1] - 1.0
                    && rect[0] + rect[2] <= field.rect[0] + field.rect[2] + 1.0
                    && rect[1] + rect[3] <= field.rect[1] + field.rect[3] + 1.0
            };
            assert!(
                rt.instances
                    .iter()
                    .any(|i| inside(i.rect) && i.border == ring),
                "dark={dark}"
            );
        }
    }

    #[test]
    fn phone_drawer_toggle_keeps_search_focus() {
        // The tools row keeps a stable key, so opening or closing the phone drawer
        // must not move focus off the search button.
        fn focused_key(rt: &rune::Runtime<State>) -> Option<String> {
            rt.elements()
                .into_iter()
                .find(|element| element.focused)
                .and_then(|element| element.key)
        }
        for dark in [false, true] {
            let context = format!("dark {dark}");
            let mut rt = identity_rt(390.0, 844.0, dark);
            rt.set_full_keyboard_access(true);
            settle(&mut rt);
            assert!(!rt.state.sidebar_is_open(), "{context}");
            for _ in 0..20 {
                if focused_key(&rt).as_deref() == Some("nav-search") {
                    break;
                }
                rt.key(rune::Key::Tab.into());
                settle(&mut rt);
            }
            assert_eq!(focused_key(&rt).as_deref(), Some("nav-search"), "{context}");
            key_backslash(&mut rt);
            assert!(rt.state.sidebar_is_open(), "{context}");
            assert_eq!(count(&rt, "phone-drawer-titlebar-patch"), 1, "{context}");
            assert_eq!(focused_key(&rt).as_deref(), Some("nav-search"), "{context}");
            key_backslash(&mut rt);
            assert!(!rt.state.sidebar_is_open(), "{context}");
            assert_eq!(count(&rt, "phone-drawer-titlebar-patch"), 0, "{context}");
            assert_eq!(focused_key(&rt).as_deref(), Some("nav-search"), "{context}");
        }
    }

    #[test]
    fn sidebar_horizontal_swipe_switches_modes_once_per_gesture() {
        let mut rt = new_meeting_runtime(1320.0, false);
        rt.update(|s, _| {
            s.sidebar_open.set(true);
            s.config.features.projects = true;
            s.sidebar_mode = core::SidebarMode::Projects;
        });
        settle(&mut rt);
        let rect = el(&rt, "nav-workspace-switcher").rect;
        let (x, y) = (rect[0] + rect[2] / 2.0, rect[1] + rect[3] / 2.0);
        for (dx, phase, time, mode) in [
            (30.0, GesturePhase::Began, 0.0, core::SidebarMode::Projects),
            (30.0, GesturePhase::Moved, 0.05, core::SidebarMode::Chats),
            (30.0, GesturePhase::Moved, 0.1, core::SidebarMode::Chats),
            (0.0, GesturePhase::Ended, 0.15, core::SidebarMode::Chats),
        ] {
            rt.wheel_event(swipe_event(dx, 0.0, phase, time).at(x, y));
            settle(&mut rt);
            assert_eq!(rt.state.sidebar_mode, mode);
        }
    }

    #[test]
    fn sidebar_workspace_header_geometry_matches_both_modes() {
        for (projects, mode, first) in [
            (true, core::SidebarMode::Projects, "nav-all-projects"),
            (true, core::SidebarMode::Chats, "nav-all-chats"),
            (false, core::SidebarMode::Chats, "nav-all-chats"),
        ] {
            let mut rt = new_meeting_runtime(1320.0, false);
            rt.update(|s, _| {
                s.sidebar_open.set(true);
                s.config.features.projects = projects;
                s.sidebar_mode = mode;
                s.tasks.names = Vec::new();
                s.chats_index = Default::default();
            });
            settle(&mut rt);
            let elements = rt.elements();
            let rect = |key: &str| {
                elements
                    .iter()
                    .find(|e| !e.exiting && e.key.as_deref() == Some(key))
                    .unwrap_or_else(|| panic!("missing {key}"))
                    .rect
            };
            let header = rect("nav-workspace-header");
            assert_eq!(header[3], 32.0);
            assert_eq!(rect(first)[1] - header[1] - header[3], 4.0);
            if projects {
                let track = rect("nav-workspace-track");
                assert_eq!(track[3], 28.0);
                assert_eq!(track[1] - header[1], 2.0);
                let half = (track[2] - 6.0) / 2.0;
                for key in ["nav-mode-projects", "nav-mode-chats"] {
                    let item = rect(key);
                    assert_eq!(item[3], 24.0);
                    assert!((item[2] - half).abs() <= 0.5);
                }
            }
        }
    }

    #[test]
    fn sidebar_all_chats_row_follows_real_rows_before_reserved_space() {
        for len in 0..=3 {
            let mut rt = new_meeting_runtime(1320.0, false);
            rt.update(|s, _| {
                s.sidebar_open.set(true);
                s.config.features.projects = true;
                s.sidebar_mode = core::SidebarMode::Chats;
                s.chats_index = std::sync::Arc::new(crate::ui::refresh::ChatsIndex {
                    threads: (0..len)
                        .map(|index| crate::ui::refresh::ChatSummary {
                            id: format!("chat-{index}"),
                            title: format!("Chat {index}"),
                            ..Default::default()
                        })
                        .collect(),
                });
            });
            settle(&mut rt);
            let all = el(&rt, "nav-all-chats");
            if len == 0 {
                let header = el(&rt, "nav-mode-chats");
                assert_eq!(
                    all.rect[1],
                    header.rect[1] + header.rect[3] + Space::X2 + Space::X6,
                    "len={len}"
                );
            } else {
                let last = el(&rt, &format!("nav-chat-chat-{}", len - 1));
                assert_eq!(
                    all.rect[1],
                    last.rect[1] + last.rect[3] + ROW_GAP,
                    "len={len}"
                );
            }
            if len > 0 {
                assert_eq!(all.rect[3], ROW_H, "len={len}");
            }
        }
    }

    #[test]
    fn sidebar_all_projects_row_follows_real_rows_before_reserved_space() {
        for len in 0..=3 {
            let mut rt = new_meeting_runtime(1320.0, false);
            rt.update(|s, _| {
                s.sidebar_open.set(true);
                s.config.features.projects = true;
                s.sidebar_mode = core::SidebarMode::Projects;
                s.tasks.names = (0..len).map(|index| format!("Project {index}")).collect();
            });
            settle(&mut rt);
            let all = el(&rt, "nav-all-projects");
            if len == 0 {
                let header = el(&rt, "nav-mode-projects");
                assert_eq!(
                    all.rect[1],
                    header.rect[1] + header.rect[3] + Space::X2 + Space::X6,
                    "len={len}"
                );
            } else {
                let name = format!("Project {}", len - 1);
                let key = format!("nav-project-{}", core::areas::project_id(&name));
                let last = el(&rt, &key);
                assert_eq!(row_texts(&rt, &key), [name]);
                assert!(
                    rt.elements()
                        .iter()
                        .any(|e| e.path.starts_with(&format!("{}/", last.path))
                            && e.rect[2..] == [9.0, 9.0])
                );
                assert_eq!(
                    all.rect[1],
                    last.rect[1] + last.rect[3] + ROW_GAP,
                    "len={len}"
                );
            }
            assert_eq!(all.rect[3], ROW_H, "len={len}");

            if len == 0 {
                assert_eq!(all.label.as_deref(), Some("All projects"));
                assert_eq!(row_texts(&rt, "nav-all-projects"), ["All projects"]);
                continue;
            }
            assert_eq!(all.label, Some(format!("All projects {len}")));
            let count = len.to_string();
            assert_eq!(
                row_texts(&rt, "nav-all-projects"),
                ["All projects", count.as_str()]
            );
            let prefix = format!("{}/", all.path);
            let number = rt
                .elements()
                .into_iter()
                .find(|e| e.path.starts_with(&prefix) && e.text.as_deref() == Some(count.as_str()))
                .unwrap();
            let right = number.rect[0] + number.rect[2];
            assert!((right - (all.rect[0] + all.rect[2] - ROW_PAD)).abs() <= 0.5);
        }
    }

    #[test]
    fn entering_chats_requests_a_fresh_hub_snapshot_without_clearing_cached_rows() {
        let mut state = State::new();
        state.config.features.projects = true;
        state.sidebar_mode = core::SidebarMode::Projects;
        let (handle, dirty) = crate::ui::refresh::observing_handle();
        state.scan_tx = Some(handle);
        state.chats_index = std::sync::Arc::new(crate::ui::refresh::ChatsIndex {
            threads: vec![crate::ui::refresh::ChatSummary {
                id: "cached-chat".into(),
                title: "Cached chat".into(),
                ..Default::default()
            }],
        });
        let cached = state.chats_index.clone();

        state.set_sidebar_mode(core::SidebarMode::Chats);

        assert!(dirty.load(std::sync::atomic::Ordering::Acquire));
        assert!(std::sync::Arc::ptr_eq(&state.chats_index, &cached));
        dirty.store(false, std::sync::atomic::Ordering::Release);
        state.set_sidebar_mode(core::SidebarMode::Chats);
        assert!(!dirty.load(std::sync::atomic::Ordering::Acquire));
    }

    #[test]
    fn sidebar_projects_chats_switcher_has_zero_vertical_shift() {
        let mut rt = new_meeting_runtime(1320.0, false);
        rt.update(|s, _| {
            s.sidebar_open.set(true);
            s.config.features.projects = true;
            s.sidebar_mode = core::SidebarMode::Projects;
            s.tasks.names = vec!["Alpha".into()];
            s.chats_index = std::sync::Arc::new(crate::ui::refresh::ChatsIndex {
                threads: vec![chat_summary("chat-1", "First chat")],
            });
        });
        settle(&mut rt);
        let projects_rect = el(&rt, "nav-workspace-switcher").rect;
        assert_eq!(count(&rt, "nav-all-projects"), 1);
        assert_eq!(count(&rt, "nav-all-chats"), 0);

        rt.update(|s, _| s.set_sidebar_mode(core::SidebarMode::Chats));
        settle(&mut rt);
        let chats_rect = el(&rt, "nav-workspace-switcher").rect;
        assert_eq!(count(&rt, "nav-all-chats"), 1);
        assert_eq!(count(&rt, "nav-all-projects"), 0);
        assert_eq!(projects_rect[1], chats_rect[1]);
        assert_eq!(projects_rect[3], chats_rect[3]);
    }

    fn chat_summary(id: &str, title: &str) -> crate::ui::refresh::ChatSummary {
        crate::ui::refresh::ChatSummary {
            id: id.into(),
            title: title.into(),
            ..Default::default()
        }
    }

    fn row_texts(rt: &rune::Runtime<State>, key: &str) -> Vec<String> {
        let prefix = format!("{}/", el(rt, key).path);
        rt.elements()
            .into_iter()
            .filter(|e| e.path.starts_with(&prefix))
            .filter_map(|e| e.text)
            .collect()
    }

    #[test]
    fn sidebar_diary_opens_page_and_shows_in_compact_rail() {
        let mut rt = new_meeting_runtime(1320.0, false);
        let _prefs = own_prefs(&mut rt);
        rt.set_full_keyboard_access(true);
        let dark = false;
        rt.update(|s, _| {
            s.theme_mode = core::ThemeMode::Light;
            s.sidebar_open.set(true);
            s.config.features.daily_check = true;
            s.config.features.memory = true;
        });
        settle(&mut rt);

        let notes = el(&rt, "nav-meetings");
        let diary = el(&rt, "nav-diary");
        assert_eq!(diary.rect[1] - (notes.rect[1] + notes.rect[3]), ROW_GAP);
        assert!(diary.focusable);
        assert_eq!(diary.label.as_deref(), Some("Diary"));

        let nav_order: Vec<_> = rt
            .elements()
            .into_iter()
            .filter_map(|e| e.key)
            .filter(|k| matches!(k.as_str(), "nav-home" | "nav-meetings" | "nav-diary"))
            .collect();
        assert_eq!(nav_order, ["nav-home", "nav-meetings", "nav-diary"]);

        tap(&mut rt, "nav-diary");
        assert!(rt.state.page() == Page::Check);
        let p = super::super::theme::sidebar_palette(dark, super::super::theme::palette(dark));
        assert_eq!(el(&rt, "nav-diary").fill, p.sel);
        assert_eq!(el(&rt, "nav-home").fill, p.side);

        rt.update(|s, _| {
            set_recording(s);
            s.sidebar_open.set(false);
        });
        settle(&mut rt);
        let rail_diary = el(&rt, "nav-diary");
        assert_eq!(rail_diary.label.as_deref(), Some("Diary"));
        assert_eq!(rail_diary.fill, p.sel);
    }

    #[test]
    fn sidebar_memory_count_replaces_warning_dot() {
        let mut rt = new_meeting_runtime(1320.0, false);
        let dark = false;
        rt.update(|s, _| {
            s.theme_mode = core::ThemeMode::Light;
            s.sidebar_open.set(true);
            s.config.features.memory = true;
        });
        settle(&mut rt);

        for (n, expected_label, expected_texts) in [
            (0usize, "Memory", &["Memory"][..]),
            (1, "Memory, 1 proposal to review", &["Memory", "1"][..]),
            (3, "Memory, 3 proposals to review", &["Memory", "3"][..]),
        ] {
            rt.update(|s, _| {
                s.memory.proposals = (0..n)
                    .map(|_| crate::ui::memory::sample_proposal())
                    .collect();
            });
            settle(&mut rt);
            let mem = el(&rt, "view-memory");
            assert_eq!(mem.label.as_deref(), Some(expected_label));
            let texts = row_texts(&rt, "view-memory");
            assert_eq!(
                texts.iter().map(String::as_str).collect::<Vec<_>>(),
                expected_texts
            );
            let prefix = format!("{}/", mem.path);
            let p = super::super::theme::sidebar_palette(dark, super::super::theme::palette(dark));
            assert!(
                rt.elements()
                    .iter()
                    .all(|e| !(e.path.starts_with(&prefix) && e.fill == p.warn)),
                "warning dot should not appear for n={n}"
            );
            let tree = rt.accessibility_tree();
            let (_, node) = tree
                .nodes
                .iter()
                .find(|(_, node)| node.author_id() == Some("view-memory"))
                .expect("Memory accessibility node");
            assert_eq!(node.label(), Some(expected_label));
            if n > 0 {
                assert_ne!(node.label(), Some(n.to_string().as_str()));
            }
        }

        let (places, _) = places(&rt.state);
        let mem = places
            .iter()
            .find(|place| place.key == "view-memory")
            .unwrap();
        assert_eq!(mem.help, "Memory, 3 proposals to review");
        assert_eq!(mem.count, Some(3));

        rt.update(|s, _| {
            set_recording(s);
            s.sidebar_open.set(false);
        });
        settle(&mut rt);
        let p = super::super::theme::sidebar_palette(dark, super::super::theme::palette(dark));
        let rail_mem = el(&rt, "view-memory");
        let rail_prefix = format!("{}/", rail_mem.path);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.path.starts_with(&rail_prefix) && e.fill == p.warn),
            "collapsed rail should show warning dot for 3 proposals"
        );

        rt.update(|s, _| s.memory.proposals.clear());
        settle(&mut rt);
        let rail_mem = el(&rt, "view-memory");
        let rail_prefix = format!("{}/", rail_mem.path);
        assert!(
            rt.elements()
                .iter()
                .all(|e| !(e.path.starts_with(&rail_prefix) && e.fill == p.warn)),
            "collapsed rail should hide warning dot for 0 proposals"
        );
    }

    #[test]
    fn sidebar_chats_empty_and_full_states() {
        for width in [1320.0, 360.0] {
            let mut rt = new_meeting_runtime(width, false);
            rt.update(|s, _| {
                s.set_sidebar(true);
                s.config.features.projects = true;
                s.sidebar_mode = core::SidebarMode::Projects;
            });
            settle(&mut rt);
            let projects_rect = el(&rt, "nav-workspace-switcher").rect;

            rt.update(|s, _| s.set_sidebar_mode(core::SidebarMode::Chats));
            settle(&mut rt);
            assert_eq!(count(&rt, "nav-chats-empty"), 1);
            assert_eq!(count(&rt, "nav-all-chats"), 1);
            let hint = "No chats yet. Ask anything below and the chat is kept here.";
            let empty = el(&rt, "nav-all-chats");
            assert!(empty.focusable);
            assert_eq!(
                empty.label.as_deref(),
                Some(format!("All chats. {hint}").as_str())
            );
            assert_eq!(row_texts(&rt, "nav-all-chats"), vec![hint]);
            let empty_rect = el(&rt, "nav-workspace-switcher").rect;
            assert_eq!(empty_rect[3], projects_rect[3]);
            if width == 360.0 {
                rt.update(|_, tx| tx.focus("nav-all-chats", true));
                settle(&mut rt);
                rt.key(rune::Key::Enter.into());
                settle(&mut rt);
            } else {
                tap(&mut rt, "nav-all-chats");
            }
            assert!(rt.state.page() == Page::Chats);

            for n in [1usize, 4, 23] {
                rt.update(|s, _| s.set_sidebar(true));
                rt.update(|s, _| {
                    s.chats_index = std::sync::Arc::new(crate::ui::refresh::ChatsIndex {
                        threads: (0..n)
                            .map(|i| chat_summary(&format!("chat-{i}"), &format!("Chat {i}")))
                            .collect(),
                    });
                });
                settle(&mut rt);
                assert_eq!(count(&rt, "nav-chats-empty"), 0);
                assert_eq!(count(&rt, "nav-all-chats"), 1);
                for i in 0..n {
                    assert_eq!(
                        count(&rt, &format!("nav-chat-chat-{i}")),
                        usize::from(i < 3)
                    );
                }
                let all = el(&rt, "nav-all-chats");
                assert_eq!(
                    all.label.as_deref(),
                    Some(format!("All chats {n}").as_str())
                );
                assert_eq!(
                    row_texts(&rt, "nav-all-chats"),
                    vec!["All chats".to_string(), n.to_string()]
                );
                assert_eq!(el(&rt, "nav-workspace-switcher").rect[3], projects_rect[3]);
            }
        }
    }

    #[test]
    fn sidebar_rows_share_one_grid_in_wide_mode() {
        let mut rt = new_meeting_runtime(1334.0, false);
        let long_title =
            "Very long chat title that must truncate on one line without pushing trailing items";
        rt.update(|s, _| {
            let mut meeting = invented_meeting();
            meeting.device = Some("Fixture device".into());
            s.meetings = vec![meeting];
            s.config.features.tasks = true;
            s.config.features.people = true;
            s.config.features.memory = true;
            s.config.features.daily_check = true;
            s.config.features.annotations = true;
            s.config.features.projects = true;
            s.config.features.other_devices = true;
            s.tasks.names = vec!["Alpha".into()];
            s.memory.proposals = vec![
                crate::ui::memory::sample_proposal(),
                crate::ui::memory::sample_proposal(),
            ];
            s.chats_index = std::sync::Arc::new(crate::ui::refresh::ChatsIndex {
                threads: vec![
                    chat_summary("chat-short", "Short chat"),
                    chat_summary("chat-long", long_title),
                ],
            });
            s.sidebar_mode = core::SidebarMode::Projects;
            s.rebuild_nav();
        });
        settle(&mut rt);

        let nav_rect = el(&rt, "nav").rect;
        let expected_icon_x = nav_rect[0] + SIDEBAR_PAD + ROW_PAD;
        let expected_text_x = expected_icon_x + ICON_SLOT + ITEM_GAP;
        let expected_right = nav_rect[0] + nav_rect[2] - SIDEBAR_PAD - ROW_PAD;
        let project_key = format!("nav-project-{}", core::areas::project_id("Alpha"));

        for mode in [core::SidebarMode::Projects, core::SidebarMode::Chats] {
            rt.update(|s, _| s.set_sidebar_mode(mode));
            settle(&mut rt);
            let elements = rt.elements();
            let direct_children = |parent: &rune::ElementInfo| {
                let path = parent.path.clone();
                elements
                    .iter()
                    .filter(|e| e.path.rsplit_once('/').is_some_and(|(p, _)| p == path))
                    .collect::<Vec<_>>()
            };
            let mut rows = vec![
                "nav-home".to_string(),
                "nav-meetings".to_string(),
                "nav-diary".to_string(),
                "view-tasks".to_string(),
                "nav-people".to_string(),
                "view-memory".to_string(),
                "nav-annotations".to_string(),
                "nav-peers".to_string(),
                "profile-button".to_string(),
            ];
            if mode == core::SidebarMode::Projects {
                rows.push(project_key.clone());
                rows.push("nav-all-projects".to_string());
            } else {
                rows.push("nav-chat-chat-short".to_string());
                rows.push("nav-chat-chat-long".to_string());
                rows.push("nav-all-chats".to_string());
            }
            for key in &rows {
                let row_el = el(&rt, key);
                assert_eq!(row_el.rect[3], ROW_H, "{key}");
                let kids = direct_children(&row_el);
                assert!(kids.len() >= 2, "{key}: expected icon and text children");
                let icon = kids[0];
                let label = kids[1];
                assert_eq!(icon.rect[0], expected_icon_x, "{key}: icon x");
                assert_eq!(icon.rect[2], ICON_SLOT, "{key}: icon width");
                assert_eq!(label.rect[0], expected_text_x, "{key}: text x");
                assert!(
                    label.rect[3] <= roles::COMPACT_SECTION.lh + 0.5,
                    "{key}: label wrapped to multiple lines"
                );
                assert!(
                    label.rect[0] + label.rect[2] <= expected_right + 0.5,
                    "{key}: label overflowed right edge"
                );
                if matches!(
                    key.as_str(),
                    "view-memory" | "nav-all-chats" | "profile-button"
                ) {
                    let trailing = kids.last().expect("trailing element");
                    let right = trailing.rect[0] + trailing.rect[2];
                    assert!(
                        (right - expected_right).abs() <= 0.5,
                        "{key}: trailing right {right} != {expected_right}"
                    );
                }
            }
        }
    }

    #[test]
    fn sidebar_short_window_reaches_every_row() {
        let mut state = State::new();
        crate::test_paths::isolate();
        state.go_home();
        state.sidebar_open.set(true);
        state.config.features.tasks = true;
        state.config.features.people = true;
        state.config.features.memory = true;
        state.config.features.daily_check = true;
        state.config.features.annotations = true;
        state.config.features.projects = true;
        state.config.features.other_devices = true;
        let mut meeting = invented_meeting();
        meeting.device = Some("Fixture device".into());
        state.meetings = vec![meeting];
        state.chats_index = std::sync::Arc::new(crate::ui::refresh::ChatsIndex {
            threads: vec![
                chat_summary("chat-1", "One"),
                chat_summary("chat-2", "Two"),
                chat_summary("chat-3", "Three"),
            ],
        });
        state.sidebar_mode = core::SidebarMode::Chats;
        state.rebuild_nav();
        crate::ui::updates::settings_fixture(&mut state);
        let mut rt = Runtime::with_text(
            state,
            crate::ui::view,
            (1334.0, 480.0),
            Env::default(),
            TextSystem::new(
                crate::ui::theme::fonts(),
                (crate::ui::theme::SANS, "Inter Variable"),
            ),
        );
        settle(&mut rt);

        let profile = el(&rt, "profile-button");
        assert!(profile.rect[1] + profile.rect[3] <= 480.0);
        let scroll = el(&rt, "nav-scroll");
        let (sx, sy) = (
            scroll.rect[0] + scroll.rect[2] / 2.0,
            scroll.rect[1] + scroll.rect[3] / 2.0,
        );
        let bottom = el(&rt, "nav-peers");
        assert!(
            bottom.rect[1] + bottom.rect[3] > scroll.rect[1] + scroll.rect[3],
            "expected overflow at 480px height"
        );
        for _ in 0..8 {
            rt.wheel_event(swipe_event(0.0, -80.0, GesturePhase::Moved, 0.05).at(sx, sy));
            settle(&mut rt);
        }
        let scrolled_bottom = el(&rt, "nav-peers");
        assert!(scrolled_bottom.rect[1] >= scroll.rect[1] - 0.5);
        assert!(
            scrolled_bottom.rect[1] + scrolled_bottom.rect[3]
                <= scroll.rect[1] + scroll.rect[3] + 0.5
        );
    }

    #[test]
    fn sidebar_width_setting_resizes_sidebar_header_patch_and_page_start() {
        for wanted in [180_u16, 204, 260] {
            for dark in [false, true] {
                let mut rt = identity_rt(1280.0, 900.0, dark);
                rt.update(|s, _| {
                    s.sidebar_width = wanted;
                    s.sidebar_open.set(true);
                });
                settle(&mut rt);
                let w = f32::from(wanted);
                assert_eq!(open_width(&rt.state), w);
                assert_eq!(width(&rt.state), w + 1.0);
                let nav_rect = el(&rt, "nav").rect;
                let header_rect = el(&rt, "nav-workspace").rect;
                let main_rect = el(&rt, "main").rect;
                assert!(
                    (nav_rect[2] - w).abs() <= 0.5,
                    "{wanted}/{dark}: {nav_rect:?}"
                );
                assert!(
                    (header_rect[2] - w).abs() <= 0.5,
                    "{wanted}/{dark}: {header_rect:?}"
                );
                assert!(
                    (main_rect[0] - (w + 1.0)).abs() <= 0.5,
                    "{wanted}/{dark}: main {main_rect:?}"
                );
                if wanted == 180 {
                    for key in ["nav-name", "nav-collapse", "nav-search", "profile-button"] {
                        let rect = el(&rt, key).rect;
                        assert!(
                            rect[0] + rect[2] <= nav_rect[0] + nav_rect[2] + 0.5,
                            "{key} crossed sidebar edge at 180 dark={dark}: {rect:?} vs {nav_rect:?}"
                        );
                    }
                }
            }
        }

        for dark in [false, true] {
            let mut rt = identity_rt(390.0, 844.0, dark);
            assert_eq!(width(&rt.state), 0.0);
            rt.update(|s, _| s.sidebar_width = 260);
            settle(&mut rt);
            assert_eq!(width(&rt.state), 0.0);
            tap(&mut rt, "sidebar-toggle");
            settle(&mut rt);
            let patch = patch_rect(&rt);
            assert!(
                (patch[2] - 260.0).abs() <= 0.5,
                "dark={dark}: patch {patch:?}"
            );
            let drawer = el(&rt, "nav").rect;
            assert!(
                (drawer[2] - 260.0).abs() <= 0.5,
                "dark={dark}: drawer {drawer:?}"
            );
        }
    }

    #[test]
    fn sidebar_corners_follow_the_setting_and_row_height_stays() {
        use crate::ui::kit::tokens::set_shape_prefs;
        use sidenote::core::{DEFAULT_CORNERS, MAX_CORNERS, MIN_CORNERS, RowHeight};

        let mut rt = new_meeting_runtime(1334.0, false);
        for (corners, choice, radius) in [
            (MIN_CORNERS, RowHeight::Compact, 0.0),
            (DEFAULT_CORNERS, RowHeight::Normal, ROW_RADIUS),
            (MAX_CORNERS, RowHeight::Roomy, 2.0 * ROW_RADIUS),
        ] {
            rt.update(|s, _| {
                s.corners = corners;
                s.row_height = choice;
            });
            settle(&mut rt);
            for key in ["nav-search", "nav-meetings", "profile-button"] {
                let item = el(&rt, key);
                assert_eq!(item.radius, radius, "{key} at {corners}");
                let height = if key == "nav-search" { 28.0 } else { ROW_H };
                assert_eq!(item.rect[3], height, "{key} at {choice:?}");
            }
        }
        set_shape_prefs(DEFAULT_CORNERS, RowHeight::Normal);
    }
}
