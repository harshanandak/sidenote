//! Projects and Areas directory page (Slice 4a).
use super::{
    State, cards, edit_worker, icons,
    kit::{
        Kit,
        button::{ButtonVariant, button},
        chip::{ChipVariant, chip},
        dialog::dialog_field,
        empty_state::empty_state,
        segmented::{SegmentedVariant, segment, segment_label, segmented_track},
        tokens::{Radius, Size, Space},
    },
    nav::Filter,
    project, roles,
    theme::{self, Palette},
    widgets::{dot, pressable, screen_header, wide_page_shell},
};
use rune::{Color, El, TextEdit, Tx, col, row, text};
use sidenote::core::{self, areas::Status};
use std::collections::BTreeMap;

/// Filter tabs for the Projects & Areas directory.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProjectsFilter {
    #[default]
    Active,
    Quiet,
    All,
}

impl ProjectsFilter {
    const ALL: [Self; 3] = [Self::Active, Self::Quiet, Self::All];

    fn label(self) -> &'static str {
        match self {
            Self::Active => "Active",
            Self::Quiet => "Quiet",
            Self::All => "All",
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Active => "projects-filter-active",
            Self::Quiet => "projects-filter-quiet",
            Self::All => "projects-filter-all",
        }
    }
}

/// Session UI state for the Projects & Areas directory.
#[derive(Default)]
pub struct ProjectsPageUi {
    pub filter: ProjectsFilter,
    pub creating: bool,
    pub new_name: TextEdit,
    pub(super) create_notice: Option<String>,
}

/// Summary row built from catalog, project metadata, tasks, and meeting counts.
#[derive(Clone, Debug)]
pub(super) struct ProjectEntry {
    pub id: String,
    pub name: String,
    pub area_name: Option<String>,
    pub description: String,
    pub color_token: Option<String>,
    pub pinned: bool,
    pub pin_order: i64,
    pub active: bool,
    pub meetings: usize,
    pub open_tasks: usize,
    pub overdue_tasks: usize,
}

/// Resolves a project's optional color token to a palette color.
pub(super) fn project_dot_color(token: Option<&str>, id: &str, p: Palette) -> Color {
    match token {
        Some("accent" | "green" | "olive" | "ok" | "teal" | "mint") => p.ok,
        Some("warn" | "amber" | "orange") => p.warn,
        Some("danger" | "red" | "rose") => p.danger,
        Some("open" | "blue" | "sky") => p.open,
        _ => {
            let markers = [p.ok, p.warn, p.danger, p.open];
            markers[usize::from(blake3::hash(id.as_bytes()).as_bytes()[0]) % markers.len()]
        }
    }
}

pub(super) fn named_project_dot_color(s: &State, name: &str, p: Palette) -> Color {
    let catalog = &s.areas.catalog;
    let project_id = catalog.project(&s.tasks.projects, name).map_or_else(
        || core::areas::project_id(name),
        |project| project.id.clone(),
    );
    let token = catalog
        .project_meta
        .get(&project_id)
        .and_then(|meta| meta.core.as_ref())
        .and_then(|core| core.data.color_token.as_deref());
    project_dot_color(token, &project_id, p)
}

/// Collects live, non-retired projects for both the sidebar switcher and the directory.
pub(super) fn project_entries(s: &State) -> Vec<ProjectEntry> {
    let cat = &s.areas.catalog;
    let today = s.tasks.today;
    let mut entries = Vec::new();
    let mut seen_ids = std::collections::BTreeSet::new();
    for project in cat.projects.values() {
        if project.converted_to.is_some() || project.status == Status::Retired {
            continue;
        }
        seen_ids.insert(project.id.clone());
        let meta = cat.project_meta.get(&project.id);
        let description = meta
            .and_then(|m| m.core.as_ref())
            .map(|c| c.data.description.trim().to_string())
            .unwrap_or_default();
        let color_token = meta
            .and_then(|m| m.core.as_ref())
            .and_then(|c| c.data.color_token.clone());
        let (pinned, pin_order) = meta
            .and_then(|m| m.pin.as_ref())
            .map(|pin| (pin.data.pinned, pin.data.pin_order.unwrap_or(i64::MAX)))
            .unwrap_or((false, i64::MAX));
        let meetings = if project.name == core::UNSORTED {
            0
        } else {
            s.nav
                .project_counts
                .get(&project.name)
                .copied()
                .unwrap_or(0)
        };
        let mut open_tasks = 0usize;
        let mut overdue_tasks = 0usize;
        for task in &s.tasks.all {
            if !task.done && core::is_project(&task.project, &project.name) {
                open_tasks += 1;
                if task.is_overdue(today) {
                    overdue_tasks += 1;
                }
            }
        }
        let active = s.areas.activity.projects.contains(&project.id) || open_tasks > 0 || pinned;
        let area_name = project
            .area_id
            .as_ref()
            .and_then(|id| cat.areas.get(id))
            .map(|a| a.name.clone());
        entries.push(ProjectEntry {
            id: project.id.clone(),
            name: project.name.clone(),
            area_name,
            description,
            color_token,
            pinned,
            pin_order,
            active,
            meetings,
            open_tasks,
            overdue_tasks,
        });
    }
    for name in &s.tasks.names {
        if cat.project(&s.tasks.projects, name).is_some() {
            continue;
        }
        let id = core::areas::project_id(name);
        if seen_ids.contains(&id) {
            continue;
        }
        let meetings = s.nav.project_counts.get(name).copied().unwrap_or(0);
        let open_tasks = s
            .tasks
            .all
            .iter()
            .filter(|t| !t.done && core::is_project(&t.project, name))
            .count();
        let active = s.areas.activity.projects.contains(&id) || open_tasks > 0;
        entries.push(ProjectEntry {
            id,
            name: name.clone(),
            area_name: None,
            description: String::new(),
            color_token: None,
            pinned: false,
            pin_order: i64::MAX,
            active,
            meetings,
            open_tasks,
            overdue_tasks: 0,
        });
    }
    entries.sort_by(|a, b| {
        b.pinned
            .cmp(&a.pinned)
            .then_with(|| a.pin_order.cmp(&b.pin_order))
            .then_with(|| b.active.cmp(&a.active))
            .then_with(|| b.meetings.cmp(&a.meetings))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    entries
}

impl State {
    pub fn start_new_project_in_directory(&mut self) {
        if !self.config.features.projects {
            return;
        }
        project::clear_matching_notice(&mut self.notice, &mut self.projects_page.create_notice);
        self.projects_page.creating = true;
        let mut edit = TextEdit::new("");
        edit.focused = true;
        self.projects_page.new_name = edit;
    }

    pub fn cancel_new_project_in_directory(&mut self) {
        self.projects_page.creating = false;
        self.projects_page.new_name = TextEdit::new("");
        project::clear_matching_notice(&mut self.notice, &mut self.projects_page.create_notice);
    }

    pub fn submit_new_project_in_directory(&mut self) {
        if !self.config.features.projects {
            return;
        }
        let name = self.projects_page.new_name.text.trim().to_string();
        if name.is_empty() {
            return;
        }
        match self.create_project(&name) {
            Ok(_) => {
                let target_id = self
                    .tasks
                    .projects
                    .area_catalog()
                    .ok()
                    .and_then(|cat| {
                        cat.project(&self.tasks.projects, &name)
                            .map(|p| p.id.clone())
                    })
                    .unwrap_or_else(|| core::areas::project_id(&name));
                self.projects_page.create_notice = None;
                self.notice = None;
                self.projects_page.creating = false;
                self.projects_page.new_name = TextEdit::new("");
                self.refresh_areas();
                self.open_project_detail(Some(target_id));
            }
            Err(error) => {
                let message = project::save_notice(&error, project::CREATE_FAILED);
                self.projects_page.create_notice = Some(message.clone());
                self.notice = Some(message);
            }
        }
    }

    pub fn toggle_project_pin(&mut self, project_id: String, pinned: bool) {
        if !self.config.features.projects {
            return;
        }
        let store = self.tasks.store.clone();
        self.publish_edit(edit_worker::Job::ProjectMeta {
            store,
            run: Box::new(move |ts| {
                ts.update_project_pin(&project_id, |pin| {
                    pin.pinned = pinned;
                })
            }),
        });
    }
}

/// One dismissible project-action error strip.
fn action_notice(
    note: &str,
    key: &'static str,
    dismiss: impl Fn(&mut State) + Clone + 'static,
    p: Palette,
) -> El {
    cards::panel(p)
        .key(key)
        .w_full()
        .px(Space::X14)
        .py(Space::X10)
        .child(
            row()
                .items_center()
                .gap(Space::X8)
                .child(
                    roles::SMALL
                        .wrap(note.to_string(), p.danger)
                        .grow(Space::X1),
                )
                .child(
                    button("Dismiss", ButtonVariant::Ghost, p)
                        .key(format!("{key}-dismiss"))
                        .on_press(move |s: &mut State| dismiss(s)),
                ),
        )
}

pub(super) const PROJECT_NOTICE_KEY: &str = "project-notice";
pub(super) const PROJECT_TASK_NOTICE_KEY: &str = "project-task-notice";

/// One dismissible project-action notice on `State.notice` or `tasks.notice`.
pub(super) struct ActionNotice<'a> {
    pub key: &'static str,
    pub text: &'a str,
    pub dismiss: fn(&mut State),
}

/// Dismissible project-action notices in display order.
pub(super) fn action_notice_items(s: &State) -> Vec<ActionNotice<'_>> {
    let mut items = Vec::new();
    if let Some(text) = s.notice.as_deref() {
        items.push(ActionNotice {
            key: PROJECT_NOTICE_KEY,
            text,
            dismiss: |s| s.notice = None,
        });
    }
    if let Some(text) = s.tasks.notice.as_deref() {
        items.push(ActionNotice {
            key: PROJECT_TASK_NOTICE_KEY,
            text,
            dismiss: |s| s.tasks.notice = None,
        });
    }
    items
}

/// Project-action errors that land on `State.notice` (create, pin) or `tasks.notice` (link,
/// unlink). They stay visible on the Projects page until dismissed or until a retry succeeds
/// and clears them.
pub(super) fn action_notices(s: &State, p: Palette) -> Vec<El> {
    action_notice_items(s)
        .into_iter()
        .map(|item| action_notice(item.text, item.key, item.dismiss, p))
        .collect()
}

fn create_card(s: &State, k: &Kit, p: Palette) -> El {
    let field = dialog_field(
        &s.projects_page.new_name,
        ("projects-create-input", "New project name"),
        |s| &mut s.projects_page.new_name,
        |s, _tx: &mut Tx| s.submit_new_project_in_directory(),
        k,
        p,
    );
    let actions = row()
        .gap(Space::X8)
        .items_center()
        .child(
            button("Create project", ButtonVariant::Primary, p)
                .key("projects-create-submit")
                .on_press(|s: &mut State| s.submit_new_project_in_directory()),
        )
        .child(
            button("Cancel", ButtonVariant::Ghost, p)
                .key("projects-create-cancel")
                .on_press(|s: &mut State| s.cancel_new_project_in_directory()),
        );
    cards::panel(p)
        .key("projects-create-card")
        .px(Space::X16)
        .py(Space::X14)
        .gap(Space::X10)
        .child(roles::NAV.bold().line("Create a project", p.ink))
        .child(field)
        .child(actions)
}

fn description_line(text: &str, p: Palette) -> Option<El> {
    (!text.trim().is_empty()).then(|| roles::SMALL.wrap(text.to_owned(), p.soft))
}

fn project_card(entry: &ProjectEntry, p: Palette) -> El {
    let open_id = entry.id.clone();
    let pin_id = entry.id.clone();
    let next_pinned = !entry.pinned;
    let dot_color = project_dot_color(entry.color_token.as_deref(), &entry.id, p);
    let status_label = if entry.active { "Active" } else { "Quiet" };
    let mut stats = vec![
        format!(
            "{} {}",
            entry.meetings,
            if entry.meetings == 1 {
                "meeting"
            } else {
                "meetings"
            }
        ),
        format!(
            "{} open {}",
            entry.open_tasks,
            if entry.open_tasks == 1 {
                "task"
            } else {
                "tasks"
            }
        ),
    ];
    if entry.overdue_tasks > 0 {
        stats.push(format!("{} overdue", entry.overdue_tasks));
    }
    let stats_line = stats.join(" \u{b7} ");
    let pin_btn = button(
        if entry.pinned { "Pinned" } else { "Pin" },
        if entry.pinned {
            ButtonVariant::Neutral
        } else {
            ButtonVariant::Ghost
        },
        p,
    )
    .key(format!("project-pin-{}", entry.id))
    .on_press(move |s: &mut State| s.toggle_project_pin(pin_id.clone(), next_pinned));

    let header = row()
        .w_full()
        .items_center()
        .gap(Space::X8)
        .child(dot(9.0, dot_color).a11y_hidden())
        .child(roles::NAME.line(entry.name.clone(), p.ink).grow(Space::X1))
        .child(chip(status_label, ChipVariant::Quiet, p))
        .child(pin_btn);

    let mut body = col().w_full().gap(Space::X6).child(header);
    if let Some(line) = description_line(&entry.description, p) {
        body = body.child(line);
    }
    let open_row = pressable(body.child(roles::META.line(
        stats_line,
        if entry.overdue_tasks > 0 {
            p.warn
        } else {
            p.faint
        },
    )))
    .key(format!("project-card-{}", entry.id))
    .label(format!("Open project {}", entry.name))
    .px(Space::X16)
    .py(Space::X14)
    .radius(crate::ui::kit::tokens::corner(Radius::CARD))
    .hover(p.chip)
    .on_press(move |s: &mut State| s.open_project_detail(Some(open_id.clone())));

    cards::panel(p).w_full().child(open_row)
}

fn filter_bar(s: &State, p: Palette) -> El {
    let segs = ProjectsFilter::ALL.into_iter().map(|f| {
        let selected = s.projects_page.filter == f;
        segment(
            "projects-filter",
            segment_label(f.label(), selected, SegmentedVariant::Regular, p),
            None,
            selected,
            SegmentedVariant::Regular,
            p,
        )
        .key(f.key())
        .on_press(move |s: &mut State| s.projects_page.filter = f)
    });
    let mut bar = row()
        .w_full()
        .items_center()
        .gap(Space::X12)
        .child(segmented_track(segs, SegmentedVariant::Regular, p));
    if !s.areas.catalog.areas.is_empty() || !s.areas.receipts.is_empty() {
        bar = bar.child(
            button("Manage areas", ButtonVariant::Ghost, p)
                .key("projects-manage-areas")
                .on_press(|s: &mut State| s.set_filter(Filter::Areas)),
        );
    }
    bar
}

/// Renders the Projects & Areas directory page.
pub fn pane(s: &State, k: &Kit, p: Palette, narrow: bool) -> El {
    let all = project_entries(s);
    let filtered: Vec<&ProjectEntry> = all
        .iter()
        .filter(|entry| match s.projects_page.filter {
            ProjectsFilter::Active => entry.active,
            ProjectsFilter::Quiet => !entry.active,
            ProjectsFilter::All => true,
        })
        .collect();

    let count_copy = format!(
        "{} {}",
        all.len(),
        if all.len() == 1 {
            "project"
        } else {
            "projects"
        }
    );
    let new_btn = button("New project", ButtonVariant::Primary, p)
        .key("projects-new-button")
        .on_press(|s: &mut State| s.start_new_project_in_directory());

    let mut body = col()
        .key("projects-page")
        .w_full()
        .gap(Space::X16)
        .pb(super::ask::FADE_CLEAR)
        .child(screen_header(
            text("Projects")
                .font(theme::display(theme::PAGE_TITLE))
                .color(p.ink),
            Some(roles::META.line(count_copy, p.faint)),
            vec![new_btn],
            p,
        ))
        .children(action_notices(s, p))
        .child(filter_bar(s, p));

    if s.projects_page.creating {
        body = body.child(create_card(s, k, p));
    }

    if filtered.is_empty() {
        let cta = (!s.projects_page.creating).then(|| {
            let label = if all.is_empty() {
                "Create your first project"
            } else {
                "New project"
            };
            button(label, ButtonVariant::Primary, p)
                .key("projects-empty-create")
                .on_press(|s: &mut State| s.start_new_project_in_directory())
        });
        body = body.child(empty_state(
            if all.is_empty() {
                "No projects yet"
            } else {
                "No matching projects"
            },
            if all.is_empty() {
                "Create a project to group meetings, tasks, decisions, and instructions."
            } else {
                "Switch to All to see quiet projects or create a new one."
            },
            cta,
            p,
        ));
    } else {
        let mut grouped: BTreeMap<String, Vec<&ProjectEntry>> = BTreeMap::new();
        let mut unassigned = Vec::new();
        for entry in filtered {
            match &entry.area_name {
                Some(area) => grouped.entry(area.clone()).or_default().push(entry),
                None => unassigned.push(entry),
            }
        }
        for (area_name, items) in grouped {
            let mut section = col().w_full().gap(Space::X8).child(
                row()
                    .items_center()
                    .gap(Space::X6)
                    .child(icons::draw(&icons::FOLDERS, Size::AVATAR, p.faint).a11y_hidden())
                    .child(roles::section(&area_name, Some(items.len()), p)),
            );
            for item in items {
                section = section.child(project_card(item, p));
            }
            body = body.child(section);
        }
        if !unassigned.is_empty() {
            let mut section = col().w_full().gap(Space::X8).child(
                row()
                    .items_center()
                    .gap(Space::X6)
                    .child(icons::draw(&icons::FOLDER, Size::AVATAR, p.faint).a11y_hidden())
                    .child(roles::section(
                        if s.areas.catalog.areas.is_empty() {
                            "All projects"
                        } else {
                            "No area"
                        },
                        Some(unassigned.len()),
                        p,
                    )),
            );
            for item in unassigned {
                section = section.child(project_card(item, p));
            }
            body = body.child(section);
        }
    }

    const SCROLL: &str = "projects-scroll";
    let viewport = super::ask::page_scroll(s, wide_page_shell(narrow, body, p), SCROLL);
    let mut layer = Vec::new();
    let ask = super::ask::overlay(s, k, p, SCROLL, &mut layer);
    col()
        .key("projects-pane")
        .grow(Space::X1)
        .min_w(Space::X0)
        .min_h(Space::X0)
        .child(viewport)
        .child(ask)
        .children(layer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::nav::Page;
    use sidenote::core::StateStore;

    #[test]
    fn project_markers_follow_identity_and_saved_tokens() {
        crate::test_paths::isolate();
        for dark in [false, true] {
            let p = crate::ui::theme::palette(dark);
            let marker = |id| project_dot_color(None, id, p);
            let before = ["alpha", "beta"].map(marker);
            let after = ["gamma", "beta", "delta", "alpha"].map(marker);
            assert_eq!(before, [after[3], after[1]]);
            assert!(
                (0..32).any(|n| project_dot_color(None, &format!("project-{n}"), p) != before[0])
            );
            let state = State::new();
            let id = core::areas::project_id("Moonflower");
            assert_eq!(
                named_project_dot_color(&state, "Moonflower", p),
                project_dot_color(None, &id, p)
            );
            for id in ["alpha", "beta"] {
                for (token, expected) in [
                    ("green", p.ok),
                    ("amber", p.warn),
                    ("red", p.danger),
                    ("blue", p.open),
                ] {
                    assert_eq!(project_dot_color(Some(token), id, p), expected);
                }
            }
        }
    }

    #[test]
    fn blank_descriptions_have_no_row() {
        for dark in [false, true] {
            let p = crate::ui::theme::palette(dark);
            assert!(description_line("", p).is_none());
            assert!(description_line("  \t", p).is_none());
            assert!(description_line("Launch notes", p).is_some());
        }
    }

    #[test]
    fn directory_creates_project_and_opens_project_detail() {
        let dir = tempfile::tempdir().unwrap();
        let dev = serde_json::json!({"id": "4".repeat(32), "name": "dev-4"});
        std::fs::write(
            dir.path().join("device.json"),
            serde_json::to_vec(&dev).unwrap(),
        )
        .unwrap();
        let detect = crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);
        let mut state = State::new_in(Some(StateStore::new(dir.path().to_path_buf())), false);
        crate::ui::hex::SKIP_INSTALL_DETECT.set(detect);
        state.config.features.projects = true;

        state.open_projects();
        assert!(state.page() == Page::Projects);
        state.start_new_project_in_directory();
        assert!(state.projects_page.creating);
        state.projects_page.new_name.text = "Launch Q1".into();
        state.submit_new_project_in_directory();

        assert!(!state.projects_page.creating);
        assert!(state.page() == Page::ProjectDetail);
        assert_eq!(
            state.hub.project_id.as_deref(),
            Some(core::areas::project_id("Launch Q1").as_str())
        );
        let entries = project_entries(&state);
        assert!(entries.iter().any(|e| e.name == "Launch Q1"));
    }

    #[test]
    fn action_errors_are_listed_and_a_successful_create_clears_the_state_notice() {
        let dir = tempfile::tempdir().unwrap();
        let dev = serde_json::json!({"id": "7".repeat(32), "name": "dev-7"});
        std::fs::write(
            dir.path().join("device.json"),
            serde_json::to_vec(&dev).unwrap(),
        )
        .unwrap();
        let detect = crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);
        let mut state = State::new_in(Some(StateStore::new(dir.path().to_path_buf())), false);
        crate::ui::hex::SKIP_INSTALL_DETECT.set(detect);
        state.config.features.projects = true;
        let p = theme::palette(false);

        assert!(action_notices(&state, p).is_empty());
        state.notice = Some("Could not add the project".into());
        state.tasks.notice = Some("Could not link the meeting".into());
        assert_eq!(action_notices(&state, p).len(), 2);

        state.projects_page.new_name.text = "Retry project".into();
        state.submit_new_project_in_directory();
        assert!(state.notice.is_none());
        assert_eq!(action_notices(&state, p).len(), 1);
    }

    #[test]
    fn a_blocked_store_shows_a_plain_message_and_keeps_the_typed_name() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let mut state = project::tests::state_with_store(root.path());
        let lock = project::tests::block_projects(root.path());
        state.start_new_project_in_directory();
        state.projects_page.new_name.text = "Launch Q1".into();

        state.submit_new_project_in_directory();

        let notice = state.notice.clone().unwrap();
        assert_eq!(notice, "Could not create the project. Try again.");
        assert!(!notice.contains("os error"));
        assert!(state.projects_page.creating);
        assert_eq!(state.projects_page.new_name.text, "Launch Q1");
        let saved = state.tasks.store.load_projects().unwrap();
        assert!(saved.matches("Launch Q1").is_empty());

        std::fs::remove_dir(lock).unwrap();
        state.submit_new_project_in_directory();
        assert!(state.notice.is_none());
        assert!(!state.projects_page.creating);
        let saved = state.tasks.store.load_projects().unwrap();
        assert_eq!(saved.matches("Launch Q1"), ["Launch Q1"]);
    }

    #[test]
    fn a_refused_name_keeps_its_own_message() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let mut state = project::tests::state_with_store(root.path());
        project::tests::reserve_for_area(&state, "Operations");
        state.start_new_project_in_directory();
        state.projects_page.new_name.text = "Operations".into();

        state.submit_new_project_in_directory();

        assert_eq!(
            state.notice.as_deref(),
            Some("This name belongs to an area. Choose a project inside it.")
        );
        assert_eq!(state.projects_page.new_name.text, "Operations");
    }

    #[test]
    fn unsorted_is_refused_and_keeps_the_directory_form_open() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let mut state = project::tests::state_with_store(root.path());
        let expected = "Unsorted is used for work without a project. Choose another name.";
        state.hex_open = false;
        state.open_projects();
        state.start_new_project_in_directory();

        for candidate in ["Unsorted", "unsorted", "UNSORTED", "Unsorted!"] {
            state.notice = None;
            state.projects_page.new_name.text = candidate.into();
            state.submit_new_project_in_directory();

            assert_eq!(state.notice.as_deref(), Some(expected));
            assert!(state.projects_page.creating);
            assert_eq!(state.projects_page.new_name.text, candidate);
            assert!(state.page() == Page::Projects);
            let saved = state.tasks.store.load_projects().unwrap();
            assert!(saved.projects.is_empty());
        }

        let mut rt = rune::Runtime::new(
            state,
            crate::ui::view,
            (1320.0, 900.0),
            rune::Env::default(),
        );
        rt.frame(0.0);
        assert!(
            rt.elements()
                .iter()
                .any(|e| !e.exiting && e.text.as_deref() == Some(expected))
        );
        assert!(rt.find("projects-create-input").is_some());
    }

    fn unassigned_meeting(id: &str, title: &str) -> core::Meeting {
        core::Meeting {
            folder: Default::default(),
            device: None,
            source_device_id: None,
            id: id.into(),
            title: title.into(),
            diary_title: title.into(),
            summary: core::Summary {
                title: title.into(),
                todo: vec![
                    core::Todo {
                        id: format!("{id}-t0"),
                        task: format!("Follow up on {title}"),
                        ..Default::default()
                    },
                    core::Todo {
                        id: format!("{id}-t1"),
                        task: format!("Share notes for {title}"),
                        ..Default::default()
                    },
                ],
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
            search: Default::default(),
        }
    }

    #[test]
    fn saved_lookalike_projects_and_renamed_aliases_keep_unassigned_counts_separate() {
        let _scoped = crate::test_paths::scoped();
        let cases = [
            (r#"{"projects":["unsorted"]}"#, "unsorted", "unsorted"),
            (r#"{"projects":["UNSORTED"]}"#, "UNSORTED", "UNSORTED"),
            (r#"{"projects":["Unsorted!"]}"#, "Unsorted!", "Unsorted!"),
            (
                r#"{"projects":["unsorted","Ops"],"aliases":{"unsorted":"Ops"}}"#,
                "unsorted",
                "Ops",
            ),
        ];
        for (raw, saved_name, expected_name) in cases {
            let root = tempfile::tempdir().unwrap();
            let dev = serde_json::json!({"id": "5".repeat(32), "name": "dev-5"});
            std::fs::write(root.path().join("device.json"), dev.to_string()).unwrap();
            std::fs::write(root.path().join("projects.json"), raw).unwrap();

            let detect = crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);
            let mut state = State::new_in(Some(StateStore::new(root.path().to_path_buf())), false);
            crate::ui::hex::SKIP_INSTALL_DETECT.set(detect);
            crate::ui::area_scene::wait(&mut state);
            state.config.features.projects = true;
            state.meetings = (1..=5)
                .map(|i| unassigned_meeting(&format!("180000000000{i}-{i}"), &format!("Sync {i}")))
                .collect();
            state.tasks.projects = state.tasks.store.load_projects().unwrap();
            state.rebuild_tasks();
            crate::ui::area_scene::wait(&mut state);

            let entries = project_entries(&state);
            let entry = entries
                .iter()
                .find(|e| e.name == expected_name)
                .expect("saved project remains visible");
            assert_eq!(entry.meetings, 0);
            assert_eq!(entry.open_tasks, 0);
            assert!(!entry.active);
            assert_eq!(state.tasks.all.len(), 10);
            assert!(state.tasks.all.iter().all(|t| t.project == core::UNSORTED));

            state.open_project_detail(Some(entry.id.clone()));
            assert!(state.page() == Page::ProjectDetail);
            assert_eq!(state.hub.project_id.as_deref(), Some(entry.id.as_str()));

            let explicit_id = "1800000000009-9";
            state
                .meetings
                .push(unassigned_meeting(explicit_id, "Explicit sync"));
            state.tasks.projects = state
                .tasks
                .store
                .update_projects(|p| {
                    p.meeting_projects
                        .insert(explicit_id.into(), saved_name.into());
                })
                .unwrap();
            state.tasks.overrides = state
                .tasks
                .store
                .update_overrides(|o| {
                    o.tasks.entry(explicit_id.into()).or_default().insert(
                        "0".into(),
                        core::TaskOverride {
                            project: Some(saved_name.into()),
                            assignment: Some(core::areas::ProjectChoice {
                                project: saved_name.into(),
                                revision: "rev-explicit".into(),
                            }),
                            task: Some("Follow up on Explicit sync".into()),
                            ..Default::default()
                        },
                    );
                })
                .unwrap();
            state.rebuild_tasks();
            crate::ui::area_scene::wait(&mut state);

            let updated = project_entries(&state);
            let entry = updated.iter().find(|e| e.name == expected_name).unwrap();
            assert_eq!(entry.meetings, 1);
            assert_eq!(entry.open_tasks, 1);
            assert_eq!(
                state
                    .tasks
                    .all
                    .iter()
                    .filter(|t| t.project == core::UNSORTED)
                    .count(),
                11
            );
        }
    }

    #[test]
    fn an_empty_filter_offers_a_new_project_not_the_first_one() {
        let _scoped = crate::test_paths::scoped();
        let dir = tempfile::tempdir().unwrap();
        let detect = crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);
        let mut state = State::new_in(Some(StateStore::new(dir.path().to_path_buf())), false);
        crate::ui::hex::SKIP_INSTALL_DETECT.set(detect);
        state.hex_open = false;
        state.config.features.projects = true;
        state.open_projects();
        let label = |rt: &rune::Runtime<State>| {
            rt.elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some("projects-empty-create"))
                .and_then(|e| e.accessible_name)
        };
        let mut rt = rune::Runtime::new(
            state,
            crate::ui::view,
            (1320.0, 900.0),
            rune::Env::default(),
        );
        rt.frame(0.0);
        assert_eq!(label(&rt).as_deref(), Some("Create your first project"));

        rt.update(|s, _| {
            s.tasks.names = vec!["Quiet one".into()];
            s.projects_page.filter = ProjectsFilter::Active;
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!(project_entries(&rt.state).iter().all(|e| !e.active));
        assert_eq!(label(&rt).as_deref(), Some("New project"));
    }

    #[test]
    fn pasted_lines_keep_their_words_apart_in_a_new_project() {
        let _scoped = crate::test_paths::scoped();
        for newline in ["\n", "\r\n"] {
            let root = tempfile::tempdir().unwrap();
            let mut state = project::tests::state_with_store(root.path());
            state.hex_open = false;
            state.open_projects();
            state.start_new_project_in_directory();
            let mut rt = rune::Runtime::new(
                state,
                crate::ui::view,
                (1320.0, 900.0),
                rune::Env::default(),
            );
            rt.frame(0.0);
            rt.paste(["Call", "the", "supplier"].join(newline));
            rt.frame(0.0);
            rt.update(|s, _| s.submit_new_project_in_directory());

            let saved = rt.state.tasks.store.load_projects().unwrap();
            assert_eq!(saved.matches("Call the supplier"), ["Call the supplier"]);
        }
    }

    #[test]
    fn cancelling_new_project_in_directory_clears_only_its_own_refusal() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let mut state = project::tests::state_with_store(root.path());
        let expected = "Unsorted is used for work without a project. Choose another name.";
        state.hex_open = false;
        state.open_projects();

        let mut rt = rune::Runtime::new(
            state,
            crate::ui::view,
            (1320.0, 900.0),
            rune::Env::default(),
        );
        rt.settle_all();
        rt.frame(0.0);

        let tap = |rt: &mut rune::Runtime<State>, key: &str| {
            let (x, y) = rt.find(key).unwrap_or_else(|| panic!("Missing {key}"));
            rt.pointer_move(x, y);
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.settle_all();
            rt.frame(0.0);
        };
        let shows = |rt: &rune::Runtime<State>, text: &str| {
            rt.elements()
                .into_iter()
                .any(|e| !e.exiting && e.text.as_deref() == Some(text))
        };

        tap(&mut rt, "projects-new-button");
        tap(&mut rt, "projects-create-input");
        rt.paste("Unsorted");
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(rt.state.projects_page.new_name.text, "Unsorted");
        tap(&mut rt, "projects-create-submit");
        assert_eq!(rt.state.notice.as_deref(), Some(expected));
        assert!(shows(&rt, expected));

        tap(&mut rt, "projects-create-cancel");
        assert!(!rt.state.projects_page.creating);
        assert_eq!(rt.state.notice, None);
        assert!(!shows(&rt, expected));

        let other = "Could not pin the project.";
        tap(&mut rt, "projects-new-button");
        tap(&mut rt, "projects-create-input");
        rt.paste("Unsorted");
        rt.settle_all();
        rt.frame(0.0);
        tap(&mut rt, "projects-create-submit");
        assert_eq!(rt.state.notice.as_deref(), Some(expected));
        rt.update(|s, _| s.notice = Some(other.into()));
        rt.settle_all();
        rt.frame(0.0);

        tap(&mut rt, "projects-create-cancel");
        assert!(!rt.state.projects_page.creating);
        assert_eq!(rt.state.notice.as_deref(), Some(other));
        assert!(shows(&rt, other));

        tap(&mut rt, "projects-new-button");
        tap(&mut rt, "projects-create-cancel");
        assert_eq!(rt.state.notice.as_deref(), Some(other));
        assert!(shows(&rt, other));
    }
}
