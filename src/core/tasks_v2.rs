//! Tasks v2 resolution and edits. Source summaries remain owned by the notes engine.
use super::{
    Overrides, Subtask, TaskItem, TaskOverride, TaskStore, Todo, WaitingOn, memory::MemorySource,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io};

pub fn needs_task_redo(meeting: &super::Meeting) -> bool {
    meeting.device.is_none()
        && (!meeting.summary.title.trim().is_empty() || !meeting.summary.todo.is_empty())
        && (meeting.summary.schema < 2
            || meeting
                .summary
                .todo
                .iter()
                .any(|t| t.id.is_empty() || t.title.is_empty()))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    #[default]
    Todo,
    Waiting,
    Review,
}
impl TaskStatus {
    pub fn parse(s: &str) -> Self {
        match s {
            "waiting" => Self::Waiting,
            "review" => Self::Review,
            _ => Self::Todo,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Todo => "To do",
            Self::Waiting => "Waiting on",
            Self::Review => "In review",
        }
    }
}
impl TaskItem {
    pub fn status_label(&self) -> &'static str {
        if self.done {
            "Done"
        } else {
            self.status.label()
        }
    }
    pub fn progress(&self) -> String {
        format!(
            "{}/{}",
            self.subtasks.iter().filter(|s| s.done).count(),
            self.subtasks.len()
        )
    }
}
pub const MANUAL_PICTURE_SOURCE: &str = "picture_source";

pub fn set_manual_picture_source(task: &mut super::ManualTask, source: &MemorySource) {
    if source.annotation_ref().is_some() {
        task.other.insert(
            MANUAL_PICTURE_SOURCE.into(),
            serde_json::Value::String(source.reference().into()),
        );
    }
}

pub fn manual_picture_source(task: &super::ManualTask) -> Option<MemorySource> {
    let path = task.other.get(MANUAL_PICTURE_SOURCE)?.as_str()?;
    let source = MemorySource::Kb {
        path: path.into(),
        revision: None,
    };
    source.annotation_ref().is_some().then_some(source)
}

pub fn task_tick_key(id: &str) -> String {
    format!("task:{id}")
}
pub fn subtask_tick_key(parent: &str, id: &str) -> String {
    // Length delimiters keep user and agent ids from aliasing each other.
    format!("sub:{}:{parent}:{}:{id}", parent.len(), id.len())
}
pub fn task_override_key(meeting: &str, id: &str, text: &str, index: usize) -> String {
    if !id.is_empty() {
        return format!("id:{id}");
    }
    // Old summaries lack ids. A guarded compatibility id keeps new edits out of numeric slots.
    let value = serde_json::json!([meeting, text, index]).to_string();
    format!("id:legacy-{}", blake3::hash(value.as_bytes()).to_hex())
}

impl Overrides {
    pub fn match_task(
        &self,
        meeting: &str,
        id: &str,
        text: &str,
        index: usize,
    ) -> Option<&TaskOverride> {
        let entries = self.tasks.get(meeting)?;
        let guarded = |o: &&TaskOverride| o.task.as_deref() == Some(text);
        if let Some(o) = entries
            .get(&task_override_key(meeting, id, text, index))
            .filter(guarded)
        {
            return Some(o);
        }
        entries
            .get(&index.to_string())
            .filter(|o| o.task.as_deref().is_none_or(|t| t == text))
            .or_else(|| entries.values().find(|o| o.task.as_deref() == Some(text)))
    }
}
pub fn effective_subtasks(todo: &Todo, edit: Option<&TaskOverride>) -> Vec<Subtask> {
    let mut out = todo.subtasks.clone();
    if let Some(edit) = edit {
        for sub in &edit.added_subtasks {
            if !out.iter().any(|s| s.id == sub.id) {
                out.push(sub.clone());
            }
        }
        for sub in &mut out {
            let key = subtask_tick_key(&todo.id, &sub.id);
            if let Some(done) = edit.subtask_ticks.get(&key) {
                sub.done = *done;
            }
        }
    }
    out
}
pub fn resolve_waiting(tasks: &mut [TaskItem]) {
    let linked: BTreeMap<_, _> = tasks
        .iter()
        .filter(|t| !t.stable_id.is_empty())
        .map(|t| {
            (
                (t.meeting_id.clone(), t.stable_id.clone()),
                (t.done, t.title.clone()),
            )
        })
        .collect();
    for task in tasks {
        if task.status != TaskStatus::Waiting {
            continue;
        }
        if let Some(wait) = &task.waiting_on {
            let target = wait
                .task_id
                .as_ref()
                .and_then(|id| linked.get(&(task.meeting_id.clone(), id.clone())));
            task.waiting_label = target
                .map(|(_, title)| title.clone())
                .or_else(|| wait.text.clone())
                .or_else(|| {
                    wait.task_id
                        .as_ref()
                        .map(|_| "Task no longer in this meeting".into())
                });
            if task.status == TaskStatus::Waiting && target.is_some_and(|(done, _)| *done) {
                task.status = TaskStatus::Todo;
                task.waiting_label = None;
            }
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Teams {
    pub teams: Vec<Team>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Team {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    pub name: String,
    pub members: Vec<String>,
    /// Alias spelling to member name.
    pub aliases: BTreeMap<String, String>,
}
fn name(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}
enum OwnerLookup<'a> {
    Missing,
    Unique(&'a str),
    Ambiguous,
}
impl Teams {
    pub fn resolve(&self, owner: Option<&str>, suggested: Option<&str>) -> String {
        self.resolve_team(owner, suggested)
            .map(|team| team.name.clone())
            .unwrap_or_else(|| "No team".into())
    }

    pub(super) fn resolve_team(
        &self,
        owner: Option<&str>,
        suggested: Option<&str>,
    ) -> Option<&Team> {
        let owner = owner.filter(|owner| !super::speakers::is_number_label(owner));
        if let Some(owner) = owner.map(name).filter(|n| !n.is_empty()) {
            let matches: Vec<_> = self
                .teams
                .iter()
                .filter(|t| {
                    t.members.iter().any(|m| name(m) == owner)
                        || t.aliases.iter().any(|(a, m)| {
                            name(a) == owner
                                && t.members.iter().any(|member| name(member) == name(m))
                        })
                })
                .collect();
            if matches.len() == 1 {
                return Some(matches[0]);
            }
        }
        suggested.and_then(|s| self.teams.iter().find(|t| name(&t.name) == name(s)))
    }
    /// A number label such as "Speaker 1" is a different voice in every meeting, so it stands
    /// for nobody, even as an alias.
    fn owner_lookup<'a>(&'a self, owner: &str) -> OwnerLookup<'a> {
        if super::speakers::is_number_label(owner) {
            return OwnerLookup::Ambiguous;
        }
        let owner_key = name(owner);
        let mut first = None;
        let mut ambiguous = false;
        for team in &self.teams {
            for member in &team.members {
                let member_key = name(member);
                let aliased = team
                    .aliases
                    .iter()
                    .any(|(alias, target)| name(alias) == owner_key && name(target) == member_key);
                if member_key != owner_key && !aliased {
                    continue;
                }
                match first {
                    Some(found) if name(found) != member_key => ambiguous = true,
                    Some(_) => {}
                    None => first = Some(member),
                }
            }
        }
        if ambiguous {
            OwnerLookup::Ambiguous
        } else if let Some(member) = first {
            OwnerLookup::Unique(member)
        } else {
            OwnerLookup::Missing
        }
    }
    pub fn owner_name(&self, owner: &str) -> String {
        match self.owner_lookup(owner) {
            OwnerLookup::Unique(member) => member.to_owned(),
            _ => owner.to_owned(),
        }
    }
    pub(crate) fn owner_name_with_fallback<'a>(
        &self,
        owner: &str,
        fallback: impl FnOnce(&str) -> Option<&'a str>,
    ) -> String {
        match self.owner_lookup(owner) {
            OwnerLookup::Missing => match fallback(owner) {
                Some(resolved) => self.owner_name(resolved),
                None => owner.to_owned(),
            },
            OwnerLookup::Unique(member) => member.to_owned(),
            OwnerLookup::Ambiguous => owner.to_owned(),
        }
    }
    pub fn apply(&self, tasks: &mut [TaskItem]) {
        for t in tasks {
            if let Some(owner) = &t.owner {
                t.owner = Some(self.owner_name(owner));
            }
            t.team = self.resolve(t.owner.as_deref(), Some(&t.team));
            if let Some(owner) = &t.owner
                && !super::speakers::is_number_label(owner)
                && let Some(team) = self.teams.iter().find(|team| team.name == t.team)
                && let Some(member) = team
                    .members
                    .iter()
                    .find(|m| name(m) == name(owner))
                    .or_else(|| {
                        team.aliases
                            .iter()
                            .find(|(a, _)| name(a) == name(owner))
                            .and_then(|(_, m)| {
                                team.members.iter().find(|member| name(member) == name(m))
                            })
                    })
            {
                t.owner = Some(member.clone());
            }
        }
    }
}
#[derive(Clone, Debug)]
pub enum TaskV2Edit {
    Title(String),
    Description(String),
    Reset,
    Status(TaskStatus, Option<WaitingOn>),
    SubtaskTick { key: String, done: bool },
    AddSubtask(String),
}
impl TaskStore {
    pub fn edit_team(
        &self,
        original: Option<&Team>,
        replacement: Option<&Team>,
    ) -> io::Result<Teams> {
        let mut teams = self.load_teams()?;
        let before = serde_json::to_value(&teams)?;
        if let Some(original) = original {
            let index = teams
                .teams
                .iter()
                .position(|t| {
                    if original.id.is_empty() {
                        name(&t.name) == name(&original.name)
                    } else {
                        t.id == original.id
                    }
                })
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        "This team was removed. Cancel and open it again.",
                    )
                })?;
            if teams.teams[index] != *original {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "This team changed. Cancel and open it again.",
                ));
            }
            if let Some(replacement) = replacement {
                let mut replacement = replacement.clone();
                replacement.id = original.id.clone();
                teams.teams[index] = replacement;
            } else {
                teams.teams.remove(index);
            }
        } else if let Some(replacement) = replacement {
            teams.teams.push(replacement.clone());
        }
        if super::relay_preview::Settings::load(&self.root)?.enabled {
            super::relay_preview::shared::team_ids(&mut teams);
            validate_teams(&teams)?;
            super::relay_preview::shared::edit(
                &self.root,
                "teams.json",
                &before,
                &serde_json::to_value(&teams)?,
            )?;
        } else {
            self.save_teams(&teams)?;
        }
        Ok(teams)
    }
    pub fn load_teams(&self) -> io::Result<Teams> {
        let raw = self.folder_teams()?;
        serde_json::from_value(super::relay_preview::shared::load(
            &self.root,
            "teams.json",
            serde_json::to_value(raw)?,
        )?)
        .map_err(io::Error::from)
    }
    pub(crate) fn folder_teams(&self) -> io::Result<Teams> {
        let path = self.root.join("teams.json");
        match super::store_io::read_bounded(&path, super::file_reads::JOURNAL_MAX) {
            Ok(bytes) => {
                serde_json::from_slice(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes))
                    .map_err(io::Error::from)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Teams::default()),
            Err(e) => Err(e),
        }
    }
    pub fn save_teams(&self, teams: &Teams) -> io::Result<()> {
        validate_teams(teams)?;
        if super::relay_preview::Settings::load(&self.root)?.enabled {
            return Err(super::store_io::invalid(
                "Edit a team individually while relay preview is on",
            ));
        }
        super::store_io::write(&self.root.join("teams.json"), teams)
    }
    pub fn load_grouping(&self) -> io::Result<super::TaskGrouping> {
        match super::store_io::read_bounded(&self.root.join("local/task-grouping.json"), 4096) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::from),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(super::TaskGrouping::default()),
            Err(e) => Err(e),
        }
    }
    pub fn save_grouping(&self, by: super::TaskGrouping) -> io::Result<()> {
        super::store_io::write(&self.root.join("local/task-grouping.json"), &by)
    }
    pub fn edit_v2(
        &self,
        task: &TaskItem,
        source: &std::path::Path,
        edit: TaskV2Edit,
    ) -> io::Result<super::EditView<Overrides>> {
        if let TaskV2Edit::Title(title) = &edit
            && title.trim().is_empty()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "A task needs some text.",
            ));
        }
        if task.manual {
            let added_id = if matches!(edit, TaskV2Edit::AddSubtask(_)) {
                super::sync_state::new_id(&self.root)?
            } else {
                String::new()
            };
            return super::sync_state::update_merged(
                &self.root,
                "task-overrides.json",
                |o: &mut Overrides| {
                    let manual = o
                        .manual
                        .iter_mut()
                        .find(|m| m.id == task.stable_id)
                        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Task removed"))?;
                    match &edit {
                        TaskV2Edit::Title(title) => manual.title = Some(title.trim().into()),
                        TaskV2Edit::Description(description) => {
                            manual.description = Some(description.clone())
                        }
                        TaskV2Edit::Status(status, waiting) => {
                            manual.status = Some(*status);
                            manual.waiting_on = waiting.clone();
                        }
                        TaskV2Edit::SubtaskTick { key, done } => {
                            manual.subtask_ticks.insert(key.clone(), *done);
                        }
                        TaskV2Edit::AddSubtask(title) => {
                            let title = title.trim();
                            if title.is_empty() || title.chars().count() > 120 {
                                return Err(io::Error::new(
                                    io::ErrorKind::InvalidInput,
                                    "Use 1 to 120 characters",
                                ));
                            }
                            manual.subtasks.push(Subtask {
                                id: added_id.clone(),
                                title: title.into(),
                                done: false,
                            });
                        }
                        TaskV2Edit::Reset => {
                            manual.title = None;
                            manual.description = None;
                            manual.status = None;
                            manual.waiting_on = None;
                            manual.subtasks.clear();
                            manual.subtask_ticks.clear();
                        }
                    }
                    Ok(())
                },
            );
        }
        let (meeting, index, expected_id, expected_text) = (
            task.meeting_id.as_str(),
            task.index,
            task.stable_id.as_str(),
            task.task.as_str(),
        );
        let path = source.join("english-summary.json");
        let raw = super::file_reads::read(&path, super::file_reads::SUMMARY_MAX)?;
        let summary: super::Summary = serde_json::from_slice(&raw)?;
        let todo = summary
            .todo
            .iter()
            .find(|t| !expected_id.is_empty() && t.id == expected_id)
            .or_else(|| summary.todo.iter().find(|t| t.text() == expected_text))
            .filter(|t| t.text() == expected_text)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, super::live_edit::MOVED))?;
        let key = task_override_key(meeting, &todo.id, todo.text(), index);
        let added_id = if matches!(edit, TaskV2Edit::AddSubtask(_)) {
            super::sync_state::new_id(&self.root)?
        } else {
            String::new()
        };
        super::sync_state::update_merged_validated(
            &self.root,
            "task-overrides.json",
            |o: &mut Overrides| {
                let mut entry = o
                    .match_task(meeting, &todo.id, todo.text(), index)
                    .cloned()
                    .unwrap_or_default();
                entry.task = Some(todo.text().into());
                if matches!(edit, TaskV2Edit::Reset) {
                    if let Some(entries) = o.tasks.get_mut(meeting) {
                        let unique = summary
                            .todo
                            .iter()
                            .filter(|t| t.text() == todo.text())
                            .count()
                            == 1;
                        entries.retain(|k, v| {
                            k != &key
                                && !(v.task.as_deref() == Some(todo.text())
                                    && (unique || k == &index.to_string()))
                        });
                    }
                    return Ok(());
                }
                match &edit {
                    TaskV2Edit::Title(title) => entry.title = Some(title.trim().into()),
                    TaskV2Edit::Description(description) => {
                        entry.description = Some(description.clone())
                    }
                    TaskV2Edit::Reset => unreachable!(),
                    TaskV2Edit::Status(status, waiting) => {
                        entry.status = Some(*status);
                        entry.waiting_on = waiting.clone();
                    }
                    TaskV2Edit::SubtaskTick { key, done } => {
                        entry.subtask_ticks.insert(key.clone(), *done);
                    }
                    TaskV2Edit::AddSubtask(title) => {
                        let title = title.trim();
                        if title.is_empty() || title.chars().count() > 120 {
                            return Err(io::Error::new(
                                io::ErrorKind::InvalidInput,
                                "Use 1 to 120 characters",
                            ));
                        }
                        entry.added_subtasks.push(Subtask {
                            id: added_id.clone(),
                            title: title.into(),
                            done: false,
                        });
                    }
                }
                o.tasks
                    .entry(meeting.into())
                    .or_default()
                    .insert(key.clone(), entry);
                Ok(())
            },
            || {
                if super::file_reads::read(&path, super::file_reads::SUMMARY_MAX)? != raw {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        super::live_edit::MOVED,
                    ));
                }
                Ok(())
            },
        )
    }
}

pub fn todo_done(todo: &Todo, checked: Option<&std::collections::BTreeSet<String>>) -> bool {
    let has = |key: &str| checked.is_some_and(|c| c.contains(key));
    has(todo.text())
        || (!todo.id.is_empty() && has(&task_tick_key(&todo.id)))
        || (todo.status == "done" && !has(&format!("open:{}", todo.id)))
}
impl super::StateStore {
    pub fn set_task_tick_view(
        &self,
        meeting: &str,
        text: &str,
        stable: &str,
        on: bool,
    ) -> io::Result<super::EditView<super::Saved>> {
        if stable.is_empty() {
            return self.set_tick_view(meeting, text, on);
        }
        // Validate the meeting through the existing tick API before the merged write.
        if !meeting.split_once('-').is_some_and(|(a, b)| {
            !a.is_empty() && !b.is_empty() && a.bytes().chain(b.bytes()).all(|c| c.is_ascii_digit())
        }) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid meeting id",
            ));
        }
        super::sync_state::update_merged(
            &self.root,
            &format!("{meeting}.json"),
            |s: &mut super::Saved| {
                for key in [text.to_string(), task_tick_key(stable)] {
                    if on {
                        s.checked.insert(key);
                    } else {
                        s.checked.remove(&key);
                    }
                }
                if on {
                    s.checked.remove(&format!("open:{stable}"));
                } else {
                    s.checked.insert(format!("open:{stable}"));
                }
                Ok(())
            },
        )
    }
}

/// Match redo identities before comparing text. Ambiguous text never transfers an edit.
pub fn redo_matches(old: &[Todo], new: &[Todo]) -> Vec<Option<usize>> {
    let mut used = std::collections::BTreeSet::new();
    new.iter()
        .map(|next| {
            let exact = old
                .iter()
                .position(|t| !next.id.is_empty() && t.id == next.id);
            let text: Vec<_> = old
                .iter()
                .enumerate()
                .filter(|(_, t)| t.text() == next.text())
                .map(|(i, _)| i)
                .collect();
            let matched = exact.or_else(|| (text.len() == 1).then(|| text[0]));
            matched.filter(|i| used.insert(*i))
        })
        .collect()
}
impl TaskStore {
    pub fn preserve_redo(&self, meeting: &str, old: &[Todo], new: &[Todo]) -> io::Result<()> {
        let matches = redo_matches(old, new);
        let ids: BTreeMap<_, _> = new
            .iter()
            .zip(&matches)
            .filter_map(|(next, matched)| matched.map(|i| (old[i].id.clone(), next.id.clone())))
            .filter(|(id, _)| !id.is_empty())
            .collect();
        self.update_overrides(|overrides| {
            let before = overrides.clone();
            for (next, matched) in new.iter().zip(&matches) {
                let Some(i) = matched else { continue };
                if let Some(mut edit) = before
                    .match_task(meeting, &old[*i].id, old[*i].text(), *i)
                    .cloned()
                {
                    edit.task = Some(next.text().into());
                    if let Some(waiting) = edit.waiting_on.as_mut()
                        && let Some(id) = waiting.task_id.as_mut()
                        && let Some(next) = ids.get(id)
                    {
                        *id = next.clone();
                    }
                    for sub in &next.subtasks {
                        if let Some(previous) = old[*i]
                            .subtasks
                            .iter()
                            .find(|s| s.id == sub.id)
                            .or_else(|| old[*i].subtasks.iter().find(|s| s.title == sub.title))
                            && let Some(done) = edit
                                .subtask_ticks
                                .get(&subtask_tick_key(&old[*i].id, &previous.id))
                                .copied()
                        {
                            edit.subtask_ticks
                                .insert(subtask_tick_key(&next.id, &sub.id), done);
                        }
                    }
                    // Added sub-tasks carry user ids and also need their parent key remapped.
                    for sub in &edit.added_subtasks {
                        if let Some(done) = edit
                            .subtask_ticks
                            .get(&subtask_tick_key(&old[*i].id, &sub.id))
                            .copied()
                        {
                            edit.subtask_ticks
                                .insert(subtask_tick_key(&next.id, &sub.id), done);
                        }
                    }
                    overrides
                        .tasks
                        .entry(meeting.into())
                        .or_default()
                        .insert(format!("id:{}", next.id), edit);
                }
            }
        })?;
        let store = super::StateStore::new(self.root.clone());
        let before = store.load(meeting)?;
        store.update(meeting, |saved| {
            for (next, matched) in new.iter().zip(&matches) {
                let Some(i) = matched else { continue };
                if todo_done(&old[*i], Some(&before.checked)) {
                    saved.checked.insert(next.text().into());
                    saved.checked.insert(task_tick_key(&next.id));
                } else if before.checked.contains(&format!("open:{}", old[*i].id)) {
                    saved.checked.insert(format!("open:{}", next.id));
                }
            }
        })?;
        Ok(())
    }
}

fn validate_teams(teams: &Teams) -> io::Result<()> {
    let mut seen = std::collections::BTreeSet::new();
    if teams
        .teams
        .iter()
        .any(|t| t.name.trim().is_empty() || !seen.insert(name(&t.name)))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Use a different name for each team",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{self, TaskGrouping};
    use serde_json::json;
    use std::{
        collections::HashMap,
        fs,
        sync::atomic::{AtomicUsize, Ordering},
    };
    static NEXT: AtomicUsize = AtomicUsize::new(0);

    #[test]
    fn people_resolved_team_distinguishes_no_team_name_from_no_match() {
        let team = Team {
            name: "No team".into(),
            members: vec!["Ellis Vale".into()],
            ..Team::default()
        };
        let teams = Teams { teams: vec![team] };
        assert_eq!(
            teams.resolve_team(Some("Ellis Vale"), None),
            teams.teams.first()
        );
        assert_eq!(teams.resolve_team(Some("Unknown Member"), None), None);
        assert_eq!(teams.resolve(Some("Ellis Vale"), None), "No team");
        assert_eq!(teams.resolve(Some("Unknown Member"), None), "No team");
    }

    struct Fixture {
        root: std::path::PathBuf,
        meeting: core::Meeting,
    }
    impl Fixture {
        fn new(todo: serde_json::Value) -> Self {
            let root = std::env::temp_dir().join(format!(
                "tv2-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let folder = root.join("meetings/1800000000000-1");
            fs::create_dir_all(&folder).unwrap();
            fs::write(
                folder.join("english-summary.json"),
                json!({"title":"Sample planning","todo":todo}).to_string(),
            )
            .unwrap();
            let meeting = core::Meeting::load(&folder).unwrap();
            Self { root, meeting }
        }
        fn store(&self) -> TaskStore {
            TaskStore::new(self.root.clone())
        }
        fn tasks(&self, overrides: &Overrides) -> Vec<TaskItem> {
            core::build_tasks(
                std::slice::from_ref(&self.meeting),
                &HashMap::new(),
                &core::Projects::default(),
                overrides,
                &HashMap::new(),
            )
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }
    #[test]
    fn legacy_and_title_only_tasks_display_and_search() {
        let f = Fixture::new(
            json!([{"task":"Send the letter"},{"id":"b","title":"Check the sample","description":"Use paper","subtasks":[{"id":"s","title":"Read the proof"}]}]),
        );
        let tasks = f.tasks(&Overrides::default());
        assert_eq!(tasks[0].title, "Send the letter");
        assert_eq!(tasks[1].task, "Check the sample");
        let texts = f.meeting.summary.texts().collect::<Vec<_>>();
        assert!(texts.contains(&"Use paper"));
        assert!(texts.contains(&"Read the proof"));
    }
    #[test]
    fn display_edits_preserve_original_identity_and_source() {
        let original = "Send the revised supplier tracker so that operations can confirm the next production batch";
        let f = Fixture::new(json!([{"task":original,"due":"2026-11-12","due_default":true}]));
        let source = fs::read(f.meeting.folder.join("english-summary.json")).unwrap();
        let task = f.tasks(&Overrides::default()).remove(0);
        assert_eq!(task.title, "Send the revised supplier tracker");
        assert_eq!(task.description, original);
        assert_eq!(task.task, original);
        let key = task_override_key(&task.meeting_id, "", original, 0);
        let store = f.store();
        let title = store
            .edit_v2(
                &task,
                &f.meeting.folder,
                TaskV2Edit::Title("Check supplier progress".into()),
            )
            .unwrap();
        let description = store
            .edit_v2(
                &task,
                &f.meeting.folder,
                TaskV2Edit::Description("Bring the lavender samples".into()),
            )
            .unwrap();
        assert_eq!(
            title.value.tasks[&task.meeting_id][&key].task.as_deref(),
            Some(original)
        );
        let persisted = store.load_overrides().unwrap();
        let edited = f.tasks(&persisted).remove(0);
        assert_eq!(edited.title, "Check supplier progress");
        assert_eq!(edited.description, "Bring the lavender samples");
        assert_eq!(edited.task, original);
        assert!(edited.due_default);
        assert_eq!(description.value.tasks[&task.meeting_id].len(), 1);
        for query in ["progress", "lavender", "production"] {
            assert!(
                core::TaskFilter {
                    query: query.into(),
                    ..Default::default()
                }
                .passes(&edited)
            );
        }
        let ticks = core::StateStore::new(f.root.clone())
            .set_task_tick_view(&task.meeting_id, original, "", true)
            .unwrap();
        assert!(ticks.value.checked.contains(original));
        assert!(!ticks.value.checked.contains(&edited.title));
        assert_eq!(
            fs::read(f.meeting.folder.join("english-summary.json")).unwrap(),
            source
        );
        store
            .edit_v2(
                &edited,
                &f.meeting.folder,
                TaskV2Edit::Description(String::new()),
            )
            .unwrap();
        assert_eq!(f.tasks(&store.load_overrides().unwrap())[0].description, "");
    }
    #[test]
    fn summary_title_limits_preserve_hand_edits_and_original_keys() {
        let original = "Original meeting task text";
        let full = "Prepare the revised workshop materials and check every printed sample before the next planning meeting";
        let f = Fixture::new(json!([{"task":original,"title":full}]));
        let task = f.tasks(&Overrides::default()).remove(0);
        assert_eq!(task.title, "Prepare the revised workshop materials");
        assert_eq!(task.description, full);
        let source = fs::read(f.meeting.folder.join("english-summary.json")).unwrap();
        let hand_title = "Organise the shared tracker and keep every production file together";
        let store = f.store();
        let view = store
            .edit_v2(
                &task,
                &f.meeting.folder,
                TaskV2Edit::Title(hand_title.into()),
            )
            .unwrap();
        let edited = f.tasks(&view.value).remove(0);
        assert_eq!(edited.title, hand_title);
        assert_eq!(edited.task, original);
        let key = task_override_key(&task.meeting_id, "", original, 0);
        assert_eq!(
            view.value.tasks[&task.meeting_id][&key].task.as_deref(),
            Some(original)
        );
        let ticks = core::StateStore::new(f.root.clone())
            .set_task_tick_view(&task.meeting_id, original, "", true)
            .unwrap();
        assert!(ticks.value.checked.contains(original));
        assert!(!ticks.value.checked.contains(&edited.title));
        assert_eq!(
            fs::read(f.meeting.folder.join("english-summary.json")).unwrap(),
            source
        );
    }

    #[test]
    fn notes_fields_win_independently_and_search_includes_descriptions() {
        let f = Fixture::new(
            json!([{"task":"Review the current production plan so that all departments can confirm the latest delivery dates", "title":"Review the plan", "description":"Include the orchid samples"}]),
        );
        let task = f.tasks(&Overrides::default()).remove(0);
        assert_eq!(task.title, "Review the plan");
        assert_eq!(task.description, "Include the orchid samples");
        assert!(f.meeting.search_hit("orchid").is_some());
        assert!(f.meeting.search_hit("production").is_some());
    }
    #[test]
    fn status_override_is_guarded_by_text_and_survives_empty_check() {
        let f = Fixture::new(json!([{"id":"a","title":"Review the copy","status":"waiting"}]));
        let task = f.tasks(&Overrides::default()).remove(0);
        let view = f
            .store()
            .edit_v2(
                &task,
                &f.meeting.folder,
                TaskV2Edit::Status(TaskStatus::Review, None),
            )
            .unwrap();
        assert_eq!(f.tasks(&view.value)[0].status, TaskStatus::Review);
        let mut wrong = view.value;
        wrong
            .tasks
            .get_mut(&f.meeting.id)
            .unwrap()
            .get_mut("id:a")
            .unwrap()
            .task = Some("Other task".into());
        assert_eq!(f.tasks(&wrong)[0].status, TaskStatus::Waiting);
        assert!(
            !TaskOverride {
                status: Some(TaskStatus::Todo),
                ..Default::default()
            }
            .is_empty()
        );
        assert!(serde_json::from_value::<TaskOverride>(json!({"status":"done"})).is_err());
    }
    #[test]
    fn waiting_auto_todo_is_read_only_and_scoped_to_meeting() {
        let f = Fixture::new(
            json!([{"id":"a","title":"Send sample","status":"waiting","waiting_on":{"task_id":"b"}},{"id":"b","title":"Approve sample"}]),
        );
        let checked = HashMap::from([(
            f.meeting.id.clone(),
            std::collections::BTreeSet::from(["Approve sample".into()]),
        )]);
        let tasks = core::build_tasks(
            std::slice::from_ref(&f.meeting),
            &HashMap::new(),
            &core::Projects::default(),
            &Overrides::default(),
            &checked,
        );
        assert_eq!(tasks[0].status, TaskStatus::Todo);
        assert!(!tasks[0].done);
        assert_eq!(f.meeting.summary.todo[0].status, "waiting");
        let mut tasks = f.tasks(&Overrides::default());
        tasks[1].meeting_id = "other".into();
        tasks[1].done = true;
        resolve_waiting(&mut tasks);
        assert_eq!(tasks[0].status, TaskStatus::Waiting);
    }
    #[test]
    fn waiting_person_and_missing_task_are_plain_text() {
        let f = Fixture::new(
            json!([{"id":"a","title":"Send sample","status":"waiting","waiting_on":{"text":"Alex's reply"}},{"id":"b","title":"Check copy","status":"waiting","waiting_on":{"task_id":"gone"}}]),
        );
        let tasks = f.tasks(&Overrides::default());
        assert_eq!(tasks[0].waiting_label.as_deref(), Some("Alex's reply"));
        assert_eq!(
            tasks[1].waiting_label.as_deref(),
            Some("Task no longer in this meeting")
        );
    }
    #[test]
    fn subtask_ticks_and_additions_persist_without_closing_parent() {
        let f = Fixture::new(
            json!([{"id":"a","title":"Send sample","subtasks":[{"id":"s","title":"Read the proof"}]}]),
        );
        let task = f.tasks(&Overrides::default()).remove(0);
        let store = f.store();
        store
            .edit_v2(
                &task,
                &f.meeting.folder,
                TaskV2Edit::SubtaskTick {
                    key: subtask_tick_key("a", "s"),
                    done: true,
                },
            )
            .unwrap();
        let view = store
            .edit_v2(
                &task,
                &f.meeting.folder,
                TaskV2Edit::AddSubtask("Print the proof".into()),
            )
            .unwrap();
        let tasks = f.tasks(&view.value);
        assert_eq!(tasks[0].progress(), "1/2");
        assert!(!tasks[0].done);
        let id = &tasks[0].subtasks[1].id;
        let view = store
            .edit_v2(
                &task,
                &f.meeting.folder,
                TaskV2Edit::SubtaskTick {
                    key: subtask_tick_key("a", id),
                    done: true,
                },
            )
            .unwrap();
        assert_eq!(f.tasks(&view.value)[0].progress(), "2/2");
        assert!(!f.tasks(&view.value)[0].done);
        assert_ne!(subtask_tick_key("a", "bc"), subtask_tick_key("ab", "c"));
        assert_ne!(subtask_tick_key("a", "s"), task_tick_key("a"));
    }
    #[test]
    fn teams_resolve_owner_alias_then_defined_suggestion() {
        let teams = Teams {
            teams: vec![
                Team {
                    id: String::new(),
                    name: "Design".into(),
                    members: vec!["Alex Chen".into()],
                    aliases: BTreeMap::from([("Alex C".into(), "Alex Chen".into())]),
                },
                Team {
                    id: String::new(),
                    name: "Delivery".into(),
                    ..Default::default()
                },
            ],
        };
        assert_eq!(teams.resolve(Some(" alex  c "), Some("Delivery")), "Design");
        assert_eq!(teams.resolve(Some("Someone"), Some("delivery")), "Delivery");
        assert_eq!(teams.resolve(None, Some("Imaginary")), "No team");
        assert_eq!(teams.resolve(None, None), "No team");
        assert_eq!(teams.owner_name(" alex c "), "Alex Chen");
        assert_eq!(teams.owner_name("ALEX CHEN"), "Alex Chen");
        assert_eq!(teams.owner_name("Robin"), "Robin");
        let f = Fixture::new(
            json!([{"id":"a","title":"First","owner":"Alex C"},{"id":"b","title":"Second","owner":"Alex Chen"}]),
        );
        let mut tasks = f.tasks(&Overrides::default());
        teams.apply(&mut tasks);
        let groups = core::group_tasks(
            &tasks,
            &core::TaskFilter::default(),
            TaskGrouping::Owner,
            chrono::NaiveDate::MIN,
        );
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].label, "Alex Chen");
        assert_eq!(groups[0].rows.len(), 2);

        let mut numbered = teams.clone();
        numbered.teams[0]
            .aliases
            .insert("Speaker 1".into(), "Alex Chen".into());
        let fallback = |_: &str| Some("Alex Chen");
        for label in ["Speaker 1", "speaker_1"] {
            assert_eq!(numbered.owner_name(label), label);
            assert_eq!(numbered.owner_name_with_fallback(label, fallback), label);
            for team in ["Delivery", "Design"] {
                tasks[0].owner = Some(label.into());
                tasks[0].team = team.into();
                numbered.apply(&mut tasks);
                assert_eq!(tasks[0].owner.as_deref(), Some(label));
                assert_eq!(tasks[0].team, team);
            }
        }
    }
    #[test]
    fn fallback_owner_names_yield_to_local_claims_and_refuse_ambiguity() {
        fn lookup<'a>(teams: &'a Teams) -> impl Fn(&str) -> Option<&'a str> {
            move |owner: &str| match teams.owner_lookup(owner) {
                OwnerLookup::Unique(member) => Some(member),
                OwnerLookup::Missing | OwnerLookup::Ambiguous => None,
            }
        }
        let local = Teams {
            teams: vec![Team {
                id: String::new(),
                name: "Design".into(),
                members: vec!["Avery Stone".into()],
                aliases: BTreeMap::from([("Avery R".into(), "Avery Stone".into())]),
            }],
        };
        let fallback = Teams {
            teams: vec![
                Team {
                    id: String::new(),
                    name: String::new(),
                    members: vec!["Avery Reed".into()],
                    aliases: BTreeMap::from([("Avery R".into(), "Avery Reed".into())]),
                },
                Team {
                    id: String::new(),
                    name: String::new(),
                    members: vec!["Blake Bell".into()],
                    aliases: BTreeMap::from([("Avery R".into(), "Blake Bell".into())]),
                },
            ],
        };
        let unique = Teams {
            teams: vec![fallback.teams[0].clone()],
        };
        assert_eq!(
            local.owner_name_with_fallback(" avery   r ", lookup(&fallback)),
            "Avery Stone"
        );
        assert_eq!(
            Teams::default().owner_name_with_fallback(" avery   r ", lookup(&unique)),
            "Avery Reed"
        );
        assert_eq!(
            Teams::default().owner_name_with_fallback("Avery R", lookup(&fallback)),
            "Avery R"
        );
    }
    #[test]
    fn each_grouping_keeps_subtasks_with_parent() {
        let f = Fixture::new(
            json!([{"id":"a","title":"Send sample","owner":"Alex","team":"Design","status":"review","subtasks":[{"id":"s","title":"Read proof"}]},{"id":"b","title":"Read letter","owner":"Morgan","status":"waiting"}]),
        );
        let tasks = f.tasks(&Overrides::default());
        for grouping in [
            TaskGrouping::Project,
            TaskGrouping::Team,
            TaskGrouping::Status,
            TaskGrouping::Owner,
            TaskGrouping::Due,
        ] {
            let groups = core::group_tasks(
                &tasks,
                &core::TaskFilter::default(),
                grouping,
                chrono::NaiveDate::MIN,
            );
            assert_eq!(groups.iter().map(|g| g.rows.len()).sum::<usize>(), 2);
            assert_eq!(tasks[0].subtasks.len(), 1);
        }
        let status = core::group_tasks(
            &tasks,
            &core::TaskFilter::default(),
            TaskGrouping::Status,
            chrono::NaiveDate::MIN,
        );
        assert_eq!(
            status.iter().map(|g| g.label.as_str()).collect::<Vec<_>>(),
            ["Waiting on", "In review"]
        );
    }
    #[test]
    fn team_editor_renames_by_original_identity_and_refuses_stale_or_duplicate_edits() {
        let f = Fixture::new(json!([]));
        let store = f.store();
        let original = Team {
            id: String::new(),
            name: "Design".into(),
            members: vec!["Alex Chen".into()],
            ..Default::default()
        };
        let other = Team {
            id: String::new(),
            name: "Delivery".into(),
            ..Default::default()
        };
        store
            .save_teams(&Teams {
                teams: vec![original.clone(), other.clone()],
            })
            .unwrap();
        let renamed = Team {
            id: String::new(),
            name: "Product".into(),
            ..original.clone()
        };
        let saved = store.edit_team(Some(&original), Some(&renamed)).unwrap();
        assert_eq!(saved.teams, [renamed.clone(), other.clone()]);
        assert!(store.edit_team(Some(&original), None).is_err());
        assert!(store.edit_team(Some(&renamed), Some(&other)).is_err());
        assert_eq!(
            store.load_teams().unwrap().teams,
            [renamed.clone(), other.clone()]
        );
        assert_eq!(
            store.edit_team(Some(&renamed), None).unwrap().teams,
            [other]
        );
    }
    #[test]
    fn grouping_defaults_to_due_without_a_saved_file() {
        let root = tempfile::tempdir().unwrap();
        let store = TaskStore::new(root.path().to_path_buf());
        assert_eq!(store.load_grouping().unwrap(), TaskGrouping::Due);
    }
    #[test]
    fn grouping_loads_an_existing_status_file() {
        let root = tempfile::tempdir().unwrap();
        let local = root.path().join("local");
        fs::create_dir(&local).unwrap();
        fs::write(local.join("task-grouping.json"), br#""status""#).unwrap();

        let store = TaskStore::new(root.path().to_path_buf());
        assert_eq!(store.load_grouping().unwrap(), TaskGrouping::Status);
    }
    #[test]
    fn grouping_is_device_local_and_round_trips() {
        let f = Fixture::new(json!([]));
        let store = f.store();
        assert_eq!(store.load_grouping().unwrap(), TaskGrouping::Due);
        store.save_grouping(TaskGrouping::Team).unwrap();
        assert_eq!(store.load_grouping().unwrap(), TaskGrouping::Team);
        assert!(f.root.join("local/task-grouping.json").is_file());
        assert!(!f.root.join("tasks-settings.json").exists());
    }
    #[test]
    fn redo_matches_id_first_text_second_without_ambiguous_transfer() {
        let todo = |id: &str, text: &str| Todo {
            id: id.into(),
            task: text.into(),
            ..Default::default()
        };
        let old = vec![
            todo("a", "Old name"),
            todo("b", "Same text"),
            todo("c", "Duplicate"),
            todo("d", "Duplicate"),
        ];
        let new = vec![
            todo("x", "Same text"),
            todo("a", "New name"),
            todo("z", "Duplicate"),
        ];
        assert_eq!(redo_matches(&old, &new), vec![Some(1), Some(0), None]);
    }
    #[test]
    fn redo_preserves_status_subtasks_properties_and_parent_tick() {
        let f = Fixture::new(
            json!([{"id":"a","task":"Old title","subtasks":[{"id":"s","title":"Read proof"}]}]),
        );
        let store = f.store();
        let task = f.tasks(&Overrides::default()).remove(0);
        store
            .edit_v2(
                &task,
                &f.meeting.folder,
                TaskV2Edit::Status(TaskStatus::Review, None),
            )
            .unwrap();
        store
            .edit_v2(
                &task,
                &f.meeting.folder,
                TaskV2Edit::SubtaskTick {
                    key: subtask_tick_key("a", "s"),
                    done: true,
                },
            )
            .unwrap();
        core::StateStore::new(f.root.clone())
            .set_task_tick_view(&f.meeting.id, "Old title", "a", true)
            .unwrap();
        let mut next = f.meeting.summary.todo.clone();
        next[0].task = "New title".into();
        store
            .preserve_redo(&f.meeting.id, &f.meeting.summary.todo, &next)
            .unwrap();
        let overrides = store.load_overrides().unwrap();
        let edit = overrides
            .match_task(&f.meeting.id, "a", "New title", 0)
            .unwrap();
        assert_eq!(edit.status, Some(TaskStatus::Review));
        assert!(edit.subtask_ticks[&subtask_tick_key("a", "s")]);
        assert!(store.load_ticks(&f.meeting.id).contains("New title"));
    }
    #[test]
    fn done_uses_existing_ticks_and_can_reopen_agent_done() {
        let f = Fixture::new(json!([{"id":"a","title":"Read proof","status":"done"}]));
        let todo = &f.meeting.summary.todo[0];
        assert!(todo_done(todo, None));
        let store = core::StateStore::new(f.root.clone());
        let view = store
            .set_task_tick_view(&f.meeting.id, todo.text(), "a", false)
            .unwrap();
        assert!(!todo_done(todo, Some(&view.value.checked)));
        let view = store
            .set_task_tick_view(&f.meeting.id, todo.text(), "a", true)
            .unwrap();
        assert!(todo_done(todo, Some(&view.value.checked)));
    }
    #[test]
    fn source_change_rejects_stale_edit() {
        let f = Fixture::new(json!([{"id":"a","title":"Read proof"}]));
        let task = f.tasks(&Overrides::default()).remove(0);
        fs::write(
            f.meeting.folder.join("english-summary.json"),
            json!({"todo":[{"id":"a","title":"Different work"}]}).to_string(),
        )
        .unwrap();
        assert!(
            f.store()
                .edit_v2(
                    &task,
                    &f.meeting.folder,
                    TaskV2Edit::Status(TaskStatus::Review, None)
                )
                .is_err()
        );
    }
    #[test]
    fn manual_task_picture_source_is_optional_and_round_trips() {
        let old: core::ManualTask = serde_json::from_str(
            r#"{"id":"old","task":"Print the cards","added":"2026-01-01","done":false}"#,
        )
        .unwrap();
        assert!(manual_picture_source(&old).is_none());
        let saved = serde_json::to_string(&old).unwrap();
        assert!(!saved.contains("picture_source"));
        let capture = core::annotations::Capture {
            folder: std::path::PathBuf::from("cap.scrawl"),
            data: serde_json::from_value(json!({
                "id": "cap",
                "keyframes": [{"index": 3, "t": 1.0}]
            }))
            .unwrap(),
        };
        let source = MemorySource::from_annotation_frame(&capture, 3).unwrap();
        let mut task = core::ManualTask {
            id: "new".into(),
            task: "Check the review step".into(),
            ..Default::default()
        };
        set_manual_picture_source(&mut task, &source);
        let saved = serde_json::to_string(&task).unwrap();
        let back: core::ManualTask = serde_json::from_str(&saved).unwrap();
        let reference = manual_picture_source(&back)
            .and_then(|source| source.annotation_ref())
            .expect("picture source survives a save and load");
        assert_eq!(reference.capture_id, "cap");
        assert_eq!(reference.keyframe_index, 3);
    }

    #[test]
    fn manual_tasks_have_status_and_independent_subtasks() {
        let f = Fixture::new(json!([]));
        let store = f.store();
        let (overrides, _) = store
            .add_manual(core::ManualTask {
                task: "Print the cards".into(),
                ..Default::default()
            })
            .unwrap();
        let task = f.tasks(&overrides).remove(0);
        store
            .edit_v2(&task, &f.root, TaskV2Edit::Status(TaskStatus::Review, None))
            .unwrap();
        let view = store
            .edit_v2(
                &task,
                &f.root,
                TaskV2Edit::AddSubtask("Read the proof".into()),
            )
            .unwrap();
        let tasks = f.tasks(&view.value);
        assert_eq!(tasks[0].status, TaskStatus::Review);
        let view = store
            .edit_v2(
                &task,
                &f.root,
                TaskV2Edit::SubtaskTick {
                    key: subtask_tick_key(&task.stable_id, &tasks[0].subtasks[0].id),
                    done: true,
                },
            )
            .unwrap();
        assert_eq!(f.tasks(&view.value)[0].progress(), "1/1");
        assert!(!f.tasks(&view.value)[0].done);
    }
    #[test]
    fn reset_removes_stable_and_legacy_edits_and_todo_hides_waiting_reason() {
        let f = Fixture::new(
            json!([{"id":"a","title":"Read proof","status":"waiting","waiting_on":{"text":"A reply"}}]),
        );
        let store = f.store();
        let task = f.tasks(&Overrides::default()).remove(0);
        store
            .update_override(&f.meeting.id, 0, task.task.as_str(), |o| {
                o.owner = Some("Alex".into())
            })
            .unwrap();
        let view = store
            .edit_v2(
                &task,
                &f.meeting.folder,
                TaskV2Edit::Status(TaskStatus::Todo, None),
            )
            .unwrap();
        assert!(f.tasks(&view.value)[0].waiting_label.is_none());
        let view = store
            .edit_v2(&task, &f.meeting.folder, TaskV2Edit::Reset)
            .unwrap();
        assert!(
            view.value
                .match_task(&f.meeting.id, "a", &task.task, 0)
                .is_none()
        );
    }
    #[test]
    fn existing_property_edits_share_the_stable_status_entry() {
        let f = Fixture::new(json!([{"id":"a","title":"Read proof"}]));
        let store = f.store();
        let task = f.tasks(&Overrides::default()).remove(0);
        store
            .edit_v2(
                &task,
                &f.meeting.folder,
                TaskV2Edit::Status(TaskStatus::Review, None),
            )
            .unwrap();
        let overrides = store
            .update_override(&f.meeting.id, 0, &task.task, |o| {
                o.due = Some("2026-11-12".into())
            })
            .unwrap();
        let tasks = f.tasks(&overrides);
        assert_eq!(tasks[0].status, TaskStatus::Review);
        assert_eq!(tasks[0].due.as_deref(), Some("2026-11-12"));
    }
    #[test]
    fn redo_remaps_a_user_waiting_link_when_task_ids_change() {
        let f = Fixture::new(
            json!([{"id":"a","title":"Send proof"},{"id":"b","title":"Approve proof"}]),
        );
        let store = f.store();
        let task = f.tasks(&Overrides::default()).remove(0);
        store
            .edit_v2(
                &task,
                &f.meeting.folder,
                TaskV2Edit::Status(
                    TaskStatus::Waiting,
                    Some(WaitingOn {
                        task_id: Some("b".into()),
                        text: None,
                    }),
                ),
            )
            .unwrap();
        let mut next = f.meeting.summary.todo.clone();
        next[0].id = "aa".into();
        next[1].id = "bb".into();
        store
            .preserve_redo(&f.meeting.id, &f.meeting.summary.todo, &next)
            .unwrap();
        let overrides = store.load_overrides().unwrap();
        assert_eq!(
            overrides
                .match_task(&f.meeting.id, "aa", "Send proof", 0)
                .unwrap()
                .waiting_on
                .as_ref()
                .unwrap()
                .task_id
                .as_deref(),
            Some("bb")
        );
    }
    #[test]
    fn resetting_a_task_does_not_clear_another_with_the_same_title() {
        let f =
            Fixture::new(json!([{"id":"a","title":"Read proof"},{"id":"b","title":"Read proof"}]));
        let store = f.store();
        let tasks = f.tasks(&Overrides::default());
        store
            .edit_v2(
                &tasks[0],
                &f.meeting.folder,
                TaskV2Edit::Status(TaskStatus::Review, None),
            )
            .unwrap();
        store
            .edit_v2(
                &tasks[1],
                &f.meeting.folder,
                TaskV2Edit::Status(TaskStatus::Waiting, None),
            )
            .unwrap();
        let view = store
            .edit_v2(&tasks[0], &f.meeting.folder, TaskV2Edit::Reset)
            .unwrap();
        assert_eq!(f.tasks(&view.value)[1].status, TaskStatus::Waiting);
    }
    #[test]
    fn older_meeting_without_tasks_can_still_request_redo() {
        let mut f = Fixture::new(json!([]));
        assert!(needs_task_redo(&f.meeting));
        f.meeting.summary.schema = 2;
        assert!(!needs_task_redo(&f.meeting));
        f.meeting.summary.schema = 0;
        f.meeting.device = Some("Other PC".into());
        assert!(!needs_task_redo(&f.meeting));
    }
    #[test]
    fn a_released_waiting_task_can_wait_on_a_new_blocker() {
        let f = Fixture::new(
            json!([{"id":"a","title":"Send proof","status":"waiting","waiting_on":{"task_id":"b"}},{"id":"b","title":"Approve proof","status":"done"}]),
        );
        let task = f.tasks(&Overrides::default()).remove(0);
        assert_eq!(task.status, TaskStatus::Todo);
        let view = f
            .store()
            .edit_v2(
                &task,
                &f.meeting.folder,
                TaskV2Edit::Status(TaskStatus::Waiting, None),
            )
            .unwrap();
        let next = f.tasks(&view.value);
        assert_eq!(next[0].status, TaskStatus::Waiting);
        assert!(next[0].waiting_on.is_none());
    }
    #[test]
    fn new_legacy_status_edits_use_guarded_compatibility_ids() {
        let f = Fixture::new(json!([{"task":"Read proof"}]));
        let store = f.store();
        store
            .update_override(&f.meeting.id, 0, "Read proof", |o| {
                o.owner = Some("Alex".into())
            })
            .unwrap();
        let task = f.tasks(&store.load_overrides().unwrap()).remove(0);
        let view = store
            .edit_v2(
                &task,
                &f.meeting.folder,
                TaskV2Edit::Status(TaskStatus::Review, None),
            )
            .unwrap();
        assert!(
            view.value.tasks[&f.meeting.id]
                .keys()
                .any(|key| key.starts_with("id:legacy-"))
        );
        let tasks = f.tasks(&view.value);
        assert_eq!(tasks[0].status, TaskStatus::Review);
        assert_eq!(tasks[0].owner.as_deref(), Some("Alex"));
    }
    #[test]
    fn clearing_a_legacy_edit_does_not_restore_its_old_numeric_copy() {
        for id in ["", "a"] {
            let f = Fixture::new(json!([{"id":id,"task":"Read proof"}]));
            let store = f.store();
            let old = store
                .update_override(&f.meeting.id, 0, "Read proof", |o| {
                    o.due = Some("2026-11-12".into())
                })
                .unwrap();
            let base = core::live_edit::task_value(&old, &f.meeting.id, 0);
            let mut mine = base.clone();
            mine["due"] = serde_json::Value::Null;
            let view = store
                .merge_task(&f.meeting.id, 0, &base, &mine, Some(&f.meeting.folder))
                .unwrap();
            assert!(
                view.value
                    .match_task(&f.meeting.id, id, "Read proof", 0)
                    .is_none()
            );
            assert!(f.tasks(&view.value)[0].due.is_none());
        }
    }
    #[test]
    fn status_grouping_sorts_in_review_before_done() {
        // Listed backwards, so only the sort can put them right.
        let f = Fixture::new(json!([
            {"id":"d","title":"Book the slot","status":"done"},
            {"id":"c","title":"Check the copy","status":"review"},
            {"id":"b","title":"Send the pack","status":"waiting"},
            {"id":"a","title":"Print the cards","status":"todo"}
        ]));
        let tasks = f.tasks(&Overrides::default());
        let groups = core::group_tasks(
            &tasks,
            &core::TaskFilter {
                done: core::DoneFilter::All,
                ..Default::default()
            },
            TaskGrouping::Status,
            chrono::NaiveDate::MIN,
        );
        assert_eq!(
            groups.iter().map(|g| g.label.as_str()).collect::<Vec<_>>(),
            ["To do", "Waiting on", "In review", "Done"]
        );
    }
    #[test]
    fn board_columns_follow_status_and_the_done_tick_and_keep_empty_columns() {
        use core::BoardColumn::{Done, Review, Todo, Waiting};
        let f = Fixture::new(json!([
            {"id":"a","title":"First","status":"todo"},
            {"id":"b","title":"Second","status":"waiting"},
            {"id":"c","title":"Third","status":"review"},
            {"id":"d","title":"Fourth","status":"review","due":"2026-11-20"},
            {"id":"e","title":"Fifth","status":"done"},
            {"id":"f","title":"Sixth","status":"review"}
        ]));
        let mut tasks = f.tasks(&Overrides::default());
        // A finished task keeps the status behind it, but its column is Done.
        tasks[5].done = true;
        assert_eq!(tasks[5].status, TaskStatus::Review);
        let columns: Vec<_> = tasks.iter().map(core::BoardColumn::of).collect();
        assert_eq!(columns, [Todo, Waiting, Review, Review, Done, Done]);
        // Open: Done is counted but folded. Dated cards come before undated ones.
        let open = core::board_columns(&tasks, &core::TaskFilter::default());
        assert!(open.done_folded);
        assert_eq!(
            open.columns.iter().map(Vec::len).collect::<Vec<_>>(),
            [1, 1, 2, 2]
        );
        assert_eq!(open.column(Review), [3, 2]);
        // Keyboard rows skip a folded Done column until it is opened.
        assert_eq!(open.rows(false), [0, 1, 3, 2]);
        assert_eq!(open.rows(true).len(), 6);
        // Done only: every column is still there, and the others are empty.
        let done = core::board_columns(
            &tasks,
            &core::TaskFilter {
                done: core::DoneFilter::Done,
                ..Default::default()
            },
        );
        assert!(!done.done_folded);
        assert_eq!(
            done.columns.iter().map(Vec::len).collect::<Vec<_>>(),
            [0, 0, 0, 2]
        );
        // Search narrows every column the same way the list does.
        let found = core::board_columns(
            &tasks,
            &core::TaskFilter {
                query: "third".into(),
                done: core::DoneFilter::All,
                ..Default::default()
            },
        );
        assert_eq!(
            found.columns.iter().map(Vec::len).collect::<Vec<_>>(),
            [0, 0, 1, 0]
        );
    }
    #[test]
    fn a_status_move_changes_only_the_status_and_keeps_every_other_field() {
        let f = Fixture::new(json!([{
            "id":"a","title":"Send sample","description":"Use the green paper",
            "owner":"Alex","due":"2026-11-20","status":"waiting",
            "waiting_on":{"text":"Legal"},
            "subtasks":[{"id":"s","title":"Read proof"}]
        }]));
        let store = f.store();
        let task = f.tasks(&Overrides::default()).remove(0);
        store
            .edit_v2(
                &task,
                &f.meeting.folder,
                TaskV2Edit::Title("Send the sample pack".into()),
            )
            .unwrap();
        store
            .edit_v2(
                &task,
                &f.meeting.folder,
                TaskV2Edit::SubtaskTick {
                    key: subtask_tick_key("a", "s"),
                    done: true,
                },
            )
            .unwrap();
        let before = f.tasks(&store.load_overrides().unwrap()).remove(0);
        assert_eq!(before.waiting_label.as_deref(), Some("Legal"));
        let plan = core::MoveIntent::to(core::BoardColumn::Review);
        assert_eq!(plan.column(&before), core::BoardColumn::Review);
        assert_eq!(plan.done, Some(false));
        let view = store
            .edit_v2(
                &before,
                &f.meeting.folder,
                TaskV2Edit::Status(plan.status.unwrap(), None),
            )
            .unwrap();
        let after = f.tasks(&view.value).remove(0);
        assert_eq!(after.status, TaskStatus::Review);
        assert_eq!(core::BoardColumn::of(&after), core::BoardColumn::Review);
        // The status left Waiting, so nobody is waited on any more. Nothing else moved.
        assert!(after.waiting_on.is_none() && after.waiting_label.is_none());
        assert_eq!(after.title, "Send the sample pack");
        assert_eq!(after.description, before.description);
        assert_eq!(after.owner.as_deref(), Some("Alex"));
        assert_eq!(after.due, before.due);
        assert_eq!(after.progress(), "1/1");
        assert_eq!(after.project, before.project);
        assert!(!after.done);
        // Moving to the column a card is already in saves nothing.
        assert_eq!(plan.column(&after), core::BoardColumn::of(&after));
    }
    #[test]
    fn leaving_done_is_the_tick_going_back_and_the_old_status_returns() {
        use core::BoardColumn::{Done, Review, Todo};
        let f = Fixture::new(json!([{"id":"a","title":"Read proof","status":"review"}]));
        let ticks = core::StateStore::new(f.root.clone());
        let task = f.tasks(&Overrides::default()).remove(0);
        let build = |checked: &std::collections::BTreeSet<String>| {
            core::build_tasks(
                std::slice::from_ref(&f.meeting),
                &HashMap::new(),
                &core::Projects::default(),
                &Overrides::default(),
                &HashMap::from([(f.meeting.id.clone(), checked.clone())]),
            )
            .remove(0)
        };
        // Into Done: only the tick, so the status behind it is left alone.
        let plan = core::MoveIntent::to(Done);
        assert_eq!((plan.done, plan.status), (Some(true), None));
        assert_eq!(plan.column(&task), Done);
        let view = ticks
            .set_task_tick_view(&f.meeting.id, &task.task, &task.stable_id, true)
            .unwrap();
        let finished = build(&view.value.checked);
        assert!(finished.done);
        assert_eq!(finished.status, TaskStatus::Review);
        assert_eq!(core::BoardColumn::of(&finished), Done);
        // Out of Done to the status it had: the untick alone is enough.
        let back = core::MoveIntent::to(Review);
        assert_eq!(back.column(&finished), Review);
        // Out of Done to another column: the untick, then the status.
        let other = core::MoveIntent::to(Todo);
        assert_eq!(
            (other.done, other.status),
            (Some(false), Some(TaskStatus::Todo))
        );
        assert_eq!(other.column(&finished), Todo);
        // Both steps are sets, so running one twice changes nothing.
        for _ in 0..2 {
            let view = ticks
                .set_task_tick_view(&f.meeting.id, &task.task, &task.stable_id, false)
                .unwrap();
            let reopened = build(&view.value.checked);
            assert!(!reopened.done);
            assert_eq!(core::BoardColumn::of(&reopened), Review);
        }
    }
    #[test]
    fn moving_out_of_done_unticks_then_sets_the_status_and_keeps_other_fields() {
        let f = Fixture::new(json!([{
            "id":"a","title":"Read proof","status":"review","owner":"Alex","due":"2026-11-20"
        }]));
        let (store, ticks) = (f.store(), core::StateStore::new(f.root.clone()));
        let task = f.tasks(&Overrides::default()).remove(0);
        let view = ticks
            .set_task_tick_view(&f.meeting.id, &task.task, &task.stable_id, true)
            .unwrap();
        let checked = HashMap::from([(f.meeting.id.clone(), view.value.checked)]);
        let build = |o: &Overrides, checked: &HashMap<_, _>| {
            core::build_tasks(
                std::slice::from_ref(&f.meeting),
                &HashMap::new(),
                &core::Projects::default(),
                o,
                checked,
            )
            .remove(0)
        };
        let done = build(&Overrides::default(), &checked);
        assert!(done.done);
        let plan = core::MoveIntent::to(core::BoardColumn::Todo);
        assert_eq!(
            (plan.done, plan.status),
            (Some(false), Some(TaskStatus::Todo))
        );
        let (moved, error) = core::run_move(&store, &ticks, &done, &f.meeting.folder, plan);
        assert!(error.is_none());
        let checked = HashMap::from([(f.meeting.id.clone(), moved.ticks.unwrap().value.checked)]);
        let overrides = moved.overrides.unwrap().value;
        let after = build(&overrides, &checked);
        assert!(!after.done);
        assert_eq!(core::BoardColumn::of(&after), core::BoardColumn::Todo);
        assert_eq!(after.owner.as_deref(), Some("Alex"));
        assert_eq!(after.due, done.due);
        assert_eq!(after.title, done.title);
        // Running the same move again changes nothing and does not fail.
        let (_, again) = core::run_move(&store, &ticks, &done, &f.meeting.folder, plan);
        assert!(again.is_none());
        let reopened = build(&store.load_overrides().unwrap(), &checked);
        assert_eq!(core::BoardColumn::of(&reopened), core::BoardColumn::Todo);
    }
    #[test]
    fn a_hand_made_task_leaves_done_the_same_way() {
        let f = Fixture::new(json!([]));
        let (store, ticks) = (f.store(), core::StateStore::new(f.root.clone()));
        let (overrides, _) = store
            .add_manual(core::ManualTask {
                task: "Print the cards".into(),
                owner: Some("Robin".into()),
                done: true,
                ..Default::default()
            })
            .unwrap();
        let task = f.tasks(&overrides).remove(0);
        assert!(task.done);
        let plan = core::MoveIntent::to(core::BoardColumn::Review);
        let (moved, error) = core::run_move(&store, &ticks, &task, &f.root, plan);
        assert!(error.is_none());
        let after = f.tasks(&moved.overrides.unwrap().value).remove(0);
        assert!(!after.done);
        assert_eq!(after.status, TaskStatus::Review);
        assert_eq!(after.owner.as_deref(), Some("Robin"));
        // Done again is the tick alone, and a second run does not flip it back.
        let plan = core::MoveIntent::to(core::BoardColumn::Done);
        for _ in 0..2 {
            let (moved, error) = core::run_move(&store, &ticks, &after, &f.root, plan);
            assert!(error.is_none());
            assert!(f.tasks(&moved.overrides.unwrap().value)[0].done);
        }
    }
    #[test]
    fn a_move_through_done_then_on_saves_the_final_column_and_keeps_the_old_status() {
        use core::BoardColumn::{Done, Todo, Waiting};
        let f = Fixture::new(json!([{"id":"a","title":"Read proof","status":"review"}]));
        let (store, ticks) = (f.store(), core::StateStore::new(f.root.clone()));
        // The card the page showed when both moves were made. Neither run sees a newer one.
        let stale = f.tasks(&Overrides::default()).remove(0);
        let build = |o: &Overrides, checked: &HashMap<_, _>| {
            core::build_tasks(
                std::slice::from_ref(&f.meeting),
                &HashMap::new(),
                &core::Projects::default(),
                o,
                checked,
            )
            .remove(0)
        };
        // Review -> Done alone leaves the status Review under the tick.
        let (first, error) = core::run_move(
            &store,
            &ticks,
            &stale,
            &f.meeting.folder,
            core::MoveIntent::to(Done),
        );
        assert!(error.is_none());
        let checked = HashMap::from([(f.meeting.id.clone(), first.ticks.unwrap().value.checked)]);
        let at_done = build(&store.load_overrides().unwrap(), &checked);
        assert_eq!((at_done.status, at_done.done), (TaskStatus::Review, true));
        // Done -> Waiting on, run from the same stale card: the final column wins.
        let (second, error) = core::run_move(
            &store,
            &ticks,
            &stale,
            &f.meeting.folder,
            core::MoveIntent::to(Waiting),
        );
        assert!(error.is_none());
        let checked = HashMap::from([(f.meeting.id.clone(), second.ticks.unwrap().value.checked)]);
        let after = build(&second.overrides.unwrap().value, &checked);
        assert_eq!(core::BoardColumn::of(&after), Waiting);
        // The two merged into one job save the same end state in one go.
        let merged = core::MoveIntent::to(Done).then(core::MoveIntent::to(Todo));
        let (moved, error) = core::run_move(&store, &ticks, &stale, &f.meeting.folder, merged);
        assert!(error.is_none());
        let checked = HashMap::from([(f.meeting.id.clone(), moved.ticks.unwrap().value.checked)]);
        let after = build(&moved.overrides.unwrap().value, &checked);
        assert_eq!(core::BoardColumn::of(&after), Todo);
    }
    #[test]
    fn conflicts_are_matched_to_meeting_tasks_and_hand_made_ones() {
        use core::relay_preview::{Choice, Conflict};
        let f = Fixture::new(json!([
            {"id":"a","title":"First"},
            {"id":"b","title":"Second"}
        ]));
        let (overrides, _) = f
            .store()
            .add_manual(core::ManualTask {
                task: "Print the cards".into(),
                ..Default::default()
            })
            .unwrap();
        let tasks = f.tasks(&overrides);
        let version = |value: &str| Choice {
            value: json!(value),
            device: "laptop".into(),
            at: "2026-11-12T08:00:00Z".into(),
            source: String::new(),
        };
        let held = |task_id: &str, path: serde_json::Value, n: usize| Conflict {
            domain: String::new(),
            task_id: task_id.into(),
            title: "t".into(),
            field: path.to_string(),
            choices: (0..n).map(|i| version(&i.to_string())).collect(),
        };
        let meeting = f.meeting.id.clone();
        let first = tasks.iter().find(|t| t.stable_id == "a").unwrap();
        let second = tasks.iter().find(|t| t.stable_id == "b").unwrap();
        let by_hand = tasks.iter().find(|t| t.manual).unwrap();
        let conflicts = vec![
            held(
                "task-overrides.json",
                json!(["o:tasks", format!("o:{meeting}"), "o:id:a", "o:owner"]),
                2,
            ),
            held(
                &format!("{meeting}.json"),
                json!(["o:checked", "o:task:b"]),
                3,
            ),
            held(
                &format!(
                    "$manual:{}",
                    by_hand.meeting_id.strip_prefix("manual/").unwrap()
                ),
                json!(["o:subtasks"]),
                2,
            ),
        ];
        assert_eq!(core::task_conflict_versions(&conflicts, first), Some(2));
        assert_eq!(core::task_conflict_versions(&conflicts, second), Some(3));
        assert_eq!(core::task_conflict_versions(&conflicts, by_hand), Some(2));
        assert_eq!(core::task_conflict_versions(&[], first), None);
    }
    #[test]
    fn person_area_and_meeting_filters_narrow_the_board_and_the_list() {
        let f = Fixture::new(json!([
            {"id":"a","title":"First","owner":"Alex"},
            {"id":"b","title":"Second","owner":"Robin"},
            {"id":"c","title":"Third"}
        ]));
        let mut tasks = f.tasks(&Overrides::default());
        tasks[1].area_id = Some("area-one".into());
        let count = |filter: core::TaskFilter| {
            core::board_columns(&tasks, &filter)
                .columns
                .iter()
                .map(Vec::len)
                .sum::<usize>()
        };
        assert_eq!(count(core::TaskFilter::default()), 3);
        let by = |person| core::TaskFilter {
            person: Some(person),
            ..Default::default()
        };
        assert_eq!(count(by(core::PersonFilter::Owner("Alex".into()))), 1);
        assert_eq!(count(by(core::PersonFilter::NoOwner)), 1);
        assert_eq!(
            count(core::TaskFilter {
                area: Some("area-one".into()),
                ..Default::default()
            }),
            1
        );
        assert_eq!(
            count(core::TaskFilter {
                meeting: Some(f.meeting.id.clone()),
                ..Default::default()
            }),
            3
        );
        assert_eq!(
            count(core::TaskFilter {
                meeting: Some(core::MANUAL.into()),
                ..Default::default()
            }),
            0
        );
        // The filters combine with each other and with search.
        assert_eq!(
            count(core::TaskFilter {
                person: Some(core::PersonFilter::Owner("Robin".into())),
                area: Some("area-one".into()),
                query: "second".into(),
                ..Default::default()
            }),
            1
        );
        assert_eq!(
            count(core::TaskFilter {
                person: Some(core::PersonFilter::Owner("Alex".into())),
                area: Some("area-one".into()),
                ..Default::default()
            }),
            0
        );
    }
}
