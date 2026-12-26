//! A meeting's project, shown as a chip on its home row and under its title. The pipeline's
//! guess (from `tasks.json`) shows as a suggestion until the owner accepts or changes it.
//! Both write the same per-task overrides the Tasks view writes, in one file write.
use super::{State, roles, theme::Palette, widgets::pressable};
use crate::ui::kit::line_input::LineInput;
use rune::{El, Key, KeyEvent, TextEdit, Tx, col, row};
use rune_kit::{Kit, Menu, MenuItem, Placement, TextInput};
use sidenote::core::{self, TaskOverride, UNSORTED};

pub(super) const CREATE_FAILED: &str = "Could not create the project. Try again.";

/// Keeps a failed save's error kind and code in the app log, without paths or names.
pub(super) fn log_save_error(error: &std::io::Error) {
    log_store_error("projects save", error);
}

pub(super) fn log_store_error(context: &str, error: &std::io::Error) {
    sidenote::listener::log(&format!(
        "{context} io_error kind={:?} raw_os_error={:?}",
        error.kind(),
        sidenote::core::io_os_code(error)
    ));
}

/// The app's own refusals are shown as written. Any other error is logged and shown as `plain`.
pub(super) fn save_notice(error: &std::io::Error, plain: &str) -> String {
    save_notice_for("projects save", error, plain)
}

pub(super) fn save_notice_for(context: &str, error: &std::io::Error, plain: &str) -> String {
    if let Some(message) = core::validation_message(error) {
        return message.into();
    }
    log_store_error(context, error);
    plain.into()
}

/// Clears `slot` only when it still holds the message `owned` recorded.
pub(super) fn clear_matching_notice(slot: &mut Option<String>, owned: &mut Option<String>) {
    if let Some(message) = owned.take()
        && slot.as_deref() == Some(message.as_str())
    {
        *slot = None;
    }
}

/// What the chip shows.
#[derive(Clone)]
pub struct MeetingProject {
    /// None when every to-do is unsorted.
    pub name: Option<String>,
    /// Every to-do in that project was placed there by the owner, not only by the pipeline.
    pub confirmed: bool,
}
pub fn cache(
    projects: &core::Projects,
    pipeline: &core::Pipeline,
    overrides: &core::Overrides,
    tasks: &[core::TaskItem],
    meetings: &[core::Meeting],
) -> std::collections::BTreeMap<String, MeetingProject> {
    let mut grouped: std::collections::HashMap<&str, Vec<&core::TaskItem>> = Default::default();
    for task in tasks.iter().filter(|t| !t.manual) {
        grouped.entry(&task.meeting_id).or_default().push(task);
    }
    let mut out = std::collections::BTreeMap::new();
    for meeting in meetings {
        let id = &meeting.id;
        let value = if let Some(name) = projects.meeting_projects.get(id) {
            MeetingProject {
                name: (name != UNSORTED)
                    .then(|| projects.resolve(name))
                    .filter(|resolved| !resolved.is_empty() && resolved != UNSORTED),
                confirmed: true,
            }
        } else {
            let items = grouped.get(id.as_str());
            let mut candidates: Vec<_> =
                items.into_iter().flatten().map(|t| (**t).clone()).collect();
            let file = pipeline.get(id);
            let mut confirmed = std::collections::BTreeMap::new();
            for task in &mut candidates {
                let edit = overrides
                    .get(id, task.index)
                    .filter(|o| o.task.as_deref().is_none_or(|text| text == task.task));
                let overridden =
                    edit.is_some_and(|o| o.assignment.is_some() || o.project.is_some());
                *confirmed.entry(task.project.clone()).or_insert(true) &= overridden;
            }
            let name = core::dominant_project(candidates.iter()).or_else(|| {
                file.and_then(|f| f.meeting_project.as_deref())
                    .map(|n| projects.resolve(n))
                    .filter(|n| !n.is_empty() && !core::is_reserved_project_name(n))
            });
            let confirmed = name
                .as_ref()
                .is_some_and(|n| confirmed.get(n) == Some(&true));
            let name = name.filter(|n| confirmed || !core::is_reserved_project_name(n));
            MeetingProject { confirmed, name }
        };
        out.insert(id.clone(), value);
    }
    out
}

impl State {
    fn suggested_task_project(&self, id: &str, index: usize) -> Option<String> {
        let file = self.tasks.pipeline.get(id)?;
        file.tasks
            .iter()
            .find(|t| t.i == index)
            .map(|t| &t.project)
            .or(file.meeting_project.as_ref())
            .map(|name| self.tasks.projects.resolve(name))
            .filter(|name| !name.is_empty() && !core::is_reserved_project_name(name))
    }

    fn accept_suggested_project(&mut self, id: &str, name: &str, new_project: bool) {
        self.project_menu = None;
        clear_matching_notice(&mut self.notice, &mut self.suggestion_notice);
        let prior = self.tasks.notice.take();
        if new_project {
            self.create_meeting_project(id, name);
        } else {
            self.set_meeting_project(id, name);
        }
        let failed = std::mem::replace(&mut self.tasks.notice, prior);
        if failed.is_some() {
            self.suggestion_notice.clone_from(&failed);
            self.notice = failed;
        }
    }

    /// The dominant suggestion or user choice. A text-bound override wins over the model.
    pub fn meeting_project(&self, id: &str) -> Option<MeetingProject> {
        if !self.config.features.projects {
            return None;
        }
        self.areas.meeting_projects.get(id).cloned()
    }

    /// Moves the to-dos that sit in the meeting's project (or every to-do, when none is
    /// set) to `name`. To-dos the owner filed elsewhere one by one stay where they are.
    /// Accepting a suggestion is the same call with the suggested name.
    pub fn set_meeting_project(&mut self, id: &str, name: &str) {
        if self.areas.pending.is_some() {
            self.tasks.notice =
                Some("Wait for the area change to finish before editing projects.".into());
            return;
        }
        if !self.config.features.projects {
            return;
        }
        self.project_menu = None;
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        let known = self.cached_project(name);
        if name != UNSORTED && known.is_none() {
            self.start_project_form(id);
            self.project_input = TextEdit::new(name);
            return;
        }
        let name = known.unwrap_or_else(|| name.into());
        let from = self
            .meeting_project(id)
            .and_then(|m| m.name)
            .unwrap_or_else(|| UNSORTED.to_string());
        let targets: Vec<(usize, String)> = self
            .tasks
            .all
            .iter()
            .filter(|t| {
                t.meeting_id == id
                    && (t.project == from
                        || (t.project == UNSORTED
                            && self
                                .tasks
                                .overrides
                                .get(id, t.index)
                                .filter(|o| o.task.as_deref().is_none_or(|text| text == t.task))
                                .and_then(|o| o.project.as_ref())
                                .is_none()
                            && self.suggested_task_project(id, t.index).as_deref()
                                == Some(from.as_str())))
            })
            .map(|t| (t.index, t.task.clone()))
            .collect();
        let result = self.tasks.store.update_overrides(|o| {
            let per_meeting = o.tasks.entry(id.to_string()).or_default();
            for (index, task) in &targets {
                let entry = per_meeting.entry(index.to_string()).or_default();
                // An override made against other text belongs to a different to-do.
                if entry.task.as_deref().is_some_and(|t| t != task) {
                    *entry = TaskOverride::default();
                }
                entry.project = Some(name.clone());
                entry.assignment = Some(core::areas::ProjectChoice {
                    project: name.clone(),
                    revision: format!(
                        "meeting-choice-{}",
                        chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
                    ),
                });
                entry.task = Some(task.clone());
            }
        });
        match result {
            Ok(o) => {
                self.tasks.overrides = o;
                match self.tasks.store.assign_meeting(id, &name) {
                    Ok(p) => {
                        self.tasks.projects = p;
                        self.tasks.notice = None;
                    }
                    Err(e) => self.tasks.notice = Some(save_notice(&e, super::tasks::SAVE_FAILED)),
                }
                self.rebuild_tasks();
            }
            Err(_) => self.tasks.notice = Some(super::tasks::SAVE_FAILED.into()),
        }
    }

    /// Keeps both cached project lists in sync after `projects.json` changes.
    pub(super) fn set_projects(&mut self, projects: core::Projects) {
        self.tasks.names = core::project_names(&projects, &self.tasks.all);
        self.tasks.projects = projects;
    }

    /// Saves a new project and refreshes both cached project lists.
    pub(super) fn create_project(&mut self, name: &str) -> std::io::Result<String> {
        let projects = self.tasks.store.add_project(name)?;
        let resolved = projects.resolve(name);
        self.set_projects(projects);
        Ok(resolved)
    }

    fn create_meeting_project(&mut self, id: &str, name: &str) {
        match self.create_project(name) {
            Ok(_) => {
                self.close_project_form();
                self.set_meeting_project(id, name);
            }
            Err(e) => {
                let message = save_notice(&e, CREATE_FAILED);
                self.project_form_notice = Some(message.clone());
                self.tasks.notice = Some(message);
            }
        }
    }

    pub fn start_project_form(&mut self, id: &str) {
        if !self.config.features.projects {
            return;
        }
        self.project_menu = None;
        self.project_form_notice = None;
        self.tasks.notice = None;
        let mut e = TextEdit::new("");
        e.focused = true;
        self.project_input = e;
        self.project_form = Some(id.to_string());
    }

    /// Closes the form and drops the message it showed, so it can't turn up on another page.
    pub(super) fn close_project_form(&mut self) {
        if self.project_form.take().is_some() {
            clear_matching_notice(&mut self.tasks.notice, &mut self.project_form_notice);
        }
    }

    fn commit_project_form(&mut self) {
        let Some(id) = self.project_form.clone() else {
            return;
        };
        let name = self.project_input.text.clone();
        if core::is_reserved_project_name(&name) && self.cached_project(name.trim()).is_none() {
            self.create_meeting_project(&id, &name);
            return;
        }
        self.close_project_form();
        self.set_meeting_project(&id, &name);
    }
}

/// The project chip, or None for a meeting without to-dos.
pub fn chip(s: &State, k: &Kit, id: &str, p: Palette, layer: &mut Vec<El>) -> Option<El> {
    chip_with(s, k, id, p, layer, false)
}
pub fn reading_chip(s: &State, k: &Kit, id: &str, p: Palette, layer: &mut Vec<El>) -> Option<El> {
    chip_with(s, k, id, p, layer, true)
}
fn chip_with(
    s: &State,
    k: &Kit,
    id: &str,
    p: Palette,
    layer: &mut Vec<El>,
    quiet: bool,
) -> Option<El> {
    if !s.config.features.projects {
        return None;
    }
    let mut mp = s.meeting_project(id)?;
    let target = s.areas.activity.meetings.get(id);
    if target.is_some_and(|t| t.project_id.is_none()) {
        mp.confirmed = true;
    }
    let display_name = target.map(|t| s.areas.catalog.label(t)).or_else(|| {
        mp.name.as_deref().map(|n| {
            s.areas
                .project_labels
                .get(n)
                .cloned()
                .unwrap_or_else(|| n.into())
        })
    });
    let open = s.project_menu.as_deref() == Some(id);
    let chevron = rune::icon(
        if open {
            k.glyph.chevron_up
        } else {
            k.glyph.chevron_down
        },
        16.0,
    )
    .color(p.faint);
    let new_project = !mp.confirmed
        && mp.name.as_ref().is_some_and(|name| {
            !s.tasks
                .names
                .iter()
                .any(|known| known.eq_ignore_ascii_case(name))
        });
    let guessed = mp.name.is_some() && !mp.confirmed;
    let label = match if quiet { &display_name } else { &mp.name } {
        Some(n) if guessed => format!("Suggested project: {n}. Change it"),
        Some(n) => format!("Project: {n}. Change it"),
        None => "Add this meeting to a project".into(),
    };
    let name_ink = if mp.confirmed && !quiet {
        p.soft
    } else {
        p.ink
    };
    let trigger_row = row()
        .gap(4.0)
        .items_center()
        .children((quiet && guessed).then(|| {
            roles::SMALL
                .wrap("Suggested", p.soft)
                .key("meeting-project-suggestion")
                .a11y_hidden()
        }))
        .child(
            (if quiet {
                roles::COMPACT_SECTION.regular()
            } else {
                roles::META.medium()
            })
            .line(
                display_name.unwrap_or_else(|| "Add to project".into()),
                if quiet {
                    p.body
                } else if mp.name.is_some() {
                    name_ink
                } else {
                    p.faint
                },
            )
            .shrink()
            .max_w(190.0),
        )
        .children((!quiet && (s.selected.is_some() || s.on_live())).then_some(chevron));
    let menu_id = id.to_string();
    let trigger = pressable(trigger_row)
        .label(label)
        .min_w(0.0)
        .pl(10.0)
        .pr(6.0)
        .py(2.0)
        .radius(999.0)
        .hover(p.chip)
        .on_press(move |s: &mut State| {
            let same = s.project_menu.as_deref() == Some(menu_id.as_str());
            s.project_menu = (!same).then(|| menu_id.clone());
        });
    let trigger = if quiet {
        trigger
            .key(format!("meeting-project-{id}"))
            .shrink()
            .max_w_full()
            .h(20.0)
            .px(0.0)
            .py(0.0)
            .radius(crate::ui::kit::tokens::corner(6.0))
            .hover(p.chip)
            .focus_ring(2.0, 1.0, p.accent)
    } else {
        trigger
    };
    let mut menu = Menu::new(format!("proj-{id}"))
        .trigger(trigger)
        .open(open)
        .placement(Placement::BottomStart)
        .min_width(240.0);
    if open {
        menu = menu
            .on_close(|s: &mut State| s.project_menu = None)
            .group_label("Choose an existing project");
        if quiet && let Some(name) = mp.name.as_ref().filter(|_| !mp.confirmed) {
            let (id, name) = (id.to_string(), name.clone());
            menu = menu.item(MenuItem::new("Use suggested project").on_select(
                move |s: &mut State| s.accept_suggested_project(&id, &name, new_project),
            ));
        }
        for n in &s.tasks.names {
            let (id, n_owned) = (id.to_string(), n.clone());
            menu = menu.item(
                MenuItem::new(n.clone())
                    .checked(mp.name.as_deref() == Some(n.as_str()))
                    .on_select(move |s: &mut State| s.set_meeting_project(&id, &n_owned)),
            );
        }
        let new_id = id.to_string();
        menu = menu.item(
            MenuItem::new("New project...")
                .on_select(move |s: &mut State| s.start_project_form(&new_id)),
        );
        menu = menu.separator().group_label("Area-only work");
        for area in s.areas.catalog.areas.values() {
            let (area_id, key) = (area.id.clone(), core::areas::meeting_key(id));
            menu = menu.item(MenuItem::new(&area.name).on_select(move |s: &mut State| {
                s.project_menu = None;
                s.assign_area(key.clone(), area_id.clone());
            }));
        }
        if mp.name.is_some() {
            let id = id.to_string();
            menu = menu.separator().item(
                MenuItem::new("No project")
                    .on_select(move |s: &mut State| s.set_meeting_project(&id, UNSORTED)),
            );
        }
    }
    let menu = menu.build(k, layer).min_w(0.0);
    let mut wrap = row()
        .items_center()
        .key(format!("project-{id}"))
        .min_w(0.0)
        .max_w(420.0)
        .radius(crate::ui::kit::tokens::corner(if quiet {
            6.0
        } else {
            12.0
        }))
        .child(menu.shrink());
    if guessed && !quiet {
        wrap = wrap.border(1.0, p.line).border_dash(4.0, 3.0);
    } else if !quiet {
        wrap = wrap.border(1.0, p.line);
    }
    if guessed && !quiet {
        let dismiss_id = id.to_string();
        let id = id.to_string();
        let name = mp.name.clone().unwrap_or_default();
        let accept = pressable(
            roles::META
                .bold()
                .wrap(if new_project { "Create" } else { "Add" }, p.ink),
        )
        .key(format!("project-accept-{id}"))
        .label(format!(
            "{} the project {name}",
            if new_project { "Create" } else { "Accept" }
        ))
        .help(if new_project {
            "Create this project"
        } else {
            "Accept this project"
        })
        .px(8.0)
        .radius(999.0)
        .hover(p.chip)
        .on_press(move |s: &mut State| s.accept_suggested_project(&id, &name, new_project));
        let dismiss = pressable(roles::meta("Dismiss", p))
            .key(format!("project-dismiss-{dismiss_id}"))
            .label("Dismiss this project suggestion")
            .px(8.0)
            .radius(999.0)
            .hover(p.chip)
            .on_press(move |s: &mut State| s.set_meeting_project(&dismiss_id, UNSORTED));
        wrap = wrap.flex_wrap().child(accept).child(dismiss);
    }
    Some(wrap)
}

fn form_key(s: &mut State, e: &KeyEvent, tx: &mut Tx) -> bool {
    if e.key == Key::Escape {
        s.close_project_form();
        tx.blur();
        return true;
    }
    false
}

/// The small form "New project..." opens, under the chip's row.
pub fn form(s: &State, k: &Kit, id: &str, p: Palette) -> Option<El> {
    if !s.config.features.projects || s.project_form.as_deref() != Some(id) {
        return None;
    }
    let input = TextInput::new(&s.project_input)
        .plain()
        .placeholder("New project name")
        .on_line_edit(|s: &mut State| &mut s.project_input)
        .on_submit(|s: &mut State, _| s.commit_project_form())
        .on_key(form_key)
        .height(34.0)
        .build(k)
        .key("project-input")
        .border(1.0, p.accent) // focus ring
        .radius(crate::ui::kit::tokens::corner(8.0))
        .fill(p.card)
        .grow(1.0)
        .min_w(0.0);
    let area_alias = s
        .areas
        .alias_names
        .contains(&core::project_merge::normalized_name(&s.project_input.text));
    let matches = if area_alias {
        Vec::new()
    } else {
        s.tasks.projects.matches(&s.project_input.text)
    };
    let typed = s.project_input.text.trim().to_string();
    let mut choices = col()
        .w_full()
        .gap(6.0)
        .mt(8.0)
        .child(roles::GROUP.wrap("Use an existing project", p.soft));
    if area_alias {
        choices=choices.child(roles::SMALL.wrap("This name belongs to an area. Choose Area-only work in the meeting picker, or choose a project below.",p.soft));
    }
    for name in if matches.is_empty() {
        &s.tasks.names
    } else {
        &matches
    } {
        let (id, name) = (id.to_string(), name.clone());
        choices = choices.child(super::widgets::action(name.clone(), p).on_press(
            move |s: &mut State| {
                s.close_project_form();
                s.set_meeting_project(&id, &name);
            },
        ));
    }
    if !typed.is_empty() && matches.is_empty() && !area_alias {
        let id = id.to_string();
        choices = choices.child(
            super::widgets::button(
                format!("Create {typed}"),
                "project-create",
                super::widgets::ButtonRole::Secondary,
                p,
            )
            .on_press(move |s: &mut State| s.create_meeting_project(&id, &typed)),
        );
    }
    Some(
        col()
            .w_full()
            .max_w(460.0)
            .child(
                row()
                    .w_full()
                    .max_w(460.0)
                    .gap(8.0)
                    .items_center()
                    .mt(8.0)
                    .child(input)
                    .children((matches.len() == 1).then(|| {
                        super::tasks::button("Use project", "project-save", true, p)
                            .on_press(|s: &mut State| s.commit_project_form())
                    }))
                    .child(
                        super::tasks::button("Cancel", "project-cancel", false, p)
                            .on_press(|s: &mut State| s.close_project_form()),
                    ),
            )
            .children(s.tasks.notice.as_deref().map(|note| {
                roles::SMALL
                    .wrap(note, p.danger)
                    .key("project-form-notice")
                    .role("alert")
                    .mt(crate::ui::kit::tokens::Space::X6)
            }))
            .child(choices),
    )
}

/// The same synthetic home row before and after the real Create / Dismiss actions.
pub fn scene(s: &mut State, action: &str) {
    s.go_meetings();
    let Some(m) = s.meetings.iter_mut().find(|m| !m.summary.todo.is_empty()) else {
        return;
    };
    let id = m.id.clone();
    m.title = "Website launch planning".into();
    let tags = m
        .summary
        .todo
        .iter()
        .enumerate()
        .map(|(i, _)| core::TaskTag {
            i,
            project: "Website launch".into(),
            new: true,
            mine: None,
        })
        .collect();
    s.tasks.pipeline.insert(
        id.clone(),
        core::TasksFile {
            meeting_project: Some("Website launch".into()),
            tasks: tags,
        },
    );
    s.rebuild_tasks();
    if action == "existing" {
        s.tasks.projects = s
            .tasks
            .store
            .add_project("Website launch")
            .expect("render existing project saved");
        s.rebuild_tasks();
    }
    match action {
        "create" => s.create_meeting_project(&id, "Website launch"),
        "dismiss" => s.set_meeting_project(&id, UNSORTED),
        _ => (),
    }
    // Reload persisted state so the after renders also exercise the storage read path.
    s.tasks.projects = s
        .tasks
        .store
        .load_projects()
        .expect("render projects readable");
    s.tasks.overrides = s
        .tasks
        .store
        .load_overrides()
        .expect("render overrides readable");
    s.rebuild_tasks();
    super::area_scene::wait(s);
    let project = s.meeting_project(&id).expect("render meeting has tasks");
    match action {
        "create" => {
            assert!(project.confirmed && project.name.as_deref() == Some("Website launch"));
            assert!(s.tasks.names.iter().any(|n| n == "Website launch"));
        }
        "dismiss" => {
            assert!(project.name.is_none());
            assert!(!s.tasks.names.iter().any(|n| n == "Website launch"));
        }
        "existing" => {
            assert!(!project.confirmed && project.name.as_deref() == Some("Website launch"));
        }
        _ => {
            assert!(!project.confirmed && project.name.as_deref() == Some("Website launch"));
            assert!(!s.tasks.names.iter().any(|n| n == "Website launch"));
        }
    }
    if action == "meeting" {
        s.selected = Some(id);
        s.load_saved();
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::ui::tasks::SAVE_FAILED;
    use std::path::{Path, PathBuf};

    const MEETING: &str = "1800000000001-1";
    const AREA_NAME_REFUSED: &str = "This name belongs to an area. Choose a project inside it.";

    /// A state whose project store is `root`, with a device identity already saved there.
    pub(in crate::ui) fn state_with_store(root: &Path) -> State {
        let device = serde_json::json!({"id": "4".repeat(32), "name": "dev-4"});
        std::fs::write(root.join("device.json"), device.to_string()).unwrap();
        let detect = crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);
        let mut state = State::new_in(None, false);
        crate::ui::hex::SKIP_INSTALL_DETECT.set(detect);
        state.config.features.projects = true;
        state.tasks.store = core::TaskStore::new(root.into());
        state.tasks.notice = None;
        state
    }

    /// A folder in place of the writer lock makes every project write fail with a system error.
    pub(in crate::ui) fn block_projects(root: &Path) -> PathBuf {
        let lock = root
            .join("local/locks")
            .join(format!("{}.lock", blake3::hash(b"projects.json").to_hex()));
        std::fs::create_dir_all(&lock).unwrap();
        lock
    }

    /// Makes the store refuse `name` because an area already uses it.
    pub(in crate::ui) fn reserve_for_area(state: &State, name: &str) {
        state
            .tasks
            .store
            .update_projects(|p| {
                p.other.insert(
                    format!("area-alias:{name}"),
                    serde_json::json!({"kind": "area", "area_id": "a".repeat(32)}),
                );
            })
            .unwrap();
    }

    pub(in crate::ui) fn assert_logged(expected: &str, absent: &[&str]) {
        let log = std::fs::read_to_string(core::log_path()).unwrap();
        assert!(log.contains(expected));
        for item in absent {
            assert!(!log.contains(item));
        }
    }

    #[test]
    fn a_blocked_store_shows_a_plain_message_in_the_meeting_project_form() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let mut s = state_with_store(root.path());
        block_projects(root.path());
        s.start_project_form(MEETING);
        s.project_input = TextEdit::new("Apollo");

        s.create_meeting_project(MEETING, "Apollo");

        assert_eq!(s.tasks.notice.as_deref(), Some(CREATE_FAILED));
        assert_eq!(s.project_form.as_deref(), Some(MEETING));
        assert_eq!(s.project_input.text, "Apollo");
        let saved = s.tasks.store.load_projects().unwrap();
        assert!(saved.matches("Apollo").is_empty());
        assert_logged("projects save io_error kind=", &["Apollo"]);
    }

    #[test]
    fn a_blocked_store_shows_a_plain_message_when_a_meeting_is_assigned() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let mut s = state_with_store(root.path());
        block_projects(root.path());
        s.tasks.names = vec!["Apollo".into()];

        s.set_meeting_project(MEETING, "Apollo");

        assert_eq!(s.tasks.notice.as_deref(), Some(SAVE_FAILED));
        let saved = s.tasks.store.load_projects().unwrap();
        assert!(!saved.meeting_projects.contains_key(MEETING));
    }

    #[test]
    fn a_blocked_identity_shows_a_plain_message_when_a_task_project_is_chosen() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let mut s = state_with_store(root.path());
        std::fs::remove_file(root.path().join("device.json")).unwrap();
        std::fs::create_dir(root.path().join("device.lock")).unwrap();
        s.tasks.names = vec!["Apollo".into()];

        s.save_task_project(MEETING, 0, "Apollo", false);

        assert_eq!(s.tasks.notice.as_deref(), Some(SAVE_FAILED));
    }

    #[test]
    fn refusals_from_the_store_are_still_shown_as_written() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let mut s = state_with_store(root.path());
        reserve_for_area(&s, "Operations");

        s.create_meeting_project(MEETING, "Operations");
        assert_eq!(s.tasks.notice.as_deref(), Some(AREA_NAME_REFUSED));

        s.tasks.names = vec!["Apollo".into()];
        s.set_meeting_project(MEETING, "Apollo");
        assert_eq!(
            s.tasks.notice.as_deref(),
            Some("Choose or explicitly create a project first")
        );
    }

    #[test]
    fn unsorted_is_refused_in_the_meeting_project_form() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let mut s = state_with_store(root.path());
        let expected = "Unsorted is used for work without a project. Choose another name.";
        s.tasks.notice = Some("Your draft is kept. Save it before closing.".into());
        s.start_project_form(MEETING);
        assert_eq!(s.tasks.notice, None);
        s.project_input = TextEdit::new("Unsorted");

        s.create_meeting_project(MEETING, "Unsorted");

        assert_eq!(s.tasks.notice.as_deref(), Some(expected));
        assert_eq!(s.project_form.as_deref(), Some(MEETING));
        assert_eq!(s.project_input.text, "Unsorted");
        let saved = s.tasks.store.load_projects().unwrap();
        assert!(saved.projects.is_empty());
        assert!(!saved.meeting_projects.contains_key(MEETING));

        s.tasks.notice = None;
        for candidate in ["  Unsorted  ", "unsorted", "UNSORTED", "Unsorted!"] {
            s.tasks.notice = None;
            s.project_input = TextEdit::new(candidate);
            s.commit_project_form();

            assert_eq!(s.tasks.notice.as_deref(), Some(expected));
            assert_eq!(s.project_form.as_deref(), Some(MEETING));
            assert_eq!(s.project_input.text, candidate);
            let saved = s.tasks.store.load_projects().unwrap();
            assert!(saved.projects.is_empty());
            assert!(!saved.meeting_projects.contains_key(MEETING));
        }

        let mut rt = rune::Runtime::new(
            s,
            |s: &State, _| {
                let p = crate::ui::theme::palette(false);
                let k = crate::ui::theme::kit(&p);
                form(s, &k, MEETING, p).unwrap_or_else(col)
            },
            (800.0, 400.0),
            rune::Env::default(),
        );
        rt.frame(0.0);
        let notice = rt
            .elements()
            .into_iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some("project-form-notice"));
        assert_eq!(notice.and_then(|e| e.text).as_deref(), Some(expected));

        let tap = |rt: &mut rune::Runtime<State>, key: &str| {
            let (x, y) = rt.find(key).unwrap_or_else(|| panic!("Missing {key}"));
            rt.pointer_move(x, y);
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.2);
        };
        tap(&mut rt, "project-cancel");
        assert_eq!(rt.state.project_form, None);
        assert_eq!(rt.state.tasks.notice, None);

        rt.update(|s, _| {
            s.start_project_form(MEETING);
            s.create_meeting_project(MEETING, "Unsorted!");
        });
        rt.frame(0.2);
        assert_eq!(rt.state.tasks.notice.as_deref(), Some(expected));
        tap(&mut rt, "project-input");
        rt.key(Key::Escape.into());
        rt.frame(0.0);
        assert_eq!(rt.state.project_form, None);
        assert_eq!(rt.state.tasks.notice, None);
    }

    fn meeting_with_todos(id: &str, title: &str, todos: &[&str]) -> core::Meeting {
        core::Meeting {
            folder: Default::default(),
            device: None,
            source_device_id: None,
            id: id.into(),
            title: title.into(),
            diary_title: title.into(),
            summary: core::Summary {
                title: title.into(),
                todo: todos
                    .iter()
                    .enumerate()
                    .map(|(i, text)| core::Todo {
                        id: format!("{id}-t{i}"),
                        task: (*text).into(),
                        ..Default::default()
                    })
                    .collect(),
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
    fn choosing_no_project_removes_a_meeting_from_a_lookalike_project() {
        let _scoped = crate::test_paths::scoped();
        for saved_name in ["unsorted", "UNSORTED", "Unsorted!"] {
            let root = tempfile::tempdir().unwrap();
            let device = serde_json::json!({"id": "4".repeat(32), "name": "dev-4"});
            std::fs::write(root.path().join("device.json"), device.to_string()).unwrap();
            std::fs::write(
                root.path().join("projects.json"),
                serde_json::json!({
                    "projects": [saved_name],
                    "meeting_projects": { MEETING: saved_name }
                })
                .to_string(),
            )
            .unwrap();
            let mut overrides = core::Overrides::default();
            for (i, text) in [(0, "Draft spec"), (1, "Send agenda")] {
                overrides.tasks.entry(MEETING.into()).or_default().insert(
                    i.to_string(),
                    TaskOverride {
                        project: Some(saved_name.into()),
                        assignment: Some(core::areas::ProjectChoice {
                            project: saved_name.into(),
                            revision: format!("rev-{i}"),
                        }),
                        task: Some(text.into()),
                        ..Default::default()
                    },
                );
            }
            std::fs::write(
                root.path().join("task-overrides.json"),
                serde_json::to_vec(&overrides).unwrap(),
            )
            .unwrap();

            let detect = crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);
            let mut s = State::new_in(
                Some(core::StateStore::new(root.path().to_path_buf())),
                false,
            );
            crate::ui::hex::SKIP_INSTALL_DETECT.set(detect);
            crate::ui::area_scene::wait(&mut s);
            s.config.features.projects = true;
            s.meetings = vec![
                meeting_with_todos(MEETING, "Harbor review", &["Draft spec", "Send agenda"]),
                meeting_with_todos(
                    "1800000000002-2",
                    "Lantern sync",
                    &["Check notes", "File summary"],
                ),
            ];
            s.tasks.projects = s.tasks.store.load_projects().unwrap();
            s.tasks.overrides = s.tasks.store.load_overrides().unwrap();
            s.rebuild_tasks();
            crate::ui::area_scene::wait(&mut s);

            assert_eq!(
                s.meeting_project(MEETING).and_then(|m| m.name).as_deref(),
                Some(saved_name)
            );
            assert_eq!(
                s.meeting_project("1800000000002-2").and_then(|m| m.name),
                None
            );
            assert_eq!(s.nav.project_counts.get(saved_name).copied(), Some(1));

            s.set_meeting_project(MEETING, UNSORTED);
            crate::ui::area_scene::wait(&mut s);

            assert_eq!(s.tasks.notice, None);
            assert_eq!(s.meeting_project(MEETING).and_then(|m| m.name), None);
            assert_eq!(s.nav.meeting_project.get(MEETING), None);
            assert_eq!(
                s.nav.project_counts.get(saved_name).copied().unwrap_or(0),
                0
            );
            assert!(s.tasks.all.iter().all(|t| t.project == UNSORTED));
            let saved = s.tasks.store.load_projects().unwrap();
            assert_eq!(
                saved.meeting_projects.get(MEETING).map(String::as_str),
                Some(UNSORTED)
            );
            let entries = crate::ui::projects_page::project_entries(&s);
            let entry = entries.iter().find(|e| e.name == saved_name).unwrap();
            assert_eq!(entry.meetings, 0);
            assert_eq!(entry.open_tasks, 0);
        }
    }

    #[test]
    fn suggested_reserved_unsorted_counts_as_no_suggestion() {
        let _scoped = crate::test_paths::scoped();
        let meetings = vec![meeting_with_todos(
            MEETING,
            "Harbor review",
            &["Draft spec"],
        )];
        let overrides = core::Overrides::default();
        let projects = core::Projects::default();

        for candidate in [
            "unsorted",
            "Unsorted",
            "UNSORTED",
            "Unsorted!",
            "  unsorted  ",
            "Unsorteds",
        ] {
            let mut pipeline = core::Pipeline::default();
            pipeline.insert(
                MEETING.into(),
                core::TasksFile {
                    meeting_project: Some(candidate.into()),
                    tasks: Vec::new(),
                },
            );
            let tasks = core::build_tasks(
                &meetings,
                &pipeline,
                &projects,
                &overrides,
                &Default::default(),
            );
            let cached = cache(&projects, &pipeline, &overrides, &tasks, &meetings);
            let mp = cached.get(MEETING).expect("meeting entry");
            assert_eq!(mp.name, None, "reserved suggestion {candidate} should drop");
            assert!(!mp.confirmed);
        }

        let legacy_projects = core::Projects {
            projects: vec!["unsorted".into()],
            ..Default::default()
        };
        let mut legacy_pipeline = core::Pipeline::default();
        legacy_pipeline.insert(
            MEETING.into(),
            core::TasksFile {
                meeting_project: Some("unsorted".into()),
                tasks: vec![core::TaskTag {
                    i: 0,
                    project: "unsorted".into(),
                    new: false,
                    mine: None,
                }],
            },
        );
        let legacy_tasks = core::build_tasks(
            &meetings,
            &legacy_pipeline,
            &legacy_projects,
            &overrides,
            &Default::default(),
        );
        let legacy_cached = cache(
            &legacy_projects,
            &legacy_pipeline,
            &overrides,
            &legacy_tasks,
            &meetings,
        );
        assert_eq!(legacy_cached[MEETING].name, None);
        assert!(!legacy_cached[MEETING].confirmed);

        let mut control_pipeline = core::Pipeline::default();
        control_pipeline.insert(
            MEETING.into(),
            core::TasksFile {
                meeting_project: Some("Zephyr".into()),
                tasks: Vec::new(),
            },
        );
        let control_cached = cache(&projects, &control_pipeline, &overrides, &[], &meetings);
        assert_eq!(control_cached[MEETING].name.as_deref(), Some("Zephyr"));
        assert!(!control_cached[MEETING].confirmed);
    }

    #[test]
    fn failed_suggestion_accept_closes_menu_and_shows_reason_on_meeting_page() {
        let _scoped = crate::test_paths::scoped();
        for (suggested, expected, block_store) in [
            ("Operations", AREA_NAME_REFUSED, false),
            ("Zephyr", CREATE_FAILED, true),
        ] {
            let root = tempfile::tempdir().unwrap();
            let device = serde_json::json!({"id": "4".repeat(32), "name": "dev-4"});
            std::fs::write(root.path().join("device.json"), device.to_string()).unwrap();
            let detect = crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);
            let mut s = State::new_in(
                Some(core::StateStore::new(root.path().to_path_buf())),
                false,
            );
            crate::ui::hex::SKIP_INSTALL_DETECT.set(detect);
            crate::ui::area_scene::wait(&mut s);
            s.hex_open = false;
            s.config.features.projects = true;
            s.meeting_ui.tabs = false;
            s.tasks.notice = None;
            s.meetings = vec![meeting_with_todos(
                MEETING,
                "Harbor review",
                &["Draft spec"],
            )];
            s.tasks.pipeline.insert(
                MEETING.into(),
                core::TasksFile {
                    meeting_project: Some(suggested.into()),
                    tasks: Vec::new(),
                },
            );
            s.rebuild_tasks();
            crate::ui::area_scene::wait(&mut s);
            let lock = block_store.then(|| block_projects(root.path()));
            if lock.is_none() {
                reserve_for_area(&s, suggested);
            }

            let mut rt =
                rune::Runtime::new(s, crate::ui::view, (1320.0, 900.0), rune::Env::default());
            rt.update(|s, tx| s.select(MEETING, tx));
            rt.settle_all();
            rt.frame(0.0);

            let (x, y) = rt
                .find(&format!("meeting-project-{MEETING}"))
                .expect("meeting project chip");
            rt.pointer_move(x, y);
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.settle_all();
            rt.frame(0.0);

            let rect = rt
                .elements()
                .into_iter()
                .find(|e| {
                    !e.exiting
                        && (e.label.as_deref() == Some("Use suggested project")
                            || e.text.as_deref() == Some("Use suggested project"))
                })
                .expect("Use suggested project menu item")
                .rect;
            let (mx, my) = (rect[0] + rect[2] / 2.0, rect[1] + rect[3] / 2.0);
            rt.pointer_move(mx, my);
            rt.pointer_down(mx, my);
            rt.pointer_up(mx, my);
            rt.settle_all();
            rt.frame(0.0);

            assert_eq!(rt.state.project_menu, None);
            assert_eq!(rt.state.notice.as_deref(), Some(expected));
            assert_eq!(rt.state.tasks.notice, None);
            assert!(rt.find("meeting-reading-notice").is_some());
            assert!(
                rt.elements()
                    .into_iter()
                    .any(|e| !e.exiting && e.text.as_deref() == Some(expected))
            );

            if let Some(lock) = lock {
                std::fs::remove_dir(lock).unwrap();
                rt.update(|s, _| s.accept_suggested_project(MEETING, suggested, true));
                assert_eq!(rt.state.notice, None);
                assert_eq!(rt.state.tasks.notice, None);
                assert!(rt.state.tasks.names.iter().any(|name| name == suggested));

                let unrelated = "Summary is already running.";
                rt.update(|s, _| {
                    s.notice = Some(unrelated.into());
                    s.accept_suggested_project(MEETING, suggested, false);
                });
                assert_eq!(rt.state.notice.as_deref(), Some(unrelated));
            }
        }
    }

    #[test]
    fn pasted_lines_keep_their_words_apart_in_the_project_name() {
        let _scoped = crate::test_paths::scoped();
        for newline in ["\n", "\r\n"] {
            let root = tempfile::tempdir().unwrap();
            let mut s = state_with_store(root.path());
            s.start_project_form(MEETING);
            let mut rt = rune::Runtime::new(
                s,
                |s: &State, _: &mut rune::Cx<State>| {
                    let p = crate::ui::theme::palette(false);
                    let form = form(s, &crate::ui::theme::kit(&p), MEETING, p);
                    col().w_full().children(form)
                },
                (480.0, 800.0),
                rune::Env::default(),
            );
            rt.frame(0.0);
            rt.paste("Old name");
            rt.frame(0.0);
            rt.update(|s, _| {
                s.project_input.anchor = 0;
                s.project_input.focus = s.project_input.text.len();
            });
            rt.frame(0.0);

            rt.paste(["Call", "the", "supplier"].join(newline));
            rt.frame(0.0);
            assert_eq!(rt.state.project_input.text, "Call the supplier");

            rt.update(|s, _| s.project_input.undo());
            assert_eq!(rt.state.project_input.text, "Old name");
        }
    }

    #[test]
    fn opening_tasks_from_meeting_page_closes_project_form_and_drops_only_its_own_refusal() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let device = serde_json::json!({"id": "4".repeat(32), "name": "dev-4"});
        std::fs::write(root.path().join("device.json"), device.to_string()).unwrap();
        let detect = crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);
        let mut s = State::new_in(
            Some(core::StateStore::new(root.path().to_path_buf())),
            false,
        );
        crate::ui::hex::SKIP_INSTALL_DETECT.set(detect);
        crate::ui::area_scene::wait(&mut s);
        s.hex_open = false;
        s.config.features.projects = true;
        s.config.features.tasks = true;
        s.meeting_ui.tabs = false;
        s.sidebar_sized.set(true);
        s.sidebar_open.set(true);
        s.meetings = vec![meeting_with_todos(
            MEETING,
            "Harbor review",
            &["Draft spec"],
        )];
        s.rebuild_tasks();
        crate::ui::area_scene::wait(&mut s);

        let mut rt = rune::Runtime::new(s, crate::ui::view, (1320.0, 900.0), rune::Env::default());
        rt.update(|s, tx| s.select(MEETING, tx));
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
        let tap_new_project = |rt: &mut rune::Runtime<State>| {
            tap(rt, &format!("meeting-project-{MEETING}"));
            let rect = rt
                .elements()
                .into_iter()
                .find(|e| {
                    !e.exiting
                        && (e.label.as_deref() == Some("New project...")
                            || e.text.as_deref() == Some("New project..."))
                })
                .expect("Missing New project... menu item")
                .rect;
            let (x, y) = (rect[0] + rect[2] / 2.0, rect[1] + rect[3] / 2.0);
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
        let expected = "Unsorted is used for work without a project. Choose another name.";

        tap_new_project(&mut rt);
        assert_eq!(rt.state.project_form.as_deref(), Some(MEETING));
        tap(&mut rt, "project-input");
        rt.paste("Unsorted");
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(rt.state.project_input.text, "Unsorted");
        tap(&mut rt, "project-create");
        assert_eq!(rt.state.tasks.notice.as_deref(), Some(expected));
        assert!(shows(&rt, expected));

        tap(&mut rt, "view-tasks");
        rt.update(|s, _| crate::ui::area_scene::wait(s));
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(rt.state.view, crate::ui::tasks::View::Tasks);
        assert_eq!(rt.state.project_form, None);
        assert_eq!(rt.state.tasks.notice, None);
        assert!(!shows(&rt, expected));
        assert!(rt.find("tasks-notice-dismiss").is_none());

        rt.update(|s, tx| s.select(MEETING, tx));
        rt.settle_all();
        rt.frame(0.0);
        tap_new_project(&mut rt);
        tap(&mut rt, "project-input");
        rt.paste("Unsorted");
        rt.settle_all();
        rt.frame(0.0);
        tap(&mut rt, "project-create");
        assert_eq!(rt.state.tasks.notice.as_deref(), Some(expected));
        let other = "Task already exists. Opening it.";
        rt.update(|s, _| s.tasks.notice = Some(other.into()));
        rt.settle_all();
        rt.frame(0.0);

        tap(&mut rt, "view-tasks");
        rt.update(|s, _| crate::ui::area_scene::wait(s));
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(rt.state.view, crate::ui::tasks::View::Tasks);
        assert_eq!(rt.state.project_form, None);
        assert_eq!(rt.state.tasks.notice.as_deref(), Some(other));
        assert!(shows(&rt, other));
    }
}
