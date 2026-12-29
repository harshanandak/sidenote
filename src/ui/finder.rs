//! The Ctrl+K palette: one box that jumps to a meeting, a page or an action.
//!
//! An empty box lists the actions, the pages and the newest meetings. Typing narrows all three:
//! meetings by the same search the Home list uses, pages and actions by name. Tab hands the query
//! to the Ask bar. A feature that is switched off in Settings never appears here.
use super::{
    State, ToastKind, hex,
    kit::motion,
    list::{excerpt, flat, flat_ranges, people_line, snippet},
    nav::Page,
    roles,
    tasks::View,
    theme::Palette,
    widgets::{ButtonRole, button, hairline, highlighted, keycap, pressable},
};
use crate::ui::kit::line_input::LineInput;
use rune::{Align, El, Key, KeyEvent, ScrollSpec, Side, TextEdit, Tx, col, el, row};
use rune_kit::{Kit, TextInput};
use sidenote::core::{
    self, SearchHit,
    worker::{Consumer, SearchWorker, Token},
};
use std::sync::Arc;

#[cfg(test)]
const MEETING_ROWS: usize = 6;
/// How many of the newest meetings an empty box lists.
const RECENT_ROWS: usize = 5;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Meeting(String),
    Transcript(String, usize, bool),
    Notes(String),
    Task(String, String),
    Company(Option<String>),
    Meetings,
    Tasks,
    People,
    Memory,
    Check,
    Settings(Option<hex::Section>),
    NewMeeting,
    Ask,
    Area(String),
    Project(String),
    Areas,
}

pub struct Entry {
    section: &'static str,
    title: String,
    detail: String,
    blocked: bool,
    hit: Option<SearchHit>,
    task_excerpt: Option<(core::TaskField, core::Snippet)>,
    target: Target,
}

impl Entry {
    fn search_row(&self) -> bool {
        self.hit.is_some() || self.task_excerpt.is_some()
    }

    fn key(&self) -> String {
        format!("finder-row-{:?}", self.target)
    }
}

pub struct Finder {
    worker: SearchWorker,
    pending: Option<Token>,
    index: Option<Arc<core::SearchIndex>>,
    tasks: Arc<Vec<core::TaskItem>>,
    moved: bool,
    enter: bool,
    preserve: bool,
    new_meeting_block: Option<String>,
    entries: Vec<Entry>,
    cursor: usize,
}

#[cfg(test)]
impl Finder {
    pub(super) fn meeting_ids(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().filter_map(|e| match &e.target {
            Target::Meeting(id) => Some(id.as_str()),
            _ => None,
        })
    }
}

fn contains(haystack: &str, needle: &str) -> bool {
    core::normalize_search_text(haystack).contains(needle)
}

fn new_meeting_block(s: &State) -> Option<&str> {
    super::nav::start_meeting_block(s)
        .map(|(reason, can_retry)| super::updates::listener_notice_reason(s, reason, can_retry))
}

fn new_meeting_entry(reason: Option<&str>) -> Entry {
    Entry {
        section: "Actions",
        title: "New note".into(),
        detail: reason.unwrap_or("Start recording").into(),
        blocked: reason.is_some(),
        hit: None,
        task_excerpt: None,
        target: Target::NewMeeting,
    }
}

fn action_matches(e: &Entry, q: &str) -> bool {
    q.is_empty()
        || contains(&e.title, q)
        || contains(&e.detail, q)
        || (matches!(&e.target, Target::NewMeeting)
            && (contains("meeting", q) || contains("start recording", q)))
}

#[cfg(test)]
fn entries(s: &State, query: &str) -> Vec<Entry> {
    entries_with_block(s, query, new_meeting_block(s))
}

fn entries_with_block(s: &State, query: &str, new_meeting: Option<&str>) -> Vec<Entry> {
    let q = core::normalize_search_text(query);
    let typed = !q.is_empty();
    let f = &s.config.features;

    let mut actions = vec![new_meeting_entry(new_meeting)];
    if s.has_agent() {
        actions.push(Entry {
            section: "Actions",
            title: "Ask".into(),
            detail: if s.selected.is_some() {
                "Ask your agent about this meeting".into()
            } else {
                "Ask your agent about your meetings".into()
            },
            blocked: false,
            hit: None,
            task_excerpt: None,
            target: Target::Ask,
        });
    }
    actions.retain(|e| action_matches(e, &q));

    let page = |title: &str, detail: &str, target: Target| Entry {
        section: "Pages",
        title: title.into(),
        detail: detail.into(),
        blocked: false,
        hit: None,
        task_excerpt: None,
        target,
    };
    let mut pages = vec![page("Notes", "Every meeting", Target::Meetings)];
    if f.tasks {
        pages.push(page("Tasks", "Tasks from your meetings", Target::Tasks));
    }
    if f.people {
        pages.push(page(
            "People",
            "Our team and external contacts",
            Target::People,
        ));
    }
    if f.memory {
        pages.push(page(
            "Memory",
            "What your meetings taught it",
            Target::Memory,
        ));
    }
    if f.daily_check && f.memory {
        pages.push(page("Diary", "Your days, newest first", Target::Check));
    }
    pages.push(page(
        "Settings",
        "Recording, models and this app",
        Target::Settings(None),
    ));
    if typed {
        // The Settings tabs are listed by name only when the query asks for one of them.
        for section in hex::Section::ALL
            .into_iter()
            .filter(|section| hex::settings::section_visible(s, *section))
        {
            pages.push(page(
                &format!("Settings \u{b7} {}", section.name()),
                section.blurb(),
                Target::Settings(Some(section)),
            ));
        }
        pages.retain(|e| contains(&e.title, &q) || contains(&e.detail, &q));
    }

    if f.people && (!typed || contains("All companies company records people", &q)) {
        pages.push(page(
            "Companies",
            "All companies and records",
            Target::Company(None),
        ));
    }
    if f.people {
        for (id, name) in super::companies::person_company_choices(s) {
            if !typed
                || contains(&name, &q)
                || (!s.orgs.orgs.contains_key(&id)
                    && s.companies.data.catalog.records.get(&id).is_some_and(|c| {
                        c.domain
                            .iter()
                            .chain(&c.aliases)
                            .any(|value| contains(value, &q))
                    }))
                || s.orgs
                    .effective_domains(&id)
                    .iter()
                    .any(|d| contains(d, &q))
                || s.orgs
                    .effective_aliases(&id)
                    .iter()
                    .any(|a| contains(a, &q))
            {
                pages.push(page(&name, "Company", Target::Company(Some(id))));
            }
        }
    }
    let mut meetings = Vec::new();
    if f.projects && typed {
        if contains("Areas project migration", &q) {
            pages.push(page(
                "Areas",
                "All areas and project migration",
                Target::Areas,
            ));
        }
        for area in s
            .areas
            .catalog
            .areas
            .values()
            .filter(|a| contains(&a.name, &q) || a.aliases.iter().any(|n| contains(n, &q)))
        {
            pages.push(page(&area.name, "Area", Target::Area(area.id.clone())));
        }
        for project in s
            .areas
            .catalog
            .projects
            .values()
            .filter(|p| p.converted_to.is_none() && contains(&p.name, &q))
        {
            pages.push(page(
                &project.name,
                "Project",
                Target::Project(project.name.clone()),
            ));
        }
    }
    if !typed {
        for index in core::group_by_day(&s.meetings)
            .into_iter()
            .flat_map(|g| g.meeting_indices)
            .take(RECENT_ROWS)
        {
            let m = &s.meetings[index];
            meetings.push(Entry {
                section: "Recent meetings",
                title: m.title.clone(),
                detail: meeting_detail(m),
                blocked: false,
                hit: None,
                task_excerpt: None,
                target: Target::Meeting(m.id.clone()),
            });
        }
    }

    let mut out = Vec::new();
    if typed {
        out.extend(pages);
        out.extend(actions);
    } else {
        out.extend(actions);
        out.extend(pages);
        out.extend(meetings);
    }
    out
}

/// "Mon 3 Nov, Maya, Priya and 1 more".
fn meeting_detail(m: &core::Meeting) -> String {
    let when = m
        .started
        .map(|t| t.format("%a %-d %b").to_string())
        .unwrap_or_default();
    let who = people_line(m);
    if when.is_empty() {
        who
    } else {
        format!("{when} \u{b7} {who}")
    }
}

impl State {
    pub fn open_finder(&mut self) {
        let timing = super::Operation::new(super::TimedAction::Finder);
        self.updates.listener_open.set(None);
        if self.config.features.people {
            self.load_missing_orgs();
        }
        self.finder_query = TextEdit::new("");
        self.finder_query.focused = true;
        let block = new_meeting_block(self).map(str::to_owned);
        let initial = entries_with_block(self, "", block.as_deref());
        let wake = self.waker.clone();
        self.finder = Some(Finder {
            worker: SearchWorker::start(move || {
                if let Some(wake) = &wake {
                    wake();
                }
            }),
            pending: None,
            moved: false,
            enter: false,
            preserve: false,
            index: None,
            tasks: Default::default(),
            new_meeting_block: block,
            entries: initial,
            cursor: 0,
        });
        timing.ready();
    }

    pub fn close_finder(&mut self) {
        self.finder = None;
        self.finder_query = TextEdit::new("");
    }

    pub fn toggle_finder(&mut self) {
        if self.finder.is_some() {
            self.close_finder();
        } else {
            self.open_finder();
        }
    }

    pub(super) fn finder_changed(&mut self) {
        let timing = super::Operation::new(super::TimedAction::FinderQuery);
        self.finder_submit(false);
        timing.ready();
    }

    pub(super) fn finder_refresh(&mut self) {
        self.finder_fallback.take_if(|index| {
            index.version().mutation_generation != core::mutation_generation()
                || !index.matches_catalog(&self.meetings)
        });
        if self.finder.is_some() {
            self.finder_submit(true);
        }
    }

    fn finder_submit(&mut self, refresh: bool) {
        let query = self.finder_query.text.trim();
        let block = new_meeting_block(self).map(str::to_owned);
        let entries = entries_with_block(self, query, block.as_deref());
        let Some(f) = self.finder.as_mut() else {
            return;
        };
        f.new_meeting_block = block;
        let selected = f.entries.get(f.cursor).map(|e| e.target.clone());
        if !refresh {
            f.enter = false;
            f.moved = false;
        }
        f.preserve = refresh && (f.pending.is_none() || f.preserve || f.moved);
        f.entries.retain(|e| {
            !query.is_empty()
                && e.search_row()
                && match &e.target {
                    Target::Task(id, stable) => {
                        self.config.features.tasks
                            && self.tasks.all.iter().any(|t| {
                                t.meeting_id == *id && core::diary::task_identity(t) == *stable
                            })
                    }
                    Target::Meeting(id) | Target::Notes(id) | Target::Transcript(id, ..) => {
                        self.meetings.iter().any(|m| m.id == *id)
                    }
                    _ => false,
                }
        });
        f.entries.extend(entries);
        f.cursor = if refresh {
            selected
                .and_then(|t| f.entries.iter().position(|e| e.target == t))
                .unwrap_or(0)
        } else {
            0
        };
        if refresh
            && f.index
                .as_ref()
                .is_some_and(|i| !i.matches_catalog(&self.meetings))
        {
            f.index = None;
        }
        if query.is_empty() {
            f.worker.cancel(Consumer::Finder);
            f.pending = None;
            return;
        }
        let generation = core::mutation_generation();
        let rebuild = f
            .index
            .as_ref()
            .is_none_or(|index| index.version().mutation_generation != generation);
        if rebuild {
            let current = |index: &&Arc<core::SearchIndex>| {
                index.version().mutation_generation == generation
                    && index.matches_catalog(&self.meetings)
            };
            let accepted = self
                .finder_index
                .as_ref()
                .map(AsRef::as_ref)
                .filter(current);
            f.index = accepted
                .or_else(|| self.finder_fallback.as_ref().filter(current))
                .cloned();
            if f.index.is_none() {
                let index = Arc::new(core::SearchIndex::deferred(
                    Arc::new(self.meetings.clone()),
                    core::SearchIndexVersion {
                        catalog_epoch: 0,
                        mutation_generation: generation,
                        visibility_generation: 0,
                    },
                ));
                self.finder_fallback = Some(index.clone());
                f.index = Some(index);
            }
        }
        if refresh || rebuild {
            f.tasks = Arc::new(if self.config.features.tasks {
                let mut tasks = self.tasks.all.clone();
                for task in &mut tasks {
                    if task.manual || task.description.is_empty() {
                        continue;
                    }
                    if let Some(todo) = self
                        .meetings
                        .get(task.meeting_rank.saturating_sub(1))
                        .filter(|m| m.id == task.meeting_id)
                        .and_then(|m| m.summary.todo.get(task.index))
                        && todo.id == task.stable_id
                        && todo.description.trim().is_empty()
                        && task.description == todo.full_title()
                        && task.title == todo.title()
                        && (!task.edited
                            || self
                                .tasks
                                .overrides
                                .match_task(&task.meeting_id, &todo.id, todo.text(), task.index)
                                .is_none_or(|edit| {
                                    edit.title.is_none() && edit.description.is_none()
                                }))
                    {
                        task.title = std::mem::take(&mut task.description);
                    }
                }
                tasks
            } else {
                Vec::new()
            });
        }
        f.pending = Some(f.worker.finder(
            f.index.as_ref().unwrap().clone(),
            f.tasks.clone(),
            query.into(),
        ));
    }

    pub(super) fn finder_poll(&mut self, tx: &mut Tx) -> bool {
        let mut changed = self.finder_receive();
        if changed
            && self
                .finder
                .as_ref()
                .is_some_and(|f| f.pending.is_none() && f.enter)
        {
            self.finder.as_mut().unwrap().enter = false;
            self.finder_run(0, tx);
        }
        changed |= self.finder_sync_new_meeting();
        changed
    }

    fn finder_sync_new_meeting(&mut self) -> bool {
        if self.finder.is_none() {
            return false;
        }
        let next = new_meeting_block(self).map(str::to_owned);
        if self
            .finder
            .as_ref()
            .is_none_or(|f| f.new_meeting_block == next)
        {
            return false;
        }
        self.finder_apply_new_meeting_block(next);
        true
    }

    fn finder_apply_new_meeting_block(&mut self, block: Option<String>) {
        let q = core::normalize_search_text(self.finder_query.text.trim());
        let typed = !q.is_empty();
        let Some(f) = self.finder.as_mut() else {
            return;
        };
        let entry = new_meeting_entry(block.as_deref());
        let matches = action_matches(&entry, &q);
        f.new_meeting_block = block;
        let selected = f.entries.get(f.cursor).map(|e| e.target.clone());
        match (
            f.entries
                .iter()
                .position(|e| e.target == Target::NewMeeting),
            matches,
        ) {
            (Some(i), true) => {
                f.entries[i] = entry;
            }
            (Some(i), false) => {
                f.entries.remove(i);
            }
            (None, true) => {
                let at = if typed {
                    f.entries
                        .iter()
                        .position(|e| e.target == Target::Ask)
                        .unwrap_or(f.entries.len())
                } else {
                    0
                };
                f.entries.insert(at, entry);
            }
            (None, false) => {}
        }
        f.cursor = selected
            .and_then(|t| f.entries.iter().position(|e| e.target == t))
            .unwrap_or(0);
    }

    fn finder_receive(&mut self) -> bool {
        let Some(f) = self.finder.as_mut() else {
            return false;
        };
        let Some(token) = f.pending else {
            return false;
        };
        if token.version.mutation_generation != core::mutation_generation() {
            self.finder_refresh();
            return true;
        }
        let Some(result) = f.worker.take(Consumer::Finder).filter(|r| r.token == token) else {
            return false;
        };
        f.pending = None;
        let selected = f
            .entries
            .get(f.cursor)
            .filter(|_| f.preserve || f.moved)
            .map(|e| e.target.clone());
        let mut pages = std::mem::take(&mut f.entries);
        pages.retain(|e| !e.search_row());
        let mut add = |section, hit: SearchHit, target| {
            if let Some(m) = self.meetings.iter().find(|m| m.id == hit.meeting_id) {
                f.entries.push(Entry {
                    section,
                    title: m.title.clone(),
                    detail: meeting_detail(m),
                    blocked: false,
                    hit: Some(hit),
                    task_excerpt: None,
                    target,
                });
            }
        };
        for hit in result.hits {
            let target = Target::Meeting(hit.meeting_id.clone());
            add("Meetings", hit, target);
        }
        for h in result
            .groups
            .transcript
            .into_iter()
            .chain(result.groups.notes)
        {
            let (section, target) = match h.target {
                core::SearchTarget::Transcript { line, speaker, .. } => (
                    "Transcript",
                    Target::Transcript(h.meeting_id.clone(), line, speaker),
                ),
                _ => ("Your notes", Target::Notes(h.meeting_id.clone())),
            };
            add(
                section,
                SearchHit {
                    meeting_id: h.meeting_id,
                    source: h.target.source(),
                    snippet: h.snippet,
                },
                target,
            );
        }
        if self.config.features.tasks {
            for h in result.groups.tasks {
                if let core::diary::Route::Task {
                    meeting, stable, ..
                } = h.route
                {
                    f.entries.push(Entry {
                        section: "Tasks",
                        title: h.title,
                        detail: String::new(),
                        blocked: false,
                        hit: None,
                        task_excerpt: Some((h.field, h.snippet)),
                        target: Target::Task(meeting, stable),
                    });
                }
            }
        }
        f.entries.extend(pages);
        f.cursor = selected
            .and_then(|target| f.entries.iter().position(|e| e.target == target))
            .unwrap_or(0);
        true
    }

    #[cfg(test)]
    pub(crate) fn wait_for_finder(&mut self) {
        let start = std::time::Instant::now();
        while self.finder.as_ref().is_some_and(|f| f.pending.is_some()) {
            assert!(start.elapsed().as_secs() < 10);
            self.finder_receive();
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    fn finder_move(&mut self, delta: isize, tx: &mut Tx) {
        let Some(f) = self.finder.as_mut() else {
            return;
        };
        let last = f.entries.len().saturating_sub(1) as isize;
        let next = (f.cursor as isize + delta).clamp(0, last) as usize;
        if next == f.cursor {
            return;
        }
        f.cursor = next;
        f.moved = true;
        f.enter = false;
        if let Some(entry) = f.entries.get(f.cursor) {
            tx.scroll_into_view(entry.key());
        }
    }

    /// Does what the row at `index` says, and closes the palette.
    fn finder_run(&mut self, index: usize, tx: &mut Tx) {
        let Some(target) = self
            .finder
            .as_ref()
            .and_then(|f| f.entries.get(index))
            .map(|e| e.target.clone())
        else {
            return;
        };
        if target == Target::NewMeeting {
            if let Some(reason) = new_meeting_block(self).map(str::to_owned) {
                if self
                    .finder
                    .as_ref()
                    .is_some_and(|f| f.new_meeting_block.as_deref() != Some(reason.as_str()))
                {
                    self.finder_apply_new_meeting_block(Some(reason.clone()));
                }
                self.show_toast_as(
                    ToastKind::Problem,
                    reason,
                    std::time::Duration::from_secs(4),
                    tx,
                );
                return;
            }
            self.close_finder();
            self.updates.listener_open.set(None);
            self.new_meeting();
            return;
        }
        self.close_finder();
        match target {
            Target::Company(id) => self.open_company(id),
            Target::Meeting(id) => self.select(&id, tx),
            Target::Notes(id) => {
                self.select(&id, tx);
                if self
                    .current()
                    .is_some_and(|m| m.id == id && !m.notes.is_empty())
                {
                    self.set_meeting_tab(super::meeting::Tab::Notes);
                    self.pending_scroll = None;
                    tx.scroll_to_y("meeting-scroll", 0.0);
                }
            }
            Target::Task(id, stable) => {
                if matches!(self.page(), Page::Home | Page::Check) {
                    self.open_task_by_identity(&id, &stable, 0);
                } else if let Err(reason) = self.try_open_task_by_identity(&id, &stable, 0) {
                    self.show_toast_as(
                        ToastKind::Problem,
                        reason,
                        std::time::Duration::from_secs(4),
                        tx,
                    );
                }
            }
            Target::Transcript(id, line, _) => {
                self.select(&id, tx);
                if self
                    .current()
                    .is_some_and(|m| m.id == id && line < m.lines.len())
                {
                    self.jump_line(line, None, tx);
                }
            }
            Target::Meetings => self.go_meetings(),
            Target::People => self.open_people(),
            Target::Tasks => {
                self.set_view(View::Tasks);
                self.nav_done();
            }
            Target::Memory => {
                self.open_memory();
                self.nav_done();
            }
            Target::Check => {
                self.open_check();
                self.nav_done();
            }
            Target::Settings(section) => {
                self.open_hex();
                if let Some(section) =
                    section.filter(|section| hex::settings::section_visible(self, *section))
                {
                    self.hex.section = section;
                }
                self.nav_done();
            }
            Target::NewMeeting => self.new_meeting(),
            Target::Ask => self.focus_ask(""),
            Target::Area(id) => self.set_filter(super::nav::Filter::Area(id)),
            Target::Project(name) => self.set_filter(super::nav::Filter::Project(name)),
            Target::Areas => self.set_filter(super::nav::Filter::Areas),
        }
    }

    /// Focuses the current Ask bar, falling back to the Meetings list.
    /// An empty `question` keeps the draft and its cursor.
    pub fn focus_ask(&mut self, question: &str) {
        if !matches!(self.page(), Page::Home | Page::Meetings | Page::Companies) || self.on_live() {
            self.go_meetings();
        }
        if !question.trim().is_empty() {
            self.question = TextEdit::new(question);
        }
        self.question.focused = true;
    }

    /// The typed text becomes a question in the Ask bar.
    fn finder_ask_query(&mut self) {
        if !self.has_agent() {
            return;
        }
        let question = self.finder_query.text.trim().to_string();
        self.close_finder();
        self.focus_ask(&question);
    }
}

/// The keys the palette owns: Up and Down, Enter, Tab and Escape. The box and the window both
/// call this, so the keys work whether or not the box still has focus.
pub fn key(s: &mut State, e: &KeyEvent, tx: &mut Tx) -> bool {
    if s.finder.is_none() {
        return false;
    }
    match e.key {
        Key::Escape => s.close_finder(),
        Key::Up => s.finder_move(-1, tx),
        Key::Down => s.finder_move(1, tx),
        Key::Enter => {
            let f = s.finder.as_mut().unwrap();
            if f.pending.is_some() && !f.moved {
                f.enter = true;
            } else {
                let at = f.cursor;
                s.finder_run(at, tx);
            }
        }
        Key::Tab => s.finder_ask_query(),
        _ => return false,
    }
    true
}

fn result_row(e: &Entry, active: bool, p: Palette) -> El {
    // A meeting needs two lines and its match; a page or an action reads on one line.
    let single =
        e.hit.is_none() && !e.blocked && !matches!(e.target, Target::Meeting(_) | Target::Task(..));
    let title = flat(&e.title);
    let mut text_col = col().grow(1.0).min_w(0.0).gap(1.0);
    if single {
        text_col = text_col.child(
            row()
                .gap(10.0)
                .items_center()
                .child(roles::NAME.line(title.as_str(), p.ink))
                .child(roles::META.line(&e.detail, p.faint).grow(1.0)),
        );
    } else if let Some((core::TaskField::Title, task)) = &e.task_excerpt {
        let (text, ranges) = flat_ranges(&task.text, &task.matches);
        text_col = text_col.child(
            highlighted(&text, &ranges, roles::NAME, p.ink, p.hit)
                .truncate()
                .min_w(0.0),
        );
    } else if let Some((_, task)) = &e.task_excerpt {
        text_col = text_col
            .child(roles::NAME.line(title.as_str(), p.ink))
            .child(excerpt(task, p));
    } else {
        text_col = text_col
            .child(roles::NAME.line(title.as_str(), p.ink))
            .child(if e.blocked {
                roles::META.wrap(&e.detail, p.faint)
            } else {
                roles::META.line(&e.detail, p.soft)
            });
    }
    if let Some(hit) = &e.hit {
        text_col = text_col.child(if matches!(e.target, Target::Meeting(_)) {
            snippet(hit, p)
        } else {
            excerpt(&hit.snippet, p)
        });
    }
    let mut r = row()
        .w_full()
        .gap(12.0)
        .items_center()
        .px(12.0)
        .py(if single { 7.0 } else { 8.0 })
        .radius(crate::ui::kit::tokens::corner(8.0))
        .child(text_col);
    if active {
        r = r.fill(p.chip).child(keycap("Enter", p));
    }
    let target = e.target.clone();
    let blocked = e.blocked;
    let label = if blocked {
        format!("{title} ({})", e.detail)
    } else {
        title
    };
    let mut row_el = pressable(r).key(e.key()).label(label).hover(p.chip);
    if blocked {
        row_el = row_el
            .help(e.detail.clone())
            .layer_opacity(
                if matches!(e.detail.as_str(), hex::CHECKING | hex::WAIT_FOR_STOP) {
                    1.0
                } else {
                    super::kit::button::DISABLED_OPACITY
                },
            )
            .aria_disabled(true)
            .aria_disabled_pressable(true);
    }
    row_el.on_press(move |s: &mut State, tx: &mut rune::Tx| {
        if let Some(i) = s
            .finder
            .as_ref()
            .and_then(|f| f.entries.iter().position(|e| e.target == target))
        {
            s.finder_run(i, tx);
        }
    })
}

fn hint(cap: &str, words: &str, p: Palette) -> El {
    row()
        .gap(6.0)
        .items_center()
        .child(keycap(cap, p))
        .child(roles::meta(words, p))
}

/// The palette over the whole window, or nothing while it is closed.
pub fn overlay(s: &State, k: &Kit, p: Palette, narrow: bool) -> Option<El> {
    let f = s.finder.as_ref()?;
    let has_results = !f.entries.is_empty();
    let has_agent = s.has_agent();
    let input = TextInput::new(&s.finder_query)
        .plain()
        .placeholder("\u{2009}Search or jump to")
        .label("Search notes, pages and actions")
        .height(52.0)
        .on_line_edit(|s: &mut State| &mut s.finder_query)
        .on_change(|s: &mut State, _| s.finder_changed())
        .on_key(key)
        .build(k)
        .key("finder-input")
        .px(8.0)
        .w_full();
    let mut list = col().w_full().px(6.0).pb(8.0);
    let mut section = "";
    for (i, e) in f.entries.iter().enumerate() {
        if e.section != section {
            section = e.section;
            list = list.child(
                roles::META
                    .bold()
                    .wrap(section, p.faint)
                    .px(12.0)
                    .pt(12.0)
                    .pb(4.0),
            );
        }
        list = list.child(result_row(e, i == f.cursor, p));
    }
    if !has_results && f.pending.is_none() {
        let mut empty = col()
            .px(12.0)
            .py(12.0)
            .gap(8.0)
            .child(roles::SMALL.wrap("Nothing matches.", p.soft));
        if has_agent {
            empty = empty.child(
                button(
                    "Ask your agent",
                    "finder-ask-query",
                    ButtonRole::Secondary,
                    p,
                )
                .self_start()
                .on_press(State::finder_ask_query),
            );
        }
        list = list.child(empty);
    }
    let mut foot = row().w_full().gap(16.0).items_center().px(16.0).py(9.0);
    if has_results {
        foot = foot.child(hint("Enter", "Open", p));
    }
    if has_agent {
        foot = foot.child(hint("Tab", "Ask your agent", p));
    }
    foot = foot.child(hint("Esc", "Close", p));
    let card = col()
        .key("finder-card")
        .w_full()
        .max_w(620.0)
        .radius(crate::ui::kit::tokens::corner(14.0))
        .fill(p.card)
        .border(1.0, p.line)
        .shadow(12.0, 40.0, p.shadow)
        .transition(motion::popover(Side::Bottom, Align::Center))
        .child(input)
        .child(hairline(p))
        .child(
            col()
                .key("finder-scroll")
                .w_full()
                .max_h(if narrow { 360.0 } else { 480.0 })
                .min_h(0.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(list),
        )
        .child(hairline(p))
        .child(foot);
    Some(
        col()
            .key("finder")
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .transition(motion::scrim())
            .child(
                el().key("finder-scrim")
                    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .fill(p.scrim)
                    .on_press(|s: &mut State| s.close_finder()),
            )
            .child(
                col()
                    .pin(
                        Some(0.0),
                        Some(if narrow { 56.0 } else { 84.0 }),
                        Some(0.0),
                        None,
                    )
                    .items_center()
                    .px(if narrow { 10.0 } else { 20.0 })
                    .child(card),
            ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finder_first_rows_match_full_search() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.meetings = ["budgeting", "budegt", "rebudget", "budget"]
            .into_iter()
            .cycle()
            .take(16)
            .enumerate()
            .map(|(i, title)| {
                super::super::perf_meeting(
                    i.to_string(),
                    title.into(),
                    chrono::Local::now(),
                    Default::default(),
                )
            })
            .collect();
        state.open_finder();
        for query in ["budget", "budg", "budegt", "udge", "missing"] {
            state.finder_query.text = query.into();
            state.finder_changed();
            state.wait_for_finder();
            let rows: Vec<_> = state
                .finder
                .as_ref()
                .unwrap()
                .entries
                .iter()
                .filter_map(|entry| entry.hit.clone())
                .collect();
            let expected: Vec<_> = core::search(&state.meetings, query)
                .into_iter()
                .take(MEETING_ROWS)
                .collect();
            assert_eq!(rows, expected);
        }
    }

    #[test]
    fn new_note_action_matches_note_meeting_and_record() {
        crate::test_paths::isolate();
        let mut state = State::new();
        crate::ui::hex::notes_stop_tests::set_listener_ready(&mut state, true);
        struct NativeReady;
        impl Drop for NativeReady {
            fn drop(&mut self) {
                sidenote::recorder::set_native_ready_for_tests(None);
            }
        }
        sidenote::recorder::set_native_ready_for_tests(Some(true));
        let _native_ready = NativeReady;
        for query in ["note", "meeting", "record"] {
            let matches: Vec<_> = entries(&state, query)
                .into_iter()
                .filter(|entry| matches!(&entry.target, Target::NewMeeting))
                .collect();
            assert_eq!(matches.len(), 1, "{query}");
            assert_eq!(matches[0].title, "New note");
        }
    }

    #[test]
    fn blocked_new_note_shows_reason_refuses_open_and_updates_when_ready() {
        crate::test_paths::isolate();
        struct NativeReady;
        impl Drop for NativeReady {
            fn drop(&mut self) {
                sidenote::recorder::set_native_ready_for_tests(None);
            }
        }
        sidenote::recorder::set_native_ready_for_tests(Some(true));
        let _native_ready = NativeReady;

        let mut state = State::new();
        super::super::updates::settings_fixture(&mut state);
        state.listener_probed(
            Some(sidenote::updates::ListenerStatus {
                ready: false,
                preparing: true,
                error: None,
            }),
            None,
        );

        let mut rt = rune::Runtime::new(
            state,
            |s: &State, _| {
                let p = super::super::theme::palette(true);
                overlay(s, &super::super::theme::kit(&p), p, false).unwrap_or_else(el)
            },
            (1280.0, 900.0),
            rune::Env::default(),
        );
        rt.on_key = Some(super::super::on_key);
        rt.update(|s, _| s.open_finder());
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);

        let reason = "Checking the meeting listener";
        let f = rt.state.finder.as_ref().expect("finder open");
        let new_note_idx = f
            .entries
            .iter()
            .position(|e| e.target == Target::NewMeeting)
            .expect("New note listed while blocked");
        assert_eq!(f.entries[new_note_idx].title, "New note");
        assert_eq!(f.entries[new_note_idx].detail, reason);
        assert!(f.entries[new_note_idx].blocked);

        let row_key = f.entries[new_note_idx].key();
        let elements = rt.elements();
        let row_el = elements
            .iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some(row_key.as_str()))
            .expect("New note row element");
        assert_eq!(
            row_el.label.as_deref(),
            Some(format!("New note ({reason})").as_str())
        );
        assert_eq!(row_el.help.as_deref(), Some(reason));
        assert!(
            rt.accessibility_tree().nodes.iter().any(|(_, node)| {
                node.author_id() == Some(row_key.as_str()) && node.is_disabled()
            })
        );

        rt.key(KeyEvent {
            key: Key::Enter,
            mods: rune::Mods::default(),
        });
        rt.frame(0.0);
        assert!(rt.state.finder.is_some());
        assert!(!rt.state.on_live());
        assert!(!rt.state.hex_record_busy());
        assert_eq!(
            rt.state.toast.as_ref().map(|(text, _)| text.as_str()),
            Some(reason)
        );

        let (x, y) = rt.find(row_key.as_str()).expect("New note row bounds");
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(rt.state.finder.is_some());
        assert!(!rt.state.on_live());
        assert!(!rt.state.hex_record_busy());

        rt.update(|s, tx| {
            s.finder_query.text = "note".into();
            s.finder_changed();
            s.wait_for_finder();
            let idx = s
                .finder
                .as_ref()
                .expect("finder open")
                .entries
                .iter()
                .position(|e| e.target == Target::NewMeeting)
                .expect("New note matches note");
            for _ in 0..idx {
                s.finder_move(1, tx);
            }
        });
        rt.update(|s, tx| {
            s.listener_probed(
                Some(sidenote::updates::ListenerStatus {
                    ready: true,
                    preparing: false,
                    error: None,
                }),
                None,
            );
            assert!(s.finder_poll(tx));
            assert!(!s.finder_poll(tx));
        });
        let f = rt.state.finder.as_ref().expect("finder open");
        let cleared = f
            .entries
            .iter()
            .find(|e| e.target == Target::NewMeeting)
            .expect("New note still listed");
        assert_eq!(cleared.detail, "Start recording");
        assert!(!cleared.blocked);
        assert_eq!(rt.state.finder_query.text, "note");
        assert_eq!(f.entries[f.cursor].target, Target::NewMeeting);
        assert!(f.pending.is_none());
    }

    #[test]
    fn a_blocked_new_note_toast_has_no_tick_and_the_next_success_has_one() {
        crate::test_paths::isolate();
        let mut state = State::new();
        super::super::updates::settings_fixture(&mut state);
        state.listener_probed(
            Some(sidenote::updates::ListenerStatus {
                ready: false,
                preparing: true,
                error: None,
            }),
            None,
        );
        let mut rt = rune::Runtime::new(
            state,
            super::super::view,
            (1280.0, 900.0),
            rune::Env::default(),
        );
        rt.on_key = Some(super::super::on_key);
        rt.update(|s, _| s.open_finder());
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let row = rt
            .state
            .finder
            .as_ref()
            .and_then(|f| {
                f.entries
                    .iter()
                    .position(|e| e.target == Target::NewMeeting)
            })
            .expect("New note listed while blocked");
        rt.update(|s, tx| {
            for _ in 0..row {
                s.finder_move(1, tx);
            }
        });
        let refuse = |rt: &mut rune::Runtime<State>| {
            rt.key(KeyEvent {
                key: Key::Enter,
                mods: rune::Mods::default(),
            });
        };
        let ticked = |rt: &mut rune::Runtime<State>, message: &str| {
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            let elements = rt.elements();
            let toast = elements
                .iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some("toast"))
                .expect("toast");
            let mut shown = elements
                .iter()
                .filter(|e| !e.exiting && e.path.starts_with(&toast.path));
            assert!(
                shown.clone().any(|e| e.text.as_deref() == Some(message)),
                "{message}"
            );
            shown.any(|e| e.key.as_deref() == Some("toast-tick"))
        };

        let reason = "Checking the meeting listener";
        refuse(&mut rt);
        assert!(!ticked(&mut rt, reason));
        rt.update(|s, tx| s.show_toast("Copied summary", tx));
        assert!(ticked(&mut rt, "Copied summary"));

        refuse(&mut rt);
        assert!(!ticked(&mut rt, reason));
        rt.update(|s, _| {
            s.toast = Some(("Device paired.".into(), std::time::Instant::now()));
        });
        assert!(ticked(&mut rt, "Device paired."));
    }

    #[test]
    fn legacy_company_is_available_in_picker_and_finder_before_migration() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.config.features.people = true;
        state.orgs = Default::default();
        state.companies.data = Default::default();
        state.companies.data.catalog.records.insert(
            "old".into(),
            core::companies::Company {
                id: "old".into(),
                name: "Cedar".into(),
                ..Default::default()
            },
        );
        assert_eq!(
            crate::ui::companies::person_company_choices(&state),
            vec![("old".to_owned(), "Cedar".to_owned())]
        );
        assert!(
            entries(&state, "cedar")
                .iter()
                .any(|entry| matches!(&entry.target, Target::Company(Some(id)) if id == "old"))
        );
    }

    #[test]
    fn palette_matches_all_companies_and_opens_company_by_name_or_domain() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.config.features.people = true;
        let mut orgs = sidenote::core::orgs::OrgsSnapshot::default();
        orgs.orgs.insert(
            "northstar".into(),
            meetings_domain::entity::Register::new(
                meetings_domain::PERSONAL_WORKSPACE_ID,
                sidenote::core::orgs::Organization {
                    name: "Northstar".into(),
                    domains: vec!["northstar.example".into()],
                    ..Default::default()
                },
            ),
        );
        state.orgs = std::sync::Arc::new(orgs);

        assert!(
            entries(&state, "all companies")
                .iter()
                .any(|entry| matches!(entry.target, Target::Company(None)))
        );
        assert!(
            !entries(&state, "nonexistent")
                .iter()
                .any(|entry| matches!(entry.target, Target::Company(_)))
        );

        let mut rt = rune::Runtime::new(
            state,
            |s: &State, _| {
                let p = super::super::theme::palette(true);
                overlay(s, &super::super::theme::kit(&p), p, false).unwrap_or_else(el)
            },
            (1280.0, 900.0),
            rune::Env::default(),
        );
        rt.on_key = Some(super::super::on_key);
        for query in ["northstar", "northstar.example"] {
            rt.update(|s, _| {
                s.companies.open = false;
                s.companies.selected = None;
                s.open_finder();
                s.finder_query.text = query.into();
                s.finder_changed();
                s.wait_for_finder();
            });
            rt.frame(0.2);
            assert!(matches!(
                rt.state
                    .finder
                    .as_ref()
                    .and_then(|f| f.entries.first())
                    .map(|e| &e.target),
                Some(Target::Company(Some(id))) if id == "northstar"
            ));
            rt.key(KeyEvent {
                key: Key::Enter,
                mods: rune::Mods::default(),
            });
            rt.frame(0.2);
            assert!(rt.state.finder.is_none());
            assert!(rt.state.companies.open);
            assert_eq!(rt.state.companies.selected.as_deref(), Some("northstar"));
        }

        rt.update(|s, _| {
            s.open_finder();
            s.finder_query.text = "nonexistent".into();
            s.finder_changed();
            s.wait_for_finder();
        });
        rt.frame(0.0);
        assert!(
            rt.elements()
                .iter()
                .any(|node| node.text.as_deref() == Some("Nothing matches."))
        );
    }

    #[test]
    fn open_finder_loads_saved_orgs_when_memory_is_empty() {
        crate::test_paths::isolate();
        let root = tempfile::tempdir().unwrap();
        let task_store = core::TaskStore::new(root.path().to_path_buf());
        task_store
            .update_org("savedco", |o| {
                o.name = "SavedCo".into();
                o.domains = vec!["savedco.example".into()];
            })
            .unwrap();
        let mut state = State::new();
        state.store = core::StateStore::new(root.path().to_path_buf());
        state.config.features.people = true;
        state.orgs = Default::default();

        state.open_finder();
        assert!(state.orgs.orgs.contains_key("savedco"));
        assert!(
            state
                .finder
                .as_ref()
                .expect("finder open")
                .entries
                .iter()
                .any(|e| matches!(&e.target, Target::Company(Some(id)) if id == "savedco"))
        );
    }

    #[test]
    fn hub_orgs_refresh_rebuilds_open_palette_and_opens_company() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.config.features.people = true;
        state.orgs = Default::default();

        let mut rt = rune::Runtime::new(
            state,
            |s: &State, _| {
                let p = super::super::theme::palette(true);
                overlay(s, &super::super::theme::kit(&p), p, false).unwrap_or_else(el)
            },
            (1280.0, 900.0),
            rune::Env::default(),
        );
        rt.on_key = Some(super::super::on_key);
        rt.update(|s, _| {
            s.open_finder();
            s.finder_query.text = "northstar".into();
            s.finder_changed();
            s.wait_for_finder();
        });
        rt.frame(0.2);
        assert!(
            rt.elements()
                .iter()
                .any(|node| node.text.as_deref() == Some("Nothing matches."))
        );

        let mut orgs = sidenote::core::orgs::OrgsSnapshot::default();
        orgs.orgs.insert(
            "northstar".into(),
            meetings_domain::entity::Register::new(
                meetings_domain::PERSONAL_WORKSPACE_ID,
                sidenote::core::orgs::Organization {
                    name: "Northstar".into(),
                    domains: vec!["northstar.example".into()],
                    ..Default::default()
                },
            ),
        );
        rt.update(|s, _| {
            let _pin = super::super::pin_mutation_generation();
            let applied = s.apply_hub_result(super::super::refresh::HubResult {
                generation: super::super::mutation_generation(),
                read_seq: sidenote::core::orgs::next_read_seq(),
                options: s.refresh_options(),
                graph: None,
                orgs: Some(std::sync::Arc::new(orgs)),
                chats: None,
            });
            assert!(applied);
            assert_eq!(s.finder_query.text, "northstar");
            s.wait_for_finder();
        });
        rt.frame(0.2);
        assert!(matches!(
            rt.state
                .finder
                .as_ref()
                .and_then(|f| f.entries.first())
                .map(|e| &e.target),
            Some(Target::Company(Some(id))) if id == "northstar"
        ));
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: rune::Mods::default(),
        });
        rt.frame(0.2);
        assert!(rt.state.finder.is_none());
        assert!(rt.state.companies.open);
        assert_eq!(rt.state.companies.selected.as_deref(), Some("northstar"));
    }

    #[test]
    fn hub_orgs_refresh_preserves_highlighted_target() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.config.features.people = true;
        let mut initial = sidenote::core::orgs::OrgsSnapshot::default();
        initial.orgs.insert(
            "zeta".into(),
            meetings_domain::entity::Register::new(
                meetings_domain::PERSONAL_WORKSPACE_ID,
                sidenote::core::orgs::Organization {
                    name: "Zeta".into(),
                    ..Default::default()
                },
            ),
        );
        state.orgs = std::sync::Arc::new(initial);
        state.open_finder();
        let before_index = state
            .finder
            .as_ref()
            .and_then(|f| {
                f.entries
                    .iter()
                    .position(|e| matches!(&e.target, Target::Company(Some(id)) if id == "zeta"))
            })
            .expect("zeta row present");
        state.finder.as_mut().unwrap().cursor = before_index;

        let mut updated = sidenote::core::orgs::OrgsSnapshot::default();
        for (id, name) in [("alpha", "Alpha"), ("zeta", "Zeta")] {
            updated.orgs.insert(
                id.into(),
                meetings_domain::entity::Register::new(
                    meetings_domain::PERSONAL_WORKSPACE_ID,
                    sidenote::core::orgs::Organization {
                        name: name.into(),
                        ..Default::default()
                    },
                ),
            );
        }
        let _pin = super::super::pin_mutation_generation();
        let applied = state.apply_hub_result(super::super::refresh::HubResult {
            generation: super::super::mutation_generation(),
            read_seq: sidenote::core::orgs::next_read_seq(),
            options: state.refresh_options(),
            graph: None,
            orgs: Some(std::sync::Arc::new(updated)),
            chats: None,
        });
        assert!(applied);
        let f = state.finder.as_ref().expect("finder still open");
        assert_eq!(f.cursor, before_index + 1);
        assert_eq!(
            f.entries[f.cursor].target,
            Target::Company(Some("zeta".into()))
        );
    }

    #[test]
    fn finder_lists_only_live_orgs_without_catalog_records() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.config.features.people = true;
        let mut orgs = sidenote::core::orgs::OrgsSnapshot::default();
        for (id, archived) in [("relay", false), ("hidden", true)] {
            orgs.orgs.insert(
                id.into(),
                meetings_domain::entity::Register::new(
                    meetings_domain::PERSONAL_WORKSPACE_ID,
                    sidenote::core::orgs::Organization {
                        name: "Cedar".into(),
                        domains: vec!["trees.example".into()],
                        aliases: vec!["Pine".into()],
                        archived,
                        ..Default::default()
                    },
                ),
            );
        }
        state.orgs = std::sync::Arc::new(orgs);
        for query in ["cedar", "trees.example", "pine"] {
            let ids: Vec<_> = entries(&state, query)
                .into_iter()
                .filter_map(|entry| match entry.target {
                    Target::Company(id) => id,
                    _ => None,
                })
                .collect();
            assert_eq!(ids, ["relay"]);
        }
    }

    #[test]
    fn empty_results_offer_ask_by_pointer_or_tab() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.ask_settings.connection.settings.enabled = true;
        state.open_finder();
        let mut rt = rune::Runtime::new(
            state,
            |s: &State, _| {
                let p = super::super::theme::palette(true);
                overlay(s, &super::super::theme::kit(&p), p, true).unwrap_or_else(el)
            },
            (390.0, 900.0),
            rune::Env::default(),
        );
        rt.frame(0.0);
        let has_open_hint = |rt: &rune::Runtime<State>| {
            rt.elements()
                .iter()
                .any(|node| node.text.as_deref() == Some("Open"))
        };
        assert!(has_open_hint(&rt));
        assert!(rt.find("finder-ask-query").is_none());

        const QUERY: &str = "zebra";
        for by_pointer in [true, false] {
            rt.update(|s, _| {
                s.open_finder();
                s.finder_query.text = format!(" {QUERY} ");
                s.finder_changed();
                s.wait_for_finder();
            });
            rt.frame(0.2);
            assert!(!has_open_hint(&rt));
            let (x, y) = rt.find("finder-ask-query").expect("empty-state Ask button");
            if by_pointer {
                rt.pointer_move(x, y);
                rt.pointer_down(x, y);
                rt.pointer_up(x, y);
            } else {
                rt.key(KeyEvent {
                    key: Key::Tab,
                    mods: rune::Mods::default(),
                });
            }
            rt.frame(0.2);
            assert!(rt.state.finder.is_none());
            assert!(rt.state.page() == Page::Home);
            assert_eq!(rt.state.question.text, QUERY);
            assert!(rt.state.question.focused);
        }
    }

    #[test]
    fn finder_flattens_meeting_titles_labels_and_keeps_match_ranges() {
        crate::test_paths::isolate();
        for raw in ["Supplier\ncatch up", "Supplier\r\ncatch up"] {
            let mut state = State::new();
            state.meetings = vec![super::super::perf_meeting(
                "synthetic-1".into(),
                raw.into(),
                chrono::Local::now(),
                Default::default(),
            )];
            let mut rt = rune::Runtime::with_text(
                state,
                |s: &State, _| {
                    let p = super::super::theme::palette(true);
                    overlay(s, &super::super::theme::kit(&p), p, false).unwrap_or_else(el)
                },
                (1280.0, 900.0),
                rune::Env::default(),
                rune::text::TextSystem::new(
                    crate::ui::theme::fonts(),
                    (crate::ui::theme::SANS, "Inter Variable"),
                ),
            );
            rt.update(|s, _| s.open_finder());
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);

            let recent_idx = rt
                .state
                .finder
                .as_ref()
                .expect("finder open")
                .entries
                .iter()
                .position(|e| e.target == Target::Meeting("synthetic-1".into()))
                .expect("recent meeting entry");
            let recent_key = rt.state.finder.as_ref().unwrap().entries[recent_idx].key();
            let elements = rt.elements();
            let recent_row = elements
                .iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some(recent_key.as_str()))
                .unwrap_or_else(|| panic!("missing {recent_key}"));
            assert_eq!(
                recent_row.label.as_deref(),
                Some("Supplier catch up"),
                "recent {raw:?}"
            );
            let recent_text = elements
                .iter()
                .find(|e| {
                    !e.exiting
                        && e.path.starts_with(&recent_row.path)
                        && e.text.as_deref() == Some("Supplier catch up")
                })
                .unwrap_or_else(|| panic!("missing recent title for {raw:?}"));
            assert!(
                recent_text.rect[3] <= roles::NAME.lh + 1.0,
                "recent {raw:?}: {:?}",
                recent_text.rect
            );

            rt.update(|s, _| {
                s.finder_query.text = "catch".into();
                s.finder_changed();
                s.wait_for_finder();
            });
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);

            let finder = rt.state.finder.as_ref().expect("finder open");
            assert_eq!(
                finder.entries[0].target,
                Target::Meeting("synthetic-1".into())
            );
            let hit = finder.entries[0].hit.as_ref().expect("meeting title hit");
            assert_eq!(hit.source, core::SearchSource::Title);
            let (flat_text, ranges) =
                super::super::list::flat_ranges(&hit.snippet.text, &hit.snippet.matches);
            assert_eq!(flat_text, "Supplier catch up");
            assert_eq!(ranges, vec![9..14]);
            assert_eq!(&flat_text[ranges[0].clone()], "catch");

            let elements = rt.elements();
            let row = elements
                .iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some(recent_key.as_str()))
                .expect("missing meeting row");
            assert_eq!(
                row.label.as_deref(),
                Some("Supplier catch up"),
                "search {raw:?}"
            );
            let shown: Vec<_> = elements
                .iter()
                .filter(|e| {
                    !e.exiting
                        && e.path.starts_with(&row.path)
                        && e.text.as_deref() == Some("Supplier catch up")
                })
                .collect();
            assert_eq!(shown.len(), 2, "expected title and snippet for {raw:?}");
            for node in shown {
                assert!(
                    node.rect[3] <= roles::NAME.lh + 1.0,
                    "search {raw:?}: {:?}",
                    node.rect
                );
            }
            assert!(
                !elements.iter().any(|e| {
                    !e.exiting
                        && e.path.starts_with(&row.path)
                        && e.text.as_deref().is_some_and(|t| t.contains(['\n', '\r']))
                }),
                "search {raw:?}: raw line break remained"
            );
            assert_eq!(rt.state.meetings[0].title, raw);
        }
    }

    #[test]
    fn finder_finds_a_project_by_the_name_shown() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.config.features.projects = true;
        for name in [
            "Contoso\nautumn review",
            "Contoso\r\nautumn review",
            "Contoso  autumn review",
        ] {
            state.areas.catalog.projects.insert(
                "contoso".into(),
                core::areas::Project {
                    schema_version: 1,
                    id: "contoso".into(),
                    name: name.into(),
                    area_id: None,
                    status: core::areas::Status::Active,
                    converted_to: None,
                    extra: Default::default(),
                },
            );
            for typed in ["contoso autumn", "Contoso  autumn"] {
                assert!(
                    entries(&state, typed)
                        .iter()
                        .any(|e| matches!(&e.target, Target::Project(found) if found == name)),
                    "{name:?} {typed:?}"
                );
            }
        }
        let targets = |query: &str| -> Vec<Target> {
            entries(&state, query)
                .into_iter()
                .map(|e| e.target)
                .collect()
        };
        assert_eq!(targets("  "), targets(""));
    }

    #[test]
    fn pending_enter_tracks_the_query_and_explicit_selection() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.meetings = [
            ("northwind", "Northwind Notes"),
            ("contoso", "Contoso Notes"),
        ]
        .into_iter()
        .map(|(id, title)| {
            super::super::perf_meeting(
                id.into(),
                title.into(),
                chrono::Local::now(),
                Default::default(),
            )
        })
        .collect();
        let mut rt = rune::Runtime::new(
            state,
            |_: &State, _| el(),
            (390.0, 844.0),
            rune::Env::default(),
        );
        rt.update(|s, tx| {
            let type_query = |s: &mut State, q: &str| {
                s.finder_query.text = q.into();
                s.finder_changed();
            };
            let deliver = |s: &mut State, tx: &mut Tx| {
                let start = std::time::Instant::now();
                while s.finder.as_ref().is_some_and(|f| f.pending.is_some()) {
                    assert!(start.elapsed().as_secs() < 10);
                    s.finder_poll(tx);
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
            };
            s.open_finder();
            type_query(s, "Northwind");
            key(s, &Key::Enter.into(), tx);
            type_query(s, "Contoso");
            deliver(s, tx);
            assert!(s.selected.is_none());
            assert_eq!(
                s.finder.as_ref().unwrap().meeting_ids().collect::<Vec<_>>(),
                ["contoso"]
            );
            type_query(s, "Notes");
            key(s, &Key::Enter.into(), tx);
            assert!(s.finder.is_some());
            deliver(s, tx);
            assert_eq!(s.selected.as_deref(), Some("northwind"));
            s.open_finder();
            type_query(s, "Note");
            deliver(s, tx);
            let f = s.finder.as_ref().unwrap();
            let count = f.meeting_ids().count();
            assert_eq!(count, 2);
            let index = f.index.clone().unwrap();
            type_query(s, "Notes");
            let f = s.finder.as_ref().unwrap();
            assert_eq!(f.meeting_ids().count(), count);
            let next = f.index.as_ref().unwrap();
            if index.version() == next.version() {
                assert!(Arc::ptr_eq(&index, next));
            }
            key(s, &Key::Down.into(), tx);
            key(s, &Key::Enter.into(), tx);
            assert!(s.finder.is_none());
            assert_eq!(s.selected.as_deref(), Some("contoso"));
            s.open_finder();
            type_query(s, "Northwind");
            key(s, &Key::Enter.into(), tx);
            key(s, &Key::Escape.into(), tx);
            s.open_finder();
            type_query(s, "Notes");
            deliver(s, tx);
            assert_eq!(s.selected.as_deref(), Some("contoso"));
            s.meetings.remove(0);
            s.finder_refresh();
            assert_eq!(
                s.finder.as_ref().unwrap().meeting_ids().collect::<Vec<_>>(),
                ["contoso"]
            );
        });
    }

    fn open_search_result(
        width: f32,
        tabs: bool,
        from_transcript: bool,
        empty: bool,
        target: Target,
    ) {
        use crate::ui::meeting::{self, Tab};
        crate::test_paths::isolate();
        let mut state = State::new();
        state.meeting_ui.tabs = tabs;
        state.app_w.set(width);
        let mut m = super::super::perf_meeting(
            "northwind".into(),
            "Northwind".into(),
            chrono::Local::now(),
            Default::default(),
        );
        m.notes = "Northwind planning".into();
        m.transcript_raw = "[00:00:02.000] Them (English): Planning".into();
        m.lines = core::parse_transcript(&m.transcript_raw).into();
        m.rebuild_search();
        state.meetings = vec![m];
        let mut rt = rune::Runtime::with_text(
            state,
            |s: &State, _| {
                let p = crate::ui::theme::palette(true);
                meeting::pane(
                    s,
                    &crate::ui::theme::kit(&p),
                    p,
                    s.app_w.get() < 600.0,
                    &mut Vec::new(),
                )
            },
            (width, 844.0),
            rune::Env::default(),
            rune::text::TextSystem::new(
                crate::ui::theme::fonts(),
                (crate::ui::theme::SANS, "Inter Variable"),
            ),
        );
        let notes = matches!(target, Target::Notes(_)) && !empty;
        let expected = if notes { Tab::Notes } else { Tab::Summary };
        rt.update(|s, tx| {
            if from_transcript {
                s.select("northwind", tx);
                s.finish_meeting_switch();
                s.set_meeting_tab(Tab::Transcript);
                assert_eq!(s.meeting_tab, Tab::Transcript);
            }
            s.open_finder();
            s.finder_query.text = "Northwind".into();
            s.finder_changed();
            s.wait_for_finder();
            let row = s
                .finder
                .as_ref()
                .unwrap()
                .entries
                .iter()
                .position(|e| e.target == target)
                .unwrap();
            for _ in 0..row {
                assert!(key(s, &Key::Down.into(), tx));
            }
            if empty {
                s.meetings[0].notes.clear();
            }
            assert!(key(s, &Key::Enter.into(), tx));
            assert_eq!(s.selected.as_deref(), Some("northwind"));
            assert_eq!(s.meeting_tab, expected);
            s.finish_meeting_switch();
            assert_eq!(s.meeting_tab, expected);
        });
        rt.frame(0.0);
        assert_eq!(
            rt.elements()
                .iter()
                .any(|e| !e.exiting && e.key.as_deref() == Some("sec-your-notes")),
            notes
        );
    }

    #[test]
    fn notes_result_survives_switch_in_both_layouts_and_narrow_windows() {
        for width in [390.0, 1280.0] {
            for tabs in [false, true] {
                open_search_result(width, tabs, false, false, Target::Notes("northwind".into()));
            }
        }
    }

    #[test]
    fn notes_result_leaves_the_open_transcript() {
        open_search_result(390.0, false, true, false, Target::Notes("northwind".into()));
    }

    #[test]
    fn emptied_notes_result_opens_the_meeting() {
        open_search_result(390.0, false, false, true, Target::Notes("northwind".into()));
    }

    #[test]
    fn meeting_result_still_opens_summary() {
        open_search_result(
            390.0,
            false,
            false,
            false,
            Target::Meeting("northwind".into()),
        );
    }

    #[test]
    fn tasks_that_arrive_while_the_finder_is_open_are_found() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.config.features.tasks = true;
        let mut m = super::super::perf_meeting(
            "northwind".into(),
            "Weekly review".into(),
            chrono::Local::now(),
            Default::default(),
        );
        m.summary.todo.push(core::Todo {
            task: "Send the Fabrikam quote".into(),
            id: "northwind-task".into(),
            ..Default::default()
        });
        state.meetings = vec![m];
        state.tasks.all.clear();
        state.open_finder();
        state.finder_query.text = "Fabrikam quote".into();
        state.finder_changed();
        state.wait_for_finder();
        let has_task = |s: &State| {
            s.finder
                .as_ref()
                .unwrap()
                .entries
                .iter()
                .any(|e| matches!(e.target, Target::Task(..)))
        };
        assert!(!has_task(&state));
        state.refresh_areas();
        crate::ui::area_scene::wait(&mut state);
        state.wait_for_finder();
        assert!(has_task(&state));
    }

    fn task_search(view: View) -> State {
        let mut s = State::new();
        s.config.features.tasks = true;
        s.go_home();
        s.view = view;
        let mut meeting = super::super::perf_meeting(
            "mistvale".into(),
            "Weekly review".into(),
            chrono::Local::now(),
            Default::default(),
        );
        for (id, task) in [("first", "Review notes"), ("second", "Ship cobalt")] {
            meeting.summary.todo.push(core::Todo {
                id: id.into(),
                task: task.into(),
                ..Default::default()
            });
        }
        s.meetings = vec![meeting];
        s.tasks.all = core::build_tasks(
            &s.meetings,
            &Default::default(),
            &Default::default(),
            &s.tasks.overrides,
            &Default::default(),
        );
        s.tasks.items = s.tasks.all.clone();
        if view == View::Tasks {
            assert!(s.open_task("mistvale", 0));
            s.tasks.inputs.owner.text = "Rowan".into();
        }
        s.check.diary_return = Some("diary-origin".into());
        s.open_finder();
        s.finder_query.text = "cobalt".into();
        s.finder_changed();
        s.wait_for_finder();
        let f = s.finder.as_ref().unwrap();
        assert!(matches!(f.entries[f.cursor].target, Target::Task(..)));
        s
    }

    fn enter_task_result(state: State) -> rune::Runtime<State> {
        let mut rt = rune::Runtime::new(state, |_, _| el(), (1280.0, 900.0), rune::Env::default());
        rt.update(|s, tx| {
            assert!(key(s, &Key::Enter.into(), tx));
            assert!(s.finder.is_none());
        });
        rt
    }

    #[test]
    fn stale_task_results_report_on_the_originating_page() {
        crate::test_paths::isolate();
        for view in [View::People, View::Meetings, View::Home] {
            let mut s = task_search(view);
            if view == View::Meetings {
                s.tasks.all.extend_from_within(..);
            } else {
                s.tasks.all.clear();
            }
            let mut rt = enter_task_result(s);
            let s = &mut rt.state;
            assert_eq!(s.view, view);
            assert!(s.tasks.panel.is_none());
            assert_eq!(s.check.diary_return.as_deref(), Some("diary-origin"));
            let reason = "Source unavailable. Open Tasks to browse current work.";
            if view == View::Home {
                assert_eq!(s.check.notice.as_deref(), Some(reason));
            } else {
                assert_eq!(s.toast_kind(), ToastKind::Problem);
                assert_eq!(s.toast.as_ref().unwrap().0, reason);
                s.go_home();
                assert!(s.check.notice.is_none());
            }
        }
    }

    #[test]
    fn finder_keeps_a_blocking_owner_draft_and_unrelated_diary_notice() {
        crate::test_paths::isolate();
        let mut s = task_search(View::Tasks);
        s.check.notice = Some("Earlier diary notice".into());
        let rt = enter_task_result(s);
        let s = &rt.state;
        assert_eq!(s.toast_kind(), ToastKind::Problem);
        assert_eq!(
            s.toast.as_ref().unwrap().0,
            "Your task draft is kept. Save or cancel it in Tasks first."
        );
        assert_eq!(s.view, View::Tasks);
        assert_eq!(s.tasks.inputs.owner.text, "Rowan");
        assert!(
            matches!(&s.tasks.panel, Some(super::super::tasks::Panel::Task((id, 0))) if id == "mistvale")
        );
        assert_eq!(s.check.diary_return.as_deref(), Some("diary-origin"));
        assert_eq!(s.check.notice.as_deref(), Some("Earlier diary notice"));
    }

    #[test]
    fn finder_opens_a_current_task_from_people_without_a_problem_toast() {
        crate::test_paths::isolate();
        let rt = enter_task_result(task_search(View::People));
        let s = &rt.state;
        assert_eq!(s.view, View::Tasks);
        assert!(
            matches!(&s.tasks.panel, Some(super::super::tasks::Panel::Task((id, 1))) if id == "mistvale")
        );
        assert!(s.check.diary_return.is_none());
        assert!(s.toast.is_none());
        assert!(s.check.notice.is_none());
    }

    #[test]
    fn task_rows_highlight_the_matching_field_and_open_with_enter() {
        crate::test_paths::isolate();
        let long = format!("{}cobalt export", "Review ".repeat(30));
        let explicit = [
            ("Ship cobalt", "", core::TaskField::Title),
            ("Ship report", "Check cobalt", core::TaskField::Description),
            (
                "Review cobalt details details details details tomorrow",
                "",
                core::TaskField::Title,
            ),
            (
                "One two three four five six cobalt",
                "",
                core::TaskField::Title,
            ),
            (
                "Review international documentation requirements cobalt",
                "",
                core::TaskField::Title,
            ),
            (long.as_str(), "", core::TaskField::Title),
        ]
        .into_iter()
        .map(|(title, description, field)| {
            let todo = core::Todo {
                title: title.into(),
                description: description.into(),
                ..Default::default()
            };
            (todo, None, title, description, field)
        });
        let legacy = core::Todo {
            task: "One two three four five six cobalt".into(),
            ..Default::default()
        };
        let edited = core::TaskOverride {
            title: Some("Ship report".into()),
            description: Some("Check cobalt draft".into()),
            ..Default::default()
        };
        let saved_title = core::TaskOverride {
            title: Some(legacy.title().into()),
            ..Default::default()
        };
        let saved_description = core::TaskOverride {
            description: Some(legacy.task.clone()),
            ..Default::default()
        };
        for (mut todo, edit, title, description, field) in explicit.chain([
            (
                legacy.clone(),
                None,
                legacy.text(),
                "",
                core::TaskField::Title,
            ),
            (
                legacy.clone(),
                Some(edited),
                "Ship report",
                "Check cobalt draft",
                core::TaskField::Description,
            ),
            (
                legacy.clone(),
                Some(saved_title),
                legacy.title(),
                legacy.text(),
                core::TaskField::Description,
            ),
            (
                legacy.clone(),
                Some(saved_description),
                legacy.title(),
                legacy.text(),
                core::TaskField::Description,
            ),
        ]) {
            let mut state = State::new();
            state.config.features.tasks = true;
            let mut meeting = super::super::perf_meeting(
                "mistvale".into(),
                "Weekly review".into(),
                chrono::Local::now(),
                Default::default(),
            );
            todo.id = "mistvale-task".into();
            let edited = edit.is_some();
            if let Some(mut edit) = edit {
                edit.task = Some(todo.text().into());
                let key = core::task_override_key(&meeting.id, &todo.id, todo.text(), 0);
                state
                    .tasks
                    .overrides
                    .tasks
                    .entry(meeting.id.clone())
                    .or_default()
                    .insert(key, edit);
            }
            meeting.summary.todo.push(todo);
            state.meetings = vec![meeting];
            state.tasks.all = core::build_tasks(
                &state.meetings,
                &Default::default(),
                &Default::default(),
                &state.tasks.overrides,
                &Default::default(),
            );
            assert_eq!(state.tasks.all[0].edited, edited);
            state.go_home();
            state.check.diary_return = Some("diary-stale".into());
            state.open_finder();
            state.finder_query.text = "cobalt".into();
            state.finder_changed();
            state.wait_for_finder();
            let mut rt = rune::Runtime::new(
                state,
                |s: &State, _| {
                    let p = super::super::theme::palette(true);
                    overlay(s, &super::super::theme::kit(&p), p, false).unwrap_or_else(el)
                },
                (1280.0, 900.0),
                rune::Env::default(),
            );
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            let f = rt.state.finder.as_ref().unwrap();
            let entry = &f.entries[f.cursor];
            let (source, snippet) = entry.task_excerpt.as_ref().unwrap();
            assert_eq!(*source, field);
            let (text, ranges) = flat_ranges(&snippet.text, &snippet.matches);
            assert_eq!(&text[ranges[0].clone()], "cobalt");
            if title == long {
                assert!(text.starts_with("..."));
            }
            let elements = rt.elements();
            let row_key = entry.key();
            let row = elements
                .iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some(row_key.as_str()))
                .unwrap();
            assert_eq!(row.label.as_deref(), Some(title));
            let lines: Vec<_> = elements
                .iter()
                .filter(|e| !e.exiting && e.path.starts_with(&row.path))
                .filter_map(|e| e.text.as_deref())
                .filter(|t| *t != "Enter")
                .collect();
            if field == core::TaskField::Title {
                assert_eq!(lines, [text.as_str()]);
            } else {
                assert_eq!(lines, [title, description]);
            }
            rt.update(|s, tx| {
                assert!(key(s, &Key::Enter.into(), tx));
                assert!(s.finder.is_none());
                assert!(matches!(&s.tasks.panel, Some(super::super::tasks::Panel::Task((id, 0))) if id == "mistvale"));
                assert!(s.check.diary_return.is_none());
            });
        }
    }

    #[test]
    fn grouped_keyboard_refresh_and_narrow_panel() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.config.features.tasks = true;
        let mut m = super::super::perf_meeting(
            "northwind".into(),
            "Notes ".repeat(12),
            chrono::Local::now(),
            Default::default(),
        );
        m.notes = "Notes ".repeat(20);
        m.transcript_raw = "[00:00:02.000] Them (English): Notes planning".into();
        m.lines = core::parse_transcript(&m.transcript_raw).into();
        m.summary.todo.push(core::Todo {
            task: "Notes planning".into(),
            id: "northwind-task".into(),
            ..Default::default()
        });
        m.rebuild_search();
        state.meetings = vec![m];
        state.tasks.all = core::build_tasks(
            &state.meetings,
            &Default::default(),
            &Default::default(),
            &Default::default(),
            &Default::default(),
        );
        state.open_finder();
        state.finder_query.text = "Notes".into();
        state.finder_changed();
        state.wait_for_finder();
        let mut rt = rune::Runtime::with_text(
            state,
            |s: &State, _| {
                let p = super::super::theme::palette(true);
                overlay(s, &super::super::theme::kit(&p), p, true).unwrap_or_else(el)
            },
            (390.0, 844.0),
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
        let card = elements
            .iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some("finder-card"))
            .unwrap();
        let rows: Vec<_> = elements
            .iter()
            .filter(|e| {
                !e.exiting
                    && e.key
                        .as_deref()
                        .is_some_and(|key| key.starts_with("finder-row-"))
            })
            .collect();
        assert_eq!(rows.len(), rt.state.finder.as_ref().unwrap().entries.len());
        assert!(rows.len() >= 5);
        for r in rows {
            assert!(
                r.rect[0] >= card.rect[0] - 1.0
                    && r.rect[0] + r.rect[2] <= card.rect[0] + card.rect[2] + 1.0
            );
        }
        rt.update(|s, tx| {
            for section in ["Meetings", "Transcript", "Your notes", "Tasks", "Pages"] {
                let f = s.finder.as_ref().unwrap();
                assert_eq!(f.entries[f.cursor].section, section);
                if section != "Pages" {
                    key(s, &Key::Down.into(), tx);
                }
            }
            for _ in 0..3 {
                key(s, &Key::Up.into(), tx);
            }
            let before = s.finder.as_ref().unwrap().entries.len();
            s.finder_refresh();
            assert_eq!(s.finder.as_ref().unwrap().entries.len(), before);
            s.wait_for_finder();
            assert_eq!(s.finder.as_ref().unwrap().cursor, 1);
            let extra = super::super::perf_meeting(
                "contoso".into(),
                "Notes and Contoso".into(),
                chrono::Local::now(),
                Default::default(),
            );
            s.meetings.insert(0, extra);
            s.finder_refresh();
            s.wait_for_finder();
            let f = s.finder.as_ref().unwrap();
            assert_eq!(f.cursor, 2);
            assert_eq!(
                f.entries[f.cursor].target,
                Target::Transcript("northwind".into(), 0, false)
            );
            key(s, &Key::Enter.into(), tx);
            assert_eq!(s.selected.as_deref(), Some("northwind"));
            assert_eq!(s.highlight, Some(0));
        });
    }
}
