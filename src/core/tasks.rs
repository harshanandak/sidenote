//! The task list across every meeting: each to-do with its project, owner, due date and tick,
//! the files that hold the user's edits, and the filters and groups the Tasks view shows.
//!
//! Three files feed it, none of them inside a meeting's own summary:
//! `<meeting folder>/tasks.json` (written by the pipeline, read only), `projects.json` (the
//! user registers names and renames) and `task-overrides.json` (the app's edits).
//! Ticks are the existing `StateStore` ticks, so the To do panel and this list stay in step.
use super::{
    Meeting, StateStore, TaskStatus, effective_subtasks, resolve_waiting, state_dir, todo_done,
};
use chrono::{Datelike, Duration, NaiveDate};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    io,
    path::{Path, PathBuf},
    sync::Mutex,
};

/// Where a to-do goes when its meeting has no `tasks.json`.
pub const UNSORTED: &str = "Unsorted";

const RESERVED_PROJECT_NAME: &str =
    "Unsorted is used for work without a project. Choose another name.";

const REPAIRED_UNSORTED_PROJECT: &str = "Unsorted (project)";

/// Whether `name` normalises to the reserved `Unsorted` placeholder.
pub fn is_reserved_project_name(name: &str) -> bool {
    super::project_merge::normalized_name(name) == super::project_merge::normalized_name(UNSORTED)
}

/// Whether two project names refer to the same real project, never matching `UNSORTED`.
pub fn is_project(a: &str, b: &str) -> bool {
    a != UNSORTED && b != UNSORTED && a.eq_ignore_ascii_case(b)
}

static WRITES: Mutex<()> = Mutex::new(());

fn read_json<T: Default + DeserializeOwned>(path: &Path) -> io::Result<T> {
    match super::file_reads::read(path, super::file_reads::JOURNAL_MAX) {
        Ok(bytes) => {
            let body = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
            serde_json::from_slice(body).map_err(|e| {
                let error = io::Error::new(io::ErrorKind::InvalidData, e);
                super::file_reads::error(path, &error);
                error
            })
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e),
    }
}

// ---- the pipeline's tasks.json -------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct TaskTag {
    /// Index into the meeting's `todo` list.
    pub i: usize,
    #[serde(default)]
    pub project: String,
    #[serde(default)]
    pub new: bool,
    #[serde(default)]
    pub mine: Option<bool>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct TasksFile {
    pub meeting_project: Option<String>,
    pub tasks: Vec<TaskTag>,
}
/// Meeting id to its `tasks.json`. A meeting without a readable file has no entry.
pub type Pipeline = HashMap<String, TasksFile>;

pub fn load_pipeline(meetings: &[Meeting]) -> Pipeline {
    load_pipeline_reporting(meetings, &mut Vec::new())
}

pub(super) fn load_pipeline_reporting(
    meetings: &[Meeting],
    warnings: &mut Vec<String>,
) -> Pipeline {
    if super::file_reads::refreshing() && meetings.len() > 8 {
        let workers = std::thread::available_parallelism()
            .map_or(4, |n| n.get().clamp(2, 6))
            .min(meetings.len());
        let chunk_size = meetings.len().div_ceil(workers);
        let chunks: Vec<_> = std::thread::scope(|s| {
            let handles: Vec<_> = meetings
                .chunks(chunk_size)
                .map(|chunk| {
                    s.spawn(move || {
                        let scope = super::file_reads::Scope::begin();
                        let mut errors = Vec::new();
                        let items = pipeline_files(None, chunk, &mut errors);
                        (items, errors, scope.take_cache())
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().unwrap())
                .collect()
        });
        let mut out = HashMap::with_capacity(meetings.len());
        for (items, errors, cache) in chunks {
            warnings.extend(errors);
            out.extend(items);
            super::file_reads::merge_cache(cache);
        }
        return out;
    }
    pipeline_files(None, meetings, warnings)
}

pub fn load_pipeline_in(root: &Path, meetings: &[Meeting]) -> Pipeline {
    pipeline_files(Some(root), meetings, &mut Vec::new())
}

fn pipeline_files(
    root: Option<&Path>,
    meetings: &[Meeting],
    warnings: &mut Vec<String>,
) -> Pipeline {
    meetings
        .iter()
        .filter_map(|m| {
            let folder = root.map(|root| root.join(&m.id));
            let path = folder.as_deref().unwrap_or(&m.folder).join("tasks.json");
            let file = read_json::<TasksFile>(&path)
                .inspect_err(|_| {
                    warnings.push(format!("Could not read tasks for meeting {}", m.id))
                })
                .ok()?;
            Some((m.id.clone(), file))
        })
        .collect()
}

// ---- projects.json -------------------------------------------------------------------------

/// `projects.json` in the selected state folder. Unknown keys survive a write.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Projects {
    pub projects: Vec<String>,
    /// Old name to new name. Chains are followed, so a renamed project stays merged.
    pub aliases: BTreeMap<String, String>,
    pub merges: BTreeMap<String, super::project_merge::ProjectMerge>,
    /// Stable assignments also cover meetings with no tasks. Source files remain untouched.
    pub meeting_projects: BTreeMap<String, String>,
    #[serde(flatten)]
    pub other: Map<String, Value>,
}
impl Projects {
    /// The name a project now goes by, after following its aliases.
    pub fn resolve(&self, name: &str) -> String {
        if name.trim() == UNSORTED {
            return UNSORTED.to_string();
        }
        let matches = self.matches(name);
        if matches.len() == 1 {
            matches[0].clone()
        } else {
            self.resolve_exact(name)
        }
    }
    fn resolve_exact(&self, name: &str) -> String {
        let mut name = name.trim();
        let mut seen = Vec::new();
        loop {
            if name == UNSORTED {
                return UNSORTED.to_string();
            }
            if let Some(start) = seen.iter().position(|n| *n == name) {
                // Only cycle members vote, so an old alias leading into a peer cycle agrees.
                return seen[start..].iter().min().unwrap_or(&name).to_string();
            }
            seen.push(name);
            let next = self.aliases.get(name);
            match next {
                Some(next) if next != name => name = next.trim(),
                _ => return name.to_string(),
            }
        }
    }
    pub fn matches(&self, name: &str) -> Vec<String> {
        if name.trim() == UNSORTED {
            return Vec::new();
        }
        let key = super::project_merge::normalized_name(name);
        let mut matches = BTreeSet::new();
        for known in self.projects.iter().chain(self.aliases.keys()) {
            if super::project_merge::normalized_name(known) == key {
                let resolved = self.resolve_exact(known);
                if resolved != UNSORTED {
                    matches.insert(resolved);
                }
            }
        }
        matches.into_iter().collect()
    }
    /// An explicit choice of an exact displayed name disambiguates a normalized collision.
    pub fn choose_existing(&self, name: &str) -> Option<String> {
        if name.trim() == UNSORTED || self.is_area_alias(name) {
            return None;
        }
        if self.projects.iter().any(|p| self.resolve_exact(p) == name) {
            return Some(name.into());
        }
        let matches = self.matches(name);
        (matches.len() == 1).then(|| matches[0].clone())
    }
    pub fn project_matches_query(&self, project: &str, query: &str) -> bool {
        let project = super::normalize_search_text(&self.resolve(project));
        project.contains(&super::normalize_search_text(query))
            || self
                .choose_existing(query)
                .is_some_and(|name| project == super::normalize_search_text(&name))
    }
    /// Points `old` at `new`, so every task of either name lands under `new`.
    fn rename(&mut self, old: &str, new: &str) {
        if old == new || new.is_empty() {
            return;
        }
        // `new` becomes the final name, so it must not point anywhere itself.
        self.aliases.remove(new);
        for target in self.aliases.values_mut() {
            if target == old {
                *target = new.to_string();
            }
        }
        self.aliases.insert(old.to_string(), new.to_string());
        self.add(new);
    }
    fn add(&mut self, name: &str) {
        if !name.is_empty() && !is_reserved_project_name(name) && self.matches(name).is_empty() {
            self.projects.push(name.to_string());
        }
    }
    fn other_project_name<'a>(key: &'a str, value: &'a Value) -> Option<&'a str> {
        key.strip_prefix("area-identity:")
            .filter(|_| value.is_string())
            .or_else(|| {
                key.starts_with("area-project:")
                    .then(|| value.get("name").and_then(Value::as_str))
                    .flatten()
            })
    }
    fn repair_name_taken(&self, candidate: &str) -> bool {
        let trimmed = candidate.trim();
        if trimmed.is_empty()
            || is_reserved_project_name(trimmed)
            || self.is_area_alias(trimmed)
            || !self.matches(trimmed).is_empty()
        {
            return true;
        }
        let key = super::project_merge::normalized_name(trimmed);
        if self
            .merges
            .iter()
            .any(|(from, m)| m.active && super::project_merge::normalized_name(from) == key)
        {
            return true;
        }
        self.other.iter().any(|(other_key, value)| {
            Self::other_project_name(other_key, value).is_some_and(|name| {
                let resolved = self.resolve_exact(name);
                resolved != UNSORTED
                    && (super::project_merge::normalized_name(name) == key
                        || super::project_merge::normalized_name(&resolved) == key)
            })
        })
    }
    fn choose_unsorted_replacement(&self, direct: &[String], indirect: &[String]) -> String {
        direct
            .iter()
            .chain(indirect.iter())
            .map(|s| s.trim().to_string())
            .chain(std::iter::once(REPAIRED_UNSORTED_PROJECT.to_string()))
            .chain((2usize..).map(|n| format!("Unsorted (project {n})")))
            .find(|candidate| !self.repair_name_taken(candidate))
            .unwrap_or_else(|| REPAIRED_UNSORTED_PROJECT.to_string())
    }
    /// Gives a legacy project record saved as `Unsorted` a usable name without claiming unassigned work.
    pub(super) fn repair_unsorted_project(&mut self) {
        let mut direct = Vec::new();
        let mut indirect = Vec::new();
        for (old, target) in &self.aliases {
            if old.trim() == UNSORTED || old.trim().is_empty() {
                continue;
            }
            if target.trim() == UNSORTED {
                direct.push(old.clone());
            } else if self.resolve_exact(target) == UNSORTED {
                indirect.push(old.clone());
            }
        }
        let has_record = self
            .merges
            .values()
            .any(|merge| merge.active && self.resolve_exact(&merge.into) == UNSORTED)
            || self.other.iter().any(|(key, value)| {
                Self::other_project_name(key, value)
                    .is_some_and(|name| self.resolve_exact(name) == UNSORTED)
            });
        if direct.is_empty() && indirect.is_empty() && !has_record {
            return;
        }
        let replacement = self.choose_unsorted_replacement(&direct, &indirect);
        for old in direct.into_iter().chain(indirect) {
            if old.trim() == replacement.as_str() {
                self.aliases.remove(&old);
            } else {
                self.aliases.insert(old, replacement.clone());
            }
        }
        self.aliases
            .retain(|old, target| !(old.trim() == UNSORTED && target.trim() == UNSORTED));
        self.projects.retain(|p| p.trim() != UNSORTED);
        if !self
            .projects
            .iter()
            .any(|p| p.as_str() == replacement.as_str())
        {
            self.projects.push(replacement.clone());
        }
        for merge in self.merges.values_mut() {
            if merge.into.trim() == UNSORTED {
                merge.into = replacement.clone();
            }
        }
        let salvaged = self
            .other
            .keys()
            .filter(|key| {
                key.strip_prefix("area-identity:")
                    .is_some_and(|name| name.trim() == UNSORTED)
            })
            .cloned()
            .collect::<Vec<_>>()
            .into_iter()
            .fold(None, |kept, key| {
                let value = self.other.remove(&key);
                kept.or(value)
            });
        if let Some(id) = salvaged {
            self.other
                .entry(format!("area-identity:{replacement}"))
                .or_insert(id);
        }
        for (key, value) in &mut self.other {
            if key.starts_with("area-project:")
                && let Some(obj) = value.as_object_mut()
                && obj
                    .get("name")
                    .and_then(Value::as_str)
                    .is_some_and(|name| name.trim() == UNSORTED)
            {
                obj.insert("name".into(), Value::String(replacement.clone()));
            }
        }
    }
}

// ---- task-overrides.json -------------------------------------------------------------------

/// One task's edits. A field that is `None` keeps what the pipeline said.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct TaskOverride {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<TaskStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting_on: Option<super::WaitingOn>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub subtask_ticks: BTreeMap<String, bool>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub added_subtasks: Vec<super::Subtask>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assignment: Option<super::areas::ProjectChoice>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mine: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    /// `YYYY-MM-DD`, or an empty string for "no date".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub due: Option<String>,
    /// The to-do's text when the edit was made. A summary that is regenerated can move the
    /// indexes, so an edit whose text no longer matches is ignored rather than misapplied.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    #[serde(flatten)]
    pub other: Map<String, Value>,
}
impl TaskOverride {
    pub(super) fn is_empty(&self) -> bool {
        self.title.is_none()
            && self.description.is_none()
            && self.status.is_none()
            && self.waiting_on.is_none()
            && self.subtask_ticks.is_empty()
            && self.added_subtasks.is_empty()
            && self.assignment.is_none()
            && self.project.is_none()
            && self.mine.is_none()
            && self.owner.is_none()
            && self.due.is_none()
    }
}
/// The meeting id that hand-added tasks carry. Real meeting ids are `digits-digits`.
pub const MANUAL: &str = "manual";

/// A task the user added by hand. It has no meeting, so it keeps its own tick.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ManualTask {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<TaskStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting_on: Option<super::WaitingOn>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub subtasks: Vec<super::Subtask>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub subtask_ticks: BTreeMap<String, bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assignment: Option<super::areas::ProjectChoice>,
    /// Numeric legacy metadata, never used for merge/edit/delete identity.
    #[serde(skip_serializing_if = "is_zero")]
    pub n: usize,
    pub id: String,
    pub task: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    /// `YYYY-MM-DD`; missing or empty means no date.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub due: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mine: Option<bool>,
    pub done: bool,
    /// `YYYY-MM-DD`, the day it was added.
    pub added: String,
    #[serde(flatten)]
    pub other: Map<String, Value>,
}
fn is_zero(n: &usize) -> bool {
    *n == 0
}

impl ManualTask {
    /// The same edit paths as a meeting task: change a `TaskOverride` view of it, then copy back.
    pub fn edit(&mut self, change: impl FnOnce(&mut TaskOverride)) {
        let mut o = TaskOverride {
            title: self.title.clone(),
            description: self.description.clone(),
            assignment: self.assignment.clone(),
            project: self.project.clone(),
            mine: self.mine,
            owner: self.owner.clone(),
            due: self.due.clone(),
            ..TaskOverride::default()
        };
        change(&mut o);
        self.title = o.title;
        self.description = o.description;
        self.project = o.project.filter(|p| !p.trim().is_empty());
        self.assignment = o.assignment;
        self.mine = o.mine;
        self.owner = o.owner.filter(|p| !p.trim().is_empty());
        self.due = o.due.filter(|d| !d.trim().is_empty());
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Overrides {
    /// Meeting id, then to-do index.
    pub tasks: BTreeMap<String, BTreeMap<String, TaskOverride>>,
    /// Tasks added by hand.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub manual: Vec<ManualTask>,
    #[serde(flatten)]
    pub other: Map<String, Value>,
}
impl Overrides {
    pub fn get(&self, meeting_id: &str, index: usize) -> Option<&TaskOverride> {
        self.tasks.get(meeting_id)?.get(&index.to_string())
    }
}

// ---- tasks-settings.json -------------------------------------------------------------------

/// `tasks-settings.json` in the selected state folder. A missing file means no cutoff.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TasksSettings {
    /// `YYYY-MM-DD`. Tasks from meetings that started before this day are left off the Tasks
    /// page. The meetings themselves are untouched.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cleared_before: Option<String>,
    #[serde(flatten)]
    pub other: Map<String, Value>,
}
impl TasksSettings {
    /// None when no cutoff is set, or when the date cannot be read.
    pub fn cutoff(&self) -> Option<NaiveDate> {
        self.cleared_before
            .as_deref()
            .and_then(|d| NaiveDate::parse_from_str(d.trim(), "%Y-%m-%d").ok())
    }
}

/// Reads and writes the app's own task files in one folder (the selected state folder).
#[derive(Clone, Debug)]
pub struct TaskStore {
    pub root: PathBuf,
}
impl Default for TaskStore {
    fn default() -> Self {
        Self { root: state_dir() }
    }
}
impl TaskStore {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }
    fn projects_path(&self) -> PathBuf {
        self.root.join("projects.json")
    }
    fn overrides_path(&self) -> PathBuf {
        self.root.join("task-overrides.json")
    }
    /// Strict diagnostics for callers that need every store to be readable.
    pub fn unreadable_items(&self) -> io::Result<usize> {
        Ok(
            super::sync_state::diagnostics::<Projects>(&self.root, "projects.json")?
                + super::sync_state::diagnostics::<Overrides>(&self.root, "task-overrides.json")?
                + super::sync_state::diagnostics::<super::memory::MemoryFile>(
                    &self.root,
                    "memory/records.json",
                )?,
        )
    }
    /// Diagnostics are advisory; one unhealthy store must not hide the healthy inputs.
    pub fn catalog_problems(&self) -> Vec<String> {
        let mut problems = Vec::new();
        let mut unreadable = 0;
        for (name, result) in [
            (
                "Projects",
                super::sync_state::diagnostics::<Projects>(&self.root, "projects.json"),
            ),
            (
                "Tasks",
                super::sync_state::diagnostics::<Overrides>(&self.root, "task-overrides.json"),
            ),
            (
                "Memory",
                super::sync_state::diagnostics::<super::memory::MemoryFile>(
                    &self.root,
                    "memory/records.json",
                ),
            ),
        ] {
            match result {
                Ok(count) => unreadable += count,
                Err(_) => problems.push(format!(
                    "Could not read {name} data. It was kept for review."
                )),
            }
        }
        if unreadable > 0 {
            problems.push(format!(
                "Could not read {unreadable} stored items or files. They were kept for review."
            ));
        }
        problems
    }
    pub fn load_projects(&self) -> io::Result<Projects> {
        let mut projects: Projects = super::sync_state::load(&self.root, "projects.json")?;
        projects.repair_unsorted_project();
        Ok(projects)
    }
    pub fn load_overrides(&self) -> io::Result<Overrides> {
        super::sync_state::load(&self.root, "task-overrides.json")
    }
    fn update<T: Default + DeserializeOwned + Serialize>(
        path: &Path,
        change: impl FnOnce(&mut T),
    ) -> io::Result<T> {
        let _guard = WRITES
            .lock()
            .map_err(|_| io::Error::other("Task lock poisoned"))?;
        let root = path
            .parent()
            .ok_or_else(|| super::store_io::invalid("Missing task state root"))?;
        let store = path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| super::store_io::invalid("Invalid task store"))?;
        super::sync_state::update(root, store, change)
    }
    fn settings_path(&self) -> PathBuf {
        self.root.join("tasks-settings.json")
    }
    pub fn load_settings(&self) -> io::Result<TasksSettings> {
        super::sync_state::load(&self.root, "tasks-settings.json")
    }
    /// Sets the day before which meetings' tasks are cleared, or None to keep all.
    pub fn set_cutoff(&self, day: Option<NaiveDate>) -> io::Result<TasksSettings> {
        Self::update(&self.settings_path(), |s: &mut TasksSettings| {
            s.cleared_before = day.map(|d| d.format("%Y-%m-%d").to_string());
        })
    }
    pub fn update_projects(&self, change: impl FnOnce(&mut Projects)) -> io::Result<Projects> {
        let mut projects = Self::update(&self.projects_path(), |p: &mut Projects| {
            p.repair_unsorted_project();
            change(p);
        })?;
        projects.repair_unsorted_project();
        Ok(projects)
    }
    pub fn update_overrides(&self, change: impl FnOnce(&mut Overrides)) -> io::Result<Overrides> {
        Self::update(&self.overrides_path(), change)
    }
    /// Adds a project name to the list the pipeline reads.
    pub fn add_project(&self, name: &str) -> io::Result<Projects> {
        if is_reserved_project_name(name) {
            return Err(super::store_io::invalid(RESERVED_PROJECT_NAME));
        }
        super::sync_state::update_checked(&self.root, "projects.json", |p: &mut Projects| {
            p.repair_unsorted_project();
            if p.is_area_alias(name) {
                return Err(super::store_io::invalid(
                    "This name belongs to an area. Choose a project inside it.",
                ));
            }
            if p.choose_existing(name).is_none() && p.matches(name).len() > 1 {
                return Err(super::store_io::invalid("Choose an existing project"));
            }
            p.add(name.trim());
            p.retain_project_identity()?;
            Ok(())
        })
    }
    /// Renames a project by writing an alias `old -> new`. Naming an existing project merges.
    pub fn rename_project(&self, old: &str, new: &str) -> io::Result<Projects> {
        if is_reserved_project_name(new) {
            return Err(super::store_io::invalid(RESERVED_PROJECT_NAME));
        }
        super::sync_state::update_checked(&self.root, "projects.json", |p: &mut Projects| {
            p.repair_unsorted_project();
            p.retain_project_identity()?;
            if !p.matches(new).is_empty() && p.resolve(old) != p.resolve(new) {
                return Err(super::store_io::invalid(
                    "Use Merge into to preview this change",
                ));
            }
            let identity = p.area_catalog()?.project(p, old).map(|p| p.id.clone());
            p.rename(old.trim(), new.trim());
            if !new.trim().is_empty()
                && let Some(id) = identity
            {
                p.other.insert(
                    format!("area-identity:{}", p.resolve(new)),
                    Value::String(id),
                );
            }
            Ok(())
        })
    }
    pub fn assign_meeting(&self, id: &str, name: &str) -> io::Result<Projects> {
        let revision = super::sync_state::new_id(&self.root)?;
        super::sync_state::update_checked(&self.root, "projects.json", |p: &mut Projects| {
            p.repair_unsorted_project();
            if name != UNSORTED && p.choose_existing(name).is_none() {
                return Err(super::store_io::invalid(
                    "Choose or explicitly create a project first",
                ));
            }
            p.meeting_projects.insert(id.into(), p.resolve(name));
            p.other.insert(
                format!("assignment:{}", super::areas::meeting_key(id)),
                serde_json::json!({"project":p.resolve(name),"revision":revision}),
            );
            Ok(())
        })
    }
    /// Changes one task's override. The entry is removed when nothing is left in it.
    pub fn update_override(
        &self,
        meeting_id: &str,
        index: usize,
        task: &str,
        change: impl FnOnce(&mut TaskOverride),
    ) -> io::Result<Overrides> {
        self.update_overrides(|o| {
            let per_meeting = o.tasks.entry(meeting_id.to_string()).or_default();
            let key = per_meeting
                .iter()
                .find(|(key, o)| key.starts_with("id:") && o.task.as_deref() == Some(task))
                .map(|(key, _)| key.clone())
                .unwrap_or_else(|| index.to_string());
            let entry = per_meeting.entry(key.clone()).or_default();
            // An override made against other text belongs to a different to-do.
            if entry.task.as_deref().is_some_and(|t| t != task) {
                *entry = TaskOverride::default();
            }
            change(entry);
            entry.task = Some(task.to_string());
            entry.other.insert(
                "updated_at".into(),
                Value::String(chrono::Utc::now().to_rfc3339()),
            );
            if entry.is_empty() {
                per_meeting.remove(&key);
            }
            if per_meeting.is_empty() {
                o.tasks.remove(meeting_id);
            }
        })
    }
    /// Drops every edit made to one task.
    pub fn clear_override(&self, meeting_id: &str, index: usize) -> io::Result<Overrides> {
        self.update_overrides(|o| {
            if let Some(per_meeting) = o.tasks.get_mut(meeting_id) {
                per_meeting.remove(&index.to_string());
                if per_meeting.is_empty() {
                    o.tasks.remove(meeting_id);
                }
            }
        })
    }
    /// Adds a task with a globally unique installation/random identity.
    pub fn add_manual(&self, mut task: ManualTask) -> io::Result<(Overrides, String)> {
        let id = super::sync_state::new_id(&self.root)?;
        task.id = id.clone();
        task.n = 0;
        let o = self.update_overrides(|o| o.manual.push(task))?;
        Ok((o, id))
    }
    pub fn update_manual(
        &self,
        id: &str,
        change: impl FnOnce(&mut ManualTask),
    ) -> io::Result<Overrides> {
        self.update_overrides(|o| {
            if let Some(m) = o.manual.iter_mut().find(|m| m.id == id) {
                change(m);
            }
        })
    }
    pub fn delete_manual(&self, id: &str) -> io::Result<Overrides> {
        self.update_overrides(|o| o.manual.retain(|m| m.id != id))
    }
    /// The ticked task texts of one meeting, from the same files the To do panel writes.
    pub fn load_ticks(&self, meeting_id: &str) -> BTreeSet<String> {
        StateStore::new(self.root.clone())
            .load(meeting_id)
            .map(|s| s.checked)
            .unwrap_or_default()
    }
}

// ---- the task list -------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct TaskItem {
    pub meeting_id: String,
    pub meeting_title: String,
    pub meeting_date: Option<NaiveDate>,
    /// Position of the meeting in the catalog, newest first.
    pub meeting_rank: usize,
    /// Index into the meeting's `todo` list.
    pub index: usize,
    pub task: String,
    pub stable_id: String,
    pub title: String,
    pub description: String,
    pub status: TaskStatus,
    pub waiting_on: Option<super::WaitingOn>,
    pub waiting_label: Option<String>,
    pub subtasks: Vec<super::Subtask>,
    pub team: String,
    pub owner: Option<String>,
    /// As written: `YYYY-MM-DD`, or whatever the summary said.
    pub due: Option<String>,
    pub due_date: Option<NaiveDate>,
    pub due_default: bool,
    /// The first transcript timestamp the summary gave.
    pub stamp: Option<String>,
    pub project: String,
    pub area_id: Option<String>,
    pub mine: Option<bool>,
    pub done: bool,
    /// The user has edited this task.
    pub edited: bool,
    /// Hand-added rows carry their global id in `meeting_id` as `manual/<id>`.
    pub manual: bool,
}
impl TaskItem {
    pub fn is_overdue(&self, today: NaiveDate) -> bool {
        !self.done && self.due_date.is_some_and(|d| d < today)
    }
}

fn iso_due(d: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(d.trim(), "%Y-%m-%d").ok()
}

fn weekday_after(day: chrono::Weekday, start: NaiveDate, include_start: bool) -> NaiveDate {
    let ahead =
        (7 + day.num_days_from_monday() as i64 - start.weekday().num_days_from_monday() as i64) % 7;
    start
        + Duration::days(if ahead == 0 && !include_start {
            7
        } else {
            ahead
        })
}

fn summary_due_date(input: &str, meeting_date: NaiveDate) -> Option<NaiveDate> {
    parse_due_in(input, meeting_date, true)
}

/// Hand-made tasks first, then every to-do of every meeting, newest meeting first, in the
/// order the summary lists them.
pub fn build_tasks(
    meetings: &[Meeting],
    pipeline: &Pipeline,
    projects: &Projects,
    overrides: &Overrides,
    checked: &HashMap<String, BTreeSet<String>>,
) -> Vec<TaskItem> {
    let mut out = Vec::new();
    for m in &overrides.manual {
        let due = m.due.clone().filter(|d| !d.trim().is_empty());
        let project = m
            .project
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .unwrap_or(UNSORTED);
        out.push(TaskItem {
            meeting_id: format!("{MANUAL}/{}", m.id),
            meeting_title: "Added by hand".to_string(),
            meeting_date: NaiveDate::parse_from_str(&m.added, "%Y-%m-%d").ok(),
            meeting_rank: 0,
            index: 0,
            task: m.task.clone(),
            stable_id: m.id.clone(),
            title: m.title.clone().unwrap_or_else(|| m.task.clone()),
            description: m.description.clone().unwrap_or_default(),
            status: m.status.unwrap_or_default(),
            waiting_on: m.waiting_on.clone(),
            waiting_label: None,
            subtasks: m
                .subtasks
                .iter()
                .cloned()
                .map(|mut sub| {
                    if let Some(done) = m
                        .subtask_ticks
                        .get(&super::subtask_tick_key(&m.id, &sub.id))
                    {
                        sub.done = *done;
                    }
                    sub
                })
                .collect(),
            team: "No team".into(),
            owner: m.owner.clone().filter(|o| !o.trim().is_empty()),
            due_date: due.as_deref().and_then(iso_due),
            due,
            due_default: false,
            stamp: None,
            project: projects.resolve(project),
            area_id: None,
            mine: m.mine,
            done: m.done,
            edited: false,
            manual: true,
        });
    }
    for (rank, m) in meetings.iter().enumerate() {
        let rank = rank + 1;
        let file = pipeline.get(&m.id);
        let meeting_date = m.started.map(|s| s.date_naive());
        for (index, todo) in m.summary.todo.iter().enumerate() {
            let tag = file.and_then(|f| f.tasks.iter().find(|t| t.i == index));
            let edit = overrides.match_task(&m.id, &todo.id, todo.text(), index);
            let project = edit
                .and_then(|o| o.project.clone())
                .or_else(|| tag.map(|t| t.project.clone()))
                .or_else(|| file.and_then(|f| f.meeting_project.clone()))
                .map(|p| p.trim().to_string())
                .filter(|p| !p.is_empty())
                .unwrap_or_else(|| UNSORTED.to_string());
            let project = projects.resolve(&project);
            let project = if edit.and_then(|o| o.project.as_ref()).is_some()
                || projects
                    .projects
                    .iter()
                    .any(|p| projects.resolve(p).eq_ignore_ascii_case(&project))
            {
                project
            } else {
                UNSORTED.to_string()
            };
            let owner = match edit.and_then(|o| o.owner.as_deref()) {
                Some(o) => Some(o),
                None => todo.owner.as_deref(),
            }
            .map(str::trim)
            .filter(|o| !o.is_empty())
            .map(str::to_string);
            let edit_due = edit.and_then(|o| o.due.as_deref());
            let (due, due_default) = match edit_due {
                Some(d) => (Some(d.to_string()), false),
                None => (todo.due.clone(), todo.due_default),
            };
            let due = due.filter(|d| !d.trim().is_empty());
            out.push(TaskItem {
                meeting_id: m.id.clone(),
                meeting_title: m.title.clone(),
                meeting_date,
                meeting_rank: rank,
                index,
                task: todo.text().into(),
                stable_id: todo.id.clone(),
                title: edit
                    .and_then(|o| o.title.clone())
                    .unwrap_or_else(|| todo.title().into()),
                description: edit
                    .and_then(|o| o.description.clone())
                    .unwrap_or_else(|| todo.description().into()),
                status: edit
                    .and_then(|o| o.status)
                    .unwrap_or_else(|| TaskStatus::parse(&todo.status)),
                waiting_on: match edit {
                    Some(o) if o.status.is_some() => o.waiting_on.clone(),
                    _ => todo.waiting_on.clone(),
                },
                waiting_label: None,
                subtasks: effective_subtasks(todo, edit),
                team: todo.team.clone().unwrap_or_default(),
                owner,
                due_date: due.as_deref().and_then(|d| {
                    iso_due(d).or_else(|| {
                        if edit_due.is_some() {
                            None
                        } else {
                            meeting_date.and_then(|date| summary_due_date(d, date))
                        }
                    })
                }),
                due,
                due_default,
                stamp: todo.at.first().cloned(),
                project: projects.resolve(&project),
                area_id: None,
                mine: edit
                    .and_then(|o| o.mine)
                    .or_else(|| tag.and_then(|t| t.mine)),
                done: todo_done(todo, checked.get(&m.id)),
                edited: edit.is_some(),
                manual: false,
            });
        }
    }
    if let Ok(catalog) = projects.area_catalog() {
        let manual_baselines: BTreeMap<_, _> = overrides
            .manual
            .iter()
            .map(|m| {
                (
                    format!("manual/{}", m.id),
                    (
                        super::areas::assignment_baseline(
                            serde_json::json!(m.project),
                            m.assignment.as_ref(),
                        ),
                        m.assignment.as_ref(),
                    ),
                )
            })
            .collect();
        for task in &mut out {
            let baseline = if task.manual {
                manual_baselines
                    .get(&task.meeting_id)
                    .map(|(b, _)| b.clone())
                    .unwrap_or(Value::Null)
            } else {
                super::areas::task_baseline(task, pipeline, overrides)
            };
            let retained = if task.manual {
                manual_baselines.get(&task.meeting_id).and_then(|(_, a)| *a)
            } else {
                overrides
                    .match_task(&task.meeting_id, &task.stable_id, &task.task, task.index)
                    .and_then(|o| o.assignment.as_ref())
            };
            if let Some(target) = catalog.resolve_target(
                projects,
                &super::areas::task_key(task),
                &baseline,
                retained.map(|a| super::areas::Assignment::Project(&a.project)),
                &task.project,
            ) {
                task.area_id = (!target.area_id.is_empty()).then_some(target.area_id);
                task.project = target
                    .project_id
                    .and_then(|id| catalog.projects.get(&id))
                    .map_or_else(|| UNSORTED.into(), |p| p.name.clone());
            }
        }
    }
    resolve_waiting(&mut out);
    out
}

/// The one cutoff rule. A task is cleared when its meeting started before `cutoff`, unless the
/// owner added it by hand or edited it (owner, due date, project or Mine). A meeting with no
/// start time has no age, so its tasks stay. A tick does not exempt a task.
pub fn is_cleared(t: &TaskItem, cutoff: Option<NaiveDate>) -> bool {
    !t.manual && !t.edited && matches!((cutoff, t.meeting_date), (Some(c), Some(d)) if d < c)
}

/// The tasks the cutoff leaves on the page, in the same order.
pub fn without_cleared(tasks: Vec<TaskItem>, cutoff: Option<NaiveDate>) -> Vec<TaskItem> {
    tasks
        .into_iter()
        .filter(|t| !is_cleared(t, cutoff))
        .collect()
}

/// The project most of a meeting's to-dos are in, ignoring Unsorted. Ties go to the project of
/// the earliest to-do. None when every to-do is unsorted, or there are none.
pub fn dominant_project<'a>(items: impl Iterator<Item = &'a TaskItem>) -> Option<String> {
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for t in items.filter(|t| t.project != UNSORTED) {
        match counts.iter_mut().find(|(n, _)| *n == t.project) {
            Some((_, c)) => *c += 1,
            None => counts.push((&t.project, 1)),
        }
    }
    counts
        .iter()
        .fold(None::<(&str, usize)>, |best, &(n, c)| match best {
            Some((_, b)) if b >= c => best,
            _ => Some((n, c)),
        })
        .map(|(n, _)| n.to_string())
}

/// Every project name to offer in a menu, without the Unsorted bucket, sorted for reading.
pub fn project_names(projects: &Projects, _tasks: &[TaskItem]) -> Vec<String> {
    let mut names: Vec<String> = projects
        .projects
        .iter()
        .map(|p| projects.resolve(p))
        .filter(|p| !p.is_empty() && p != UNSORTED && !projects.is_area_alias(p))
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    names.dedup();
    names
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TaskCounts {
    pub open: usize,
    /// Open tasks marked as mine.
    pub mine_open: usize,
    pub done: usize,
}
pub fn count_tasks(tasks: &[TaskItem]) -> TaskCounts {
    let mut c = TaskCounts::default();
    for t in tasks {
        if t.done {
            c.done += 1;
        } else {
            c.open += 1;
            if t.mine == Some(true) {
                c.mine_open += 1;
            }
        }
    }
    c
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DoneFilter {
    #[default]
    Open,
    Done,
    All,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Who {
    #[default]
    Everyone,
    Mine,
}
/// The person a person filter keeps: an owner by name, or tasks nobody owns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PersonFilter {
    Owner(String),
    NoOwner,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskFilter {
    pub done: DoneFilter,
    pub who: Who,
    /// With `Who::Mine`: also show tasks nobody has been matched to.
    pub include_unassigned: bool,
    pub query: String,
    /// Keep one person's tasks, or the ones nobody owns.
    pub person: Option<PersonFilter>,
    /// Keep the tasks filed under one area, by area id.
    pub area: Option<String>,
    /// Keep the tasks of one meeting, by id, or the hand-made ones with MANUAL.
    pub meeting: Option<String>,
}
impl TaskFilter {
    fn passes_done(&self, t: &TaskItem) -> bool {
        match self.done {
            DoneFilter::Open => !t.done,
            DoneFilter::Done => t.done,
            DoneFilter::All => true,
        }
    }
    /// Mine / Everyone and the search words; the Open / Done choice is applied separately.
    pub fn passes_rest(&self, t: &TaskItem) -> bool {
        let who = match self.who {
            Who::Everyone => true,
            Who::Mine => t.mine == Some(true) || (self.include_unassigned && t.mine.is_none()),
        };
        if !who {
            return false;
        }
        let person = match &self.person {
            None => true,
            Some(PersonFilter::Owner(name)) => t.owner.as_deref() == Some(name.as_str()),
            Some(PersonFilter::NoOwner) => t.owner.is_none(),
        };
        let area = self.area.is_none() || t.area_id == self.area;
        let meeting = match self.meeting.as_deref() {
            None => true,
            Some(MANUAL) => t.manual,
            Some(id) => !t.manual && t.meeting_id == id,
        };
        if !(person && area && meeting) {
            return false;
        }
        let query = self.query.trim().to_lowercase();
        if query.is_empty() {
            return true;
        }
        let hay = format!(
            "{}\n{}\n{}\n{}\n{}",
            t.title,
            t.description,
            t.task,
            t.owner.as_deref().unwrap_or(""),
            t.project
        )
        .to_lowercase();
        query.split_whitespace().all(|w| hay.contains(w))
    }
    pub fn passes(&self, t: &TaskItem) -> bool {
        self.passes_done(t) && self.passes_rest(t)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskGrouping {
    Project,
    Meeting,
    Team,
    Status,
    Owner,
    #[default]
    Due,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DueBucket {
    Overdue,
    Today,
    ThisWeek,
    Later,
    NoDate,
    /// Finished tasks whose date has passed. They are not overdue.
    Earlier,
}
impl DueBucket {
    pub fn label(self) -> &'static str {
        match self {
            Self::Overdue => "Late",
            Self::Today => "Today",
            Self::ThisWeek => "This week",
            Self::Later => "Later",
            Self::NoDate => "No date",
            Self::Earlier => "Earlier",
        }
    }
}
/// The Sunday that ends the week `today` is in.
fn week_end(today: NaiveDate) -> NaiveDate {
    today + Duration::days(6 - i64::from(today.weekday().num_days_from_monday()))
}
pub fn due_bucket(t: &TaskItem, today: NaiveDate) -> DueBucket {
    match t.due_date {
        None => DueBucket::NoDate,
        Some(d) if d < today => {
            if t.done {
                DueBucket::Earlier
            } else {
                DueBucket::Overdue
            }
        }
        Some(d) if d == today => DueBucket::Today,
        Some(d) if d <= week_end(today) => DueBucket::ThisWeek,
        Some(_) => DueBucket::Later,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GroupKind {
    Team,
    Status,
    Owner,
    Project(String),
    Meeting(String),
    Due(DueBucket),
}
#[derive(Clone, Debug)]
pub struct TaskGroup {
    pub kind: GroupKind,
    pub label: String,
    /// A meeting group's date.
    pub detail: Option<String>,
    /// Indexes into the task slice, in display order.
    pub rows: Vec<usize>,
    /// Open tasks in the group that pass the Mine and search choices, whatever Open / Done says.
    pub open: usize,
    /// Finished tasks counted the same way, for the group's progress.
    pub done: usize,
    /// Stable identity for collapsing: the project name, meeting id or bucket label.
    pub key: String,
}

pub fn group_tasks(
    tasks: &[TaskItem],
    filter: &TaskFilter,
    by: TaskGrouping,
    today: NaiveDate,
) -> Vec<TaskGroup> {
    let mut groups: Vec<TaskGroup> = Vec::new();
    let mut slot: HashMap<String, usize> = HashMap::new();
    for (i, t) in tasks.iter().enumerate() {
        if !filter.passes_rest(t) {
            continue;
        }
        let (key, kind, label, detail) = match by {
            TaskGrouping::Project => (
                t.project.clone(),
                GroupKind::Project(t.project.clone()),
                t.project.clone(),
                None,
            ),
            TaskGrouping::Meeting => (
                if t.manual {
                    MANUAL.into()
                } else {
                    t.meeting_id.clone()
                },
                GroupKind::Meeting(if t.manual {
                    MANUAL.into()
                } else {
                    t.meeting_id.clone()
                }),
                t.meeting_title.clone(),
                t.meeting_date.map(|d| d.format("%-d %b %Y").to_string()),
            ),
            TaskGrouping::Team => (t.team.clone(), GroupKind::Team, t.team.clone(), None),
            TaskGrouping::Status => (
                t.status_label().into(),
                GroupKind::Status,
                t.status_label().into(),
                None,
            ),
            TaskGrouping::Owner => {
                let name = t.owner.clone().unwrap_or_else(|| "No owner".into());
                (name.clone(), GroupKind::Owner, name, None)
            }
            TaskGrouping::Due => {
                let b = due_bucket(t, today);
                (
                    b.label().to_string(),
                    GroupKind::Due(b),
                    b.label().to_string(),
                    None,
                )
            }
        };
        let at = *slot.entry(key.clone()).or_insert_with(|| {
            groups.push(TaskGroup {
                kind,
                label,
                detail,
                rows: Vec::new(),
                open: 0,
                done: 0,
                key,
            });
            groups.len() - 1
        });
        if t.done {
            groups[at].done += 1;
        } else {
            groups[at].open += 1;
        }
        if filter.passes_done(t) {
            groups[at].rows.push(i);
        }
    }
    groups.retain(|g| !g.rows.is_empty());
    // Date first, tasks without one last.
    let due_key = |t: &TaskItem| (t.due_date.is_none(), t.due_date);
    for g in &mut groups {
        match by {
            // With Show All, finished tasks sit under the open ones.
            TaskGrouping::Project
            | TaskGrouping::Team
            | TaskGrouping::Status
            | TaskGrouping::Owner => g.rows.sort_by_key(|&i| {
                let t = &tasks[i];
                (t.done, mine_rank(t), due_key(t), t.meeting_rank, t.index)
            }),
            // Hand-made tasks share one group; they run by due date like a project.
            TaskGrouping::Meeting => g.rows.sort_by_key(|&i| {
                let t = &tasks[i];
                (t.done, t.manual.then(|| due_key(t)), t.index)
            }),
            TaskGrouping::Due => g.rows.sort_by_key(|&i| {
                let t = &tasks[i];
                (
                    t.done,
                    mine_rank(t),
                    due_key(t),
                    t.project.to_lowercase(),
                    t.meeting_rank,
                    t.index,
                )
            }),
        }
    }
    match by {
        TaskGrouping::Team | TaskGrouping::Owner => groups.sort_by_key(|g| g.label.to_lowercase()),
        TaskGrouping::Status => groups.sort_by_key(|g| match g.label.as_str() {
            "To do" => 0,
            "Waiting on" => 1,
            "In review" => 2,
            _ => 3,
        }),
        TaskGrouping::Project => {
            groups.sort_by_key(|g| (g.label == UNSORTED, g.label.to_lowercase()))
        }
        TaskGrouping::Meeting => {
            groups.sort_by_key(|g| g.rows.first().map(|&i| tasks[i].meeting_rank))
        }
        TaskGrouping::Due => groups.sort_by_key(|g| match g.kind {
            GroupKind::Due(DueBucket::Overdue) => 0,
            GroupKind::Due(DueBucket::Today) => 1,
            GroupKind::Due(DueBucket::ThisWeek) => 2,
            GroupKind::Due(DueBucket::Later) => 3,
            GroupKind::Due(DueBucket::NoDate) => 4,
            _ => 5,
        }),
    }
    groups
}

fn parse_due_in(
    input: &str,
    reference: NaiveDate,
    include_reference_weekday: bool,
) -> Option<NaiveDate> {
    let s = input.trim().to_lowercase();
    match s.as_str() {
        "" => return None,
        "today" => return Some(reference),
        "tomorrow" => return reference.succ_opt(),
        _ => {}
    }
    if let Ok(d) = NaiveDate::parse_from_str(&s, "%Y-%m-%d") {
        return Some(d);
    }
    // "Sat 7 Nov", as the date buttons write it: the weekday is only a reading aid.
    if let Some((first, rest)) = s.split_once(' ')
        && first
            .trim_end_matches(',')
            .parse::<chrono::Weekday>()
            .is_ok()
        && !rest.trim().is_empty()
    {
        return parse_due_in(rest, reference, include_reference_weekday);
    }
    if let Ok(day) = s.parse::<chrono::Weekday>() {
        return Some(weekday_after(day, reference, include_reference_weekday));
    }
    let with_year = |s: &str| {
        ["%d %b %Y", "%d %B %Y"]
            .iter()
            .find_map(|f| NaiveDate::parse_from_str(s, f).ok())
    };
    with_year(&s).or_else(|| {
        // Without a year, a date well in the past means next year: "5 Jan" typed in December.
        let d = with_year(&format!("{s} {}", reference.year()))?;
        if d < reference - Duration::days(60) {
            with_year(&format!("{s} {}", reference.year() + 1))
        } else {
            Some(d)
        }
    })
}

/// Reads a due date typed by a person: `2026-11-12`, `12 Nov`, `12 Nov 2026`, `today`,
/// `tomorrow`, or a weekday (the next one after today).
pub fn parse_due(input: &str, today: NaiveDate) -> Option<NaiveDate> {
    parse_due_in(input, today, false)
}

/// The Monday after the week `today` is in.
pub fn next_week(today: NaiveDate) -> NaiveDate {
    week_end(today) + Duration::days(1)
}

// ---- the page: one grouped list, then what is done ----------------------------------------

/// What the Tasks page shows, top to bottom. Every index points into the task slice and each
/// task appears at most once.
#[derive(Clone, Debug, Default)]
pub struct TaskView {
    /// The groups, in order. Group counts cover every task that passes Mine and search.
    pub groups: Vec<TaskGroup>,
    /// With Show Open: the finished tasks, for the folded Done section at the end.
    pub done: Vec<usize>,
}
impl TaskView {
    /// Every row in reading order, for the keyboard cursor. `done_open` and `collapsed` say
    /// which folded parts are open.
    pub fn rows(&self, done_open: bool, collapsed: &BTreeSet<String>) -> Vec<usize> {
        let mut out: Vec<usize> = Vec::new();
        for g in &self.groups {
            if !collapsed.contains(&g.key) {
                out.extend(&g.rows);
            }
        }
        if done_open {
            out.extend(&self.done);
        }
        out
    }
}

/// Mine first, then nobody's, then someone else's.
pub(super) fn mine_rank(t: &TaskItem) -> u8 {
    match t.mine {
        Some(true) => 0,
        None => 1,
        Some(false) => 2,
    }
}

/// Lays out the page: the groups, mine first in each, and with Show Open a folded Done
/// section after them.
pub fn arrange(
    tasks: &[TaskItem],
    filter: &TaskFilter,
    by: TaskGrouping,
    today: NaiveDate,
) -> TaskView {
    let fold_done = filter.done == DoneFilter::Open;
    let mut view = TaskView {
        groups: group_tasks(tasks, filter, by, today),
        done: Vec::new(),
    };
    if fold_done {
        view.done = (0..tasks.len())
            .filter(|&i| tasks[i].done && filter.passes_rest(&tasks[i]))
            .collect();
        view.done
            .sort_by_key(|&i| (tasks[i].meeting_rank, tasks[i].index));
    }
    view
}

/// How urgent a due date reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Urgency {
    Late,
    Today,
    Soon,
    Calm,
}

/// A short, relative due date: "2 days late", "Due today", "Due tomorrow", "Due Sunday",
/// "Due 20 Nov". Finished tasks say "Was due" instead of late.
pub fn due_phrase(t: &TaskItem, today: NaiveDate) -> Option<(String, Urgency)> {
    t.due.as_ref()?;
    let d = t.due_date?;
    let days = (d - today).num_days();
    let short = if d.year() == today.year() {
        d.format("%-d %b").to_string()
    } else {
        d.format("%-d %b %Y").to_string()
    };
    if t.done {
        let word = if days < 0 { "Was due" } else { "Due" };
        return Some((format!("{word} {short}"), Urgency::Calm));
    }
    Some(match days {
        ..=-2 => (format!("{} days late", -days), Urgency::Late),
        -1 => ("1 day late".to_string(), Urgency::Late),
        0 => ("Due today".to_string(), Urgency::Today),
        1 => ("Due tomorrow".to_string(), Urgency::Soon),
        2..=6 => (format!("Due {}", d.format("%A")), Urgency::Soon),
        _ => (format!("Due {short}"), Urgency::Calm),
    })
}

/// Where a to-do came from: the transcript lines around its timestamp and the decision that
/// most likely led to it.
#[derive(Clone, Default)]
pub struct TaskSource {
    /// Indexes into the meeting's lines, in order, and which one the timestamp names.
    pub lines: Vec<usize>,
    pub at: Option<usize>,
    pub decision: Option<super::Point>,
}

fn words(s: &str) -> BTreeSet<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 4)
        .map(str::to_lowercase)
        .collect()
}

pub fn task_source(m: &Meeting, index: usize) -> TaskSource {
    let Some(todo) = m.summary.todo.get(index) else {
        return TaskSource::default();
    };
    let mut out = TaskSource::default();
    let stamp = todo.at.first();
    if let Some(at) = stamp.and_then(|s| m.target(s)) {
        let first = at.saturating_sub(1);
        let last = (at + 1).min(m.lines.len().saturating_sub(1));
        out.lines = (first..=last).collect();
        out.at = Some(at);
    }
    // A decision shares words with the task and was usually made a little before it was
    // assigned. Both count; a weak match shows nothing rather than a wrong decision.
    let task_words = words(&todo.task);
    let when = stamp.and_then(|s| super::seconds(s));
    let mut best: Option<(usize, &super::Point)> = None;
    for p in m.points().filter(|p| p.kind == "decided") {
        let shared = words(&p.text).intersection(&task_words).count();
        let near = match (when, p.at.first().and_then(|s| super::seconds(s))) {
            (Some(a), Some(b)) if a.abs_diff(b) <= 120 => 2,
            (Some(a), Some(b)) if a.abs_diff(b) <= 300 => 1,
            _ => 0,
        };
        let score = shared + near;
        if score >= 3 && best.is_none_or(|(s, _)| score > s) {
            best = Some((score, p));
        }
    }
    out.decision = best.map(|(_, p)| p.clone());
    out
}

#[cfg(test)]
mod due_tests {
    use super::*;
    use chrono::TimeZone;

    fn date(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    fn meeting_on(day: NaiveDate, dues: &[&str]) -> Meeting {
        let noon = day.and_hms_opt(12, 0, 0).unwrap();
        Meeting {
            folder: Default::default(),
            device: None,
            source_device_id: None,
            id: format!("meeting-{day}"),
            title: "Paper workshop".into(),
            diary_title: "Paper workshop".into(),
            summary: super::super::Summary {
                title: "Paper workshop".into(),
                todo: dues
                    .iter()
                    .enumerate()
                    .map(|(i, due)| super::super::Todo {
                        id: format!("task-{i}"),
                        task: format!("Task {i}"),
                        due: Some((*due).into()),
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
            started: chrono::Local.from_local_datetime(&noon).single(),
            minutes: None,
            export_path: None,
            tags: Vec::new(),
            search: Default::default(),
        }
    }

    fn built_tasks(m: &Meeting, overrides: &Overrides) -> Vec<TaskItem> {
        build_tasks(
            std::slice::from_ref(m),
            &Default::default(),
            &Default::default(),
            overrides,
            &Default::default(),
        )
    }

    #[test]
    fn summary_weekdays_group_by_the_meeting_date() {
        let meeting = meeting_on(
            date(2026, 11, 6),
            &["Friday", "thursday", "MONDAY", "2026-11-20", "whenever"],
        );
        let tasks = built_tasks(&meeting, &Overrides::default());
        assert_eq!(tasks[0].due_date, Some(date(2026, 11, 6)));
        assert_eq!(tasks[1].due_date, Some(date(2026, 11, 12)));
        assert_eq!(tasks[2].due_date, Some(date(2026, 11, 9)));
        assert_eq!(tasks[3].due_date, Some(date(2026, 11, 20)));
        assert_eq!(tasks[4].due_date, None);
        assert_eq!(tasks[4].due.as_deref(), Some("whenever"));

        let today = date(2026, 11, 10);
        assert!(tasks[0].is_overdue(today));
        assert_eq!(due_bucket(&tasks[0], today), DueBucket::Overdue);
        assert_eq!(due_bucket(&tasks[1], today), DueBucket::ThisWeek);
        assert_eq!(due_bucket(&tasks[3], today), DueBucket::Later);
        assert_eq!(due_bucket(&tasks[4], today), DueBucket::NoDate);
        assert_eq!(due_phrase(&tasks[4], today), None);

        let groups = group_tasks(&tasks, &TaskFilter::default(), TaskGrouping::Due, today);
        let no_date = groups
            .iter()
            .find(|g| g.kind == GroupKind::Due(DueBucket::NoDate))
            .unwrap();
        assert_eq!(no_date.rows, vec![4]);
    }

    #[test]
    fn weekday_resolution_crosses_month_and_year() {
        let meeting = meeting_on(date(2025, 12, 31), &["Friday"]);
        let tasks = built_tasks(&meeting, &Overrides::default());
        assert_eq!(tasks[0].due_date, Some(date(2026, 1, 2)));
    }

    #[test]
    fn user_due_edits_win_over_summary_weekdays() {
        let meeting = meeting_on(date(2026, 11, 6), &["Friday"]);
        let mut overrides = Overrides::default();
        overrides
            .tasks
            .entry(meeting.id.clone())
            .or_default()
            .insert(
                "0".into(),
                TaskOverride {
                    due: Some("2026-11-20".into()),
                    ..Default::default()
                },
            );
        let tasks = built_tasks(&meeting, &overrides);
        assert_eq!(tasks[0].due_date, Some(date(2026, 11, 20)));

        overrides
            .tasks
            .get_mut(&meeting.id)
            .unwrap()
            .get_mut("0")
            .unwrap()
            .due = Some(String::new());
        let tasks = built_tasks(&meeting, &overrides);
        assert_eq!(tasks[0].due_date, None);
        assert_eq!(tasks[0].due, None);
    }

    #[test]
    fn typed_weekdays_still_mean_the_next_one() {
        assert_eq!(
            parse_due("friday", date(2026, 11, 6)),
            Some(date(2026, 11, 13))
        );
    }
}

#[cfg(test)]
mod catalog_tests {
    use super::*;

    #[test]
    fn memory_diagnostic_error_keeps_healthy_tasks_and_projects() {
        let root = std::env::temp_dir().join(format!(
            "sidenote-catalog-{}",
            super::super::device::random_id().unwrap()
        ));
        let owner = "0123456789abcdef0123456789abcdef";
        let state = root.join("state").join(owner);
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(
            root.join("device.json"),
            serde_json::to_vec(&serde_json::json!({"id":owner,"name":"test-device"})).unwrap(),
        )
        .unwrap();
        std::fs::write(root.join("projects.json"), br#"{"projects":["Launch"]}"#).unwrap();
        let overrides = Overrides {
            manual: vec![ManualTask {
                id: "test-task".into(),
                task: "Healthy task".into(),
                project: Some("Launch".into()),
                ..Default::default()
            }],
            ..Default::default()
        };
        std::fs::write(
            root.join("task-overrides.json"),
            serde_json::to_vec(&overrides).unwrap(),
        )
        .unwrap();
        // A file where Memory's journal directory belongs forces an IO error for Memory only.
        let blocked = state.join(blake3::hash(b"memory/records.json").to_hex().as_str());
        std::fs::write(&blocked, b"retained").unwrap();
        let store = TaskStore::new(root.clone());
        let problems = store.catalog_problems();
        assert_eq!(
            problems,
            ["Could not read Memory data. It was kept for review."]
        );
        let projects = store.load_projects().unwrap();
        let mut catalog = projects.area_catalog().unwrap();
        catalog.problems.extend(problems);
        assert!(catalog.project(&projects, "Launch").is_some());
        let tasks = build_tasks(
            &[],
            &Pipeline::default(),
            &projects,
            &store.load_overrides().unwrap(),
            &HashMap::new(),
        );
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].task, "Healthy task");
        assert_eq!(std::fs::read(&blocked).unwrap(), b"retained");
        std::fs::remove_dir_all(root).unwrap();
    }

    fn store_with_device(root: &Path) -> TaskStore {
        let owner = "0123456789abcdef0123456789abcdef";
        std::fs::write(
            root.join("device.json"),
            serde_json::to_vec(&serde_json::json!({"id": owner, "name": "test-device"})).unwrap(),
        )
        .unwrap();
        TaskStore::new(root.to_path_buf())
    }

    #[test]
    fn add_project_refuses_unsorted_and_lookalikes_without_writing() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_with_device(dir.path());

        for candidate in [
            "Unsorted",
            "  Unsorted  ",
            "unsorted",
            "UNSORTED",
            "Unsorted!",
            "Unsorteds",
        ] {
            let error = store.add_project(candidate).unwrap_err();
            assert_eq!(
                crate::core::validation_message(&error),
                Some("Unsorted is used for work without a project. Choose another name.")
            );
        }
        assert!(!dir.path().join("projects.json").exists());
        assert!(!dir.path().join("state").exists());
        assert!(store.load_projects().unwrap().projects.is_empty());

        let saved = store.add_project("Apollo").unwrap();
        assert_eq!(project_names(&saved, &[]), ["Apollo"]);
        let saved = store.add_project("Unsorted notes").unwrap();
        assert_eq!(project_names(&saved, &[]), ["Apollo", "Unsorted notes"]);
    }

    #[test]
    fn rename_project_refuses_unsorted_and_lookalikes_without_writing() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_with_device(dir.path());
        store.add_project("Apollo").unwrap();

        for candidate in [
            "Unsorted",
            "  Unsorted  ",
            "unsorted",
            "UNSORTED",
            "Unsorted!",
        ] {
            let error = store.rename_project("Apollo", candidate).unwrap_err();
            assert_eq!(
                crate::core::validation_message(&error),
                Some("Unsorted is used for work without a project. Choose another name.")
            );
        }
        let unchanged = store.load_projects().unwrap();
        assert_eq!(project_names(&unchanged, &[]), ["Apollo"]);
        assert!(unchanged.aliases.is_empty());

        let legacy_dir = tempfile::tempdir().unwrap();
        let legacy_store = store_with_device(legacy_dir.path());
        std::fs::write(
            legacy_dir.path().join("projects.json"),
            br#"{"projects":["unsorted"]}"#,
        )
        .unwrap();
        let renamed = legacy_store.rename_project("unsorted", "Ops").unwrap();
        assert_eq!(project_names(&renamed, &[]), ["Ops"]);
        assert_eq!(renamed.resolve(UNSORTED), UNSORTED);
        assert_eq!(renamed.resolve("unsorted"), "Ops");
    }

    #[test]
    fn saved_unsorted_entry_from_older_data_loads_without_error() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_with_device(dir.path());
        std::fs::write(
            dir.path().join("projects.json"),
            br#"{"projects":["Unsorted","Apollo"]}"#,
        )
        .unwrap();

        let loaded = store.load_projects().unwrap();
        let catalog = loaded.area_catalog().unwrap();
        assert!(catalog.problems.is_empty());
        assert_eq!(project_names(&loaded, &[]), ["Apollo"]);
    }

    fn sample_meeting(id: &str, title: &str, todos: &[&str]) -> Meeting {
        Meeting {
            folder: Default::default(),
            device: None,
            source_device_id: None,
            id: id.into(),
            title: title.into(),
            diary_title: title.into(),
            summary: super::super::Summary {
                title: title.into(),
                todo: todos
                    .iter()
                    .enumerate()
                    .map(|(i, text)| super::super::Todo {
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
    fn unsorted_placeholder_never_resolves_to_lookalike_project_or_alias() {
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
            let dir = tempfile::tempdir().unwrap();
            let store = store_with_device(dir.path());
            std::fs::write(dir.path().join("projects.json"), raw).unwrap();
            let loaded = store.load_projects().unwrap();
            let catalog = loaded.area_catalog().unwrap();

            assert_eq!(loaded.resolve(UNSORTED), UNSORTED);
            assert_eq!(loaded.resolve("  Unsorted  "), UNSORTED);
            assert!(loaded.matches(UNSORTED).is_empty());
            assert_eq!(loaded.choose_existing(UNSORTED), None);
            assert!(catalog.project(&loaded, UNSORTED).is_none());
            assert_eq!(project_names(&loaded, &[]), [expected_name]);
            assert_eq!(loaded.resolve(saved_name), expected_name);

            let free = sample_meeting(
                "1800000000001-1",
                "Lantern sync",
                &["Draft notes", "Send recap"],
            );
            let assigned = sample_meeting("1800000000002-2", "Harbor review", &["Check dates"]);
            let mut overrides = Overrides {
                manual: vec![
                    ManualTask {
                        id: "m-free".into(),
                        task: "Unassigned manual".into(),
                        ..Default::default()
                    },
                    ManualTask {
                        id: "m-explicit".into(),
                        task: "Explicit manual".into(),
                        project: Some(saved_name.into()),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            };
            overrides
                .tasks
                .entry(assigned.id.clone())
                .or_default()
                .insert(
                    "0".into(),
                    TaskOverride {
                        project: Some(saved_name.into()),
                        assignment: Some(super::super::areas::ProjectChoice {
                            project: saved_name.into(),
                            revision: "rev-1".into(),
                        }),
                        task: Some("Check dates".into()),
                        ..Default::default()
                    },
                );

            let meetings = vec![free.clone(), assigned.clone()];
            let tasks = build_tasks(
                &meetings,
                &Pipeline::default(),
                &loaded,
                &overrides,
                &HashMap::new(),
            );
            assert_eq!(
                tasks
                    .iter()
                    .find(|t| t.stable_id == "m-free")
                    .unwrap()
                    .project,
                UNSORTED
            );
            assert_eq!(
                tasks
                    .iter()
                    .find(|t| t.stable_id == "m-explicit")
                    .unwrap()
                    .project,
                expected_name
            );
            assert!(
                tasks
                    .iter()
                    .filter(|t| t.meeting_id == free.id)
                    .all(|t| t.project == UNSORTED && t.area_id.is_none())
            );
            assert_eq!(
                tasks
                    .iter()
                    .find(|t| t.meeting_id == assigned.id)
                    .unwrap()
                    .project,
                expected_name
            );

            let free_tasks = build_tasks(
                std::slice::from_ref(&free),
                &Pipeline::default(),
                &loaded,
                &Overrides::default(),
                &HashMap::new(),
            );
            let activity = super::super::areas::activity(
                &loaded,
                std::slice::from_ref(&free),
                &Pipeline::default(),
                &free_tasks,
                &BTreeSet::new(),
                chrono::Utc::now(),
            )
            .unwrap();
            assert!(activity.projects.is_empty());
            assert!(activity.meetings.is_empty());
        }

        let dir = tempfile::tempdir().unwrap();
        let store = store_with_device(dir.path());
        std::fs::write(
            dir.path().join("projects.json"),
            br#"{"projects":["Ops"],"aliases":{"Unsorted":"Ops"}}"#,
        )
        .unwrap();
        let legacy = store.load_projects().unwrap();
        assert_eq!(legacy.resolve(UNSORTED), UNSORTED);
        assert!(legacy.matches(UNSORTED).is_empty());
        assert_eq!(legacy.choose_existing(UNSORTED), None);
        assert!(
            legacy
                .area_catalog()
                .unwrap()
                .project(&legacy, UNSORTED)
                .is_none()
        );
    }

    #[test]
    fn ordinary_projects_still_match_ignoring_case_and_punctuation() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_with_device(dir.path());
        store.add_project("Apollo Launch").unwrap();
        store.add_project("Harbor-Ops").unwrap();
        let saved = store.rename_project("Harbor-Ops", "Cedar Bay").unwrap();

        assert_eq!(saved.matches("apollo launch"), ["Apollo Launch"]);
        assert_eq!(saved.matches("APOLLO, LAUNCH!"), ["Apollo Launch"]);
        assert_eq!(saved.resolve("apollo-launch!"), "Apollo Launch");
        assert_eq!(
            saved.choose_existing("APOLLO LAUNCH").as_deref(),
            Some("Apollo Launch")
        );
        assert_eq!(saved.matches("harbor ops!"), ["Cedar Bay"]);
        assert_eq!(saved.resolve("HARBOR OPS"), "Cedar Bay");
    }

    #[test]
    fn renamed_unsorted_project_recovers_old_name_work_and_leaves_unassigned_out() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_with_device(dir.path());
        let apollo_id = super::super::areas::project_id("Apollo");
        let m_apollo = "1800000000001-1";
        let m_plain = "1800000000002-2";
        let m_free = "1800000000003-3";
        let assign_apollo = format!("assignment:{}", super::super::areas::meeting_key(m_apollo));
        let assign_plain = format!("assignment:{}", super::super::areas::meeting_key(m_plain));
        std::fs::write(
            dir.path().join("projects.json"),
            serde_json::json!({
                "projects": ["Apollo", "Unsorted"],
                "aliases": { "Apollo": "Unsorted" },
                "meeting_projects": {
                    m_apollo: "Apollo",
                    m_plain: "Unsorted"
                },
                "area-identity:Apollo": apollo_id,
                "area-identity:Unsorted": apollo_id,
                assign_apollo: {
                    "project": "Apollo",
                    "revision": "rev-m1"
                },
                assign_plain: {
                    "project": "Unsorted",
                    "revision": "rev-m2"
                }
            })
            .to_string(),
        )
        .unwrap();
        let mut overrides = Overrides {
            manual: vec![
                ManualTask {
                    id: "m-apollo".into(),
                    task: "Old Apollo manual".into(),
                    project: Some("Apollo".into()),
                    ..Default::default()
                },
                ManualTask {
                    id: "m-none".into(),
                    task: "No project manual".into(),
                    ..Default::default()
                },
                ManualTask {
                    id: "m-unsorted".into(),
                    task: "Ambiguous manual".into(),
                    project: Some(UNSORTED.into()),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        overrides.tasks.entry(m_apollo.into()).or_default().insert(
            "0".into(),
            TaskOverride {
                project: Some("Apollo".into()),
                assignment: Some(super::super::areas::ProjectChoice {
                    project: "Apollo".into(),
                    revision: "rev-t0".into(),
                }),
                task: Some("Send launch notes".into()),
                ..Default::default()
            },
        );
        overrides.tasks.entry(m_plain.into()).or_default().insert(
            "0".into(),
            TaskOverride {
                project: Some(UNSORTED.into()),
                assignment: Some(super::super::areas::ProjectChoice {
                    project: UNSORTED.into(),
                    revision: "rev-t1".into(),
                }),
                task: Some("Check backlog".into()),
                ..Default::default()
            },
        );
        std::fs::write(
            dir.path().join("task-overrides.json"),
            serde_json::to_vec(&overrides).unwrap(),
        )
        .unwrap();

        let loaded = store.load_projects().unwrap();
        assert!(!dir.path().join("state").exists());
        assert_eq!(project_names(&loaded, &[]), ["Apollo"]);
        assert!(loaded.aliases.is_empty());
        assert!(!loaded.projects.iter().any(|p| p == UNSORTED));
        assert!(!loaded.other.contains_key("area-identity:Unsorted"));
        assert_eq!(
            loaded
                .other
                .get("area-identity:Apollo")
                .and_then(Value::as_str),
            Some(apollo_id.as_str())
        );
        assert_eq!(loaded.resolve("Apollo"), "Apollo");
        assert_eq!(loaded.resolve(UNSORTED), UNSORTED);

        let catalog = loaded.area_catalog().unwrap();
        assert!(catalog.problems.is_empty());
        assert_eq!(
            catalog.project(&loaded, "Apollo").map(|p| p.id.as_str()),
            Some(apollo_id.as_str())
        );

        let meetings = vec![
            sample_meeting(m_apollo, "Harbor review", &["Send launch notes"]),
            sample_meeting(m_plain, "Triage sync", &["Check backlog"]),
            sample_meeting(m_free, "Lantern check", &["Review notes"]),
        ];
        let tasks = build_tasks(
            &meetings,
            &Pipeline::default(),
            &loaded,
            &store.load_overrides().unwrap(),
            &HashMap::new(),
        );
        assert_eq!(
            tasks
                .iter()
                .find(|t| t.meeting_id == m_apollo)
                .unwrap()
                .project,
            "Apollo"
        );
        assert_eq!(
            tasks
                .iter()
                .find(|t| t.stable_id == "m-apollo")
                .unwrap()
                .project,
            "Apollo"
        );
        assert_eq!(
            tasks
                .iter()
                .find(|t| t.meeting_id == m_plain)
                .unwrap()
                .project,
            UNSORTED
        );
        assert_eq!(
            tasks
                .iter()
                .find(|t| t.meeting_id == m_free)
                .unwrap()
                .project,
            UNSORTED
        );
        assert_eq!(
            tasks
                .iter()
                .find(|t| t.stable_id == "m-none")
                .unwrap()
                .project,
            UNSORTED
        );
        assert_eq!(
            tasks
                .iter()
                .find(|t| t.stable_id == "m-unsorted")
                .unwrap()
                .project,
            UNSORTED
        );

        let mut twice = loaded.clone();
        twice.repair_unsorted_project();
        assert_eq!(twice, loaded);

        let linked = store.assign_meeting(m_free, "Apollo").unwrap();
        assert_eq!(project_names(&linked, &[]), ["Apollo"]);
        assert_eq!(
            linked.meeting_projects.get(m_free).map(String::as_str),
            Some("Apollo")
        );
        let raw_after: Projects =
            super::super::sync_state::load(dir.path(), "projects.json").unwrap();
        assert!(raw_after.aliases.is_empty());
        assert!(!raw_after.projects.iter().any(|p| p == UNSORTED));
        assert!(!raw_after.other.contains_key("area-identity:Unsorted"));
    }

    #[test]
    fn unsorted_record_repair_handles_no_alias_taken_old_name_multiple_aliases_and_healthy_files() {
        assert!(!is_reserved_project_name(REPAIRED_UNSORTED_PROJECT));

        let no_alias_dir = tempfile::tempdir().unwrap();
        let no_alias_store = store_with_device(no_alias_dir.path());
        std::fs::write(
            no_alias_dir.path().join("projects.json"),
            serde_json::json!({
                "projects": ["Unsorted"],
                "area-identity:Unsorted": "project-legacy-u",
                "area-project:project-legacy-u": {
                    "schema_version": 1,
                    "id": "project-legacy-u",
                    "name": "Unsorted",
                    "area_id": null,
                    "status": "active",
                    "converted_to": null
                }
            })
            .to_string(),
        )
        .unwrap();
        let repaired = no_alias_store.load_projects().unwrap();
        assert_eq!(project_names(&repaired, &[]), [REPAIRED_UNSORTED_PROJECT]);
        assert!(!repaired.other.contains_key("area-identity:Unsorted"));
        assert_eq!(
            repaired
                .other
                .get(&format!("area-identity:{REPAIRED_UNSORTED_PROJECT}"))
                .and_then(Value::as_str),
            Some("project-legacy-u")
        );
        let catalog = repaired.area_catalog().unwrap();
        assert!(catalog.problems.is_empty());
        assert_eq!(
            catalog
                .projects
                .get("project-legacy-u")
                .map(|p| p.name.as_str()),
            Some(REPAIRED_UNSORTED_PROJECT)
        );
        let linked = no_alias_store
            .assign_meeting("1800000000010-1", REPAIRED_UNSORTED_PROJECT)
            .unwrap();
        assert_eq!(
            linked
                .meeting_projects
                .get("1800000000010-1")
                .map(String::as_str),
            Some(REPAIRED_UNSORTED_PROJECT)
        );

        let taken_dir = tempfile::tempdir().unwrap();
        let taken_store = store_with_device(taken_dir.path());
        std::fs::write(
            taken_dir.path().join("projects.json"),
            serde_json::json!({
                "projects": ["Apollo", "apollo", "Unsorted"],
                "aliases": { "Apollo": "Unsorted" },
                "meeting_projects": { "1800000000011-1": "Apollo" },
                "area-identity:apollo": "project-real-apollo",
                "area-identity:Unsorted": "project-broken-apollo"
            })
            .to_string(),
        )
        .unwrap();
        let taken = taken_store.load_projects().unwrap();
        assert_eq!(
            project_names(&taken, &[]),
            ["apollo", REPAIRED_UNSORTED_PROJECT]
        );
        assert_eq!(
            taken.aliases.get("Apollo").map(String::as_str),
            Some(REPAIRED_UNSORTED_PROJECT)
        );
        assert_eq!(taken.resolve("Apollo"), REPAIRED_UNSORTED_PROJECT);
        assert_eq!(taken.resolve("apollo"), "apollo");
        assert!(taken.area_catalog().unwrap().problems.is_empty());

        let two_aliases_dir = tempfile::tempdir().unwrap();
        let two_aliases_store = store_with_device(two_aliases_dir.path());
        std::fs::write(
            two_aliases_dir.path().join("projects.json"),
            serde_json::json!({
                "projects": ["Boreal", "Apollo", "Unsorted"],
                "aliases": { "Boreal": "Unsorted", "Apollo": "Unsorted" },
                "meeting_projects": {
                    "1800000000012-1": "Apollo",
                    "1800000000013-1": "Boreal"
                },
                "merges": {
                    "Boreal": {
                        "id": "m-1",
                        "into": "Unsorted",
                        "active": true,
                        "backup": "m-1/backup.json",
                        "checksum": "abc",
                        "previous": null
                    }
                },
                "area-identity:Unsorted": "project-shared"
            })
            .to_string(),
        )
        .unwrap();
        let first_device = two_aliases_store.load_projects().unwrap();
        let second_device = two_aliases_store.load_projects().unwrap();
        assert_eq!(first_device, second_device);
        assert_eq!(project_names(&first_device, &[]), ["Apollo"]);
        assert_eq!(
            first_device.aliases.get("Boreal").map(String::as_str),
            Some("Apollo")
        );
        assert!(!first_device.aliases.contains_key("Apollo"));
        assert_eq!(
            first_device.merges.get("Boreal").map(|m| m.into.as_str()),
            Some("Apollo")
        );
        assert_eq!(first_device.resolve("Boreal"), "Apollo");
        assert_eq!(first_device.resolve("Apollo"), "Apollo");
        assert!(first_device.area_catalog().unwrap().problems.is_empty());

        for (from, aliases, expected) in [
            (
                "Apollo",
                serde_json::json!({ "Apollo": "Unsorted", "Boreal": "Unsorted" }),
                "Boreal",
            ),
            (
                "Apollo",
                serde_json::json!({ "Apollo": "Unsorted" }),
                REPAIRED_UNSORTED_PROJECT,
            ),
            (
                REPAIRED_UNSORTED_PROJECT,
                serde_json::json!({ "Unsorted (project)": "Unsorted" }),
                "Unsorted (project 2)",
            ),
        ] {
            let mut merged: Projects = serde_json::from_value(serde_json::json!({
                "projects": [from, "Unsorted"],
                "aliases": aliases,
                "merges": {
                    from: {
                        "id": "m-2",
                        "into": "Unsorted",
                        "active": true,
                        "backup": "m-2/backup.json",
                        "checksum": "abc",
                        "previous": null
                    }
                }
            }))
            .unwrap();
            merged.repair_unsorted_project();
            assert_eq!(merged.merges[from].into, expected);
            assert_eq!(merged.aliases.get(from).map(String::as_str), Some(expected));
            assert_eq!(merged.resolve(from), expected);
            assert_eq!(merged.resolve(expected), expected);
        }

        let healthy_dir = tempfile::tempdir().unwrap();
        let healthy_store = store_with_device(healthy_dir.path());
        std::fs::write(
            healthy_dir.path().join("projects.json"),
            serde_json::json!({
                "projects": ["Apollo", "Boreal"],
                "aliases": { "Legacy": "Apollo" },
                "meeting_projects": { "1800000000014-1": "Apollo", "1800000000015-1": "Unsorted" }
            })
            .to_string(),
        )
        .unwrap();
        let raw_healthy: Projects =
            super::super::sync_state::load(healthy_dir.path(), "projects.json").unwrap();
        let loaded_healthy = healthy_store.load_projects().unwrap();
        assert_eq!(loaded_healthy, raw_healthy);
        let mut after_second = loaded_healthy.clone();
        after_second.repair_unsorted_project();
        assert_eq!(after_second, raw_healthy);
    }
}
