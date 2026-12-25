//! At most one editor publication runs at a time; completion targets are immutable session
//! identities. A save that arrives while one runs waits its turn in `SaveQueue` and is never
//! dropped.
use super::{
    Event, State,
    tasks::{ChoiceAttempt, ChoiceSlot, RetryGuard, TickAttempt},
};
use serde_json::Value;
use sidenote::core::{
    self, TaskStore,
    memory::{MemoryRecord, MemoryStore, RevisionRequest},
};
use std::{collections::VecDeque, io, path::PathBuf, sync::Arc, sync::mpsc::Sender};

/// One save runs; the rest wait in the order they were made. Each job already carries what it
/// needs and merges against the file when it runs, so running them one after another gives the
/// same result as if each had waited for the one before.
pub struct SaveQueue<J> {
    busy: bool,
    waiting: VecDeque<J>,
}
impl<J> Default for SaveQueue<J> {
    fn default() -> Self {
        Self {
            busy: false,
            waiting: VecDeque::new(),
        }
    }
}
impl<J> SaveQueue<J> {
    /// Hands back the job to start now, or keeps it for later and returns None.
    pub fn submit(&mut self, job: J) -> Option<J> {
        if self.busy {
            self.waiting.push_back(job);
            None
        } else {
            self.busy = true;
            Some(job)
        }
    }
    /// The running save ended. Hands back the next job, which becomes the running one, or
    /// None when the queue is empty and the worker is idle again.
    pub fn finish(&mut self) -> Option<J> {
        let next = self.waiting.pop_front();
        self.busy = next.is_some();
        next
    }
    /// Like `submit`, but a job that waits may fold into the one waiting last. `merge` gets that
    /// last job and the new one and returns true when it took the new one in. Only the last
    /// waiting job is offered, so no save ever moves past another that came between.
    pub fn submit_merging(&mut self, job: J, merge: impl FnOnce(&mut J, &J) -> bool) -> Option<J> {
        if self.busy
            && let Some(last) = self.waiting.back_mut()
            && merge(last, &job)
        {
            return None;
        }
        self.submit(job)
    }
    /// True when nothing runs and nothing waits.
    pub fn is_idle(&self) -> bool {
        !self.busy
    }
    #[cfg(test)]
    fn waiting(&self) -> usize {
        self.waiting.len()
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveError {
    Busy,
    Moved,
    Missing,
    Access,
    Invalid,
    Failed,
    WorkerStopped,
}
impl SaveError {
    pub fn from(e: &io::Error) -> Self {
        if matches!(e.raw_os_error(), Some(32 | 33)) {
            return Self::Busy;
        }
        match e.kind() {
            io::ErrorKind::WouldBlock => Self::Busy,
            io::ErrorKind::InvalidInput => Self::Moved,
            io::ErrorKind::NotFound => Self::Missing,
            io::ErrorKind::PermissionDenied => Self::Access,
            io::ErrorKind::InvalidData => Self::Invalid,
            _ => Self::Failed,
        }
    }
    pub fn message(self) -> &'static str {
        match self {
            Self::Busy => "Changes are still arriving. Your changes are kept. Try Save again.",
            Self::Moved => core::live_edit::MOVED,
            Self::Missing => "This item is no longer available. Your changes are kept.",
            Self::Access => "Could not write to the data folder. Your changes are kept.",
            Self::Invalid => "Could not read the saved data. Your changes are kept.",
            Self::Failed => "Could not save. Your changes are kept. Try again.",
            Self::WorkerStopped => "The save stopped. Your changes are kept. Try again.",
        }
    }
    pub fn not_kept_message(self) -> &'static str {
        match self {
            Self::Busy => "Changes are still arriving. The change was not saved.",
            Self::Moved => {
                "This task moved after the summary was updated. The change was not saved."
            }
            Self::Missing => "This item is no longer available. The change was not saved.",
            Self::Access => "Could not write to the data folder. The change was not saved.",
            Self::Invalid => "Could not read the saved data. The change was not saved.",
            Self::Failed => "Could not save. The change was not saved.",
            Self::WorkerStopped => "The save stopped. The change was not saved.",
        }
    }
}
#[derive(Clone, Copy)]
pub enum Field {
    Title,
    Owner,
    Due,
    Project,
    Mine,
}
#[derive(Clone)]
pub enum Target {
    Tick,
    Checkbox(TickAttempt),
    Choice(Box<ChoiceAttempt>),
    Task(String, usize, u64),
    Memory(String, u64),
    MemoryComment(String),
}
impl Target {
    fn matches(&self, s: &State) -> bool {
        match self {
            Self::Tick | Self::Checkbox(_) | Self::Choice(_) => true,
            Self::Memory(id, session) => {
                s.memory.editor_generation == *session && s.memory.cursor.as_ref() == Some(id)
            }
            Self::MemoryComment(id) => s.memory.comment_for.as_ref() == Some(id),
            Self::Task(row, index, session) => {
                s.tasks.editor_generation == *session
                    && s.tasks.panel == Some(super::tasks::Panel::Task((row.clone(), *index)))
            }
        }
    }
}
pub(super) type StoreAction = Box<dyn FnOnce(&TaskStore) -> io::Result<()> + Send>;
pub(super) type ProjectsAction = Box<dyn FnOnce(&TaskStore) -> io::Result<core::Projects> + Send>;

pub enum Job {
    Company {
        root: PathBuf,
        edit: super::companies::Edit,
    },
    V2 {
        store: TaskStore,
        task: Box<core::TaskItem>,
        source: PathBuf,
        edit: core::TaskV2Edit,
        choice: Option<Box<ChoiceAttempt>>,
        guard: Option<Box<RetryGuard>>,
    },
    /// A board move. The steps run one after the other in this one save, so the page takes in
    /// both at once.
    Move {
        store: TaskStore,
        ticks: core::StateStore,
        task: Box<core::TaskItem>,
        source: PathBuf,
        intent: core::MoveIntent,
        tick: Option<TickAttempt>,
        choice: Option<Box<ChoiceAttempt>>,
        guard: Option<Box<RetryGuard>>,
    },
    Grouping {
        store: TaskStore,
        by: core::TaskGrouping,
    },
    TeamEdit {
        store: TaskStore,
        original: Option<core::Team>,
        replacement: Option<core::Team>,
    },
    Redo {
        id: String,
    },
    Tick {
        store: core::StateStore,
        id: String,
        task: String,
        stable_id: String,
        on: bool,
    },
    ManualTick {
        store: TaskStore,
        id: String,
    },
    Task {
        store: TaskStore,
        row: String,
        index: usize,
        base: Value,
        mine: Value,
        source: Option<PathBuf>,
        field: Field,
        typed: String,
        close: bool,
        session: u64,
        choice: Option<Box<ChoiceAttempt>>,
        task: Option<Box<core::TaskItem>>,
        guard: Option<Box<RetryGuard>>,
    },
    Memory {
        store: MemoryStore,
        base: Box<MemoryRecord>,
        text: String,
        session: u64,
    },
    /// Staged Slice 3.0 routing hub job for People/Team graph edits (`3a`, `3c`).
    #[allow(dead_code)]
    Graph {
        store: TaskStore,
        run: StoreAction,
    },
    /// Staged Slice 3.0 routing hub job for Organization edits (`3b`).
    Org {
        store: TaskStore,
        run: StoreAction,
    },
    /// Staged Slice 3.0 routing hub job for Project metadata edits (`4a`, `4b`).
    #[allow(dead_code)]
    ProjectMeta {
        store: TaskStore,
        run: ProjectsAction,
    },
    /// Correlated context save for `project_workspace` (`4b`).
    ProjectContext {
        id: u64,
        store: TaskStore,
        run: ProjectsAction,
    },
    MemoryComment {
        store: MemoryStore,
        id: String,
        comment: String,
    },
}
impl Job {
    fn checkbox(&self) -> Option<&TickAttempt> {
        match self {
            Self::Move { tick, .. } => tick.as_ref().filter(|attempt| attempt.checkbox),
            _ => None,
        }
    }

    fn target(&self) -> Target {
        match self {
            Self::Company { .. }
            | Self::Tick { .. }
            | Self::ManualTick { .. }
            | Self::Grouping { .. }
            | Self::TeamEdit { .. }
            | Self::Redo { .. }
            | Self::Graph { .. }
            | Self::Org { .. }
            | Self::ProjectMeta { .. }
            | Self::ProjectContext { .. } => Target::Tick,
            Self::V2 { choice, .. } => choice.clone().map_or(Target::Tick, Target::Choice),
            Self::Move { choice, .. } => self
                .checkbox()
                .cloned()
                .map(Target::Checkbox)
                .or_else(|| choice.clone().map(Target::Choice))
                .unwrap_or(Target::Tick),
            Self::Task {
                row,
                index,
                session,
                choice,
                ..
            } => choice.clone().map_or_else(
                || Target::Task(row.clone(), *index, *session),
                Target::Choice,
            ),
            Self::Memory { base, session, .. } => Target::Memory(base.id.clone(), *session),
            Self::MemoryComment { id, .. } => Target::MemoryComment(id.clone()),
        }
    }
}
pub enum Completion {
    Company(Result<Box<core::companies::Companies>, String>),
    Redo(Result<core::notes::Admission, SaveError>),
    V2 {
        task: Box<core::TaskItem>,
        result: Result<Option<Box<core::EditView<core::Overrides>>>, SaveError>,
        added: Option<String>,
        waiting_text: Option<String>,
        choice: Option<Box<ChoiceAttempt>>,
        stale: Option<Box<core::Overrides>>,
    },
    Move {
        id: String,
        moved: Box<core::Moved>,
        error: Option<SaveError>,
        tick: Option<TickAttempt>,
        choice: Option<Box<ChoiceAttempt>>,
        stale: Option<Box<core::Overrides>>,
    },
    Preferences {
        teams: Option<core::Teams>,
        renamed_expansion: Option<(String, super::people::TeamExpansion)>,
        result: Result<(), SaveError>,
    },
    Tick {
        id: String,
        result: Result<Box<core::EditView<core::Saved>>, SaveError>,
    },
    ManualTick(Result<Box<core::EditView<core::Overrides>>, SaveError>),
    Task {
        row: String,
        index: usize,
        mine: Value,
        field: Field,
        typed: String,
        close: bool,
        session: u64,
        choice: Option<Box<ChoiceAttempt>>,
        task: Option<Box<core::TaskItem>>,
        result: Result<Option<Box<core::EditView<core::Overrides>>>, SaveError>,
        stale: Option<Box<core::Overrides>>,
    },
    Memory {
        id: String,
        text: String,
        session: u64,
        result: Result<Box<core::EditView<MemoryRecord>>, SaveError>,
    },
    Graph(Result<Arc<core::graph::GraphSnapshot>, String>),
    Org(Result<Arc<core::orgs::OrgsSnapshot>, String>),
    ProjectMeta(Result<Box<core::Projects>, String>),
    ProjectContext {
        id: u64,
        result: Result<Box<core::Projects>, String>,
    },
    MemoryComment {
        id: String,
        comment: String,
        result: Result<Option<RevisionRequest>, String>,
    },
    Failed(Target),
}
impl Completion {
    fn target(&self) -> Target {
        match self {
            Self::Company(_)
            | Self::Tick { .. }
            | Self::ManualTick(_)
            | Self::Preferences { .. }
            | Self::V2 { .. }
            | Self::Move { .. }
            | Self::Redo(_)
            | Self::Graph(_)
            | Self::Org(_)
            | Self::ProjectMeta(_)
            | Self::ProjectContext { .. } => Target::Tick,
            Self::Task {
                row,
                index,
                session,
                choice,
                ..
            } => choice.clone().map_or_else(
                || Target::Task(row.clone(), *index, *session),
                Target::Choice,
            ),
            Self::Memory { id, session, .. } => Target::Memory(id.clone(), *session),
            Self::MemoryComment { id, .. } => Target::MemoryComment(id.clone()),
            Self::Failed(t) => t.clone(),
        }
    }
}
pub(super) struct CompletionGuard<M> {
    fallback: Option<M>,
    wrap: fn(M) -> Event,
    events: Sender<Event>,
    waker: Option<super::Waker>,
}
impl<M> CompletionGuard<M> {
    pub(super) fn new(state: &State, wrap: fn(M) -> Event, fallback: M) -> Self {
        Self {
            fallback: Some(fallback),
            wrap,
            events: state.events_tx.clone(),
            waker: state.waker.clone(),
        }
    }

    pub(super) fn send(&self, message: M) {
        let _ = self.events.send((self.wrap)(message));
        if let Some(w) = &self.waker {
            w();
        }
    }

    pub(super) fn finish(&mut self, result: M) {
        self.fallback.take();
        self.send(result);
    }
}
impl<M> Drop for CompletionGuard<M> {
    fn drop(&mut self) {
        if let Some(fallback) = self.fallback.take() {
            self.send(fallback);
        }
    }
}
impl Job {
    /// Folds a move into a waiting move of the same card: one save for what the user chose last,
    /// with the status from before still applying where the later move names none.
    fn absorb_move(&mut self, next: &Job) -> bool {
        if self.checkbox().is_some()
            || next.checkbox().is_some()
            || matches!(self, Self::Move { guard: Some(_), .. })
            || matches!(next, Self::Move { guard: Some(_), .. })
        {
            return false;
        }
        let (
            Self::Move {
                task,
                intent,
                source,
                tick,
                choice,
                ..
            },
            Self::Move {
                task: newer,
                intent: later,
                source: newer_source,
                tick: later_tick,
                choice: later_choice,
                ..
            },
        ) = (self, next)
        else {
            return false;
        };
        // Legacy cards without a stable id can share text with another card, so they never fold:
        // each such move is saved on its own.
        if task.stable_id.is_empty()
            || task.meeting_id != newer.meeting_id
            || task.stable_id != newer.stable_id
            || task.manual != newer.manual
            || task.task != newer.task
        {
            return false;
        }
        *intent = intent.then(*later);
        *task = newer.clone();
        if later_tick.is_some() {
            tick.clone_from(later_tick);
        }
        if later_choice.is_some() {
            choice.clone_from(later_choice);
        }
        if !newer_source.as_os_str().is_empty() {
            source.clone_from(newer_source);
        }
        true
    }
}
impl State {
    /// A board move: queued behind whatever is saving, and folded into the move waiting just
    /// before it when that one is for the same card.
    pub(super) fn publish_move(&mut self, job: Job) {
        if let Some(job) = self.edit_queue.submit_merging(job, Job::absorb_move) {
            self.edit_busy = true;
            self.start_edit(job);
        }
    }
    pub(super) fn publish_edit(&mut self, job: Job) {
        if let Some(job) = self.edit_queue.submit(job) {
            self.edit_busy = true;
            self.start_edit(job);
        }
    }
    pub(super) fn save_blocks_task_navigation(&self) -> bool {
        self.edit_busy
            && (!self.tasks.checkbox_running
                || self
                    .edit_queue
                    .waiting
                    .iter()
                    .any(|job| job.checkbox().is_none()))
    }

    fn start_edit(&mut self, job: Job) {
        let renamed_expansion = match &job {
            Job::TeamEdit {
                original: Some(original),
                replacement: Some(replacement),
                ..
            } => self
                .people
                .team_expansion(original)
                .map(|expansion| (replacement.name.clone(), expansion)),
            _ => None,
        };
        self.tasks.checkbox_running = job.checkbox().is_some();
        let stopped = || String::from(SaveError::WorkerStopped.message());
        let fallback = match &job {
            Job::Org { .. } => Completion::Org(Err(stopped())),
            Job::ProjectContext { id, .. } => Completion::ProjectContext {
                id: *id,
                result: Err(stopped()),
            },
            _ => Completion::Failed(job.target()),
        };
        let mut guard = CompletionGuard::new(self, Event::Edited, fallback);
        let _ = std::thread::Builder::new()
            .name("save-edit".into())
            .spawn(move || {
                let completion = match job {
                    Job::Company { root, edit } => {
                        Completion::Company(edit.run(&root).map(Box::new).map_err(|e| {
                            core::validation_message(&e)
                                .map(str::to_string)
                                .unwrap_or_else(|| SaveError::from(&e).message().into())
                        }))
                    }
                    Job::V2 {
                        store,
                        task,
                        source,
                        edit,
                        choice,
                        guard,
                    } => {
                        let added = if let core::TaskV2Edit::AddSubtask(title) = &edit {
                            Some(title.clone())
                        } else {
                            None
                        };
                        let waiting_text = match &edit {
                            core::TaskV2Edit::Status(
                                core::TaskStatus::Waiting,
                                Some(core::WaitingOn {
                                    task_id: None,
                                    text: Some(text),
                                }),
                            ) => Some(text.clone()),
                            _ => None,
                        };
                        let (result, stale) = if let Some(guard) = guard {
                            match check_retry_guard(&store, None, &task, &guard) {
                                Ok(Some(overrides)) => (Ok(None), Some(overrides)),
                                Ok(None) => (
                                    store
                                        .edit_v2(&task, &source, edit)
                                        .map(|v| Some(Box::new(v)))
                                        .map_err(|e| SaveError::from(&e)),
                                    None,
                                ),
                                Err(e) => (Err(e), None),
                            }
                        } else {
                            (
                                store
                                    .edit_v2(&task, &source, edit)
                                    .map(|v| Some(Box::new(v)))
                                    .map_err(|e| SaveError::from(&e)),
                                None,
                            )
                        };
                        Completion::V2 {
                            task,
                            result,
                            added,
                            waiting_text,
                            choice,
                            stale,
                        }
                    }
                    Job::Move {
                        store,
                        ticks,
                        task,
                        source,
                        intent,
                        tick,
                        choice,
                        guard,
                    } => {
                        if let Some(guard) = guard {
                            match check_retry_guard(&store, Some(&ticks), &task, &guard) {
                                Ok(Some(overrides)) => Completion::Move {
                                    id: task.meeting_id.clone(),
                                    moved: Box::new(core::Moved::default()),
                                    error: None,
                                    tick,
                                    choice,
                                    stale: Some(overrides),
                                },
                                Ok(None) => {
                                    let (moved, error) =
                                        core::run_move(&store, &ticks, &task, &source, intent);
                                    Completion::Move {
                                        id: task.meeting_id.clone(),
                                        moved: Box::new(moved),
                                        error: error.map(|e| SaveError::from(&e)),
                                        tick,
                                        choice,
                                        stale: None,
                                    }
                                }
                                Err(e) => Completion::Move {
                                    id: task.meeting_id.clone(),
                                    moved: Box::new(core::Moved::default()),
                                    error: Some(e),
                                    tick,
                                    choice,
                                    stale: None,
                                },
                            }
                        } else {
                            let (moved, error) =
                                core::run_move(&store, &ticks, &task, &source, intent);
                            Completion::Move {
                                id: task.meeting_id.clone(),
                                moved: Box::new(moved),
                                error: error.map(|e| SaveError::from(&e)),
                                tick,
                                choice,
                                stale: None,
                            }
                        }
                    }
                    Job::Grouping { store, by } => Completion::Preferences {
                        teams: None,
                        renamed_expansion: None,
                        result: store.save_grouping(by).map_err(|e| SaveError::from(&e)),
                    },
                    Job::TeamEdit {
                        store,
                        original,
                        replacement,
                    } => match store.edit_team(original.as_ref(), replacement.as_ref()) {
                        Ok(teams) => Completion::Preferences {
                            teams: Some(teams),
                            renamed_expansion,
                            result: Ok(()),
                        },
                        Err(e) => Completion::Preferences {
                            teams: None,
                            renamed_expansion: None,
                            result: Err(SaveError::from(&e)),
                        },
                    },
                    Job::Redo { id } => Completion::Redo(
                        core::notes::request(&id, core::notes::Request::RedoTasks)
                            .map_err(|e| SaveError::from(&e)),
                    ),
                    Job::Tick {
                        store,
                        id,
                        task,
                        stable_id,
                        on,
                    } => Completion::Tick {
                        result: store
                            .set_task_tick_view(&id, &task, &stable_id, on)
                            .map(Box::new)
                            .map_err(|e| SaveError::from(&e)),
                        id,
                    },
                    Job::ManualTick { store, id } => Completion::ManualTick(
                        store
                            .toggle_manual_view(&id)
                            .map(Box::new)
                            .map_err(|e| SaveError::from(&e)),
                    ),
                    Job::Task {
                        store,
                        row,
                        index,
                        base,
                        mine,
                        source,
                        field,
                        typed,
                        close,
                        session,
                        choice,
                        task,
                        guard,
                    } => {
                        let (result, stale) = if let (Some(guard), Some(task)) =
                            (guard, task.as_deref())
                        {
                            match check_retry_guard(&store, None, task, &guard) {
                                Ok(Some(overrides)) => (Ok(None), Some(overrides)),
                                Ok(None) => (
                                    store
                                        .merge_task(&row, index, &base, &mine, source.as_deref())
                                        .map(|v| Some(Box::new(v)))
                                        .map_err(|e| SaveError::from(&e)),
                                    None,
                                ),
                                Err(e) => (Err(e), None),
                            }
                        } else {
                            (
                                store
                                    .merge_task(&row, index, &base, &mine, source.as_deref())
                                    .map(|v| Some(Box::new(v)))
                                    .map_err(|e| SaveError::from(&e)),
                                None,
                            )
                        };
                        Completion::Task {
                            row,
                            index,
                            mine,
                            field,
                            typed,
                            close,
                            session,
                            choice,
                            task,
                            result,
                            stale,
                        }
                    }
                    Job::Memory {
                        store,
                        base,
                        text,
                        session,
                    } => {
                        let result = store
                            .merge_edit(&base, &text)
                            .map(Box::new)
                            .map_err(|e| SaveError::from(&e));
                        Completion::Memory {
                            id: base.id.clone(),
                            text,
                            session,
                            result,
                        }
                    }
                    Job::Graph { store, run } => Completion::Graph(
                        run(&store)
                            .and_then(|()| store.graph_snapshot())
                            .map_err(hub_error),
                    ),
                    Job::Org { store, run } => Completion::Org(
                        run(&store)
                            .and_then(|()| store.orgs_snapshot())
                            .map_err(hub_error),
                    ),
                    Job::ProjectMeta { store, run } => {
                        Completion::ProjectMeta(run(&store).map(Box::new).map_err(hub_error))
                    }
                    Job::ProjectContext { id, store, run } => Completion::ProjectContext {
                        id,
                        result: run(&store).map(Box::new).map_err(hub_error),
                    },
                    Job::MemoryComment { store, id, comment } => {
                        let result = store.comment_proposal(&id, &comment).map_err(|e| {
                            core::validation_message(&e)
                                .map(str::to_string)
                                .unwrap_or_else(|| SaveError::from(&e).message().into())
                        });
                        Completion::MemoryComment {
                            id,
                            comment,
                            result,
                        }
                    }
                };
                guard.finish(completion);
            });
    }
    pub(super) fn edit_finished(&mut self, completion: Completion) {
        self.edit_busy = false;
        self.tasks.checkbox_running = false;
        self.apply_completion(completion);
        if let Some(next) = self.edit_queue.finish() {
            self.edit_busy = true;
            self.start_edit(next);
        }
        self.memory_close_after_edit();
    }
    fn apply_completion(&mut self, completion: Completion) {
        if !completion.target().matches(self) {
            self.request_refresh();
            return;
        }
        match completion {
            Completion::Company(result) => match result {
                Ok(data) => {
                    self.companies.apply_catalog_read(Some(*data));
                    if let Some(id) = &self.companies.selected
                        && !self.orgs.orgs.contains_key(&self.orgs.resolve_org_id(id).0)
                        && !self.companies.data.catalog.records.contains_key(id)
                    {
                        self.companies.selected = self.companies.merge_into.clone();
                        self.question = Default::default();
                        self.load_saved();
                    }
                    self.companies.editing = false;
                    self.companies.merging = false;
                    self.companies.person = None;
                    self.companies.notice = None;
                }
                Err(e) => self.companies.notice = Some(e),
            },
            Completion::Redo(result) => {
                self.tasks.notice = Some(
                    match result {
                        Ok(core::notes::Admission::Skipped) => "Tasks were not queued. Try again after the next refresh.",
                        Ok(core::notes::Admission::Queued(_) | core::notes::Admission::Existing(_)) => "Tasks queued. Your changes will be kept.",
                        Err(_) => {
                            "Could not queue tasks. Check Meeting summary in Settings, then try again."
                        }
                    }
                    .into(),
                );
            }
            Completion::Preferences {
                teams,
                renamed_expansion,
                result,
            } => match result {
                Ok(()) => {
                    self.hex.shell.saved =
                        Some(std::time::Instant::now() + std::time::Duration::from_secs(2));
                    if let Some(teams) = teams {
                        self.people
                            .reconcile_team_expansion(&teams, renamed_expansion);
                        self.tasks.teams = teams;
                        self.tasks.teams_notice = Some("Teams saved".into());
                        self.people.team_editor = None;
                        self.tasks.team_name = rune::TextEdit::default();
                        self.tasks.team_members = rune::TextEdit::default();
                        self.tasks.team_aliases = rune::TextEdit::default();
                    }
                    self.rebuild_tasks();
                }
                Err(e) => {
                    self.tasks.teams_notice = Some(e.message().into());
                    self.tasks.notice = Some(e.message().into());
                }
            },
            Completion::Tick { id, result } => match result {
                Ok(view) => {
                    if view.generation == core::mutation_generation() {
                        self.tasks
                            .checked
                            .insert(id.clone(), view.value.checked.clone());
                        if self.ask_key() == id {
                            self.saved = view.value;
                        }
                        self.rebuild_tasks();
                    }
                }
                Err(e) => self.notice = Some(e.message().into()),
            },
            Completion::V2 {
                task,
                result,
                added,
                waiting_text,
                choice,
                stale,
            } => {
                if let Some(overrides) = stale {
                    self.tasks.overrides = *overrides;
                    if let Some(attempt) = choice {
                        self.finish_task_choice(*attempt, None, true, None);
                    }
                    self.rebuild_tasks();
                } else {
                    match result {
                        Ok(view) => {
                            if let Some(view) = view
                                && view.generation == core::mutation_generation()
                            {
                                self.tasks.overrides = view.value;
                                self.rebuild_tasks();
                            }
                            if added
                                .is_some_and(|title| self.tasks.subtask_input.text.trim() == title)
                            {
                                self.tasks.subtask_input = Default::default();
                            }
                            if let Some(text) = waiting_text {
                                if self.tasks.waiting_input.text.trim() == text {
                                    self.tasks.ui.waiting_text = false;
                                    self.tasks.waiting_input = Default::default();
                                }
                                self.clear_task_choice_for(&task, &ChoiceSlot::Waiting);
                            }
                            if let Some(attempt) = choice {
                                self.finish_task_choice(*attempt, None, false, None);
                            }
                        }
                        Err(e) => {
                            if let Some(attempt) = choice {
                                self.finish_task_choice(*attempt, Some(e), false, None);
                            } else {
                                self.tasks.notice = Some(e.message().into());
                            }
                        }
                    }
                }
            }
            Completion::Move {
                id,
                moved,
                error,
                tick,
                choice,
                stale,
            } => {
                if let Some(overrides) = stale {
                    self.tasks.overrides = *overrides;
                    if let Some(attempt) = tick {
                        self.finish_task_tick(attempt, None, None);
                    }
                    if let Some(attempt) = choice {
                        self.finish_task_choice(*attempt, None, true, None);
                    }
                    self.rebuild_tasks();
                } else {
                    let tick_saved =
                        moved.ticks.is_some() || (moved.overrides.is_some() && error.is_some());
                    // Both steps wrote, so only the newest view is current. The tick view is
                    // older than the status view by one write and is taken with it.
                    let newest = moved
                        .overrides
                        .as_ref()
                        .map(|v| v.generation)
                        .into_iter()
                        .chain(moved.ticks.as_ref().map(|v| v.generation))
                        .max();
                    if newest == Some(core::mutation_generation()) {
                        let core::Moved { ticks, overrides } = *moved;
                        if let Some(view) = ticks {
                            self.tasks
                                .checked
                                .insert(id.clone(), view.value.checked.clone());
                            if self.ask_key() == id {
                                self.saved = view.value;
                            }
                        }
                        if let Some(view) = overrides {
                            self.tasks.overrides = view.value;
                        }
                    }
                    let checkbox = tick.as_ref().is_some_and(|attempt| attempt.checkbox);
                    if let Some(attempt) = tick {
                        self.finish_task_tick(attempt, newest, error);
                    }
                    let has_choice = choice.is_some();
                    if let Some(attempt) = choice {
                        self.finish_task_choice(
                            *attempt,
                            error,
                            false,
                            tick_saved.then_some(false),
                        );
                    }
                    if let Some(e) = error
                        && !has_choice
                        && (!checkbox || e == SaveError::WorkerStopped)
                    {
                        self.tasks.notice = Some(e.not_kept_message().into());
                    }
                    self.rebuild_tasks();
                }
            }
            Completion::ManualTick(result) => match result {
                Ok(view) => {
                    if view.generation == core::mutation_generation() {
                        self.tasks.overrides = view.value;
                        self.rebuild_tasks();
                    }
                }
                Err(e) => self.notice = Some(e.message().into()),
            },
            Completion::Failed(Target::Tick) => {
                self.notice = Some(SaveError::WorkerStopped.message().into())
            }
            Completion::Failed(Target::Checkbox(attempt)) => {
                let stopped = SaveError::WorkerStopped;
                self.finish_task_tick(attempt, None, Some(stopped));
                self.tasks.notice = Some(stopped.not_kept_message().into());
                if self.view != super::tasks::View::Tasks {
                    self.notice = Some(stopped.not_kept_message().into());
                }
                self.rebuild_tasks();
            }
            Completion::Failed(Target::Choice(attempt)) => {
                self.finish_task_choice(*attempt, Some(SaveError::WorkerStopped), false, None);
                self.rebuild_tasks();
            }
            Completion::Task {
                row,
                index,
                mine,
                field,
                typed,
                close,
                session,
                choice,
                task,
                result,
                stale,
            } => {
                if let Some(overrides) = stale {
                    self.tasks.overrides = *overrides;
                    if let Some(attempt) = choice {
                        self.finish_task_choice(*attempt, None, true, None);
                    }
                    self.rebuild_tasks();
                } else {
                    match result {
                        Ok(view) => {
                            let panel_matches = self.tasks.editor_generation == session
                                && self.tasks.panel
                                    == Some(super::tasks::Panel::Task((row.clone(), index)));
                            if let Some(view) = view {
                                if panel_matches {
                                    let opened =
                                        self.tasks.edit_item.as_ref().filter(|t| !t.manual);
                                    let saved = if let Some(item) = opened {
                                        serde_json::to_value(view.value.match_task(
                                            &row,
                                            &item.stable_id,
                                            mine["task"].as_str().unwrap_or(&item.task),
                                            index,
                                        ))
                                        .unwrap_or_default()
                                    } else {
                                        core::live_edit::task_value(&view.value, &row, index)
                                    };
                                    core::live_edit::advance_base(
                                        &mut self.tasks.edit_base,
                                        &mine,
                                        &saved,
                                    );
                                }
                                if view.generation == core::mutation_generation() {
                                    self.tasks.overrides = view.value;
                                    self.rebuild_tasks();
                                }
                            }
                            if let Some(attempt) = choice {
                                self.finish_task_choice(*attempt, None, false, None);
                            } else {
                                if let Some(task) = task.as_deref()
                                    && let Some(slot) = match field {
                                        Field::Owner | Field::Mine => Some(ChoiceSlot::Owner),
                                        Field::Due => Some(ChoiceSlot::Due),
                                        Field::Project => Some(ChoiceSlot::Project),
                                        Field::Title => None,
                                    }
                                {
                                    self.clear_task_choice_for(task, &slot);
                                }
                                self.tasks.edit_failed = false;
                                self.tasks.notice = None;
                            }
                            if panel_matches {
                                let description_unchanged = !matches!(field, Field::Title)
                                    || self.tasks.inputs.description.text
                                        == mine["description"]
                                            .as_str()
                                            .unwrap_or(&self.tasks.edit_description);
                                let input = match field {
                                    Field::Title => &mut self.tasks.inputs.title,
                                    Field::Owner | Field::Mine => &mut self.tasks.inputs.owner,
                                    Field::Due => &mut self.tasks.inputs.due,
                                    Field::Project => &mut self.tasks.inputs.project,
                                };
                                let unchanged = input.text == typed && description_unchanged;
                                if matches!(field, Field::Title) {
                                    if unchanged {
                                        self.tasks.ui.title_edit = false;
                                        self.tasks.ui.description_edit = false;
                                    }
                                    if let Some(title) = mine["title"].as_str() {
                                        self.tasks.edit_title = title.into();
                                    }
                                    if let Some(description) = mine["description"].as_str() {
                                        self.tasks.edit_description = description.into();
                                    }
                                } else if unchanged {
                                    *input = Default::default();
                                    match field {
                                        Field::Owner | Field::Mine => {
                                            self.tasks.ui.owner_edit = false
                                        }
                                        Field::Project => self.tasks.ui.new_project = false,
                                        _ => {}
                                    }
                                }
                                if close && unchanged {
                                    self.close_panel();
                                }
                            }
                        }
                        Err(e) => {
                            if let Some(attempt) = choice {
                                self.finish_task_choice(*attempt, Some(e), false, None);
                            } else {
                                self.tasks.edit_failed = true;
                                self.tasks.notice = Some(e.message().into());
                            }
                        }
                    }
                }
            }
            Completion::Memory {
                id, text, result, ..
            } => match result {
                Ok(view) => {
                    let record = view.value;
                    if view.generation == core::mutation_generation() {
                        self.memory.replace_record(&id, &record);
                    }
                    self.memory.edit_base = Some(record);
                    self.memory.errors.remove(&id);
                    self.memory.notice = None;
                    if self.memory.edit.text == text {
                        self.memory.editing = false;
                        self.memory.edit = Default::default();
                        self.memory.edit_sent = None;
                    }
                }
                Err(e) => {
                    let msg = e.message().to_string();
                    self.memory.errors.insert(id, msg.clone());
                    self.memory_close_note_error(msg);
                }
            },
            Completion::MemoryComment {
                id,
                comment,
                result,
            } => match result {
                Ok(request) => {
                    self.memory.errors.remove(&id);
                    if self.memory.comment_for.as_deref() == Some(id.as_str())
                        && self.memory.comment.text == comment
                    {
                        self.memory.cancel_comment();
                    }
                    if !self.memory.close_guard.saving {
                        self.refresh_memory(false);
                        if let Some(request) = request {
                            self.start_rewrite(&id, request);
                        }
                    }
                }
                Err(error) => {
                    self.memory.errors.insert(id, error.clone());
                    self.memory_close_note_error(error);
                }
            },
            Completion::Graph(result) => match result {
                Ok(snapshot) => {
                    self.graph = snapshot;
                    self.notice = None;
                }
                Err(error) => self.notice = Some(error),
            },
            Completion::Org(result) => match result {
                Ok(snapshot) => {
                    self.orgs = snapshot;
                    self.notice = None;
                    self.org_saved();
                }
                Err(error) => {
                    self.org_failed(&error);
                    self.notice = Some(error);
                }
            },
            Completion::ProjectMeta(result) => match result {
                Ok(projects) => {
                    self.tasks.projects = *projects;
                    self.refresh_areas();
                    self.notice = None;
                }
                Err(error) => self.notice = Some(error),
            },
            Completion::ProjectContext { id, result } => match result {
                Ok(projects) => {
                    self.tasks.projects = *projects;
                    self.project_workspace.context_save_finished(id, Ok(()));
                    self.refresh_areas();
                    self.notice = None;
                }
                Err(error) => {
                    self.project_workspace
                        .context_save_finished(id, Err(error.clone()));
                    self.notice = Some(error);
                }
            },
            Completion::Failed(Target::Memory(id, _)) => {
                let msg = SaveError::WorkerStopped.message().to_string();
                self.memory.errors.insert(id, msg.clone());
                self.memory_close_note_error(msg);
            }
            Completion::Failed(Target::MemoryComment(id)) => {
                let msg = SaveError::WorkerStopped.message().to_string();
                self.memory.errors.insert(id, msg.clone());
                self.memory_close_note_error(msg);
            }
            Completion::Failed(Target::Task(..)) => {
                self.tasks.edit_failed = true;
                self.tasks.notice = Some(SaveError::WorkerStopped.message().into());
            }
        }
        self.request_refresh();
    }
}

fn check_retry_guard(
    store: &TaskStore,
    ticks: Option<&core::StateStore>,
    task: &core::TaskItem,
    guard: &RetryGuard,
) -> Result<Option<Box<core::Overrides>>, SaveError> {
    let overrides = store.load_overrides().map_err(|e| SaveError::from(&e))?;
    let checked = if let Some(ticks) = ticks
        && !task.manual
        && guard.needs_ticks()
    {
        Some(
            ticks
                .load(&task.meeting_id)
                .map_err(|e| SaveError::from(&e))?
                .checked,
        )
    } else {
        None
    };
    if guard.matches(task, &overrides, checked.as_ref()) {
        Ok(None)
    } else {
        Ok(Some(Box::new(overrides)))
    }
}

fn hub_error(e: io::Error) -> String {
    core::validation_message(&e)
        .map(str::to_string)
        .unwrap_or_else(|| SaveError::from(&e).message().into())
}

#[cfg(test)]
mod tests {
    use super::SaveQueue;
    use sidenote::core::{BoardColumn, MoveIntent};

    /// The merge a board move gets, on a stand-in job of (card, intent).
    fn fold(last: &mut (&'static str, MoveIntent), next: &(&'static str, MoveIntent)) -> bool {
        if last.0 != next.0 {
            return false;
        }
        last.1 = last.1.then(next.1);
        true
    }

    #[test]
    fn moves_queued_through_done_save_the_final_column_and_keep_the_old_status() {
        use BoardColumn::{Done, Review, Todo, Waiting};
        let mut q = SaveQueue::default();
        // Something else is saving, so every move waits.
        assert!(q.submit(("other", MoveIntent::default())).is_some());
        // Review -> Done, then Done -> Waiting on, then Waiting on -> Done again, then To do.
        for to in [Done, Waiting, Done, Todo] {
            assert!(q.submit_merging(("a", MoveIntent::to(to)), fold).is_none());
        }
        // One job waits, and it holds the last choice.
        assert_eq!(q.waiting(), 1);
        assert_eq!(q.finish(), Some(("a", MoveIntent::to(Todo))));
        assert_eq!(q.finish(), None);
        // A card moved to Done and nowhere else keeps the status under the tick.
        assert!(q.submit(("other", MoveIntent::default())).is_some());
        q.submit_merging(("b", MoveIntent::to(Review)), fold);
        q.submit_merging(("b", MoveIntent::to(Done)), fold);
        let (_, intent) = q.finish().unwrap();
        assert_eq!(intent.done, Some(true));
        assert_eq!(intent.status, MoveIntent::to(Review).status);
    }

    #[test]
    fn rapid_x_presses_queue_one_job_that_ends_on_the_last_press() {
        let mut q = SaveQueue::default();
        // Something is saving; the card is open on disk.
        assert!(q.submit(("other", MoveIntent::default())).is_some());
        let mut will_be = false;
        for press in 1..=5 {
            will_be = !will_be;
            // Each press sets the opposite of what the card will be after the earlier ones.
            assert!(
                q.submit_merging(("a", MoveIntent::tick(will_be)), fold)
                    .is_none(),
                "press {press}"
            );
        }
        // One job holds the last press: five presses end done, and a sixth ends open.
        assert_eq!(q.waiting(), 1);
        assert_eq!(q.finish(), Some(("a", MoveIntent::tick(true))));
        assert_eq!(q.finish(), None);
        assert!(q.submit(("other", MoveIntent::default())).is_some());
        for on in [true, false] {
            q.submit_merging(("a", MoveIntent::tick(on)), fold);
        }
        assert_eq!(q.finish(), Some(("a", MoveIntent::tick(false))));
    }

    #[test]
    fn moves_of_different_cards_or_split_by_another_save_do_not_merge() {
        use BoardColumn::{Done, Todo};
        let mut q = SaveQueue::default();
        assert!(q.submit(("x", MoveIntent::default())).is_some());
        q.submit_merging(("a", MoveIntent::to(Done)), fold);
        q.submit_merging(("b", MoveIntent::to(Done)), fold);
        q.submit_merging(("a", MoveIntent::to(Todo)), fold);
        // a, b, a stay in the order they were made.
        assert_eq!(q.waiting(), 3);
        assert_eq!(q.finish().map(|j| j.0), Some("a"));
        assert_eq!(q.finish().map(|j| j.0), Some("b"));
        assert_eq!(q.finish().map(|j| j.1), Some(MoveIntent::to(Todo)));
        assert_eq!(q.finish(), None);
        // An idle queue runs a move at once, never folds it.
        assert!(q.is_idle());
        assert!(
            q.submit_merging(("a", MoveIntent::to(Done)), fold)
                .is_some()
        );
    }

    #[test]
    fn a_second_save_waits_instead_of_being_dropped() {
        let mut q = SaveQueue::default();
        assert_eq!(q.submit("first"), Some("first"));
        assert_eq!(q.submit("second"), None);
        assert_eq!(q.submit("third"), None);
        assert_eq!(q.waiting(), 2);
        // Each finish hands over the next job in the order they were made.
        assert_eq!(q.finish(), Some("second"));
        assert_eq!(q.finish(), Some("third"));
        assert_eq!(q.finish(), None);
        assert_eq!(q.waiting(), 0);
    }

    #[test]
    fn an_idle_queue_starts_the_next_save_at_once() {
        let mut q = SaveQueue::default();
        assert_eq!(q.submit(1), Some(1));
        assert_eq!(q.finish(), None);
        assert_eq!(q.submit(2), Some(2));
        // A save made while the running one finishes still runs: the queue stays busy until
        // it is empty.
        assert_eq!(q.submit(3), None);
        assert_eq!(q.finish(), Some(3));
        assert_eq!(q.submit(4), None);
        assert_eq!(q.finish(), Some(4));
        assert_eq!(q.finish(), None);
    }

    #[test]
    fn hub_jobs_update_graph_org_and_project_meta_snapshots() {
        use crate::ui::{Event, State};
        use sidenote::core::TaskStore;
        use std::{fs, time::Duration};

        let root = tempfile::tempdir().unwrap();
        let dev = serde_json::json!({"id": "1".repeat(32), "name": "dev-1"});
        fs::write(
            root.path().join("device.json"),
            serde_json::to_vec(&dev).unwrap(),
        )
        .unwrap();
        let store = TaskStore::new(root.path().to_path_buf());
        store
            .update_projects(|p| p.projects.push("Alpha".into()))
            .unwrap();
        let alpha_id = sidenote::core::areas::project_id("Alpha");
        let detect = crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);
        let mut state = State::new_in(
            Some(sidenote::core::StateStore::new(root.path().to_path_buf())),
            false,
        );
        crate::ui::hex::SKIP_INSTALL_DETECT.set(detect);

        state.publish_edit(super::Job::Graph {
            store: store.clone(),
            run: Box::new(|ts| {
                ts.update_graph(
                    sidenote::core::graph::key::<sidenote::core::graph::PersonName>(&["p1"])?,
                    |n| n.display_name = "Avery".into(),
                )
                .map(drop)
            }),
        });
        state.publish_edit(super::Job::Org {
            store: store.clone(),
            run: Box::new(|ts| ts.update_org("o1", |o| o.name = "Acme".into()).map(drop)),
        });
        let pin_id = alpha_id.clone();
        state.publish_edit(super::Job::ProjectMeta {
            store: store.clone(),
            run: Box::new(move |ts| {
                ts.update_project_pin(&pin_id, |p| {
                    p.pinned = true;
                    p.pin_order = Some(1);
                })
            }),
        });

        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut done = 0;
        while done < 3 {
            let rem = deadline.saturating_duration_since(std::time::Instant::now());
            if let Event::Edited(completion) = state
                .events_rx
                .recv_timeout(rem)
                .expect("hub edit completion")
            {
                state.edit_finished(completion);
                done += 1;
            }
        }
        assert!(!state.edit_busy);
        assert!(
            state.notice.is_none(),
            "unexpected notice: {:?}",
            state.notice
        );
        assert_eq!(state.graph.person_names["p1"].data.display_name, "Avery");
        assert_eq!(state.orgs.orgs["o1"].data.name, "Acme");
        let cat = state.tasks.projects.area_catalog().unwrap();
        assert!(
            cat.project_meta[&alpha_id]
                .pin
                .as_ref()
                .unwrap()
                .data
                .pinned
        );
    }
}
