//! The Tasks view: every to-do from every meeting (and the ones added by hand) in one grouped
//! list, one dense line each. A row opens a panel on the right, which also holds the add form.
use super::kit::tokens::{Elevation, Radius, Size, Space, corner, row_height};
use super::{
    PendingScroll, State, cards,
    edit_worker::{Job, SaveError},
    icons,
    list::flat,
    roles,
    theme::{PAGE_TITLE, Palette, display},
    widgets::{
        SIDE_GUTTER, label, menu_row, menu_surface, page_notices, page_shell, pane_edge,
        pane_layout, pane_open, panel_frame, panel_top, pressable, quiet_button, spaced_caps,
        state::empty_state,
    },
};
use crate::ui::kit::line_input::{self, LineInput};
use chrono::{Duration, Local, NaiveDate};
use rune::{Align, El, Key, KeyEvent, Side, TextEdit, TextStyle, Tx, col, el, row, text};
use rune_kit::{Kit, Menu, MenuItem, Placement, TextInput};
use sidenote::core::{
    self, DoneFilter, DueBucket, GroupKind, MANUAL, ManualTask, Meeting, Overrides, Pipeline,
    Projects, TaskCounts, TaskGroup, TaskGrouping, TaskItem, TaskOverride, TaskStore, TaskView,
    UNSORTED, Urgency, Who,
};
use std::{
    collections::{BTreeSet, HashMap},
    path::PathBuf,
};

#[path = "tasks_board.rs"]
mod board;
pub use board::FilterMenu;

/// What the cached board was built from: the list and the moves (by revision), the filters, and
/// the diary selection.
pub type BoardKey = (u64, u64, core::TaskFilter, Option<String>);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum View {
    Home,
    Meetings,
    Tasks,
    People,
}

impl View {
    pub(super) fn is_base(self) -> bool {
        matches!(self, Self::Home | Self::Meetings)
    }
}

/// A project name being edited in its group header.
pub struct Rename {
    pub from: String,
    notice: Option<String>,
}
pub enum DueChoice {
    Date(NaiveDate),
    /// Show no date at all.
    Clear,
    /// Go back to the date the summary gave.
    Reset,
}

/// What the right-hand panel shows.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Panel {
    /// One task: its properties and where it came from.
    Task(RowId),
    /// The form for a task added by hand.
    Add,
}

enum PendingOpen {
    Task {
        id: String,
        index: usize,
        expected: Option<TaskIdentity>,
        timing: super::Operation,
    },
    Add,
    Close,
}

/// The panel's open menus and typed-in alternatives. Reset whenever the panel opens a task.
#[derive(Default)]
pub struct PanelUi {
    pub waiting_menu: bool,
    /// Keep editors mounted while focus moves to Save or Cancel.
    pub title_edit: bool,
    pub description_edit: bool,
    pub due_open: bool,
    pub status_menu: bool,
    pub advanced: bool,
    pub subtask_add: bool,
    pub waiting_text: bool,
    pub project_menu: bool,
    pub owner_menu: bool,
    /// "New project..." swaps the project menu for a text box.
    pub new_project: bool,
    /// "Someone else..." swaps the owner menu for a text box.
    pub owner_edit: bool,
    /// A problem with the title, shown under it.
    pub error: Option<String>,
    /// A date that could not be read, shown under the due date.
    pub due_error: Option<String>,
}
/// The panel's text boxes. They live outside the `Option` so a keystroke that arrives after
/// the panel closes has somewhere harmless to go.
#[derive(Default)]
pub struct PanelInputs {
    pub title: TextEdit,
    pub description: TextEdit,
    pub due: TextEdit,
    pub owner: TextEdit,
    pub project: TextEdit,
}

pub type RowId = (String, usize);

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct TaskIdentity {
    stable_id: String,
    text: String,
}

impl From<&TaskItem> for TaskIdentity {
    fn from(task: &TaskItem) -> Self {
        Self {
            stable_id: task.stable_id.clone(),
            text: task.task.clone(),
        }
    }
}

fn list_row_key(task: &TaskItem) -> String {
    if task.manual {
        format!("{}-0", task.meeting_id)
    } else if task.stable_id.is_empty() {
        format!("{}-{}", task.meeting_id, task.index)
    } else {
        format!("{}-id-{}", task.meeting_id, task.stable_id)
    }
}

type TickKey = (String, String, usize);

fn tick_key(task: &TaskItem) -> TickKey {
    (
        task.meeting_id.clone(),
        core::diary::task_identity(task),
        task.index,
    )
}

#[derive(Clone)]
pub struct TickAttempt {
    key: TickKey,
    sequence: u64,
    on: bool,
    pub(super) checkbox: bool,
}

#[derive(Clone, Copy)]
enum TickState {
    Pending,
    Retrying,
    Failed { on: bool, error: SaveError },
}

struct TickWrite {
    sequence: u64,
    task: Box<TaskItem>,
    state: TickState,
}

#[derive(Default)]
struct PendingTaskMove {
    intent: core::MoveIntent,
    tick_sequence: u64,
    saved_tick: Option<bool>,
    reload_tick: bool,
    feedback: Option<TickWrite>,
}

impl PendingTaskMove {
    fn has_failed_tick(&self) -> bool {
        self.feedback
            .as_ref()
            .is_some_and(|write| matches!(write.state, TickState::Failed { .. }))
    }
}

/// What the app was asked to do when an unsaved draft held it up.
pub(super) enum AfterSave {
    Close,
    Install(super::updates::InstallRun),
    /// An automatic install waiting for its answer. Dropping the sender refuses it.
    Admit(std::sync::mpsc::Sender<bool>),
}

pub struct TasksState {
    pub store: TaskStore,
    pub pipeline: Pipeline,
    pub projects: Projects,
    pub overrides: Overrides,
    pub checked: HashMap<String, BTreeSet<String>>,
    tick_sequence: u64,
    pub(super) checkbox_running: bool,
    pub(super) title_saving: bool,
    pending_open: Option<PendingOpen>,
    /// What runs once the running save ends or the user answers the unsaved-text prompt.
    pub(super) closing: Option<AfterSave>,
    /// Every task, cleared or not. Meeting views and Ask read this one.
    pub all: Vec<TaskItem>,
    /// The tasks the page lists: `all` without the cleared ones, unless `show_cleared`.
    pub items: Vec<TaskItem>,
    /// Project names to offer when moving a task.
    pub names: Vec<String>,
    pub counts: TaskCounts,
    pub today: NaiveDate,
    pub grouping: TaskGrouping,
    pub grouping_loaded: bool,
    pub teams: core::Teams,
    pub team_name: TextEdit,
    pub team_members: TextEdit,
    pub team_aliases: TextEdit,
    pub teams_notice: Option<String>,
    pub clear_confirm: Option<i64>,
    pub subtask_input: TextEdit,
    pub waiting_input: TextEdit,
    pub group_menu: bool,
    pub filters_menu: bool,
    pub status_menu: bool,
    pub expanded_subtasks: BTreeSet<RowId>,
    pub redo_menu: bool,
    pub redo_confirm: Option<String>,
    pub redo_problem: Option<String>,
    pub done: DoneFilter,
    pub who: Who,
    pub include_unassigned: bool,
    /// Tasks from meetings before this day are cleared (`tasks-settings.json`).
    pub cutoff: Option<NaiveDate>,
    /// Show the cleared tasks again. Kept for this session only.
    pub show_cleared: bool,
    pub cleared_menu: bool,
    pub search: TextEdit,
    pub panel: Option<Panel>,
    pub ui: PanelUi,
    pub inputs: PanelInputs,
    pub edit_base: serde_json::Value,
    pub edit_title: String,
    pub edit_description: String,
    pub show_full_titles: bool,
    pub titles_notice: bool,
    pub edit_item: Option<TaskItem>,
    pub edit_failed: bool,
    pub editor_generation: u64,
    /// The project the add form files the task under. None is Unsorted.
    pub add_project: Option<String>,
    /// The project the add form opened with, before the user chose one.
    add_project_offered: Option<String>,
    /// A close, an install or another task waits for an answer about the add form.
    add_asking: bool,
    pub rename_input: TextEdit,
    pub rename: Option<Rename>,
    pub notice: Option<String>,
    /// The row under the pointer.
    pub hovered: Option<RowId>,
    /// The selected row: moved with the keyboard, set by opening a task.
    pub cursor: Option<RowId>,
    list_cursor: Option<TickKey>,
    /// A task just added, until its row can show, and the key its form returns focus to.
    added: Option<(RowId, String)>,
    pub keyboard: bool,
    /// Folded groups, by `TaskGroup::key`. Kept for this session only.
    pub collapsed: BTreeSet<String>,
    /// The board's Done column is open.
    pub done_open: bool,
    pub diary_filter: Option<core::diary::TaskSelection>,
    pub diary_label: Option<String>,
    /// List or board. Remembered for this PC in `local/ui.json`.
    pub layout: core::TasksLayout,
    /// The column a narrow board shows under its tabs.
    pub board_tab: core::BoardColumn,
    /// The card whose Move menu is open.
    pub board_menu: Option<RowId>,
    /// Task moves awaiting an applied snapshot, with any row failure kept for retry.
    board_pending: HashMap<TickKey, PendingTaskMove>,
    /// The card whose own controls last had the keyboard, for showing its Move button.
    pub card_focus: Option<RowId>,
    /// Counts changes to the task list, and to `board_pending`. The column grouping and the
    /// filter options are worked out from these once per change, then reused by every frame.
    pub items_rev: u64,
    pub pending_rev: u64,
    pub board_cache: std::cell::RefCell<Option<(BoardKey, std::rc::Rc<core::BoardView>)>>,
    pub options_cache: std::cell::RefCell<Option<board::OptionsCache>>,
    /// Meeting and stable task identity of the card to bring into view.
    reveal: Option<TickKey>,
    /// What the last move did, for the polite status line, and when it goes.
    pub board_live: Option<(String, std::time::Instant)>,
    /// Cards drawn per column before "Show more". Kept for this session only.
    pub board_shown: [usize; 4],
    /// The last frame laid the board out one column at a time, so the keyboard reaches only
    /// the column under the open tab.
    pub board_single: std::cell::Cell<bool>,
    /// The card being dragged and the column it is over.
    pub board_drag: Option<(RowId, core::BoardColumn)>,
    /// Person, area and meeting filters. Kept for this session only.
    pub person: Option<core::PersonFilter>,
    pub area: Option<String>,
    pub meeting: Option<String>,
    pub filter_menu: Option<board::FilterMenu>,
}

impl TasksState {
    pub(super) fn unread_notice(projects: bool, overrides: bool, cutoff: bool) -> Option<String> {
        if cutoff {
            Some("Could not read tasks-settings.json. Old tasks are not cleared.".into())
        } else if overrides {
            Some("Could not read task-overrides.json. Your task edits are not shown.".into())
        } else {
            projects.then(|| "Could not read projects.json. Project names may be missing.".into())
        }
    }

    /// `meetings` is `None` while a launch preview waits for the first refresh, which brings
    /// the stored task data with it.
    pub fn load(meetings: Option<&[Meeting]>, root: PathBuf) -> Self {
        let store = TaskStore::new(root);
        let (projects, overrides, cutoff, notice) = if meetings.is_some() {
            let projects = store.load_projects();
            let overrides = store.load_overrides();
            let settings = store.load_settings();
            let notice =
                Self::unread_notice(projects.is_err(), overrides.is_err(), settings.is_err());
            (
                projects.unwrap_or_default(),
                overrides.unwrap_or_default(),
                settings.unwrap_or_default().cutoff(),
                notice,
            )
        } else {
            (Projects::default(), Overrides::default(), None, None)
        };
        let prefs = core::UiPrefs::load(&store.root);
        Self {
            teams: core::Teams::default(),
            team_name: TextEdit::new(""),
            team_members: TextEdit::new(""),
            team_aliases: TextEdit::new(""),
            teams_notice: None,
            clear_confirm: None,
            subtask_input: TextEdit::new(""),
            waiting_input: TextEdit::new(""),
            store: store.clone(),
            pipeline: core::load_pipeline(meetings.unwrap_or_default()),
            projects,
            overrides,
            checked: HashMap::new(),
            tick_sequence: 0,
            checkbox_running: false,
            title_saving: false,
            pending_open: None,
            closing: None,
            all: Vec::new(),
            items: Vec::new(),
            names: Vec::new(),
            counts: TaskCounts::default(),
            today: Local::now().date_naive(),
            grouping: TaskGrouping::default(),
            grouping_loaded: false,
            group_menu: false,
            filters_menu: false,
            status_menu: false,
            expanded_subtasks: BTreeSet::new(),
            redo_menu: false,
            redo_confirm: None,
            redo_problem: None,
            done: prefs.tasks_done,
            who: if prefs.tasks_mine {
                Who::Mine
            } else {
                Who::Everyone
            },
            include_unassigned: prefs.tasks_include_unassigned,
            cutoff,
            show_cleared: false,
            cleared_menu: false,
            search: TextEdit::new(""),
            panel: None,
            ui: PanelUi::default(),
            inputs: PanelInputs::default(),
            edit_base: serde_json::Value::Null,
            edit_title: String::new(),
            edit_description: String::new(),
            show_full_titles: core::UiPrefs::load(&store.root).show_full_titles,
            titles_notice: !core::UiPrefs::load(&store.root).task_titles_notice_seen,
            edit_item: None,
            edit_failed: false,
            editor_generation: 0,
            add_project: None,
            add_project_offered: None,
            add_asking: false,
            rename_input: TextEdit::new(""),
            rename: None,
            notice,
            hovered: None,
            cursor: None,
            list_cursor: None,
            added: None,
            keyboard: false,
            collapsed: BTreeSet::new(),
            done_open: false,
            diary_filter: None,
            diary_label: None,
            layout: prefs.tasks_layout,
            board_tab: core::BoardColumn::Todo,
            board_menu: None,
            board_pending: Default::default(),
            card_focus: None,
            items_rev: 0,
            pending_rev: 0,
            board_cache: Default::default(),
            options_cache: Default::default(),
            reveal: None,
            board_live: None,
            board_shown: [0; 4],
            board_single: std::cell::Cell::new(false),
            board_drag: None,
            person: None,
            area: None,
            meeting: None,
            filter_menu: None,
        }
    }

    pub(super) fn has_pending_open(&self) -> bool {
        self.pending_open.is_some()
    }

    fn item(&self, id: &str, index: usize) -> Option<&TaskItem> {
        self.items
            .iter()
            .find(|t| t.meeting_id == id && t.index == index)
            .or_else(|| {
                self.edit_item
                    .as_ref()
                    .filter(|t| t.meeting_id == id && t.index == index)
            })
    }

    /// Other pages link to tasks the cutoff hides here, so opening one shows the cleared tasks.
    fn reveal_cleared(&mut self, id: &str, index: usize) {
        if self.item(id, index).is_none()
            && self
                .all
                .iter()
                .any(|t| t.meeting_id == id && t.index == index)
        {
            self.show_cleared = true;
            self.items = self.all.clone();
            self.items_changed();
        }
    }

    /// Lists every task of one meeting, whatever the page was filtered to before.
    pub(super) fn show_meeting(&mut self, id: &str) {
        let has_hidden = self.all.iter().any(|t| {
            t.meeting_id == id
                && !self
                    .items
                    .iter()
                    .any(|item| item.meeting_id == id && item.index == t.index)
        });
        if has_hidden {
            self.show_cleared = true;
            self.items = self.all.clone();
            self.items_changed();
        }
        self.clear_scope();
        self.meeting = Some(id.into());
        self.who = Who::Everyone;
        self.done = DoneFilter::All;
        self.search = TextEdit::default();
        self.diary_filter = None;
        self.diary_label = None;
        self.collapsed.clear();
        let view = self.board();
        if view.column(self.board_tab).is_empty()
            && let Some(col) = core::BoardColumn::ALL
                .into_iter()
                .find(|&col| !view.column(col).is_empty())
        {
            self.board_tab = col;
        }
        self.cancel_hidden_rename();
    }

    pub(super) fn cancel_rename(&mut self) {
        if let Some(mut r) = self.rename.take() {
            super::project::clear_matching_notice(&mut self.notice, &mut r.notice);
        }
    }

    /// Closes the inline project rename when its project header is no longer visible.
    pub(super) fn cancel_hidden_rename(&mut self) {
        let Some(from) = self.rename.as_ref().map(|r| r.from.as_str()) else {
            return;
        };
        let visible = self.layout == core::TasksLayout::List
            && self.grouping == TaskGrouping::Project
            && self
                .arranged()
                .groups
                .iter()
                .any(|g| matches!(&g.kind, GroupKind::Project(name) if name == from));
        if !visible {
            self.cancel_rename();
        }
    }

    fn task_by_key(&self, key: &TickKey) -> Option<&TaskItem> {
        let snapshot = if self.all.is_empty() {
            &self.items
        } else {
            &self.all
        };
        let mut matching = snapshot
            .iter()
            .filter(|task| task.meeting_id == key.0 && core::diary::task_identity(task) == key.1);
        matching
            .clone()
            .find(|task| task.index == key.2)
            .or_else(|| {
                let task = matching.next()?;
                matching.next().is_none().then_some(task)
            })
    }

    fn pending_key(&self, task: &TaskItem) -> TickKey {
        let key = tick_key(task);
        if self.board_pending.contains_key(&key) {
            return key;
        }
        // A unique task can move while an attempt still carries its original index.
        let mut prior = self.board_pending.keys().filter(|prior| {
            prior.0 == key.0
                && prior.1 == key.1
                && self
                    .task_by_key(prior)
                    .is_some_and(|current| current.index == key.2)
        });
        match (prior.next(), prior.next()) {
            (Some(prior), None) => prior.clone(),
            _ => key,
        }
    }

    fn close_menus(&mut self) {
        self.group_menu = false;
        self.filters_menu = false;
        self.status_menu = false;
        self.ui.status_menu = false;
        self.ui.due_open = false;
        self.redo_menu = false;
        self.cleared_menu = false;
        self.ui.project_menu = false;
        self.ui.owner_menu = false;
        self.ui.waiting_menu = false;
        self.board_menu = None;
        self.filter_menu = None;
    }

    /// Drops the person, area and meeting filters.
    pub fn clear_scope(&mut self) {
        self.person = None;
        self.area = None;
        self.meeting = None;
    }

    /// The visible task groups, in list order.
    pub fn arranged(&self) -> TaskView {
        let mut view = TaskView {
            groups: core::group_tasks(&self.items, &self.filter(), self.grouping, self.today),
            ..TaskView::default()
        };
        if let Some(filter) = &self.diary_filter {
            let keep = |i: &usize| filter.matches(&self.items[*i]);
            for group in &mut view.groups {
                group.rows.retain(keep);
                group.rows.sort_by_key(|&i| {
                    (
                        self.items[i].due_date.unwrap_or(NaiveDate::MAX),
                        core::diary::task_route(&self.items[i]).key(),
                    )
                });
                group.open = group.rows.iter().filter(|&&i| !self.items[i].done).count();
                group.done = group.rows.len() - group.open;
            }
            view.groups.retain(|g| !g.rows.is_empty());
        }
        view
    }

    /// The task list changed: everything worked out from it is built again on next use.
    pub fn items_changed(&mut self) {
        self.items_rev += 1;
        if self.layout == core::TasksLayout::List
            && let Some(key) = &self.list_cursor
            && self.cursor.is_some()
        {
            self.cursor = self
                .task_by_key(key)
                .map(|t| (t.meeting_id.clone(), t.index));
        }
    }

    fn set_cursor(&mut self, id: &str, index: usize) {
        self.cursor = Some((id.to_owned(), index));
        self.list_cursor = if self.layout == core::TasksLayout::List {
            self.item(id, index).map(tick_key)
        } else {
            None
        };
    }

    fn cursor_key(&self) -> Option<String> {
        let (id, index) = self.cursor.as_ref()?;
        if self.layout == core::TasksLayout::Board {
            Some(format!("{id}-{index}"))
        } else {
            self.item(id, *index).map(list_row_key)
        }
    }

    /// The control that gets focus back when the panel closes.
    fn panel_return_key(&self) -> String {
        self.cursor_key()
            .map(|key| format!("ttask-{key}"))
            .unwrap_or_else(|| {
                if self.items.is_empty() {
                    "tasks-empty-add".into()
                } else {
                    "task-add".into()
                }
            })
    }

    pub(super) fn confirm_task_moves(&mut self) {
        self.board_pending.retain(|_, pending| {
            pending.intent = core::MoveIntent::default();
            pending.saved_tick = None;
            pending.reload_tick = false;
            pending.has_failed_tick()
        });
    }

    pub(super) fn stale_tick_views(&self) -> (BTreeSet<String>, bool) {
        let mut meetings = BTreeSet::new();
        let mut manual = false;
        for ((id, _, _), pending) in &self.board_pending {
            if pending.reload_tick {
                if id.starts_with("manual/") {
                    manual = true;
                } else {
                    meetings.insert(id.clone());
                }
            }
        }
        (meetings, manual)
    }

    /// The board as laid out now: four columns of the tasks that pass the filters, with every
    /// card that has a move saving already in the column it is going to. Built once per change
    /// of the list, the filters or the moves, then shared.
    pub fn board(&self) -> std::rc::Rc<core::BoardView> {
        let filter = self.filter();
        let key: BoardKey = (
            self.items_rev,
            self.pending_rev,
            filter,
            self.diary_label.clone(),
        );
        if let Some((cached, view)) = &*self.board_cache.borrow()
            && *cached == key
        {
            return view.clone();
        }
        let mut view = if self.board_pending.is_empty() {
            core::board_columns(&self.items, &key.2)
        } else {
            core::board_columns_by(&self.items, &key.2, |t| {
                match self.board_pending.get(&self.pending_key(t)) {
                    Some(pending) => pending.intent.column(t),
                    None => core::BoardColumn::of(t),
                }
            })
        };
        if view.done_folded {
            view.columns[core::BoardColumn::Done.index()].clear();
            view.done_folded = false;
        }
        if let Some(filter) = &self.diary_filter {
            for column in &mut view.columns {
                column.retain(|&i| filter.matches(&self.items[i]));
            }
        }
        let view = std::rc::Rc::new(view);
        *self.board_cache.borrow_mut() = Some((key, view.clone()));
        view
    }

    /// Every row the keyboard can reach, top to bottom. On a narrow board that is the column
    /// under the open tab.
    fn visible_rows(&self) -> Vec<RowId> {
        let rows: Vec<usize> = if self.layout == core::TasksLayout::Board {
            let view = self.board();
            if self.board_single.get() {
                let only = self.board_tab;
                if only == core::BoardColumn::Done && view.done_folded && !self.done_open {
                    Vec::new()
                } else {
                    view.column(only).to_vec()
                }
            } else {
                view.rows(self.done_open)
            }
        } else {
            self.arranged().rows(false, &self.collapsed)
        };
        rows.into_iter()
            .map(|i| (self.items[i].meeting_id.clone(), self.items[i].index))
            .collect()
    }

    /// The first task on screen, which scenes use to anchor the panel.
    pub fn first_row(&self) -> Option<RowId> {
        self.visible_rows().into_iter().next()
    }

    /// The first task on screen that came from a meeting with a timestamp.
    pub fn first_with_source(&self) -> Option<RowId> {
        self.visible_rows().into_iter().find(|(id, index)| {
            self.item(id, *index)
                .is_some_and(|t| !t.manual && t.stamp.is_some())
        })
    }

    fn filter(&self) -> core::TaskFilter {
        core::TaskFilter {
            done: self.done,
            who: self.who,
            include_unassigned: self.include_unassigned,
            query: self.search.text.clone(),
            person: self.person.clone(),
            area: self.area.clone(),
            meeting: self.meeting.clone(),
        }
    }

    /// A text box in this view has the keyboard, so letters are typing, not commands.
    pub fn typing(&self) -> bool {
        self.search.focused
            || self.rename_input.focused
            || self.inputs.title.focused
            || self.inputs.description.focused
            || self.inputs.due.focused
            || self.inputs.owner.focused
            || self.inputs.project.focused
            || self.subtask_input.focused
            || self.waiting_input.focused
    }
}

/// The board's status line expires on its own, so the frame hook asks for a wake-up.
pub fn board_live_tick(s: &mut State, tx: &mut Tx) -> bool {
    board::live_tick(s, tx)
}

pub const SAVE_FAILED: &str =
    "Could not save that change. Check that the app data folder is writable.";

fn input_with(text: &str) -> TextEdit {
    let mut e = TextEdit::new(text);
    e.focused = true;
    // The old text is selected, so typing replaces it.
    e.set_selection(0, text.len());
    e
}

fn focused_input() -> TextEdit {
    let mut e = TextEdit::new("");
    e.focused = true;
    e
}

fn due_text(d: NaiveDate) -> String {
    d.format("%a %-d %b").to_string()
}

impl State {
    pub(super) fn edit_task_v2(&mut self, id: &str, index: usize, edit: core::TaskV2Edit) {
        let Some(t) = self.tasks.item(id, index) else {
            return;
        };
        let source = if t.manual {
            self.tasks.store.root.clone()
        } else {
            let Some(m) = self
                .meetings
                .iter()
                .find(|m| m.id == id && m.device.is_none())
            else {
                return;
            };
            m.folder.clone()
        };
        self.publish_edit(super::edit_worker::Job::V2 {
            store: self.tasks.store.clone(),
            task: Box::new(t.clone()),
            source,
            edit,
        });
    }
    pub fn cached_project(&self, name: &str) -> Option<String> {
        if name.trim() == UNSORTED {
            return None;
        }
        if let Some(exact) = self.tasks.names.iter().find(|n| n.as_str() == name) {
            return Some(exact.clone());
        }
        let key = core::project_merge::normalized_name(name);
        let mut matches = self
            .tasks
            .names
            .iter()
            .filter(|n| core::project_merge::normalized_name(n) == key);
        let first = matches.next()?.clone();
        matches.next().is_none().then_some(first)
    }
    pub fn rebuild_tasks(&mut self) {
        self.relay_refresh();
        self.refresh_areas();
    }

    fn open_hidden_task_filters(&mut self) {
        self.tasks.close_menus();
        self.tasks.cleared_menu = true;
        self.pending_scroll = Some(PendingScroll {
            key: "tasks-cleared".into(),
            center: false,
            left: 3,
        });
    }

    /// Clears the tasks of meetings older than `days` days, or keeps all. Only the page changes;
    /// the meetings and their to-dos are untouched, so any choice can be undone.
    pub fn set_cutoff_days(&mut self, days: Option<i64>) {
        let day = days.map(|d| self.tasks.today - Duration::days(d));
        self.tasks.cleared_menu = false;
        match self.tasks.store.set_cutoff(day) {
            Ok(_) => {
                self.tasks.cutoff = day;
                self.tasks.show_cleared = false;
                self.tasks.cursor = None;
                self.leave_panel();
                self.rebuild_tasks();
            }
            Err(_) => self.tasks.notice = Some(SAVE_FAILED.into()),
        }
    }

    /// Tasks shows every task; Meetings goes to the home list.
    pub fn set_view(&mut self, view: View) {
        if view == View::Tasks && !self.config.features.tasks {
            return;
        }
        let timing = (view == View::Tasks && self.view != view)
            .then(|| super::Operation::new(super::TimedAction::Tasks));
        if self.companies.open
            || self.hub.open.is_some()
            || (view == View::Tasks && self.selected.is_some())
        {
            self.go_home();
        }
        self.project_menu = None;
        self.close_project_form();
        self.annotations.open = false;
        self.hub.open = None;
        self.view = view;
        self.tasks.close_menus();
        if view == View::Tasks {
            self.tasks_response_time = timing.unwrap_or_default().defer();
            self.rebuild_tasks();
        } else {
            self.leave_panel();
            self.reset_navigation();
        }
    }

    /// Opens a meeting from the Tasks view.
    pub fn open_meeting(&mut self, id: &str, tx: &mut Tx) {
        if id == MANUAL || id.starts_with("manual/") {
            return;
        }
        self.leave_panel();
        self.cancel_pending_task_open();
        self.view = View::Meetings;
        self.tasks.close_menus();
        self.select(id, tx);
    }

    /// Opens a meeting at the transcript line for a task's timestamp.
    pub fn open_meeting_at(&mut self, id: &str, index: usize, stamp: &str, tx: &mut Tx) {
        self.open_meeting(id, tx);
        self.jump(stamp, format!("todo-{index}"), tx);
    }

    /// Ticks a task. The To do panel writes the same tick file, so both stay in step.
    pub fn toggle_task_at(&mut self, id: &str, task: &str) {
        let todo = self
            .meetings
            .iter()
            .find(|m| m.id == id)
            .and_then(|m| m.summary.todo.iter().find(|t| t.text() == task));
        let on = !todo.map_or_else(
            || self.tasks.checked.get(id).is_some_and(|c| c.contains(task)),
            |t| core::todo_done(t, self.tasks.checked.get(id)),
        );
        let stable_id = todo.map(|t| t.id.clone()).unwrap_or_default();
        self.publish_edit(super::edit_worker::Job::Tick {
            store: self.store.clone(),
            id: id.into(),
            task: task.into(),
            stable_id,
            on,
        });
    }

    /// Ticks any row: a meeting task through its meeting's tick file, a hand-made one in
    /// the overrides file.
    pub fn toggle_row(&mut self, id: &str, index: usize) {
        // The tick is a set, worked out from what the row will be once earlier saves run, so
        // pressing X twice quickly is on, then off, and both are saved.
        if self.tasks.item(id, index).is_some() {
            self.toggle_done(id, index);
        } else if id == MANUAL || id.starts_with("manual/") {
            self.publish_edit(super::edit_worker::Job::ManualTick {
                store: self.tasks.store.clone(),
                id: id.strip_prefix("manual/").unwrap_or(id).into(),
            });
        } else if let Some(task) = self.tasks.item(id, index).map(|t| t.task.clone()) {
            self.toggle_task_at(id, &task);
        }
    }

    fn toggle_list_tick(&mut self, key: &TickKey) {
        let Some(task) = self.tasks.task_by_key(key) else {
            return;
        };
        let task = Box::new(self.effective(task));
        let on = !task.done;
        self.tasks.set_cursor(&task.meeting_id, task.index);
        self.publish_checkbox(task, on, TickState::Pending);
    }

    fn retry_checkbox(&mut self, key: &TickKey) {
        if let Some(current) = self.tasks.task_by_key(key)
            && &self.tasks.pending_key(current) == key
            && let Some(write) = self
                .tasks
                .board_pending
                .get(key)
                .and_then(|p| p.feedback.as_ref())
            && let TickState::Failed { on, .. } = write.state
        {
            let mut task = write.task.clone();
            task.index = current.index;
            if self.tasks.layout == core::TasksLayout::Board {
                self.tasks.reveal = Some(tick_key(current));
            }
            self.publish_checkbox(task, on, TickState::Retrying);
        }
    }

    fn publish_checkbox(&mut self, task: Box<TaskItem>, on: bool, state: TickState) {
        let intent = core::MoveIntent::tick(on);
        let tick = self.stage_task_move(&task, intent, Some(state));
        self.publish_edit(Job::Move {
            store: self.tasks.store.clone(),
            ticks: self.store.clone(),
            task,
            source: PathBuf::new(),
            intent,
            tick,
        });
    }

    fn stage_task_move(
        &mut self,
        task: &TaskItem,
        intent: core::MoveIntent,
        feedback: Option<TickState>,
    ) -> Option<TickAttempt> {
        let key = self.tasks.pending_key(task);
        let pending = self.tasks.board_pending.entry(key.clone()).or_default();
        pending.intent = pending.intent.then(intent);
        self.tasks.pending_rev += 1;
        let on = intent.done?;
        self.tasks.tick_sequence += 1;
        pending.tick_sequence = self.tasks.tick_sequence;
        if let Some(state) = feedback {
            pending.feedback = Some(TickWrite {
                sequence: pending.tick_sequence,
                task: Box::new(task.clone()),
                state,
            });
        }
        Some(TickAttempt {
            key,
            sequence: pending.tick_sequence,
            on,
            checkbox: feedback.is_some(),
        })
    }

    pub(super) fn finish_task_tick(
        &mut self,
        attempt: TickAttempt,
        saved: Option<u64>,
        error: Option<SaveError>,
    ) {
        let Some(pending) = self.tasks.board_pending.get_mut(&attempt.key) else {
            return;
        };
        if let Some(generation) = saved {
            pending.saved_tick = Some(attempt.on);
            pending.reload_tick |= generation != core::mutation_generation();
        }
        let latest = pending.tick_sequence == attempt.sequence;
        let attempted = pending.intent;
        if latest && saved.is_none() {
            pending.intent.done = pending.saved_tick;
            self.tasks.pending_rev += 1;
        }
        if !attempt.checkbox {
            if latest && saved.is_some() && pending.has_failed_tick() {
                pending.feedback = None;
            }
            return;
        }
        let Some(write) = pending
            .feedback
            .as_mut()
            .filter(|write| write.sequence == attempt.sequence)
        else {
            return;
        };
        if let Some(error) = error.filter(|e| *e != SaveError::WorkerStopped) {
            write.state = TickState::Failed {
                on: attempt.on,
                error,
            };
            let attempted_column = attempted.column(&write.task);
            if latest
                && self.tasks.layout == core::TasksLayout::Board
                && let Some((id, index)) = &self.tasks.cursor
                && self
                    .tasks
                    .item(id, *index)
                    .is_some_and(|t| self.tasks.pending_key(t) == attempt.key)
            {
                self.tasks.board_live = None;
                // Follow the rollback if the narrow board is still on the optimistic column.
                if self.tasks.board_tab == attempted_column {
                    self.tasks.reveal = Some(attempt.key);
                }
            }
        } else {
            pending.feedback = None;
        }
    }

    fn change_manual(&mut self, row: &str, change: impl FnOnce(&mut ManualTask)) {
        match self
            .tasks
            .store
            .update_manual(row.strip_prefix("manual/").unwrap_or(row), change)
        {
            Ok(o) => {
                self.tasks.overrides = o;
                self.rebuild_tasks();
            }
            Err(_) => self.tasks.notice = Some(SAVE_FAILED.into()),
        }
    }

    fn apply_override(
        &mut self,
        id: &str,
        index: usize,
        field: super::edit_worker::Field,
        change: impl FnOnce(&mut TaskOverride),
    ) {
        if self
            .panel_task()
            .is_some_and(|task| task.meeting_id == id && task.index == index)
        {
            self.save_task_edit(id, index, None, field, false, change);
            return;
        }
        if id == MANUAL || id.starts_with("manual/") {
            self.change_manual(id, |m| m.edit(change));
            return;
        }
        let Some(task) = self.tasks.item(id, index).map(|t| t.task.clone()) else {
            return;
        };
        match self.tasks.store.update_override(id, index, &task, change) {
            Ok(o) => {
                self.tasks.overrides = o;
                self.rebuild_tasks();
            }
            Err(_) => self.tasks.notice = Some(SAVE_FAILED.into()),
        }
    }

    fn save_task_edit(
        &mut self,
        id: &str,
        index: usize,
        title: Option<&str>,
        field: super::edit_worker::Field,
        close: bool,
        change: impl FnOnce(&mut TaskOverride),
    ) -> bool {
        if self.edit_busy {
            return false;
        }
        let base = self.tasks.edit_base.clone();
        let mine = if id.starts_with("manual/") {
            let Ok(mut m) = serde_json::from_value::<ManualTask>(base.clone()) else {
                return false;
            };
            m.edit(change);
            if let Some(title) = title {
                m.title = Some(title.into());
            }
            serde_json::to_value(m).unwrap()
        } else {
            let mut o: TaskOverride = serde_json::from_value(base.clone()).unwrap_or_default();
            change(&mut o);
            o.task = self.panel_task().map(|t| t.task.clone());
            if let Some(title) = title {
                o.title = Some(title.into());
            }
            serde_json::to_value(o).unwrap()
        };
        let typed = match field {
            super::edit_worker::Field::Title => &self.tasks.inputs.title,
            super::edit_worker::Field::Owner(_) | super::edit_worker::Field::Mine => {
                &self.tasks.inputs.owner
            }
            super::edit_worker::Field::Due(_) => &self.tasks.inputs.due,
            super::edit_worker::Field::Project(_) => &self.tasks.inputs.project,
        }
        .text
        .clone();
        let source = self
            .meetings
            .iter()
            .find(|m| m.id == id)
            // A snapshot can keep the draft visible without authorizing a write.
            .filter(|_| {
                self.live_panel_task()
                    .is_some_and(|task| task.meeting_id == id && task.index == index)
            })
            .map(|m| m.folder.clone());
        // The open task can move in the summary without starting a new editor session.
        self.tasks.panel = Some(Panel::Task((id.into(), index)));
        if field.kept() {
            self.tasks.edit_failed = false;
        }
        self.publish_edit(super::edit_worker::Job::Task {
            store: self.tasks.store.clone(),
            row: id.into(),
            index,
            base,
            mine,
            source,
            field,
            typed,
            close,
            session: self.tasks.editor_generation,
        });
        false
    }
    /// Finds a project by name, ignoring case, and adds a new name to the list.
    fn known_project(&mut self, name: &str) -> Option<String> {
        if !self.config.features.projects {
            return None;
        }
        let name = name.trim();
        if name.is_empty() {
            return None;
        }
        if name == UNSORTED {
            return Some(name.into());
        }
        if let Some(name) = self.cached_project(name) {
            return Some(name);
        }
        self.tasks.notice = Some("Choose an existing project or click Create first.".into());
        None
    }

    /// `kept` says whether a failed save leaves the typed name in its field.
    pub(super) fn save_task_project(&mut self, id: &str, index: usize, name: &str, kept: bool) {
        if let Some(name) = self.known_project(name) {
            let revision = match core::areas::new_assignment_revision(&self.tasks.store.root) {
                Ok(revision) => revision,
                Err(e) => {
                    super::project::log_save_error(&e);
                    self.tasks.notice = Some(SAVE_FAILED.into());
                    return;
                }
            };
            self.apply_override(id, index, super::edit_worker::Field::Project(kept), |o| {
                o.project = Some(name.clone());
                o.assignment = Some(core::areas::ProjectChoice {
                    project: name,
                    revision,
                });
            });
        }
    }

    pub fn set_task_mine(&mut self, id: &str, index: usize, mine: bool) {
        self.apply_override(id, index, super::edit_worker::Field::Mine, |o| {
            o.mine = Some(mine)
        });
    }

    /// A name makes the task someone else's; empty text goes back to the owner the summary
    /// named.
    pub fn set_task_owner(&mut self, id: &str, index: usize, owner: &str) {
        let owner = owner.trim().to_string();
        let field = super::edit_worker::Field::Owner(!owner.is_empty());
        self.apply_override(id, index, field, |o| {
            o.mine = (!owner.is_empty()).then_some(false);
            o.owner = (!owner.is_empty()).then_some(owner);
        });
    }

    pub fn set_task_due(&mut self, id: &str, index: usize, due: DueChoice) {
        self.save_task_due(id, index, due, false);
    }

    fn save_task_due(&mut self, id: &str, index: usize, due: DueChoice, kept: bool) {
        self.apply_override(id, index, super::edit_worker::Field::Due(kept), |o| {
            o.due = match due {
                DueChoice::Date(d) => Some(d.format("%Y-%m-%d").to_string()),
                DueChoice::Clear => Some(String::new()),
                DueChoice::Reset => None,
            };
        });
    }

    pub fn reset_task(&mut self, id: &str, index: usize) {
        self.edit_task_v2(id, index, core::TaskV2Edit::Reset);
    }

    pub fn delete_manual(&mut self, row: &str) {
        match self
            .tasks
            .store
            .delete_manual(row.strip_prefix("manual/").unwrap_or(row))
        {
            Ok(o) => {
                self.tasks.overrides = o;
                let gone = Some((row.to_owned(), 0));
                if self.tasks.cursor == gone {
                    self.tasks.cursor = None;
                }
                if self.tasks.panel == Some(Panel::Task((row.to_owned(), 0))) {
                    self.cancel_pending_task_open();
                    self.tasks.panel = None;
                    self.tasks.ui = PanelUi::default();
                    self.tasks.inputs = PanelInputs::default();
                }
                self.rebuild_tasks();
            }
            Err(_) => self.tasks.notice = Some(SAVE_FAILED.into()),
        }
    }

    pub fn start_rename(&mut self, name: &str) {
        if !self.config.features.projects {
            return;
        }
        self.cancel_rename();
        self.tasks.close_menus();
        self.tasks.rename_input = input_with(name);
        self.tasks.rename = Some(Rename {
            from: name.to_string(),
            notice: None,
        });
    }

    /// Closes the inline project rename and drops its own notice.
    pub(super) fn cancel_rename(&mut self) {
        self.tasks.cancel_rename();
    }

    /// Writes an alias old -> new. Naming another existing project merges the two.
    pub fn commit_rename(&mut self) {
        if !self.config.features.projects {
            return;
        }
        let Some(mut r) = self.tasks.rename.take() else {
            return;
        };
        let typed = self.tasks.rename_input.text.trim().to_string();
        if typed.is_empty() || typed == r.from {
            super::project::clear_matching_notice(&mut self.tasks.notice, &mut r.notice);
            return;
        }
        let target = if core::is_reserved_project_name(&typed) {
            typed
        } else {
            let matches = self.tasks.projects.matches(&typed);
            if matches.len() > 1 {
                self.tasks.notice = Some(
                    "More than one project matches. Choose a survivor with Merge into.".into(),
                );
                return;
            }
            let target = matches.first().cloned().unwrap_or(typed);
            if self.tasks.names.contains(&target) && target != r.from {
                super::project::clear_matching_notice(&mut self.tasks.notice, &mut r.notice);
                self.start_project_merge(&r.from);
                self.preview_project_merge(&target);
                return;
            }
            target
        };
        match self.tasks.store.rename_project(&r.from, &target) {
            Ok(p) => {
                super::project::clear_matching_notice(&mut self.tasks.notice, &mut r.notice);
                self.set_projects(p);
                if self.tasks.collapsed.remove(&r.from) {
                    self.tasks.collapsed.insert(target);
                }
                self.rebuild_tasks();
            }
            Err(e) => {
                let message = super::project::save_notice(&e, SAVE_FAILED);
                r.notice = Some(message.clone());
                self.tasks.rename = Some(r);
                self.tasks.notice = Some(message);
            }
        }
    }

    pub fn focus_task_search(&mut self) {
        self.tasks.search.focused = true;
    }

    // ---- the right-hand panel ----

    /// Opens a task in the panel and selects its row.
    pub fn open_task(&mut self, id: &str, index: usize) -> bool {
        self.open_task_matching(id, index, None)
    }

    pub(super) fn open_task_matching(
        &mut self,
        id: &str,
        index: usize,
        expected: Option<TaskIdentity>,
    ) -> bool {
        let same = matches!(&self.tasks.panel, Some(Panel::Task((old, old_index))) if old == id && *old_index == index);
        self.open_task_timed(
            id,
            index,
            expected,
            if !same {
                super::Operation::new(super::TimedAction::TaskDetails)
            } else {
                super::Operation::default()
            },
        )
    }

    fn task_identity(&self, id: &str, index: usize) -> Option<TaskIdentity> {
        self.tasks
            .item(id, index)
            .or_else(|| {
                self.tasks
                    .all
                    .iter()
                    .find(|t| t.meeting_id == id && t.index == index)
            })
            .map(TaskIdentity::from)
    }

    fn resolve_open_task(
        &mut self,
        id: &str,
        index: usize,
        expected: Option<&TaskIdentity>,
    ) -> Option<usize> {
        let matches =
            |t: &TaskItem| expected.is_none_or(|e| t.stable_id == e.stable_id && t.task == e.text);
        if self.tasks.item(id, index).is_some_and(matches) {
            return Some(index);
        }
        if self.tasks.item(id, index).is_none()
            && self
                .tasks
                .all
                .iter()
                .find(|t| t.meeting_id == id && t.index == index)
                .is_some_and(matches)
        {
            self.tasks.reveal_cleared(id, index);
            return Some(index);
        }
        let expected = expected?;
        let mut found = self.tasks.items.iter().filter(|t| {
            t.meeting_id == id && t.stable_id == expected.stable_id && t.task == expected.text
        });
        if let Some(first) = found.next() {
            let moved = first.index;
            return found.next().is_none().then_some(moved);
        }
        let moved = {
            let mut cleared = self.tasks.all.iter().filter(|t| {
                t.meeting_id == id && t.stable_id == expected.stable_id && t.task == expected.text
            });
            let first = cleared.next()?.index;
            cleared.next().is_none().then_some(first)?
        };
        self.tasks.reveal_cleared(id, moved);
        self.tasks
            .item(id, moved)
            .is_some_and(|t| t.stable_id == expected.stable_id && t.task == expected.text)
            .then_some(moved)
    }

    fn supersede_pending_open(pending: Option<PendingOpen>) {
        if let Some(PendingOpen::Task { timing, .. }) = pending {
            super::response_time::superseded(timing.defer());
        }
    }

    fn clear_open_task_after_refresh(&mut self) {
        self.areas.open_task_after_refresh = None;
        if let Some(timing) = self.task_detail_response_time.take() {
            super::response_time::superseded(timing.defer());
        }
    }

    fn remember_pending_open(&mut self, pending: PendingOpen) {
        Self::supersede_pending_open(self.tasks.pending_open.replace(pending));
        self.clear_open_task_after_refresh();
    }

    pub(super) fn cancel_pending_task_open(&mut self) {
        Self::supersede_pending_open(self.tasks.pending_open.take());
        self.clear_open_task_after_refresh();
    }

    pub(super) fn fail_pending_task_open(&mut self) {
        self.tasks.pending_open = None;
        self.areas.open_task_after_refresh = None;
        self.task_detail_response_time = None;
        if !self.asking_about_draft()
            && let Some(AfterSave::Close | AfterSave::Install(_)) = self.tasks.closing.take()
        {
            self.show_unsaved_task();
        }
    }

    pub(super) fn finish_pending_task_open(&mut self, unchanged: bool) {
        let Some(pending) = self.tasks.pending_open.take() else {
            return;
        };
        if !unchanged || self.has_task_draft() {
            Self::supersede_pending_open(Some(pending));
            return;
        }
        match pending {
            PendingOpen::Close => {
                self.close_panel();
            }
            PendingOpen::Add => {
                if self.view == View::Tasks {
                    self.open_add();
                }
            }
            PendingOpen::Task {
                id,
                index,
                expected,
                timing,
            } => {
                if self.view != View::Tasks {
                    super::response_time::superseded(timing.defer());
                    return;
                }
                if self.areas.refresh_pending {
                    self.clear_open_task_after_refresh();
                    self.areas.open_task_after_refresh = Some((id, index, expected));
                    self.task_detail_response_time = Some(timing);
                } else {
                    self.open_task_timed(&id, index, expected, timing);
                }
            }
        }
    }

    pub(super) fn open_task_timed(
        &mut self,
        id: &str,
        index: usize,
        expected: Option<TaskIdentity>,
        timing: super::Operation,
    ) -> bool {
        let expected = expected.or_else(|| self.task_identity(id, index));
        if self.new_task_typed() {
            super::response_time::superseded(timing.defer());
            self.keep_editing();
            self.show_unsaved_task();
            self.remember_pending_open(PendingOpen::Task {
                id: id.into(),
                index,
                expected,
                timing: super::Operation::default(),
            });
            self.tasks.add_asking = true;
            return false;
        }
        if self.tasks.title_saving && !self.has_other_task_draft() {
            self.remember_pending_open(PendingOpen::Task {
                id: id.into(),
                index,
                expected,
                timing,
            });
            return false;
        }
        if self.keep_task_draft() {
            return false;
        }
        if !self.flush_title(false) {
            if self.tasks.title_saving {
                self.remember_pending_open(PendingOpen::Task {
                    id: id.into(),
                    index,
                    expected,
                    timing,
                });
            } else {
                self.cancel_pending_task_open();
            }
            return false;
        }
        self.cancel_pending_task_open();
        let Some(index) = self.resolve_open_task(id, index, expected.as_ref()) else {
            if self.areas.refresh_pending {
                self.areas.open_task_after_refresh = Some((id.into(), index, expected));
                self.task_detail_response_time = Some(timing);
            }
            return false;
        };
        let Some(item) = self.tasks.item(id, index) else {
            return false;
        };
        let title = item.task.clone();
        let display = shown_title(self, item).to_string();
        self.cancel_rename();
        let t = &mut self.tasks;
        t.close_menus();
        t.edit_item = t
            .items
            .iter()
            .find(|t| t.meeting_id == id && t.index == index)
            .cloned();
        t.subtask_input = TextEdit::new("");
        t.waiting_input = TextEdit::new(
            t.edit_item
                .as_ref()
                .and_then(|t| t.waiting_on.as_ref())
                .and_then(|w| w.text.as_deref())
                .unwrap_or_default(),
        );
        t.editor_generation += 1;
        t.edit_base = if let Some(item) = &t.edit_item
            && !item.manual
        {
            serde_json::to_value(
                t.overrides
                    .match_task(id, &item.stable_id, &item.task, index),
            )
            .unwrap_or_default()
        } else {
            core::live_edit::task_value(&t.overrides, id, index)
        };
        if !id.starts_with("manual/")
            && t.edit_base
                .get("task")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|text| text != title)
        {
            t.edit_base = serde_json::Value::Null;
        }
        let description = t
            .edit_item
            .as_ref()
            .map(|item| item.description.clone())
            .unwrap_or_default();
        t.edit_title = display.clone();
        t.edit_description = description.clone();
        t.edit_failed = false;
        t.set_cursor(id, index);
        t.keyboard = true;
        t.panel = Some(Panel::Task((id.to_string(), index)));
        t.ui = PanelUi::default();
        t.inputs = PanelInputs {
            title: TextEdit::new(&display),
            description: TextEdit::new(&description),
            ..PanelInputs::default()
        };
        timing.ready();
        true
    }

    fn has_other_task_draft(&self) -> bool {
        self.tasks.edit_failed
            || (matches!(self.tasks.panel, Some(Panel::Task(_)))
                && (!self.tasks.inputs.owner.text.is_empty()
                    || !self.tasks.inputs.due.text.is_empty()
                    || !self.tasks.inputs.project.text.is_empty()))
    }

    fn has_task_draft(&self) -> bool {
        self.save_blocks_task_navigation() || self.has_other_task_draft()
    }
    fn keep_task_draft(&mut self) -> bool {
        let keep = self.has_task_draft();
        if keep && self.tasks.notice.is_none() {
            self.tasks.notice = Some("Your draft is kept. Save it before closing.".into());
        }
        keep
    }
    /// Closes the panel for a move elsewhere, which leaves a half-typed new task in it.
    pub(super) fn leave_panel(&mut self) -> bool {
        self.new_task_typed() || self.close_panel()
    }

    pub fn close_panel(&mut self) -> bool {
        if self.tasks.title_saving && !self.has_other_task_draft() {
            self.remember_pending_open(PendingOpen::Close);
            return false;
        }
        self.cancel_pending_task_open();
        if self.keep_task_draft() {
            return false;
        }
        if !self.flush_title(true) {
            return false;
        }
        let t = &mut self.tasks;
        t.editor_generation += 1;
        t.panel = None;
        t.edit_item = None;
        t.ui = PanelUi::default();
        t.inputs = PanelInputs::default();
        true
    }

    pub fn discard_task(&mut self) -> bool {
        if self.edit_busy {
            return false;
        }
        self.cancel_pending_task_open();
        self.tasks.editor_generation += 1;
        self.tasks.panel = None;
        self.tasks.edit_item = None;
        self.tasks.edit_base = serde_json::Value::Null;
        self.tasks.edit_failed = false;
        self.tasks.ui = PanelUi::default();
        self.tasks.inputs = PanelInputs::default();
        self.tasks.notice = None;
        true
    }
    /// Opens the panel to add a task. One added while a project group is under the cursor
    /// goes to that project.
    pub fn open_add(&mut self) {
        if self.new_task_typed() {
            self.show_unsaved_task();
            self.cancel_rename();
            self.tasks.close_menus();
            self.tasks.search.focused = false;
            self.tasks.inputs.title.focused = true;
            return;
        }
        if self.tasks.title_saving && !self.has_other_task_draft() {
            self.remember_pending_open(PendingOpen::Add);
            return;
        }
        if self.keep_task_draft() {
            return;
        }
        if !self.flush_title(false) {
            if self.tasks.title_saving {
                self.remember_pending_open(PendingOpen::Add);
            } else {
                self.cancel_pending_task_open();
            }
            return;
        }
        self.cancel_pending_task_open();
        let project = self
            .tasks
            .cursor
            .as_ref()
            .and_then(|(id, i)| self.tasks.item(id, *i))
            .map(|t| t.project.clone())
            .filter(|p| p != UNSORTED && self.tasks.grouping == TaskGrouping::Project);
        self.cancel_rename();
        let t = &mut self.tasks;
        t.close_menus();
        t.search.focused = false;
        t.inputs = PanelInputs {
            title: focused_input(),
            ..PanelInputs::default()
        };
        t.ui = PanelUi::default();
        t.add_project_offered = project.clone();
        t.add_project = project;
        t.panel = Some(Panel::Add);
    }

    fn live_panel_task(&self) -> Option<&TaskItem> {
        let Some(Panel::Task((id, index))) = &self.tasks.panel else {
            return None;
        };
        let Some(opened) = &self.tasks.edit_item else {
            return self.tasks.item(id, *index);
        };
        if opened.meeting_id != *id {
            return None;
        }
        let mut key = tick_key(opened);
        key.2 = *index;
        self.tasks.task_by_key(&key)
    }

    /// Keep the opened task's draft when its row has disappeared.
    fn panel_task(&self) -> Option<&TaskItem> {
        self.live_panel_task().or_else(|| {
            let Some(Panel::Task((id, _))) = &self.tasks.panel else {
                return None;
            };
            self.tasks
                .edit_item
                .as_ref()
                .filter(|task| task.meeting_id == *id)
        })
    }

    /// The title as a save would store it.
    fn typed_title(&self) -> String {
        let raw = self.tasks.inputs.title.text.as_str();
        if self.tasks.edit_title == raw {
            raw.to_string()
        } else if raw.contains(line_input::line_break) {
            flat(raw)
        } else {
            raw.trim().to_string()
        }
    }

    fn open_task_edited(&self) -> bool {
        matches!(self.tasks.panel, Some(Panel::Task(_)))
            && (self.typed_title() != self.tasks.edit_title
                || self.tasks.inputs.description.text != self.tasks.edit_description)
    }

    /// The add form holds something the user typed or chose.
    fn new_task_typed(&self) -> bool {
        let t = &self.tasks;
        let i = &t.inputs;
        t.panel == Some(Panel::Add)
            && (t.add_project != t.add_project_offered
                || [&i.title, &i.due, &i.owner, &i.project]
                    .iter()
                    .any(|input| !input.text.trim().is_empty()))
    }

    /// Drops the question about a new task or a company, and the close, install or task
    /// behind it.
    fn keep_editing(&mut self) {
        if std::mem::take(&mut self.tasks.add_asking) {
            self.cancel_pending_task_open();
        }
        self.companies.asking = None;
        self.tasks.closing = None;
    }

    fn discard_new_task(&mut self, tx: &mut Tx) {
        let pending = self.tasks.pending_open.take();
        self.cancel_pending_task_open();
        self.tasks.add_asking = false;
        self.tasks.panel = None;
        self.tasks.ui = PanelUi::default();
        self.tasks.inputs = PanelInputs::default();
        if let Some(PendingOpen::Task {
            id,
            index,
            expected,
            ..
        }) = pending
        {
            self.open_task_matching(&id, index, expected);
        } else {
            self.resume_after_draft(tx);
        }
    }

    fn asking_about_draft(&self) -> bool {
        self.personal.asking_to_quit()
            || self.memory.close_guard.open
            || self.companies.asking.is_some()
            || self.tasks.add_asking
    }

    /// Gives `next` back once no draft is unsaved. Otherwise keeps it for the answer or the
    /// save it now waits for, in place of anything kept earlier.
    pub(super) fn drafts_settled(&mut self, next: AfterSave) -> Option<AfterSave> {
        self.keep_editing();
        self.cancel_pending_task_open();
        if self.personal.allow_quit()
            && self.memory_close()
            && self.company_close()
            && self.task_close()
        {
            return Some(next);
        }
        if self.asking_about_draft() || (self.edit_busy && !self.personal.dirty()) {
            self.tasks.closing = Some(next);
        }
        None
    }

    /// Goes on with what a settled prompt or save held up. An install also waits for any
    /// other running save.
    pub(super) fn resume_after_draft(&mut self, tx: &mut Tx) {
        match self.tasks.closing.take() {
            None => {}
            Some(AfterSave::Close) => {
                super::window::request_close(self, tx);
            }
            Some(AfterSave::Install(run)) if self.edit_busy => {
                self.tasks.closing = Some(AfterSave::Install(run));
            }
            Some(AfterSave::Install(run)) => {
                let _ = self.install_update_with(run);
            }
            Some(AfterSave::Admit(answer)) => self.admit_install(answer),
        }
    }

    /// Saves the open task's title and description before the app closes. False while that
    /// save runs, or when the draft or a half-typed new task needs the user.
    pub(super) fn task_close(&mut self) -> bool {
        if self.new_task_typed() {
            self.tasks.add_asking = true;
            self.show_unsaved_task();
            return false;
        }
        if !self.open_task_edited() || self.commit_title() {
            return true;
        }
        if !self.edit_busy {
            self.show_unsaved_task();
        }
        false
    }

    /// Like `drafts_settled` for an install the user did not ask for: a draft that can't be
    /// saved without asking refuses it and the page stays as it is.
    pub(super) fn admit_install(&mut self, answer: std::sync::mpsc::Sender<bool>) {
        if self.tasks.closing.is_some()
            || self.personal.dirty()
            || self.personal.busy
            || self.memory.has_unsaved_draft()
            || self.memory.close_guard.saving
            || self.unsaved_company_form().is_some()
            || self.new_task_typed()
        {
            let _ = answer.send(false);
            return;
        }
        let saved = !self.edit_busy
            && (!self.open_task_edited()
                || (!self.tasks.inputs.title.text.trim().is_empty() && self.commit_title()));
        if self.edit_busy {
            self.tasks.closing = Some(AfterSave::Admit(answer));
            return;
        }
        self.updates.applying |= saved;
        let _ = answer.send(saved);
    }

    pub(super) fn task_close_tick(&mut self, tx: &mut Tx) -> bool {
        if (self.tasks.add_asking && !self.new_task_typed())
            || (self.companies.asking.is_some() && !self.asking_about_company())
        {
            self.keep_editing();
            return true;
        }
        if self.edit_busy || self.asking_about_draft() || self.tasks.closing.is_none() {
            return false;
        }
        self.resume_after_draft(tx);
        true
    }

    /// Home shows the problem when the Tasks page is turned off.
    fn show_unsaved_task(&mut self) {
        if self.page() != super::nav::Page::Tasks {
            self.set_view(View::Tasks);
        }
        if self.view != View::Tasks {
            self.go_home();
            let t = &self.tasks;
            self.notice = t.ui.error.clone().or_else(|| t.notice.clone());
        }
    }

    /// Save display fields without changing the original identity text.
    fn flush_title(&mut self, close: bool) -> bool {
        let Some(t) = self.panel_task() else {
            return !self.tasks.edit_failed;
        };
        let (id, index) = (t.meeting_id.clone(), t.index);
        let text = self.typed_title();
        let raw = self.tasks.inputs.title.text.as_str();
        if text != raw && raw.contains(line_input::line_break) && !text.is_empty() {
            self.tasks.inputs.title = TextEdit::new(&text);
        }
        let description = self.tasks.inputs.description.text.clone();
        let title_changed = text != self.tasks.edit_title;
        let description_changed = description != self.tasks.edit_description;
        if title_changed || description_changed {
            if text.is_empty() {
                self.tasks.ui.error = Some("A task needs some text.".into());
                return false;
            }
            return self.save_task_edit(
                &id,
                index,
                title_changed.then_some(text.as_str()),
                super::edit_worker::Field::Title,
                close,
                move |o| {
                    if description_changed {
                        o.description = Some(description);
                    }
                },
            );
        }
        !self.tasks.edit_failed
    }

    fn commit_title(&mut self) -> bool {
        if self.tasks.inputs.title.text.trim().is_empty() {
            self.tasks.ui.error = Some("A task needs some text.".into());
            return false;
        }
        self.tasks.ui.error = None;
        self.cancel_pending_task_open();
        self.flush_title(false)
    }

    fn panel_action_task(&mut self) -> Option<TaskItem> {
        if let Some(task) = self.live_panel_task().cloned() {
            return Some(task);
        }
        let t = &self.tasks;
        let saved_waiting = t
            .edit_item
            .as_ref()
            .and_then(|x| x.waiting_on.as_ref().and_then(|w| w.text.as_deref()))
            .unwrap_or_default();
        let has_draft = t.inputs.title.text != t.edit_title
            || t.inputs.description.text != t.edit_description
            || !t.inputs.owner.text.is_empty()
            || !t.inputs.due.text.is_empty()
            || !t.inputs.project.text.is_empty()
            || !t.subtask_input.text.is_empty()
            || t.waiting_input.text != saved_waiting;
        self.tasks.edit_failed = has_draft;
        self.tasks.notice = Some(SaveError::Moved.notice(has_draft).into());
        None
    }

    fn toggle_panel_task(&mut self) {
        let Some(task) = self.panel_action_task() else {
            return;
        };
        self.toggle_row(&task.meeting_id, task.index);
    }

    fn edit_panel_task_v2(&mut self, edit: core::TaskV2Edit) {
        let Some(task) = self.panel_action_task() else {
            return;
        };
        self.edit_task_v2(&task.meeting_id, task.index, edit);
    }

    fn set_panel_task_mine(&mut self, mine: bool) -> bool {
        let Some(task) = self.panel_action_task() else {
            return false;
        };
        self.set_task_mine(&task.meeting_id, task.index, mine);
        true
    }

    fn set_panel_task_due(&mut self, due: DueChoice) -> bool {
        let Some(task) = self.panel_action_task() else {
            return false;
        };
        self.set_task_due(&task.meeting_id, task.index, due);
        true
    }

    fn set_panel_task_project(&mut self, name: &str) -> bool {
        self.save_panel_task_project(name, false)
    }

    fn save_panel_task_project(&mut self, name: &str, kept: bool) -> bool {
        let Some(task) = self.panel_action_task() else {
            return false;
        };
        self.save_task_project(&task.meeting_id, task.index, name, kept);
        true
    }

    fn assign_panel_area(&mut self, area_id: String) {
        let Some(task) = self.panel_action_task() else {
            return;
        };
        self.assign_area(core::areas::task_key(&task), area_id);
    }

    fn reset_panel_task(&mut self) {
        let Some(task) = self.panel_action_task() else {
            return;
        };
        self.reset_task(&task.meeting_id, task.index);
    }

    fn delete_panel_manual(&mut self) {
        let Some(task) = self.panel_action_task() else {
            return;
        };
        if task.manual {
            self.delete_manual(&task.meeting_id);
        }
    }

    fn commit_due(&mut self) -> bool {
        if self.tasks.panel.is_none() {
            return true;
        }
        let typed = self.tasks.inputs.due.text.trim().to_string();
        let lowered = typed.to_lowercase();
        if typed.is_empty() {
            return true;
        }
        let choice = if matches!(lowered.as_str(), "none" | "no date" | "clear") {
            DueChoice::Clear
        } else if let Some(d) = core::parse_due(&typed, self.tasks.today) {
            DueChoice::Date(d)
        } else {
            self.tasks.ui.due_error =
                Some("Try a date like 12 Nov, 2026-11-12, tomorrow or friday.".into());
            return false;
        };
        let Some(task) = self.panel_action_task() else {
            return false;
        };
        self.tasks.ui.due_error = None;
        self.save_task_due(&task.meeting_id, task.index, choice, true);
        if self.tasks.edit_failed || self.edit_busy {
            return false;
        }
        self.tasks.inputs.due = TextEdit::default();
        true
    }

    fn commit_owner(&mut self) -> bool {
        if self.tasks.panel.is_none() {
            return true;
        }
        let Some(task) = self.panel_action_task() else {
            return false;
        };
        let typed = self.tasks.inputs.owner.text.trim().to_string();
        self.set_task_owner(&task.meeting_id, task.index, &typed);
        if self.tasks.edit_failed || self.edit_busy {
            return false;
        }
        self.tasks.ui.owner_edit = false;
        self.tasks.inputs.owner = TextEdit::default();
        true
    }

    fn commit_new_project(&mut self) -> bool {
        if self.tasks.panel.is_none() {
            return true;
        }
        let Some(task) = self.panel_action_task() else {
            return false;
        };
        let typed = self.tasks.inputs.project.text.trim().to_string();
        if self.cached_project(&typed).is_none() {
            self.tasks.notice = Some("Choose an existing project or click Create first.".into());
            return false;
        }
        if !typed.is_empty() {
            self.save_task_project(&task.meeting_id, task.index, &typed, true);
        }
        if self.tasks.edit_failed || self.edit_busy {
            return false;
        }
        self.tasks.ui.new_project = false;
        self.tasks.inputs.project = TextEdit::default();
        true
    }

    /// Enter in a panel text box. True when it is done with the box (nothing to correct).
    pub fn panel_enter(&mut self) -> bool {
        match self.tasks.panel {
            Some(Panel::Add) => {
                self.commit_add();
                self.tasks.panel.is_none()
            }
            Some(Panel::Task(_)) => {
                let i = &self.tasks.inputs;
                if i.owner.focused {
                    self.commit_owner()
                } else if i.due.focused {
                    self.commit_due()
                } else if i.project.focused {
                    self.commit_new_project()
                } else if i.title.focused || i.description.focused {
                    self.commit_title()
                } else {
                    true
                }
            }
            None => true,
        }
    }

    pub fn commit_add(&mut self) {
        if self.tasks.panel != Some(Panel::Add) {
            return;
        }
        let t = &self.tasks;
        let title = t.inputs.title.text.trim().to_string();
        if title.is_empty() {
            self.tasks.ui.error = Some("Write what needs doing first.".into());
            return;
        }
        let typed = t.inputs.due.text.trim().to_lowercase();
        let due = if typed.is_empty() || matches!(typed.as_str(), "none" | "no date") {
            None
        } else if let Some(d) = core::parse_due(&typed, t.today) {
            Some(d)
        } else {
            self.tasks.ui.due_error =
                Some("Try a due date like 12 Nov, tomorrow or friday.".into());
            return;
        };
        let owner = if t.ui.owner_edit {
            t.inputs.owner.text.trim().to_string()
        } else {
            String::new()
        };
        let typed_project = t.inputs.project.text.trim().to_string();
        let project_typed = if t.ui.new_project && !typed_project.is_empty() {
            Some(typed_project)
        } else {
            t.add_project.clone()
        };
        let project = match project_typed {
            Some(p) => match self.known_project(&p) {
                Some(p) => Some(p),
                None => return,
            },
            None => None,
        };
        // An empty owner is the owner of this tracker.
        let task = ManualTask {
            task: title,
            project,
            owner: (!owner.is_empty()).then(|| owner.clone()),
            due: due.map(|d| d.format("%Y-%m-%d").to_string()),
            mine: Some(owner.is_empty()),
            added: self.tasks.today.format("%Y-%m-%d").to_string(),
            ..ManualTask::default()
        };
        match self.tasks.store.add_manual(task) {
            Ok((o, id)) => {
                self.cancel_pending_task_open();
                self.tasks.overrides = o;
                self.tasks.panel = None;
                self.tasks.ui = PanelUi::default();
                self.tasks.inputs = PanelInputs::default();
                let row = format!("{MANUAL}/{id}");
                self.tasks.added = Some(((row.clone(), 0), self.tasks.panel_return_key()));
                self.tasks.set_cursor(&row, 0);
                self.tasks.keyboard = true;
                self.rebuild_tasks();
            }
            Err(e) => {
                self.tasks.ui.error = Some(super::project::save_notice_for(
                    "tasks add manual",
                    &e,
                    SAVE_FAILED,
                ));
            }
        }
    }

    // ---- the keyboard ----

    /// Reveal the new row after refresh and release returned focus so Enter opens the task.
    pub(super) fn added_task_tick(&mut self, tx: &mut Tx) -> bool {
        if self.areas.refresh_pending {
            return false;
        }
        let Some((row, returned)) = self.tasks.added.take() else {
            return false;
        };
        let returned = tx.focused() == Some(returned.as_str()) || tx.focus_within("tasks-panel");
        if self.view != View::Tasks
            || (!returned && tx.focused().is_some())
            || self.tasks.panel.is_some()
            || !self.tasks.keyboard
            || self.cursor_row() != Some(row)
        {
            return false;
        }
        let Some(key) = self.tasks.cursor_key() else {
            return false;
        };
        if returned {
            tx.blur();
        }
        tx.scroll_into_view(format!("trow-{key}"));
        true
    }

    pub fn move_task_cursor(&mut self, delta: isize, tx: &mut Tx) {
        let rows = self.tasks.visible_rows();
        if rows.is_empty() {
            return;
        }
        let at = self
            .tasks
            .cursor
            .as_ref()
            .and_then(|c| rows.iter().position(|r| r == c));
        let next = match at {
            // The first press shows the cursor where it already is.
            Some(i) if self.tasks.keyboard => {
                (i as isize + delta).clamp(0, rows.len() as isize - 1) as usize
            }
            Some(i) => i,
            None if delta < 0 => rows.len() - 1,
            None => 0,
        };
        let (id, index) = rows[next].clone();
        // With the panel open on a task, it follows only after accepting the transition.
        if matches!(self.tasks.panel, Some(Panel::Task(_))) && !self.open_task(&id, index) {
            return;
        }
        self.tasks.keyboard = true;
        tx.blur();
        self.tasks.set_cursor(&id, index);
        // A card past the first page is not drawn yet. Draw it, then scroll to it.
        self.reveal_card(&id, index);
        if let Some(key) = self.tasks.cursor_key() {
            tx.scroll_into_view(format!("trow-{key}"));
        }
    }

    fn cursor_row(&self) -> Option<RowId> {
        let c = self.tasks.cursor.clone()?;
        self.tasks.visible_rows().contains(&c).then_some(c)
    }
}

/// The Tasks view's own keys. Letters only count while no text box has the keyboard.
pub fn on_key(s: &mut State, e: &KeyEvent, tx: &mut Tx) -> bool {
    if s.tasks.add_asking {
        return true;
    }
    s.tasks.board_live = None;
    if s.tasks.layout == core::TasksLayout::Board && board::on_key(s, e, tx) {
        return true;
    }
    let Key::Text(t) = &e.key else {
        return match e.key {
            Key::Down => {
                s.move_task_cursor(1, tx);
                true
            }
            Key::Up => {
                s.move_task_cursor(-1, tx);
                true
            }
            Key::Enter => match s.cursor_row() {
                Some((id, index)) if s.tasks.keyboard => {
                    s.open_task(&id, index);
                    true
                }
                _ => false,
            },
            Key::Escape => {
                if s.tasks.panel.is_some() {
                    s.close_panel();
                } else if s.tasks.filters_menu
                    || s.tasks.filter_menu.is_some()
                    || s.tasks.status_menu
                    || s.tasks.board_menu.is_some()
                {
                    s.tasks.close_menus();
                } else if s.tasks.group_menu {
                    s.tasks.group_menu = false;
                } else if s.tasks.cleared_menu {
                    s.tasks.cleared_menu = false;
                } else if !s.tasks.search.text.is_empty() {
                    s.tasks.search = TextEdit::new("");
                } else if s.tasks.keyboard || s.tasks.cursor.is_some() {
                    s.tasks.keyboard = false;
                    s.tasks.cursor = None;
                } else {
                    return false;
                }
                true
            }
            _ => false,
        };
    };
    match t.as_str() {
        "j" => s.move_task_cursor(1, tx),
        "k" => s.move_task_cursor(-1, tx),
        "n" => s.open_add(),
        "x" | " " => match s.cursor_row() {
            Some((id, index)) if s.tasks.keyboard => {
                if s.tasks.layout == core::TasksLayout::List {
                    if let Some(key) = s.tasks.item(&id, index).map(tick_key) {
                        s.toggle_list_tick(&key);
                    }
                } else {
                    s.toggle_row(&id, index);
                }
            }
            _ => return false,
        },
        // E edits: the panel opens on the task, with its title ready to type if it is yours.
        "e" | "d" => match s.cursor_row() {
            Some((id, index)) if s.tasks.keyboard => {
                if !s.open_task(&id, index) {
                    return true;
                }
                if t == "d" {
                    s.tasks.ui.due_open = true;
                    s.tasks.inputs.due = focused_input();
                } else if let Some(task) = s.panel_task().filter(|x| x.manual) {
                    s.tasks.inputs.title = input_with(&task.task.clone());
                    s.tasks.ui.title_edit = true;
                }
            }
            _ => return false,
        },
        _ => return false,
    }
    true
}

// ---- small pieces ------------------------------------------------------------------------

fn search_key(s: &mut State, e: &KeyEvent, tx: &mut Tx) -> bool {
    if e.key == Key::Escape {
        s.tasks.search = TextEdit::new("");
        tx.blur();
        return true;
    }
    false
}

fn form_key(s: &mut State, e: &KeyEvent, tx: &mut Tx) -> bool {
    if e.key == Key::Escape {
        s.cancel_rename();
        tx.blur();
        return true;
    }
    false
}

/// Escape in a panel text box closes the panel. Enter goes through `on_submit`.
fn panel_key(s: &mut State, e: &KeyEvent, tx: &mut Tx) -> bool {
    if e.key == Key::Escape {
        s.close_panel();
        let _ = tx;
        return true;
    }
    false
}

static WAITING_RING: rune::Icon = rune::Icon {
    name: "task-waiting-ring",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="6" fill="none" stroke="currentColor" stroke-width="1.5"/><path d="M8 2a6 6 0 0 1 0 12z" fill="currentColor"/>"#,
};
static REVIEW_RING: rune::Icon = rune::Icon {
    name: "task-review-ring",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="6" fill="none" stroke="currentColor" stroke-width="1.5"/><path d="M8 8V2a6 6 0 1 1-6 6z" fill="currentColor"/>"#,
};

fn status_style(
    done: bool,
    status: core::TaskStatus,
    p: Palette,
) -> (&'static rune::Icon, rune::Color, &'static str) {
    use core::TaskStatus::{Review, Todo, Waiting};
    match (done, status) {
        (true, _) => (&super::icons::DONE, p.ok, "Done"),
        (_, Todo) => (&super::icons::CIRCLE, p.faint, "To do"),
        (_, Waiting) => (&WAITING_RING, p.warn, "Waiting"),
        (_, Review) => (&REVIEW_RING, p.task_status, "In review"),
    }
}

/// The round status mark of a row: empty while open, filled with a check when done.
fn status_dot(on: bool, size: f32, p: Palette) -> El {
    super::icons::draw(
        if on {
            &super::icons::DONE
        } else {
            &super::icons::CIRCLE
        },
        size.max(icons::ROW),
        if on { p.ok } else { p.faint },
    )
}

pub(super) fn button(name: impl AsRef<str>, key: impl AsRef<str>, primary: bool, p: Palette) -> El {
    super::widgets::button(
        name.as_ref(),
        key.as_ref(),
        super::widgets::button_role(name.as_ref(), primary),
        p,
    )
}

/// A pill that sets a value: the due shortcuts.
pub(super) fn pill(name: &str, key: &str, on: bool, p: Palette) -> El {
    super::widgets::button(name, key, super::widgets::ButtonRole::Secondary, p)
        .h(28.0)
        .checked(on)
        .fill(if on { p.chip } else { p.card })
}

/// A key cap for the shortcut hints.
pub(super) fn cap(k: &str, p: Palette) -> El {
    text(k.to_string())
        .font(roles::CAPTION.style())
        .color(p.soft)
        .px(5.0)
        .radius(corner(4.0))
        .border(1.0, p.line)
        .fill(p.card)
}

/// `bind` ties the field to its text: `on_line_edit` for a name or title, else `on_edit`.
fn input(
    k: &Kit,
    edit: &TextEdit,
    key: &str,
    placeholder: &str,
    bind: fn(TextInput) -> TextInput,
    p: Palette,
) -> El {
    input_h(k, edit, key, placeholder, bind, 34.0, p)
}

fn input_h(
    k: &Kit,
    edit: &TextEdit,
    key: &str,
    placeholder: &str,
    bind: fn(TextInput) -> TextInput,
    height: f32,
    p: Palette,
) -> El {
    bind(TextInput::new(edit))
        .plain()
        .placeholder(placeholder)
        .on_submit(|s: &mut State, _| {
            s.panel_enter();
        })
        .on_key(panel_key)
        .height(height)
        .build(k)
        .key(key.to_string())
        .border(1.0, if edit.focused { p.accent } else { p.line })
        .radius(corner(8.0))
        .fill(p.card)
        .min_w(0.0)
}

// ---- the top of the page -----------------------------------------------------------------

/// Open tasks the page's filters keep, whatever the Open / Done choice says.
/// Counts stay on one line so the header leaves room for the list.
fn summary_line(s: &State, p: Palette) -> El {
    let t = &s.tasks;
    let filter = t.filter();
    let open: Vec<_> = t
        .items
        .iter()
        .filter(|x| !x.done && !core::is_cleared(x, t.cutoff) && filter.passes_rest(x))
        .map(|x| core::due_bucket(x, t.today))
        .collect();
    let count = |b: DueBucket| open.iter().filter(|due| **due == b).count();
    roles::SMALL
        .line(
            format!(
                "{} overdue \u{b7} {} due today \u{b7} {} open",
                count(DueBucket::Overdue),
                count(DueBucket::Today),
                open.len()
            ),
            p.soft,
        )
        .key("tasks-counts")
}

fn tasks_header(s: &State, k: &Kit, p: Palette, layer: &mut Vec<El>) -> El {
    let title = text("Tasks")
        .key("tasks-title")
        .font(display(PAGE_TITLE).lh(32.0))
        .color(p.ink);
    let left = row()
        .items_center()
        .gap(10.0)
        .min_w(0.0)
        .shrink()
        .child(title)
        .child(summary_line(s, p).mt(4.0));
    let mut right = row().flex_wrap().items_center().gaps(6.0, 8.0);
    if !s.tasks.items.is_empty() {
        right = right.child(
            super::widgets::button(
                "+ Add task",
                "task-add",
                super::widgets::ButtonRole::Secondary,
                p,
            )
            .h(28.0)
            .label("Add a task by hand (N)")
            .on_press(|s: &mut State| s.open_add()),
        );
    }
    right = right
        .child(board::layout_toggle(s, k, p))
        .child(redo_older_menu(s, k, p, layer));
    row()
        .key("tasks-header")
        .w_full()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gaps(8.0, 12.0)
        .mb(10.0)
        .child(left)
        .child(right)
}

pub(crate) fn group_label(by: TaskGrouping) -> &'static str {
    match by {
        TaskGrouping::Due => "Due date",
        TaskGrouping::Project => "Project",
        TaskGrouping::Meeting => "Meeting",
        TaskGrouping::Team => "Team",
        TaskGrouping::Status => "Status",
        TaskGrouping::Owner => "Owner",
    }
}

fn choose_grouping(s: &mut State, by: TaskGrouping) {
    let timing = super::Operation::new(super::TimedAction::TaskFilter);
    s.tasks.close_menus();
    s.tasks.grouping = by;
    s.tasks.grouping_loaded = true;
    s.tasks.cancel_hidden_rename();
    s.publish_edit(super::edit_worker::Job::Grouping {
        store: s.tasks.store.clone(),
        by,
    });
    timing.ready();
}

fn group_control(s: &State, k: &Kit, p: Palette, layer: &mut Vec<El>) -> El {
    let open = s.tasks.group_menu;
    if open {
        let mut menu = col();
        for by in [
            TaskGrouping::Due,
            TaskGrouping::Project,
            TaskGrouping::Meeting,
            TaskGrouping::Team,
            TaskGrouping::Status,
            TaskGrouping::Owner,
        ] {
            if by == TaskGrouping::Project && !s.config.features.projects {
                continue;
            }
            let select = move |s: &mut State, tx: &mut rune::Tx| {
                choose_grouping(s, by);
                tx.focus("task-grouping", tx.by_keys());
            };
            let name = group_label(by);
            let selected = s.tasks.grouping_loaded && s.tasks.grouping == by;
            menu = menu.child(
                menu_row(name, p, None, selected.then_some(&icons::CHECK), None)
                    .h(Space::X32)
                    .key(format!(
                        "task-group-choice-{}",
                        name.replace(' ', "-").to_lowercase()
                    ))
                    .checked(selected)
                    .on_press(select)
                    .on_key(super::widgets::plain_enter(select)),
            );
        }
        menu_surface(
            k,
            p,
            layer,
            menu,
            (
                "task-group-menu",
                "task-grouping",
                Side::Bottom,
                Align::End,
                Size::SEARCH_W,
            ),
            |s| s.tasks.group_menu = false,
        );
    }
    let label = format!("Group: {}", group_label(s.tasks.grouping));
    let trigger = super::widgets::group_button("task-grouping", label, true, p);
    super::widgets::menu_trigger(trigger, open, p, move |s| {
        let open = !s.tasks.group_menu;
        s.tasks.close_menus();
        s.tasks.group_menu = open;
    })
}

fn toolbar(s: &State, k: &Kit, p: Palette, layer: &mut Vec<El>) -> El {
    let t = &s.tasks;
    let mut search = TextInput::new(&t.search)
        .leading_icon(&super::icons::SEARCH)
        .leading_icon_size(icons::INLINE)
        .plain()
        .placeholder("Search tasks")
        .on_line_edit(|s: &mut State| &mut s.tasks.search)
        .on_change(|s: &mut State, _| s.tasks.cancel_hidden_rename())
        .on_key(search_key)
        .height(Size::CONTROL)
        .width(Some(170.0))
        .build(k)
        .key("task-search")
        .radius(corner(Radius::ROW))
        .fill(p.chip);
    if t.search.focused {
        search = search.border(Elevation::RING_SPREAD, p.accent);
    } else if p.is_dark() {
        search = search.border(Elevation::RING_SPREAD, p.field_line);
    }
    let any_scope = t.person.is_some() || t.area.is_some() || t.meeting.is_some();
    row()
        .key("task-toolbar")
        .w_full()
        .flex_wrap()
        .items_center()
        .gaps(Space::X6, Space::X8)
        .mb(Space::X10)
        .child(status_filter(s, k, p, layer))
        .children(any_scope.then(|| {
            button("Clear", "tasks-filters-clear", false, p)
                .h(Size::CONTROL)
                .label("Clear person, area and meeting")
                .on_press(|s: &mut State| s.tasks.clear_scope())
        }))
        .child(el().grow(1.0).min_w(Space::X0))
        .child(filters_menu(s, k, p, layer))
        .children((t.layout == core::TasksLayout::List).then(|| group_control(s, k, p, layer)))
        .child(search)
}

fn menu_trigger(name: &str, key: &str, p: Palette) -> El {
    value_button(
        row()
            .gap(6.0)
            .items_center()
            .child(roles::CONTROL.wrap(name, p.ink))
            .child(caret(p)),
        key,
        name.into(),
        p,
    )
}

fn status_filter(s: &State, k: &Kit, p: Palette, layer: &mut Vec<El>) -> El {
    let name = match s.tasks.done {
        DoneFilter::Open => "Open",
        DoneFilter::Done => "Done",
        DoneFilter::All => "All",
    };
    let mut menu = Menu::new("tasks-status-menu")
        .trigger(
            menu_trigger(name, "task-status-filter", p).on_press(|s: &mut State| {
                let open = !s.tasks.status_menu;
                s.tasks.close_menus();
                s.tasks.status_menu = open;
            }),
        )
        .open(s.tasks.status_menu)
        .placement(Placement::BottomStart)
        .min_width(150.0);
    if s.tasks.status_menu {
        menu = menu.on_close(|s: &mut State| s.tasks.status_menu = false);
        for (name, value) in [
            ("Open", DoneFilter::Open),
            ("Done", DoneFilter::Done),
            ("All", DoneFilter::All),
        ] {
            menu = menu.item(
                MenuItem::new(name)
                    .checked(s.tasks.done == value)
                    .on_select(move |s: &mut State| {
                        s.tasks.done = value;
                        s.tasks.close_menus();
                        s.save_task_filters();
                    }),
            );
        }
    }
    menu.build(&super::theme::menu_kit(k.clone()), layer)
}

fn filters_menu(s: &State, k: &Kit, p: Palette, layer: &mut Vec<El>) -> El {
    let open = s.tasks.filters_menu || s.tasks.filter_menu.is_some();
    let mut menu = Menu::new("tasks-filters-menu")
        .trigger(
            menu_trigger(
                if s.tasks.who == Who::Mine && s.tasks.include_unassigned {
                    "Filters: Mine + unassigned"
                } else if s.tasks.who == Who::Mine {
                    "Filters: Mine"
                } else {
                    "Filters"
                },
                "task-filters",
                p,
            )
            .on_press(|s: &mut State| {
                let open = !s.tasks.filters_menu && s.tasks.filter_menu.is_none();
                s.tasks.close_menus();
                s.tasks.filters_menu = open;
            }),
        )
        .open(open)
        .placement(Placement::BottomEnd)
        .min_width(Size::SEARCH_W)
        .max_width(300.0);
    if open {
        menu = menu
            .on_close(|s: &mut State| s.tasks.close_menus())
            .group_label("Owner");
        for (name, who) in [("Everyone", Who::Everyone), ("Mine", Who::Mine)] {
            menu = menu.item(MenuItem::new(name).checked(s.tasks.who == who).on_select(
                move |s: &mut State| {
                    s.tasks.who = who;
                    s.tasks.close_menus();
                    s.save_task_filters();
                },
            ));
        }
        menu = menu
            .item(
                MenuItem::new("Include unassigned")
                    .checked(s.tasks.include_unassigned)
                    .on_select(|s: &mut State| {
                        s.tasks.include_unassigned = !s.tasks.include_unassigned;
                        s.tasks.close_menus();
                        s.save_task_filters();
                    }),
            )
            .separator();
        for item in board::filter_submenus(s) {
            menu = menu.item(item);
        }
        menu = menu
            .separator()
            .item(MenuItem::new("Clear filters").on_select(|s: &mut State| {
                s.tasks.who = Who::Everyone;
                s.tasks.include_unassigned = false;
                s.tasks.done = DoneFilter::Open;
                s.tasks.search = TextEdit::default();
                s.tasks.clear_scope();
                s.tasks.close_menus();
                s.save_task_filters();
            }));
        menu = menu.separator().item(
            MenuItem::new("Hide older tasks...")
                .on_select(|s: &mut State| s.open_hidden_task_filters()),
        );
        if s.tasks.cutoff.is_some() {
            menu = menu.item(
                MenuItem::new("Show hidden tasks")
                    .checked(s.tasks.show_cleared)
                    .on_select(|s: &mut State| {
                        s.tasks.close_menus();
                        s.tasks.show_cleared = !s.tasks.show_cleared;
                        s.rebuild_tasks();
                    }),
            );
        }
    }
    menu.build(&super::theme::menu_kit(k.clone()), layer)
}

// ---- a task row ------------------------------------------------------------------------

/// A small coloured dot that gives each project the same mark on every row.
fn project_dot(name: &str, p: Palette) -> El {
    let ink = if name == UNSORTED {
        p.faint
    } else {
        let h = name
            .bytes()
            .fold(0u32, |a, b| a.wrapping_mul(31).wrapping_add(u32::from(b)));
        [p.ink, p.soft, p.faint][(h % 3) as usize]
    };
    el().size(7.0, 7.0).radius(4.0).fill(ink)
}

/// The owner as a small initial in a circle: "Me" is drawn in the accent. None when nobody
/// owns the task.
pub(in crate::ui) fn owner_name(t: &TaskItem) -> Option<(String, bool)> {
    match (t.mine, t.owner.as_deref()) {
        (Some(true), _) => Some(("Me".to_string(), true)),
        (_, Some(o)) => Some((o.to_string(), false)),
        _ => None,
    }
}

fn avatar(name: &str, me: bool, size: f32, p: Palette) -> El {
    let initial: String = if me {
        "Me".into()
    } else {
        name.chars().take(1).flat_map(char::to_uppercase).collect()
    };
    let (fill, ink) = if me {
        (p.ink, p.card)
    } else {
        (p.card, p.soft)
    };
    col()
        .w(if me { size + 12.0 } else { size })
        .h(size)
        .radius(size / 2.0)
        .center()
        .fill(fill)
        .border(1.0, if me { p.ink } else { p.faint })
        .label(name)
        .help(name)
        .child(
            text(initial)
                .font(TextStyle::new(12.0, 600.0).lh(size))
                .color(ink),
        )
}

fn date_chip_text(t: &TaskItem, today: NaiveDate) -> Option<(String, String, Urgency)> {
    let (phrase, urgency) = core::due_phrase(t, today)?;
    let dated = if matches!(urgency, Urgency::Soon | Urgency::Calm) && phrase != "Due tomorrow" {
        t.due_date.map(due_text).unwrap_or_else(|| phrase.clone())
    } else {
        phrase.clone()
    };
    let plain = dated.strip_prefix("Due ").unwrap_or(&dated);
    let mut shown = plain.to_string();
    if let Some(first) = shown.get(..1) {
        shown = format!("{}{}", first.to_uppercase(), &shown[1..]);
    }
    Some((shown, phrase, urgency))
}

/// The due date as plain right-aligned text: late in amber, today in the accent. A date the
/// summary guessed is drawn softer than one somebody chose.
fn date_chip(t: &TaskItem, today: NaiveDate, p: Palette) -> Option<El> {
    let (shown, phrase, urgency) = date_chip_text(t, today)?;
    let guessed = t.due_default;
    let (ink, weight) = match urgency {
        Urgency::Late => (p.warn, 600.0),
        Urgency::Today if guessed => (p.task_status, 500.0),
        Urgency::Today => (p.task_status, 600.0),
        Urgency::Soon if guessed => (p.faint, 500.0),
        Urgency::Soon => (p.soft, 500.0),
        Urgency::Calm => (p.faint, 400.0),
    };
    Some(
        text(shown)
            .font(
                roles::Role {
                    weight,
                    ..roles::META
                }
                .style(),
            )
            .color(ink)
            .truncate()
            .min_w(0.0)
            .help(if guessed {
                format!("{phrase}. Guessed date.")
            } else {
                phrase
            }),
    )
}

fn due_chip(t: &TaskItem, today: NaiveDate, p: Palette) -> Option<El> {
    Some(
        col().items_end().child(date_chip(t, today, p)?).children(
            t.due_default
                .then(|| roles::META.wrap("Guessed date", p.soft)),
        ),
    )
}

fn panel_due_chip(t: &TaskItem, today: NaiveDate, p: Palette) -> Option<El> {
    let date = date_chip(t, today, p)?;
    if !t.due_default {
        return Some(date);
    }
    Some(
        col()
            .min_w(0.0)
            .items_start()
            .gap(2.0)
            .child(date)
            .child(roles::META.line("Guessed date", p.soft)),
    )
}

fn compact_meta(t: &TaskItem, today: NaiveDate, p: Palette) -> El {
    let owner = owner_name(t)
        .map(|(name, _)| name)
        .unwrap_or_else(|| "No owner".into());
    let mut meta = row()
        .key(format!("task-meta-{}-{}", t.meeting_id, t.index))
        .min_w(0.0)
        .gap(4.0)
        .items_center()
        .child(roles::META.line(&owner, p.soft).max_w(144.0).help(&owner));
    if let Some(date) = date_chip(t, today, p) {
        meta = meta
            .child(roles::META.wrap("\u{b7}", p.faint))
            .child(date)
            .children(
                t.due_default
                    .then(|| roles::META.line("\u{b7} guessed", p.soft)),
            );
    }
    if let Some(wait) = t.waiting_label.as_deref().filter(|_| !t.done) {
        meta = meta
            .child(roles::META.wrap("\u{b7}", p.faint))
            .child(roles::META.line(format!("Waiting on {wait}"), p.soft));
    }
    meta
}

/// What tells visible rows with the same title apart, for screen readers. Unique titles are absent.
fn duplicate_title_details(s: &State, view: &TaskView) -> HashMap<RowId, String> {
    let rows: Vec<(String, &TaskItem)> = view
        .rows(false, &s.tasks.collapsed)
        .into_iter()
        .map(|row| {
            let task = &s.tasks.items[row];
            (flat(shown_title(s, task)), task)
        })
        .collect();
    let mut titles: HashMap<&str, usize> = HashMap::new();
    for (title, _) in &rows {
        *titles.entry(title.as_str()).or_default() += 1;
    }
    let mut same: HashMap<(&str, &str), Vec<&TaskItem>> = HashMap::new();
    for (title, task) in &rows {
        if titles[title.as_str()] > 1 {
            same.entry((title.as_str(), task.meeting_title.as_str()))
                .or_default()
                .push(task);
        }
    }
    let mut details = HashMap::new();
    for ((_, meeting), tasks) in same {
        let facts: Vec<[String; 4]> = tasks
            .iter()
            .map(|task| {
                let date = task.meeting_date.map(|d| d.format("%-d %b %Y").to_string());
                let owner = owner_name(task).map(|(name, _)| name);
                let due = date_chip_text(task, s.tasks.today).map(|(shown, _, _)| shown);
                [
                    format!("meeting date: {}", date.as_deref().unwrap_or("none")),
                    format!("owner: {}", owner.as_deref().unwrap_or("none")),
                    format!("due: {}", due.as_deref().unwrap_or("none")),
                    format!("status: {}", s.shown_card(task).status_label()),
                ]
            })
            .collect();
        let varies: [bool; 4] =
            std::array::from_fn(|column| facts.iter().any(|fact| fact[column] != facts[0][column]));
        let meeting = flat(meeting);
        let mut seen: HashMap<String, usize> = HashMap::new();
        for (task, own) in tasks.iter().zip(&facts) {
            let mut parts: Vec<&str> = Vec::new();
            if !meeting.is_empty() {
                parts.push(&meeting);
            }
            for (fact, varies) in own.iter().zip(varies) {
                if varies {
                    parts.push(fact);
                }
            }
            let mut text = parts.join(", ");
            let count = seen.entry(text.clone()).or_default();
            *count += 1;
            if *count > 1 || text.is_empty() {
                let separator = if text.is_empty() { "" } else { ", " };
                text = format!("{text}{separator}copy {count}");
            }
            details.insert((task.meeting_id.clone(), task.index), text);
        }
    }
    details
}

/// How much of the row the properties take, which depends on the room the list has.
#[derive(Clone, Copy)]
struct RowLayout<'a> {
    selected: Option<&'a TaskItem>,
    /// The project column's width; zero hides it.
    project_w: f32,
    compact: bool,
    duplicates: &'a HashMap<RowId, String>,
}

fn task_tick_feedback(s: &State, task: &TaskItem, scope: &str, p: Palette) -> Option<El> {
    let key = s.tasks.pending_key(task);
    let write = s.tasks.board_pending.get(&key)?.feedback.as_ref()?;
    match write.state {
        TickState::Pending => None,
        TickState::Retrying => Some(
            row()
                .gap(6.0)
                .items_center()
                .child(super::icons::draw(
                    &super::icons::LOADER_CIRCLE,
                    super::icons::INLINE,
                    p.faint,
                ))
                .child(roles::CONTROL.wrap("Saving", p.faint).role("status")),
        ),
        TickState::Failed { error, .. } => {
            let retry = super::widgets::notice_action("Try again", p)
                .key(format!("{scope}-retry-{}-{}", task.meeting_id, task.index))
                .focus_ring(1.0, 0.0, p.line)
                .help(error.message())
                .on_press(move |s: &mut State| s.retry_checkbox(&key));
            Some(super::widgets::inline_notice("Not saved.", retry, p))
        }
    }
}

fn task_row(s: &State, t: &TaskItem, lay: RowLayout<'_>, p: Palette) -> El {
    let shown = s.shown_card(t);
    let t = &*shown;
    let id = t.meeting_id.clone();
    let index = t.index;
    let row_id = (id.clone(), index);
    let flat_name = flat(shown_title(s, t));
    let name = flat_name.as_str();
    let spoken = match lay.duplicates.get(&row_id) {
        Some(details) => format!("{name} ({details})"),
        None => name.to_owned(),
    };
    let me = Some(row_id);
    let tasks = &s.tasks;
    let key = tick_key(t);
    let on = t.done;
    let row_key = list_row_key(t);
    let selected = lay
        .selected
        .is_some_and(|task| task.meeting_id == id && task.index == index);
    let at_cursor = tasks.keyboard && tasks.cursor == me && !selected;
    let hovered = tasks.hovered == me;
    let (mark, status_ink, status) = status_style(on, t.status, p);
    let tick = pressable(
        col()
            .size(32.0, row_height(36.0))
            .center()
            .child(super::icons::draw(mark, 16.0, status_ink).trace_name(mark.name)),
    )
    .role("checkbox")
    .checked(on)
    .label(spoken.clone())
    .help(status)
    .key(format!("ttick-{id}-{index}"))
    .on_press(move |s: &mut State| s.toggle_list_tick(&key));
    let role = if on { roles::SMALL } else { roles::NAME };
    let ink = if on { p.faint } else { p.ink };
    let title = if lay.compact {
        role.wrap(name, ink).wrap_anywhere().max_lines(2)
    } else {
        role.line(name, ink)
    };
    let title = if on {
        title.strike(0, name.len(), None)
    } else {
        title
    }
    .help_when_truncated(name);
    let open = {
        let id = id.clone();
        move |s: &mut State| {
            s.open_task(&id, index);
        }
    };
    let owner = owner_name(t)
        .map(|(name, _)| name)
        .unwrap_or_else(|| "No owner".into());
    let status_word = (!on && t.status != core::TaskStatus::Todo)
        .then(|| roles::META.bold().wrap(status, status_ink));
    let conflict = core::task_conflict_versions(&s.relay_ui.conflicts, t).map(|count| {
        roles::META
            .bold()
            .wrap(format!("{count} versions"), p.warn)
            .role("status")
    });
    let meta = row()
        .min_w(0.0)
        .gap(8.0)
        .items_center()
        .children(status_word)
        .children(conflict);
    let content = row()
        .min_w(0.0)
        .gap(8.0)
        .items_center()
        .child(title.grow(1.0))
        .child(meta);
    let content = if lay.compact {
        col().child(content).child(compact_meta(t, tasks.today, p))
    } else {
        content
    };
    let open_title = pressable(content)
        .key(format!("ttask-{row_key}"))
        .label(format!("Open the task: {spoken}"))
        .w_full()
        .min_w(0.0)
        .min_h(row_height(36.0))
        .on_press(open.clone());
    let toggle = (!t.subtasks.is_empty()).then(|| {
        let row_id = (id.clone(), index);
        let expanded = tasks.expanded_subtasks.contains(&row_id);
        pressable(
            row()
                .gap(4.0)
                .items_center()
                .child(chevron(expanded, p))
                .child(roles::META.line(t.progress(), p.soft)),
        )
        .key(format!("subtasks-toggle-{id}-{index}"))
        .label(format!(
            "{} subtasks: {}",
            if expanded { "Hide" } else { "Show" },
            spoken
        ))
        .expanded(expanded)
        .min_h(28.0)
        .help("Subtasks")
        .on_press(move |s: &mut State| {
            if !s.tasks.expanded_subtasks.remove(&row_id) {
                s.tasks.expanded_subtasks.insert(row_id.clone());
            }
        })
    });
    let copy = col().grow(1.0).min_w(0.0).child(open_title);
    let mut props = row()
        .items_center()
        .gap(8.0)
        .child(roles::META.line(&owner, p.soft).w(120.0).help(&owner));
    if !lay.compact && lay.project_w > 0.0 {
        props = props.child(
            row()
                .w(lay.project_w)
                .items_center()
                .gap(6.0)
                .help(&t.project)
                .label(format!("Project: {}", t.project))
                .child(project_dot(&t.project, p))
                .children((lay.project_w > 30.0).then(|| roles::META.line(&t.project, p.faint))),
        );
    }
    props = props.child(
        row()
            .w(96.0)
            .justify_end()
            .items_center()
            .children(due_chip(t, tasks.today, p)),
    );
    let props = pressable(props)
        .key(format!("tmeta-{id}-{index}"))
        .focusable(false)
        .on_press(open);
    let mut line = row()
        .w_full()
        .items_center()
        .gap(6.0)
        .px(6.0)
        .key(format!("trow-{row_key}"))
        .min_h(row_height(36.0))
        .py(if lay.compact { 4.0 } else { 0.0 })
        .radius(corner(6.0))
        .child(tick)
        .child(copy)
        .children(toggle)
        .children((!lay.compact).then_some(props))
        .on_hover_change({
            let id = id.clone();
            move |s: &mut State, inside, _| {
                let me = Some((id.clone(), index));
                if inside {
                    s.tasks.hovered = me;
                } else if s.tasks.hovered == me {
                    s.tasks.hovered = None;
                }
            }
        });
    if selected {
        line = line.fill(p.sel);
    } else if at_cursor {
        line = line.fill(p.chip).outline(1.0, 0.0, p.line);
    } else if hovered {
        line = line.fill(p.chip);
    }
    let feedback = task_tick_feedback(s, t, "ttick", p);
    let mut out = col()
        .key(format!("task-list-row-{row_key}"))
        .w_full()
        .child(line)
        .children(feedback.map(|line| {
            line.key(format!("ttick-save-{id}-{index}"))
                .ml(38.0)
                .mr(12.0)
                .mb(6.0)
        }));
    for sub in t
        .subtasks
        .iter()
        .filter(|_| tasks.expanded_subtasks.contains(&(id.clone(), index)))
    {
        let (id, sub_id, done) = (t.meeting_id.clone(), sub.id.clone(), sub.done);
        let title = flat(&sub.title);
        out = out.child(
            pressable(
                row()
                    .w_full()
                    .gap(8.0)
                    .items_center()
                    .child(status_dot(done, 18.0, p))
                    .child(
                        roles::SMALL
                            .wrap(title.as_str(), if done { p.faint } else { p.soft })
                            .max_lines(2)
                            .grow(1.0)
                            .min_w(0.0),
                    ),
            )
            .key(format!("subtick-{}-{}-{}", t.meeting_id, index, sub.id))
            .label(format!("Subtask: {title}"))
            .role("checkbox")
            .checked(done)
            .ml(42.0)
            .mr(12.0)
            .py(5.0)
            .radius(corner(5.0))
            .hover(p.chip)
            .on_press(move |s: &mut State| {
                s.edit_task_v2(
                    &id,
                    index,
                    core::TaskV2Edit::SubtaskTick {
                        key: core::subtask_tick_key(
                            &s.tasks
                                .item(&id, index)
                                .map(|t| t.stable_id.clone())
                                .unwrap_or_default(),
                            &sub_id,
                        ),
                        done: !done,
                    },
                )
            }),
        );
    }
    out
}

// ---- the groups --------------------------------------------------------------------------

pub(super) fn chevron(open: bool, p: Palette) -> El {
    label(
        if open { "\u{25bc}" } else { "\u{25b6}" },
        9.0,
        400.0,
        p.faint,
    )
    .w(icons::INLINE)
}

fn rename_form(k: &Kit, s: &State, p: Palette) -> El {
    let input = TextInput::new(&s.tasks.rename_input)
        .plain()
        .placeholder("Project name")
        .on_line_edit(|s: &mut State| &mut s.tasks.rename_input)
        .on_submit(|s: &mut State, _| s.commit_rename())
        .on_key(form_key)
        .height(34.0)
        .build(k)
        .key("rename-input")
        .border(1.0, p.accent) // focus ring
        .radius(corner(8.0))
        .fill(p.card)
        .grow(1.0)
        .min_w(0.0);
    row()
        .w_full()
        .gap(8.0)
        .items_center()
        .child(input)
        .child(button("Save", "rename-save", true, p).on_press(|s: &mut State| s.commit_rename()))
        .child(
            button("Cancel", "rename-cancel", false, p).on_press(|s: &mut State| s.cancel_rename()),
        )
}

/// A group's heading bar: fold arrow, name, count, and the group's own action.
fn group_header(s: &State, k: &Kit, g: &TaskGroup, n: usize, p: Palette) -> El {
    if let GroupKind::Project(name) = &g.kind
        && s.tasks.rename.as_ref().is_some_and(|r| r.from == *name)
    {
        return col().w_full().pt(10.0).pb(6.0).child(rename_form(k, s, p));
    }
    let open = !s.tasks.collapsed.contains(&g.key);
    let key = g.key.clone();
    let mut fold = row()
        .w_full()
        .gap(8.0)
        .items_center()
        .min_w(0.0)
        .child(chevron(open, p))
        .child(roles::GROUP.line(
            if g.kind == GroupKind::Status && g.label == "Waiting on" {
                "Waiting"
            } else {
                &g.label
            },
            p.ink,
        ))
        .child(roles::META.medium().wrap(g.rows.len().to_string(), p.faint));
    if let Some(d) = &g.detail {
        fold = fold.child(roles::META.wrap(d, p.faint).ml(4.0));
    }
    fold = fold.child(
        el().key(format!("tgroup-rule-{n}"))
            .h(Elevation::RING_SPREAD)
            .grow(1.0)
            .min_w(Space::X0)
            .ml(Space::X6)
            .fill(p.line)
            .opacity(0.7)
            .a11y_hidden(),
    );
    let toggle = pressable(fold)
        .key(format!("tgroup-fold-{n}"))
        .label(format!(
            "{} {}, {} open",
            if open { "Fold" } else { "Unfold" },
            g.label,
            g.open
        ))
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .px(8.0)
        .radius(corner(6.0))
        .on_press(move |s: &mut State| {
            if !s.tasks.collapsed.remove(&key) {
                s.tasks.collapsed.insert(key.clone());
            }
        });
    let mut head = row().w_full().h(32.0).gap(6.0).items_center().child(toggle);
    match &g.kind {
        GroupKind::Project(name) if name != UNSORTED => {
            let merge_name = name.clone();
            head = head.child(
                pressable(roles::META.medium().wrap("Merge into...", p.faint))
                    .key(format!("tmerge-{n}"))
                    .px(6.0)
                    .py(2.0)
                    .radius(corner(6.0))
                    .hover(p.chip)
                    .on_press(move |s: &mut State| s.start_project_merge(&merge_name)),
            );
            let name = name.clone();
            head = head.child(
                pressable(roles::META.medium().wrap("Rename", p.faint))
                    .key(format!("trename-{n}"))
                    .label(format!("Rename the project {name}"))
                    .px(6.0)
                    .py(2.0)
                    .mr(6.0)
                    .radius(corner(6.0))
                    .hover(p.chip)
                    .on_press(move |s: &mut State| s.start_rename(&name)),
            );
        }
        GroupKind::Meeting(id) if id != MANUAL => {
            let id = id.clone();
            head = head.child(
                super::widgets::quiet_button("Open", &format!("tgroup-open-{n}"), p)
                    .label(format!("Open the meeting {}", g.label))
                    .mr(6.0)
                    .on_press(move |s: &mut State, tx: &mut rune::Tx| s.open_meeting(&id, tx)),
            );
        }
        _ => {}
    }
    head
}

fn group_card(s: &State, k: &Kit, g: &TaskGroup, n: usize, lay: RowLayout<'_>, p: Palette) -> El {
    let mut card = col()
        .key(format!("tgroup-{n}"))
        .w_full()
        .mt(roles::GROUP_TOP)
        .child(group_header(s, k, g, n, p));
    if s.tasks.collapsed.contains(&g.key) {
        return card;
    }
    for &row_index in &g.rows {
        card = card.child(task_row(s, &s.tasks.items[row_index], lay, p));
    }
    card
}

/// "5 Nov", with the year when it is not this one.
fn cutoff_text(day: NaiveDate, today: NaiveDate) -> String {
    if chrono::Datelike::year(&day) == chrono::Datelike::year(&today) {
        day.format("%-d %b").to_string()
    } else {
        day.format("%-d %b %Y").to_string()
    }
}

/// The quiet line at the end of the list: what is cleared, a way to look at it, and a way to
/// change the cutoff.
fn cleared_line(s: &State, k: &Kit, p: Palette, layer: &mut Vec<El>) -> El {
    let t = &s.tasks;
    let link = |text: &str, key: &str, help: String| {
        super::widgets::quiet_button(text, key, p).label(help)
    };
    let mut line = row().flex_wrap().items_center().gaps(2.0, 4.0);
    let change_text = if let Some(day) = t.cutoff {
        let day = cutoff_text(day, t.today);
        let (said, action) = if t.show_cleared {
            (
                format!("Showing tasks from meetings before {day}."),
                "Hide them",
            )
        } else {
            (
                format!("Tasks from meetings before {day} are cleared."),
                "Show them",
            )
        };
        line = line.child(roles::META.wrap(said, p.faint)).child(
            link(
                action,
                "cleared-toggle",
                format!("{action}: tasks from meetings before {day}"),
            )
            .on_press(|s: &mut State| {
                s.tasks.show_cleared = !s.tasks.show_cleared;
                s.tasks.cursor = None;
                s.leave_panel();
                s.rebuild_tasks();
            }),
        );
        "Change"
    } else {
        "Hide unedited tasks from meetings older than..."
    };
    let trigger = link(
        change_text,
        "cleared-change",
        "Choose the meeting age for hiding unedited tasks".into(),
    )
    .on_press(|s: &mut State| s.tasks.cleared_menu = !s.tasks.cleared_menu);
    let mut menu = Menu::new("cleared-menu")
        .trigger(trigger)
        .open(t.cleared_menu)
        .placement(Placement::TopStart)
        .min_width(180.0);
    if t.cleared_menu {
        menu = menu.on_close(|s: &mut State| s.tasks.cleared_menu = false);
        for (name, days) in [
            ("Older than 7 days", Some(7)),
            ("Older than 14 days", Some(14)),
            ("Older than 30 days", Some(30)),
            ("Keep all", None),
        ] {
            menu = menu.item(
                MenuItem::new(name)
                    .checked(days.is_none() && t.cutoff.is_none())
                    .on_select(move |s: &mut State| {
                        s.tasks.cleared_menu = false;
                        if let Some(days) = days {
                            s.tasks.clear_confirm = Some(days);
                        } else {
                            s.set_cutoff_days(None);
                        }
                    }),
            );
        }
    }
    let mut out = col()
        .key("tasks-cleared")
        .w_full()
        .mt(if t.panel.is_some() { 16.0 } else { 20.0 });
    if t.clear_confirm.is_none() {
        return out.child(line.child(menu.build(k, layer)));
    }
    if let Some(days) = t.clear_confirm {
        let cutoff = t.today - Duration::days(days);
        let count = t
            .all
            .iter()
            .filter(|task| core::is_cleared(task, Some(cutoff)))
            .count();
        out = out.child(super::widgets::banner("Hide old tasks?", format!("Hide {count} unedited tasks from meetings older than {days} days? This includes open and finished tasks. Tasks added by hand or edited stay visible. You can show hidden tasks again here."), super::widgets::BannerKind::Info, p)
            .child(row().gap(8.0).flex_wrap()
                .child(button("Keep tasks", "clear-cancel", true, p).on_press(|s: &mut State| s.tasks.clear_confirm = None))
                .child(button(format!("Hide {count} tasks"), "clear-confirm", false, p).on_press(move |s: &mut State| { s.tasks.clear_confirm = None; s.set_cutoff_days(Some(days)); }))));
    }
    out
}

fn empty_tasks_state(s: &State, p: Palette) -> El {
    if s.tasks.items.is_empty() {
        return col()
            .w_full()
            .pt(16.0)
            .gap(8.0)
            .child(roles::SMALL.wrap("No tasks yet.", p.faint))
            .child(
                quiet_button("Add task", "tasks-empty-add", p)
                    .on_press(|s: &mut State| s.open_add()),
            );
    }

    let actions = row()
        .gap(6.0)
        .flex_wrap()
        .child(
            quiet_button("Clear filters", "tasks-clear-filters", p).on_press(|s: &mut State| {
                s.tasks.who = Who::Everyone;
                s.tasks.include_unassigned = false;
                s.tasks.done = DoneFilter::All;
                s.tasks.search = TextEdit::default();
                s.tasks.clear_scope();
                s.save_task_filters();
            }),
        )
        .children((s.tasks.who == Who::Mine).then(|| {
            quiet_button("Everyone", "tasks-empty-everyone", p)
                .on_press(|s: &mut State| s.tasks.who = Who::Everyone)
        }));
    empty_state(
        "No tasks match these filters",
        "Clear the filters to see your tasks.",
        Some(actions),
        p,
    )
}

fn key_hints(board: bool, p: Palette) -> El {
    let hint = |keys: &[&str], what: &str| {
        let mut r = row().gap(4.0).items_center();
        for k in keys {
            r = r.child(cap(k, p));
        }
        r.child(roles::META.wrap(what, p.faint).ml(2.0))
    };
    row()
        .key("tasks-keys")
        .flex_wrap()
        .gaps(6.0, 16.0)
        .mt(24.0)
        .child(hint(&["J", "K"], "move"))
        .children(board.then(|| hint(&["\u{2190}", "\u{2192}"], "column")))
        .children(board.then(|| hint(&["Shift", "\u{2190}", "\u{2192}"], "move card")))
        .children(board.then(|| hint(&["M"], "menu")))
        .child(hint(&["Enter"], "open"))
        .child(hint(&["X"], "done"))
        .child(hint(&["N"], "add"))
        .child(hint(&["/"], "search"))
        .child(hint(&["Esc"], "close"))
}

// ---- the panel ---------------------------------------------------------------------------

/// A property of the task: a fixed label, then its control.
pub(super) fn prop_row(name: &str, control: El, p: Palette) -> El {
    row()
        .w_full()
        .gap(12.0)
        .items_start()
        .min_h(36.0)
        .child(roles::META.medium().wrap(name, p.faint).w(68.0).mt(8.0))
        .child(control.grow(1.0).min_w(0.0))
}

/// The look of a property value that opens a menu or toggles.
pub(super) fn value_button(content: El, key: &str, help: String, p: Palette) -> El {
    pressable(
        row()
            .min_h(28.0)
            .px(10.0)
            .py(4.0)
            .gap(6.0)
            .center()
            .radius(corner(8.0))
            .fill(p.card)
            .child(content.min_w(0.0).shrink()),
    )
    .key(key)
    .label(help)
    .self_start()
    .min_w(0.0)
    .border(1.0, p.button_border)
    .shadow(1.0, 0.0, p.shadow)
    .hover(p.button_hover)
    .press(p.button_pressed)
    .focus_ring(2.0, 2.0, p.accent)
}

fn caret(p: Palette) -> El {
    super::icons::draw(&super::icons::CHEVRON_DOWN, icons::ROW, p.faint)
}

fn due_control(s: &State, k: &Kit, task: Option<&TaskItem>, p: Palette) -> El {
    let t = &s.tasks;
    let today = t.today;
    let is_panel = task.is_some();
    let (pre, input_key) = if is_panel {
        ("pdue", "pdue")
    } else {
        ("add-due", "add-due")
    };
    let typed = core::parse_due(&t.inputs.due.text, today);
    let chip = |name: &str, key: &str, date: Option<NaiveDate>| {
        let on = match (&task, date) {
            (Some(x), Some(d)) => x.due_date == Some(d),
            (Some(x), None) => x.due.is_none(),
            (None, Some(d)) => typed == Some(d),
            (None, None) => t.inputs.due.text.trim().is_empty(),
        };
        pill(name, &format!("{pre}-{key}"), on, p).on_press(move |s: &mut State| {
            if is_panel {
                s.tasks.ui.due_error = None;
                let choice = date.map_or(DueChoice::Clear, DueChoice::Date);
                if s.set_panel_task_due(choice) && !s.tasks.edit_failed && !s.edit_busy {
                    s.tasks.inputs.due = TextEdit::default();
                }
            } else {
                s.tasks.ui.due_error = None;
                s.tasks.inputs.due =
                    date.map_or_else(TextEdit::default, |d| TextEdit::new(due_text(d)));
            }
        })
    };
    let mut c = col().w_full().gap(8.0).child(
        row()
            .flex_wrap()
            .gaps(6.0, 6.0)
            .child(chip("Today", "today", Some(today)))
            .child(chip("Tomorrow", "tomorrow", today.succ_opt()))
            .child(chip("Next week", "week", Some(core::next_week(today)))),
    );
    c = c.child(
        row()
            .w_full()
            .gap(6.0)
            .items_center()
            .child(
                input(
                    k,
                    &t.inputs.due,
                    input_key,
                    "Or type: friday, 12 Nov",
                    |i: TextInput| i.on_edit(|s: &mut State| &mut s.tasks.inputs.due),
                    p,
                )
                .grow(1.0),
            )
            .child(chip("No date", "none", None)),
    );
    if let Some(x) = task {
        let (id, index) = (x.meeting_id.clone(), x.index);
        if let Some((phrase, urgency)) = core::due_phrase(x, today) {
            let (ink, weight) = match urgency {
                Urgency::Late => (p.warn, 600.0),
                _ => (p.soft, 400.0),
            };
            let note = if x.due_default {
                format!(
                    "{} (guessed)",
                    x.due_date
                        .map(|date| date.format("%a %-d %b").to_string())
                        .unwrap_or(phrase)
                )
            } else {
                format!("{phrase}.")
            };
            c = c.child(
                roles::Role {
                    weight,
                    ..roles::META
                }
                .wrap(note, ink),
            );
        }
        if !x.manual
            && t.overrides
                .match_task(&id, &x.stable_id, &x.task, index)
                .is_some_and(|o| o.due.is_some())
        {
            c = c.child(
                super::widgets::quiet_button("Use the meeting's date", "pdue-reset", p)
                    .self_start()
                    .on_press(move |s: &mut State| {
                        s.set_panel_task_due(DueChoice::Reset);
                    }),
            );
        }
    }
    if let Some(msg) = &t.ui.due_error {
        c = c.child(roles::SMALL.medium().wrap(msg, p.warn).role("alert"));
    }
    if task.is_some_and(|x| x.due_default) {
        c = c
            .child(roles::META.wrap(
                "The meeting did not set a date. Sidenote guessed one.",
                p.soft,
            ))
            .child(
                button("Set a date", "task-guessed-date", false, p).on_press(|s: &mut State| {
                    s.tasks.inputs.due.focused = true;
                }),
            );
    }
    c
}

fn owner_control(
    s: &State,
    k: &Kit,
    task: Option<&TaskItem>,
    p: Palette,
    layer: &mut Vec<El>,
) -> El {
    let t = &s.tasks;
    let (pre, input_key) = if task.is_some() {
        ("powner", "powner-input")
    } else {
        ("add-owner", "add-owner")
    };
    if t.ui.owner_edit {
        return col()
            .w_full()
            .gap(4.0)
            .child(
                input(
                    k,
                    &t.inputs.owner,
                    input_key,
                    "Who owns this?",
                    |i: TextInput| i.on_line_edit(|s: &mut State| &mut s.tasks.inputs.owner),
                    p,
                )
                .w_full(),
            )
            .child(roles::META.wrap(
                if task.is_some() {
                    "Enter saves. Leave it empty to use the owner from the meeting."
                } else {
                    "Leave it empty to keep the task yours."
                },
                p.faint,
            ));
    }
    let (name, mine) = match task {
        Some(x) => owner_name(x).unwrap_or_else(|| ("No owner".to_string(), false)),
        None => ("Me".to_string(), true),
    };
    let has_owner = task.is_none_or(|x| owner_name(x).is_some());
    let face = if has_owner {
        avatar(&name, mine, 18.0, p)
    } else {
        col().size(18.0, 18.0).radius(9.0).border(1.3, p.faint)
    };
    let mut trigger_row = row().min_w(0.0).gap(8.0).items_center().child(face);
    if !mine {
        trigger_row =
            trigger_row.child(roles::CONTROL.line(&name, if has_owner { p.ink } else { p.soft }));
    }
    let trigger = value_button(
        trigger_row.child(caret(p)),
        pre,
        format!("Owner: {name}"),
        p,
    )
    .on_press(|s: &mut State| {
        s.tasks.ui.project_menu = false;
        s.tasks.ui.owner_menu = !s.tasks.ui.owner_menu;
    });
    let mut menu = Menu::new(format!("{pre}-menu"))
        .trigger(trigger)
        .open(t.ui.owner_menu)
        .placement(Placement::BottomStart)
        .min_width(210.0);
    if t.ui.owner_menu {
        menu = menu.on_close(|s: &mut State| s.tasks.ui.owner_menu = false);
        let is_panel = task.is_some();
        menu = menu.item(
            MenuItem::new("Me")
                .checked(task.is_none_or(|x| x.mine == Some(true)))
                .on_select(move |s: &mut State| {
                    s.tasks.ui.owner_menu = false;
                    let ok = !is_panel || s.set_panel_task_mine(true);
                    if ok && !s.tasks.edit_failed && !s.edit_busy {
                        s.tasks.ui.owner_edit = false;
                        s.tasks.inputs.owner = TextEdit::default();
                    }
                }),
        );
        if is_panel {
            menu = menu.item(
                MenuItem::new("Not me")
                    .checked(task.is_some_and(|x| x.mine == Some(false)))
                    .on_select(move |s: &mut State| {
                        s.tasks.ui.owner_menu = false;
                        s.set_panel_task_mine(false);
                    }),
            );
        }
        menu = menu
            .separator()
            .item(
                MenuItem::new("Someone else...").on_select(move |s: &mut State| {
                    s.tasks.ui.owner_menu = false;
                    s.tasks.ui.owner_edit = true;
                    s.tasks.inputs.owner = focused_input();
                }),
            );
    }
    menu.build(k, layer)
}

fn project_control(
    s: &State,
    k: &Kit,
    task: Option<&TaskItem>,
    p: Palette,
    layer: &mut Vec<El>,
) -> El {
    let t = &s.tasks;
    let (pre, input_key) = if task.is_some() {
        ("pproject", "pproject-input")
    } else {
        ("add-project", "add-project-new")
    };
    if t.ui.new_project {
        let typed = t.inputs.project.text.trim().to_string();
        let matches = t.projects.matches(&typed);
        let mut choices = col()
            .w_full()
            .gap(4.0)
            .child(roles::GROUP.wrap("Use an existing project", p.soft));
        for name in if matches.is_empty() {
            &t.names
        } else {
            &matches
        } {
            let is_panel = task.is_some();
            let name = name.clone();
            choices = choices.child(super::widgets::action(name.clone(), p).on_press(
                move |s: &mut State| {
                    let ok = if is_panel {
                        s.set_panel_task_project(&name)
                    } else {
                        s.tasks.add_project = Some(name.clone());
                        true
                    };
                    if ok && !s.tasks.edit_failed && !s.edit_busy {
                        s.tasks.ui.new_project = false;
                        s.tasks.inputs.project = TextEdit::default();
                    }
                },
            ));
        }
        if !typed.is_empty() && matches.is_empty() {
            let is_panel = task.is_some();
            choices = choices.child(
                super::widgets::button(
                    format!("Create {typed}"),
                    "task-project-create",
                    super::widgets::ButtonRole::Secondary,
                    p,
                )
                .on_press(move |s: &mut State| match s.create_project(&typed) {
                    Ok(resolved) => {
                        let ok = if is_panel {
                            s.save_panel_task_project(&resolved, true)
                        } else {
                            s.tasks.add_project = Some(resolved);
                            true
                        };
                        if ok && !s.tasks.edit_failed && !s.edit_busy {
                            s.tasks.ui.new_project = false;
                            s.tasks.inputs.project = TextEdit::default();
                        }
                    }
                    Err(e) => {
                        s.tasks.notice = Some(super::project::save_notice(
                            &e,
                            super::edit_worker::SaveError::from(&e).message(),
                        ))
                    }
                }),
            );
        }
        return col()
            .w_full()
            .gap(4.0)
            .child(
                input(
                    k,
                    &t.inputs.project,
                    input_key,
                    "New project name",
                    |i: TextInput| i.on_line_edit(|s: &mut State| &mut s.tasks.inputs.project),
                    p,
                )
                .w_full(),
            )
            .child(choices);
    }
    let current = match task {
        Some(x) => x.project.clone(),
        None => t
            .add_project
            .clone()
            .unwrap_or_else(|| UNSORTED.to_string()),
    };
    let current_label = task
        .and_then(|task| task.area_id.as_ref())
        .and_then(|id| s.areas.catalog.areas.get(id))
        .filter(|_| current == UNSORTED)
        .map(|area| area.name.clone())
        .unwrap_or_else(|| {
            s.areas
                .project_labels
                .get(&current)
                .cloned()
                .unwrap_or_else(|| current.clone())
        });
    let trigger = value_button(
        row()
            .min_w(0.0)
            .gap(8.0)
            .items_center()
            .child(project_dot(&current, p))
            .child(roles::CONTROL.line(&current_label, p.ink))
            .child(caret(p)),
        pre,
        format!("Project: {current}"),
        p,
    )
    .on_press(|s: &mut State| {
        s.tasks.ui.owner_menu = false;
        s.tasks.ui.project_menu = !s.tasks.ui.project_menu;
    });
    let mut menu = Menu::new(format!("{pre}-menu"))
        .trigger(trigger)
        .open(t.ui.project_menu)
        .placement(Placement::BottomStart)
        .min_width(250.0);
    if t.ui.project_menu {
        menu = menu.on_close(|s: &mut State| s.tasks.ui.project_menu = false);
        let is_panel = task.is_some();
        let pick = move |name: String| {
            move |s: &mut State| {
                s.tasks.ui.project_menu = false;
                if is_panel {
                    s.set_panel_task_project(&name);
                } else {
                    s.tasks.add_project = (name != UNSORTED).then(|| name.clone());
                }
            }
        };
        for name in t.names.iter().chain(std::iter::once(&UNSORTED.to_string())) {
            menu = menu.item(
                MenuItem::new(name.clone())
                    .checked(*name == current)
                    .on_select(pick(name.clone())),
            );
        }
        if task.is_some() {
            menu = menu.separator().group_label("Area-only work");
            for area in s.areas.catalog.areas.values() {
                let id = area.id.clone();
                menu = menu.item(MenuItem::new(&area.name).on_select(move |s: &mut State| {
                    s.tasks.ui.project_menu = false;
                    s.assign_panel_area(id.clone());
                }));
            }
        }
        menu = menu
            .separator()
            .item(MenuItem::new("New project...").on_select(|s: &mut State| {
                s.tasks.ui.project_menu = false;
                s.tasks.ui.new_project = true;
                s.tasks.inputs.project = focused_input();
            }));
    }
    menu.build(k, layer)
}

/// One `Label value` pair in the Advanced metadata row.
fn meta_fact(name: &str, value: El, p: Palette) -> El {
    row()
        .gap(4.0)
        .items_center()
        .min_w(0.0)
        .shrink()
        .child(roles::META.wrap(name, p.faint))
        .child(value.min_w(0.0).shrink())
}

/// The Advanced metadata row: one tidy row of label/value pairs.
fn advanced_meta(s: &State, t: &TaskItem, p: Palette) -> El {
    let mut facts = row()
        .key("task-advanced-meta")
        .w_full()
        .flex_wrap()
        .gaps(2.0, 16.0)
        .items_center();
    facts = facts.child(meta_fact("Team", roles::SMALL.wrap(&t.team, p.soft), p));
    if t.manual {
        facts = facts.child(meta_fact(
            "Source",
            roles::SMALL.wrap("Added by hand", p.soft),
            p,
        ));
    } else if let Some(m) = s.meetings.iter().find(|m| m.id == t.meeting_id) {
        let id = m.id.clone();
        let title = flat(&m.title);
        facts = facts.child(meta_fact(
            "Source",
            pressable(
                roles::SMALL
                    .wrap(title.as_str(), p.ink)
                    .grow(1.0)
                    .min_w(0.0)
                    .shrink(),
            )
            .grow(1.0)
            .min_w(0.0)
            .shrink()
            .key(format!("tsrc-meet-{}-{}", t.meeting_id, t.index))
            .label(format!("Open the meeting {title}"))
            .radius(corner(5.0))
            .hover(p.chip)
            .on_press(move |s: &mut State, tx: &mut rune::Tx| s.open_meeting(&id, tx)),
            p,
        ));
    } else {
        facts = facts.child(meta_fact(
            "Source",
            roles::SMALL
                .wrap(flat(&t.meeting_title), p.soft)
                .grow(1.0)
                .min_w(0.0)
                .shrink(),
            p,
        ));
    }
    if let Some(date) = t.meeting_date {
        facts = facts.child(meta_fact(
            "Added",
            roles::SMALL.wrap(date.format("%-d %b %Y").to_string(), p.soft),
            p,
        ));
    }
    if t.edited {
        facts = facts.child(meta_fact("Changes", roles::SMALL.wrap("Edited", p.soft), p));
    }
    facts
}

/// The transcript quote as one wrapping text, with any `[unclear]` marker dimmer.
fn quote_text(content: &str, base: rune::Color, p: Palette) -> El {
    let spans: Vec<_> = unclear_ranges(content)
        .map(|(a, b)| rune::Span::new(a, b).color(p.faint))
        .collect();
    roles::SMALL.wrap(content, base).spans(spans)
}

fn unclear_ranges(content: &str) -> impl Iterator<Item = (usize, usize)> + '_ {
    content
        .match_indices("[unclear]")
        .map(|(i, m)| (i, i + m.len()))
}

/// The speaker and timestamp above a transcript quote.
fn quote_head(who: &str, at: &str, p: Palette) -> El {
    row()
        .gap(8.0)
        .items_center()
        .child(
            text(who)
                .font(roles::CAPTION.style())
                .color(p.soft)
                .truncate()
                .min_w(0.0)
                .shrink(),
        )
        .child(
            text(core::short(at).to_string())
                .font(roles::TIME.style())
                .color(p.faint),
        )
}

/// The transcript line the task came from, as a soft-tinted quote card.
fn quote_card(who: &str, at: &str, content: &str, base: rune::Color, p: Palette) -> El {
    col()
        .key("task-quote")
        .w_full()
        .gap(4.0)
        .px(10.0)
        .py(8.0)
        .radius(corner(8.0))
        .fill(p.chip)
        .child(quote_head(who, at, p))
        .child(quote_text(content, base, p))
}

/// Where the task came from: a metadata row, the transcript lines at its timestamp and the
/// decision behind it. A task added by hand says so in the metadata row.
fn source_section(s: &State, t: &TaskItem, p: Palette) -> El {
    let mut panel = col().w_full().gap(8.0);
    panel = panel.child(advanced_meta(s, t, p));
    if t.manual {
        return panel;
    }
    let Some(m) = s.meetings.iter().find(|m| m.id == t.meeting_id) else {
        return panel
            .child(roles::META.wrap("The meeting is no longer on this computer.", p.faint));
    };
    let source = core::task_source(m, t.index);
    for &i in &source.lines {
        let Some(l) = m.lines.get(i) else { continue };
        if source.at == Some(i) {
            panel = panel.child(quote_card(&l.who, &l.at, &l.text, p.ink, p));
            continue;
        }
        panel = panel.child(
            col()
                .w_full()
                .gap(0.0)
                .px(8.0)
                .py(4.0)
                .radius(corner(6.0))
                .child(quote_head(&l.who, &l.at, p))
                .child(quote_text(&l.text, p.soft, p)),
        );
    }
    if let (Some(_), false) = (t.stamp.as_ref(), source.lines.is_empty()) {
        panel = panel.child(
            pressable(roles::CONTROL.wrap("Read on in the transcript", p.ink))
                .key(format!("tsrc-jump-{}-{}", t.meeting_id, t.index))
                .self_start()
                .px(4.0)
                .ml(-4.0)
                .radius(corner(5.0))
                .hover(p.chip)
                .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                    if let Some(live) = s.panel_action_task()
                        && let Some(stamp) = live.stamp.clone()
                    {
                        s.open_meeting_at(&live.meeting_id, live.index, &stamp, tx);
                    }
                }),
        );
    }
    if let Some(d) = &source.decision {
        let mut said = d.text.clone();
        if let Some(who) = &d.who {
            said.push_str(&format!("  \u{b7}  {who}"));
        }
        panel = panel
            .child(spaced_caps("The decision behind it", p).mt(8.0))
            .child(
                row()
                    .gap(8.0)
                    .child(super::icons::draw(&super::icons::FLAG, icons::ROW, p.ok))
                    .child(roles::SMALL.wrap(said, p.ink).grow(1.0).min_w(0.0)),
            );
    }
    panel
}

fn task_panel(s: &State, k: &Kit, t: &TaskItem, p: Palette, layer: &mut Vec<El>) -> (El, El) {
    let tasks = &s.tasks;
    let title_shown = flat(&tasks.inputs.title.text);
    let title = if tasks.ui.title_edit {
        let field = rune::text_input(&tasks.inputs.title, roles::SECTION.style())
            .key("ptitle")
            .label("Task title")
            .on_input_key(panel_key)
            .placeholder("At most 6 words. Start with what to do.", p.faint)
            .on_line_edit(|s: &mut State| &mut s.tasks.inputs.title)
            .read_only(s.updates.applying)
            .on_submit(|s: &mut State, _| {
                s.commit_title();
            })
            .color(p.ink)
            .caret(p.ink, p.hit)
            .wrap_anywhere()
            .w_full();
        rune::auto_grow(field, 2, 2).key("task-title-editor")
    } else {
        pressable(
            roles::SECTION
                .wrap(title_shown.as_str(), p.ink)
                .max_lines(2)
                .w_full()
                .min_h(28.0),
        )
        .key("ptitle")
        .label("Edit task title")
        .on_press(|s: &mut State| {
            s.tasks.ui.title_edit = true;
            s.tasks.inputs.title.focused = true;
        })
    };
    let description = if tasks.ui.description_edit {
        rune::auto_grow(
            rune::text_input(&tasks.inputs.description, roles::SMALL.style())
                .on_edit(|s: &mut State| &mut s.tasks.inputs.description)
                .read_only(s.updates.applying)
                .on_input_key(panel_key)
                .placeholder("No description. Add one.", p.faint)
                .color(p.ink)
                .caret(p.ink, p.hit)
                .on_submit(|s: &mut State, _| s.tasks.inputs.description.insert("\n"))
                .wrap_anywhere()
                .key("pdescription")
                .label("Task description")
                .w_full(),
            3,
            8,
        )
    } else {
        pressable(
            roles::SMALL
                .wrap(
                    if tasks.inputs.description.text.is_empty() {
                        "No description. Add one."
                    } else {
                        &tasks.inputs.description.text
                    },
                    p.soft,
                )
                .w_full(),
        )
        .key("pdescription")
        .label("Edit task description")
        .on_press(|s: &mut State| {
            s.tasks.ui.description_edit = true;
            s.tasks.inputs.description.focused = true;
        })
    };
    let dirty = tasks.inputs.title.text != tasks.edit_title
        || tasks.inputs.description.text != tasks.edit_description;
    let mut body = col()
        .w_full()
        .gap(10.0)
        .px(20.0)
        .pt(4.0)
        .pb(20.0)
        .child(title.help(title_shown))
        .child(description)
        .children(dirty.then(|| {
            row()
                .gap(8.0)
                .child(
                    button("Save", "task-text-save", true, p).on_press(|s: &mut State| {
                        s.commit_title();
                    }),
                )
                .child(
                    button("Cancel", "task-text-cancel", false, p).on_press(|s: &mut State| {
                        s.cancel_pending_task_open();
                        s.tasks.inputs.title = TextEdit::new(&s.tasks.edit_title);
                        s.tasks.inputs.description = TextEdit::new(&s.tasks.edit_description);
                        s.tasks.ui.title_edit = false;
                        s.tasks.ui.description_edit = false;
                    }),
                )
        }));
    let live = s.live_panel_task().is_some();
    if live {
        body = body.child(detail_property(
            "Status",
            &super::icons::CIRCLE,
            task_status_control(s, k, t, p, layer),
            p,
        ));
    }
    if let Some(msg) = &tasks.ui.error {
        body = body.child(roles::SMALL.medium().wrap(msg, p.warn).role("alert"));
    }
    if s.has_task_draft() {
        body = body.child(
            button("Discard my changes", "task-discard", false, p).on_press(|s: &mut State| {
                s.discard_task();
            }),
        );
    }
    if !live {
        return (body, el());
    }
    let due = if tasks.ui.due_open {
        col()
            .w_full()
            .gap(6.0)
            .child(due_control(s, k, Some(t), p))
            .child(
                button("Close date editor", "pdue-close", false, p)
                    .on_press(|s: &mut State| s.tasks.ui.due_open = false),
            )
    } else {
        value_button(
            panel_due_chip(t, tasks.today, p).unwrap_or_else(|| {
                roles::CONTROL
                    .wrap("No date. Set a date.", p.soft)
                    .min_w(0.0)
            }),
            "pdue-open",
            "Edit due date".into(),
            p,
        )
        .on_press(|s: &mut State| s.tasks.ui.due_open = true)
    };
    body = body
        .children(super::relay::task_chooser(s, t, p))
        .child(detail_property(
            "Owner",
            &super::icons::USER,
            owner_control(s, k, Some(t), p, layer),
            p,
        ))
        .child(detail_property("Due", &super::icons::DIARY, due, p))
        .children(t.due_default.then(|| {
            roles::META.wrap(
                "The meeting did not set a date. Sidenote guessed one.",
                p.soft,
            )
        }))
        .children(s.config.features.projects.then(|| {
            detail_property(
                "Project",
                &super::icons::FOLDER,
                project_control(s, k, Some(t), p, layer),
                p,
            )
        }))
        .child(v2_controls(s, k, t, p, layer))
        .child(
            cards::fold_control("Advanced", "task-advanced", tasks.ui.advanced, p)
                .on_press(|s: &mut State| s.tasks.ui.advanced = !s.tasks.ui.advanced),
        )
        .children(tasks.ui.advanced.then(|| advanced_section(s, t, p)));
    let actions = row().w_full().gap(8.0).items_center().child(
        button(
            if t.done { "Mark not done" } else { "Mark done" },
            "pdone",
            !t.done,
            p,
        )
        .on_press(move |s: &mut State| s.toggle_panel_task()),
    );
    let foot = col()
        .w_full()
        .px(20.0)
        .py(12.0)
        .gap(10.0)
        .child(source_link(s, t, p))
        .child(actions)
        .children(task_tick_feedback(s, t, "panel-tick", p));
    (body, foot)
}

/// Advanced, open: the metadata row, the transcript quote, and the undo/delete action.
fn advanced_section(s: &State, t: &TaskItem, p: Palette) -> El {
    let mut section = col().key("task-advanced-actions").w_full().gap(8.0);
    section = section.child(source_section(s, t, p));
    if t.manual {
        section = section.child(
            pressable(roles::SMALL.medium().wrap("Delete task", p.warn))
                .key("pdelete")
                .px(10.0)
                .py(6.0)
                .radius(corner(8.0))
                .hover(p.warnbg)
                .on_press(move |s: &mut State| s.delete_panel_manual()),
        );
    } else if t.edited {
        section = section.child(
            super::widgets::button(
                "Undo my changes",
                "preset",
                super::widgets::ButtonRole::Secondary,
                p,
            )
            .self_start()
            .on_press(move |s: &mut State| s.reset_panel_task()),
        );
    }
    section
}

fn detail_property(name: &str, icon: &'static rune::Icon, control: El, p: Palette) -> El {
    let label_col = row()
        .key(format!("task-prop-label-{name}"))
        .w(92.0)
        .h(28.0)
        .gap(8.0)
        .items_center()
        .child(super::icons::draw(icon, icons::ROW, p.faint).key(format!("task-prop-icon-{name}")))
        .child(roles::META.medium().line(name, p.soft).shrink());
    let value_col = col()
        .key(format!("task-prop-value-{name}"))
        .grow(1.0)
        .min_w(0.0)
        .items_start()
        .child(control.min_w(0.0));
    row()
        .key(format!("task-prop-{name}"))
        .w_full()
        .min_h(36.0)
        .py(4.0)
        .gap(12.0)
        .items_start()
        .child(label_col)
        .child(value_col)
}

fn source_link(s: &State, t: &TaskItem, p: Palette) -> El {
    if t.manual {
        let Some(reference) = s.task_picture_ref(t) else {
            return roles::META.wrap("Added by you", p.soft);
        };
        let title = match s.picture_link_state(&reference) {
            super::annotations::PictureLinkState::Present { title, .. } => title.to_owned(),
            super::annotations::PictureLinkState::Unknown => "Annotation note".to_owned(),
            super::annotations::PictureLinkState::Missing => {
                return roles::META
                    .wrap(super::annotations::PICTURE_MISSING_TEXT, p.soft)
                    .key("task-source-missing");
            }
        };
        return cards::panel(p).child(
            pressable(
                cards::row_shell()
                    .padding(super::kit::tokens::Space::X8)
                    .child(cards::icon_tile(&super::icons::ANNOTATIONS, p))
                    .child(
                        col()
                            .min_w(super::kit::tokens::Space::X0)
                            .grow(1.0)
                            .gap(super::kit::tokens::Space::X2)
                            .child(roles::NAME.line(&title, p.ink))
                            .child(roles::META.wrap("Open note at this step", p.soft)),
                    ),
            )
            .key("task-source-link")
            .label(format!("Open the annotation note: {title}"))
            .on_press(move |s: &mut State, _tx: &mut rune::Tx| {
                s.open_annotation_step(reference.clone())
            }),
        );
    }
    let Some(m) = s.meetings.iter().find(|m| m.id == t.meeting_id) else {
        return roles::META.wrap("The meeting is no longer on this computer.", p.soft);
    };
    let id = m.id.clone();
    let title = flat(&m.title);
    // The shared panel supplies the card-coloured footer and its outline.
    cards::panel(p).child(
        pressable(
            cards::row_shell()
                .padding(8.0)
                .child(cards::icon_tile(&super::icons::MEETINGS, p))
                .child(
                    col()
                        .min_w(0.0)
                        .grow(1.0)
                        .gap(2.0)
                        .child(roles::NAME.line(title.as_str(), p.ink))
                        .child(roles::META.wrap("Open meeting", p.soft)),
                ),
        )
        .key("task-source-link")
        .label(format!("Open source meeting: {title}"))
        .on_press(move |s: &mut State, tx: &mut rune::Tx| s.open_meeting(&id, tx)),
    )
}

fn task_status_control(s: &State, k: &Kit, t: &TaskItem, p: Palette, layer: &mut Vec<El>) -> El {
    let (mark, ink, status) = status_style(t.done, t.status, p);
    let mut menu = Menu::new("task-status-menu")
        .trigger(
            value_button(
                row()
                    .gap(6.0)
                    .items_center()
                    .child(super::icons::draw(mark, super::icons::INLINE, ink))
                    .child(roles::CONTROL.wrap(status, ink))
                    .child(caret(p)),
                "task-status",
                status.into(),
                p,
            )
            .on_press(|s: &mut State| s.tasks.ui.status_menu = !s.tasks.ui.status_menu),
        )
        .open(s.tasks.ui.status_menu)
        .placement(Placement::BottomEnd)
        .min_width(180.0);
    if s.tasks.ui.status_menu {
        menu = menu.on_close(|s: &mut State| s.tasks.ui.status_menu = false);
        for status in [
            core::TaskStatus::Todo,
            core::TaskStatus::Waiting,
            core::TaskStatus::Review,
        ] {
            menu = menu.item(
                MenuItem::new(status.label())
                    .checked(!t.done && t.status == status)
                    .on_select(move |s: &mut State| {
                        s.tasks.ui.status_menu = false;
                        if let Some(live) = s.panel_action_task() {
                            let waiting =
                                if status == core::TaskStatus::Waiting && live.status != status {
                                    None
                                } else {
                                    live.waiting_on.clone()
                                };
                            s.edit_task_v2(
                                &live.meeting_id,
                                live.index,
                                core::TaskV2Edit::Status(status, waiting),
                            );
                        }
                    }),
            );
        }
        menu = menu.separator().item(
            MenuItem::new(if t.done { "Mark not done" } else { "Mark done" }).on_select(
                move |s: &mut State| {
                    s.tasks.ui.status_menu = false;
                    s.toggle_panel_task();
                },
            ),
        );
    }
    menu.build(k, layer)
}

fn add_panel(s: &State, k: &Kit, p: Palette, layer: &mut Vec<El>) -> (El, El) {
    let t = &s.tasks;
    let title = input_h(
        k,
        &t.inputs.title,
        "add-title",
        "What needs doing?",
        |i: TextInput| i.on_line_edit(|s: &mut State| &mut s.tasks.inputs.title),
        40.0,
        p,
    )
    .w_full();
    let mut body = col()
        .w_full()
        .gap(18.0)
        .px(20.0)
        .pt(4.0)
        .pb(28.0)
        .read_only(s.updates.applying)
        .child(title);
    if let Some(msg) = &t.ui.error {
        body = body.child(roles::SMALL.medium().wrap(msg, p.warn).role("alert"));
    }
    body = body
        .child(
            col()
                .w_full()
                .gap(6.0)
                .child(prop_row("Due", due_control(s, k, None, p), p))
                .children(
                    s.config
                        .features
                        .projects
                        .then(|| prop_row("Project", project_control(s, k, None, p, layer), p)),
                )
                .child(prop_row("Owner", owner_control(s, k, None, p, layer), p)),
        )
        .child(roles::META.wrap("Added by hand, kept on this computer.", p.faint));
    let foot = row()
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(8.0)
        .items_center()
        .child(button("Add task", "add-save", true, p).on_press(|s: &mut State| s.commit_add()))
        .child(button("Cancel", "add-cancel", false, p).on_press(
            |s: &mut State, tx: &mut rune::Tx| {
                s.close_panel();
                tx.blur();
            },
        ))
        .child(
            roles::META
                .wrap("Enter adds, Escape cancels", p.faint)
                .grow(1.0)
                .min_w(0.0),
        );
    (body, foot)
}

/// Asks about a half-typed new task before the app closes, installs an update or opens
/// another task.
pub(super) fn new_task_prompt(s: &State, p: Palette, layer: &mut Vec<El>) {
    if s.tasks.add_asking && s.new_task_typed() {
        discard_prompt(
            ("add-close", "add-title"),
            State::discard_new_task,
            p,
            layer,
        );
    }
}

/// The question over a form whose text would be lost. Its keys start with `key`, and closing
/// it gives focus back to `trigger`.
pub(super) fn discard_prompt(
    (key, trigger): (&str, &str),
    discard: fn(&mut State, &mut Tx),
    p: Palette,
    layer: &mut Vec<El>,
) {
    use super::kit::{
        button::{ButtonVariant, button},
        dialog::dialog,
        tokens::Space,
    };
    let question = "Discard unsaved changes?";
    dialog(
        (&format!("{key}-dialog"), question, trigger),
        [
            roles::READ.wrap(question, p.ink),
            row()
                .gap(Space::X8)
                .child(
                    button("Keep editing", ButtonVariant::Ghost, p)
                        .key(format!("{key}-keep"))
                        .on_press(State::keep_editing),
                )
                .child(
                    button("Discard", ButtonVariant::Primary, p)
                        .key(format!("{key}-discard"))
                        .on_press(discard),
                ),
        ],
        State::keep_editing,
        p,
        layer,
    );
}

/// The right-hand panel for the task or the add form that is open. None when it has nothing
/// to show.
fn panel(s: &State, k: &Kit, p: Palette, overlay: bool, layer: &mut Vec<El>) -> Option<El> {
    let (title, (body, foot)) = match &s.tasks.panel {
        Some(Panel::Add) => ("New task", add_panel(s, k, p, layer)),
        Some(Panel::Task(_)) => {
            let t = s.shown_card(s.panel_task()?);
            ("Task", task_panel(s, k, &t, p, layer))
        }
        None => return None,
    };
    Some(
        panel_frame(
            "tasks-panel",
            panel_top(
                title,
                "Tasks",
                overlay,
                |s| {
                    s.close_panel();
                },
                p,
            ),
            super::widgets::scroll(body, "tasks-panel-scroll"),
            foot,
            p,
        )
        .focus_return(s.tasks.panel_return_key()),
    )
}

// ---- the page ------------------------------------------------------------------------------

pub fn pane(s: &State, k: &Kit, p: Palette, narrow: bool, layer: &mut Vec<El>) -> El {
    let t = &s.tasks;
    let width = (s.app_w.get() - super::nav::width(s)).max(0.0);
    let layout = pane_layout(width, s.app_h.get(), narrow, pane_open(s));
    // Keep the board behind the detail when its four columns cannot fit beside it.
    let split = layout
        .list
        .zip(layout.detail)
        .filter(|(list, _)| t.layout != core::TasksLayout::Board || list.width >= board::WIDE_MIN);
    let mut pane = col()
        .key("tasks-pane")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .fill(p.bg);
    pane = pane.children(page_notices(t.notice.as_ref().map(|note| {
        row()
            .px(24.0)
            .py(8.0)
            .gap(12.0)
            .items_center()
            .fill(p.warnbg)
            .child(roles::SMALL.medium().wrap(note, p.warn).grow(1.0))
            .child(
                button("Dismiss", "tasks-notice-dismiss", false, p)
                    .on_press(|s: &mut State| s.tasks.notice = None),
            )
    })));
    pane = pane.child(super::diary::return_link(s, p));
    let (detail, list_w, covering) = match (panel(s, k, p, split.is_none(), layer), split) {
        (Some(panel), None) => {
            // Stop above Ask while keeping detail at the same path as the split pane.
            let height =
                rune::memo::layout_with("tasks-content", |rect| rect[3]).unwrap_or_default();
            (
                Some(panel.w_full().h(height).absolute(0.0, 0.0)),
                width,
                true,
            )
        }
        (Some(panel), Some((list, detail))) => (
            Some(pane_edge(panel, p, "tasks-top").w(detail.width)),
            list.width,
            false,
        ),
        (None, _) => (None, width, false),
    };
    let mut hidden_menus = Vec::new();
    let list_layer = if covering {
        &mut hidden_menus
    } else {
        &mut *layer
    };
    let list = list_column(
        s,
        k,
        p,
        narrow,
        list_w,
        detail.is_some() && !covering,
        list_layer,
    );
    let list = if covering {
        // Keep the scroll viewport's path and dimensions while detail takes input.
        list.opacity(0.0).inert().a11y_hidden()
    } else {
        list
    };
    let primary = col()
        .key("tasks-primary")
        .grow(1.0)
        .min_h(0.0)
        .min_w(0.0)
        .child(list.key("tasks-content"))
        .child(super::ask::overlay(s, k, p, layer));
    let body = row()
        .key("tasks-body")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .min_w(0.0);
    pane.child(if covering {
        body.children(detail).child(primary)
    } else {
        body.child(primary).children(detail)
    })
}

fn list_column(
    s: &State,
    k: &Kit,
    p: Palette,
    narrow: bool,
    list_w: f32,
    split: bool,
    layer: &mut Vec<El>,
) -> El {
    let t = &s.tasks;
    // Under 860px the owner, project and due columns would squeeze the title, so the
    // row puts owner and due under it instead; wider rows keep one dense line.
    let compact = narrow || list_w < 860.0;
    let several_projects = t
        .items
        .first()
        .is_some_and(|first| t.items.iter().any(|item| item.project != first.project));
    let project_w = if !s.config.features.projects
        || !several_projects
        || t.grouping == TaskGrouping::Project
        || compact
    {
        0.0
    } else if t.grouping == TaskGrouping::Status {
        14.0
    } else {
        140.0
    };
    let board_mode = t.layout == core::TasksLayout::Board;
    let wide_board = board_mode && list_w >= board::WIDE_MIN;
    t.board_single.set(board_mode && !wide_board);
    let v = if board_mode {
        TaskView::default()
    } else {
        t.arranged()
    };
    let duplicates = duplicate_title_details(s, &v);
    let lay = RowLayout {
        project_w,
        compact,
        selected: if board_mode {
            None
        } else {
            s.live_panel_task()
        },
        duplicates: &duplicates,
    };
    let mut doc = col()
        .key("tasks-top")
        .w_full()
        .pt(if narrow { 8.0 } else { 30.0 })
        .children(if let super::nav::Filter::Project(name) = &s.filter {
            Some(
                super::widgets::breadcrumb("Tasks", name, "tasks-project-breadcrumb", p, |s| {
                    s.filter = super::nav::Filter::All;
                    s.rebuild_tasks();
                })
                .mb(12.0),
            )
        } else {
            None
        })
        .child(tasks_header(s, k, p, layer))
        .child(toolbar(s, k, p, layer))
        .children(
            (!t.items.is_empty())
                .then(|| redo_older_control(s, k, p, layer))
                .flatten(),
        )
        .children(if board_mode {
            board::live_line(s, p)
        } else {
            None
        });
    if let Some(name) = &t.diary_label {
        doc = doc.child(
            row()
                .w_full()
                .gap(8.0)
                .items_center()
                .child(roles::GROUP.wrap(name, p.ink))
                .child(
                    button("Clear", "diary-task-filter-clear", false, p).on_press(
                        |s: &mut State| {
                            s.tasks.diary_filter = None;
                            s.tasks.diary_label = None;
                        },
                    ),
                ),
        );
    }
    let board_gutter = if split { 24.0 } else { 30.0 };
    let board_width = (list_w - 2.0 * board_gutter).max(board::CONTENT_MIN);
    let board = if board_mode {
        let width = wide_board.then_some(board_width);
        board::board(s, k, p, width, layer)
    } else {
        None
    };
    let loading = s.areas.refresh_pending
        && !s.areas.has_snapshot
        && s.areas.error.is_none()
        && t.items.is_empty();
    let all_hidden =
        t.items.is_empty() && !t.all.is_empty() && t.cutoff.is_some() && !t.show_cleared;
    if board.is_none() && v.groups.is_empty() {
        doc = doc.child(if loading {
            super::widgets::state::loading_state("Loading tasks...", s, p).role("status")
        } else if all_hidden {
            cleared_line(s, k, p, layer)
        } else {
            empty_tasks_state(s, p)
        });
    }
    for (n, g) in v.groups.iter().enumerate() {
        doc = doc.child(group_card(s, k, g, n, lay, p));
    }
    let wide = wide_board && board.is_some();
    doc = doc.children(board).pb(super::ask::FADE_CLEAR);
    if !loading && !all_hidden && (!t.items.is_empty() || t.cutoff.is_some()) {
        doc = doc.child(cleared_line(s, k, p, layer));
    }
    if !narrow && !split {
        doc = doc.child(key_hints(board_mode, p));
    }
    let content = if wide {
        doc.w(board_width + 2.0 * board_gutter).px(board_gutter)
    } else if board_mode {
        page_shell(doc, None, p)
    } else {
        col()
            .w_full()
            .items_center()
            .px(SIDE_GUTTER)
            .child(doc.max_w(900.0).w_full())
    };
    let viewport = super::widgets::scroll(content, "tasks-scroll");
    let viewport = if wide { viewport.scroll_xy() } else { viewport };
    col().grow(1.0).min_w(0.0).min_h(0.0).child(viewport)
}

fn v2_controls(s: &State, k: &Kit, t: &TaskItem, p: Palette, layer: &mut Vec<El>) -> El {
    let mut out = col().w_full().gap(8.0);
    if t.status == core::TaskStatus::Waiting && s.tasks.ui.advanced {
        if s.tasks.ui.waiting_text {
            out = out.child(
                row()
                    .w_full()
                    .gap(6.0)
                    .items_center()
                    .child(
                        TextInput::new(&s.tasks.waiting_input)
                            .placeholder("Person or event")
                            .on_line_edit(|s: &mut State| &mut s.tasks.waiting_input)
                            .on_key(panel_key)
                            .on_submit(move |s: &mut State, _| s.save_waiting())
                            .height(34.0)
                            .build(k)
                            .key("waiting-text")
                            .grow(1.0)
                            .min_w(0.0),
                    )
                    .child(
                        button("Save", "waiting-save", true, p)
                            .on_press(move |s: &mut State| s.save_waiting()),
                    )
                    .child(
                        button("Back", "waiting-back", false, p).on_press(|s: &mut State| {
                            s.tasks.ui.waiting_text = false;
                            s.tasks.waiting_input = TextEdit::default();
                        }),
                    ),
            );
        } else {
            let mut menu = Menu::new("waiting-tasks")
                .trigger(
                    super::area::button(
                        format!(
                            "Waiting on: {}",
                            t.waiting_label
                                .as_deref()
                                .unwrap_or("choose a person, event or task")
                        ),
                        "waiting-choose",
                        p,
                    )
                    .label("Waiting on: choose a person, event or task")
                    .on_press(|s: &mut State| s.tasks.ui.waiting_menu = !s.tasks.ui.waiting_menu),
                )
                .open(s.tasks.ui.waiting_menu)
                .placement(Placement::BottomStart)
                .min_width(240.0);
            if s.tasks.ui.waiting_menu {
                menu = menu
                    .on_close(|s: &mut State| s.tasks.ui.waiting_menu = false)
                    .item(
                        MenuItem::new("Person or event...").on_select(|s: &mut State| {
                            s.tasks.ui.waiting_menu = false;
                            s.tasks.ui.waiting_text = true;
                        }),
                    );
                for linked in s.tasks.all.iter().filter(|l| {
                    l.meeting_id == t.meeting_id && !l.stable_id.is_empty() && l.index != t.index
                }) {
                    let target = linked.stable_id.clone();
                    menu = menu.item(
                        MenuItem::new(&linked.title)
                            .checked(
                                t.waiting_on.as_ref().and_then(|w| w.task_id.as_ref())
                                    == Some(&target),
                            )
                            .on_select(move |s: &mut State| {
                                s.tasks.ui.waiting_menu = false;
                                s.edit_panel_task_v2(core::TaskV2Edit::Status(
                                    core::TaskStatus::Waiting,
                                    Some(core::WaitingOn {
                                        task_id: Some(target.clone()),
                                        text: None,
                                    }),
                                ));
                            }),
                    );
                }
            }
            out = out.child(menu.build(k, layer));
        }
    }

    out = out.child(
        roles::GROUP
            .wrap(
                if t.subtasks.is_empty() {
                    "Subtasks".into()
                } else {
                    format!("Subtasks {}", t.progress())
                },
                p.ink,
            )
            .mt(16.0),
    );
    let mut list = col().key("panel-subtasks").w_full().gap(2.0);
    for sub in &t.subtasks {
        let (sub_id, done) = (sub.id.clone(), sub.done);
        let title = flat(&sub.title);
        list = list.child(
            pressable(
                row()
                    .w_full()
                    .gap(8.0)
                    .items_center()
                    .child(status_dot(done, 18.0, p))
                    .child(
                        roles::SMALL
                            .wrap(title.as_str(), if done { p.faint } else { p.soft })
                            .max_lines(2)
                            .grow(1.0)
                            .min_w(0.0),
                    ),
            )
            .key(format!("panel-sub-{}", sub.id))
            .label(format!("Subtask: {title}"))
            .role("checkbox")
            .checked(done)
            .w_full()
            .py(5.0)
            .radius(corner(5.0))
            .hover(p.chip)
            .on_press(move |s: &mut State| {
                if let Some(task) = s.panel_action_task() {
                    let key = core::subtask_tick_key(&task.stable_id, &sub_id);
                    s.edit_task_v2(
                        &task.meeting_id,
                        task.index,
                        core::TaskV2Edit::SubtaskTick { key, done: !done },
                    );
                }
            }),
        );
    }
    list = list.child(
        pressable(
            row()
                .w_full()
                .gap(8.0)
                .items_center()
                .child(super::icons::draw(&super::icons::PLUS, 18.0, p.soft))
                .child(
                    roles::SMALL
                        .wrap("Add subtask", p.soft)
                        .grow(1.0)
                        .min_w(0.0),
                ),
        )
        .key("subtask-add-open")
        .label("Add subtask")
        .focus_ring(2.0, 2.0, p.accent)
        .expanded(s.tasks.ui.subtask_add)
        .w_full()
        .py(5.0)
        .radius(corner(5.0))
        .hover(p.chip)
        .on_press(|s: &mut State| s.tasks.ui.subtask_add = !s.tasks.ui.subtask_add),
    );
    out = out.child(list);
    if s.tasks.ui.subtask_add {
        out = out.child(
            row()
                .w_full()
                .gap(6.0)
                .items_center()
                .child(
                    TextInput::new(&s.tasks.subtask_input)
                        .placeholder("Add a subtask")
                        .on_line_edit(|s: &mut State| &mut s.tasks.subtask_input)
                        .on_key(panel_key)
                        .on_submit(move |s: &mut State, _| s.add_panel_subtask())
                        .height(34.0)
                        .build(k)
                        .key("subtask-title")
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(
                    button("Add", "subtask-add", true, p)
                        .on_press(move |s: &mut State| s.add_panel_subtask()),
                ),
        );
    }
    out
}

fn redo_older_menu(s: &State, k: &Kit, p: Palette, layer: &mut Vec<El>) -> El {
    let older: Vec<_> = s
        .meetings
        .iter()
        .filter(|m| core::needs_task_redo(m))
        .collect();
    let mut menu = Menu::new("redo-older-tasks")
        .trigger(
            value_button(
                super::icons::draw(&super::icons::MORE, icons::ROW, p.soft),
                "redo-meeting-open",
                "Task list options".into(),
                p,
            )
            .on_press(|s: &mut State| s.tasks.redo_menu = !s.tasks.redo_menu),
        )
        .open(s.tasks.redo_menu)
        .placement(Placement::BottomEnd)
        .min_width(280.0);
    if s.tasks.redo_menu {
        menu = menu
            .on_close(|s: &mut State| s.tasks.redo_menu = false)
            .item(
                MenuItem::new("Full titles")
                    .checked(s.tasks.show_full_titles)
                    .on_select(|s: &mut State| {
                        s.tasks.redo_menu = false;
                        s.toggle_full_titles();
                    }),
            )
            .item(
                MenuItem::new("Hide older tasks...")
                    .on_select(|s: &mut State| s.open_hidden_task_filters()),
            )
            .separator()
            .group_label("Rebuild tasks from old summaries");
        for m in older {
            let id = m.id.clone();
            let date = m
                .started
                .map(|d| d.format("%-d %b %Y").to_string())
                .unwrap_or_default();
            menu = menu.item(
                MenuItem::new(format!("{} ({date})", flat(&m.title))).on_select(
                    move |s: &mut State| {
                        s.tasks.redo_menu = false;
                        s.tasks.redo_confirm = Some(id.clone());
                        s.tasks.redo_problem = None;
                    },
                ),
            );
        }
    }
    menu.build(k, layer)
}

fn redo_older_control(s: &State, _k: &Kit, p: Palette, _layer: &mut Vec<El>) -> Option<El> {
    if s.tasks.redo_problem.is_none() && s.tasks.redo_confirm.is_none() {
        return None;
    }
    let mut out = col().w_full().gap(10.0);

    if let Some(problem) = &s.tasks.redo_problem {
        out = out.child(
            super::widgets::banner(
                "Tasks were not rebuilt",
                problem,
                super::widgets::BannerKind::Problem,
                p,
            )
            .child(
                super::area::button("Open Meeting summary settings", "redo-open-settings", p)
                    .on_press(|s: &mut State| s.open_ai_notes()),
            )
            .child(
                button("Dismiss", "redo-problem-dismiss", false, p)
                    .on_press(|s: &mut State| s.tasks.redo_problem = None),
            ),
        );
    }
    if let Some(id) = &s.tasks.redo_confirm {
        let title = s
            .meetings
            .iter()
            .find(|m| m.id == *id)
            .map_or_else(|| "this meeting".into(), |m| flat(&m.title));
        let id = id.clone();
        out = out.child(super::widgets::banner("Rebuild tasks?", format!("Rebuild tasks for {title}? The transcript, summary and your typed notes go to your agent again. Your changes are kept only when tasks can be matched."), super::widgets::BannerKind::Info, p)
            .child(row().flex_wrap().gaps(8.0, 8.0)
                .child(button("Keep tasks", "redo-cancel", true, p).on_press(|s: &mut State| s.tasks.redo_confirm = None))
                .child(button("Rebuild tasks", "redo-confirm", false, p).on_press(move |s: &mut State| {
                    s.tasks.redo_confirm = None;
                    if let Some(problem) = s.notes_request_problem() {
                        s.tasks.redo_problem = Some(problem);
                        return;
                    }
                    s.publish_edit(super::edit_worker::Job::Redo { id: id.clone() });
                    s.tasks.notice = Some("Tasks queued. Edits are kept where tasks can be matched.".into());
                }))));
    }
    Some(out)
}

impl State {
    fn add_panel_subtask(&mut self) {
        let title = self.tasks.subtask_input.text.trim().to_string();
        if !title.is_empty() {
            self.edit_panel_task_v2(core::TaskV2Edit::AddSubtask(title));
        }
    }
    fn save_waiting(&mut self) {
        let text = self.tasks.waiting_input.text.trim().to_string();
        if !text.is_empty() {
            let Some(task) = self.panel_action_task() else {
                return;
            };
            self.tasks.ui.waiting_text = false;
            self.edit_task_v2(
                &task.meeting_id,
                task.index,
                core::TaskV2Edit::Status(
                    core::TaskStatus::Waiting,
                    Some(core::WaitingOn {
                        task_id: None,
                        text: Some(text),
                    }),
                ),
            );
        }
    }
}

pub(super) fn shown_title<'a>(s: &'a State, t: &'a TaskItem) -> &'a str {
    let authored = t.manual
        || s.tasks
            .overrides
            .match_task(&t.meeting_id, &t.stable_id, &t.task, t.index)
            .is_some_and(|o| o.title.is_some());
    if s.tasks.show_full_titles && !authored {
        s.meetings
            .iter()
            .find(|m| m.id == t.meeting_id)
            .and_then(|m| m.summary.todo.get(t.index))
            .map_or(&t.task, |todo| todo.full_title())
    } else {
        &t.title
    }
}

pub(super) fn flat_title(s: &State, t: &TaskItem) -> String {
    flat(shown_title(s, t))
}

impl State {
    fn save_task_filters(&mut self) {
        self.tasks.cancel_hidden_rename();
        let timing = super::Operation::new(super::TimedAction::TaskFilter);
        let mut prefs = core::UiPrefs::load(&self.store.root);
        prefs.tasks_mine = self.tasks.who == Who::Mine;
        prefs.tasks_include_unassigned = self.tasks.include_unassigned;
        prefs.tasks_done = self.tasks.done;
        if prefs.save(&self.store.root).is_err() {
            self.tasks.notice = Some(SAVE_FAILED.into());
            return;
        }
        timing.ready();
    }
    /// Settings saves on the spot so it can show the result; the Group menu queues the same write.
    pub(crate) fn save_grouping(&mut self, by: TaskGrouping) -> std::io::Result<()> {
        self.tasks.grouping = by;
        self.tasks.grouping_loaded = true;
        self.tasks.cancel_hidden_rename();
        self.tasks.store.save_grouping(by)
    }
    /// Settings changes only who is shown; the Open/Done filter keeps its saved value.
    pub(crate) fn save_task_audience(&mut self) -> std::io::Result<()> {
        self.tasks.cancel_hidden_rename();
        let mut prefs = core::UiPrefs::load(&self.store.root);
        prefs.tasks_mine = self.tasks.who == Who::Mine;
        prefs.tasks_include_unassigned = self.tasks.include_unassigned;
        prefs.save(&self.store.root)
    }
    /// The List / Board choice. It belongs to this PC, in `local/ui.json`, so it never syncs.
    fn set_layout(&mut self, layout: core::TasksLayout) {
        if self.tasks.layout == layout {
            return;
        }
        if self.save_layout(layout).is_err() {
            self.tasks.notice = Some(SAVE_FAILED.into());
        }
    }
    /// Always writes, so Settings can retry a choice whose earlier save failed.
    pub(crate) fn save_layout(&mut self, layout: core::TasksLayout) -> std::io::Result<()> {
        if self.tasks.layout != layout {
            self.tasks.layout = layout;
            self.tasks.list_cursor = None;
            if let Some((id, index)) = self.tasks.cursor.clone() {
                self.tasks.set_cursor(&id, index);
            }
            self.tasks.close_menus();
            self.tasks.board_live = None;
            self.tasks.cancel_hidden_rename();
        }
        let mut prefs = core::UiPrefs::load(&self.store.root);
        prefs.tasks_layout = layout;
        prefs.save(&self.store.root)
    }
    fn toggle_full_titles(&mut self) {
        self.tasks.show_full_titles = !self.tasks.show_full_titles;
        self.tasks.titles_notice = false;
        if self.tasks.inputs.title.text == self.tasks.edit_title
            && let Some(item) = self.panel_task()
        {
            let display = shown_title(self, item).to_string();
            self.tasks.inputs.title = TextEdit::new(&display);
            self.tasks.edit_title = display;
        }
        self.save_title_prefs();
    }
    fn save_title_prefs(&self) {
        let mut prefs = core::UiPrefs::load(&self.store.root);
        prefs.show_full_titles = self.tasks.show_full_titles;
        prefs.task_titles_notice_seen = !self.tasks.titles_notice;
        let _ = prefs.save(&self.store.root);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        path::Path,
        time::{Duration as Wait, Instant},
    };

    const MEETING: &str = "1800000000001-1";
    const MANUAL_ROW: &str = "manual/handmade";
    const TASK_UPDATE_HANG_GUARD: Wait = Wait::from_secs(60);

    fn tasks_page() -> rune::Runtime<State> {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.config.features.tasks = true;
        state.set_view(View::Tasks);
        state.tasks.layout = core::TasksLayout::List;
        state.tasks.done = DoneFilter::Open;
        state.tasks.who = Who::Everyone;
        rune::Runtime::new(
            state,
            super::super::view,
            (1334.0, 900.0),
            rune::Env::default(),
        )
    }

    fn seed_manual_tasks(t: &mut TasksState, tasks: &[(&str, bool)]) {
        t.overrides.manual = tasks
            .iter()
            .map(|&(id, done)| ManualTask {
                id: id.into(),
                task: format!("Synthetic {id} task"),
                done,
                ..ManualTask::default()
            })
            .collect();
        t.items = core::build_tasks(&[], &t.pipeline, &t.projects, &t.overrides, &t.checked);
        t.items_changed();
    }

    fn drain_task_updates(rt: &mut rune::Runtime<State>, hang_guard: Instant) {
        rt.update(|s, _| {
            // Edited and Area completion events advance the pending work.
            while s.edit_busy || s.areas.refresh_pending {
                let event = next_task_event(s, hang_guard);
                let saved = saved_generation(&event);
                s.apply_event(event);
                if let Some((generation, meeting)) = saved
                    && generation != core::mutation_generation()
                {
                    if let Some(id) = meeting {
                        let saved = s.store.load(&id).unwrap();
                        s.tasks.checked.insert(id.clone(), saved.checked.clone());
                        if s.ask_key() == id {
                            s.saved = saved;
                        }
                    } else {
                        s.tasks.overrides = s.tasks.store.load_overrides().unwrap();
                    }
                    s.rebuild_tasks();
                }
            }
        });
        rt.frame(0.2);
    }

    /// A save in a parallel test outdates this one's view. The app then rescans; tests have no
    /// scanner, so `drain_task_updates` reloads instead.
    fn saved_generation(event: &super::super::Event) -> Option<(u64, Option<String>)> {
        use super::super::{Event, edit_worker::Completion};
        let Event::Edited(completion) = event else {
            return None;
        };
        let generation = match completion {
            Completion::Tick { id, result } => {
                return Some((result.as_ref().ok()?.generation, Some(id.clone())));
            }
            Completion::V2 { result, .. }
            | Completion::ManualTick(result)
            | Completion::Task { result, .. } => result.as_ref().ok().map(|view| view.generation),
            Completion::Move { moved, .. } => moved.overrides.as_ref().map(|view| view.generation),
            _ => None,
        }?;
        Some((generation, None))
    }

    fn next_task_event(s: &State, hang_guard: Instant) -> super::super::Event {
        s.events_rx
            .recv_timeout(hang_guard.saturating_duration_since(Instant::now()))
            .expect("task update did not arrive before the hang guard")
    }

    fn tap_task_control(rt: &mut rune::Runtime<State>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("Missing {key}"));
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.2);
    }

    #[test]
    fn manual_task_picture_source_link_opens_the_note_at_the_step() {
        let mut rt = tasks_page();
        rt.update(|s, _| {
            s.config.features.annotations = true;
            let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
            s.annotations.captures =
                sidenote::core::annotations::scan(&fixtures.join("tests/fixtures/annotations"))
                    .captures;
            s.annotations.open = true;
            let capture = s.annotations.captures[0].clone();
            let source = core::memory::MemorySource::from_annotation_frame(&capture, 2).unwrap();
            let mut task = ManualTask {
                id: "picture".into(),
                task: "Check the review step".into(),
                ..ManualTask::default()
            };
            core::set_manual_picture_source(&mut task, &source);
            s.tasks.overrides.manual = vec![task];
            s.tasks.items = core::build_tasks(
                &[],
                &s.tasks.pipeline,
                &s.tasks.projects,
                &s.tasks.overrides,
                &s.tasks.checked,
            );
            s.tasks.items_changed();
            s.open_task(&format!("{MANUAL}/picture"), 0);
        });
        rt.frame(0.2);
        rt.settle_all();
        rt.frame(0.0);
        assert!(
            rt.find("task-source-link").is_some(),
            "the picture source link renders in the task panel"
        );
        tap_task_control(&mut rt, "task-source-link");
        rt.settle_all();
        rt.frame(0.0);
        let folder = rt.state.annotations.captures[0].folder.clone();
        assert_eq!(rt.state.annotations.selected.as_ref(), Some(&folder));
        assert_eq!(rt.state.annotations.filmstrip_step, 1);
    }

    #[test]
    fn tasks_list_uses_the_shared_page_width() {
        let mut rt = tasks_page();
        // Wide list is a 900px centered column (benchmark listFrame); narrow keeps the side gutter.
        rt.set_viewport((1320.0, 900.0), 1.0);
        rt.settle_all();
        rt.frame(0.0);
        let body = rt.presented("tasks-top").unwrap().0;
        let scroll = rt.presented("tasks-scroll").unwrap().0;
        assert_eq!(body[2], 900.0);
        assert_eq!(body[0], scroll[0] + (scroll[2] - 900.0) / 2.0);
        rt.set_viewport((360.0, 900.0), 1.0);
        rt.settle_all();
        rt.frame(0.0);
        let body = rt.presented("tasks-top").unwrap().0;
        let scroll = rt.presented("tasks-scroll").unwrap().0;
        assert_eq!(body[2], scroll[2] - 32.0);
        assert_eq!(body[0], scroll[0] + 16.0);
    }

    #[test]
    fn task_detail_uses_the_shared_pane_and_ask_stays_in_the_visible_column() {
        let mut rt = tasks_page();
        rt.update(|s, _| {
            super::super::scene_agents(s, super::super::ALL_AGENTS);
            s.sidebar_sized.set(true);
            seed_manual_tasks(&mut s.tasks, &[("handmade", false)]);
        });
        rt.settle_all();
        rt.frame(0.0);
        tap_task_control(&mut rt, "ttask-manual/handmade-0");
        rt.update(|s, _| {
            s.question.focused = true;
            s.ask_open = true;
        });

        for (width, docked, split, ask_width) in [
            (1320.0, true, true, 640.0),
            (820.0, false, true, 416.0),
            (819.0, false, false, 640.0),
            (360.0, false, false, 328.0),
        ] {
            rt.update(|s, _| s.sidebar_open.set(docked));
            rt.set_viewport((width, 900.0), 1.0);
            rt.settle_all();
            rt.frame(0.0);

            let page = rt.presented("tasks-pane").unwrap().0;
            let detail = rt.presented("tasks-panel").unwrap().0;
            let ask = rt.presented("ask-wrap").unwrap().0;
            assert_eq!(detail[0] + detail[2], page[0] + page[2], "{width}px");
            assert_eq!(rt.presented("ask-pill").unwrap().0[2], ask_width, "{width}");
            let column = if split {
                let list = rt.presented("tasks-scroll").unwrap().0;
                let edge = rt.presented("detail-pane-edge").unwrap().0;
                assert_eq!(detail[2], 372.0, "{width}px");
                assert_eq!(edge, [detail[0], detail[1], 1.0, detail[3]], "{width}px");
                assert_eq!(list[0] + list[2], detail[0], "{width}px");
                list
            } else {
                let scroll = task_element(&rt, "tasks-scroll");
                assert!(scroll.inert && scroll.opacity == 0.0, "{width}px");
                assert!(rt.presented("detail-pane-edge").is_none(), "{width}px");
                assert_eq!((detail[0], detail[2]), (page[0], page[2]), "{width}px");
                assert!(detail[1] + detail[3] <= ask[1], "{width}px");
                detail
            };
            assert_eq!(
                ask[0] + ask[2] / 2.0,
                column[0] + column[2] / 2.0,
                "{width}px"
            );
            assert!(ask[0] + ask[2] <= column[0] + column[2], "{width}px");
        }
    }

    #[test]
    fn pasted_lines_keep_their_words_apart_in_the_task_title() {
        let _scoped = crate::test_paths::scoped();
        for newline in ["\n", "\r\n"] {
            let root = tempfile::tempdir().unwrap();
            let mut state = super::super::project::tests::state_with_store(root.path());
            state.hex_open = false;
            state.config.features.tasks = true;
            state.set_view(View::Tasks);
            state.open_add();
            let mut rt = rune::Runtime::new(
                state,
                super::super::view,
                (1334.0, 900.0),
                rune::Env::default(),
            );
            rt.frame(0.0);
            rt.paste(["Call", "the", "supplier"].join(newline));
            rt.frame(0.0);
            rt.update(|s, _| s.commit_add());

            let saved = &rt.state.tasks.overrides.manual;
            assert_eq!(saved.len(), 1, "{:?}", rt.state.tasks.ui.error);
            assert_eq!(saved[0].task, "Call the supplier");
        }
    }

    #[test]
    fn pasted_lines_keep_their_words_apart_when_editing_a_task_title() {
        let _scoped = crate::test_paths::scoped();
        for newline in ["\n", "\r\n"] {
            let root = tempfile::tempdir().unwrap();
            let (mut rt, hang_guard) = stored_tasks_page(root.path());
            tap_task_control(&mut rt, &format!("ttask-{MEETING}-id-first"));
            tap_task_control(&mut rt, "ptitle");
            rt.update(|s, _| {
                s.tasks.inputs.title.anchor = 0;
                s.tasks.inputs.title.focus = s.tasks.inputs.title.text.len();
            });
            rt.frame(0.0);

            rt.paste(["Call", "the", "supplier"].join(newline));
            rt.frame(0.0);
            assert_eq!(rt.state.tasks.inputs.title.text, "Call the supplier");

            rt.key(Key::Enter.into());
            rt.frame(0.2);
            drain_task_updates(&mut rt, hang_guard);

            assert_eq!(rt.state.tasks.inputs.title.text, "Call the supplier");
            assert!(!rt.state.tasks.ui.title_edit);
            let reloaded = TaskStore::new(root.path().to_path_buf())
                .load_overrides()
                .unwrap();
            let saved = reloaded
                .match_task(MEETING, "first", "Collect samples", 0)
                .unwrap();
            assert_eq!(saved.title.as_deref(), Some("Call the supplier"));
        }
    }

    #[test]
    fn task_title_save_flattens_edited_line_breaks_and_leaves_untouched_ones() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = stored_tasks_page(root.path());
        tap_task_control(&mut rt, &format!("ttask-{MEETING}-id-first"));
        tap_task_control(&mut rt, "ptitle");
        rt.update(|s, _| {
            s.tasks.inputs.title.anchor = 0;
            s.tasks.inputs.title.focus = s.tasks.inputs.title.text.len();
        });
        rt.frame(0.0);

        let shift_enter = KeyEvent {
            key: Key::Enter,
            mods: rune::Mods {
                shift: true,
                ..rune::Mods::default()
            },
        };
        rt.key(Key::Text("Call".into()).into());
        rt.key(shift_enter.clone());
        rt.key(Key::Text("the".into()).into());
        rt.key(shift_enter);
        rt.key(Key::Text("supplier".into()).into());
        rt.frame(0.0);
        assert_eq!(rt.state.tasks.inputs.title.text, "Call\nthe\nsupplier");

        rt.key(Key::Enter.into());
        rt.frame(0.2);
        drain_task_updates(&mut rt, hang_guard);

        assert_eq!(rt.state.tasks.inputs.title.text, "Call the supplier");
        assert!(!rt.state.tasks.ui.title_edit);
        let reloaded = TaskStore::new(root.path().to_path_buf())
            .load_overrides()
            .unwrap();
        let saved = reloaded
            .match_task(MEETING, "first", "Collect samples", 0)
            .unwrap();
        assert_eq!(saved.title.as_deref(), Some("Call the supplier"));

        let legacy_root = tempfile::tempdir().unwrap();
        let folder = legacy_root.path().join(MEETING);
        fs::create_dir(&folder).unwrap();
        fs::write(
            folder.join("english-summary.json"),
            r#"{"title":"Synthetic meeting","todo":[{"id":"first","task":"Keep\nlegacy\nbreaks"}]}"#,
        )
        .unwrap();
        let legacy_guard = Instant::now() + TASK_UPDATE_HANG_GUARD;
        let mut legacy_rt = tasks_page();
        drain_task_updates(&mut legacy_rt, legacy_guard);
        legacy_rt.update(|s, _| {
            s.store = core::StateStore::new(legacy_root.path().into());
            s.tasks.store = TaskStore::new(legacy_root.path().into());
            s.meetings = vec![Meeting::load(&folder).unwrap()];
            s.tasks.done = DoneFilter::All;
            s.rebuild_tasks();
        });
        drain_task_updates(&mut legacy_rt, legacy_guard);
        tap_task_control(&mut legacy_rt, &format!("ttask-{MEETING}-id-first"));
        legacy_rt.update(|s, _| assert!(s.close_panel()));
        drain_task_updates(&mut legacy_rt, legacy_guard);
        assert!(
            TaskStore::new(legacy_root.path().to_path_buf())
                .load_overrides()
                .unwrap()
                .tasks
                .is_empty()
        );
    }

    #[test]
    fn a_tasks_strip_leaves_a_gap_and_no_strip_leaves_the_page_in_place() {
        let mut rt = tasks_page();
        let settle = |rt: &mut rune::Runtime<State>| {
            rt.settle_all();
            rt.frame(0.0);
        };
        settle(&mut rt);
        let top = task_element(&rt, "tasks-pane").rect[1];
        assert_eq!(task_element(&rt, "tasks-body").rect[1], top);

        rt.update(|s, _| s.tasks.notice = Some("The example was not saved.".into()));
        settle(&mut rt);
        let dismiss = task_element(&rt, "tasks-notice-dismiss").path;
        let (strip, _) = dismiss.rsplit_once('/').unwrap();
        let elements = rt.elements();
        let [_, y, _, height] = elements.iter().find(|el| el.path == strip).unwrap().rect;
        assert_eq!(y, top);
        let page = task_element(&rt, "tasks-body").rect[1];
        assert!((page - y - height - 12.0).abs() < 0.1);

        rt.update(|s, _| s.tasks.notice = None);
        settle(&mut rt);
        assert_eq!(task_element(&rt, "tasks-body").rect[1], top);
    }

    #[test]
    fn task_detail_covers_the_board_until_its_columns_fit() {
        let mut rt = tasks_page();
        rt.update(|s, _| {
            seed_manual_tasks(&mut s.tasks, &[("open", false)]);
            s.tasks.layout = core::TasksLayout::Board;
            s.sidebar_sized.set(true);
            s.sidebar_open.set(true);
            s.open_add();
        });
        for (width, split) in [(1320.0, false), (1600.0, true)] {
            rt.set_viewport((width, 900.0), 1.0);
            rt.settle_all();
            rt.frame(0.0);
            let page = rt.presented("tasks-pane").unwrap().0;
            let detail = rt.presented("tasks-panel").unwrap().0;
            assert_eq!(detail[2], if split { 372.0 } else { page[2] }, "{width}px");
            let column = task_element(&rt, "tasks-board-column-0");
            assert_eq!(column.inert, !split, "{width}px");
            assert_eq!(column.opacity, if split { 1.0 } else { 0.0 }, "{width}px");
        }
    }

    fn docked_tasks_with_ask() -> rune::Runtime<State> {
        let mut rt = tasks_page();
        rt.on_key = Some(super::super::on_key);
        rt.set_viewport((900.0, 900.0), 1.0);
        rt.update(|s, _| {
            s.sidebar_sized.set(true);
            s.sidebar_open.set(true);
            super::super::scene_agents(s, super::super::ALL_AGENTS);
            seed_manual_tasks(&mut s.tasks, &[("handmade", false)]);
        });
        rt.settle_all();
        rt.frame(0.0);
        rt
    }

    fn sync_ask_focus(rt: &mut rune::Runtime<State>) {
        rt.update(|s, tx| s.ask_open = super::super::ask::focus_open(s, tx));
        rt.settle_all();
        rt.frame(0.0);
    }

    fn focus_ask_options(rt: &mut rune::Runtime<State>) {
        tap_task_control(rt, "ask-input");
        sync_ask_focus(rt);
        rt.key(Key::Tab.into());
        sync_ask_focus(rt);
        assert!(task_element(rt, "ask-options").focused);
    }

    #[test]
    fn closing_full_width_task_detail_keeps_ask_keyboard_focus() {
        let mut rt = docked_tasks_with_ask();
        tap_task_control(&mut rt, "ttask-manual/handmade-0");
        assert!(rt.find("panel-back").is_some());
        focus_ask_options(&mut rt);

        rt.key(Key::Escape.into());
        sync_ask_focus(&mut rt);
        assert!(rt.state.tasks.panel.is_none());
        assert!(rt.state.ask_open);
        assert!(task_element(&rt, "ask-options").focused);

        rt.update(|s, _| s.go_home());
        rt.settle_all();
        rt.frame(0.0);
        focus_ask_options(&mut rt);
        rt.set_viewport((860.0, 900.0), 1.0);
        sync_ask_focus(&mut rt);
        assert!(rt.state.page() == super::super::nav::Page::Home);
        assert!(rt.state.ask_open && task_element(&rt, "ask-options").focused);
    }

    #[test]
    fn toggling_full_width_task_detail_keeps_ask_thread_scroll() {
        let mut rt = docked_tasks_with_ask();
        rt.update(|s, _| {
            s.saved.messages = vec![
                core::Message {
                    role: "user".into(),
                    text: "What did we decide?".into(),
                    ..Default::default()
                },
                core::Message {
                    role: "assistant".into(),
                    text: "This is a synthetic answer with room to scroll.\n\n".repeat(36),
                    ..Default::default()
                },
            ];
        });
        rt.settle_all();
        rt.frame(0.0);
        rt.update(|_, tx| tx.scroll_to_y("thread-scroll", 180.0));
        rt.settle_all();
        rt.frame(0.0);
        let answer = rt.state.msg_key(1);
        let before = task_element(&rt, &answer).scrolled[1];
        assert!(before > 0.0);

        rt.update(|s, _| assert!(s.open_task(MANUAL_ROW, 0)));
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("panel-back").is_some());
        assert_eq!(task_element(&rt, &answer).scrolled[1], before);
        tap_task_control(&mut rt, "panel-back");
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.state.tasks.panel.is_none());
        assert_eq!(task_element(&rt, &answer).scrolled[1], before);
    }

    #[test]
    fn backing_out_of_full_width_task_detail_keeps_list_and_board_scroll() {
        let ids: Vec<_> = (0..36).map(|i| format!("task-{i:02}")).collect();
        let tasks: Vec<_> = ids.iter().map(|id| (id.as_str(), false)).collect();
        for (layout, width) in [
            (core::TasksLayout::List, 360.0),
            (core::TasksLayout::Board, 1320.0),
        ] {
            let mut rt = tasks_page();
            rt.set_viewport((width, 900.0), 1.0);
            rt.update(|s, _| {
                s.tasks.layout = layout;
                s.sidebar_sized.set(true);
                s.sidebar_open.set(width > 360.0);
                seed_manual_tasks(&mut s.tasks, &tasks);
            });
            rt.settle_all();
            rt.frame(0.0);
            rt.update(|_, tx| tx.scroll_to_y("tasks-scroll", 340.0));
            rt.settle_all();
            rt.frame(0.0);
            let before = task_element(&rt, "tasks-top").scrolled[1];
            assert!(before > 0.0, "{layout:?}");
            let visible_task = rt
                .elements()
                .into_iter()
                .find(|e| {
                    e.key
                        .as_deref()
                        .is_some_and(|key| key.starts_with("ttask-manual/"))
                        && e.rect == e.visible
                        && e.rect[3] > 0.0
                })
                .and_then(|e| e.key)
                .expect("a task should be visible after scrolling");

            tap_task_control(&mut rt, &visible_task);
            rt.settle_all();
            rt.frame(0.0);
            tap_task_control(&mut rt, "panel-back");
            rt.settle_all();
            rt.frame(0.0);
            assert!(rt.state.tasks.panel.is_none(), "{layout:?}");
            assert_eq!(
                task_element(&rt, "tasks-top").scrolled[1],
                before,
                "{layout:?}"
            );
        }
    }

    #[test]
    fn tasks_totals_count_only_what_the_filters_keep() {
        let mut rt = tasks_page();
        rt.update(|s, _| {
            seed_manual_tasks(
                &mut s.tasks,
                &[
                    ("one", false),
                    ("two", false),
                    ("three", false),
                    ("done", true),
                ],
            );
            let today = s.tasks.today;
            for item in &mut s.tasks.items {
                let aiko = item.task.contains("one");
                item.owner = Some(if aiko { "Aiko Tanaka" } else { "Sam Reed" }.into());
                item.due_date = Some(if item.task.contains("three") {
                    today
                } else {
                    today - Duration::days(2)
                });
            }
            s.tasks.items_changed();
        });
        let mut shown = |person: Option<core::PersonFilter>, query: &str| {
            rt.update(|s, _| {
                s.tasks.person = person;
                s.tasks.search = TextEdit::new(query);
                s.tasks.items_changed();
            });
            rt.frame(0.0);
            rt.elements()
                .iter()
                .find(|e| e.key.as_deref() == Some("tasks-counts"))
                .and_then(|e| e.text.as_ref().map(|text| text.to_string()))
                .expect("tasks-counts text")
        };
        let owner = |name: &str| Some(core::PersonFilter::Owner(name.into()));
        assert_eq!(
            shown(None, ""),
            "2 overdue \u{b7} 1 due today \u{b7} 3 open"
        );
        assert_eq!(
            shown(owner("Aiko Tanaka"), ""),
            "1 overdue \u{b7} 0 due today \u{b7} 1 open"
        );
        assert_eq!(
            shown(owner("Sam Reed"), "three"),
            "0 overdue \u{b7} 1 due today \u{b7} 1 open"
        );
    }

    #[test]
    fn tasks_header_places_actions_beside_the_summary() {
        let mut rt = tasks_page();
        rt.update(|s, _| seed_manual_tasks(&mut s.tasks, &[("open", false)]));
        rt.frame(0.0);
        let counts = rt.presented("tasks-counts").unwrap().0;
        let add = rt.presented("task-add").unwrap().0;
        // One header row: Add task sits right of the counts and shares their vertical band.
        assert!(add[0] >= counts[0] + counts[2], "{add:?} {counts:?}");
        assert!(
            add[1] < counts[1] + counts[3] && counts[1] < add[1] + add[3],
            "{add:?} {counts:?}"
        );
    }

    #[test]
    fn tasks_wait_for_the_first_snapshot_in_both_layouts() {
        for layout in [core::TasksLayout::List, core::TasksLayout::Board] {
            let mut rt = tasks_page();
            rt.update(|s, _| s.tasks.layout = layout);
            rt.frame(0.0);
            let elements = rt.elements();
            assert!(
                elements
                    .iter()
                    .any(|e| e.text.as_deref() == Some("Loading tasks..."))
            );
            assert!(
                !elements
                    .iter()
                    .any(|e| e.text.as_deref() == Some("No tasks yet."))
            );
            assert!(rt.find("tasks-empty-add").is_none());
        }
    }

    #[test]
    fn tasks_show_first_load_error_in_both_layouts() {
        let error = "Could not load Areas. Try reloading.";
        for layout in [core::TasksLayout::List, core::TasksLayout::Board] {
            let mut rt = tasks_page();
            rt.update(|s, _| {
                s.tasks.layout = layout;
                s.areas.has_snapshot = false;
                s.areas.error = Some(error.into());
            });
            rt.frame(0.0);
            let elements = rt.elements();
            let shows = |text: &str| elements.iter().any(|e| e.text.as_deref() == Some(text));
            assert!(!shows("Loading tasks..."));
            assert!(shows(error));
        }
    }

    #[test]
    fn dismissed_first_load_error_shows_empty_tasks_in_both_layouts() {
        for layout in [core::TasksLayout::List, core::TasksLayout::Board] {
            let mut rt = tasks_page();
            rt.update(|s, _| {
                s.tasks.layout = layout;
                s.areas.has_snapshot = false;
                s.areas.refresh_pending = false;
                s.areas.error = Some("Could not load tasks".into());
            });
            rt.frame(0.0);
            let (x, y) = rt.find("area-global-dismiss").expect("dismiss error");
            rt.pointer_move(x, y);
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.2);
            assert!(rt.state.areas.error.is_none());
            assert!(!rt.state.areas.refresh_pending);
            assert!(
                !rt.elements()
                    .iter()
                    .any(|e| e.text.as_deref() == Some("Loading tasks..."))
            );
            assert!(rt.find("tasks-empty-add").is_some());
        }
    }

    #[test]
    fn tasks_hidden_by_age_offer_show_them_once_in_both_layouts() {
        for layout in [core::TasksLayout::List, core::TasksLayout::Board] {
            let mut rt = tasks_page();
            rt.update(|s, _| {
                s.tasks.layout = layout;
                s.areas.has_snapshot = true;
                let t = &mut s.tasks;
                seed_manual_tasks(t, &[("old", false)]);
                t.all = std::mem::take(&mut t.items);
                t.all[0].manual = false;
                t.all[0].edited = false;
                t.all[0].meeting_date = Some(t.today - Duration::days(31));
                t.cutoff = Some(t.today - Duration::days(30));
                t.items = core::without_cleared(t.all.clone(), t.cutoff);
                t.items_changed();
            });
            rt.frame(0.0);
            assert_eq!(
                rt.elements()
                    .iter()
                    .filter(|e| e.text.as_deref() == Some("Show them"))
                    .count(),
                1
            );
            assert!(rt.find("cleared-toggle").is_some());
            assert!(rt.find("tasks-empty-add").is_none());
        }
    }

    #[test]
    fn tasks_list_and_board_use_the_shared_page_empty_state() {
        let mut rt = tasks_page();
        rt.update(|s, _| s.areas.has_snapshot = true);
        for layout in [core::TasksLayout::List, core::TasksLayout::Board] {
            rt.update(|s, _| s.tasks.layout = layout);
            rt.frame(0.0);
            let elements = rt.elements();
            let rect = |label| {
                elements
                    .iter()
                    .find(|el| el.text.as_deref() == Some(label))
                    .unwrap()
                    .rect
            };
            let body = rect("No tasks yet.");
            let add = rt.presented("tasks-empty-add").unwrap().0;
            assert_eq!(add[1] - (body[1] + body[3]), 8.0);
        }
    }

    #[test]
    fn board_cards_show_each_owner_once() {
        let _scoped = crate::test_paths::scoped();
        let mut rt = tasks_page();
        rt.update(|s, _| {
            s.tasks.layout = core::TasksLayout::Board;
            seed_manual_tasks(&mut s.tasks, &[("first", false), ("second", false)]);
            s.tasks.items[0].mine = Some(true);
            s.tasks.items[1].mine = Some(false);
            s.tasks.items[1].owner = Some("Zindle".into());
            s.tasks.items_changed();
        });
        rt.set_viewport((board::WIDE_MIN, 900.0), 1.0);
        rt.settle_all();
        rt.frame(0.0);
        let elements = rt.elements();
        for (task, owner, expected) in [
            (&rt.state.tasks.items[0], "Me", &["Me"][..]),
            (&rt.state.tasks.items[1], "Zindle", &["Z", "Zindle"][..]),
        ] {
            let key = format!("trow-{}-{}", task.meeting_id, task.index);
            let card = elements
                .iter()
                .find(|e| e.key.as_deref() == Some(key.as_str()))
                .unwrap();
            let prefix = format!("{}/", card.path);
            let inside = || elements.iter().filter(|e| e.path.starts_with(&prefix));
            assert!(inside().any(|e| e.label.as_deref() == Some(owner)));
            let labels: Vec<_> = inside()
                .filter_map(|e| e.text.as_deref())
                .filter(|text| expected.contains(text))
                .collect();
            assert_eq!(labels, expected);
        }
    }

    #[test]
    fn overflowing_tasks_board_scrolls_on_both_axes() {
        let mut rt = tasks_page();
        rt.set_viewport((board::WIDE_MIN, 600.0), 1.0);
        rt.update(|s, _| {
            let ids: Vec<_> = (0..20).map(|i| format!("open-{i}")).collect();
            let tasks: Vec<_> = ids.iter().map(|id| (id.as_str(), false)).collect();
            seed_manual_tasks(&mut s.tasks, &tasks);
            s.tasks.layout = core::TasksLayout::Board;
            s.sidebar_sized.set(true);
            s.sidebar_open.set(false);
        });
        rt.settle_all();
        rt.frame(0.0);
        let [x, y, w, h] = rt.presented("tasks-scroll").unwrap().0;
        let (x, y) = (x + w / 2.0, y + h / 2.0);
        let column = "tasks-board-column-0";
        let before = rt.presented(column).unwrap().0;
        rt.wheel_event(rune::WheelEvent::new(-40.0, 0.0).at(x, y));
        rt.settle_all();
        rt.frame(0.0);
        let moved = rt.presented(column).unwrap().0;
        assert!(moved[0] < before[0]);
        assert_eq!(rt.presented("tasks-header").unwrap().0[0], moved[0]);
        rt.wheel(x, y, -60.0);
        rt.settle_all();
        rt.frame(0.0);
        let after = rt.presented(column).unwrap().0;
        assert!(after[1] < moved[1]);
        assert_eq!(after[0], moved[0]);
    }

    #[test]
    fn wide_tasks_board_aligns_with_its_header() {
        let mut rt = tasks_page();
        rt.set_viewport((1320.0, 900.0), 1.0);
        rt.update(|s, _| {
            seed_manual_tasks(&mut s.tasks, &[("open", false)]);
            s.tasks.layout = core::TasksLayout::Board;
            s.sidebar_sized.set(true);
        });
        for docked in [true, false] {
            rt.update(|s, _| s.sidebar_open.set(docked));
            rt.settle_all();
            rt.frame(0.0);
            let header = rt.presented("tasks-header").unwrap().0;
            let first_column = rt.presented("tasks-board-column-0").unwrap().0;
            assert_eq!(header[0], first_column[0], "sidebar docked: {docked}");
        }
    }

    #[test]
    fn tasks_board_shows_compact_drop_targets_and_narrow_move_help() {
        let mut rt = tasks_page();
        rt.update(|s, _| {
            seed_manual_tasks(&mut s.tasks, &[("open", false)]);
            s.tasks.layout = core::TasksLayout::Board;
            s.tasks.board_tab = core::BoardColumn::Waiting;
        });
        for (width, hint) in [
            (1320.0, "Drop a card here"),
            (360.0, "Use Move on a card to bring it here."),
        ] {
            rt.set_viewport((width, 900.0), 1.0);
            rt.settle_all();
            rt.frame(0.0);
            let elements = rt.elements();
            if width == 1320.0 {
                assert!(
                    task_element(&rt, "tasks-board-column-1").rect[2]
                        < task_element(&rt, "tasks-board-column-0").rect[2]
                );
                assert_eq!(
                    task_element(&rt, "tasks-board-heading-1").label.as_deref(),
                    Some("Waiting on, 0 tasks")
                );
                assert!(
                    !elements
                        .iter()
                        .any(|el| el.text.as_deref() == Some("Nothing here"))
                );
            } else {
                assert!(
                    elements
                        .iter()
                        .any(|el| el.text.as_deref() == Some("Nothing here"))
                );
            }
            {
                assert!(
                    elements.iter().any(|el| el.text.as_deref() == Some(hint)),
                    "{hint} missing at {width}px",
                );
            }
        }
    }

    #[test]
    fn group_menu_leaves_grouping_unchecked_before_it_loads() {
        let root = tempfile::tempdir().unwrap();
        TaskStore::new(root.path().into())
            .save_grouping(TaskGrouping::Status)
            .unwrap();
        let mut state = State::new_in(Some(core::StateStore::new(root.path().into())), false);
        state.config.features.tasks = true;
        state.set_view(View::Tasks);
        let mut rt = rune::Runtime::new(
            state,
            super::super::view,
            (1334.0, 900.0),
            rune::Env::default(),
        );
        rt.frame(0.0);
        tap_task_control(&mut rt, "task-grouping");
        assert!(!rt.state.tasks.grouping_loaded);
        let tree = rt.accessibility_tree();
        let due = tree
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some("Due date"));
        assert_eq!(
            due.unwrap().1.toggled(),
            Some(rune::rune_a11y::Toggled::False)
        );
    }

    /// Has a chat because stable builds show the Chats sidebar, whose empty text says "kept".
    fn stored_tasks_page(root: &Path) -> (rune::Runtime<State>, Instant) {
        let hang_guard = Instant::now() + TASK_UPDATE_HANG_GUARD;
        let folder = root.join(MEETING);
        fs::create_dir(&folder).unwrap();
        fs::write(
            folder.join("english-summary.json"),
            r#"{"title":"Synthetic meeting","todo":[{"id":"first","task":"Collect samples"},{"id":"neighbor","task":"Label samples"}]}"#,
        )
        .unwrap();
        fs::write(
            root.join("task-overrides.json"),
            r#"{"manual":[{"id":"handmade","task":"Pack samples","done":true}]}"#,
        )
        .unwrap();
        let mut rt = tasks_page();
        drain_task_updates(&mut rt, hang_guard);
        rt.update(|s, _| {
            s.store = core::StateStore::new(root.into());
            s.tasks.store = TaskStore::new(root.into());
            s.tasks.overrides = s.tasks.store.load_overrides().unwrap();
            s.meetings = vec![Meeting::load(&folder).unwrap()];
            s.chats_index = std::sync::Arc::new(crate::ui::refresh::ChatsIndex {
                threads: vec![crate::ui::refresh::ChatSummary {
                    id: "chat".into(),
                    title: "Synthetic chat".into(),
                    ..Default::default()
                }],
            });
            s.tasks.done = DoneFilter::All;
            s.tasks.done_open = true;
            s.rebuild_tasks();
        });
        drain_task_updates(&mut rt, hang_guard);
        (rt, hang_guard)
    }

    fn apply_first_tick(rt: &mut rune::Runtime<State>, hang_guard: Instant, invalidate_view: bool) {
        use super::super::{Event, edit_worker::Completion};
        rt.update(|s, _| {
            loop {
                let event = next_task_event(s, hang_guard);
                if let Event::Edited(Completion::Move { moved, error, .. }) = &event {
                    assert!(error.is_none());
                    assert!(
                        moved
                            .ticks
                            .as_ref()
                            .unwrap()
                            .value
                            .checked
                            .contains("Collect samples")
                    );
                    if invalidate_view {
                        s.store
                            .set_task_tick_view("1800000000002-1", "Second meeting", "other", true)
                            .unwrap();
                    }
                    s.apply_event(event);
                    break;
                }
                s.apply_event(event);
            }
        });
        rt.frame(0.2);
    }

    #[test]
    fn a_board_tick_reverses_a_pending_list_tick() {
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = stored_tasks_page(root.path());
        let key = format!("ttick-{MEETING}-0");
        tap_task_control(&mut rt, &key);
        rt.update(|s, _| {
            assert!(s.edit_busy);
            s.tasks.layout = core::TasksLayout::Board;
        });
        rt.frame(0.2);
        tap_task_control(&mut rt, &key);
        apply_first_tick(&mut rt, hang_guard, false);
        drain_task_updates(&mut rt, hang_guard);
        assert_eq!(
            rt.state.store.load(MEETING).unwrap().checked,
            BTreeSet::from(["open:first".into()]),
        );
        assert!(!rt.state.tasks.item(MEETING, 0).unwrap().done);
    }

    #[test]
    fn a_list_tick_reverses_a_save_before_its_snapshot_arrives() {
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = stored_tasks_page(root.path());
        let key = format!("ttick-{MEETING}-0");
        tap_task_control(&mut rt, &key);
        apply_first_tick(&mut rt, hang_guard, false);
        assert!(rt.state.areas.refresh_pending);
        assert!(!rt.state.tasks.item(MEETING, 0).unwrap().done);
        tap_task_control(&mut rt, &key);
        drain_task_updates(&mut rt, hang_guard);
        assert_eq!(
            rt.state.store.load(MEETING).unwrap().checked,
            BTreeSet::from(["open:first".into()]),
        );
        assert!(!rt.state.tasks.item(MEETING, 0).unwrap().done);
    }

    #[test]
    fn a_stale_completion_reloads_the_saved_tick_before_clearing_pending_state() {
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = stored_tasks_page(root.path());
        tap_task_control(&mut rt, &format!("ttick-{MEETING}-0"));
        apply_first_tick(&mut rt, hang_guard, true);
        drain_task_updates(&mut rt, hang_guard);
        assert!(rt.state.tasks.item(MEETING, 0).unwrap().done);
        assert!(rt.state.tasks.board_pending.is_empty());
    }

    fn block_task_store(root: &Path, file: &str) -> PathBuf {
        let locks = root.join("local/locks");
        fs::create_dir_all(&locks).unwrap();
        let lock = locks.join(format!("{}.lock", blake3::hash(file.as_bytes()).to_hex()));
        if lock.is_file() {
            fs::remove_file(&lock).unwrap();
        }
        fs::create_dir(&lock).unwrap();
        lock
    }

    #[test]
    fn board_checkbox_failure_stays_with_the_card_and_retries() {
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = stored_tasks_page(root.path());
        rt.update(|s, _| s.set_layout(core::TasksLayout::Board));
        rt.frame(0.2);
        let lock = block_task_store(root.path(), &format!("{MEETING}.json"));
        tap_task_control(&mut rt, &format!("ttick-{MEETING}-0"));
        drain_task_updates(&mut rt, hang_guard);
        let retry = format!("board-tick-retry-{MEETING}-0");
        assert!(rt.find(&retry).is_some());
        assert!(rt.find(&format!("board-tick-retry-{MEETING}-1")).is_none());
        assert!(
            rt.elements()
                .iter()
                .any(|el| { el.key.as_deref() == Some(retry.as_str()) && el.help.is_some() })
        );
        assert!(rt.state.notice.is_none());
        assert!(rt.state.tasks.notice.is_none());
        assert!(rt.state.store.load(MEETING).unwrap().checked.is_empty());
        assert!(
            !rt.state
                .effective(rt.state.tasks.item(MEETING, 0).unwrap())
                .done
        );

        rt.update(|s, _| s.set_layout(core::TasksLayout::List));
        rt.frame(0.2);
        assert!(rt.find(&format!("ttick-retry-{MEETING}-0")).is_some());
        rt.update(|s, _| s.set_layout(core::TasksLayout::Board));
        rt.frame(0.2);
        fs::remove_dir(lock).unwrap();
        tap_task_control(&mut rt, &retry);
        assert!(
            rt.elements()
                .iter()
                .any(|el| el.text.as_deref() == Some("Saving"))
        );
        drain_task_updates(&mut rt, hang_guard);
        assert!(rt.find(&retry).is_none());
        assert_eq!(
            rt.state.store.load(MEETING).unwrap().checked,
            BTreeSet::from(["Collect samples".into(), core::task_tick_key("first")])
        );
    }

    #[test]
    fn panel_mark_done_failure_survives_selecting_another_task() {
        let _paths = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = stored_tasks_page(root.path());
        assert_eq!(rt.state.store.root, root.path());
        assert_eq!(rt.state.tasks.store.root, root.path());
        assert_eq!(rt.state.tasks.notice, None, "unexpected startup notice");
        let lock = block_task_store(root.path(), &format!("{MEETING}.json"));
        let (first, neighbor) = (
            format!("ttask-{MEETING}-id-first"),
            format!("ttask-{MEETING}-id-neighbor"),
        );
        tap_task_control(&mut rt, &first);
        tap_task_control(&mut rt, "pdone");
        drain_task_updates(&mut rt, hang_guard);
        let retry = format!("panel-tick-retry-{MEETING}-0");
        assert!(rt.find(&retry).is_some());
        assert_eq!(
            rt.state.tasks.notice, None,
            "unexpected blocked-save notice"
        );
        assert!(rt.state.store.load(MEETING).unwrap().checked.is_empty());
        assert!(!rt.state.effective(rt.state.panel_task().unwrap()).done);

        tap_task_control(&mut rt, &neighbor);
        assert_eq!(rt.state.panel_task().unwrap().stable_id, "neighbor");
        assert!(rt.find(&retry).is_none());
        assert!(rt.find(&format!("panel-tick-retry-{MEETING}-1")).is_none());
        tap_task_control(&mut rt, &first);
        fs::remove_dir(lock).unwrap();
        tap_task_control(&mut rt, &retry);
        drain_task_updates(&mut rt, hang_guard);
        assert!(rt.find(&retry).is_none());
        assert_eq!(
            rt.state.store.load(MEETING).unwrap().checked,
            BTreeSet::from(["Collect samples".into(), core::task_tick_key("first")])
        );
    }

    #[test]
    fn a_list_failure_can_be_retried_from_the_panel_after_switching_to_board() {
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = stored_tasks_page(root.path());
        let lock = block_task_store(root.path(), &format!("{MEETING}.json"));
        tap_task_control(&mut rt, &format!("ttick-{MEETING}-0"));
        drain_task_updates(&mut rt, hang_guard);
        assert!(rt.find(&format!("ttick-retry-{MEETING}-0")).is_some());

        rt.update(|s, _| s.set_layout(core::TasksLayout::Board));
        rt.frame(0.2);
        assert!(rt.find(&format!("board-tick-retry-{MEETING}-0")).is_some());
        tap_task_control(&mut rt, &format!("ttask-{MEETING}-0"));
        rt.update(|s, _| {
            s.meetings[0].summary.todo.swap(0, 1);
            s.rebuild_tasks();
        });
        drain_task_updates(&mut rt, hang_guard);
        assert!(rt.state.store.load(MEETING).unwrap().checked.is_empty());
        assert!(rt.find(&format!("panel-tick-retry-{MEETING}-0")).is_none());
        let retry = format!("panel-tick-retry-{MEETING}-1");

        fs::remove_dir(lock).unwrap();
        tap_task_control(&mut rt, &retry);
        drain_task_updates(&mut rt, hang_guard);
        assert!(rt.find(&retry).is_none());
        assert_eq!(
            rt.state.store.load(MEETING).unwrap().checked,
            BTreeSet::from(["Collect samples".into(), core::task_tick_key("first")])
        );
    }

    #[test]
    fn legacy_duplicate_keeps_its_index_for_feedback_and_title_save() {
        use super::super::{Event, edit_worker::Completion};

        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = stored_tasks_page(root.path());
        rt.update(|s, _| {
            let meeting = &mut s.meetings[0];
            let mut duplicate = meeting.summary.todo[0].clone();
            duplicate.id.clear();
            meeting.summary.todo = vec![duplicate.clone(), duplicate];
            fs::write(
                meeting.folder.join("english-summary.json"),
                serde_json::to_vec(&meeting.summary).unwrap(),
            )
            .unwrap();
            s.rebuild_tasks();
        });
        drain_task_updates(&mut rt, hang_guard);
        let lock = block_task_store(root.path(), &format!("{MEETING}.json"));
        tap_task_control(&mut rt, &format!("ttick-{MEETING}-1"));
        drain_task_updates(&mut rt, hang_guard);
        assert!(rt.find(&format!("ttick-retry-{MEETING}-0")).is_none());
        assert!(rt.find(&format!("ttick-retry-{MEETING}-1")).is_some());

        tap_task_control(&mut rt, &format!("ttask-{MEETING}-1"));
        assert!(rt.find(&format!("panel-tick-retry-{MEETING}-1")).is_some());
        fs::remove_dir(lock).unwrap();
        tap_task_control(&mut rt, "ptitle");
        rt.update(|s, _| s.tasks.inputs.title = TextEdit::new("Gather the second batch"));
        rt.frame(0.2);
        tap_task_control(&mut rt, "task-text-save");
        rt.update(|s, _| {
            loop {
                let event = next_task_event(s, hang_guard);
                if let Event::Edited(Completion::Task { index, result, .. }) = &event {
                    assert_eq!(*index, 1);
                    assert!(result.is_ok());
                    s.apply_event(event);
                    break;
                }
                s.apply_event(event);
            }
        });
        drain_task_updates(&mut rt, hang_guard);
        let overrides = rt.state.tasks.store.load_overrides().unwrap();
        let entries = &overrides.tasks[MEETING];
        let key = |index| core::task_override_key(MEETING, "", "Collect samples", index);
        assert!(!entries.contains_key(&key(0)));
        assert_eq!(
            entries[&key(1)].title.as_deref(),
            Some("Gather the second batch")
        );
    }

    #[test]
    fn a_committed_move_tick_replaces_a_failed_checkbox_even_if_status_fails() {
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = stored_tasks_page(root.path());
        rt.update(|s, _| s.set_layout(core::TasksLayout::Board));
        rt.frame(0.2);
        let tick_lock = block_task_store(root.path(), &format!("{MEETING}.json"));
        tap_task_control(&mut rt, &format!("ttick-{MEETING}-0"));
        drain_task_updates(&mut rt, hang_guard);
        let retry = format!("board-tick-retry-{MEETING}-0");
        assert!(rt.find(&retry).is_some());

        fs::remove_dir(tick_lock).unwrap();
        block_task_store(root.path(), "task-overrides.json");
        rt.update(|s, _| s.move_card(MEETING, 0, core::BoardColumn::Waiting));
        drain_task_updates(&mut rt, hang_guard);
        assert!(rt.find(&retry).is_none());
        assert!(rt.find("tasks-notice-dismiss").is_some());
        assert_eq!(
            rt.state.store.load(MEETING).unwrap().checked,
            BTreeSet::from(["open:first".into()])
        );
        assert_eq!(
            rt.state.tasks.item(MEETING, 0).unwrap().status,
            core::TaskStatus::Todo
        );
    }

    #[test]
    fn closing_a_removed_tasks_panel_keeps_its_title_draft() {
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = stored_tasks_page(root.path());
        tap_task_control(&mut rt, &format!("ttask-{MEETING}-id-first"));
        tap_task_control(&mut rt, "ptitle");
        rt.update(|s, _| {
            s.tasks.inputs.title = TextEdit::new("Gather the first batch");
            let meeting = &mut s.meetings[0];
            let removed = meeting.summary.todo.remove(0);
            meeting.summary.todo[0].task = removed.task;
            fs::write(
                meeting.folder.join("english-summary.json"),
                serde_json::to_vec(&meeting.summary).unwrap(),
            )
            .unwrap();
            s.rebuild_tasks();
        });
        drain_task_updates(&mut rt, hang_guard);
        rt.update(|s, _| assert!(!s.close_panel()));
        drain_task_updates(&mut rt, hang_guard);

        assert_eq!(rt.state.tasks.inputs.title.text, "Gather the first batch");
        assert_eq!(rt.state.panel_task().unwrap().stable_id, "first");
        assert!(rt.state.tasks.edit_failed);
        assert_eq!(
            rt.state.tasks.notice.as_deref(),
            Some(SaveError::Moved.message())
        );
        assert!(rt.find("tasks-notice-dismiss").is_some());
        assert!(rt.find("task-text-save").is_some());
        assert!(rt.find("pdone").is_none());
        let overrides = rt.state.tasks.store.load_overrides().unwrap();
        assert!(!overrides.tasks.contains_key(MEETING));

        tap_task_control(&mut rt, "task-discard");
        assert!(rt.state.tasks.panel.is_none());
        assert!(!rt.state.tasks.edit_failed);
        assert!(rt.state.tasks.inputs.title.text.is_empty());
        assert!(rt.find("tasks-notice-dismiss").is_none());
        tap_task_control(&mut rt, &format!("ttask-{MEETING}-id-neighbor"));
        assert_eq!(rt.state.panel_task().unwrap().stable_id, "neighbor");
    }

    #[test]
    fn reordered_task_panel_applies_title_save_and_failure() {
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = stored_tasks_page(root.path());
        let title = format!("ttask-{MEETING}-id-first");
        tap_task_control(&mut rt, &title);
        rt.update(|_, tx| tx.focus(&title, true));
        rt.frame(0.0);
        assert!(task_element(&rt, &title).focused);
        rt.update(|s, _| {
            let meeting = &mut s.meetings[0];
            meeting.summary.todo.swap(0, 1);
            fs::write(
                meeting.folder.join("english-summary.json"),
                serde_json::to_vec(&meeting.summary).unwrap(),
            )
            .unwrap();
            s.rebuild_tasks();
        });
        drain_task_updates(&mut rt, hang_guard);
        rt.settle_all();
        rt.frame(0.0);

        let opened = rt.state.panel_task().unwrap();
        assert_eq!(opened.stable_id, "first");
        assert_eq!(opened.index, 1);
        assert_eq!(rt.state.cursor_row(), Some((MEETING.into(), 1)));
        assert!(task_element(&rt, &title).focused);
        let selected = task_element(&rt, &format!("trow-{MEETING}-id-first"));
        assert_eq!(selected.fill, super::super::theme::palette(true).sel);
        assert_ne!(
            task_element(&rt, &format!("trow-{MEETING}-id-neighbor")).fill,
            selected.fill
        );

        tap_task_control(&mut rt, "ptitle");
        rt.update(|s, _| s.tasks.inputs.title = TextEdit::new("Gather samples"));
        rt.frame(0.2);
        let lock = block_task_store(root.path(), "task-overrides.json");
        tap_task_control(&mut rt, "task-text-save");
        drain_task_updates(&mut rt, hang_guard);
        assert!(rt.state.tasks.edit_failed);
        assert!(rt.find("tasks-notice-dismiss").is_some());

        fs::remove_dir(lock).unwrap();
        tap_task_control(&mut rt, "task-text-save");
        drain_task_updates(&mut rt, hang_guard);
        assert!(!rt.state.tasks.edit_failed);
        assert!(rt.find("task-text-save").is_none());
        assert_eq!(rt.state.tasks.edit_base["title"], "Gather samples");
        let overrides = rt.state.tasks.store.load_overrides().unwrap();
        let saved = overrides
            .match_task(MEETING, "first", "Collect samples", 1)
            .unwrap();
        assert_eq!(saved.title.as_deref(), Some("Gather samples"));
    }

    #[test]
    fn list_tick_failures_retry_the_original_generated_and_manual_tasks() {
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = stored_tasks_page(root.path());
        let generated_lock = block_task_store(root.path(), &format!("{MEETING}.json"));
        let manual_lock = block_task_store(root.path(), "task-overrides.json");

        tap_task_control(&mut rt, &format!("ttick-{MEETING}-0"));
        rt.update(|s, _| {
            s.meetings[0].summary.todo.swap(0, 1);
            assert!(s.edit_busy);
            assert!(s.tasks.item(MANUAL_ROW, 0).is_some());
            assert!(s.open_task(MANUAL_ROW, 0));
            s.rebuild_tasks();
        });
        drain_task_updates(&mut rt, hang_guard);
        assert_eq!(rt.state.tasks.item(MEETING, 1).unwrap().stable_id, "first");
        assert!(!rt.state.tasks.item(MEETING, 1).unwrap().done);
        assert!(rt.state.store.load(MEETING).unwrap().checked.is_empty());
        assert!(rt.find(&format!("ttick-retry-{MEETING}-1")).is_some());
        assert!(rt.find(&format!("ttick-retry-{MEETING}-0")).is_none());
        assert!(rt.find("ttick-retry-manual/handmade-0").is_none());
        let elements = rt.elements();
        assert_eq!(
            elements
                .iter()
                .filter(|el| el.text.as_deref() == Some("Not saved."))
                .count(),
            1
        );
        assert!(elements.iter().any(|el| {
            el.key.as_deref() == Some("ttick-retry-1800000000001-1-1") && el.help.is_some()
        }));

        tap_task_control(&mut rt, "ttick-manual/handmade-0");
        drain_task_updates(&mut rt, hang_guard);
        assert!(rt.state.tasks.item(MANUAL_ROW, 0).unwrap().done);
        assert!(rt.find("ttick-retry-manual/handmade-0").is_some());
        assert!(rt.state.tasks.store.load_overrides().unwrap().manual[0].done);
        assert!(rt.find("tasks-notice-dismiss").is_none());
        assert!(rt.state.notice.is_none());

        fs::remove_dir(generated_lock).unwrap();
        tap_task_control(&mut rt, &format!("ttick-retry-{MEETING}-1"));
        assert!(
            rt.elements()
                .iter()
                .any(|el| el.text.as_deref() == Some("Saving"))
        );
        drain_task_updates(&mut rt, hang_guard);
        assert!(rt.find(&format!("ttick-retry-{MEETING}-1")).is_none());
        assert!(rt.find("ttick-retry-manual/handmade-0").is_some());
        let checked = rt.state.store.load(MEETING).unwrap().checked;
        assert!(checked.contains("Collect samples"));
        assert!(!checked.contains("Label samples"));

        fs::remove_dir(manual_lock).unwrap();
        // A separate write already reached the requested value. Retry must set it again.
        rt.state
            .tasks
            .store
            .set_manual_done_view("handmade", false)
            .unwrap();
        tap_task_control(&mut rt, "ttick-retry-manual/handmade-0");
        drain_task_updates(&mut rt, hang_guard);
        assert!(!rt.state.tasks.store.load_overrides().unwrap().manual[0].done);
        assert!(rt.find("ttick-retry-manual/handmade-0").is_none());
    }

    #[test]
    fn enter_opens_the_focused_task_until_the_cursor_moves() {
        let mut rt = tasks_page();
        rt.on_key = Some(super::super::on_key);
        rt.update(|s, _| seed_manual_tasks(&mut s.tasks, &[("handmade", false), ("other", false)]));
        rt.frame(0.0);
        let rows = rt.state.tasks.visible_rows();
        let title = format!("ttask-{}-0", rows[1].0);
        rt.update(|_, tx| tx.focus(title.as_str(), true));
        rt.frame(0.0);
        assert!(task_element(&rt, &title).focused);
        rt.key(rune::Key::Enter.into());
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(rt.state.tasks.panel, Some(Panel::Task(rows[1].clone())));

        rt.update(|s, tx| {
            s.close_panel();
            s.tasks.keyboard = false;
            s.tasks.cursor = None;
            tx.focus(title.as_str(), true);
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!(task_element(&rt, &title).focused);
        for key in [rune::Key::Down, rune::Key::Enter] {
            rt.key(key.into());
            rt.settle_all();
            rt.frame(0.0);
        }
        assert_eq!(rt.state.tasks.panel, Some(Panel::Task(rows[0].clone())));
    }

    fn press_key(rt: &mut rune::Runtime<State>, key: Key) {
        rt.key(key.into());
        rt.settle_all();
        rt.frame(0.0);
    }

    fn focused_keys(rt: &rune::Runtime<State>) -> Vec<String> {
        rt.elements()
            .into_iter()
            .filter(|e| !e.exiting && e.focused)
            .filter_map(|e| e.key)
            .collect()
    }

    /// Opens the add form from its focused button.
    fn add_form_from_keyboard(root: &Path) -> (rune::Runtime<State>, Instant) {
        let (mut rt, hang_guard) = stored_tasks_page(root);
        rt.on_key = Some(super::super::on_key);
        rt.update(|_, tx| tx.focus("task-add", true));
        rt.frame(0.0);
        press_key(&mut rt, Key::Enter);
        assert!(add_form_shown(&rt) && rt.state.tasks.inputs.title.focused);
        (rt, hang_guard)
    }

    /// Saves the form with Enter. The list has not caught up yet. Returns the new row.
    fn save_added_task(rt: &mut rune::Runtime<State>) -> RowId {
        rt.paste("Book courier");
        rt.frame(0.0);
        press_key(rt, Key::Enter);
        assert_eq!(rt.state.tasks.panel, None);
        let manual = &rt.state.tasks.overrides.manual;
        let task = manual.iter().find(|t| t.task == "Book courier").unwrap();
        (format!("{MANUAL}/{}", task.id), 0)
    }

    fn show_added_task(rt: &mut rune::Runtime<State>, hang_guard: Instant) {
        rt.poll = Some(super::super::poll);
        drain_task_updates(rt, hang_guard);
        rt.settle_all();
        rt.frame(0.0);
    }

    fn add_form_shown(rt: &rune::Runtime<State>) -> bool {
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("add-title"))
    }

    #[test]
    fn adding_a_visible_task_preserves_the_list_offset_and_header_position() {
        let _scoped = crate::test_paths::scoped();
        for offset in [0.0, 12.0] {
            let root = tempfile::tempdir().unwrap();
            let (mut rt, guard) = overflowing_add_form(root.path(), 5);
            rt.update(|_, tx| tx.scroll_to_y("tasks-scroll", offset));
            rt.settle_all();
            rt.frame(0.0);
            let before = rt.scroll_offset_f64("tasks-scroll").unwrap().1;
            assert_eq!(before, f64::from(offset));
            let header = task_element(&rt, "tasks-header").rect[1];
            let (id, _) = save_added_task(&mut rt);
            show_added_task(&mut rt, guard);

            let line = task_element(&rt, &format!("trow-{id}-0")).rect;
            let view = task_element(&rt, "tasks-scroll").rect;
            assert!(line[1] >= view[1] && line[1] + line[3] <= view[1] + view[3]);
            assert_eq!(rt.scroll_offset_f64("tasks-scroll").unwrap().1, before);
            assert_eq!(task_element(&rt, "tasks-header").rect[1], header);
        }
    }

    #[test]
    fn pointer_add_without_focus_reveals_a_distant_task_at_the_bottom() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, guard) = overflowing_add_form(root.path(), 40);
        rt.paste("Book courier");
        rt.frame(0.0);
        tap_task_control(&mut rt, "add-save");
        assert_eq!(rt.state.tasks.panel, None);
        rt.update(|_, tx| tx.blur());
        rt.frame(0.0);
        assert!(focused_keys(&rt).is_empty());
        assert_eq!(rt.scroll_offset_f64("tasks-scroll").unwrap().1, 0.0);
        show_added_task(&mut rt, guard);

        let key = rt.state.tasks.cursor_key().unwrap();
        let line = task_element(&rt, &format!("trow-{key}")).rect;
        let view = task_element(&rt, "tasks-scroll").rect;
        let gap = view[1] + view[3] - line[1] - line[3];
        assert!(rt.scroll_offset_f64("tasks-scroll").unwrap().1 > 0.0);
        assert!(
            line[1] >= view[1] && (-0.5..=line[3]).contains(&gap),
            "{gap}"
        );
    }

    #[test]
    fn adding_a_card_beyond_the_first_page_does_not_scroll_when_shown_later() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, guard) = overflowing_add_form(root.path(), 40);
        rt.update(|s, _| s.tasks.layout = core::TasksLayout::Board);
        rt.frame(0.0);
        let (id, _) = save_added_task(&mut rt);
        show_added_task(&mut rt, guard);

        let key = format!("trow-{id}-0");
        assert!(rt.find(&key).is_none());
        assert_eq!(rt.scroll_offset_f64("tasks-scroll").unwrap().1, 0.0);
        rt.update(|s, _| s.tasks.board_shown[core::BoardColumn::Todo.index()] = 50);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find(&key).is_some());
        assert_eq!(rt.scroll_offset_f64("tasks-scroll").unwrap().1, 0.0);
    }

    // Dated tasks precede the undated addition. Completed tasks leave room to scroll past it.
    fn overflowing_add_form(root: &Path, dated: usize) -> (rune::Runtime<State>, Instant) {
        let (mut rt, guard) = add_form_from_keyboard(root);
        rt.update(|s, _| {
            s.tasks.grouping = TaskGrouping::Project;
            let manual = (0..dated + 32)
                .map(|i| ManualTask {
                    id: format!("sample-{i}"),
                    task: format!("Sample {i}"),
                    mine: Some(true),
                    due: (i < dated).then(|| "2025-01-01".into()),
                    done: i >= dated,
                    ..ManualTask::default()
                })
                .collect();
            s.tasks.overrides = s
                .tasks
                .store
                .update_overrides(|o| o.manual = manual)
                .unwrap();
            s.rebuild_tasks();
        });
        drain_task_updates(&mut rt, guard);
        rt.settle_all();
        rt.frame(0.0);
        (rt, guard)
    }

    #[test]
    fn enter_after_adding_a_task_opens_that_task() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = add_form_from_keyboard(root.path());
        let row = save_added_task(&mut rt);
        assert_eq!(focused_keys(&rt), ["task-add"]);
        show_added_task(&mut rt, hang_guard);
        assert_eq!(rt.state.cursor_row(), Some(row.clone()));

        press_key(&mut rt, Key::Enter);

        assert_eq!(rt.state.tasks.panel, Some(Panel::Task(row)));
        assert!(!add_form_shown(&rt));
    }

    #[test]
    fn enter_after_adding_a_task_opens_it_instead_of_the_row_highlighted_before() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = stored_tasks_page(root.path());
        rt.on_key = Some(super::super::on_key);
        press_key(&mut rt, Key::Down);
        let before = rt.state.cursor_row().unwrap();
        press_key(&mut rt, Key::Text("n".into()));
        assert!(add_form_shown(&rt));
        let row = save_added_task(&mut rt);
        assert_ne!(row, before);
        show_added_task(&mut rt, hang_guard);

        press_key(&mut rt, Key::Enter);

        assert_eq!(rt.state.tasks.panel, Some(Panel::Task(row)));
    }

    #[test]
    fn escape_in_the_add_form_returns_focus_to_its_button() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = add_form_from_keyboard(root.path());
        press_key(&mut rt, Key::Escape);
        show_added_task(&mut rt, hang_guard);
        assert_eq!(rt.state.tasks.panel, None);
        assert_eq!(focused_keys(&rt), ["task-add"]);
    }

    #[test]
    fn focus_moved_after_adding_a_task_stays_when_its_row_shows() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = add_form_from_keyboard(root.path());
        let row = save_added_task(&mut rt);
        rt.update(|_, tx| tx.focus("redo-meeting-open", true));
        rt.frame(0.0);
        assert_eq!(focused_keys(&rt), ["redo-meeting-open"]);
        show_added_task(&mut rt, hang_guard);
        assert_eq!(rt.state.cursor_row(), Some(row));
        assert_eq!(focused_keys(&rt), ["redo-meeting-open"]);
    }

    #[test]
    fn adding_a_task_the_filters_hide_keeps_focus_on_the_add_button() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = add_form_from_keyboard(root.path());
        rt.update(|s, _| s.tasks.done = DoneFilter::Done);
        save_added_task(&mut rt);
        show_added_task(&mut rt, hang_guard);
        assert_eq!(rt.state.cursor_row(), None);
        assert_eq!(focused_keys(&rt), ["task-add"]);
    }

    #[test]
    fn opening_a_task_with_space_keeps_focus_on_its_title() {
        let mut rt = tasks_page();
        rt.update(|s, _| seed_manual_tasks(&mut s.tasks, &[("handmade", false), ("other", false)]));
        rt.frame(0.0);
        let key = "ttask-manual/handmade-0";
        let focused = |rt: &rune::Runtime<State>| {
            rt.elements()
                .iter()
                .any(|e| e.focused && e.key.as_deref() == Some(key))
        };
        rt.update(|_, tx| tx.focus(key, true));
        rt.frame(0.0);
        assert!(focused(&rt));
        rt.key(rune::Key::Text(" ".into()).into());
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(
            rt.state.tasks.panel,
            Some(Panel::Task((MANUAL_ROW.into(), 0)))
        );
        assert!(focused(&rt));
    }

    fn task_element(rt: &rune::Runtime<State>, key: &str) -> rune::ElementInfo {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap()
    }

    fn seed_task_rows(t: &mut TasksState, fixture: &str) {
        t.overrides.manual = serde_json::from_str(fixture).unwrap();
        t.items = core::build_tasks(&[], &t.pipeline, &t.projects, &t.overrides, &t.checked);
        t.items_changed();
    }

    fn write_meeting_summary(root: &Path, id: &str, title: &str, todos: &str) {
        let folder = root.join(id);
        fs::create_dir(&folder).unwrap();
        let todos: serde_json::Value = serde_json::from_str(todos).unwrap();
        let summary = serde_json::json!({"title": title, "todo": todos});
        fs::write(
            folder.join("english-summary.json"),
            serde_json::to_vec(&summary).unwrap(),
        )
        .unwrap();
    }

    fn build_task_items(s: &mut State) {
        let meetings = &s.meetings;
        let t = &mut s.tasks;
        t.items = core::build_tasks(meetings, &t.pipeline, &t.projects, &t.overrides, &t.checked);
        t.items_changed();
    }

    fn seed_meeting_tasks(s: &mut State, root: &Path, meetings: &[(&str, &str, &str)]) {
        for &(id, title, todos) in meetings {
            write_meeting_summary(root, id, title, todos);
        }
        s.meetings = meetings
            .iter()
            .map(|&(id, _, _)| Meeting::load(&root.join(id)).unwrap())
            .collect();
        let pipeline = core::load_pipeline(&s.meetings);
        s.tasks.pipeline = pipeline;
        build_task_items(s);
    }

    #[test]
    fn same_named_tasks_from_different_meetings_have_distinct_control_labels() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = tasks_page();
        rt.update(|s, _| {
            seed_meeting_tasks(
                s,
                root.path(),
                &[
                    (
                        "1800000000001-1",
                        "Alpha planning",
                        r#"[{"task":"Send follow-up"}]"#,
                    ),
                    (
                        "1800000000002-1",
                        "Beta review",
                        r#"[{"task":"Send follow-up"}]"#,
                    ),
                ],
            );
        });
        rt.frame(0.0);

        let first_tick = task_element(&rt, "ttick-1800000000001-1-0");
        let second_tick = task_element(&rt, "ttick-1800000000002-1-0");
        assert_eq!(
            first_tick.label.as_deref(),
            Some("Send follow-up (Alpha planning)")
        );
        assert_eq!(
            second_tick.label.as_deref(),
            Some("Send follow-up (Beta review)")
        );
        assert_ne!(first_tick.label, second_tick.label);
        assert_eq!(
            task_element(&rt, "ttask-1800000000001-1-0")
                .label
                .as_deref(),
            Some("Open the task: Send follow-up (Alpha planning)")
        );
        assert_eq!(
            task_element(&rt, "ttask-1800000000002-1-0")
                .label
                .as_deref(),
            Some("Open the task: Send follow-up (Beta review)")
        );
    }

    #[test]
    fn same_named_tasks_in_one_meeting_use_visible_owner_details() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = tasks_page();
        rt.update(|s, _| {
            seed_meeting_tasks(
                s,
                root.path(),
                &[(
                    "1800000000003-1",
                    "Weekly sync",
                    r#"[
                    {"task":"Send follow-up","owner":"Priya"},
                    {"task":"Send follow-up","owner":"Alex"}
                    ]"#,
                )],
            );
        });
        rt.frame(0.0);

        for (index, owner) in [(0, "Priya"), (1, "Alex")] {
            let expected = format!("Send follow-up (Weekly sync, owner: {owner})");
            assert_eq!(
                task_element(&rt, &format!("ttick-1800000000003-1-{index}")).label,
                Some(expected.clone())
            );
            assert_eq!(
                task_element(&rt, &format!("ttask-1800000000003-1-{index}")).label,
                Some(format!("Open the task: {expected}"))
            );
        }
    }

    #[test]
    fn names_that_differ_only_by_line_breaks_have_distinct_control_labels() {
        let mut rt = tasks_page();
        rt.update(|s, _| {
            seed_manual_tasks(&mut s.tasks, &[("one", false), ("two", false)]);
            for (item, name) in s
                .tasks
                .items
                .iter_mut()
                .zip(["Call\nthe supplier", "Call the supplier"])
            {
                item.task = name.into();
                item.title = name.into();
            }
            s.tasks.items_changed();
        });
        rt.frame(0.0);

        let labels = ["one", "two"].map(|id| {
            let tick = task_element(&rt, &format!("ttick-manual/{id}-0"));
            tick.label.unwrap()
        });
        assert!(
            labels
                .iter()
                .all(|label| { label.starts_with("Call the supplier (") && !label.contains('\n') })
        );
        assert_ne!(labels[0], labels[1]);
    }

    #[test]
    fn identical_manual_tasks_have_distinct_control_labels() {
        let mut rt = tasks_page();
        rt.update(|s, _| {
            seed_manual_tasks(&mut s.tasks, &[("one", false), ("two", false)]);
            for item in &mut s.tasks.items {
                item.task = "Send follow-up".into();
                item.title = "Send follow-up".into();
            }
            s.tasks.items_changed();
        });
        rt.frame(0.0);

        let labels: BTreeSet<_> = rt
            .elements()
            .iter()
            .filter(|e| {
                e.key
                    .as_deref()
                    .is_some_and(|key| key.starts_with("ttick-"))
            })
            .filter_map(|e| e.label.clone())
            .collect();
        assert_eq!(labels.len(), 2, "{labels:?}");
    }

    #[test]
    fn edited_task_title_names_the_list_controls() {
        let root = tempfile::tempdir().unwrap();
        let meeting = "1800000000004-1";
        let mut rt = tasks_page();
        rt.update(|s, _| {
            seed_meeting_tasks(
                s,
                root.path(),
                &[(
                    meeting,
                    "Alpha planning",
                    r#"[{"id":"first","task":"Send follow-up","subtasks":[{"id":"step","title":"Draft the note"}]}]"#,
                )],
            );
            let (stable_id, original) = {
                let todo = &s.meetings[0].summary.todo[0];
                (todo.id.clone(), todo.text().to_string())
            };
            let key = core::task_override_key(meeting, &stable_id, &original, 0);
            s.tasks.overrides.tasks.entry(meeting.into()).or_default().insert(
                key,
                TaskOverride {
                    task: Some(original),
                    title: Some("Send revised notes".into()),
                    ..TaskOverride::default()
                },
            );
            build_task_items(s);
        });
        rt.frame(0.0);

        assert_eq!(
            task_element(&rt, &format!("ttick-{meeting}-0"))
                .label
                .as_deref(),
            Some("Send revised notes")
        );
        assert_eq!(
            task_element(&rt, &format!("ttask-{meeting}-id-first"))
                .label
                .as_deref(),
            Some("Open the task: Send revised notes")
        );
        assert_eq!(
            task_element(&rt, &format!("subtasks-toggle-{meeting}-0"))
                .label
                .as_deref(),
            Some("Show subtasks: Send revised notes")
        );
    }

    #[test]
    fn uniquely_named_tasks_keep_short_control_labels() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = tasks_page();
        rt.update(|s, _| {
            seed_meeting_tasks(
                s,
                root.path(),
                &[(
                    "1800000000005-1",
                    "Alpha planning",
                    r#"[{"task":"Collect samples"},{"task":"Email samples"}]"#,
                )],
            );
        });
        rt.frame(0.0);

        for (index, title) in [(0, "Collect samples"), (1, "Email samples")] {
            assert_eq!(
                task_element(&rt, &format!("ttick-1800000000005-1-{index}")).label,
                Some(title.to_string())
            );
            assert_eq!(
                task_element(&rt, &format!("ttask-1800000000005-1-{index}")).label,
                Some(format!("Open the task: {title}"))
            );
        }
    }

    #[test]
    fn selected_task_row_uses_selection_fill_and_keeps_focus() {
        let mut rt = tasks_page();
        let title = "ttask-manual/handmade-0";
        rt.update(|s, _| seed_manual_tasks(&mut s.tasks, &[("handmade", false)]));
        rt.frame(0.0);
        rt.update(|_, tx| tx.focus(title, true));
        rt.frame(0.0);
        let before = task_element(&rt, title);
        let row_before = task_element(&rt, "trow-manual/handmade-0");
        rt.key(rune::Key::Text(" ".into()).into());
        rt.settle_all();
        rt.frame(0.0);
        rt.frame(0.25);
        rt.settle_all();
        rt.frame(0.0);
        let focused = task_element(&rt, title);
        let row = task_element(&rt, "trow-manual/handmade-0");
        assert_eq!(row.fill, super::super::theme::palette(true).sel);
        assert_eq!(
            rt.state.tasks.panel,
            Some(Panel::Task((MANUAL_ROW.into(), 0)))
        );
        assert!(focused.focused && focused.focus_visible);
        assert_eq!(
            focused.rect[0] - row.rect[0],
            before.rect[0] - row_before.rect[0]
        );
        assert_eq!(focused.rect[3], before.rect[3]);
    }

    #[test]
    fn dense_task_rows_have_36_point_height_and_status_semantics() {
        let mut rt = tasks_page();
        rt.update(|s, _| seed_task_rows(&mut s.tasks, r#"[{"id":"dense","task":"Pack the samples for the synthetic regional delivery and confirm the manifest once it is ready"}]"#));
        for width in [1320.0, 390.0, 360.0] {
            rt.set_viewport((width, 600.0), 1.0);
            rt.settle_all();
            rt.frame(0.0);
            let row = task_element(&rt, "trow-manual/dense-0");
            let title = task_element(&rt, "ttask-manual/dense-0");
            let tick = task_element(&rt, "ttick-manual/dense-0");
            assert_eq!(tick.role, "checkbox");
            assert!(tick.focusable && title.focusable);
            assert_eq!(tick.help.as_deref(), Some("To do"));
            assert_eq!(title.visible, title.rect);
            if width == 1320.0 {
                assert_eq!(row.rect[3], 36.0);
                assert!((title.rect[1] + title.rect[3] / 2.0 - row.rect[1] - 18.0).abs() <= 0.5);
                let (x, y) = (title.rect[0] + 12.0, row.rect[1] + 6.0);
                rt.pointer_move(x, y);
                rt.pointer_down(x, y);
                rt.pointer_up(x, y);
                rt.frame(0.2);
                assert_eq!(
                    rt.state.tasks.panel,
                    Some(Panel::Task(("manual/dense".into(), 0)))
                );
                rt.update(|s, _| assert!(s.close_panel()));
            } else {
                assert!(row.rect[3] > 36.0);
                assert!(title.rect[3] >= 2.0 * roles::SMALL.lh);
            }
        }
        assert_dense_rows_with_details();
    }

    #[test]
    fn finished_waiting_tasks_drop_the_waiting_on_meta() {
        let mut rt = tasks_page();
        rt.update(|s, _| {
            seed_task_rows(
                &mut s.tasks,
                r#"[{"id":"wait","task":"Send the synthetic manifest"}]"#,
            );
            s.tasks.done = DoneFilter::All;
            s.tasks.items[0].waiting_label = Some("Priya".into());
        });
        rt.set_viewport((360.0, 600.0), 1.0);
        fn shows_wait(rt: &mut rune::Runtime<State>) -> bool {
            rt.settle_all();
            rt.frame(0.0);
            rt.elements()
                .iter()
                .any(|el| el.text.as_deref() == Some("Waiting on Priya"))
        }
        assert!(shows_wait(&mut rt));
        rt.update(|s, _| s.tasks.items[0].done = true);
        assert!(!shows_wait(&mut rt));
    }

    #[test]
    fn compact_task_rows_do_not_repeat_the_status_word() {
        for dark in [false, true] {
            let mut rt = tasks_page();
            rt.set_system_dark(dark);
            rt.update(|s, _| {
                s.sidebar_sized.set(true);
                s.sidebar_open.set(true);
                seed_task_rows(
                    &mut s.tasks,
                    r#"[
                    {"id":"waiting","task":"Send the synthetic manifest","status":"waiting"},
                    {"id":"review","task":"Review the synthetic manifest","status":"review"}
                ]"#,
                );
                s.tasks.items[0].waiting_label = Some("Priya".into());
                assert!(s.open_task("manual/waiting", 0));
            });
            rt.set_viewport((1320.0, 820.0), 1.0);
            rt.settle_all();
            rt.frame(0.0);
            let elements = rt.elements();
            let count_in_row = |key, text| {
                let row = elements
                    .iter()
                    .find(|e| e.key.as_deref() == Some(key))
                    .unwrap_or_else(|| panic!("missing {key}"));
                elements
                    .iter()
                    .filter(|e| e.path.starts_with(&row.path) && e.text.as_deref() == Some(text))
                    .count()
            };
            assert_eq!(count_in_row("ttask-manual/waiting-0", "Waiting"), 1);
            assert_eq!(
                count_in_row("ttask-manual/waiting-0", "Waiting on Priya"),
                1
            );
            assert_eq!(count_in_row("ttask-manual/review-0", "In review"), 1);
        }
    }

    fn assert_dense_rows_with_details() {
        let root = tempfile::tempdir().unwrap();
        let (mut rt, _) = stored_tasks_page(root.path());
        rt.set_viewport((1320.0, 900.0), 1.0);
        rt.update(|s, _| {
            s.sidebar_open.set(true);
            s.config.features.projects = true;
            let t = &mut s.tasks;
            t.grouping = TaskGrouping::Due;
            t.projects.projects.push("Samples".into());
            let todos = &mut s.meetings[0].summary.todo;
            let due = (t.today + Duration::days(2)).to_string();
            todos[1].due = Some(due.clone());
            let first = &mut todos[0];
            first.due = Some(due);
            first.due_default = true;
            first.status = "review".into();
            first.subtasks = (0..10)
                .map(|i| core::Subtask {
                    id: i.to_string(),
                    title: format!("Step {i}"),
                    done: false,
                })
                .collect();
            let key = core::task_override_key(MEETING, &first.id, first.text(), 0);
            t.overrides.tasks.entry(MEETING.into()).or_default().insert(
                key,
                TaskOverride {
                    task: Some(first.text().into()),
                    project: Some("Samples".into()),
                    ..TaskOverride::default()
                },
            );
            t.items = core::build_tasks(
                &s.meetings,
                &t.pipeline,
                &t.projects,
                &t.overrides,
                &t.checked,
            );
            t.items_changed();
            let choice =
                serde_json::json!({"value":true,"device":"Test device","at":"","source":"test"});
            s.relay_ui.conflicts.push(serde_json::from_value(serde_json::json!({
                "task_id":format!("{MEETING}.json"),"title":"Collect samples",
                "field":r#"["o:checked","o:Collect samples"]"#,"choices":[choice.clone(),choice],
            })).unwrap());
        });
        rt.settle_all();
        rt.frame(0.0);
        let key = format!("tmeta-{MEETING}-0");
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.label.as_deref() == Some("Project: Samples") && e.rect[2] == 140.0)
        );
        assert_eq!(
            rt.elements()
                .iter()
                .filter(|e| e.text.as_deref() == Some("Guessed date") && e.visible[3] > 0.0)
                .count(),
            1
        );
        assert!(rt.elements().iter().any(|e| {
            e.help
                .as_deref()
                .is_some_and(|h| h.ends_with("Guessed date."))
        }));
        rt.update(|s, _| assert!(s.open_task(MEETING, 1)));
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("tasks-panel").is_some() && rt.find(&key).is_none());
        let button = task_element(&rt, &format!("ttask-{MEETING}-id-first"));
        let elements = rt.elements();
        let [title, status, conflict] =
            ["Collect samples", "In review", "2 versions"].map(|text| {
                elements
                    .iter()
                    .find(|e| e.path.starts_with(&button.path) && e.text.as_deref() == Some(text))
                    .unwrap()
            });
        let toggle = task_element(&rt, &format!("subtasks-toggle-{MEETING}-0"));
        assert!(title.rect[2] >= 120.0);
        for (left, right) in [(title, status), (status, conflict), (conflict, &toggle)] {
            assert_eq!(left.visible, left.rect);
            assert!(left.rect[0] + left.rect[2] <= right.rect[0]);
        }
    }

    #[test]
    fn tasks_group_due_date_and_board_status_marks() {
        let mut rt = tasks_page();
        rt.set_viewport((1600.0, 900.0), 1.0);
        rt.update(|s, _| {
            s.tasks.today = NaiveDate::from_ymd_opt(2026, 11, 23).unwrap();
            s.tasks.grouping = TaskGrouping::Status;
            seed_task_rows(
                &mut s.tasks,
                r#"[
                {"id":"waiting","task":"Pack samples","status":"waiting","due":"2026-12-15"},
                {"id":"review","task":"Check samples","status":"review"}
            ]"#,
            );
        });
        rt.frame(0.0);
        tap_task_control(&mut rt, "task-grouping");
        tap_task_control(&mut rt, "task-group-choice-due-date");
        assert_eq!(rt.state.tasks.grouping, TaskGrouping::Due);
        assert!(!rt.state.tasks.group_menu);
        rt.settle_all();
        rt.frame(0.0);
        for (n, bucket) in ["Later", "No date"].iter().enumerate() {
            assert_eq!(
                task_element(&rt, &format!("tgroup-fold-{n}")).label,
                Some(format!("Fold {bucket}, 1 open"))
            );
        }
        rt.update(|s, _| s.tasks.layout = core::TasksLayout::Board);
        rt.settle_all();
        rt.frame(0.0);
        for mark in ["task-waiting-ring", "task-review-ring"] {
            assert!(
                rt.elements()
                    .iter()
                    .any(|e| !e.exiting && e.trace_name == Some(mark)),
                "{mark}"
            );
        }
    }

    #[test]
    fn task_status_word_ring_and_due_colours_match_in_both_themes() {
        for dark in [false, true] {
            let p = super::super::theme::palette(dark);
            let mut rt = tasks_page();
            rt.set_system_dark(dark);
            rt.update(|s, _| {
                s.tasks.today = NaiveDate::from_ymd_opt(2026, 11, 23).unwrap();
                s.tasks.grouping = TaskGrouping::Due;
                seed_task_rows(
                    &mut s.tasks,
                    r#"[
                    {"id":"waiting","task":"Pack samples","status":"waiting","due":"2026-11-22"},
                    {"id":"review","task":"Check samples","status":"review","due":"2026-11-23"},
                    {"id":"todo","task":"File samples","due":"2026-11-24"},
                    {"id":"later","task":"File later","due":"2026-11-25"}
                ]"#,
                );
            });
            rt.frame(0.0);
            let label = |n| {
                task_element(&rt, &format!("tgroup-fold-{n}"))
                    .label
                    .unwrap()
            };
            assert_eq!(label(0), "Fold Late, 1 open");
            assert_eq!(label(1), "Fold Today, 1 open");
            assert_eq!(label(2), "Fold This week, 2 open");
            let elements = rt.elements();
            let has_ink = |label, ink| {
                elements
                    .iter()
                    .any(|e| e.text.as_deref() == Some(label) && e.text_color == Some(ink))
            };
            for (mark, word, date, ink) in [
                ("task-waiting-ring", "Waiting", "1 day late", p.warn),
                ("task-review-ring", "In review", "Today", p.task_status),
            ] {
                assert!(
                    elements
                        .iter()
                        .any(|e| e.trace_name == Some(mark) && e.text_color == Some(ink))
                );
                assert!(has_ink(word, ink) && has_ink(date, ink));
            }
            assert!(!elements.iter().any(|e| e.text.as_deref() == Some("To do")));
            assert!(has_ink("Tomorrow", p.soft));
            assert!(has_ink("Wed 25 Nov", p.soft));
        }
    }

    #[test]
    fn dense_task_failure_and_conflict_feedback_stay_reachable() {
        let root = tempfile::tempdir().unwrap();
        let (mut rt, guard) = stored_tasks_page(root.path());
        rt.set_viewport((390.0, 600.0), 1.0);
        rt.settle_all();
        rt.frame(0.0);
        let lock = block_task_store(root.path(), "task-overrides.json");
        tap_task_control(&mut rt, "ttick-manual/handmade-0");
        drain_task_updates(&mut rt, guard);
        let retry = "ttick-retry-manual/handmade-0";
        assert!(task_element(&rt, retry).focusable);
        fs::remove_dir(lock).unwrap();
        tap_task_control(&mut rt, retry);
        drain_task_updates(&mut rt, guard);
        assert!(rt.find(retry).is_none());
        rt.update(|s, _| {
            let choice = serde_json::json!({"value":"Pack samples","device":"Test device","at":"","source":"test"});
            s.relay_ui.conflicts.push(serde_json::from_value(serde_json::json!({
                "task_id":"handmade","title":"Pack samples","field":"title","choices":[choice.clone(),choice],
            })).unwrap());
        });
        rt.frame(0.0);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("2 versions"))
        );
        tap_task_control(&mut rt, "ttask-manual/handmade-0");
        assert!(task_element(&rt, "relay-use-version-handmade-title-0").focusable);
    }

    #[test]
    fn empty_tasks_page_offers_to_add_a_task() {
        let mut rt = tasks_page();
        rt.update(|s, _| s.areas.has_snapshot = true);
        rt.frame(0.0);
        assert!(
            rt.elements()
                .iter()
                .any(|node| { node.text.as_deref() == Some("No tasks yet.") })
        );
        assert!(rt.find("task-add").is_none());
        let (x, y) = rt
            .find("tasks-empty-add")
            .expect("empty-state Add task button");
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.2);
        assert_eq!(rt.state.tasks.panel, Some(Panel::Add));
    }

    #[test]
    fn task_status_filter_controls_rendered_and_keyboard_rows() {
        let mut rt = tasks_page();
        rt.update(|s, _| {
            s.tasks.done_open = true;
            seed_manual_tasks(&mut s.tasks, &[("open", false), ("done", true)]);
        });
        for layout in [core::TasksLayout::List, core::TasksLayout::Board] {
            for (filter, open, done) in [
                (DoneFilter::Open, true, false),
                (DoneFilter::All, true, true),
                (DoneFilter::Done, false, true),
            ] {
                rt.update(|s, _| {
                    s.tasks.layout = layout;
                    s.tasks.done = filter;
                });
                rt.frame(0.0);
                let rows = rt.state.tasks.visible_rows();
                for (id, shown) in [("manual/open", open), ("manual/done", done)] {
                    assert_eq!(rt.find(&format!("trow-{id}-0")).is_some(), shown);
                    assert_eq!(rows.iter().any(|(row, _)| row == id), shown);
                }
            }
        }
    }

    #[test]
    fn clear_filters_reveals_completed_tasks_from_the_empty_open_list() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = tasks_page();
        rt.update(|s, _| {
            s.store.root = root.path().to_path_buf();
            seed_manual_tasks(&mut s.tasks, &[("done", true)]);
        });
        rt.frame(0.0);
        assert!(rt.find("trow-manual/done-0").is_none());
        let (x, y) = rt
            .find("tasks-clear-filters")
            .expect("clear filters button in the empty Open list");

        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.2);

        assert_eq!(rt.state.tasks.done, DoneFilter::All);
        assert!(rt.find("trow-manual/done-0").is_some());
        let prefs = core::UiPrefs::load(root.path());
        assert_eq!(prefs.tasks_done, DoneFilter::All);
    }

    #[test]
    fn tasks_top_shelf_collapses_to_two_rows_at_1320() {
        let mut rt = tasks_page();
        rt.set_viewport((1320.0, 900.0), 1.0);
        rt.update(|s, _| {
            s.sidebar_sized.set(true);
            s.sidebar_open.set(true);
            seed_manual_tasks(&mut s.tasks, &[("open", false)]);
        });
        rt.settle_all();
        rt.frame(0.0);

        let rect = |key: &str| {
            rt.presented(key)
                .unwrap_or_else(|| panic!("missing {key}"))
                .0
        };
        let same_row = |a: [f32; 4], b: [f32; 4]| a[1] < b[1] + b[3] && b[1] < a[1] + a[3];

        let header = rect("tasks-header");
        let title = rect("tasks-title");
        let counts = rect("tasks-counts");
        let add = rect("task-add");
        let layout = rect("tasks-layout");
        let more = rect("redo-meeting-open");
        for (name, r) in [
            ("tasks-title", title),
            ("tasks-counts", counts),
            ("task-add", add),
            ("tasks-layout", layout),
            ("redo-meeting-open", more),
        ] {
            assert!(
                same_row(title, r),
                "{name} should share Row 1 with title: {r:?} vs {title:?}"
            );
            assert!(
                r[1] >= header[1] && r[1] + r[3] <= header[1] + header[3] + 0.5,
                "{name} outside tasks-header: {r:?} vs {header:?}"
            );
        }
        assert!(title[0] + title[2] <= counts[0]);
        assert!(counts[0] + counts[2] < add[0]);
        assert!(add[0] + add[2] <= layout[0]);
        assert!(layout[0] + layout[2] <= more[0]);

        let toolbar = rect("task-toolbar");
        assert!(toolbar[1] >= header[1] + header[3]);
        let search = rect("task-search");
        let status = rect("task-status-filter");
        let filters = rect("task-filters");
        let grouping = rect("task-grouping");
        for (name, r) in [
            ("task-status-filter", status),
            ("task-filters", filters),
            ("task-grouping", grouping),
            ("task-search", search),
        ] {
            assert!(
                same_row(status, r),
                "{name} should share Row 2 with status: {r:?} vs {status:?}"
            );
            assert!(
                r[1] >= toolbar[1] && r[1] + r[3] <= toolbar[1] + toolbar[3] + 0.5,
                "{name} outside task-toolbar: {r:?} vs {toolbar:?}"
            );
        }
        assert!(status[0] + status[2] < filters[0]);
        assert!(filters[0] + filters[2] <= grouping[0]);
        assert!(grouping[0] + grouping[2] <= search[0]);
        assert_eq!(search[2], 170.0);
        assert!(rt.find("tasks-filter-person").is_none());
        assert!(rt.find("tasks-filter-area").is_none());
        assert!(rt.find("tasks-filter-meeting").is_none());

        let elements = rt.elements();
        let top_idx = elements
            .iter()
            .position(|e| e.key.as_deref() == Some("tasks-top"))
            .unwrap();
        let top_children: Vec<Option<&str>> = elements
            .iter()
            .filter(|e| e.parent == Some(top_idx) && !e.exiting)
            .map(|e| e.key.as_deref())
            .take(3)
            .collect();
        assert_eq!(
            top_children,
            vec![Some("tasks-header"), Some("task-toolbar"), Some("tgroup-0"),]
        );
    }

    #[test]
    fn task_rows_omit_dividers_and_draw_plain_dates_in_both_themes() {
        use crate::ui::kit::tokens::set_shape_prefs;
        use sidenote::core::{DEFAULT_CORNERS, RowHeight};

        for dark in [false, true] {
            let p = super::super::theme::palette(dark);
            for height in [RowHeight::Compact, RowHeight::Roomy] {
                let mut rt = Box::new(tasks_page());
                rt.set_system_dark(dark);
                rt.update(|s, _| {
                    s.row_height = height;
                    s.tasks.today = NaiveDate::from_ymd_opt(2026, 11, 23).unwrap();
                    s.tasks.grouping = TaskGrouping::Project;
                    seed_task_rows(
                        &mut s.tasks,
                        r#"[
                        {"id":"late","task":"Pack samples","due":"2026-11-22"},
                        {"id":"today","task":"Check samples","due":"2026-11-23"}
                    ]"#,
                    );
                });
                rt.settle_all();
                rt.frame(0.0);
                let elements = rt.elements();
                let group = task_element(&rt, "tgroup-0").rect;
                let rules: Vec<_> = elements
                    .iter()
                    .filter(|e| {
                        e.rect[3] == 1.0
                            && e.rect[2] > 50.0
                            && e.fill == p.line
                            && e.rect[1] >= group[1]
                            && e.rect[1] < group[1] + group[3]
                    })
                    .collect();
                assert_eq!(rules.len(), 1, "expected only group header rule");
                assert_eq!(rules[0].key.as_deref(), Some("tgroup-rule-0"));
                for (label, ink) in [("1 day late", p.warn), ("Today", p.task_status)] {
                    let date = elements
                        .iter()
                        .find(|e| e.text.as_deref() == Some(label))
                        .unwrap_or_else(|| panic!("missing {label}"));
                    assert_eq!(date.text_color, Some(ink));
                    assert_eq!(date.effective_fill, None);
                    assert_eq!(date.radius, 0.0);
                }
            }
        }
        set_shape_prefs(DEFAULT_CORNERS, RowHeight::Normal);
    }

    #[test]
    fn tasks_filters_menu_and_submenus_use_32px_rows_and_keyboard() {
        for dark in [false, true] {
            let p = super::super::theme::palette(dark);
            for width in [1320.0, 360.0] {
                let mut rt = Box::new(tasks_page());
                rt.set_system_dark(dark);
                rt.set_viewport((width, 900.0), 1.0);
                rt.update(|s, _| {
                    s.sidebar_sized.set(true);
                    s.sidebar_open.set(width > 820.0);
                    seed_task_rows(
                        &mut s.tasks,
                        r#"[{"id":"a","task":"Pack samples","owner":"Morgan Lee"}]"#,
                    );
                });
                rt.settle_all();
                rt.frame(0.0);
                let search = task_element(&rt, "task-search");
                assert_eq!((search.rect[2], search.fill), (170.0, p.chip));
                rt.update(|_, tx| tx.focus("task-filters", true));
                rt.frame(0.0);
                rt.key(Key::Enter.into());
                rt.settle_all();
                rt.frame(0.0);
                for key in [
                    "tasks-filter-person",
                    "tasks-filter-area",
                    "tasks-filter-meeting",
                ] {
                    let row = task_element(&rt, key);
                    assert_eq!(row.rect[3], 32.0, "{key} at {width}");
                    assert!(row.rect[0] >= 0.0 && row.rect[0] + row.rect[2] <= width + 0.5);
                }
                for (trigger, choice) in [
                    ("tasks-filter-person", "tasks-filter-person-any"),
                    ("tasks-filter-meeting", "tasks-filter-meeting-any"),
                ] {
                    rt.update(|_, tx| tx.focus(trigger, true));
                    rt.frame(0.0);
                    rt.key(Key::Right.into());
                    rt.settle_all();
                    rt.frame(0.0);
                    assert_eq!(
                        task_element(&rt, choice).rect[3],
                        32.0,
                        "{choice} at {width}"
                    );
                    rt.key(Key::Left.into());
                    rt.settle_all();
                    rt.frame(0.0);
                }
                rt.update(|_, tx| tx.focus("tasks-filter-meeting", true));
                rt.frame(0.0);
                rt.key(Key::Right.into());
                rt.settle_all();
                rt.frame(0.0);
                rt.key(Key::Down.into());
                rt.key(Key::Enter.into());
                rt.settle_all();
                rt.frame(0.0);
                assert!(rt.state.tasks.meeting.is_some());
                assert!(!rt.state.tasks.filters_menu && rt.state.tasks.filter_menu.is_none());
            }
        }
    }

    #[test]
    fn tasks_toolbar_menus_align_and_share_32px_rows() {
        for (width, height) in [(1280.0, 900.0), (390.0, 844.0)] {
            let mut rt = tasks_page();
            rt.set_viewport((width, height), 1.0);
            rt.update(|s, _| {
                s.sidebar_sized.set(true);
                s.sidebar_open.set(width > 820.0);
                seed_manual_tasks(&mut s.tasks, &[("open", false)]);
            });
            rt.settle_all();
            rt.frame(0.0);

            tap_task_control(&mut rt, "task-status-filter");
            rt.settle_all();
            rt.frame(0.0);
            let trigger = task_element(&rt, "task-status-filter");
            let status = rt
                .presented("tasks-status-menu-menu")
                .expect("status menu")
                .0;
            assert!(
                status[0] >= trigger.rect[0] - 1.0,
                "status menu hangs left of its trigger: {status:?} vs {:?}",
                trigger.rect
            );
            assert!(
                status[0] <= trigger.rect[0] + 1.0,
                "status menu starts right of its trigger at {width}: {status:?} vs {:?}",
                trigger.rect
            );
            assert!(
                status[0] >= 0.0
                    && status[1] >= 0.0
                    && status[0] + status[2] <= width + 0.5
                    && status[1] + status[3] <= height + 0.5,
                "status menu outside {width}x{height}: {status:?}"
            );
            assert_eq!(task_element(&rt, "tasks-status-menu-item0").rect[3], 32.0);

            rt.update(|s, _| s.tasks.close_menus());
            rt.frame(0.0);
            tap_task_control(&mut rt, "task-filters");
            rt.settle_all();
            rt.frame(0.0);
            assert_eq!(task_element(&rt, "tasks-filter-person").rect[3], 32.0);

            rt.update(|s, _| s.tasks.close_menus());
            rt.frame(0.0);
            tap_task_control(&mut rt, "task-grouping");
            rt.settle_all();
            rt.frame(0.0);
            assert_eq!(
                task_element(&rt, "task-group-choice-due-date").rect[3],
                32.0
            );
        }
    }

    #[test]
    fn tasks_filters_menu_stays_bounded_with_a_long_meeting_filter() {
        let title =
            "Quarterly Cross-Functional Architecture & Reliability Alignment Review Session";
        for (width, height) in [(1280.0, 900.0), (390.0, 844.0)] {
            let root = tempfile::tempdir().unwrap();
            let mut rt = tasks_page();
            rt.set_viewport((width, height), 1.0);
            rt.update(|s, _| {
                s.sidebar_sized.set(true);
                s.sidebar_open.set(width > 820.0);
                seed_meeting_tasks(
                    s,
                    root.path(),
                    &[(
                        "1800000000001-1",
                        title,
                        r#"[{"task":"Prepare the brief"}]"#,
                    )],
                );
                s.tasks.meeting = Some("1800000000001-1".into());
            });
            rt.settle_all();
            rt.frame(0.0);
            tap_task_control(&mut rt, "task-filters");
            rt.settle_all();
            rt.frame(0.0);
            let menu = rt
                .presented("tasks-filters-menu-menu")
                .expect("filters menu")
                .0;
            assert!(
                menu[2] <= 320.0,
                "filters menu too wide at {width}: {menu:?}"
            );
            assert!(
                menu[0] >= 0.0 && menu[0] + menu[2] <= width + 0.5,
                "filters menu outside viewport at {width}: {menu:?}"
            );
            assert_eq!(task_element(&rt, "tasks-filter-meeting").rect[3], 32.0);
        }
    }

    #[test]
    fn tasks_header_keeps_every_control_in_viewport_at_390() {
        let mut rt = tasks_page();
        rt.set_viewport((390.0, 900.0), 1.0);
        rt.update(|s, _| {
            s.sidebar_sized.set(true);
            s.sidebar_open.set(false);
            seed_manual_tasks(&mut s.tasks, &[("open", false)]);
        });
        rt.settle_all();
        rt.frame(0.0);

        for key in [
            "tasks-title",
            "tasks-counts",
            "task-add",
            "tasks-layout",
            "redo-meeting-open",
            "task-status-filter",
            "task-filters",
            "task-grouping",
            "task-search",
        ] {
            let (rect, opacity) = rt
                .presented(key)
                .unwrap_or_else(|| panic!("missing {key} at 390px"));
            assert!(opacity > 0.0, "{key} hidden at 390px");
            assert!(rect[2] > 0.0 && rect[3] > 0.0, "{key} collapsed: {rect:?}");
            assert!(
                rect[0] >= 0.0
                    && rect[0] + rect[2] <= 390.0 + 0.5
                    && rect[1] >= 0.0
                    && rect[1] + rect[3] <= 900.0,
                "{key} outside 390px viewport: {rect:?}"
            );
            assert!(rt.find(key).is_some(), "{key} unreachable at 390px");
        }
    }

    fn inspector_fixture(root: &Path, mine: bool, due_default: bool) -> rune::Runtime<State> {
        let (mut rt, _) = stored_tasks_page(root);
        rt.set_viewport((1320.0, 900.0), 1.0);
        rt.update(|s, _| {
            s.sidebar_sized.set(true);
            s.sidebar_open.set(true);
            s.config.features.projects = true;
            let t = &mut s.tasks;
            t.today = NaiveDate::from_ymd_opt(2026, 11, 23).unwrap();
            t.projects.projects.push("Samples".into());
            let first = &mut s.meetings[0].summary.todo[0];
            first.due = Some("2026-11-01".into());
            first.due_default = due_default;
            let key = core::task_override_key(MEETING, &first.id, first.text(), 0);
            t.overrides.tasks.entry(MEETING.into()).or_default().insert(
                key,
                TaskOverride {
                    task: Some(first.text().into()),
                    mine: Some(mine),
                    owner: (!mine).then(|| "Priya".into()),
                    project: Some("Samples".into()),
                    ..TaskOverride::default()
                },
            );
            t.all = core::build_tasks(
                &s.meetings,
                &t.pipeline,
                &t.projects,
                &t.overrides,
                &t.checked,
            );
            t.items = t.all.clone();
            t.items_changed();
            assert!(s.open_task(MEETING, 0));
        });
        rt.settle_all();
        rt.frame(0.0);
        rt
    }

    #[test]
    fn task_inspector_shows_one_owner_badge_for_me() {
        let root = tempfile::tempdir().unwrap();
        let rt = inspector_fixture(root.path(), true, false);
        let owner = task_element(&rt, "powner");
        let me_texts: Vec<_> = rt
            .elements()
            .into_iter()
            .filter(|e| {
                !e.exiting && e.path.starts_with(&owner.path) && e.text.as_deref() == Some("Me")
            })
            .collect();
        assert_eq!(me_texts.len(), 1, "expected one Me badge, got {me_texts:?}");
    }

    #[test]
    fn task_inspector_due_pill_contains_long_late_guessed_text() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = inspector_fixture(root.path(), true, true);
        for (width, docked) in [(1320.0, true), (360.0, false)] {
            rt.update(|s, _| s.sidebar_open.set(docked));
            rt.set_viewport((width, 900.0), 1.0);
            rt.settle_all();
            rt.frame(0.0);

            let pill = task_element(&rt, "pdue-open");
            let texts: Vec<_> = rt
                .elements()
                .into_iter()
                .filter(|e| !e.exiting && e.path.starts_with(&pill.path) && e.text.is_some())
                .collect();
            assert!(
                texts
                    .iter()
                    .any(|e| e.text.as_deref() == Some("22 days late")),
                "missing 22 days late at {width}px: {texts:?}"
            );
            assert!(
                texts
                    .iter()
                    .any(|e| e.text.as_deref() == Some("Guessed date")),
                "missing Guessed date at {width}px: {texts:?}"
            );
            for t in texts {
                assert_eq!(t.visible, t.rect, "clipped due text at {width}px: {t:?}");
                assert!(
                    t.rect[0] >= pill.rect[0] - 0.5
                        && t.rect[1] >= pill.rect[1] - 0.5
                        && t.rect[0] + t.rect[2] <= pill.rect[0] + pill.rect[2] + 0.5
                        && t.rect[1] + t.rect[3] <= pill.rect[1] + pill.rect[3] + 0.5,
                    "due text {:?} overflows pill {:?} at {width}px",
                    t.rect,
                    pill.rect
                );
            }
        }
    }

    #[test]
    fn task_inspector_properties_align_in_two_column_grid() {
        let root = tempfile::tempdir().unwrap();
        let rt = inspector_fixture(root.path(), true, false);
        let elements = rt.elements();
        let mut label_x = None;
        let mut icon_x = None;
        let mut value_x = None;
        for (prop, control_key) in [
            ("Status", "task-status"),
            ("Owner", "powner"),
            ("Due", "pdue-open"),
            ("Project", "pproject"),
        ] {
            let prop_row = task_element(&rt, &format!("task-prop-{prop}"));
            let label_col = task_element(&rt, &format!("task-prop-label-{prop}"));
            let value_col = task_element(&rt, &format!("task-prop-value-{prop}"));
            let icon = task_element(&rt, &format!("task-prop-icon-{prop}"));
            let control = task_element(&rt, control_key);
            let label_text = elements
                .iter()
                .find(|e| {
                    !e.exiting
                        && e.path.starts_with(&label_col.path)
                        && e.text.as_deref() == Some(prop)
                })
                .unwrap_or_else(|| panic!("missing label text for {prop}"));

            assert_eq!(prop_row.rect[3], 36.0, "row height for {prop}");
            assert_eq!(
                [icon.rect[2], icon.rect[3]],
                [16.0, 16.0],
                "16px icon for {prop}"
            );
            let lx = *label_x.get_or_insert(label_text.rect[0]);
            let ix = *icon_x.get_or_insert(icon.rect[0]);
            let vx = *value_x.get_or_insert(control.rect[0]);
            assert!((label_text.rect[0] - lx).abs() <= 0.5, "{prop} label x");
            assert!((icon.rect[0] - ix).abs() <= 0.5, "{prop} icon x");
            assert!((value_col.rect[0] - vx).abs() <= 0.5, "{prop} value col x");
            assert!((control.rect[0] - vx).abs() <= 0.5, "{prop} control x");
            assert!(
                vx >= label_col.rect[0] + label_col.rect[2],
                "{prop} value overlaps label column"
            );
        }
    }

    #[test]
    fn task_inspector_drawer_top_equals_pane_top() {
        let root = tempfile::tempdir().unwrap();
        let rt = inspector_fixture(root.path(), true, false);
        let pane = rt.presented("tasks-pane").unwrap().0;
        let drawer = rt.presented("tasks-panel").unwrap().0;
        assert_eq!(drawer[1], pane[1]);
        let close = task_element(&rt, "panel-close");
        assert!(close.rect[1] >= drawer[1] && close.rect[1] + close.rect[3] <= drawer[1] + 48.0);
    }

    /// Advanced open, with a subtask and an `[unclear]` transcript quote.
    fn inspector_advanced_fixture(root: &Path) -> rune::Runtime<State> {
        let mut rt = inspector_fixture(root, true, false);
        rt.update(|s, _| {
            let meeting = &mut s.meetings[0];
            meeting.summary.todo[0].at = vec!["00:00:04".into()];
            meeting.summary.todo[0].subtasks = vec![core::Subtask {
                id: "s1".into(),
                title: "Count the samples".into(),
                done: false,
            }];
            meeting.lines = vec![core::Line {
                at: "00:00:04".into(),
                seconds: Some(4),
                who: "Maya".into(),
                language: "English".into(),
                text: "We need the [unclear] survey numbers by Friday so the board can compare them with last quarter before the review".into(),
            }]
            .into();
            let (m, t) = (&s.meetings, &mut s.tasks);
            t.all = core::build_tasks(m, &t.pipeline, &t.projects, &t.overrides, &t.checked);
            t.items = t.all.clone();
            t.items_changed();
            assert!(s.open_task(MEETING, 0));
            s.tasks.ui.advanced = true;
        });
        rt.settle_all();
        rt.frame(0.0);
        rt
    }

    #[test]
    fn task_inspector_subtasks_render_as_inline_checklist() {
        let root = tempfile::tempdir().unwrap();
        let rt = inspector_advanced_fixture(root.path());
        let elements = rt.elements();
        let list = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("panel-subtasks"))
            .expect("missing panel-subtasks list");
        let list_path = list.path.clone();
        let mut kids: Vec<_> = elements
            .iter()
            .filter(|e| {
                !e.exiting
                    && e.path
                        .rsplit_once('/')
                        .is_some_and(|(path, _)| path == list_path)
            })
            .collect();
        kids.sort_by(|a, b| a.rect[1].partial_cmp(&b.rect[1]).unwrap());
        assert!(kids.len() >= 2, "expected subtask rows: {kids:?}");
        for pair in kids.windows(2) {
            assert!(
                (pair[0].rect[0] - pair[1].rect[0]).abs() <= 0.5
                    && pair[1].rect[1] >= pair[0].rect[1] + pair[0].rect[3] - 0.5,
                "rows stack vertically on one left edge: {:?} vs {:?}",
                pair[0].rect,
                pair[1].rect
            );
        }
        assert_eq!(
            kids.last().unwrap().key.as_deref(),
            Some("subtask-add-open"),
            "Add subtask is the last row of the list"
        );
    }

    #[test]
    fn task_inspector_long_meeting_title_stays_inside_drawer() {
        const LONG: &str = "A very long meeting title about the synthetic regional delivery \
            planning and the quarterly board review preparations for the coming season";
        let root = tempfile::tempdir().unwrap();
        let mut rt = inspector_advanced_fixture(root.path());
        rt.update(|s, _| s.meetings[0].title = LONG.into());
        rt.settle_all();
        rt.frame(0.0);
        let drawer = rt.presented("tasks-panel").expect("missing task drawer").0;
        let source = task_element(&rt, &format!("tsrc-meet-{MEETING}-0"));
        let value = rt
            .elements()
            .into_iter()
            .find(|e| {
                !e.exiting && e.path.starts_with(&source.path) && e.text.as_deref() == Some(LONG)
            })
            .expect("missing Source value text");
        for rect in [source.rect, value.rect] {
            assert!(
                rect[0] >= drawer[0] - 0.5
                    && rect[1] >= drawer[1] - 0.5
                    && rect[0] + rect[2] <= drawer[0] + drawer[2] + 0.5
                    && rect[1] + rect[3] <= drawer[1] + drawer[3] + 0.5,
                "Source value {:?} overflows drawer {:?}",
                rect,
                drawer
            );
        }
        assert!(
            value.rect[3] > 24.0,
            "the long title wraps: {:?}",
            value.rect
        );
    }

    #[test]
    fn task_inspector_advanced_quote_wraps_and_dims_unclear() {
        let marks: Vec<_> = unclear_ranges("a [unclear] b [unclear]").collect();
        assert_eq!(marks, [(2, 11), (14, 23)]);
        assert_eq!(unclear_ranges("no marker").count(), 0);
        let root = tempfile::tempdir().unwrap();
        let rt = inspector_advanced_fixture(root.path());
        let card = task_element(&rt, "task-quote");
        let quote = rt
            .elements()
            .into_iter()
            .find(|e| {
                !e.exiting
                    && e.path.starts_with(&card.path)
                    && e.text.as_deref().is_some_and(|t| t.contains("[unclear]"))
            })
            .expect("missing quote text in the quote card");
        let card_right = card.rect[0] + card.rect[2];
        assert!(
            quote.rect[0] + quote.rect[2] <= card_right + 0.5,
            "quote overflows the card"
        );
        assert!(
            quote.rect[3] > 24.0,
            "the long quote wraps: {:?}",
            quote.rect
        );
    }

    #[test]
    fn task_inspector_undo_is_left_aligned_secondary() {
        let root = tempfile::tempdir().unwrap();
        let rt = inspector_advanced_fixture(root.path());
        assert!(rt.state.panel_task().unwrap().edited);
        let section = task_element(&rt, "task-advanced-actions");
        let undo = task_element(&rt, "preset");
        assert!(
            (undo.rect[0] - section.rect[0]).abs() <= 0.5,
            "Undo x {:?} vs section {:?}",
            undo.rect,
            section.rect
        );
        assert!(
            undo.rect[2] < section.rect[2] - 0.5,
            "Undo w {:?} vs section {:?}",
            undo.rect,
            section.rect
        );
        assert_eq!(
            undo.fill,
            super::super::theme::palette(true).card,
            "Undo is a secondary button"
        );
    }

    #[test]
    fn show_meeting_reveals_cleared_task_even_when_open_in_editor() {
        let root = tempfile::tempdir().unwrap();
        let (mut rt, _) = stored_tasks_page(root.path());
        rt.update(|s, _| {
            let cleared = s.tasks.all[0].clone();
            let id = cleared.meeting_id.clone();
            let index = cleared.index;
            s.tasks.items.clear();
            s.tasks.edit_item = Some(cleared);
            s.tasks.show_cleared = false;

            s.tasks.show_meeting(&id);

            assert!(s.tasks.show_cleared);
            assert!(
                s.tasks
                    .items
                    .iter()
                    .any(|t| t.meeting_id == id && t.index == index)
            );
        });
    }

    #[test]
    fn show_meeting_clears_collapsed_groups_and_selects_nonempty_board_tab() {
        let root = tempfile::tempdir().unwrap();
        let (mut rt, _) = stored_tasks_page(root.path());
        rt.update(|s, _| {
            s.tasks.all.retain(|t| !t.manual);
            let id = s.tasks.all[0].meeting_id.clone();
            s.tasks.all.truncate(1);
            s.tasks.all[0].status = core::TaskStatus::Waiting;
            s.tasks.all[0].done = false;
            s.tasks.items = s.tasks.all.clone();
            s.tasks.items_changed();
            s.tasks.collapsed.insert("later".into());
            s.tasks.board_tab = core::BoardColumn::Todo;

            s.tasks.show_meeting(&id);

            assert!(s.tasks.collapsed.is_empty());
            assert_eq!(s.tasks.board_tab, core::BoardColumn::Waiting);

            let mut todo = s.tasks.all[0].clone();
            todo.index = 1;
            todo.status = core::TaskStatus::Todo;
            s.tasks.all.push(todo.clone());
            s.tasks.items.push(todo);
            s.tasks.items_changed();
            s.tasks.board_tab = core::BoardColumn::Waiting;

            s.tasks.show_meeting(&id);

            assert_eq!(s.tasks.board_tab, core::BoardColumn::Waiting);
        });
    }

    #[test]
    fn task_rows_follow_corners_and_row_height() {
        use crate::ui::kit::tokens::set_shape_prefs;
        use sidenote::core::{DEFAULT_CORNERS, MAX_CORNERS, MIN_CORNERS, RowHeight};

        let mut rt = tasks_page();
        rt.update(|s, _| seed_manual_tasks(&mut s.tasks, &[("handmade", false)]));
        for (corners, choice, radius, height) in [
            (MIN_CORNERS, RowHeight::Compact, 0.0, 32.0),
            (DEFAULT_CORNERS, RowHeight::Normal, 6.0, 36.0),
            (MAX_CORNERS, RowHeight::Roomy, 12.0, 42.0),
        ] {
            rt.update(|s, _| {
                s.corners = corners;
                s.row_height = choice;
            });
            rt.settle_all();
            rt.frame(0.0);
            let line = task_element(&rt, "trow-manual/handmade-0");
            assert_eq!((line.radius, line.rect[3]), (radius, height), "{choice:?}");
        }
        set_shape_prefs(DEFAULT_CORNERS, RowHeight::Normal);
    }

    #[test]
    fn the_keyboard_task_stays_in_view_on_roomy_rows() {
        use crate::ui::kit::tokens::set_shape_prefs;
        use sidenote::core::{DEFAULT_CORNERS, RowHeight};

        let ids: Vec<String> = (0..60).map(|n| format!("t{n:02}")).collect();
        let tasks: Vec<(&str, bool)> = ids.iter().map(|id| (id.as_str(), false)).collect();
        let mut rt = tasks_page();
        rt.update(|s, _| {
            s.row_height = RowHeight::Roomy;
            seed_manual_tasks(&mut s.tasks, &tasks);
        });
        rt.settle_all();
        rt.frame(0.0);
        rt.update(|s, tx| {
            s.tasks.cursor = None;
            s.move_task_cursor(-1, tx);
        });
        rt.settle_all();
        rt.frame(0.0);
        let key = format!("trow-{}", rt.state.tasks.cursor_key().unwrap());
        let line = task_element(&rt, &key).rect;
        let view = task_element(&rt, "tasks-scroll").rect;
        assert_eq!(line[3], 42.0);
        assert!(rt.scroll_offset_f64("tasks-scroll").unwrap().1 > 0.0);
        assert!(line[1] >= view[1] - 0.5 && line[1] + line[3] <= view[1] + view[3] + 0.5);
        set_shape_prefs(DEFAULT_CORNERS, RowHeight::Normal);
    }

    #[test]
    fn task_list_row_puts_saved_line_breaks_on_one_line() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.config.features.tasks = true;
        state.set_view(View::Tasks);
        state.tasks.layout = core::TasksLayout::List;
        state.tasks.done = DoneFilter::All;
        state.tasks.who = Who::Everyone;
        let cases = [
            ("lf", "Call\nthe\nsupplier", false),
            ("crlf", "Call\r\nthe\r\nsupplier", true),
        ];
        state.tasks.overrides.manual = cases
            .iter()
            .map(|&(id, task, done)| ManualTask {
                id: id.into(),
                task: task.into(),
                done,
                ..ManualTask::default()
            })
            .collect();
        state.tasks.items = core::build_tasks(
            &[],
            &state.tasks.pipeline,
            &state.tasks.projects,
            &state.tasks.overrides,
            &state.tasks.checked,
        );
        state.tasks.items_changed();
        let mut rt = rune::Runtime::with_text(
            state,
            super::super::view,
            (1320.0, 900.0),
            rune::Env::default(),
            rune::text::TextSystem::new(
                super::super::theme::fonts(),
                (super::super::theme::SANS, "Inter Variable"),
            ),
        );
        for width in [1320.0, 360.0] {
            rt.set_viewport((width, 900.0), 1.0);
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            let elements = rt.elements();
            for (id, raw, _) in cases {
                let row = task_element(&rt, &format!("trow-manual/{id}-0"));
                if width == 1320.0 {
                    assert_eq!(row.rect[3], 36.0, "{id}");
                }
                let shown = elements
                    .iter()
                    .find(|e| {
                        e.path.starts_with(&row.path)
                            && e.text.as_deref() == Some("Call the supplier")
                    })
                    .unwrap_or_else(|| panic!("{id} at {width}"));
                assert!(
                    shown.rect[3] <= roles::NAME.lh + 1.0,
                    "{id} at {width}: {:?}",
                    shown.rect
                );
                let saved = rt
                    .state
                    .tasks
                    .item(&format!("{MANUAL}/{id}"), 0)
                    .expect("saved task");
                assert_eq!(saved.task, raw);
                assert_eq!(saved.title, raw);
            }
        }
    }

    #[test]
    fn removed_task_panel_actions_never_modify_replacement_task_and_keep_drafts() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = stored_tasks_page(root.path());
        rt.update(|s, _| {
            s.config.features.projects = true;
            s.tasks.projects.projects.push("Alpha".into());
            s.tasks.names.push("Alpha".into());
            assert!(s.open_task(MEETING, 0));
            s.tasks.inputs.title = TextEdit::new("Draft title");
            s.tasks.inputs.due = TextEdit::new("2026-12-20");
            s.tasks.inputs.owner = TextEdit::new("Jordan");
            s.tasks.inputs.project = TextEdit::new("Alpha");
            s.tasks.waiting_input = TextEdit::new("Waiting note");
            s.tasks.subtask_input = TextEdit::new("Subtask note");
            let meeting = &mut s.meetings[0];
            let removed = meeting.summary.todo.remove(0);
            meeting.summary.todo[0].task = removed.task;
            fs::write(
                meeting.folder.join("english-summary.json"),
                serde_json::to_vec(&meeting.summary).unwrap(),
            )
            .unwrap();
            s.rebuild_tasks();
        });
        drain_task_updates(&mut rt, hang_guard);

        rt.update(|s, _| {
            assert!(s.live_panel_task().is_none());
            s.toggle_panel_task();
            assert_eq!(s.tasks.notice.as_deref(), Some(SaveError::Moved.message()));
            assert!(s.tasks.edit_failed);

            s.tasks.notice = None;
            s.tasks.edit_failed = false;
            s.edit_panel_task_v2(core::TaskV2Edit::Status(core::TaskStatus::Review, None));
            assert_eq!(s.tasks.notice.as_deref(), Some(SaveError::Moved.message()));

            s.tasks.notice = None;
            s.tasks.edit_failed = false;
            assert!(!s.set_panel_task_mine(false));
            assert!(!s.commit_owner());
            assert_eq!(s.tasks.inputs.owner.text, "Jordan");

            s.tasks.notice = None;
            s.tasks.edit_failed = false;
            assert!(!s.set_panel_task_due(DueChoice::Clear));
            assert!(!s.commit_due());
            assert_eq!(s.tasks.inputs.due.text, "2026-12-20");

            s.tasks.notice = None;
            s.tasks.edit_failed = false;
            assert!(!s.set_panel_task_project("Alpha"));
            assert!(!s.commit_new_project());
            assert_eq!(s.tasks.inputs.project.text, "Alpha");

            s.tasks.notice = None;
            s.tasks.edit_failed = false;
            s.reset_panel_task();
            assert_eq!(s.tasks.notice.as_deref(), Some(SaveError::Moved.message()));

            s.tasks.notice = None;
            s.tasks.edit_failed = false;
            s.delete_panel_manual();
            assert_eq!(s.tasks.notice.as_deref(), Some(SaveError::Moved.message()));

            s.tasks.notice = None;
            s.tasks.edit_failed = false;
            s.add_panel_subtask();
            assert_eq!(s.tasks.subtask_input.text, "Subtask note");
            assert_eq!(s.tasks.notice.as_deref(), Some(SaveError::Moved.message()));

            s.tasks.notice = None;
            s.tasks.edit_failed = false;
            s.save_waiting();
            assert_eq!(s.tasks.waiting_input.text, "Waiting note");
            assert_eq!(s.tasks.notice.as_deref(), Some(SaveError::Moved.message()));
            assert_eq!(s.tasks.inputs.title.text, "Draft title");
        });
        drain_task_updates(&mut rt, hang_guard);

        assert!(rt.state.store.load(MEETING).unwrap().checked.is_empty());
        let overrides = rt.state.tasks.store.load_overrides().unwrap();
        assert!(!overrides.tasks.contains_key(MEETING));
        assert_eq!(overrides.manual.len(), 1);
    }

    #[test]
    fn moved_and_renamed_task_panel_acts_on_original_task_not_slot_replacement() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = stored_tasks_page(root.path());
        rt.update(|s, _| {
            s.config.features.projects = true;
            s.tasks.projects.projects.push("Alpha".into());
            s.tasks.names.push("Alpha".into());
            assert!(s.open_task(MEETING, 0));
            let meeting = &mut s.meetings[0];
            meeting.summary.todo[0].task = "Renamed samples".into();
            meeting.summary.todo.swap(0, 1);
            fs::write(
                meeting.folder.join("english-summary.json"),
                serde_json::to_vec(&meeting.summary).unwrap(),
            )
            .unwrap();
            s.rebuild_tasks();
        });
        drain_task_updates(&mut rt, hang_guard);

        assert_eq!(rt.state.tasks.panel, Some(Panel::Task((MEETING.into(), 0))));
        assert_eq!(rt.state.live_panel_task().unwrap().stable_id, "first");
        assert_eq!(rt.state.live_panel_task().unwrap().index, 1);

        rt.update(|s, _| {
            assert!(s.set_panel_task_mine(false));
        });
        drain_task_updates(&mut rt, hang_guard);

        rt.update(|s, _| {
            s.toggle_panel_task();
        });
        drain_task_updates(&mut rt, hang_guard);

        let overrides = rt.state.tasks.store.load_overrides().unwrap();
        assert!(
            overrides
                .match_task(MEETING, "neighbor", "Label samples", 0)
                .is_none()
        );
        assert_eq!(
            overrides
                .match_task(MEETING, "first", "Renamed samples", 1)
                .and_then(|o| o.mine),
            Some(false)
        );
        assert!(!rt.state.tasks.item(MEETING, 0).unwrap().done);
        assert!(rt.state.tasks.item(MEETING, 1).unwrap().done);
    }

    #[test]
    fn duplicate_words_with_distinct_stable_ids_never_retarget_panel_after_delete() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = stored_tasks_page(root.path());
        rt.update(|s, _| {
            let meeting = &mut s.meetings[0];
            meeting.summary.todo[1].task = meeting.summary.todo[0].task.clone();
            fs::write(
                meeting.folder.join("english-summary.json"),
                serde_json::to_vec(&meeting.summary).unwrap(),
            )
            .unwrap();
            s.rebuild_tasks();
        });
        drain_task_updates(&mut rt, hang_guard);

        rt.update(|s, _| {
            assert!(s.open_task(MEETING, 0));
            let meeting = &mut s.meetings[0];
            meeting.summary.todo.remove(0);
            fs::write(
                meeting.folder.join("english-summary.json"),
                serde_json::to_vec(&meeting.summary).unwrap(),
            )
            .unwrap();
            s.rebuild_tasks();
        });
        drain_task_updates(&mut rt, hang_guard);

        assert_eq!(
            rt.state.tasks.item(MEETING, 0).unwrap().stable_id,
            "neighbor"
        );
        assert!(rt.state.live_panel_task().is_none());
        rt.update(|s, _| {
            s.toggle_panel_task();
            assert!(!s.set_panel_task_mine(true));
            assert!(!s.set_panel_task_due(DueChoice::Clear));
            s.reset_panel_task();
        });
        drain_task_updates(&mut rt, hang_guard);

        assert!(rt.state.store.load(MEETING).unwrap().checked.is_empty());
        assert!(
            !rt.state
                .tasks
                .store
                .load_overrides()
                .unwrap()
                .tasks
                .contains_key(MEETING)
        );
    }

    fn tap_menu_item(rt: &mut rune::Runtime<State>, label: &str) {
        rt.settle_all();
        rt.frame(0.0);
        let elements = rt.elements();
        let item = elements
            .iter()
            .find(|el| {
                !el.exiting
                    && matches!(el.role, "menuitem" | "menuitemcheckbox")
                    && el.label.as_deref() == Some(label)
                    && el.rect[2] > 0.0
                    && el.rect[3] > 0.0
            })
            .unwrap_or_else(|| panic!("Missing menu item {label}"));
        let (x, y) = (
            item.rect[0] + item.rect[2] / 2.0,
            item.rect[1] + item.rect[3] / 2.0,
        );
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.2);
    }

    fn container_has_text(rt: &rune::Runtime<State>, key: &str, needle: &str) -> bool {
        let container = task_element(rt, key);
        rt.elements().into_iter().any(|el| {
            !el.exiting
                && el.path.starts_with(&container.path)
                && el.text.as_deref() == Some(needle)
        })
    }

    fn assert_not_saved_notice(rt: &rune::Runtime<State>) {
        let notice = rt
            .state
            .tasks
            .notice
            .as_deref()
            .expect("expected failed save notice");
        assert!(
            notice == SaveError::Access.not_saved() || notice == SaveError::Failed.not_saved(),
            "unexpected not-saved notice: {notice:?}"
        );
        assert!(rt.find("tasks-notice-dismiss").is_some());
        assert!(
            rt.elements()
                .into_iter()
                .any(|el| !el.exiting && el.text.as_deref() == Some(notice)),
            "notice not rendered on page: {notice:?}"
        );
        let has_kept = |value: &str| value.to_ascii_lowercase().contains("kept");
        assert!(!has_kept(notice));
        assert!(!rt.state.notice.as_deref().is_some_and(has_kept));
        for el in rt.elements().into_iter().filter(|el| !el.exiting) {
            assert!(
                !el.text.as_deref().is_some_and(has_kept),
                "unexpected kept text: {:?}",
                el.text
            );
            assert!(
                !el.label.as_deref().is_some_and(has_kept),
                "unexpected kept label: {:?}",
                el.label
            );
            assert!(
                !el.help.as_deref().is_some_and(has_kept),
                "unexpected kept help: {:?}",
                el.help
            );
        }
    }

    fn assert_kept_notice(rt: &rune::Runtime<State>) {
        let notice = rt
            .state
            .tasks
            .notice
            .as_deref()
            .expect("expected failed save notice");
        assert!(
            notice == SaveError::Access.message() || notice == SaveError::Failed.message(),
            "unexpected kept notice: {notice:?}"
        );
        assert!(notice.contains("Your changes are kept"));
        assert!(rt.find("tasks-notice-dismiss").is_some());
        assert!(
            rt.elements()
                .into_iter()
                .any(|el| !el.exiting && el.text.as_deref() == Some(notice)),
            "notice not rendered on page: {notice:?}"
        );
    }

    #[test]
    fn failed_picked_task_changes_say_not_saved_and_keep_saved_controls() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = stored_tasks_page(root.path());
        rt.set_viewport((1334.0, 1200.0), 1.0);
        rt.update(|s, _| {
            s.config.features.projects = true;
            s.tasks.projects = s.tasks.store.add_project("Samples").unwrap();
            let meeting = &mut s.meetings[0];
            meeting.summary.todo[0].subtasks = vec![core::Subtask {
                id: "s1".into(),
                title: "Count the samples".into(),
                done: false,
            }];
            fs::write(
                meeting.folder.join("english-summary.json"),
                serde_json::to_vec(&meeting.summary).unwrap(),
            )
            .unwrap();
            s.rebuild_tasks();
        });
        drain_task_updates(&mut rt, hang_guard);

        tap_task_control(&mut rt, &format!("ttask-{MEETING}-id-first"));
        let _lock = block_task_store(root.path(), "task-overrides.json");

        tap_task_control(&mut rt, "task-status");
        tap_menu_item(&mut rt, "Waiting on");
        drain_task_updates(&mut rt, hang_guard);
        assert_not_saved_notice(&rt);
        assert!(container_has_text(&rt, "task-status", "To do"));
        assert_eq!(
            rt.state.tasks.item(MEETING, 0).unwrap().status,
            core::TaskStatus::Todo
        );
        assert!(!rt.state.tasks.edit_failed);
        tap_task_control(&mut rt, "tasks-notice-dismiss");

        tap_task_control(&mut rt, "powner");
        tap_menu_item(&mut rt, "Me");
        drain_task_updates(&mut rt, hang_guard);
        assert_not_saved_notice(&rt);
        assert_eq!(
            task_element(&rt, "powner").label.as_deref(),
            Some("Owner: No owner")
        );
        assert!(rt.state.tasks.item(MEETING, 0).unwrap().mine.is_none());
        assert!(!rt.state.tasks.edit_failed);
        tap_task_control(&mut rt, "tasks-notice-dismiss");

        tap_task_control(&mut rt, "pdue-open");
        tap_task_control(&mut rt, "pdue-today");
        drain_task_updates(&mut rt, hang_guard);
        assert_not_saved_notice(&rt);
        assert!(rt.state.tasks.item(MEETING, 0).unwrap().due.is_none());
        tap_task_control(&mut rt, "pdue-close");
        assert!(container_has_text(&rt, "pdue-open", "No date. Set a date."));
        tap_task_control(&mut rt, "tasks-notice-dismiss");

        tap_task_control(&mut rt, "pproject");
        tap_menu_item(&mut rt, "Samples");
        drain_task_updates(&mut rt, hang_guard);
        assert_not_saved_notice(&rt);
        assert_eq!(
            task_element(&rt, "pproject").label.as_deref(),
            Some("Project: Unsorted")
        );
        assert_eq!(rt.state.tasks.item(MEETING, 0).unwrap().project, UNSORTED);
        tap_task_control(&mut rt, "tasks-notice-dismiss");

        tap_task_control(&mut rt, "panel-sub-s1");
        drain_task_updates(&mut rt, hang_guard);
        assert_not_saved_notice(&rt);
        assert!(!rt.state.tasks.item(MEETING, 0).unwrap().subtasks[0].done);
        let tree = rt.accessibility_tree();
        let sub = tree
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some("Subtask: Count the samples"))
            .expect("missing subtask checkbox");
        assert_eq!(sub.1.toggled(), Some(rune::rune_a11y::Toggled::False));
        tap_task_control(&mut rt, "tasks-notice-dismiss");

        rt.update(|s, _| {
            assert!(s.close_panel());
            s.set_layout(core::TasksLayout::Board);
        });
        rt.frame(0.2);
        let move_key = format!("tmove-{MEETING}-0");
        tap_task_control(&mut rt, &move_key);
        tap_menu_item(&mut rt, "Waiting on");
        drain_task_updates(&mut rt, hang_guard);
        assert_not_saved_notice(&rt);
        assert!(rt.state.tasks.board_live.is_none());
        assert_eq!(
            rt.state.tasks.item(MEETING, 0).unwrap().status,
            core::TaskStatus::Todo
        );
        assert_eq!(
            task_element(&rt, &move_key).label.as_deref(),
            Some("Move task: Collect samples. Now in To do.")
        );
    }

    #[test]
    fn failed_typed_title_and_new_subtask_keep_their_text_and_say_kept() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = stored_tasks_page(root.path());
        rt.set_viewport((1334.0, 1200.0), 1.0);

        tap_task_control(&mut rt, &format!("ttask-{MEETING}-id-first"));
        let _lock = block_task_store(root.path(), "task-overrides.json");

        tap_task_control(&mut rt, "ptitle");
        rt.update(|s, _| s.tasks.inputs.title = TextEdit::new("Gather samples"));
        rt.frame(0.2);
        tap_task_control(&mut rt, "task-text-save");
        drain_task_updates(&mut rt, hang_guard);
        assert_kept_notice(&rt);
        assert_eq!(rt.state.tasks.inputs.title.text, "Gather samples");
        assert!(rt.state.tasks.edit_failed);

        tap_task_control(&mut rt, "task-text-cancel");
        tap_task_control(&mut rt, "tasks-notice-dismiss");

        tap_task_control(&mut rt, "subtask-add-open");
        rt.update(|s, _| s.tasks.subtask_input = TextEdit::new("Count labels"));
        rt.frame(0.2);
        tap_task_control(&mut rt, "subtask-add");
        drain_task_updates(&mut rt, hang_guard);
        assert_kept_notice(&rt);
        assert!(rt.state.tasks.ui.subtask_add);
        assert_eq!(rt.state.tasks.subtask_input.text, "Count labels");
        assert!(rt.state.tasks.item(MEETING, 0).unwrap().subtasks.is_empty());
    }

    fn has_live_key(rt: &rune::Runtime<State>, key: &str) -> bool {
        rt.elements()
            .into_iter()
            .any(|el| !el.exiting && el.key.as_deref() == Some(key))
    }

    fn has_live_text(rt: &rune::Runtime<State>, text: &str) -> bool {
        rt.elements()
            .into_iter()
            .any(|el| !el.exiting && el.text.as_deref() == Some(text))
    }

    fn assert_meeting_not_saved_notice(rt: &rune::Runtime<State>) {
        let notice = rt
            .state
            .notice
            .as_deref()
            .expect("expected failed tick notice");
        assert!(
            notice == SaveError::Access.not_saved() || notice == SaveError::Failed.not_saved(),
            "unexpected not-saved notice: {notice:?}"
        );
        assert!(has_live_key(rt, "notice-dismiss"));
        assert!(
            has_live_text(rt, notice),
            "notice not rendered on meeting page: {notice:?}"
        );
        let has_kept = |value: &str| value.to_ascii_lowercase().contains("kept");
        assert!(!has_kept(notice));
        assert!(!rt.state.tasks.notice.as_deref().is_some_and(has_kept));
        for el in rt.elements().into_iter().filter(|el| !el.exiting) {
            assert!(
                !el.text.as_deref().is_some_and(has_kept),
                "unexpected kept text: {:?}",
                el.text
            );
            assert!(
                !el.label.as_deref().is_some_and(has_kept),
                "unexpected kept label: {:?}",
                el.label
            );
            assert!(
                !el.help.as_deref().is_some_and(has_kept),
                "unexpected kept help: {:?}",
                el.help
            );
        }
    }

    #[test]
    fn failed_meeting_and_manual_ticks_say_not_saved_and_clear_on_retry() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = stored_tasks_page(root.path());
        rt.update(|s, tx| s.open_meeting(MEETING, tx));
        rt.settle_all();
        rt.frame(0.0);

        let tick_lock = block_task_store(root.path(), &format!("{MEETING}.json"));
        rt.update(|s, _| s.toggle_task_at(MEETING, "Collect samples"));
        drain_task_updates(&mut rt, hang_guard);
        assert_meeting_not_saved_notice(&rt);
        assert!(!rt.state.tasks.item(MEETING, 0).unwrap().done);
        assert!(rt.state.store.load(MEETING).unwrap().checked.is_empty());

        fs::remove_dir(tick_lock).unwrap();
        rt.update(|s, _| s.toggle_task_at(MEETING, "Collect samples"));
        drain_task_updates(&mut rt, hang_guard);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.state.notice.is_none());
        assert!(!has_live_key(&rt, "notice-dismiss"));
        assert!(!has_live_key(&rt, "meeting-reading-notice"));
        assert!(rt.state.tasks.item(MEETING, 0).unwrap().done);
        assert!(
            rt.state
                .store
                .load(MEETING)
                .unwrap()
                .checked
                .contains("Collect samples")
        );

        let manual_lock = block_task_store(root.path(), "task-overrides.json");
        rt.update(|s, _| {
            s.publish_edit(Job::ManualTick {
                store: s.tasks.store.clone(),
                id: "handmade".into(),
            });
        });
        drain_task_updates(&mut rt, hang_guard);
        assert_meeting_not_saved_notice(&rt);
        assert!(rt.state.tasks.store.load_overrides().unwrap().manual[0].done);

        fs::remove_dir(manual_lock).unwrap();
        rt.update(|s, _| {
            s.publish_edit(Job::ManualTick {
                store: s.tasks.store.clone(),
                id: "handmade".into(),
            });
        });
        drain_task_updates(&mut rt, hang_guard);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.state.notice.is_none());
        assert!(!has_live_key(&rt, "notice-dismiss"));
        assert!(!has_live_key(&rt, "meeting-reading-notice"));
        assert!(!rt.state.tasks.store.load_overrides().unwrap().manual[0].done);

        let unrelated = "Summary is already running.";
        rt.update(|s, _| s.notice = Some(unrelated.into()));
        rt.frame(0.0);
        rt.update(|s, _| s.toggle_task_at(MEETING, "Collect samples"));
        drain_task_updates(&mut rt, hang_guard);
        assert_eq!(rt.state.notice.as_deref(), Some(unrelated));
        assert!(has_live_text(&rt, unrelated));

        rt.update(|s, _| {
            s.publish_edit(Job::ManualTick {
                store: s.tasks.store.clone(),
                id: "handmade".into(),
            });
        });
        drain_task_updates(&mut rt, hang_guard);
        assert_eq!(rt.state.notice.as_deref(), Some(unrelated));
        assert!(has_live_text(&rt, unrelated));
    }

    #[test]
    fn failed_task_saves_clear_on_success_and_keep_unrelated_notices() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = stored_tasks_page(root.path());
        rt.set_viewport((1334.0, 1200.0), 1.0);

        tap_task_control(&mut rt, &format!("ttask-{MEETING}-id-first"));

        let lock = block_task_store(root.path(), "task-overrides.json");
        tap_task_control(&mut rt, "task-status");
        tap_menu_item(&mut rt, "Waiting on");
        drain_task_updates(&mut rt, hang_guard);
        assert_not_saved_notice(&rt);
        assert_eq!(
            rt.state.tasks.item(MEETING, 0).unwrap().status,
            core::TaskStatus::Todo
        );

        fs::remove_dir(lock).unwrap();
        tap_task_control(&mut rt, "task-status");
        tap_menu_item(&mut rt, "Waiting on");
        drain_task_updates(&mut rt, hang_guard);
        assert!(rt.state.tasks.notice.is_none());
        assert!(!has_live_key(&rt, "tasks-notice-dismiss"));
        assert_eq!(
            rt.state.tasks.item(MEETING, 0).unwrap().status,
            core::TaskStatus::Waiting
        );

        let lock = block_task_store(root.path(), "task-overrides.json");
        tap_task_control(&mut rt, "pdue-open");
        tap_task_control(&mut rt, "pdue-today");
        drain_task_updates(&mut rt, hang_guard);
        assert_not_saved_notice(&rt);
        assert!(rt.state.tasks.item(MEETING, 0).unwrap().due.is_none());
        tap_task_control(&mut rt, "pdue-close");

        fs::remove_dir(lock).unwrap();
        tap_task_control(&mut rt, "task-status");
        tap_menu_item(&mut rt, "In review");
        drain_task_updates(&mut rt, hang_guard);
        assert!(rt.state.tasks.notice.is_none());
        assert!(!has_live_key(&rt, "tasks-notice-dismiss"));
        assert_eq!(
            rt.state.tasks.item(MEETING, 0).unwrap().status,
            core::TaskStatus::Review
        );

        let lock = block_task_store(root.path(), "task-overrides.json");
        tap_task_control(&mut rt, "subtask-add-open");
        rt.update(|s, _| s.tasks.subtask_input = TextEdit::new("Sort labels"));
        rt.frame(0.2);
        tap_task_control(&mut rt, "subtask-add");
        drain_task_updates(&mut rt, hang_guard);
        assert_kept_notice(&rt);

        fs::remove_dir(lock).unwrap();
        tap_task_control(&mut rt, "subtask-add");
        drain_task_updates(&mut rt, hang_guard);
        assert!(rt.state.tasks.notice.is_none());
        assert!(!has_live_key(&rt, "tasks-notice-dismiss"));
        assert_eq!(rt.state.tasks.item(MEETING, 0).unwrap().subtasks.len(), 1);
        assert!(rt.state.tasks.subtask_input.text.is_empty());

        rt.update(|s, _| {
            assert!(s.close_panel());
            s.set_layout(core::TasksLayout::Board);
        });
        rt.frame(0.2);
        let move_key = format!("tmove-{MEETING}-0");

        let lock = block_task_store(root.path(), "task-overrides.json");
        tap_task_control(&mut rt, &move_key);
        tap_menu_item(&mut rt, "To do");
        drain_task_updates(&mut rt, hang_guard);
        assert_not_saved_notice(&rt);
        assert_eq!(
            rt.state.tasks.item(MEETING, 0).unwrap().status,
            core::TaskStatus::Review
        );

        fs::remove_dir(lock).unwrap();
        tap_task_control(&mut rt, &move_key);
        tap_menu_item(&mut rt, "To do");
        drain_task_updates(&mut rt, hang_guard);
        assert!(rt.state.tasks.notice.is_none());
        assert!(!has_live_key(&rt, "tasks-notice-dismiss"));
        assert_eq!(
            rt.state.tasks.item(MEETING, 0).unwrap().status,
            core::TaskStatus::Todo
        );

        let unrelated = "Task already exists. Opening it.";
        rt.update(|s, _| s.tasks.notice = Some(unrelated.into()));
        rt.frame(0.2);

        tap_task_control(&mut rt, &move_key);
        tap_menu_item(&mut rt, "Waiting on");
        drain_task_updates(&mut rt, hang_guard);
        assert_eq!(
            rt.state.tasks.item(MEETING, 0).unwrap().status,
            core::TaskStatus::Waiting
        );
        assert_eq!(rt.state.tasks.notice.as_deref(), Some(unrelated));
        assert!(has_live_text(&rt, unrelated));

        tap_task_control(&mut rt, &format!("ttick-{MEETING}-0"));
        drain_task_updates(&mut rt, hang_guard);
        assert!(rt.state.tasks.item(MEETING, 0).unwrap().done);
        assert_eq!(rt.state.tasks.notice.as_deref(), Some(unrelated));
        assert!(has_live_text(&rt, unrelated));

        rt.update(|s, _| {
            s.edit_task_v2(
                MEETING,
                0,
                core::TaskV2Edit::Status(core::TaskStatus::Todo, None),
            );
        });
        drain_task_updates(&mut rt, hang_guard);
        assert_eq!(
            rt.state.tasks.item(MEETING, 0).unwrap().status,
            core::TaskStatus::Todo
        );
        assert_eq!(rt.state.tasks.notice.as_deref(), Some(unrelated));
        assert!(has_live_text(&rt, unrelated));
    }

    #[test]
    fn creating_unsorted_from_a_task_says_why_it_is_refused() {
        let _scoped = crate::test_paths::scoped();
        for candidate in ["Unsorted", "unsorted", "UNSORTED", "Unsorted!"] {
            let root = tempfile::tempdir().unwrap();
            let mut s = crate::ui::project::tests::state_with_store(root.path());
            s.tasks.ui.new_project = true;
            s.tasks.inputs.project = input_with(candidate);
            let mut rt = rune::Runtime::new(
                s,
                |s: &State, _| {
                    let p = crate::ui::theme::palette(false);
                    let k = crate::ui::theme::kit(&p);
                    project_control(s, &k, None, p, &mut Vec::new())
                },
                (800.0, 400.0),
                rune::Env::default(),
            );
            rt.frame(0.0);

            tap_task_control(&mut rt, "task-project-create");

            assert_eq!(
                rt.state.tasks.notice.as_deref(),
                Some("Unsorted is used for work without a project. Choose another name.")
            );
            assert!(rt.state.tasks.ui.new_project);
            assert_eq!(rt.state.tasks.inputs.project.text, candidate);
            assert!(
                rt.state
                    .tasks
                    .store
                    .load_projects()
                    .unwrap()
                    .projects
                    .is_empty()
            );
        }
    }

    #[test]
    fn renaming_a_project_to_unsorted_is_refused_and_keeps_the_rename_open() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let mut s = crate::ui::project::tests::state_with_store(root.path());
        s.tasks.projects = s.tasks.store.add_project("Apollo").unwrap();
        s.tasks.names = core::project_names(&s.tasks.projects, &[]);

        for candidate in ["Unsorted", "unsorted", "UNSORTED", "Unsorted!"] {
            s.tasks.notice = None;
            s.start_rename("Apollo");
            s.tasks.rename_input = input_with(candidate);

            s.commit_rename();

            assert_eq!(
                s.tasks.notice.as_deref(),
                Some("Unsorted is used for work without a project. Choose another name.")
            );
            assert_eq!(
                s.tasks.rename.as_ref().map(|r| r.from.as_str()),
                Some("Apollo")
            );
            assert_eq!(s.tasks.rename_input.text, candidate);
            let saved = s.tasks.store.load_projects().unwrap();
            assert_eq!(core::project_names(&saved, &[]), ["Apollo"]);
            assert!(saved.aliases.is_empty());
        }

        let alias_root = tempfile::tempdir().unwrap();
        let mut aliased = crate::ui::project::tests::state_with_store(alias_root.path());
        std::fs::write(
            alias_root.path().join("projects.json"),
            br#"{"projects":["Apollo","Ops"],"aliases":{"unsorted":"Ops"}}"#,
        )
        .unwrap();
        aliased.tasks.projects = aliased.tasks.store.load_projects().unwrap();
        aliased.tasks.names = core::project_names(&aliased.tasks.projects, &[]);
        aliased.start_rename("Apollo");
        aliased.tasks.rename_input = input_with("unsorted");

        aliased.commit_rename();

        assert_eq!(
            aliased.tasks.notice.as_deref(),
            Some("Unsorted is used for work without a project. Choose another name.")
        );
        assert!(aliased.project_merge.from.is_none());
        assert!(aliased.project_merge.pending.is_none());
        assert!(aliased.project_merge.preview.is_none());
        assert_eq!(
            aliased.tasks.rename.as_ref().map(|r| r.from.as_str()),
            Some("Apollo")
        );
    }

    #[test]
    fn renaming_a_project_clears_its_refusal_on_cancel_or_valid_save_without_clearing_other_notices()
     {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let device = serde_json::json!({"id": "4".repeat(32), "name": "dev-4"});
        fs::write(root.path().join("device.json"), device.to_string()).unwrap();
        let detect = crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);
        let mut state = State::new_in(
            Some(core::StateStore::new(root.path().to_path_buf())),
            false,
        );
        crate::ui::hex::SKIP_INSTALL_DETECT.set(detect);
        crate::ui::area_scene::wait(&mut state);
        state.hex_open = false;
        state.config.features.projects = true;
        state.config.features.tasks = true;
        state.tasks.notice = None;
        state.tasks.projects = state.tasks.store.add_project("Apollo").unwrap();
        let (overrides, _) = state
            .tasks
            .store
            .add_manual(ManualTask {
                task: "Draft launch brief".into(),
                project: Some("Apollo".into()),
                mine: Some(true),
                added: state.tasks.today.format("%Y-%m-%d").to_string(),
                ..ManualTask::default()
            })
            .unwrap();
        state.tasks.overrides = overrides;
        state.tasks.grouping = core::TaskGrouping::Project;
        state.tasks.layout = core::TasksLayout::List;
        state.tasks.done = DoneFilter::Open;
        state.tasks.who = Who::Everyone;
        state.set_view(View::Tasks);
        crate::ui::area_scene::wait(&mut state);

        let mut rt = rune::Runtime::new(
            state,
            super::super::view,
            (1334.0, 900.0),
            rune::Env::default(),
        );
        rt.settle_all();
        rt.frame(0.0);

        let expected = "Unsorted is used for work without a project. Choose another name.";
        let shows = |rt: &rune::Runtime<State>, text: &str| {
            rt.elements()
                .into_iter()
                .any(|e| !e.exiting && e.text.as_deref() == Some(text))
        };
        let replace_rename = |rt: &mut rune::Runtime<State>, text: &str| {
            tap_task_control(rt, "rename-input");
            rt.update(|s, _| {
                let len = s.tasks.rename_input.text.len();
                s.tasks.rename_input.set_selection(0, len);
            });
            rt.frame(0.0);
            rt.paste(text);
            rt.settle_all();
            rt.frame(0.0);
            assert_eq!(rt.state.tasks.rename_input.text, text);
        };

        tap_task_control(&mut rt, "trename-0");
        replace_rename(&mut rt, "Unsorted");
        tap_task_control(&mut rt, "rename-save");
        assert_eq!(rt.state.tasks.notice.as_deref(), Some(expected));
        assert!(shows(&rt, expected));

        tap_task_control(&mut rt, "rename-cancel");
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.state.tasks.rename.is_none());
        assert_eq!(rt.state.tasks.notice, None);
        assert!(!shows(&rt, expected));

        tap_task_control(&mut rt, "trename-0");
        replace_rename(&mut rt, "Unsorted");
        tap_task_control(&mut rt, "rename-save");
        assert_eq!(rt.state.tasks.notice.as_deref(), Some(expected));
        assert!(shows(&rt, expected));

        replace_rename(&mut rt, "Zeus");
        tap_task_control(&mut rt, "rename-save");
        drain_task_updates(&mut rt, Instant::now() + TASK_UPDATE_HANG_GUARD);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.state.tasks.rename.is_none());
        assert_eq!(rt.state.tasks.notice, None);
        assert!(!shows(&rt, expected));
        let saved = rt.state.tasks.store.load_projects().unwrap();
        assert_eq!(core::project_names(&saved, &[]), ["Zeus"]);

        let other = "Task already exists. Opening it.";
        rt.update(|s, _| s.tasks.notice = Some(other.into()));
        rt.settle_all();
        rt.frame(0.0);

        tap_task_control(&mut rt, "trename-0");
        tap_task_control(&mut rt, "rename-cancel");
        assert_eq!(rt.state.tasks.notice.as_deref(), Some(other));
        assert!(shows(&rt, other));

        tap_task_control(&mut rt, "trename-0");
        replace_rename(&mut rt, "Atlas");
        tap_task_control(&mut rt, "rename-save");
        drain_task_updates(&mut rt, Instant::now() + TASK_UPDATE_HANG_GUARD);
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(rt.state.tasks.notice.as_deref(), Some(other));
        assert!(shows(&rt, other));

        tap_task_control(&mut rt, "trename-0");
        replace_rename(&mut rt, "Unsorted");
        tap_task_control(&mut rt, "rename-save");
        assert_eq!(rt.state.tasks.notice.as_deref(), Some(expected));
        rt.update(|s, _| s.tasks.notice = Some(other.into()));
        rt.settle_all();
        rt.frame(0.0);
        tap_task_control(&mut rt, "rename-cancel");
        assert_eq!(rt.state.tasks.notice.as_deref(), Some(other));
        assert!(shows(&rt, other));
    }

    #[test]
    fn editing_title_or_description_then_clicking_another_task_or_add_saves_and_opens_target() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = stored_tasks_page(root.path());

        tap_task_control(&mut rt, &format!("ttask-{MEETING}-id-first"));
        tap_task_control(&mut rt, "ptitle");
        rt.update(|s, _| {
            s.tasks.inputs.title.text = "Gather samples".into();
            s.tasks.inputs.title.set_caret("Gather samples".len());
        });
        rt.frame(0.2);
        tap_task_control(&mut rt, &format!("ttask-{MEETING}-id-neighbor"));
        drain_task_updates(&mut rt, hang_guard);

        assert_eq!(rt.state.tasks.panel, Some(Panel::Task((MEETING.into(), 1))));
        assert_eq!(rt.state.panel_task().unwrap().stable_id, "neighbor");
        assert!(rt.state.tasks.notice.is_none());
        let overrides = TaskStore::new(root.path().to_path_buf())
            .load_overrides()
            .unwrap();
        let saved = overrides
            .match_task(MEETING, "first", "Collect samples", 0)
            .unwrap();
        assert_eq!(saved.title.as_deref(), Some("Gather samples"));

        tap_task_control(&mut rt, &format!("ttask-{MEETING}-id-first"));
        tap_task_control(&mut rt, "pdescription");
        rt.update(|s, _| {
            s.tasks.inputs.description.text = "Bring the Northwind checklist".into();
            s.tasks
                .inputs
                .description
                .set_caret("Bring the Northwind checklist".len());
        });
        rt.frame(0.2);
        tap_task_control(&mut rt, &format!("ttask-{MEETING}-id-neighbor"));
        drain_task_updates(&mut rt, hang_guard);

        assert_eq!(rt.state.tasks.panel, Some(Panel::Task((MEETING.into(), 1))));
        assert_eq!(rt.state.panel_task().unwrap().stable_id, "neighbor");
        let overrides = TaskStore::new(root.path().to_path_buf())
            .load_overrides()
            .unwrap();
        let saved = overrides
            .match_task(MEETING, "first", "Collect samples", 0)
            .unwrap();
        assert_eq!(
            saved.description.as_deref(),
            Some("Bring the Northwind checklist")
        );

        tap_task_control(&mut rt, &format!("ttask-{MEETING}-id-first"));
        tap_task_control(&mut rt, "ptitle");
        rt.update(|s, _| {
            s.tasks.inputs.title.text = "Confirm Contoso order".into();
            s.tasks
                .inputs
                .title
                .set_caret("Confirm Contoso order".len());
        });
        rt.frame(0.2);
        tap_task_control(&mut rt, "task-add");
        drain_task_updates(&mut rt, hang_guard);

        assert_eq!(rt.state.tasks.panel, Some(Panel::Add));
        assert!(rt.find("add-title").is_some());
        let overrides = TaskStore::new(root.path().to_path_buf())
            .load_overrides()
            .unwrap();
        let saved = overrides
            .match_task(MEETING, "first", "Collect samples", 0)
            .unwrap();
        assert_eq!(saved.title.as_deref(), Some("Confirm Contoso order"));

        tap_task_control(&mut rt, &format!("ttask-{MEETING}-id-first"));
        tap_task_control(&mut rt, "pdescription");
        rt.update(|s, _| {
            s.tasks.inputs.description.text = "Send before Friday".into();
            s.tasks
                .inputs
                .description
                .set_caret("Send before Friday".len());
        });
        rt.frame(0.2);
        tap_task_control(&mut rt, "task-add");
        drain_task_updates(&mut rt, hang_guard);

        assert_eq!(rt.state.tasks.panel, Some(Panel::Add));
        let overrides = TaskStore::new(root.path().to_path_buf())
            .load_overrides()
            .unwrap();
        let saved = overrides
            .match_task(MEETING, "first", "Collect samples", 0)
            .unwrap();
        assert_eq!(saved.description.as_deref(), Some("Send before Friday"));

        tap_task_control(&mut rt, &format!("ttask-{MEETING}-id-first"));
        tap_task_control(&mut rt, "ptitle");
        rt.update(|s, _| {
            s.tasks.inputs.title.text = "   ".into();
            s.tasks.inputs.title.set_caret(3);
        });
        rt.frame(0.2);
        tap_task_control(&mut rt, &format!("ttask-{MEETING}-id-neighbor"));
        assert!(!rt.state.edit_busy);
        assert_eq!(
            rt.state.tasks.ui.error.as_deref(),
            Some("A task needs some text.")
        );
        assert_eq!(rt.state.tasks.panel, Some(Panel::Task((MEETING.into(), 0))));
        assert!(!rt.state.tasks.has_pending_open());

        tap_task_control(&mut rt, "task-add");
        assert!(!rt.state.edit_busy);
        assert_eq!(
            rt.state.tasks.ui.error.as_deref(),
            Some("A task needs some text.")
        );
        assert_eq!(rt.state.tasks.panel, Some(Panel::Task((MEETING.into(), 0))));
        assert!(!rt.state.tasks.has_pending_open());
    }

    fn page_with_open_task(root: &Path, edit: fn(&mut State)) -> (rune::Runtime<State>, Instant) {
        crate::ui::window::reset_close_accepted();
        let (mut rt, hang_guard) = stored_tasks_page(root);
        rt.poll = Some(crate::ui::poll);
        tap_task_control(&mut rt, &format!("ttask-{MEETING}-id-first"));
        rt.update(|s, _| edit(s));
        rt.frame(0.2);
        (rt, hang_guard)
    }

    fn close_app(rt: &mut rune::Runtime<State>, hang_guard: Instant) -> bool {
        rt.update(|s, tx| {
            crate::ui::window::request_close(s, tx);
        });
        drain_task_updates(rt, hang_guard);
        rt.frame(0.2);
        let closed = crate::ui::window::close_accepted();
        crate::ui::window::reset_close_accepted();
        closed
    }

    fn saved_task_text(root: &Path) -> (Option<String>, Option<String>) {
        TaskStore::new(root.to_path_buf())
            .load_overrides()
            .unwrap()
            .match_task(MEETING, "first", "Collect samples", 0)
            .map(|saved| (saved.title.clone(), saved.description.clone()))
            .unwrap_or_default()
    }

    #[test]
    fn closing_the_app_from_tasks_saves_an_edited_title() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = page_with_open_task(root.path(), |s| {
            s.tasks.inputs.title = TextEdit::new("Collect Northwind samples");
        });

        assert!(close_app(&mut rt, hang_guard));
        assert_eq!(
            saved_task_text(root.path()).0.as_deref(),
            Some("Collect Northwind samples")
        );
    }

    #[test]
    fn closing_the_app_from_tasks_saves_a_typed_description() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = page_with_open_task(root.path(), |s| {
            s.tasks.inputs.description = TextEdit::new("Contoso needs them by Friday");
        });

        assert!(close_app(&mut rt, hang_guard));
        assert_eq!(
            saved_task_text(root.path()),
            (None, Some("Contoso needs them by Friday".into()))
        );
    }

    #[test]
    fn closing_the_app_from_home_saves_the_task_left_open() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = page_with_open_task(root.path(), |s| {
            s.tasks.inputs.title = TextEdit::new("Collect Fabrikam samples");
            s.go_home();
        });

        assert!(close_app(&mut rt, hang_guard));
        assert_eq!(rt.state.view, View::Home);
        assert_eq!(
            saved_task_text(root.path()).0.as_deref(),
            Some("Collect Fabrikam samples")
        );
    }

    #[test]
    fn a_failed_save_keeps_the_app_open_on_the_task_until_a_later_close_saves_it() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = page_with_open_task(root.path(), |s| {
            s.tasks.inputs.title = TextEdit::new("Collect Northwind samples");
            s.go_home();
        });
        let lock = block_task_store(root.path(), "task-overrides.json");

        assert!(!close_app(&mut rt, hang_guard));
        assert_eq!(rt.state.view, View::Tasks);
        assert_eq!(rt.state.tasks.panel, Some(Panel::Task((MEETING.into(), 0))));
        assert_eq!(
            rt.state.tasks.inputs.title.text,
            "Collect Northwind samples"
        );
        assert_kept_notice(&rt);

        fs::remove_dir(lock).unwrap();
        assert!(close_app(&mut rt, hang_guard));
        assert_eq!(
            saved_task_text(root.path()).0.as_deref(),
            Some("Collect Northwind samples")
        );
    }

    #[test]
    fn closing_the_app_with_an_empty_title_opens_the_task_and_says_why() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = page_with_open_task(root.path(), |s| {
            s.tasks.inputs.title = TextEdit::new("  ");
            s.go_home();
        });

        assert!(!close_app(&mut rt, hang_guard));
        assert_eq!(rt.state.view, View::Tasks);
        assert_eq!(
            rt.state.tasks.ui.error.as_deref(),
            Some("A task needs some text.")
        );
        assert_eq!(saved_task_text(root.path()), (None, None));
    }

    #[test]
    fn closing_the_app_never_adds_a_task_the_user_did_not_confirm() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = page_with_open_task(root.path(), |s| {
            s.open_add();
            s.tasks.inputs.title = TextEdit::new("Call Contoso");
        });

        assert!(!close_app(&mut rt, hang_guard));
        tap_live_control(&mut rt, "add-close-discard");
        assert!(crate::ui::window::close_accepted());
        crate::ui::window::reset_close_accepted();
        let saved = TaskStore::new(root.path().to_path_buf())
            .load_overrides()
            .unwrap();
        assert_eq!(saved.manual.len(), 1);
    }

    fn ready_to_install(root: &Path, edit: fn(&mut State)) -> (rune::Runtime<State>, Instant) {
        crate::ui::hex::SKIP_INSTALL_DETECT.set(true);
        let (mut rt, hang_guard) = page_with_open_task(root, edit);
        rt.update(|s, _| s.updates.status.phase = sidenote::updates::Phase::Ready);
        assert_eq!(rt.state.install_blocker(), None);
        (rt, hang_guard)
    }

    /// Installs with a stand-in installer. True once that installer ran.
    fn install_app(rt: &mut rune::Runtime<State>, hang_guard: Instant) -> bool {
        let (started, installer) = std::sync::mpsc::channel();
        rt.update(|s, _| {
            let _ = s.install_update_with(move |_| {
                let _ = started.send(());
                Err("Stand-in installer".into())
            });
        });
        drain_task_updates(rt, hang_guard);
        rt.frame(0.2);
        installer
            .recv_timeout(hang_guard.saturating_duration_since(Instant::now()))
            .is_ok()
    }

    /// Asks as the startup update does.
    fn ask_to_install(rt: &mut rune::Runtime<State>) -> std::sync::mpsc::Receiver<bool> {
        let (answer, admitted) = std::sync::mpsc::channel();
        rt.update(|s, _| s.apply_event(crate::ui::Event::InstallAsked(answer)));
        admitted
    }

    #[test]
    fn installing_an_update_saves_an_edited_title_first() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = ready_to_install(root.path(), |s| {
            s.tasks.inputs.title = TextEdit::new("Collect Northwind samples");
        });
        let saved_at = root.path().to_path_buf();
        let (seen, title) = std::sync::mpsc::channel();

        rt.update(|s, _| {
            let attempt = s.install_update_with(move |_| {
                let _ = seen.send(saved_task_text(&saved_at).0);
                Err("Stand-in installer".into())
            });
            assert!(attempt.is_none(), "the install did not wait for the save");
        });
        drain_task_updates(&mut rt, hang_guard);
        rt.frame(0.2);

        let wait = hang_guard.saturating_duration_since(Instant::now());
        assert_eq!(
            title.recv_timeout(wait).unwrap().as_deref(),
            Some("Collect Northwind samples")
        );
        assert!(!crate::ui::window::close_accepted());
    }

    #[test]
    fn a_failed_save_stops_the_install_and_shows_the_kept_draft() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = ready_to_install(root.path(), |s| {
            s.tasks.inputs.title = TextEdit::new("Collect Northwind samples");
            s.go_home();
        });
        let lock = block_task_store(root.path(), "task-overrides.json");

        assert!(!install_app(&mut rt, hang_guard));
        assert!(!rt.state.updates.applying);
        assert_eq!(rt.state.view, View::Tasks);
        assert_eq!(
            rt.state.tasks.inputs.title.text,
            "Collect Northwind samples"
        );
        assert_kept_notice(&rt);

        fs::remove_dir(lock).unwrap();
        assert!(install_app(&mut rt, hang_guard));
        assert_eq!(
            saved_task_text(root.path()).0.as_deref(),
            Some("Collect Northwind samples")
        );
    }

    #[test]
    fn an_empty_title_stops_the_install_and_says_why() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = ready_to_install(root.path(), |s| {
            s.tasks.inputs.title = TextEdit::new("  ");
            s.go_home();
        });

        assert!(!install_app(&mut rt, hang_guard));
        assert_eq!(rt.state.view, View::Tasks);
        assert_eq!(
            rt.state.tasks.ui.error.as_deref(),
            Some("A task needs some text.")
        );
    }

    #[test]
    fn an_install_that_is_no_longer_ready_after_the_save_does_not_start() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = ready_to_install(root.path(), |s| {
            s.tasks.inputs.title = TextEdit::new("Collect Northwind samples");
        });
        let (started, installer) = std::sync::mpsc::channel();
        rt.update(|s, _| {
            let _ = s.install_update_with(move |_| {
                let _ = started.send(());
                Err("Stand-in installer".into())
            });
            s.updates.status.phase = sidenote::updates::Phase::Checking;
        });
        drain_task_updates(&mut rt, hang_guard);
        rt.frame(0.2);

        assert!(installer.recv().is_err());
        assert!(!rt.state.updates.applying);
        assert_eq!(
            saved_task_text(root.path()).0.as_deref(),
            Some("Collect Northwind samples")
        );
    }

    #[test]
    fn an_automatic_install_saves_the_open_task_then_goes_ahead() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = ready_to_install(root.path(), |s| {
            s.tasks.inputs.title = TextEdit::new("Collect Contoso samples");
            s.go_home();
        });

        let admitted = ask_to_install(&mut rt);
        drain_task_updates(&mut rt, hang_guard);
        rt.frame(0.2);
        assert_eq!(admitted.try_recv(), Ok(true));
        assert!(rt.state.updates.applying);
        assert_eq!(rt.state.view, View::Home);
        assert_eq!(
            saved_task_text(root.path()).0.as_deref(),
            Some("Collect Contoso samples")
        );
    }

    #[test]
    fn an_automatic_install_waits_for_a_draft_it_cannot_save_and_leaves_the_page_alone() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = ready_to_install(root.path(), |s| {
            s.tasks.inputs.title = TextEdit::new("  ");
            s.go_home();
        });
        assert_eq!(ask_to_install(&mut rt).try_recv(), Ok(false));
        assert_eq!(rt.state.view, View::Home);
        assert_eq!(rt.state.tasks.ui.error, None);

        rt.update(|s, _| s.tasks.inputs.title = TextEdit::new("Collect Fabrikam samples"));
        block_task_store(root.path(), "task-overrides.json");
        let admitted = ask_to_install(&mut rt);
        drain_task_updates(&mut rt, hang_guard);
        rt.frame(0.2);
        assert!(admitted.try_recv().is_err());
        assert!(rt.state.tasks.closing.is_none());
        assert!(!rt.state.updates.applying);
        assert_eq!(rt.state.view, View::Home);
        assert_eq!(rt.state.tasks.inputs.title.text, "Collect Fabrikam samples");
    }

    const NOTES_DRAFT: &str = "Ask Northwind about the pallets";

    fn type_personal_notes(rt: &mut rune::Runtime<State>, root: &Path) {
        let folder = root.join(MEETING);
        rt.update(|s, _| {
            s.personal =
                crate::ui::meeting::personal::Editor::unsaved_for_test(folder, NOTES_DRAFT);
        });
        rt.frame(0.2);
    }

    /// Asks for an install. The receiver gets a message once the stand-in installer runs and
    /// disconnects once the install is dropped.
    fn start_install(rt: &mut rune::Runtime<State>) -> std::sync::mpsc::Receiver<()> {
        let (started, installer) = std::sync::mpsc::channel();
        rt.update(|s, _| {
            let _ = s.install_update_with(move |_| {
                let _ = started.send(());
                Err("Stand-in installer".into())
            });
        });
        rt.frame(0.2);
        installer
    }

    fn answer_prompt(rt: &mut rune::Runtime<State>, key: &str) {
        rt.settle_all();
        rt.frame(0.0);
        tap_task_control(rt, key);
    }

    fn installed(installer: &std::sync::mpsc::Receiver<()>, hang_guard: Instant) -> bool {
        use std::sync::mpsc::RecvTimeoutError;
        match installer.recv_timeout(hang_guard.saturating_duration_since(Instant::now())) {
            Ok(()) => true,
            Err(RecvTimeoutError::Disconnected) => false,
            Err(RecvTimeoutError::Timeout) => panic!("the install is still waiting"),
        }
    }

    #[test]
    fn installing_asks_about_personal_notes_and_discard_goes_on_to_install() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = ready_to_install(root.path(), |_| {});
        type_personal_notes(&mut rt, root.path());

        let installer = start_install(&mut rt);
        assert!(rt.state.personal.asking_to_quit());
        assert!(!rt.state.updates.applying);
        assert!(installer.try_recv().is_err());
        assert_eq!(rt.state.personal.draft_for_test(), NOTES_DRAFT);

        rt.update(|s, _| s.edit_busy = true);
        answer_prompt(&mut rt, "personal-discard");
        assert!(!rt.state.updates.applying, "another save is still running");
        rt.update(|s, _| s.edit_busy = false);
        rt.frame(0.2);

        assert!(installed(&installer, hang_guard));
        assert!(!crate::ui::window::close_accepted());
    }

    #[test]
    fn keep_editing_cancels_the_install_and_a_later_close_only_closes() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = ready_to_install(root.path(), |_| {});
        type_personal_notes(&mut rt, root.path());

        let installer = start_install(&mut rt);
        answer_prompt(&mut rt, "personal-keep");
        assert!(!installed(&installer, hang_guard));
        assert_eq!(rt.state.personal.draft_for_test(), NOTES_DRAFT);

        let installer = start_install(&mut rt);
        assert!(!close_app(&mut rt, hang_guard));
        assert!(!installed(&installer, hang_guard));
        answer_prompt(&mut rt, "personal-discard");
        assert!(crate::ui::window::close_accepted());
        assert!(!rt.state.updates.applying);
        crate::ui::window::reset_close_accepted();
    }

    #[test]
    fn installing_does_not_start_while_personal_notes_are_saving() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = ready_to_install(root.path(), |_| {});
        type_personal_notes(&mut rt, root.path());
        rt.update(|s, _| s.personal.busy = true);

        let installer = start_install(&mut rt);
        assert!(!installed(&installer, hang_guard));
        assert!(!rt.state.personal.asking_to_quit());
        assert!(!rt.state.updates.applying);
        assert_eq!(rt.state.personal.draft_for_test(), NOTES_DRAFT);
    }

    #[test]
    fn an_automatic_install_waits_for_unsaved_personal_notes() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, _) = ready_to_install(root.path(), |_| {});
        type_personal_notes(&mut rt, root.path());
        rt.update(|s, _| s.go_home());

        for saving in [false, true] {
            rt.update(|s, _| s.personal.busy = saving);
            assert_eq!(ask_to_install(&mut rt).try_recv(), Ok(false));
            assert!(!rt.state.personal.asking_to_quit());
            assert!(!rt.state.updates.applying);
            assert_eq!(rt.state.view, View::Home);
            assert_eq!(rt.state.personal.draft_for_test(), NOTES_DRAFT);
        }
    }

    /// Fills in the add form as a user does.
    fn type_new_task(rt: &mut rune::Runtime<State>) {
        rt.on_key = Some(super::super::on_key);
        rt.update(|s, _| s.config.features.projects = true);
        tap_live_control(rt, "task-add");
        tap_live_control(rt, "add-title");
        rt.paste("Call Contoso");
        tap_live_control(rt, "add-due-tomorrow");
        tap_live_control(rt, "add-owner");
        tap_menu_item(rt, "Someone else...");
        tap_live_control(rt, "add-owner");
        rt.paste("Fabrikam");
        tap_live_control(rt, "add-project");
        tap_menu_item(rt, "New project...");
        tap_live_control(rt, "add-project-new");
        rt.paste("Northwind");
        rt.settle_all();
        rt.frame(0.0);
        assert_new_task_kept(rt);
    }

    fn assert_new_task_kept(rt: &rune::Runtime<State>) {
        let t = &rt.state.tasks;
        assert_eq!(t.panel, Some(Panel::Add));
        assert_eq!(t.inputs.title.text, "Call Contoso");
        assert_eq!(t.inputs.due.text, due_text(t.today.succ_opt().unwrap()));
        assert_eq!(t.inputs.owner.text, "Fabrikam");
        assert_eq!(t.inputs.project.text, "Northwind");
        assert!(t.ui.owner_edit && t.ui.new_project);
        assert_eq!(t.overrides.manual.len(), 1);
    }

    fn new_task_prompt_shown(rt: &mut rune::Runtime<State>) -> bool {
        rt.settle_all();
        rt.frame(0.0);
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("add-close-dialog"))
    }

    #[test]
    fn closing_the_app_asks_about_a_half_typed_new_task() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = page_with_open_task(root.path(), |_| {});
        type_new_task(&mut rt);

        for from_home in [false, true] {
            if from_home {
                rt.update(|s, _| s.go_home());
                rt.frame(0.2);
            }
            assert!(!close_app(&mut rt, hang_guard));
            assert!(new_task_prompt_shown(&mut rt));
            assert_eq!(rt.state.view, View::Tasks);
            rt.key(Key::Text("n".into()).into());
            assert_new_task_kept(&rt);

            if from_home {
                rt.key(Key::Escape.into());
            } else {
                tap_live_control(&mut rt, "add-close-keep");
            }
            assert!(!new_task_prompt_shown(&mut rt));
            assert!(!crate::ui::window::close_accepted());
            assert_new_task_kept(&rt);
        }

        assert!(!close_app(&mut rt, hang_guard));
        tap_live_control(&mut rt, "add-close-discard");
        assert!(crate::ui::window::close_accepted());
        crate::ui::window::reset_close_accepted();
        assert_eq!(rt.state.tasks.panel, None);
        let saved = TaskStore::new(root.path().to_path_buf())
            .load_overrides()
            .unwrap();
        assert_eq!(saved.manual.len(), 1);
    }

    #[test]
    fn the_new_task_prompt_fits_a_narrow_window() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = page_with_open_task(root.path(), |_| {});
        type_new_task(&mut rt);
        rt.set_viewport((480.0, 800.0), 1.0);
        rt.frame(0.0);

        assert!(!close_app(&mut rt, hang_guard));
        assert!(new_task_prompt_shown(&mut rt));
        for key in ["add-close-dialog", "add-close-keep", "add-close-discard"] {
            let [x, y, w, h] = task_element(&rt, key).rect;
            assert!(x >= 0.0 && y >= 0.0, "{key}");
            assert!(x + w <= 480.0 && y + h <= 800.0, "{key}");
        }
        tap_live_control(&mut rt, "add-close-keep");
        assert_new_task_kept(&rt);
    }

    #[test]
    fn closing_the_app_asks_only_about_what_the_user_put_in_the_add_form() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = page_with_open_task(root.path(), |_| {});
        rt.update(|s, _| {
            s.tasks.grouping = TaskGrouping::Project;
            for task in &mut s.tasks.items {
                task.project = "Northwind".into();
            }
            s.open_add();
        });
        rt.frame(0.2);
        assert_eq!(rt.state.tasks.add_project.as_deref(), Some("Northwind"));

        let edits: [fn(&mut TasksState); 5] = [
            |t| t.inputs.title = TextEdit::new("Call Contoso"),
            |t| t.inputs.due = TextEdit::new("friday"),
            |t| t.inputs.owner = TextEdit::new("Fabrikam"),
            |t| t.inputs.project = TextEdit::new("Contoso"),
            |t| t.add_project = None,
        ];
        for (index, edit) in edits.into_iter().enumerate() {
            rt.update(|s, _| edit(&mut s.tasks));
            assert!(!close_app(&mut rt, hang_guard), "edit {index}");
            tap_live_control(&mut rt, "add-close-keep");
            rt.update(|s, _| {
                s.tasks.inputs = PanelInputs::default();
                s.tasks.add_project = Some("Northwind".into());
            });
        }
        assert!(close_app(&mut rt, hang_guard));
        assert_eq!(rt.state.tasks.panel, Some(Panel::Add));
    }

    #[test]
    fn installing_asks_about_a_half_typed_new_task() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = ready_to_install(root.path(), |_| {});
        type_new_task(&mut rt);

        let installer = start_install(&mut rt);
        assert!(new_task_prompt_shown(&mut rt));
        assert!(installer.try_recv().is_err());
        assert!(!rt.state.updates.applying);
        tap_live_control(&mut rt, "add-close-keep");
        assert!(!installed(&installer, hang_guard));
        assert_new_task_kept(&rt);

        let installer = start_install(&mut rt);
        tap_live_control(&mut rt, "add-close-discard");
        assert!(installed(&installer, hang_guard));
        assert_eq!(rt.state.tasks.panel, None);
        assert_eq!(rt.state.tasks.overrides.manual.len(), 1);
        assert!(!crate::ui::window::close_accepted());
    }

    #[test]
    fn a_close_replaces_an_install_waiting_on_a_new_task() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = ready_to_install(root.path(), |_| {});
        type_new_task(&mut rt);

        let installer = start_install(&mut rt);
        assert!(!close_app(&mut rt, hang_guard));
        assert!(!installed(&installer, hang_guard));
        tap_live_control(&mut rt, "add-close-discard");
        assert!(crate::ui::window::close_accepted());
        crate::ui::window::reset_close_accepted();
        assert!(!rt.state.updates.applying);
    }

    #[test]
    fn closing_the_add_form_drops_its_prompt_and_the_waiting_install() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = ready_to_install(root.path(), |_| {});
        type_new_task(&mut rt);

        let installer = start_install(&mut rt);
        assert!(new_task_prompt_shown(&mut rt));
        rt.update(|s, _| assert!(s.close_panel()));
        rt.frame(0.2);
        assert!(!installed(&installer, hang_guard));
        assert!(!new_task_prompt_shown(&mut rt));
        assert!(!rt.state.tasks.add_asking);
        assert!(!rt.state.updates.applying);
        assert!(!crate::ui::window::close_accepted());
    }

    #[test]
    fn an_automatic_install_waits_for_a_half_typed_new_task() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, _) = ready_to_install(root.path(), |_| {});
        type_new_task(&mut rt);
        rt.update(|s, _| s.go_home());

        assert_eq!(ask_to_install(&mut rt).try_recv(), Ok(false));
        assert!(!new_task_prompt_shown(&mut rt));
        assert_eq!(rt.state.view, View::Home);
        assert!(!rt.state.updates.applying);
        assert_new_task_kept(&rt);
    }

    #[test]
    fn the_add_form_cannot_be_typed_in_while_an_update_installs() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, _) = ready_to_install(root.path(), |_| {});
        type_new_task(&mut rt);
        rt.update(|s, _| s.updates.applying = true);

        for key in ["add-title", "add-due", "add-owner", "add-project-new"] {
            tap_live_control(&mut rt, key);
            rt.paste("later");
            rt.frame(0.0);
        }
        assert_new_task_kept(&rt);
    }

    fn neighbor_row() -> String {
        format!("ttask-{MEETING}-id-neighbor")
    }

    fn assert_neighbor_open(rt: &rune::Runtime<State>) {
        let t = &rt.state.tasks;
        assert_eq!(t.panel, Some(Panel::Task((MEETING.into(), 1))));
        assert_eq!(rt.state.panel_task().unwrap().stable_id, "neighbor");
        assert_eq!(t.overrides.manual.len(), 1);
        assert!(!t.add_asking && !t.has_pending_open());
    }

    #[test]
    fn clicking_another_task_asks_about_a_half_typed_new_task() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = page_with_open_task(root.path(), |_| {});
        type_new_task(&mut rt);

        for escape in [false, true] {
            tap_live_control(&mut rt, &neighbor_row());
            assert!(new_task_prompt_shown(&mut rt));
            assert_new_task_kept(&rt);
            if escape {
                rt.key(Key::Escape.into());
            } else {
                tap_live_control(&mut rt, "add-close-keep");
            }
            assert!(!new_task_prompt_shown(&mut rt));
            assert!(!rt.state.tasks.has_pending_open());
            assert_new_task_kept(&rt);
        }

        tap_live_control(&mut rt, &neighbor_row());
        tap_live_control(&mut rt, "add-close-discard");
        drain_task_updates(&mut rt, hang_guard);
        assert!(!new_task_prompt_shown(&mut rt));
        assert_neighbor_open(&rt);

        tap_live_control(&mut rt, "task-add");
        assert_eq!(rt.state.tasks.panel, Some(Panel::Add));
        assert!(!rt.state.new_task_typed());
    }

    #[test]
    fn discarding_a_new_task_opens_nothing_when_the_clicked_task_is_gone() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, _) = page_with_open_task(root.path(), |_| {});
        type_new_task(&mut rt);
        tap_live_control(&mut rt, &neighbor_row());
        rt.update(|s, _| {
            s.tasks.all.retain(|t| t.stable_id != "neighbor");
            s.tasks.items.retain(|t| t.stable_id != "neighbor");
            s.tasks.items_changed();
        });

        tap_live_control(&mut rt, "add-close-discard");
        assert_eq!(rt.state.tasks.panel, None);
        assert!(!rt.state.tasks.has_pending_open());
        assert!(!new_task_prompt_shown(&mut rt));
    }

    #[test]
    fn add_task_and_n_return_to_a_half_typed_new_task() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, _) = page_with_open_task(root.path(), |_| {});
        type_new_task(&mut rt);

        for key in [false, true] {
            if key {
                rt.update(|_, tx| tx.blur());
                rt.frame(0.2);
                assert!(!rt.state.tasks.typing());
                rt.key(Key::Text("n".into()).into());
                rt.frame(0.2);
            } else {
                tap_live_control(&mut rt, "task-add");
            }
            assert!(!new_task_prompt_shown(&mut rt));
            assert!(rt.state.tasks.inputs.title.focused);
            assert_new_task_kept(&rt);
        }

        rt.update(|s, _| {
            s.go_home();
            s.open_add();
        });
        assert_eq!(rt.state.view, View::Tasks);
        assert_new_task_kept(&rt);
    }

    #[test]
    fn an_empty_add_form_is_replaced_without_asking() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, _) = page_with_open_task(root.path(), |_| {});
        tap_live_control(&mut rt, "task-add");
        assert_eq!(rt.state.tasks.panel, Some(Panel::Add));

        tap_live_control(&mut rt, &neighbor_row());
        assert!(!new_task_prompt_shown(&mut rt));
        assert_neighbor_open(&rt);
    }

    #[test]
    fn opening_a_task_just_added_never_asks() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = add_form_from_keyboard(root.path());
        let row = save_added_task(&mut rt);
        show_added_task(&mut rt, hang_guard);

        press_key(&mut rt, Key::Enter);
        assert!(!new_task_prompt_shown(&mut rt));
        assert_eq!(rt.state.tasks.panel, Some(Panel::Task(row)));
    }

    #[test]
    fn opening_a_task_from_home_shows_the_kept_new_task_and_asks() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = page_with_open_task(root.path(), |_| {});
        type_new_task(&mut rt);
        rt.update(|s, _| {
            s.go_home();
            assert!(!s.open_task(MEETING, 1));
        });
        drain_task_updates(&mut rt, hang_guard);

        assert_eq!(rt.state.view, View::Tasks);
        assert!(new_task_prompt_shown(&mut rt));
        assert_new_task_kept(&rt);
        tap_live_control(&mut rt, "add-close-discard");
        drain_task_updates(&mut rt, hang_guard);
        assert_neighbor_open(&rt);
    }

    #[test]
    fn the_last_of_a_close_an_install_and_an_open_wins() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = ready_to_install(root.path(), |_| {});
        type_new_task(&mut rt);

        let installer = start_install(&mut rt);
        rt.update(|s, _| assert!(!s.open_task(MEETING, 1)));
        assert!(!installed(&installer, hang_guard));
        assert_eq!(ask_to_install(&mut rt).try_recv(), Ok(false));
        tap_live_control(&mut rt, "add-close-keep");
        assert!(!rt.state.tasks.has_pending_open());
        assert_new_task_kept(&rt);

        tap_live_control(&mut rt, &neighbor_row());
        assert!(!close_app(&mut rt, hang_guard));
        assert!(!rt.state.tasks.has_pending_open());
        assert!(new_task_prompt_shown(&mut rt));
        tap_live_control(&mut rt, "add-close-discard");
        assert!(crate::ui::window::close_accepted());
        crate::ui::window::reset_close_accepted();
        assert_eq!(rt.state.tasks.panel, None);
        assert!(!rt.state.updates.applying);
    }

    #[test]
    fn hiding_old_tasks_or_opening_a_meeting_keeps_a_half_typed_new_task() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = page_with_open_task(root.path(), |_| {});
        type_new_task(&mut rt);

        rt.update(|s, _| s.set_cutoff_days(Some(7)));
        drain_task_updates(&mut rt, hang_guard);
        assert_new_task_kept(&rt);
        rt.update(|s, tx| s.open_meeting(MEETING, tx));
        assert_eq!(rt.state.view, View::Meetings);
        assert_new_task_kept(&rt);
    }

    #[test]
    fn failed_save_on_click_away_keeps_draft_and_never_opens_later_by_surprise() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = stored_tasks_page(root.path());

        tap_task_control(&mut rt, &format!("ttask-{MEETING}-id-first"));
        let lock = block_task_store(root.path(), "task-overrides.json");
        tap_task_control(&mut rt, "ptitle");
        rt.update(|s, _| {
            s.tasks.inputs.title.text = "Gather samples".into();
            s.tasks.inputs.title.set_caret("Gather samples".len());
        });
        rt.frame(0.2);

        tap_task_control(&mut rt, &format!("ttask-{MEETING}-id-neighbor"));
        drain_task_updates(&mut rt, hang_guard);

        assert_eq!(rt.state.tasks.panel, Some(Panel::Task((MEETING.into(), 0))));
        assert_eq!(rt.state.tasks.inputs.title.text, "Gather samples");
        assert!(rt.state.tasks.edit_failed);
        assert_kept_notice(&rt);
        assert!(!rt.state.tasks.has_pending_open());
        assert!(rt.state.areas.open_task_after_refresh.is_none());

        fs::remove_dir(lock).unwrap();
        tap_task_control(&mut rt, "task-text-save");
        drain_task_updates(&mut rt, hang_guard);

        assert_eq!(rt.state.tasks.panel, Some(Panel::Task((MEETING.into(), 0))));
        assert!(!rt.state.tasks.edit_failed);
        assert!(rt.state.tasks.notice.is_none());
        let overrides = TaskStore::new(root.path().to_path_buf())
            .load_overrides()
            .unwrap();
        let saved = overrides
            .match_task(MEETING, "first", "Collect samples", 0)
            .unwrap();
        assert_eq!(saved.title.as_deref(), Some("Gather samples"));
    }

    #[test]
    fn clicks_during_save_use_last_click_and_close_or_leave_drops_pending_open() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = stored_tasks_page(root.path());

        tap_task_control(&mut rt, &format!("ttask-{MEETING}-id-first"));
        tap_task_control(&mut rt, "ptitle");
        rt.update(|s, _| {
            s.tasks.inputs.title.text = "Gather samples".into();
            s.tasks.inputs.title.set_caret("Gather samples".len());
        });
        rt.frame(0.2);
        tap_task_control(&mut rt, &format!("ttask-{MEETING}-id-neighbor"));
        assert!(rt.state.edit_busy);
        assert!(rt.state.tasks.title_saving);
        tap_task_control(&mut rt, "ttask-manual/handmade-0");
        assert!(rt.state.tasks.notice.is_none());
        drain_task_updates(&mut rt, hang_guard);

        assert_eq!(
            rt.state.tasks.panel,
            Some(Panel::Task((MANUAL_ROW.into(), 0)))
        );
        let overrides = TaskStore::new(root.path().to_path_buf())
            .load_overrides()
            .unwrap();
        let saved = overrides
            .match_task(MEETING, "first", "Collect samples", 0)
            .unwrap();
        assert_eq!(saved.title.as_deref(), Some("Gather samples"));

        tap_task_control(&mut rt, &format!("ttask-{MEETING}-id-first"));
        tap_task_control(&mut rt, "ptitle");
        rt.update(|s, _| {
            s.tasks.inputs.title.text = "Review Northwind quote".into();
            s.tasks
                .inputs
                .title
                .set_caret("Review Northwind quote".len());
        });
        rt.frame(0.2);
        tap_task_control(&mut rt, &format!("ttask-{MEETING}-id-neighbor"));
        assert!(rt.state.tasks.title_saving);
        tap_task_control(&mut rt, "task-add");
        assert!(rt.state.tasks.notice.is_none());
        drain_task_updates(&mut rt, hang_guard);

        assert_eq!(rt.state.tasks.panel, Some(Panel::Add));
        let overrides = TaskStore::new(root.path().to_path_buf())
            .load_overrides()
            .unwrap();
        let saved = overrides
            .match_task(MEETING, "first", "Collect samples", 0)
            .unwrap();
        assert_eq!(saved.title.as_deref(), Some("Review Northwind quote"));

        tap_task_control(&mut rt, &format!("ttask-{MEETING}-id-first"));
        tap_task_control(&mut rt, "ptitle");
        rt.update(|s, _| {
            s.tasks.inputs.title.text = "Check Contoso shipment".into();
            s.tasks
                .inputs
                .title
                .set_caret("Check Contoso shipment".len());
        });
        rt.frame(0.2);
        tap_task_control(&mut rt, &format!("ttask-{MEETING}-id-neighbor"));
        assert!(rt.state.tasks.title_saving);
        rt.update(|s, _| assert!(!s.close_panel()));
        drain_task_updates(&mut rt, hang_guard);

        assert!(rt.state.tasks.panel.is_none());
        assert!(rt.state.areas.open_task_after_refresh.is_none());
        let overrides = TaskStore::new(root.path().to_path_buf())
            .load_overrides()
            .unwrap();
        let saved = overrides
            .match_task(MEETING, "first", "Collect samples", 0)
            .unwrap();
        assert_eq!(saved.title.as_deref(), Some("Check Contoso shipment"));

        tap_task_control(&mut rt, &format!("ttask-{MEETING}-id-first"));
        tap_task_control(&mut rt, "ptitle");
        rt.update(|s, _| {
            s.tasks.inputs.title.text = "Confirm Northwind delivery".into();
            s.tasks
                .inputs
                .title
                .set_caret("Confirm Northwind delivery".len());
        });
        rt.frame(0.2);
        tap_task_control(&mut rt, &format!("ttask-{MEETING}-id-neighbor"));
        assert!(rt.state.tasks.title_saving);
        rt.update(|s, _| s.go_home());
        drain_task_updates(&mut rt, hang_guard);

        assert_eq!(rt.state.view, View::Home);
        assert!(!rt.state.tasks.has_pending_open());
        assert!(rt.state.areas.open_task_after_refresh.is_none());
        assert_ne!(rt.state.tasks.panel, Some(Panel::Task((MEETING.into(), 1))));
    }

    #[test]
    fn remembered_click_follows_moved_task_and_opens_nothing_when_gone() {
        let _scoped = crate::test_paths::scoped();
        let moved_root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = stored_tasks_page(moved_root.path());
        rt.update(|s, _| {
            let meeting = &mut s.meetings[0];
            let mut third = meeting.summary.todo[1].clone();
            third.id = "third".into();
            third.task = "Ship samples".into();
            meeting.summary.todo.push(third);
            fs::write(
                meeting.folder.join("english-summary.json"),
                serde_json::to_vec(&meeting.summary).unwrap(),
            )
            .unwrap();
            s.rebuild_tasks();
        });
        drain_task_updates(&mut rt, hang_guard);

        tap_task_control(&mut rt, &format!("ttask-{MEETING}-id-first"));
        tap_task_control(&mut rt, "ptitle");
        rt.update(|s, _| {
            s.tasks.inputs.title.text = "Gather samples".into();
            s.tasks.inputs.title.set_caret("Gather samples".len());
        });
        rt.frame(0.2);
        tap_task_control(&mut rt, &format!("ttask-{MEETING}-id-neighbor"));
        assert!(rt.state.tasks.title_saving);
        rt.update(|s, _| {
            s.meetings[0].summary.todo.swap(1, 2);
            s.rebuild_tasks();
        });
        drain_task_updates(&mut rt, hang_guard);

        assert_eq!(rt.state.tasks.panel, Some(Panel::Task((MEETING.into(), 2))));
        assert_eq!(rt.state.panel_task().unwrap().stable_id, "neighbor");
        let overrides = TaskStore::new(moved_root.path().to_path_buf())
            .load_overrides()
            .unwrap();
        let saved = overrides
            .match_task(MEETING, "first", "Collect samples", 0)
            .unwrap();
        assert_eq!(saved.title.as_deref(), Some("Gather samples"));

        let gone_root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = stored_tasks_page(gone_root.path());
        rt.update(|s, _| {
            let meeting = &mut s.meetings[0];
            let mut third = meeting.summary.todo[1].clone();
            third.id = "third".into();
            third.task = "Ship samples".into();
            meeting.summary.todo.push(third);
            fs::write(
                meeting.folder.join("english-summary.json"),
                serde_json::to_vec(&meeting.summary).unwrap(),
            )
            .unwrap();
            s.rebuild_tasks();
        });
        drain_task_updates(&mut rt, hang_guard);

        tap_task_control(&mut rt, &format!("ttask-{MEETING}-id-first"));
        tap_task_control(&mut rt, "ptitle");
        rt.update(|s, _| {
            s.tasks.inputs.title.text = "Sort samples".into();
            s.tasks.inputs.title.set_caret("Sort samples".len());
        });
        rt.frame(0.2);
        tap_task_control(&mut rt, &format!("ttask-{MEETING}-id-neighbor"));
        assert!(rt.state.tasks.title_saving);
        rt.update(|s, _| {
            s.meetings[0].summary.todo.remove(1);
            s.rebuild_tasks();
        });
        drain_task_updates(&mut rt, hang_guard);

        assert_eq!(rt.state.tasks.panel, Some(Panel::Task((MEETING.into(), 0))));
        assert_eq!(rt.state.panel_task().unwrap().stable_id, "first");
        assert!(!rt.state.tasks.has_pending_open());
        assert!(rt.state.areas.open_task_after_refresh.is_none());
        let overrides = TaskStore::new(gone_root.path().to_path_buf())
            .load_overrides()
            .unwrap();
        let saved = overrides
            .match_task(MEETING, "first", "Collect samples", 0)
            .unwrap();
        assert_eq!(saved.title.as_deref(), Some("Sort samples"));
    }

    #[test]
    fn pasting_lines_next_to_existing_title_text_and_control_breaks_keeps_words_apart() {
        let _scoped = crate::test_paths::scoped();
        for (initial, caret, pasted) in [
            ("Call", "Call".len(), " the\nsupplier"),
            ("supplier", 0, "Call\nthe "),
        ] {
            let root = tempfile::tempdir().unwrap();
            let (mut rt, hang_guard) = stored_tasks_page(root.path());
            tap_task_control(&mut rt, &format!("ttask-{MEETING}-id-first"));
            tap_task_control(&mut rt, "ptitle");
            rt.update(|s, _| {
                s.tasks.inputs.title.text = initial.into();
                s.tasks.inputs.title.set_caret(caret);
            });
            rt.frame(0.0);

            rt.paste(pasted);
            rt.frame(0.0);
            assert_eq!(
                rt.state.tasks.inputs.title.text, "Call the supplier",
                "{initial:?} + {pasted:?}"
            );

            rt.key(Key::Enter.into());
            rt.frame(0.2);
            drain_task_updates(&mut rt, hang_guard);

            assert_eq!(rt.state.tasks.inputs.title.text, "Call the supplier");
            assert!(!rt.state.tasks.ui.title_edit);
            let overrides = TaskStore::new(root.path().to_path_buf())
                .load_overrides()
                .unwrap();
            let saved = overrides
                .match_task(MEETING, "first", "Collect samples", 0)
                .unwrap();
            assert_eq!(saved.title.as_deref(), Some("Call the supplier"));
        }

        for sep in ["\u{000b}", "\u{000c}", "\u{0085}"] {
            let root = tempfile::tempdir().unwrap();
            let (mut rt, hang_guard) = stored_tasks_page(root.path());
            tap_task_control(&mut rt, &format!("ttask-{MEETING}-id-first"));
            tap_task_control(&mut rt, "ptitle");
            rt.update(|s, _| {
                let len = s.tasks.inputs.title.text.len();
                s.tasks.inputs.title.set_selection(0, len);
            });
            rt.frame(0.0);

            rt.paste(["Call", "the", "supplier"].join(sep));
            rt.frame(0.0);
            assert_eq!(rt.state.tasks.inputs.title.text, "Call the supplier");

            rt.key(Key::Enter.into());
            rt.frame(0.2);
            drain_task_updates(&mut rt, hang_guard);

            assert_eq!(rt.state.tasks.inputs.title.text, "Call the supplier");
            assert!(!rt.state.tasks.ui.title_edit);
            let overrides = TaskStore::new(root.path().to_path_buf())
                .load_overrides()
                .unwrap();
            let saved = overrides
                .match_task(MEETING, "first", "Collect samples", 0)
                .unwrap();
            assert_eq!(saved.title.as_deref(), Some("Call the supplier"));

            let add_root = tempfile::tempdir().unwrap();
            let mut state = super::super::project::tests::state_with_store(add_root.path());
            state.hex_open = false;
            state.config.features.tasks = true;
            state.set_view(View::Tasks);
            state.open_add();
            let mut add_rt = rune::Runtime::new(
                state,
                super::super::view,
                (1334.0, 900.0),
                rune::Env::default(),
            );
            add_rt.frame(0.0);
            add_rt.paste(["Call", "the", "supplier"].join(sep));
            add_rt.frame(0.0);
            add_rt.update(|s, _| s.commit_add());

            let manual = &add_rt.state.tasks.overrides.manual;
            assert_eq!(manual.len(), 1, "{:?}", add_rt.state.tasks.ui.error);
            assert_eq!(manual[0].task, "Call the supplier");
        }
    }

    #[test]
    fn refused_project_rename_clears_when_box_goes_away_and_stays_across_home() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let device = serde_json::json!({"id": "4".repeat(32), "name": "dev-4"});
        fs::write(root.path().join("device.json"), device.to_string()).unwrap();
        let detect = crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);
        let mut state = State::new_in(
            Some(core::StateStore::new(root.path().to_path_buf())),
            false,
        );
        crate::ui::hex::SKIP_INSTALL_DETECT.set(detect);
        crate::ui::area_scene::wait(&mut state);
        state.hex_open = false;
        state.config.features.projects = true;
        state.config.features.tasks = true;
        state.sidebar_open.set(true);
        state.sidebar_mode = core::SidebarMode::Projects;
        state.tasks.notice = None;
        state.tasks.projects = state.tasks.store.add_project("Northwind").unwrap();
        let (overrides, _) = state
            .tasks
            .store
            .add_manual(ManualTask {
                task: "Draft launch brief".into(),
                project: Some("Northwind".into()),
                mine: Some(true),
                added: state.tasks.today.format("%Y-%m-%d").to_string(),
                ..ManualTask::default()
            })
            .unwrap();
        state.tasks.overrides = overrides;
        state.tasks.grouping = core::TaskGrouping::Project;
        state.tasks.layout = core::TasksLayout::List;
        state.tasks.done = DoneFilter::Open;
        state.tasks.who = Who::Everyone;
        state.set_view(View::Tasks);
        crate::ui::area_scene::wait(&mut state);

        let mut rt = rune::Runtime::new(
            state,
            super::super::view,
            (1334.0, 900.0),
            rune::Env::default(),
        );
        rt.settle_all();
        rt.frame(0.0);

        let expected = "Unsorted is used for work without a project. Choose another name.";
        let shows = |rt: &rune::Runtime<State>, text: &str| {
            rt.elements()
                .into_iter()
                .any(|e| !e.exiting && e.text.as_deref() == Some(text))
        };
        let has_key = |rt: &rune::Runtime<State>, key: &str| {
            rt.elements()
                .into_iter()
                .any(|e| !e.exiting && e.key.as_deref() == Some(key))
        };
        let refuse_rename = |rt: &mut rune::Runtime<State>| {
            tap_task_control(rt, "trename-0");
            tap_task_control(rt, "rename-input");
            rt.update(|s, _| {
                let len = s.tasks.rename_input.text.len();
                s.tasks.rename_input.set_selection(0, len);
            });
            rt.frame(0.0);
            rt.paste("Unsorted");
            rt.settle_all();
            rt.frame(0.0);
            tap_task_control(rt, "rename-save");
            rt.settle_all();
            rt.frame(0.0);
            assert_eq!(
                rt.state.tasks.rename.as_ref().map(|r| r.from.as_str()),
                Some("Northwind")
            );
            assert_eq!(rt.state.tasks.notice.as_deref(), Some(expected));
            assert!(shows(rt, expected));
        };
        let tap_layout = |rt: &mut rune::Runtime<State>, ratio: f32| {
            let rect = rt
                .elements()
                .into_iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some("tasks-layout"))
                .expect("missing tasks-layout")
                .rect;
            let (x, y) = (rect[0] + rect[2] * ratio, rect[1] + rect[3] * 0.5);
            rt.pointer_move(x, y);
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.settle_all();
            rt.frame(0.0);
        };

        refuse_rename(&mut rt);
        tap_task_control(&mut rt, "nav-home");
        drain_task_updates(&mut rt, Instant::now() + TASK_UPDATE_HANG_GUARD);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.state.page() == crate::ui::nav::Page::Home);

        tap_task_control(&mut rt, "view-tasks");
        drain_task_updates(&mut rt, Instant::now() + TASK_UPDATE_HANG_GUARD);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.state.page() == crate::ui::nav::Page::Tasks);
        assert_eq!(
            rt.state.tasks.rename.as_ref().map(|r| r.from.as_str()),
            Some("Northwind")
        );
        assert_eq!(rt.state.tasks.notice.as_deref(), Some(expected));
        assert!(has_key(&rt, "rename-input"));
        assert!(shows(&rt, expected));

        tap_task_control(&mut rt, "nav-all-projects");
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.state.page() == crate::ui::nav::Page::Projects);
        assert!(rt.state.tasks.rename.is_none());
        assert_eq!(rt.state.tasks.notice, None);
        assert!(!shows(&rt, expected));

        tap_task_control(&mut rt, "view-tasks");
        drain_task_updates(&mut rt, Instant::now() + TASK_UPDATE_HANG_GUARD);
        rt.settle_all();
        rt.frame(0.0);
        refuse_rename(&mut rt);
        let link_failed = "Could not link the meeting.";
        rt.update(|s, _| s.tasks.notice = Some(link_failed.into()));
        rt.settle_all();
        rt.frame(0.0);
        tap_task_control(&mut rt, "nav-all-projects");
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.state.page() == crate::ui::nav::Page::Projects);
        assert!(rt.state.tasks.rename.is_none());
        assert_eq!(rt.state.tasks.notice.as_deref(), Some(link_failed));
        assert!(shows(&rt, link_failed));
        assert!(!shows(&rt, expected));

        rt.update(|s, _| s.tasks.notice = None);
        tap_task_control(&mut rt, "view-tasks");
        drain_task_updates(&mut rt, Instant::now() + TASK_UPDATE_HANG_GUARD);
        rt.settle_all();
        rt.frame(0.0);
        refuse_rename(&mut rt);
        let project_key = format!("nav-project-{}", core::areas::project_id("Northwind"));
        tap_task_control(&mut rt, &project_key);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.state.page() == crate::ui::nav::Page::ProjectDetail);
        assert!(rt.state.tasks.rename.is_none());
        assert_eq!(rt.state.tasks.notice, None);
        assert!(!shows(&rt, expected));

        tap_task_control(&mut rt, "view-tasks");
        drain_task_updates(&mut rt, Instant::now() + TASK_UPDATE_HANG_GUARD);
        rt.settle_all();
        rt.frame(0.0);
        refuse_rename(&mut rt);
        tap_task_control(&mut rt, "task-grouping");
        tap_task_control(&mut rt, "task-group-choice-due-date");
        drain_task_updates(&mut rt, Instant::now() + TASK_UPDATE_HANG_GUARD);
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(rt.state.tasks.grouping, TaskGrouping::Due);
        assert!(rt.state.tasks.rename.is_none());
        assert_eq!(rt.state.tasks.notice, None);
        assert!(!has_key(&rt, "rename-input"));
        assert!(!shows(&rt, expected));

        tap_task_control(&mut rt, "task-grouping");
        tap_task_control(&mut rt, "task-group-choice-project");
        drain_task_updates(&mut rt, Instant::now() + TASK_UPDATE_HANG_GUARD);
        rt.settle_all();
        rt.frame(0.0);
        refuse_rename(&mut rt);
        tap_layout(&mut rt, 0.75);
        assert_eq!(rt.state.tasks.layout, core::TasksLayout::Board);
        assert!(rt.state.tasks.rename.is_none());
        assert_eq!(rt.state.tasks.notice, None);
        assert!(!has_key(&rt, "rename-input"));
        assert!(!shows(&rt, expected));

        tap_layout(&mut rt, 0.25);
        assert_eq!(rt.state.tasks.layout, core::TasksLayout::List);
        refuse_rename(&mut rt);
        tap_task_control(&mut rt, "task-search");
        rt.key(Key::Text("unmatched-query".into()).into());
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.state.tasks.rename.is_none());
        assert_eq!(rt.state.tasks.notice, None);
        assert!(!has_key(&rt, "rename-input"));
        assert!(!shows(&rt, expected));

        rt.update(|s, _| s.tasks.search = TextEdit::default());
        rt.settle_all();
        rt.frame(0.0);
        refuse_rename(&mut rt);
        rt.update(|s, _| {
            s.tasks.done = DoneFilter::Done;
            s.save_task_filters();
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.state.tasks.rename.is_none());
        assert_eq!(rt.state.tasks.notice, None);
        assert!(!has_key(&rt, "rename-input"));
        assert!(!shows(&rt, expected));
    }

    #[test]
    fn subtask_rows_flatten_line_breaks_in_list_panel_and_board() {
        let _scoped = crate::test_paths::scoped();
        let mut state = State::new();
        state.config.features.tasks = true;
        state.set_view(View::Tasks);
        state.tasks.layout = core::TasksLayout::List;
        state.tasks.done = DoneFilter::All;
        state.tasks.who = Who::Everyone;
        let cases = [
            ("plain", "Pack the blue box"),
            ("lf", "Pack\nthe\nblue\nbox"),
            ("crlf", "Pack\r\nthe\r\nblue\r\nbox"),
        ];
        let meeting_id = format!("{MANUAL}/northwind");
        state.tasks.overrides.manual = vec![ManualTask {
            id: "northwind".into(),
            task: "Prepare Northwind shipment".into(),
            subtasks: cases
                .iter()
                .map(|&(id, title)| core::Subtask {
                    id: id.into(),
                    title: title.into(),
                    done: false,
                })
                .collect(),
            ..ManualTask::default()
        }];
        state.tasks.items = core::build_tasks(
            &[],
            &state.tasks.pipeline,
            &state.tasks.projects,
            &state.tasks.overrides,
            &state.tasks.checked,
        );
        state.tasks.all = state.tasks.items.clone();
        state.tasks.items_changed();
        assert!(state.open_task(&meeting_id, 0));
        state
            .tasks
            .expanded_subtasks
            .insert((meeting_id.clone(), 0));

        let mut rt = rune::Runtime::with_text(
            state,
            super::super::view,
            (1320.0, 900.0),
            rune::Env::default(),
            rune::text::TextSystem::new(
                crate::ui::theme::fonts(),
                (crate::ui::theme::SANS, "Inter Variable"),
            ),
        );
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);

        let check_rows = |rt: &rune::Runtime<State>, prefix: &str, line_h: f32| {
            let elements = rt.elements();
            let by_key = |key: &str| {
                elements
                    .iter()
                    .find(|e| !e.exiting && e.key.as_deref() == Some(key))
                    .unwrap_or_else(|| panic!("missing {key}"))
            };
            let plain_row = by_key(&format!("{prefix}plain"));
            for (id, _) in cases {
                let key = format!("{prefix}{id}");
                let row = by_key(&key);
                assert!(
                    (row.rect[3] - plain_row.rect[3]).abs() <= 0.5,
                    "{key}: height {} vs plain {}",
                    row.rect[3],
                    plain_row.rect[3]
                );
                assert_eq!(
                    row.label.as_deref(),
                    Some("Subtask: Pack the blue box"),
                    "{key}"
                );
                let shown = elements
                    .iter()
                    .find(|e| {
                        !e.exiting
                            && e.path.starts_with(&row.path)
                            && e.text.as_deref() == Some("Pack the blue box")
                    })
                    .unwrap_or_else(|| panic!("missing flattened text in {key}"));
                assert!(
                    !shown.text_cut && shown.rect[3] <= line_h + 1.0,
                    "{key}: {:?}",
                    shown.rect
                );
                assert!(
                    !elements.iter().any(|e| {
                        !e.exiting
                            && e.path.starts_with(&row.path)
                            && e.text.as_deref().is_some_and(|t| t.contains(['\n', '\r']))
                    }),
                    "{key}: raw line break remained"
                );
            }
        };

        let list_prefix = format!("subtick-{meeting_id}-0-");
        check_rows(&rt, &list_prefix, roles::SMALL.lh);
        check_rows(&rt, "panel-sub-", roles::SMALL.lh);
        let list_tree = rt.accessibility_tree();
        assert_eq!(
            list_tree
                .nodes
                .iter()
                .filter(|(_, node)| node.label() == Some("Subtask: Pack the blue box"))
                .count(),
            cases.len() * 2
        );
        assert!(
            !list_tree.nodes.iter().any(|(_, node)| {
                node.label()
                    .is_some_and(|l| l.starts_with("Subtask:") && l.contains(['\n', '\r']))
            }),
            "list/panel accessibility label kept a line break"
        );

        rt.update(|s, _| {
            assert!(s.close_panel());
            s.tasks.layout = core::TasksLayout::Board;
        });
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);

        check_rows(&rt, &list_prefix, roles::META.lh);
        let board_tree = rt.accessibility_tree();
        assert_eq!(
            board_tree
                .nodes
                .iter()
                .filter(|(_, node)| node.label() == Some("Subtask: Pack the blue box"))
                .count(),
            cases.len()
        );
        assert!(
            !board_tree.nodes.iter().any(|(_, node)| {
                node.label()
                    .is_some_and(|l| l.starts_with("Subtask:") && l.contains(['\n', '\r']))
            }),
            "board accessibility label kept a line break"
        );

        let saved = rt.state.tasks.item(&meeting_id, 0).expect("saved task");
        for (sub, (_, raw)) in saved.subtasks.iter().zip(cases) {
            assert_eq!(sub.title, raw);
        }
        for (sub, (_, raw)) in rt.state.tasks.overrides.manual[0]
            .subtasks
            .iter()
            .zip(cases)
        {
            assert_eq!(sub.title, raw);
        }
    }

    #[test]
    fn open_task_title_flattens_line_breaks_when_viewing_and_keeps_raw_for_edit() {
        let _scoped = crate::test_paths::scoped();
        let mut plain_h = None;
        for raw in [
            "Review Northwind quote",
            "Review\nNorthwind\nquote",
            "Review\r\nNorthwind\r\nquote",
        ] {
            let mut state = State::new();
            state.config.features.tasks = true;
            state.set_view(View::Tasks);
            state.tasks.layout = core::TasksLayout::List;
            state.tasks.done = DoneFilter::All;
            state.tasks.who = Who::Everyone;
            let meeting_id = format!("{MANUAL}/contoso");
            state.tasks.overrides.manual = vec![ManualTask {
                id: "contoso".into(),
                task: raw.into(),
                ..ManualTask::default()
            }];
            state.tasks.items = core::build_tasks(
                &[],
                &state.tasks.pipeline,
                &state.tasks.projects,
                &state.tasks.overrides,
                &state.tasks.checked,
            );
            state.tasks.all = state.tasks.items.clone();
            state.tasks.items_changed();
            assert!(state.open_task(&meeting_id, 0));

            let mut rt = rune::Runtime::with_text(
                state,
                super::super::view,
                (1320.0, 900.0),
                rune::Env::default(),
                rune::text::TextSystem::new(
                    crate::ui::theme::fonts(),
                    (crate::ui::theme::SANS, "Inter Variable"),
                ),
            );
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);

            let elements = rt.elements();
            let ptitle = elements
                .iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some("ptitle"))
                .expect("missing ptitle");
            assert_eq!(
                ptitle.help.as_deref(),
                Some("Review Northwind quote"),
                "{raw:?}"
            );
            let shown = elements
                .iter()
                .find(|e| {
                    !e.exiting
                        && e.path.starts_with(&ptitle.path)
                        && e.text.as_deref() == Some("Review Northwind quote")
                })
                .unwrap_or_else(|| panic!("missing flattened ptitle text for {raw:?}"));
            assert!(
                !shown.text_cut && shown.rect[3] < roles::SECTION.lh * 2.0,
                "{raw:?}: {:?}",
                shown.rect
            );
            let base_h = *plain_h.get_or_insert(ptitle.rect[3]);
            assert!(
                (ptitle.rect[3] - base_h).abs() <= 0.5,
                "{raw:?}: {} vs {base_h}",
                ptitle.rect[3]
            );
            assert!(
                !elements.iter().any(|e| {
                    !e.exiting
                        && e.path.starts_with(&ptitle.path)
                        && e.text.as_deref().is_some_and(|t| t.contains(['\n', '\r']))
                }),
                "{raw:?}: raw line break remained"
            );
            let saved = rt.state.tasks.item(&meeting_id, 0).expect("saved task");
            assert_eq!(saved.task, raw);
            assert_eq!(saved.title, raw);
            assert_eq!(rt.state.tasks.inputs.title.text, raw);
            assert_eq!(rt.state.tasks.edit_title, raw);

            tap_task_control(&mut rt, "ptitle");
            assert!(rt.state.tasks.ui.title_edit);
            assert_eq!(rt.state.tasks.inputs.title.text, raw);
            let editor = rt
                .elements()
                .into_iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some("task-title-editor"))
                .expect("missing task-title-editor");
            assert_eq!(
                editor.help.as_deref(),
                Some("Review Northwind quote"),
                "{raw:?}"
            );
        }
    }

    fn tap_live_control(rt: &mut rune::Runtime<State>, key: &str) {
        rt.settle_all();
        rt.frame(0.0);
        let el = rt
            .elements()
            .into_iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("Missing {key}"));
        let (x, y) = (el.rect[0] + el.rect[2] / 2.0, el.rect[1] + el.rect[3] / 2.0);
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.2);
        rt.settle_all();
        rt.frame(0.0);
    }

    #[test]
    fn creating_a_project_in_add_task_saves_the_task_in_that_project() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = stored_tasks_page(root.path());
        rt.update(|s, _| {
            s.config.features.projects = true;
            s.tasks.grouping = TaskGrouping::Due;
        });
        rt.settle_all();
        rt.frame(0.0);

        tap_live_control(&mut rt, "task-add");
        assert_eq!(rt.state.tasks.panel, Some(Panel::Add));

        tap_live_control(&mut rt, "add-title");
        rt.paste("Draft launch checklist");
        rt.settle_all();
        rt.frame(0.0);

        tap_live_control(&mut rt, "add-project");
        tap_menu_item(&mut rt, "New project...");
        tap_live_control(&mut rt, "add-project-new");
        rt.paste("Cobalt");
        rt.settle_all();
        rt.frame(0.0);

        tap_live_control(&mut rt, "task-project-create");
        assert_eq!(rt.state.tasks.notice, None);
        assert!(!rt.state.tasks.ui.new_project);
        assert_eq!(rt.state.tasks.add_project.as_deref(), Some("Cobalt"));
        assert!(rt.state.tasks.names.iter().any(|n| n == "Cobalt"));

        tap_live_control(&mut rt, "add-save");
        drain_task_updates(&mut rt, hang_guard);
        rt.settle_all();
        rt.frame(0.0);

        assert_eq!(rt.state.tasks.notice, None);
        assert_eq!(rt.state.tasks.ui.error, None);
        assert_eq!(rt.state.tasks.panel, None);

        let saved_projects = rt.state.tasks.store.load_projects().unwrap();
        assert_eq!(saved_projects.matches("Cobalt"), ["Cobalt"]);
        let saved_overrides = rt.state.tasks.store.load_overrides().unwrap();
        let saved_task = saved_overrides
            .manual
            .iter()
            .find(|task| task.task == "Draft launch checklist")
            .expect("new task saved on disk");
        assert_eq!(saved_task.project.as_deref(), Some("Cobalt"));

        let row_key = format!("trow-{MANUAL}/{}-0", saved_task.id);
        let elements = rt.elements();
        let row = elements
            .iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some(row_key.as_str()))
            .expect("new task row shown on screen");
        let row_prefix = format!("{}/", row.path);
        assert!(elements.iter().any(|e| {
            !e.exiting
                && e.path.starts_with(&row_prefix)
                && e.text.as_deref() == Some("Draft launch checklist")
        }));
        assert!(elements.iter().any(|e| {
            !e.exiting && e.path.starts_with(&row_prefix) && e.text.as_deref() == Some("Cobalt")
        }));
    }

    #[test]
    fn creating_a_project_in_an_open_task_moves_and_saves_the_task() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, hang_guard) = stored_tasks_page(root.path());
        rt.update(|s, _| {
            s.config.features.projects = true;
            s.tasks.grouping = TaskGrouping::Due;
        });
        rt.settle_all();
        rt.frame(0.0);

        tap_live_control(&mut rt, &format!("ttask-{MEETING}-id-first"));
        assert_eq!(rt.state.tasks.panel, Some(Panel::Task((MEETING.into(), 0))));

        tap_live_control(&mut rt, "pproject");
        tap_menu_item(&mut rt, "New project...");
        tap_live_control(&mut rt, "pproject-input");
        rt.paste("Helios");
        rt.settle_all();
        rt.frame(0.0);

        tap_live_control(&mut rt, "task-project-create");
        drain_task_updates(&mut rt, hang_guard);
        rt.settle_all();
        rt.frame(0.0);

        assert_eq!(rt.state.tasks.notice, None);
        assert!(!rt.state.tasks.edit_failed);
        assert!(!rt.state.tasks.ui.new_project);
        assert!(rt.state.tasks.names.iter().any(|n| n == "Helios"));
        assert_eq!(rt.state.tasks.item(MEETING, 0).unwrap().project, "Helios");

        let elements = rt.elements();
        let project_button = elements
            .iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some("pproject"))
            .expect("project control shown on open task");
        assert_eq!(project_button.label.as_deref(), Some("Project: Helios"));
        let button_prefix = format!("{}/", project_button.path);
        assert!(elements.iter().any(|e| {
            !e.exiting && e.path.starts_with(&button_prefix) && e.text.as_deref() == Some("Helios")
        }));

        let saved_projects = rt.state.tasks.store.load_projects().unwrap();
        assert_eq!(saved_projects.matches("Helios"), ["Helios"]);
        let saved_overrides = rt.state.tasks.store.load_overrides().unwrap();
        let saved_task = saved_overrides
            .match_task(MEETING, "first", "Collect samples", 0)
            .expect("task override saved on disk");
        assert_eq!(saved_task.project.as_deref(), Some("Helios"));
    }

    #[test]
    fn failed_project_save_from_task_shows_error_and_updates_neither_list() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let (mut rt, _hang_guard) = stored_tasks_page(root.path());
        let _lock = crate::ui::project::tests::block_projects(root.path());
        rt.update(|s, _| {
            s.config.features.projects = true;
            s.tasks.grouping = TaskGrouping::Due;
        });
        rt.settle_all();
        rt.frame(0.0);

        tap_live_control(&mut rt, "task-add");
        tap_live_control(&mut rt, "add-project");
        tap_menu_item(&mut rt, "New project...");
        tap_live_control(&mut rt, "add-project-new");
        rt.paste("Boreal");
        rt.settle_all();
        rt.frame(0.0);

        tap_live_control(&mut rt, "task-project-create");

        let notice = rt
            .state
            .tasks
            .notice
            .clone()
            .expect("failed project save shows a notice");
        assert!(!notice.is_empty());
        assert!(
            rt.elements()
                .iter()
                .any(|e| !e.exiting && e.text.as_deref() == Some(notice.as_str()))
        );
        assert!(rt.state.tasks.ui.new_project);
        assert_eq!(rt.state.tasks.inputs.project.text, "Boreal");
        assert_eq!(rt.state.tasks.add_project, None);
        assert!(rt.state.tasks.projects.matches("Boreal").is_empty());
        assert!(!rt.state.tasks.names.iter().any(|n| n == "Boreal"));
        assert!(
            rt.state
                .tasks
                .store
                .load_projects()
                .unwrap()
                .matches("Boreal")
                .is_empty()
        );
    }

    #[test]
    fn renaming_a_project_updates_both_project_lists_immediately() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let hang_guard = Instant::now() + TASK_UPDATE_HANG_GUARD;
        let mut s = crate::ui::project::tests::state_with_store(root.path());
        s.set_projects(s.tasks.store.add_project("Cobalt").unwrap());
        s.start_rename("Cobalt");
        s.tasks.rename_input = input_with("Boreal");

        s.commit_rename();

        assert_eq!(s.tasks.projects.matches("Boreal"), ["Boreal"]);
        assert_eq!(s.tasks.names, ["Boreal"]);
        assert_eq!(s.cached_project("Boreal").as_deref(), Some("Boreal"));

        while s.areas.refresh_pending {
            let event = next_task_event(&s, hang_guard);
            s.apply_event(event);
        }
        assert_eq!(s.tasks.names, ["Boreal"]);
    }

    #[test]
    fn task_meeting_links_and_menus_put_the_title_on_one_line() {
        use crate::ui::list::{TITLED_MEETING, assert_titles_on_one_line};
        assert_titles_on_one_line(
            &[
                "Supplier catch up",
                "Open the meeting Supplier catch up",
                "Open source meeting: Supplier catch up",
                "Supplier catch up (12 Nov 2026)",
                "Supplier catch up, copy 2",
            ],
            |s| {
                s.tasks.who = Who::Everyone;
                s.tasks.redo_menu = true;
                s.tasks.redo_confirm = Some(TITLED_MEETING.into());
            },
            |s, _| {
                let p = crate::ui::theme::palette(true);
                let k = crate::ui::theme::kit(&p);
                let task = &s.tasks.all[0];
                let gone = TaskItem {
                    meeting_id: "gone".into(),
                    ..task.clone()
                };
                let mut layer = Vec::new();
                let menu = redo_older_menu(s, &k, p, &mut layer);
                let confirm = redo_older_control(s, &k, p, &mut layer);
                let same = duplicate_title_details(s, &s.tasks.arranged());
                col()
                    .child(advanced_meta(s, task, p))
                    .child(advanced_meta(s, &gone, p))
                    .child(source_link(s, task, p))
                    .children(same.into_values().map(|text| roles::META.wrap(text, p.ink)))
                    .children(confirm)
                    .child(menu)
                    .children(layer)
            },
        );
    }
}
