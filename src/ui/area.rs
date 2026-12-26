use super::{
    State,
    area_editor::{self, Editor},
    list::flat,
    nav::Filter,
    roles,
    theme::Palette,
    widgets::pressable,
};
use crate::ui::{
    kit::tokens::{corner, row_height},
    widgets::ButtonDisabled,
};
use rune::{El, col, row};
use rune_kit::Kit;
use sidenote::core::{
    self, Projects,
    area_ops::{Action, Preview, Receipt},
    areas::{Activity, Catalog},
};
use std::collections::BTreeMap;

#[derive(Default)]
pub struct AreaUi {
    pub(super) open_task_after_refresh: Option<(String, usize, Option<super::tasks::TaskIdentity>)>,
    pub meeting_projects: BTreeMap<String, super::project::MeetingProject>,
    pub project_labels: BTreeMap<String, String>,
    pub catalog: Catalog,
    pub activity: Activity,
    pub receipts: BTreeMap<String, Receipt>,
    pub editor: Option<Editor>,
    pub preview: Option<Preview>,
    pub error: Option<String>,
    error_is_refresh: bool,
    pub(super) has_snapshot: bool,
    #[cfg(test)]
    diary_refreshes: usize,
    snapshot_projects_enabled: bool,
    #[cfg(test)]
    test_refresh_error: Option<i32>,
    #[cfg(test)]
    test_operation_error: Option<i32>,
    pub pending: Option<&'static str>,
    pub generation: u64,
    pub refresh_generation: u64,
    pub refresh_pending: bool,
    pub(super) refresh_failed: bool,
    /// The project store could not be read and nothing was recovered from it.
    pub(super) projects_unreadable: bool,
    pub refresh_again: bool,
    pub alias_names: std::collections::BTreeSet<String>,
    pub own_device: String,
    pub redirect_after_refresh: Option<String>,
    pub discard_action: Option<Option<Action>>,
    pub input_sink: rune::TextEdit,
    pub catalog_revision: String,
    pub notice: Option<String>,
    pub undo_available: std::collections::BTreeSet<String>,
    pub merge_undo_available: std::collections::BTreeSet<String>,
    pub receipt_devices: BTreeMap<String, String>,
    pub show_all: bool,
}
impl AreaUi {
    pub(super) fn has_projects_snapshot(&self) -> bool {
        self.has_snapshot && self.snapshot_projects_enabled && !self.projects_unreadable
    }

    fn apply_snapshot(&mut self, diary_enabled: bool) -> bool {
        let first = !self.has_snapshot;
        self.has_snapshot = true;
        first && diary_enabled
    }
}
pub enum Completion {
    Refreshed(Box<Snapshot>),
    Preview(Box<(Preview, core::area_ops::Inventory)>),
    Inventory(core::area_ops::Inventory),
    Changed(Projects),
}
pub struct Snapshot {
    teams: core::Teams,
    teams_read_succeeded: bool,
    task_grouping: Option<core::TaskGrouping>,
    task_notice: Option<String>,
    mutation_generation: u64,
    projects_enabled: bool,
    projects_unreadable: bool,
    revision: String,
    inventory: Option<core::area_ops::Inventory>,
    undo_available: std::collections::BTreeSet<String>,
    merge_undo_available: std::collections::BTreeSet<String>,
    receipt_devices: BTreeMap<String, String>,
    checked: std::collections::HashMap<String, std::collections::BTreeSet<String>>,
    reloaded_overrides: Option<core::Overrides>,
    all_tasks: Vec<core::TaskItem>,
    task_items: Vec<core::TaskItem>,
    task_names: Vec<String>,
    task_counts: core::TaskCounts,
    meeting_projects: BTreeMap<String, super::project::MeetingProject>,
    project_labels: BTreeMap<String, String>,
    alias_names: std::collections::BTreeSet<String>,
    own_device: String,
    catalog: Catalog,
    activity: Activity,
    receipts: BTreeMap<String, Receipt>,
}
enum Job {
    Inventory,
    Preview(Action),
    Apply(Preview),
    Undo(String),
}
impl State {
    /// Fills cached meeting-to-project entries and activity for newly arrived meetings before the
    /// next Areas snapshot finishes so nav counts and Home agree with `self.meetings` without disk
    /// I/O. The first snapshot covers every meeting, so nothing is filled before it lands.
    pub(super) fn sync_new_meeting_projects(&mut self) {
        if !self.areas.has_snapshot {
            return;
        }
        let missing: Vec<_> = self
            .meetings
            .iter()
            .filter(|m| !self.areas.meeting_projects.contains_key(&m.id))
            .cloned()
            .collect();
        if missing.is_empty() {
            return;
        }
        let tasks = core::build_tasks(
            &missing,
            &self.tasks.pipeline,
            &self.tasks.projects,
            &self.tasks.overrides,
            &self.tasks.checked,
        );
        let mut cached = super::project::cache(
            &self.tasks.projects,
            &self.tasks.pipeline,
            &self.tasks.overrides,
            &tasks,
            &missing,
        );
        if self.config.features.projects {
            let running: std::collections::BTreeSet<_> = self
                .asks
                .iter()
                .filter(|(_, r)| r.live)
                .map(|(id, _)| id.clone())
                .collect();
            let Ok(activity) = core::areas::activity(
                &self.tasks.projects,
                &missing,
                &self.tasks.pipeline,
                &tasks,
                &running,
                chrono::Utc::now(),
            ) else {
                return;
            };
            for (id, target) in &activity.meetings {
                if let Some(chip) = cached.get_mut(id) {
                    chip.name = target.project_id.as_ref().and_then(|pid| {
                        self.areas
                            .catalog
                            .projects
                            .get(pid)
                            .map(|p| p.name.clone())
                            .or_else(|| chip.name.clone())
                    });
                }
            }
            self.areas.activity.projects.extend(activity.projects);
            self.areas.activity.areas.extend(activity.areas);
            self.areas.activity.meetings.extend(activity.meetings);
        }
        for (id, value) in cached {
            if value.name.as_deref().is_some_and(|name| {
                let norm = core::project_merge::normalized_name(name);
                self.areas
                    .catalog
                    .legacy_aliases
                    .keys()
                    .any(|alias| core::project_merge::normalized_name(alias) == norm)
            }) {
                continue;
            }
            self.areas.meeting_projects.insert(id, value);
        }
        self.rebuild_nav();
    }

    pub fn refresh_areas(&mut self) {
        if self.areas.refresh_pending {
            self.areas.refresh_again = true;
            return;
        }
        self.areas.refresh_generation += 1;
        self.areas.refresh_pending = true;
        self.areas.refresh_failed = false;
        let generation = self.areas.refresh_generation;
        let has_snapshot = self.areas.has_snapshot;
        let mutation_generation = core::mutation_generation();
        let (reload_ticks, reload_manual_ticks) = self.tasks.stale_tick_views();
        let (projects, meetings, pipeline, overrides, checked, cutoff, show_cleared) = (
            self.tasks.projects.clone(),
            self.meetings
                .iter()
                .map(|m| core::Meeting {
                    source_device_id: m.source_device_id.clone(),
                    id: m.id.clone(),
                    title: m.title.clone(),
                    diary_title: m.diary_title.clone(),
                    started: m.started,
                    summary: core::Summary {
                        todo: m.summary.todo.clone(),
                        ..Default::default()
                    },
                    folder: m.folder.clone(),
                    device: m.device.clone(),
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
                    minutes: m.minutes,
                    export_path: None,
                    tags: m.tags.clone(),
                    search: Default::default(),
                })
                .collect::<Vec<_>>(),
            self.tasks.pipeline.clone(),
            self.tasks.overrides.clone(),
            self.tasks.checked.clone(),
            self.tasks.cutoff,
            self.tasks.show_cleared,
        );
        let running: std::collections::BTreeSet<_> = self
            .asks
            .iter()
            .filter(|(_, r)| r.live)
            .map(|(id, _)| id.clone())
            .collect();
        let (store, events, waker) = (
            self.tasks.store.clone(),
            self.events_tx.clone(),
            self.waker.clone(),
        );
        let load_grouping = !self.tasks.grouping_loaded;
        let projects_enabled = self.config.features.projects;
        let migration_open = projects_enabled
            && self
                .areas
                .editor
                .as_ref()
                .is_some_and(|e| matches!(e.action, Action::Migrate { .. }));
        #[cfg(test)]
        let test_error = self.areas.test_refresh_error.take();
        let result = std::thread::Builder::new()
            .name("area-activity".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(|| -> std::io::Result<Completion> {
                    #[cfg(test)]
                    if let Some(code) = test_error { return Err(std::io::Error::from_raw_os_error(code)); }
                    let mut running = running;
                    core::area_ops::proof_boundary(&store.root, "activity-worker")?;
                    if projects_enabled {
                        running.extend(core::areas::running_meetings(&store.root).unwrap_or_default());
                    }
                    let mut catalog = projects.area_catalog()?;
                    catalog.problems.extend(store.catalog_problems());
                    let alias_names = projects
                        .projects
                        .iter()
                        .chain(projects.aliases.keys())
                        .filter(|n| projects.is_area_alias(n))
                        .map(|n| core::project_merge::normalized_name(n))
                        .chain(
                            catalog
                                .legacy_aliases
                                .keys()
                                .map(|n| core::project_merge::normalized_name(n)),
                        )
                        .collect();
                    let own_device = core::DeviceSettings::load()?.id;
                    let projects_unreadable = projects_enabled
                        && projects == core::Projects::default()
                        && core::areas::projects_store_unreadable(&store.root);
                    let mut checked = checked;
                    let tick_store = core::StateStore::new(store.root.clone());
                    for m in &meetings {
                        if reload_ticks.contains(&m.id) {
                            checked.insert(m.id.clone(), tick_store.load(&m.id)?.checked);
                        } else {
                            checked.entry(m.id.clone()).or_insert_with(|| store.load_ticks(&m.id));
                        }
                    }
                    let reloaded_overrides = reload_manual_ticks.then(|| store.load_overrides()).transpose()?;
                    let overrides = reloaded_overrides.as_ref().unwrap_or(&overrides);
                    let mut tasks =
                        core::build_tasks(&meetings, &pipeline, &projects, overrides, &checked);
                    let mut task_notice=None;
                    let teams_read = store.load_teams();
                    let teams_read_succeeded = teams_read.is_ok();
                    let teams = teams_read.unwrap_or_else(|_| {
                        task_notice=Some("Could not read teams.json. Tasks show No team until teams can be read.".into());
                        core::Teams::default()
                    });
                    teams.apply(&mut tasks);
                    let task_grouping=load_grouping.then(|| store.load_grouping().unwrap_or_else(|_| {
                        task_notice=Some("Could not read the saved task grouping. Choose a grouping to save it again.".into());
                        core::TaskGrouping::Due
                    }));
                    let kept = core::without_cleared(tasks.clone(), cutoff);
                    let task_counts = core::count_tasks(&kept);
                    let task_names = core::project_names(&projects, &tasks);
                    let project_labels = catalog
                        .projects
                        .values()
                        .map(|p| {
                            (
                                p.name.clone(),
                                p.converted_to
                                    .as_ref()
                                    .or(p.area_id.as_ref())
                                    .map(|id| {
                                        catalog.label(&core::areas::Target {
                                            area_id: id.clone(),
                                            project_id: p
                                                .converted_to
                                                .is_none()
                                                .then(|| p.id.clone()),
                                        })
                                    })
                                    .unwrap_or_else(|| p.name.clone()),
                            )
                        })
                        .collect();
                    let activity = if projects_enabled { core::areas::activity(
                        &projects,
                        &meetings,
                        &pipeline,
                        &tasks,
                        &running,
                        chrono::Utc::now(),
                    )? } else { Activity::default() };
                    let mut meeting_projects =
                        super::project::cache(&projects, &pipeline, overrides, &tasks, &meetings);
                    for (id, target) in &activity.meetings {
                        if let Some(chip) = meeting_projects.get_mut(id) {
                            chip.name = target
                                .project_id
                                .as_ref()
                                .and_then(|id| catalog.projects.get(id))
                                .map(|p| p.name.clone());
                        }
                    }
                    let receipts = if projects_enabled { projects.area_receipts()? } else { BTreeMap::new() };
                    let merge_undo_available = projects
                        .merges
                        .iter()
                        .filter(|(from, merge)| {
                            projects_enabled && merge.active && store.local_project_merge_backup(from, merge).is_ok()
                        })
                        .map(|(_, merge)| merge.id.clone())
                        .collect();
                    let undo_available = receipts
                        .iter()
                        .filter(|(id, r)| {
                            core::area_ops::receipt_backup(&store.root, id, r, &own_device).is_ok()
                        })
                        .map(|(id, _)| id.clone())
                        .collect();
                    let receipt_devices = receipts
                        .values()
                        .map(|r| {
                            (
                                r.device.clone(),
                                core::area_version::device_name(&store.root, &r.device),
                            )
                        })
                        .collect();
                    Ok(Completion::Refreshed(Box::new(Snapshot {
                        mutation_generation,
                        projects_enabled,
                        projects_unreadable,
                        revision: blake3::hash(&serde_json::to_vec(&projects)?)
                            .to_hex()
                            .to_string(),
                        inventory: if migration_open {
                            Some(store.area_references()?)
                        } else {
                            None
                        },
                        undo_available,
                        merge_undo_available,
                        receipt_devices,
                        meeting_projects,
                        project_labels,
                        alias_names,
                        own_device,
                        catalog,
                        activity,
                        receipts,
                        task_items: if show_cleared { tasks.clone() } else { kept },
                        checked,
                        reloaded_overrides,
                        all_tasks: tasks,
                        task_counts,
                        task_names,
                        teams,
                        teams_read_succeeded,
                        task_grouping,
                        task_notice,
                    })))
                })
                .map_err(|_| "Could not refresh Areas. Reload to try again.".into())
                .and_then(|r| r.map_err(|error| {
                    sidenote::listener::log_area_io_error(true, &error);
                    if has_snapshot {
                        "Could not refresh Areas. Showing the last available data. Try reloading.".into()
                    } else {
                        "Could not load Areas. Try reloading.".into()
                    }
                }));
                let _ = events.send(super::Event::Area {
                    generation,
                    refresh: true,
                    worker: std::thread::current().id(),
                    result,
                });
                if let Some(waker) = waker {
                    waker();
                }
            });
        if result.is_err() {
            self.areas.refresh_pending = false;
            self.areas.refresh_failed = true;
            self.areas.open_task_after_refresh = None;
            self.task_detail_response_time = None;
            super::response_time::failed(std::mem::take(&mut self.tasks_response_time));
            if self.areas.error.is_none() || self.areas.error_is_refresh {
                self.areas.error_is_refresh = true;
                self.areas.error =
                    Some("Could not start the Areas worker. Reload to try again.".into());
            }
        }
    }
    pub fn start_area(&mut self, action: Action) {
        if !self.config.features.projects || self.areas.pending.is_some() {
            return;
        }
        if self.areas.editor.as_ref().is_some_and(Editor::dirty) {
            self.areas.discard_action = Some(Some(action));
            return;
        }
        self.areas.editor = Some(Editor::new(action));
        self.areas.preview = None;
        self.areas.error_is_refresh = false;
        self.areas.error = None;
        if self
            .areas
            .editor
            .as_ref()
            .is_some_and(|e| matches!(e.action, Action::Migrate { .. }))
        {
            self.launch_area(Job::Inventory, "Loading project counts...");
        }
    }
    pub fn assign_area(&mut self, key: String, area: String) {
        self.set_filter(Filter::Areas);
        self.start_area(area_editor::assign(key, area));
    }
    pub fn preview_area(&mut self) {
        if let Some(e) = &self.areas.editor {
            self.launch_area(Job::Preview(e.action()), "Preparing preview...");
        }
    }
    pub fn confirm_area(&mut self) {
        if let Some(preview) = &self.areas.preview
            && self
                .areas
                .editor
                .as_ref()
                .is_none_or(|e| e.action() != preview.action)
        {
            self.areas.preview = None;
            self.areas.error_is_refresh = false;
            self.areas.error =
                Some("The mapping changed. Review it again before confirming.".into());
            return;
        }
        if let Some(preview) = self.areas.preview.clone() {
            self.launch_area(Job::Apply(preview), "Applying change...");
        }
    }
    pub fn cancel_area(&mut self) {
        if self.areas.editor.as_ref().is_some_and(Editor::dirty) {
            self.areas.discard_action = Some(None);
            return;
        }
        self.areas.editor = None;
        self.areas.preview = None;
        self.areas.error_is_refresh = false;
        self.areas.error = None;
    }
    pub fn undo_area(&mut self, id: String) {
        self.launch_area(Job::Undo(id), "Undoing change...");
    }
    fn launch_area(&mut self, job: Job, label: &'static str) {
        if !self.config.features.projects || self.areas.pending.is_some() {
            return;
        }
        self.areas.pending = Some(label);
        if let Some(e) = &mut self.areas.editor {
            e.picker = None;
        }
        self.areas.error_is_refresh = false;
        self.areas.error = None;
        self.areas.notice = None;
        self.areas.generation += 1;
        let generation = self.areas.generation;
        let (store, events, waker) = (
            self.tasks.store.clone(),
            self.events_tx.clone(),
            self.waker.clone(),
        );
        #[cfg(test)]
        let test_error = self.areas.test_operation_error.take();
        if std::thread::Builder::new()
            .name("area-operation".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(|| -> std::io::Result<Completion> {
                    #[cfg(test)]
                    if let Some(code) = test_error {
                        return Err(std::io::Error::from_raw_os_error(code));
                    }
                    core::area_ops::proof_boundary(&store.root, "operation-worker")?;
                    match job {
                        Job::Inventory => store.area_references().map(Completion::Inventory),
                        Job::Preview(action) => store.preview_area(action).map(|preview| {
                            let inventory =
                                core::area_ops::Inventory::new(preview.references.clone());
                            Completion::Preview(Box::new((preview, inventory)))
                        }),
                        Job::Apply(preview) => store.apply_area(&preview).map(Completion::Changed),
                        Job::Undo(id) => store.undo_area(&id).map(Completion::Changed),
                    }
                })
                .map_err(|_| "Could not finish the area change. Reload before trying again.".into())
                .and_then(|r| {
                    r.map_err(|error| {
                        sidenote::listener::log_area_io_error(false, &error);
                        area_error(error)
                    })
                });
                let _ = events.send(super::Event::Area {
                    generation,
                    refresh: false,
                    worker: std::thread::current().id(),
                    result,
                });
                if let Some(waker) = waker {
                    waker();
                }
            })
            .is_err()
        {
            self.areas.pending = None;
            self.areas.error_is_refresh = false;
            self.areas.error =
                Some("Could not start the Areas worker. Reload to try again.".into());
        }
    }
    pub fn area_finished(
        &mut self,
        generation: u64,
        refresh: bool,
        result: Result<Completion, String>,
    ) {
        if refresh {
            if generation != self.areas.refresh_generation {
                return;
            }
            self.areas.refresh_pending = false;
            self.areas.refresh_failed = result.is_err();
        } else {
            if generation != self.areas.generation {
                return;
            }
            self.areas.pending = None;
        }
        match result {
            Ok(Completion::Refreshed(snapshot)) => {
                if snapshot.mutation_generation != core::mutation_generation()
                    || self.areas.refresh_again
                {
                    self.areas.refresh_again = false;
                    self.refresh_areas();
                    return;
                }
                if self.areas.error_is_refresh {
                    self.areas.error = None;
                    self.areas.error_is_refresh = false;
                }
                if self.areas.catalog_revision != snapshot.revision {
                    if let Some(e) = &mut self.areas.editor {
                        e.merge_catalog(&snapshot.catalog);
                        self.areas.preview = None;
                    }
                    self.areas.catalog_revision = snapshot.revision;
                }
                if let Some(inventory) = snapshot.inventory
                    && let Some(e) = &mut self.areas.editor
                {
                    e.set_inventory(inventory);
                }
                self.areas.undo_available = snapshot.undo_available;
                self.areas.merge_undo_available = snapshot.merge_undo_available;
                self.areas.receipt_devices = snapshot.receipt_devices;
                if snapshot.teams_read_succeeded {
                    self.people.reconcile_team_expansion(&snapshot.teams, None);
                }
                self.tasks.teams = snapshot.teams;
                if !self.tasks.grouping_loaded
                    && let Some(grouping) = snapshot.task_grouping
                {
                    // Turning Projects off moves Project grouping to Due; a saved Project must too.
                    self.tasks.grouping = match grouping {
                        core::TaskGrouping::Project if !self.config.features.projects => {
                            core::TaskGrouping::Due
                        }
                        grouping => grouping,
                    };
                    self.tasks.grouping_loaded = true;
                }
                if let Some(notice) = snapshot.task_notice {
                    self.tasks.notice = Some(notice);
                }
                self.tasks.today = chrono::Local::now().date_naive();
                self.tasks.checked = snapshot.checked;
                if let Some(overrides) = snapshot.reloaded_overrides {
                    self.tasks.overrides = overrides;
                }
                let refresh_diary = self
                    .areas
                    .apply_snapshot(self.config.features.enabled(core::Feature::DailyCheck));
                self.tasks.all = snapshot.all_tasks;
                if refresh_diary {
                    #[cfg(test)]
                    {
                        self.areas.diary_refreshes += 1;
                    }
                    self.refresh_diary();
                }
                self.tasks.items = if self.tasks.diary_filter.is_some() || self.tasks.show_cleared {
                    self.tasks.all.clone()
                } else {
                    snapshot.task_items
                };
                self.tasks.items_changed();
                self.tasks.cancel_hidden_rename();
                // This snapshot is newer than every save made here. With nothing left to save it
                // already shows the moves, so the cards stop being drawn over it.
                if self.edit_queue.is_idle() {
                    self.tasks.confirm_task_moves();
                }
                self.tasks.names = snapshot.task_names;
                self.tasks.counts = snapshot.task_counts;
                self.areas.snapshot_projects_enabled = snapshot.projects_enabled;
                self.areas.projects_unreadable = snapshot.projects_unreadable;
                self.areas.meeting_projects = snapshot.meeting_projects;
                self.areas.project_labels = snapshot.project_labels;
                self.areas.alias_names = snapshot.alias_names;
                self.areas.own_device = snapshot.own_device;
                self.areas.catalog = snapshot.catalog;
                if let Some(name) = self.areas.redirect_after_refresh.take()
                    && let Some(id) = self
                        .areas
                        .catalog
                        .project(&self.tasks.projects, &name)
                        .and_then(|p| p.converted_to.clone())
                {
                    self.filter = Filter::Area(id);
                }
                self.areas.activity = snapshot.activity;
                self.areas.receipts = snapshot.receipts;
                self.rebuild_nav();
                self.refresh_list();
                self.finder_refresh();
                if let Some((id, index, expected)) = self.areas.open_task_after_refresh.take() {
                    let timing = self.task_detail_response_time.take().unwrap_or_default();
                    if self.view == super::tasks::View::Tasks {
                        self.open_task_timed(&id, index, expected, timing);
                    } else {
                        super::response_time::superseded(timing.defer());
                    }
                }
                if self.view == super::tasks::View::Tasks {
                    super::response_time::ready(std::mem::take(&mut self.tasks_response_time));
                } else {
                    super::response_time::superseded(std::mem::take(&mut self.tasks_response_time));
                }
            }
            Ok(Completion::Preview(data)) => {
                let (preview, inventory) = *data;
                if self
                    .areas
                    .editor
                    .as_ref()
                    .is_none_or(|e| e.action() != preview.action)
                {
                    self.areas.error_is_refresh = false;
                    self.areas.error =
                        Some("The mapping changed while reviewing. Review it again.".into());
                    return;
                }
                if let Some(e) = &mut self.areas.editor {
                    if !matches!(e.action, Action::Migrate { .. }) {
                        e.references = preview.references.clone();
                    }
                    if !matches!(e.action, Action::Migrate { .. }) {
                        e.set_inventory(inventory);
                    }
                }
                self.areas.preview = Some(preview);
            }
            Ok(Completion::Inventory(inventory)) => {
                if let Some(e) = &mut self.areas.editor {
                    e.set_inventory(inventory);
                }
            }
            Ok(Completion::Changed(projects)) => {
                self.tasks.projects = projects;
                self.areas.preview = None;
                self.areas.editor = None;
                if let Filter::Project(name) = &self.filter {
                    self.areas.redirect_after_refresh = Some(name.clone());
                }
                if let Some(receipt) = self.tasks.projects.area_receipts().ok().and_then(|r| {
                    r.into_values().rfind(|r| {
                        !r.active
                            && !r.skipped.is_empty()
                            && self.areas.receipts.get(&r.id).is_some_and(|old| old.active)
                    })
                }) {
                    self.areas.notice = Some(format!(
                        "{} items changed since; left as they are: {}",
                        receipt.skipped.len(),
                        receipt.skipped.join(", ")
                    ));
                }
                self.rebuild_tasks();
                self.memory.notice =
                    Some("Reload memory to see current area and project assignments.".into());
            }
            Err(error) => {
                if refresh {
                    self.areas.open_task_after_refresh = None;
                    self.task_detail_response_time = None;
                    super::response_time::failed(std::mem::take(&mut self.tasks_response_time));
                }
                self.areas.preview = None;
                if !refresh || self.areas.error.is_none() || self.areas.error_is_refresh {
                    self.areas.error_is_refresh = refresh;
                    self.areas.error = Some(error);
                }
            }
        }
        if refresh && self.areas.refresh_again {
            self.areas.refresh_again = false;
            self.refresh_areas();
        }
    }
}
fn area_error(error: std::io::Error) -> String {
    core::validation_message(&error)
        .unwrap_or("Could not finish the area change. Your data was kept. Reload and try again.")
        .into()
}
fn undo_cards(s: &State, p: Palette) -> El {
    let mut content = col().w_full().gap(8.0);
    for receipt in s.areas.receipts.values().filter(|r| r.active).rev() {
        let id = receipt.id.clone();
        let date = id
            .split('-')
            .next()
            .and_then(|t| chrono::NaiveDateTime::parse_from_str(t, "%Y%m%dT%H%M%S").ok())
            .map(|t| t.format("%-d %b %H:%M").to_string())
            .unwrap_or_else(|| "Unknown time".into());
        let projects = match &receipt.action {
            Action::Migrate { rows } => rows.len(),
            _ => receipt
                .after
                .keys()
                .filter(|k| k.starts_with("area-project:"))
                .count(),
        };
        let title = if matches!(receipt.action, Action::Migrate { .. }) {
            "Project migration"
        } else {
            area_editor::title(&receipt.action)
        };
        let mut card = col()
            .w_full()
            .gap(6.0)
            .py(10.0)
            .child(roles::NAME.wrap(format!("{title}, {date}, {projects} projects"), p.ink));
        if receipt.device != s.areas.own_device {
            card = card.child(roles::META.wrap(
                format!(
                        "Done on {}",
                        s.areas
                            .receipt_devices
                            .get(&receipt.device)
                            .unwrap_or(&receipt.device)
                    ),
                p.faint,
            ));
        } else if s.areas.undo_available.contains(&id) {
            card = card.child(
                button("Undo change", &format!("area-undo-{id}"), p)
                    .self_start()
                    .button_disabled(s.areas.pending.is_some())
                    .on_press(move |s: &mut State| s.undo_area(id.clone())),
            );
        } else {
            card = card.child(roles::META.wrap("Undo backup is unavailable or expired.", p.faint));
        }
        content = content.child(card);
    }
    content
}
pub fn button(title: impl Into<String>, key: &str, p: Palette) -> El {
    let title = title.into();
    super::widgets::button(
        title.clone(),
        key,
        super::widgets::button_role(&title, false),
        p,
    )
}
pub fn notices(s: &State, p: Palette) -> El {
    let mut content = col().w_full().gap(8.0);
    for problem in &s.areas.catalog.problems {
        content = content.child(roles::SMALL.wrap(problem, p.warn).role("status"));
    }
    for (id, choices) in &s.areas.catalog.name_conflicts {
        for name in choices {
            let (id, name) = (id.clone(), name.clone());
            content = content.child(
                button(format!("Keep {name}"), &format!("resolve-{id}-{name}"), p).on_press(
                    move |s: &mut State| {
                        s.start_area(Action::ResolveName {
                            project_id: id.clone(),
                            name: name.clone(),
                        })
                    },
                ),
            );
        }
    }
    if s.areas.discard_action.is_some() {
        content = content
            .child(roles::SMALL.wrap("Discard your mapping choices?", p.warn))
            .child(
                row()
                    .gap(8.0)
                    .child(
                        button("Keep editing", "area-keep-editing", p)
                            .on_press(|s: &mut State| s.areas.discard_action = None),
                    )
                    .child(button("Discard choices", "area-discard", p).on_press(
                        |s: &mut State| {
                            let next = s.areas.discard_action.take();
                            s.areas.editor = None;
                            s.areas.preview = None;
                            s.areas.error = None;
                            if let Some(Some(action)) = next {
                                s.start_area(action);
                            }
                        },
                    )),
            );
    }
    if let Some(pending) = s.areas.pending {
        content = content.child(roles::SMALL.wrap(pending, p.soft).role("status"));
    }
    content
}
pub fn project_tools(s: &State, k: &Kit, p: Palette, layer: &mut Vec<El>) -> Option<El> {
    if !s.config.features.projects {
        return None;
    }
    let Filter::Project(name) = &s.filter else {
        return None;
    };
    let project = s.areas.catalog.project(&s.tasks.projects, name)?;
    let (move_id, convert_id) = (project.id.clone(), project.id.clone());
    let mut content = col().w_full().gap(10.0).mb(12.0);
    if let Some(area) = project
        .area_id
        .as_ref()
        .and_then(|id| s.areas.catalog.areas.get(id))
    {
        let id = area.id.clone();
        content = content.child(
            pressable(roles::CONTROL.wrap(format!("{} › {}", area.name, project.name), p.ink))
                .on_press(move |s: &mut State| s.set_filter(Filter::Area(id.clone()))),
        );
    } else {
        content = content.child(roles::META.wrap("No area assigned", p.faint));
    }
    content = content.child(
        row()
            .w_full()
            .wrap()
            .gap(8.0)
            .child(
                button("Move into area", "area-move", p)
                    .button_disabled(s.areas.pending.is_some())
                    .on_press(move |s: &mut State| {
                        s.start_area(Action::Move {
                            project_id: move_id.clone(),
                            area_id: String::new(),
                        })
                    }),
            )
            .child(
                button("Turn into area", "area-convert", p)
                    .button_disabled(s.areas.pending.is_some())
                    .on_press(move |s: &mut State| {
                        s.start_area(Action::Convert {
                            project_id: convert_id.clone(),
                            area_name: String::new(),
                            children: Default::default(),
                        })
                    }),
            ),
    );
    Some(
        content
            .children(area_editor::panel(s, k, p, layer))
            .child(notices(s, p))
            .children(super::meeting::to_close::for_project(
                s,
                &project.name,
                "area-move",
                p,
            )),
    )
}
fn project_rows(s: &State, area: Option<&str>, p: Palette) -> El {
    let mut projects: Vec<_> = s
        .areas
        .catalog
        .projects
        .values()
        .filter(|project| {
            project.converted_to.is_none()
                && project.area_id.as_deref() == area
                && (s.areas.show_all || s.areas.activity.projects.contains(&project.id))
        })
        .collect();
    projects.sort_by_key(|project| {
        (
            !s.areas.activity.projects.contains(&project.id),
            project.name.to_lowercase(),
        )
    });
    if projects.is_empty() {
        return roles::SMALL.wrap("No projects to show.", p.faint);
    }
    let ids: std::sync::Arc<Vec<String>> =
        std::sync::Arc::new(projects.iter().map(|p| p.id.clone()).collect());
    let keys = ids.clone();
    col()
        .w_full()
        .h((projects.len() as f32 * row_height(58.0)).min(300.0))
        .min_h(0.0)
        .scroll(rune::ScrollSpec {
            stick_bottom: false,
        })
        .child(
            col()
                .w_full()
                .growth(rune::GrowthSpec::default())
                .virtual_rows(
                    ids.len(),
                    row_height(58.0),
                    move |_: &State, i| {
                        keys.get(i)
                            .cloned()
                            .unwrap_or_else(|| "missing-project".into())
                            .into()
                    },
                    move |s: &State, i| {
                        let Some(project) =
                            ids.get(i).and_then(|id| s.areas.catalog.projects.get(id))
                        else {
                            return col();
                        };
                        let active = s.areas.activity.projects.contains(&project.id);
                        let name = project.name.clone();
                        pressable(
                            row()
                                .w_full()
                                .gap(12.0)
                                .items_center()
                                .py(row_height(24.0) / 2.0)
                                .child(roles::NAME.line(&project.name, p.ink).grow(1.0))
                                .child(
                                    roles::META
                                        .wrap(if active { "Active" } else { "Inactive" }, p.faint),
                                ),
                        )
                        .key(format!("area-project-{}", project.id))
                        .hover(p.chip)
                        .radius(corner(6.0))
                        .px(8.0)
                        .on_press(move |s: &mut State| s.set_filter(Filter::Project(name.clone())))
                    },
                ),
        )
}
fn area_tasks(s: &State, area: &str, p: Palette) -> El {
    let indices: std::sync::Arc<Vec<usize>> = std::sync::Arc::new(
        s.tasks
            .all
            .iter()
            .enumerate()
            .filter(|(_, t)| {
                t.area_id.as_deref() == Some(area)
                    && t.project == core::UNSORTED
                    && (!t.done || s.areas.show_all)
            })
            .map(|(i, _)| i)
            .collect(),
    );
    if indices.is_empty() {
        return roles::SMALL.wrap("No open area-only tasks.", p.faint);
    }
    let keys = indices.clone();
    col()
        .w_full()
        .h((indices.len() as f32 * row_height(76.0)).min(320.0))
        .min_h(0.0)
        .scroll(rune::ScrollSpec {
            stick_bottom: false,
        })
        .child(
            col()
                .w_full()
                .growth(rune::GrowthSpec::default())
                .virtual_rows(
                    indices.len(),
                    row_height(76.0),
                    move |s: &State, i| {
                        keys.get(i)
                            .and_then(|j| s.tasks.all.get(*j))
                            .map(|t| core::areas::task_key(t).into())
                            .unwrap_or_else(|| "missing-task".into())
                    },
                    move |s: &State, i| {
                        let Some(task) = indices.get(i).and_then(|j| s.tasks.all.get(*j)) else {
                            return col();
                        };
                        let (id, index) = (task.meeting_id.clone(), task.index);
                        pressable(
                            col()
                                .w_full()
                                .py(row_height(18.0) / 2.0)
                                .gap(2.0)
                                .child(roles::SMALL.wrap(
                                    flat(&task.task),
                                    if task.done { p.faint } else { p.ink },
                                ))
                                .child(
                                    roles::META.wrap(
                                        if task.done { "Done" } else { "Open task" },
                                        p.faint,
                                    ),
                                ),
                        )
                        .hover(p.chip)
                        .on_press(move |s: &mut State| {
                            s.set_view(super::tasks::View::Tasks);
                            s.open_task(&id, index);
                        })
                    },
                ),
        )
}
fn area_meetings(s: &State, area: &str, p: Palette) -> El {
    let ids: std::sync::Arc<Vec<usize>> = std::sync::Arc::new(
        s.meetings
            .iter()
            .enumerate()
            .filter(|(_, m)| {
                s.areas
                    .activity
                    .meetings
                    .get(&m.id)
                    .is_some_and(|t| t.area_id == area && t.project_id.is_none())
            })
            .map(|(i, _)| i)
            .collect(),
    );
    if ids.is_empty() {
        return roles::SMALL.wrap("No area-only meetings.", p.faint);
    }
    let keys = ids.clone();
    col()
        .w_full()
        .h((ids.len() as f32 * row_height(56.0)).min(280.0))
        .min_h(0.0)
        .scroll(rune::ScrollSpec {
            stick_bottom: false,
        })
        .child(
            col()
                .w_full()
                .growth(rune::GrowthSpec::default())
                .virtual_rows(
                    ids.len(),
                    row_height(56.0),
                    move |s: &State, i| {
                        keys.get(i)
                            .and_then(|j| s.meetings.get(*j))
                            .map(|m| m.id.as_str())
                            .unwrap_or("missing-meeting")
                            .into()
                    },
                    move |s: &State, i| {
                        let Some(m) = ids.get(i).and_then(|j| s.meetings.get(*j)) else {
                            return col();
                        };
                        let id = m.id.clone();
                        pressable(roles::SMALL.wrap(flat(&m.title), p.ink))
                            .py(row_height(20.0) / 2.0)
                            .hover(p.chip)
                            .on_press(move |s: &mut State, tx: &mut rune::Tx| s.select(&id, tx))
                    },
                ),
        )
}
pub fn pane(s: &State, k: &Kit, p: Palette, narrow: bool, layer: &mut Vec<El>) -> El {
    if s.areas
        .editor
        .as_ref()
        .is_some_and(|e| matches!(e.action, Action::Migrate { .. }))
    {
        return super::area_migration::pane(s, k, p, narrow);
    }
    let area = match &s.filter {
        Filter::Area(id) => s.areas.catalog.areas.get(id),
        _ => None,
    };
    let title = area.map(|a| a.name.as_str()).unwrap_or("Areas");
    let mut doc = col()
        .w_full()
        .max_w(860.0)
        .px(if narrow { 20.0 } else { 40.0 })
        .pt(20.0)
        .pb(super::ask::FADE_CLEAR)
        .gap(12.0)
        .child(super::list::text_title(
            title,
            if narrow { 28.0 } else { 34.0 },
            p,
        ))
        .child(roles::SMALL.wrap(
            if area.is_some() {
                "An ongoing domain, with projects that can finish."
            } else {
                "Keep ongoing domains here. Give each project one home."
            },
            p.soft,
        ));
    if s.areas.editor.is_none() {
        doc = doc.child(undo_cards(s, p));
    }
    if let Some(area) = area {
        let (id, name) = (area.id.clone(), area.name.clone());
        if area.status == core::areas::Status::Retired {
            let name = area.name.clone();
            doc = doc.child(
                button("Restore area", "area-restore", p)
                    .self_start()
                    .button_disabled(s.areas.pending.is_some())
                    .on_press(move |s: &mut State| {
                        s.start_area(Action::Create { name: name.clone() })
                    }),
            );
        }
        doc = doc.child(
            row()
                .wrap()
                .gap(8.0)
                .child(
                    button("All areas", "area-home", p)
                        .on_press(|s: &mut State| s.set_filter(Filter::Areas)),
                )
                .child(
                    button("Rename area", "area-rename", p)
                        .button_disabled(s.areas.pending.is_some())
                        .on_press(move |s: &mut State| {
                            s.start_area(Action::Rename {
                                area_id: id.clone(),
                                name: name.clone(),
                            })
                        }),
                ),
        );
        doc = doc
            .child(roles::section("Projects", None, p))
            .child(project_rows(s, Some(&area.id), p));
        doc = doc.child(roles::section("Area-only work", None, p));
        doc = doc.child(area_tasks(s, &area.id, p));
        doc = doc.child(roles::section("Area-only meetings", None, p));
        doc = doc.child(area_meetings(s, &area.id, p));
    } else {
        doc = doc.child(
            row()
                .wrap()
                .gap(8.0)
                .child(
                    button("Create area", "area-create", p)
                        .button_disabled(s.areas.pending.is_some())
                        .on_press(|s: &mut State| {
                            s.start_area(Action::Create {
                                name: String::new(),
                            })
                        }),
                )
                .child(
                    button("Review migration", "area-migrate", p)
                        .button_disabled(s.areas.pending.is_some())
                        .on_press(|s: &mut State| {
                            s.start_area(area_editor::migration(&s.areas.catalog))
                        }),
                ),
        );
        if s.areas.editor.is_none() {
            for area in s
                .areas
                .catalog
                .areas
                .values()
                .filter(|a| s.areas.show_all || s.areas.activity.areas.contains(&a.id))
            {
                let id = area.id.clone();
                let count = s
                    .areas
                    .catalog
                    .projects
                    .values()
                    .filter(|p| p.area_id.as_ref() == Some(&area.id) && p.converted_to.is_none())
                    .count();
                doc = doc.child(
                    pressable(
                        col()
                            .w_full()
                            .py(row_height(24.0) / 2.0)
                            .gap(3.0)
                            .child(roles::TITLE.wrap(&area.name, p.ink))
                            .child(roles::META.wrap(
                                format!(
                                    "{count} projects · {}",
                                    if area.status == core::areas::Status::Retired {
                                        "Retired"
                                    } else if s.areas.activity.areas.contains(&area.id) {
                                        "Active"
                                    } else {
                                        "Inactive"
                                    }
                                ),
                                p.faint,
                            )),
                    )
                    .hover(p.chip)
                    .on_press(move |s: &mut State| s.set_filter(Filter::Area(id.clone()))),
                );
            }
            doc = doc
                .child(roles::section("Projects without an area", None, p))
                .child(project_rows(s, None, p));
        }
    }
    doc = doc.child(
        button(
            if s.areas.show_all {
                "Show active"
            } else {
                "Show all, including inactive"
            },
            "area-show-all",
            p,
        )
        .self_start()
        .on_press(|s: &mut State| s.areas.show_all = !s.areas.show_all),
    );
    doc = doc
        .children(area_editor::panel(s, k, p, layer))
        .child(notices(s, p));
    col()
        .grow(1.0)
        .w_full()
        .min_w(0.0)
        .min_h(0.0)
        .fill(p.bg)
        .child(super::widgets::scroll(
            col().w_full().items_center().child(doc),
            "area-scroll",
        ))
        .child(super::ask::overlay(s, k, p, layer))
}

#[cfg(test)]
mod refresh_error_tests {
    use super::*;
    fn wait(s: &mut State) {
        while s.areas.refresh_pending || s.areas.pending.is_some() {
            let event = s
                .events_rx
                .recv_timeout(std::time::Duration::from_secs(30))
                .unwrap();
            s.apply_event(event);
        }
    }
    #[test]
    fn saved_project_grouping_loads_as_due_date_while_projects_are_off() {
        super::super::hex::SKIP_INSTALL_DETECT.set(true);
        let mut s = State::new();
        super::super::hex::SKIP_INSTALL_DETECT.set(false);
        wait(&mut s);
        let root = tempfile::tempdir().unwrap();
        s.tasks.store = core::TaskStore::new(root.path().to_path_buf());
        s.tasks
            .store
            .save_grouping(core::TaskGrouping::Project)
            .unwrap();
        s.config.features.projects = false;
        s.tasks.grouping_loaded = false;
        s.refresh_areas();
        wait(&mut s);
        assert!(s.tasks.grouping_loaded);
        assert_eq!(s.tasks.grouping, core::TaskGrouping::Due);
        // The saved choice is kept for when Projects comes back on.
        assert_eq!(
            s.tasks.store.load_grouping().unwrap(),
            core::TaskGrouping::Project
        );
    }

    #[test]
    fn diary_snapshot_refresh_is_gated_and_fires_once() {
        let mut areas = AreaUi::default();
        assert!(!areas.apply_snapshot(false));
        assert!(!areas.apply_snapshot(true));
        let mut areas = AreaUi::default();
        assert!(areas.apply_snapshot(true));
        assert!(!areas.apply_snapshot(true));
    }

    #[test]
    fn first_task_snapshot_refreshes_diary_once_when_daily_check_and_memory_are_on() {
        let _scoped = crate::test_paths::scoped();
        let root = core::state_dir();
        let mut config = core::Config::load_in(&root).unwrap();
        config.features.daily_check = true;
        config.features.memory = true;
        config.save(&root).unwrap();
        super::super::hex::SKIP_INSTALL_DETECT.set(true);
        let mut s = State::new();
        super::super::hex::SKIP_INSTALL_DETECT.set(false);
        wait(&mut s);
        assert_eq!(s.areas.diary_refreshes, 1);
        s.refresh_areas();
        wait(&mut s);
        assert_eq!(s.areas.diary_refreshes, 1);
    }

    #[test]
    fn refresh_failure_and_recovery_preserve_operation_errors() {
        super::super::hex::SKIP_INSTALL_DETECT.set(true);
        let mut s = State::new();
        super::super::hex::SKIP_INSTALL_DETECT.set(false);
        wait(&mut s);
        s.config.features.projects = true;
        let log_before = std::fs::read_to_string(core::log_path())
            .unwrap_or_default()
            .len();
        s.areas.has_snapshot = false;
        s.areas.test_refresh_error = Some(32);
        s.refresh_areas();
        wait(&mut s);
        assert_eq!(
            s.areas.error.as_deref(),
            Some("Could not load Areas. Try reloading.")
        );
        let log = std::fs::read_to_string(core::log_path()).unwrap();
        let line = log[log_before..]
            .lines()
            .find(|line| line.contains("areas refresh io_error"))
            .unwrap();
        let error = std::io::Error::from_raw_os_error(32);
        assert!(line.contains(&format!("kind={:?}", error.kind())));
        assert!(line.contains("raw_os_error=Some(32)"));
        assert!(!line.contains(&core::state_dir().to_string_lossy().to_string()));
        assert!(!line.contains('/') && !line.contains('\\'));
        s.refresh_areas();
        wait(&mut s);
        assert!(s.areas.error.is_none());
        s.areas.test_refresh_error = Some(32);
        s.refresh_areas();
        wait(&mut s);
        assert_eq!(
            s.areas.error.as_deref(),
            Some("Could not refresh Areas. Showing the last available data. Try reloading.")
        );
        s.refresh_areas();
        wait(&mut s);
        assert!(s.areas.error.is_none());
        s.areas.test_operation_error = Some(32);
        s.launch_area(Job::Inventory, "test");
        wait(&mut s);
        assert_eq!(
            s.areas.error.as_deref(),
            Some("Could not finish the area change. Your data was kept. Reload and try again.")
        );
        s.areas.test_refresh_error = Some(32);
        s.refresh_areas();
        wait(&mut s);
        s.refresh_areas();
        wait(&mut s);
        assert_eq!(
            s.areas.error.as_deref(),
            Some("Could not finish the area change. Your data was kept. Reload and try again.")
        );
    }
}

#[cfg(test)]
mod to_close_tests {
    use super::*;
    use crate::ui::{memory, theme, view};
    use rune::{Env, Runtime, TextEdit, text::TextSystem};
    use sidenote::core::memory::{
        MemoryFile, MemoryProposal, MemoryRecord, MemorySource, MemoryStore, MigrationInfo,
        PendingProposal, ProposalOp, ProposalStatus, RecordStatus, RecordType,
    };
    use std::path::Path;

    fn project_proposal(
        id: &str,
        text: &str,
        project: Option<&str>,
        op: ProposalOp,
    ) -> PendingProposal {
        PendingProposal {
            proposal: MemoryProposal {
                id: id.into(),
                op,
                target_id: None,
                text: text.into(),
                record_type: RecordType::Decision,
                project: project.map(str::to_owned),
                people: Vec::new(),
                sources: vec![MemorySource::Meeting {
                    reference: "[[1760000000000-1@00:01]]".into(),
                }],
                rationale: "Discussed in a project meeting.".into(),
                target_updated_at: None,
            },
            status: ProposalStatus::Pending,
            created_at: "2026-12-01T10:00:00Z".into(),
            decided_at: None,
            comment: None,
            revision: None,
        }
    }

    fn saved_record(id: &str, text: &str) -> MemoryRecord {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "type": "decision",
            "text": text,
            "project": null,
            "sources": [],
            "first_seen": null,
            "last_confirmed": null,
            "status": "active",
            "basis": "owner_confirmed",
            "supersedes": null,
            "updated_at": "2026-12-01T00:00:00Z",
            "source_fingerprint": "test"
        }))
        .unwrap()
    }

    fn write_memory_file(
        root: &Path,
        proposals: Vec<PendingProposal>,
        records: Vec<MemoryRecord>,
    ) -> MemoryStore {
        let file = MemoryFile {
            records,
            proposals,
            events: Vec::new(),
            migration: Some(MigrationInfo {
                version: 1,
                source_path: "local/memory/company.legacy.md".into(),
                fingerprint: "test".into(),
                accepted_at: "2026-12-01T00:00:00Z".into(),
            }),
            ..MemoryFile::default()
        };
        let path = root.join("memory/records.json");
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, serde_json::to_vec(&file).unwrap()).unwrap();
        MemoryStore::new(root.to_owned())
    }

    fn open_project_rt(
        root: &Path,
        project_name: &str,
        size: (f32, f32),
        proposals: Vec<PendingProposal>,
        records: Vec<MemoryRecord>,
    ) -> Runtime<State> {
        write_memory_file(root, proposals.clone(), records.clone());
        let mut state = State::new_in(Some(core::StateStore::new(root.to_owned())), false);
        crate::ui::area_scene::wait(&mut state);
        state.go_home();
        state.config.features.projects = true;
        state.config.features.memory = true;
        state.memory.migrated = true;
        state.memory.proposals = proposals;
        state.memory.records = records;
        state.tasks.projects.projects.push(project_name.to_owned());
        state.areas.catalog.projects.insert(
            "proj-atlas".into(),
            core::areas::Project {
                schema_version: 1,
                id: "proj-atlas".into(),
                name: project_name.to_owned(),
                area_id: None,
                status: core::areas::Status::Active,
                converted_to: None,
                extra: BTreeMap::new(),
            },
        );
        state.set_filter(Filter::Project(project_name.to_owned()));
        let mut rt = Runtime::with_text(
            state,
            view,
            size,
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.on_key = Some(crate::ui::on_key);
        rt.frame(0.0);
        memory::wait_for_workers(&mut rt);
        rt.settle_all();
        rt.frame(0.0);
        rt
    }

    fn count_key(rt: &Runtime<State>, key: &str) -> usize {
        rt.elements()
            .into_iter()
            .filter(|el| !el.exiting && el.key.as_deref() == Some(key))
            .count()
    }

    fn press_key(rt: &mut Runtime<State>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("Missing {key}"));
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
    }

    fn settle_workers(rt: &mut Runtime<State>) {
        memory::wait_for_workers(rt);
        rt.settle_all();
        rt.frame(0.0);
    }

    #[test]
    fn project_page_to_close_filters_by_project_and_memory_flag() {
        let root = tempfile::tempdir().unwrap();
        let mut accepted = project_proposal(
            "accepted",
            "Already saved",
            Some("Invented Atlas"),
            ProposalOp::Add,
        );
        accepted.status = ProposalStatus::Accepted;
        let proposals = vec![
            project_proposal(
                "mine",
                "Ship Atlas v1",
                Some("Invented Atlas"),
                ProposalOp::Add,
            ),
            project_proposal(
                "other",
                "Other project item",
                Some("Other Project"),
                ProposalOp::Add,
            ),
            project_proposal(
                "case",
                "Unsure case match",
                Some("invented atlas"),
                ProposalOp::Add,
            ),
            accepted,
        ];
        let mut rt = open_project_rt(
            root.path(),
            "Invented Atlas",
            (1280.0, 820.0),
            proposals,
            Vec::new(),
        );
        assert_eq!(count_key(&rt, "project-to-close"), 1);
        assert_eq!(count_key(&rt, "project-to-close-row-mine"), 1);
        assert_eq!(count_key(&rt, "project-to-close-row-other"), 0);
        assert_eq!(count_key(&rt, "project-to-close-row-case"), 0);
        assert_eq!(count_key(&rt, "project-to-close-row-accepted"), 0);

        rt.update(|s, _| s.config.features.memory = false);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(count_key(&rt, "project-to-close"), 0);
    }

    #[test]
    fn project_page_to_close_caps_at_three_and_more_filters_memory_and_clears_others() {
        let root = tempfile::tempdir().unwrap();
        let proposals = vec![
            project_proposal("p1", "First item", Some("Invented Atlas"), ProposalOp::Add),
            project_proposal("p2", "Second item", Some("Invented Atlas"), ProposalOp::Add),
            project_proposal("p3", "Third item", Some("Invented Atlas"), ProposalOp::Add),
            project_proposal("p4", "Fourth item", Some("Invented Atlas"), ProposalOp::Add),
        ];
        let mut rt = open_project_rt(
            root.path(),
            "Invented Atlas",
            (1280.0, 820.0),
            proposals,
            Vec::new(),
        );
        assert_eq!(count_key(&rt, "project-to-close"), 1);
        assert_eq!(count_key(&rt, "project-to-close-row-p1"), 1);
        assert_eq!(count_key(&rt, "project-to-close-row-p3"), 1);
        assert_eq!(count_key(&rt, "project-to-close-row-p4"), 0);
        assert_eq!(count_key(&rt, "project-to-close-more"), 1);

        rt.update(|s, _| {
            s.memory.person = Some("Leftover Person".into());
            s.memory.meeting = Some("1760000000000-9".into());
            s.memory.kind = Some(RecordType::Decision);
            s.memory.search = TextEdit::new("stale");
        });
        press_key(&mut rt, "project-to-close-more");
        assert!(rt.state.on_memory());
        assert_eq!(rt.state.memory.tab, memory::Tab::Review);
        assert_eq!(rt.state.memory.project.as_deref(), Some("Invented Atlas"));
        assert!(rt.state.memory.person.is_none());
        assert!(rt.state.memory.meeting.is_none());
        assert!(rt.state.memory.kind.is_none());
        assert!(rt.state.memory.search.text.is_empty());
    }

    #[test]
    fn project_page_to_close_accept_dismiss_and_focus() {
        let root = tempfile::tempdir().unwrap();
        let p1 = project_proposal(
            "p1",
            "Lock Q1 scope",
            Some("Invented Atlas"),
            ProposalOp::Add,
        );
        let p2 = project_proposal(
            "p2",
            "Drop beta flag",
            Some("Invented Atlas"),
            ProposalOp::Add,
        );
        let store = MemoryStore::new(root.path().to_owned());

        let mut rt = open_project_rt(
            root.path(),
            "Invented Atlas",
            (1280.0, 820.0),
            vec![p1, p2],
            Vec::new(),
        );
        press_key(&mut rt, "project-to-close-accept-p1");
        assert!(rt.state.memory.errors.is_empty());
        rt.update(|_, tx| assert_eq!(tx.focused(), Some("project-to-close-accept-p2")));
        settle_workers(&mut rt);
        assert_eq!(rt.state.memory.last_decision.len(), 1);
        let after_accept = store.load().unwrap();
        assert!(after_accept.records.iter().any(|r| {
            r.status == RecordStatus::Active && r.text.as_deref() == Some("Lock Q1 scope")
        }));
        assert_eq!(count_key(&rt, "project-to-close-row-p1"), 0);

        rt.update(|s, _| s.memory_undo_last());
        settle_workers(&mut rt);
        assert_eq!(count_key(&rt, "project-to-close-row-p1"), 1);
        assert_eq!(
            store
                .load()
                .unwrap()
                .proposals
                .iter()
                .find(|p| p.proposal.id == "p1")
                .map(|p| p.status),
            Some(ProposalStatus::Pending)
        );

        press_key(&mut rt, "project-to-close-dismiss-p2");
        rt.update(|_, tx| assert_eq!(tx.focused(), Some("project-to-close-dismiss-p1")));
        settle_workers(&mut rt);
        let after_dismiss = store.load().unwrap();
        assert_eq!(
            after_dismiss
                .proposals
                .iter()
                .find(|p| p.proposal.id == "p2")
                .map(|p| p.status),
            Some(ProposalStatus::Rejected)
        );
        press_key(&mut rt, "project-to-close-dismiss-p1");
        rt.update(|_, tx| assert_eq!(tx.focused(), Some("area-move")));
        settle_workers(&mut rt);
        assert_eq!(count_key(&rt, "project-to-close"), 0);
    }

    #[test]
    fn project_page_to_close_failed_save_keeps_row_and_shows_error() {
        let root = tempfile::tempdir().unwrap();
        let mut stale = project_proposal(
            "s1",
            "Confirm deleted fact",
            Some("Invented Atlas"),
            ProposalOp::Confirm,
        );
        stale.proposal.target_id = Some("missing-record".into());

        let mut rt = open_project_rt(
            root.path(),
            "Invented Atlas",
            (1280.0, 820.0),
            vec![stale],
            Vec::new(),
        );
        rt.update(|s, _| {
            s.memory.records = vec![saved_record("missing-record", "Confirm deleted fact")];
        });
        press_key(&mut rt, "project-to-close-accept-s1");
        assert!(rt.state.memory.errors.contains_key("s1"));
        assert_eq!(count_key(&rt, "project-to-close-row-s1"), 1);
        assert_eq!(count_key(&rt, "project-to-close-error-s1"), 1);
    }

    #[test]
    fn project_page_to_close_unseen_wording_opens_memory_without_writing() {
        let root = tempfile::tempdir().unwrap();
        let mut other = project_proposal(
            "other",
            "Atlas ships in April",
            Some("Invented Atlas"),
            ProposalOp::Confirm,
        );
        other.proposal.target_id = Some("saved-record".into());
        let record = saved_record("saved-record", "Atlas ships in March");
        let store = MemoryStore::new(root.path().to_owned());

        let mut rt = open_project_rt(
            root.path(),
            "Invented Atlas",
            (1280.0, 820.0),
            vec![other],
            vec![record],
        );
        press_key(&mut rt, "project-to-close-accept-other");
        assert!(rt.state.on_memory());
        assert_eq!(rt.state.memory.cursor.as_deref(), Some("other"));
        settle_workers(&mut rt);
        assert_eq!(
            store.load().unwrap().proposals[0].status,
            ProposalStatus::Pending
        );
    }

    #[test]
    fn project_page_shows_failed_memory_export_until_one_works() {
        let root = tempfile::tempdir().unwrap();
        let p1 = project_proposal(
            "p1",
            "Atlas starts in May",
            Some("Invented Atlas"),
            ProposalOp::Add,
        );
        let p2 = project_proposal(
            "p2",
            "Atlas demo is on Friday",
            Some("Invented Atlas"),
            ProposalOp::Add,
        );
        let store = MemoryStore::new(root.path().to_owned());
        let mut rt = open_project_rt(
            root.path(),
            "Invented Atlas",
            (1280.0, 820.0),
            vec![p1, p2],
            Vec::new(),
        );
        let export = root.path().join("local/memory/company.md");
        let _ = std::fs::remove_file(&export);
        std::fs::create_dir_all(&export).unwrap();
        press_key(&mut rt, "project-to-close-accept-p1");
        assert!(
            rt.state
                .notice
                .as_deref()
                .is_some_and(|note| note.contains("export failed")),
            "{:?}",
            rt.state.notice
        );
        assert_eq!(count_key(&rt, "notice-dismiss"), 1);

        settle_workers(&mut rt);
        assert_eq!(
            store.load().unwrap().proposals[0].status,
            ProposalStatus::Accepted
        );
        rt.update(|s, _| {
            s.memory.notice = None;
            s.memory.comment_for = Some("another-suggestion".into());
        });
        std::fs::remove_dir(&export).unwrap();
        press_key(&mut rt, "project-to-close-accept-p2");
        assert!(export.is_file());
        assert_eq!(rt.state.notice, None);
        assert_eq!(rt.state.memory.notice, None);
        assert_eq!(count_key(&rt, "notice-dismiss"), 0);

        settle_workers(&mut rt);
        assert_eq!(
            store.load().unwrap().proposals[1].status,
            ProposalStatus::Accepted
        );
    }

    #[test]
    fn project_page_to_close_fits_at_390_and_1280_in_light_and_dark() {
        let root = tempfile::tempdir().unwrap();
        let long = "Confirm the extended pilot schedule, courier pickup window, and revised pricing sheet before Friday noon";
        let proposal = project_proposal("l1", long, Some("Invented Atlas"), ProposalOp::Add);
        let mut rt = open_project_rt(
            root.path(),
            "Invented Atlas",
            (1280.0, 820.0),
            vec![proposal],
            Vec::new(),
        );
        for mode in [core::ThemeMode::Light, core::ThemeMode::Dark] {
            for width in [390.0_f32, 1280.0_f32] {
                rt.set_viewport((width, 820.0), 1.0);
                rt.update(|s, _| {
                    s.theme_mode = mode;
                    s.narrow.set(width < 600.0);
                    s.app_w.set(width);
                });
                rt.frame(0.0);
                rt.settle_all();
                rt.frame(0.0);
                let warnings = rt.overflow_warnings();
                assert!(warnings.is_empty(), "{mode:?} {width}: {warnings:?}");
                let row_rect = rt.presented("project-to-close-row-l1").unwrap().0;
                assert!(
                    row_rect[0] >= -0.5 && row_rect[0] + row_rect[2] <= width + 0.5,
                    "row overflows at {mode:?} {width}: {row_rect:?}"
                );
            }
        }
    }

    fn settle_page(rt: &mut Runtime<State>) {
        rt.frame(0.0);
        for _ in 0..200 {
            if !rt.elements().iter().any(|el| el.exiting) {
                break;
            }
            rt.frame(0.05);
        }
        rt.settle_all();
        rt.frame(0.0);
    }

    fn open_project_page_rt(
        root: &Path,
        id: &str,
        proposals: Vec<PendingProposal>,
    ) -> Runtime<State> {
        let mut rt = open_project_rt(
            root,
            "Invented Atlas",
            (1280.0, 820.0),
            proposals,
            Vec::new(),
        );
        rt.update(|s, _| {
            s.areas
                .catalog
                .redirects
                .insert("merged-old-id".into(), "proj-atlas".into());
            s.open_project_detail(Some(id.to_owned()));
        });
        settle_page(&mut rt);
        assert_eq!(count_key(&rt, "project-workspace"), 1);
        assert_eq!(count_key(&rt, "area-move"), 0);
        rt
    }

    #[test]
    fn project_detail_to_close_shows_only_this_project_and_more_opens_memory() {
        let root = tempfile::tempdir().unwrap();
        let mut proposals = vec![project_proposal(
            "other",
            "Other project item",
            Some("Other Project"),
            ProposalOp::Add,
        )];
        proposals.extend(["p1", "p2", "p3", "p4"].map(|id| {
            project_proposal(id, "Ship Atlas v1", Some("Invented Atlas"), ProposalOp::Add)
        }));
        let mut rt = open_project_page_rt(root.path(), "merged-old-id", proposals);
        assert_eq!(count_key(&rt, "project-to-close"), 1);
        assert_eq!(count_key(&rt, "project-to-close-row-p1"), 1);
        assert_eq!(count_key(&rt, "project-to-close-row-p3"), 1);
        assert_eq!(count_key(&rt, "project-to-close-row-p4"), 0);
        assert_eq!(count_key(&rt, "project-to-close-row-other"), 0);

        press_key(&mut rt, "project-to-close-more");
        assert!(rt.state.on_memory());
        assert_eq!(rt.state.memory.project.as_deref(), Some("Invented Atlas"));
    }

    #[test]
    fn project_detail_to_close_accept_saves_undoes_and_focuses_overview() {
        let root = tempfile::tempdir().unwrap();
        let proposal = project_proposal(
            "p1",
            "Lock Q1 scope",
            Some("Invented Atlas"),
            ProposalOp::Add,
        );
        let store = MemoryStore::new(root.path().to_owned());
        let mut rt = open_project_page_rt(root.path(), "proj-atlas", vec![proposal]);
        press_key(&mut rt, "project-to-close-accept-p1");
        assert!(rt.state.memory.errors.is_empty());
        rt.update(|_, tx| assert_eq!(tx.focused(), Some("project-tab-overview")));
        settle_workers(&mut rt);
        assert_eq!(count_key(&rt, "project-to-close"), 0);
        assert!(store.load().unwrap().records.iter().any(|r| {
            r.status == RecordStatus::Active && r.text.as_deref() == Some("Lock Q1 scope")
        }));

        rt.update(|s, _| s.memory_undo_last());
        settle_workers(&mut rt);
        assert_eq!(count_key(&rt, "project-to-close-row-p1"), 1);
        assert_eq!(
            store.load().unwrap().proposals[0].status,
            ProposalStatus::Pending
        );
    }

    #[test]
    fn project_detail_shows_failed_memory_export_once() {
        let root = tempfile::tempdir().unwrap();
        let proposal = project_proposal(
            "p1",
            "Atlas starts in May",
            Some("Invented Atlas"),
            ProposalOp::Add,
        );
        let store = MemoryStore::new(root.path().to_owned());
        let mut rt = open_project_page_rt(root.path(), "proj-atlas", vec![proposal]);
        let export = root.path().join("local/memory/company.md");
        let _ = std::fs::remove_file(&export);
        std::fs::create_dir_all(&export).unwrap();
        press_key(&mut rt, "project-to-close-accept-p1");
        assert_eq!(count_key(&rt, "project-notice"), 1);
        let shown = rt
            .elements()
            .into_iter()
            .filter(|el| !el.exiting)
            .filter_map(|el| el.text)
            .filter(|text| text.contains("export failed"))
            .count();
        assert_eq!(shown, 1, "{:?}", rt.state.notice);

        settle_workers(&mut rt);
        assert_eq!(
            store.load().unwrap().proposals[0].status,
            ProposalStatus::Accepted
        );
    }

    #[test]
    fn project_detail_to_close_fits_at_390_and_1280_in_light_and_dark() {
        let root = tempfile::tempdir().unwrap();
        let long = "Confirm the extended pilot schedule, courier pickup window, and revised pricing sheet before Friday noon";
        let proposal = project_proposal("l1", long, Some("Invented Atlas"), ProposalOp::Add);
        let mut rt = open_project_page_rt(root.path(), "proj-atlas", vec![proposal]);
        for mode in [core::ThemeMode::Light, core::ThemeMode::Dark] {
            for width in [390.0_f32, 1280.0_f32] {
                rt.set_viewport((width, 820.0), 1.0);
                rt.update(|s, _| {
                    s.theme_mode = mode;
                    s.narrow.set(width < 600.0);
                    s.app_w.set(width);
                });
                settle_page(&mut rt);
                let mut warnings = rt.overflow_warnings();
                warnings.retain(|warning| warning.path.contains("project-to-close"));
                assert!(warnings.is_empty(), "{mode:?} {width}: {warnings:?}");
                let page = rt.presented("project-workspace").unwrap().0;
                let row = rt.presented("project-to-close-row-l1").unwrap().0;
                assert!(
                    page[0] >= -0.5
                        && page[0] + page[2] <= width + 0.5
                        && row[0] >= page[0] - 0.5
                        && row[0] + row[2] <= page[0] + page[2] + 0.5,
                    "row overflows at {mode:?} {width}: {row:?} vs {page:?}"
                );
            }
        }
    }

    fn area_lists(s: &State, _: &mut rune::Cx<State>) -> El {
        crate::ui::kit::tokens::set_shape_prefs(s.corners, s.row_height);
        let p = theme::palette(false);
        let projects = project_rows(s, None, p);
        let tasks = area_tasks(s, "area-a", p);
        let meetings = area_meetings(s, "area-a", p);
        col()
            .w_full()
            .child(col().w_full().key("probe-projects").child(projects))
            .child(col().w_full().key("probe-tasks").child(tasks))
            .child(col().w_full().key("probe-meetings").child(meetings))
    }

    /// Fills the three area lists with `count` rows each.
    fn seed_area_lists(state: &mut State, count: usize) {
        let fixture = core::Meeting::load(
            &Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tools/ui-fixtures/screens/meetings/1793955600000-1"),
        )
        .unwrap();
        state.areas.catalog.projects.clear();
        state.meetings.clear();
        for n in 0..count {
            let id = format!("proj-{n:02}");
            state.areas.activity.projects.insert(id.clone());
            state.areas.catalog.projects.insert(
                id.clone(),
                core::areas::Project {
                    schema_version: 1,
                    id,
                    name: format!("Project {n:02}"),
                    area_id: None,
                    status: core::areas::Status::Active,
                    converted_to: None,
                    extra: BTreeMap::new(),
                },
            );
            let mut meeting = fixture.clone();
            meeting.id = format!("meet-{n:02}");
            meeting.title = format!("Meeting {n:02}");
            state.areas.activity.meetings.insert(
                meeting.id.clone(),
                core::areas::Target {
                    area_id: "area-a".into(),
                    project_id: None,
                },
            );
            state.meetings.push(meeting);
        }
        let tasks = &mut state.tasks;
        tasks.overrides.manual = (0..count)
            .map(|n| core::ManualTask {
                id: format!("task-{n:02}"),
                task: format!("Task {n:02}"),
                ..core::ManualTask::default()
            })
            .collect();
        tasks.all = core::build_tasks(
            &[],
            &tasks.pipeline,
            &tasks.projects,
            &tasks.overrides,
            &tasks.checked,
        );
        for task in &mut tasks.all {
            task.area_id = Some("area-a".into());
        }
    }

    #[test]
    fn area_lists_fit_their_rows_and_reveal_the_last_one() {
        use sidenote::core::{DEFAULT_CORNERS, RowHeight};

        for (choice, count, heights) in [
            (RowHeight::Compact, 2, [108.0, 144.0, 104.0]),
            (RowHeight::Normal, 2, [116.0, 152.0, 112.0]),
            (RowHeight::Roomy, 2, [128.0, 164.0, 124.0]),
            (RowHeight::Roomy, 20, [300.0, 320.0, 280.0]),
        ] {
            let root = tempfile::tempdir().unwrap();
            let store = core::StateStore::new(root.path().to_owned());
            let mut state = State::new_in(Some(store), false);
            crate::ui::area_scene::wait(&mut state);
            state.row_height = choice;
            seed_area_lists(&mut state, count);
            let last = count - 1;
            let labels = ["Project", "Task", "Meeting"].map(|kind| format!("{kind} {last:02}"));
            let last_task = state
                .tasks
                .all
                .iter()
                .find(|t| t.task == labels[1])
                .map(core::areas::task_key)
                .unwrap();
            let mut rt = Runtime::with_text(
                state,
                area_lists,
                (800.0, 1000.0),
                Env::default(),
                TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
            );
            rt.settle_all();
            rt.frame(0.0);
            for key in [
                format!("proj-{last:02}"),
                last_task,
                format!("meet-{last:02}"),
            ] {
                rt.update(|_, tx| tx.scroll_into_view(key));
                rt.settle_all();
                rt.frame(0.0);
            }
            let elements = rt.elements();
            let probes = ["probe-projects", "probe-tasks", "probe-meetings"];
            for ((key, label), height) in probes.into_iter().zip(&labels).zip(heights) {
                let view = rt.presented(key).unwrap().0;
                assert_eq!(view[3], height, "{key} with {count} at {choice:?}");
                let line = elements
                    .iter()
                    .find(|e| e.text.as_deref() == Some(label.as_str()))
                    .unwrap_or_else(|| panic!("missing {label}"))
                    .rect;
                assert!(
                    line[1] >= view[1] - 0.5 && line[1] + line[3] <= view[1] + view[3] + 0.5,
                    "{label} at {choice:?}: {line:?} in {view:?}"
                );
            }
        }
        crate::ui::kit::tokens::set_shape_prefs(DEFAULT_CORNERS, RowHeight::Normal);
    }

    #[test]
    fn area_meetings_put_the_title_on_one_line() {
        use crate::ui::list::{TITLED_MEETING, assert_titles_on_one_line};
        assert_titles_on_one_line(
            &["Supplier catch up"],
            |s| {
                s.areas.activity.meetings.insert(
                    TITLED_MEETING.into(),
                    core::areas::Target {
                        area_id: "area-a".into(),
                        project_id: None,
                    },
                );
            },
            |s, _| area_meetings(s, "area-a", theme::palette(true)),
        );
    }
}
