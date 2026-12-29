use super::kit::card;
use super::kit::tokens::{Radius, Size, Space, corner, row_height};
use super::{
    State, ask, icons,
    list::flat,
    roles,
    tasks::View,
    theme::Palette,
    widgets::{
        home_page_shell, home_screen_header, notice_bar, page_notices, pressable,
        state::empty_state,
    },
};
use chrono::{DateTime, Datelike, Local, NaiveDate, Timelike, Utc};
use rune::{Color, El, col, el, row, text};
use rune_kit::Kit;
#[cfg(test)]
use sidenote::core::people;
use sidenote::core::{
    Meeting, TaskItem, TaskStatus, UNSORTED, home_rows, is_cleared, is_project,
    memory::{MemoryRecord, PendingProposal, ProposalOp, ProposalStatus, RecordStatus, RecordType},
};
use std::collections::HashSet;

fn greeting(hour: u32, owner: &str) -> String {
    let hello = match hour {
        0..12 => "Good morning",
        12..18 => "Good afternoon",
        _ => "Good evening",
    };
    match owner.split_whitespace().next() {
        Some(first) => format!("{hello}, {first}"),
        None => hello.into(),
    }
}

// The profile name the sidebar shows; engine_settings.owner_name is only a legacy import snapshot.
fn your_name(s: &State) -> &str {
    s.ai_notes
        .settings
        .as_ref()
        .map_or("", |n| n.your_name.trim())
}

#[cfg(test)]
fn task_counts(s: &State, today: NaiveDate) -> (usize, usize) {
    let t = &s.tasks;
    let (needs, _) = home_rows::task_sections(
        &t.all,
        your_name(s),
        &t.teams,
        &s.people.affiliations,
        t.cutoff,
        today,
    );
    (needs.len(), needs.iter().filter(|r| r.overdue).count())
}

fn counted_phrase(count: usize, singular: &str, plural: &str) -> String {
    format!("{count} {}", if count == 1 { singular } else { plural })
}

/// A count that opens a sentence: spelled out up to nine.
fn opening_count(count: usize, singular: &str, plural: &str) -> String {
    const WORDS: [&str; 10] = [
        "No", "One", "Two", "Three", "Four", "Five", "Six", "Seven", "Eight", "Nine",
    ];
    let noun = if count == 1 { singular } else { plural };
    WORDS.get(count).map_or_else(
        || format!("{count} {noun}"),
        |word| format!("{word} {noun}"),
    )
}

const HEADING: roles::Role = roles::Role {
    size: 14.0,
    lh: 22.0,
    ..roles::SMALL.bold()
};
const DAY_LINE: roles::Role = roles::Role {
    size: 14.0,
    lh: 22.0,
    ..roles::SMALL
};
const ROW: roles::Role = roles::Role {
    size: 13.0,
    lh: 20.0,
    ..roles::SMALL
};
const ROW_TIME: roles::Role = roles::Role {
    features: "'tnum' 1",
    ..ROW
};
const NEXT_TITLE: roles::Role = roles::Role {
    size: 13.5,
    ..ROW.bold()
};
const QUIET_LINE: roles::Role = roles::Role {
    size: 13.5,
    lh: 22.0,
    ..roles::SMALL
};
const HOME_RIGHT_COL: f32 = 320.0;
const HOME_COL_GAP: f32 = 56.0;
const SECTION_GAP: f32 = Space::X26;
const TIME_W: f32 = 38.0;
const RIGHT_SECTION_CAP: usize = 3;
/// Home is an overview: the rest of the list sits behind a link that opens Tasks or Memory.
const NEEDS_CAP: usize = 4;

fn today_meeting_counts(meetings: &[Meeting], now: DateTime<Local>) -> (usize, usize) {
    let today = now.date_naive();
    meetings
        .iter()
        .filter_map(|m| m.started)
        .filter(|started| started.date_naive() == today)
        .fold((0, 0), |(total, left), started| {
            (total + 1, left + usize::from(started > now))
        })
}

fn day_sentence(
    today: NaiveDate,
    meetings: (usize, usize),
    late: &[&TaskItem],
    tasks_enabled: bool,
    data_ready: bool,
) -> String {
    if !data_ready {
        return today.format("%A, %-d %B").to_string();
    }
    let count = |n| opening_count(n, "meeting", "meetings");
    let meetings_part = match meetings {
        (0, _) => "No meetings today".to_string(),
        (total, 0) => format!("{} recorded today", count(total)),
        (_, left) => format!("{} left today", count(left)),
    };
    if !tasks_enabled {
        return format!("{meetings_part}.");
    }
    let holding_up = match late {
        [] => return format!("{meetings_part}, and nothing is late."),
        [single] => {
            let title = single.title.trim();
            let subject = if title.is_empty() { "One task" } else { title };
            format!("{subject} is {}.", days_late(single.due_date, today))
        }
        many => format!(
            "{} late.",
            opening_count(many.len(), "task is", "tasks are")
        ),
    };
    format!("{meetings_part}. {holding_up}")
}

fn days_late(due: Option<NaiveDate>, today: NaiveDate) -> String {
    let days = due.map_or(1, |due| (today - due).num_days().max(1)) as usize;
    format!("{} late", counted_phrase(days, "day", "days"))
}

/// Text that keeps its full width while the text beside it is cut.
fn fixed(role: roles::Role, label: impl Into<String>, ink: Color) -> El {
    let label: String = label.into();
    text(label).font(role.style()).color(ink)
}

fn quiet_link(label: String, key: &str, p: Palette) -> El {
    pressable(
        fixed(roles::CONTROL, label, p.faint)
            .px(Space::X4)
            .radius(corner(5.0)),
    )
    .key(key)
    .hover(p.chip)
    .focus_ring(1.0, 0.0, p.accent)
}

/// A heading with an optional link whose own padding hangs past the text edge.
fn section(key: &str, title: &str, action: Option<El>, p: Palette) -> El {
    col().key(key).child(
        row()
            .items_center()
            .px(Space::X10)
            .mb(Space::X4)
            .gap(Space::X8)
            .child(HEADING.line(title, p.ink).grow(1.0))
            .children(action.map(|action| action.mr(-Space::X4))),
    )
}

/// The one row every Home list uses: an optional mark, a name, a detail that takes the room
/// left over, and a fact at the right edge. The detail starts from `detail_min`, so a long one cuts
/// the name only to keep that much of itself.
struct HomeRow {
    key: String,
    label: Option<String>,
    lead: Option<El>,
    name: Option<El>,
    detail: Option<(String, Color)>,
    detail_min: f32,
    meta: Option<El>,
}

impl HomeRow {
    fn el(self, p: Palette) -> El {
        let detail = match self.detail {
            Some((detail, ink)) => ROW.line(detail, ink),
            None => el(),
        };
        let r = pressable(row())
            .key(self.key)
            .w_full()
            .min_h(row_height(Size::ROW))
            .px(Space::X10)
            .gap(Space::X10)
            .items_center()
            .radius(corner(Radius::ROW))
            .hover(p.chip)
            .focus_ring(1.0, 0.0, p.accent)
            .children(self.lead)
            .children(self.name)
            .child(detail.w(0.0).min_w(self.detail_min).grow(1.0))
            .children(self.meta);
        match self.label {
            Some(label) => r.label(label),
            None => r,
        }
    }
}

fn row_name(name: impl Into<String>, p: Palette) -> El {
    ROW.bold().line(name, p.ink)
}

fn time_until(start: DateTime<Local>, now: DateTime<Local>) -> String {
    let seconds = (start - now).num_seconds().max(1) as usize;
    let minutes = seconds.div_ceil(60);
    let (hours, minutes) = (minutes / 60, minutes % 60);
    let hours = (hours > 0).then(|| counted_phrase(hours, "hour", "hours"));
    let minutes = (minutes > 0).then(|| counted_phrase(minutes, "minute", "minutes"));
    let parts: Vec<_> = hours.into_iter().chain(minutes).collect();
    format!("In {}", parts.join(" "))
}

fn meeting_people(m: &Meeting) -> String {
    let people = m.summary.people.iter().map(|name| name.trim());
    let people: Vec<_> = people.filter(|name| !name.is_empty()).collect();
    people.join(", ")
}

fn meeting_time(role: roles::Role, start: DateTime<Local>, ink: Color) -> El {
    fixed(role, start.format("%H:%M").to_string(), ink)
        .w(TIME_W)
        .min_w(TIME_W)
}

fn next_meeting(
    m: &Meeting,
    key: &str,
    start: DateTime<Local>,
    now: DateTime<Local>,
    p: Palette,
) -> El {
    let people = meeting_people(m);
    let mut detail = time_until(start, now);
    if !people.is_empty() {
        detail.push_str(" \u{b7} ");
        detail.push_str(&people);
    }
    let copy = col()
        .grow(1.0)
        .min_w(0.0)
        .child(NEXT_TITLE.line(flat(&m.title), p.ink))
        .child(roles::SMALL.line(detail, p.soft));
    pressable(row())
        .key(key)
        .w_full()
        .items_center()
        .gap(Space::X10)
        .px(Space::X10)
        .py(Space::X10)
        .radius(corner(Radius::CARD))
        .hover(p.chip)
        .focus_ring(1.0, 0.0, p.accent)
        .child(meeting_time(ROW_TIME.bold(), start, p.accent))
        .child(copy)
}

fn meeting_section(
    meetings: &[Meeting],
    now: DateTime<Local>,
    has_today: bool,
    p: Palette,
) -> Option<El> {
    let today = now.date_naive();
    let (date, prefix, heading) = if has_today {
        (today, "home-today", "Today")
    } else {
        (today.succ_opt()?, "home-tomorrow", "Tomorrow")
    };
    let mut entries: Vec<_> = meetings
        .iter()
        .filter_map(|m| m.started.map(|start| (start, m)))
        .filter(|(start, _)| start.date_naive() == date)
        .collect();
    if entries.is_empty() {
        return None;
    }
    entries.sort_by_key(|(start, _)| *start);
    let next = entries
        .iter()
        .position(|(start, _)| has_today && *start > now);
    let rows = entries.into_iter().enumerate().map(|(index, (start, m))| {
        let key = format!("{prefix}-{}", m.id);
        let (id, origin) = (m.id.clone(), key.clone());
        let open = move |s: &mut State, tx: &mut rune::Tx| {
            s.open_check_citation(&id, origin.clone(), tx);
        };
        if Some(index) == next {
            return card::surface(p)
                .key("home-next")
                .my(Space::X4)
                .child(next_meeting(m, &key, start, now, p).on_press(open));
        }
        let past = start <= now;
        let people = meeting_people(m);
        let title = flat(&m.title);
        HomeRow {
            key,
            label: None,
            lead: Some(meeting_time(ROW_TIME, start, p.soft)),
            name: Some(if past {
                ROW.line(title, p.soft)
            } else {
                row_name(title, p)
            }),
            detail: (!past && !people.is_empty()).then_some((people, p.soft)),
            detail_min: 0.0,
            meta: (past && m.has_summary())
                .then(|| fixed(roles::CONTROL, "Notes ready", p.link.unwrap_or(p.ink))),
        }
        .el(p)
        .on_press(open)
    });
    Some(section(prefix, heading, None, p).children(rows))
}

/// Only free-form due text can be arbitrarily wide. Keep its full wording on the button.
fn task_meta(task: &TaskItem, due: Option<(String, Color)>, label: &mut String) -> Option<El> {
    let (due, ink) = due?;
    let due = flat(&due);
    let dated = task.due_date.is_some();
    label.push_str(if dated { ", " } else { ", due " });
    label.push_str(&due);
    if dated {
        return Some(fixed(roles::CONTROL, due, ink));
    }
    Some(roles::CONTROL.line(due, ink).max_w(112.0))
}

fn task_row(index: usize, task: &TaskItem, projects: bool, today: NaiveDate, p: Palette) -> El {
    let due = match short_due_label(task, today) {
        Some((_, true)) => Some((days_late(task.due_date, today), p.warn)),
        due => due.map(|(label, _)| (label, p.faint)),
    };
    let title = flat(&task.title);
    let mut label = format!("Open Tasks: {title}");
    let meta = task_meta(task, due, &mut label);
    let project = task.project.trim();
    let circle = el()
        .size(14.0, 14.0)
        .mx(Space::X1)
        .radius(7.0)
        .border(1.4, p.mark)
        .a11y_hidden();
    HomeRow {
        key: format!("home-task-{index}"),
        label: Some(label),
        lead: Some(circle),
        name: Some(row_name(title, p)),
        detail: (projects && !project.is_empty() && project != UNSORTED)
            .then(|| (project.to_string(), p.soft)),
        detail_min: 0.0,
        meta,
    }
    .el(p)
    .on_press(open_tasks)
}

fn open_tasks(s: &mut State) {
    s.set_view(View::Tasks);
    s.nav_done();
}

fn open_memory_at(s: &mut State, tab: super::memory::Tab, id: Option<&str>) {
    s.open_memory();
    if s.config.features.memory {
        s.show_memory_unfiltered(tab);
        if let Some(id) = id {
            let _ = s.try_open_memory_detail(id, false);
        }
    }
    s.nav_done();
}

fn open_memory_to_close(s: &mut State) {
    open_memory_at(s, super::memory::Tab::Review, None);
}

enum NeedsItem<'a> {
    Task(&'a TaskItem),
    Memory(&'a PendingProposal),
}

fn needs_items<'a>(
    needs: &[&'a TaskItem],
    proposals: &'a [PendingProposal],
    today: NaiveDate,
) -> (Vec<NeedsItem<'a>>, usize, usize) {
    let split = needs
        .iter()
        .position(|task| !task.is_overdue(today) && task.due_date != Some(today))
        .unwrap_or(needs.len());
    let (urgent, later) = needs.split_at(split);
    let mut visible = Vec::with_capacity(NEEDS_CAP);
    let mut shown_tasks = 0;
    let mut shown_memory = 0;
    for item in urgent
        .iter()
        .map(|task| NeedsItem::Task(task))
        .chain(proposals.iter().map(NeedsItem::Memory))
        .chain(later.iter().map(|task| NeedsItem::Task(task)))
        .take(NEEDS_CAP)
    {
        match item {
            NeedsItem::Task(_) => shown_tasks += 1,
            NeedsItem::Memory(_) => shown_memory += 1,
        }
        visible.push(item);
    }
    (
        visible,
        needs.len() - shown_tasks,
        proposals.len() - shown_memory,
    )
}

fn memory_needs_row(pp: &PendingProposal, p: Palette) -> El {
    let pr = &pp.proposal;
    let question = home_rows::tidy(pp.revision_text().unwrap_or(&pr.text));
    let what = pr
        .project
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let accessible = match what {
        Some(label) => format!("Open in Memory: {label}, {question}"),
        None => format!("Open in Memory: {question}"),
    };
    let id = pr.id.clone();
    HomeRow {
        key: format!("home-needs-memory-{}", pr.id),
        label: Some(accessible),
        lead: Some(icons::draw(&icons::MEMORY, 16.0, p.soft).a11y_hidden()),
        name: what.map(|what| row_name(what, p)),
        detail: Some((question, if what.is_some() { p.soft } else { p.body })),
        detail_min: 0.0,
        meta: None,
    }
    .el(p)
    .on_press(move |s: &mut State| open_memory_at(s, super::memory::Tab::Review, Some(&id)))
}

/// Each link's own 4px padding completes the 10px inset and the space after the comma.
fn needs_more_row(hidden_tasks: usize, hidden_memory: usize, p: Palette) -> Option<El> {
    if hidden_tasks == 0 && hidden_memory == 0 {
        return None;
    }
    let mut line = row().mt(Space::X6).px(Space::X6).items_center().flex_wrap();
    if hidden_tasks > 0 {
        let label = counted_phrase(hidden_tasks, "more task", "more tasks");
        line = line.child(quiet_link(label, "home-needs-more", p).on_press(open_tasks));
    }
    if hidden_tasks > 0 && hidden_memory > 0 {
        line = line.child(fixed(roles::CONTROL, ",", p.faint).ml(-Space::X4));
    }
    if hidden_memory > 0 {
        let label = format!("{hidden_memory} more to close");
        line = line
            .child(quiet_link(label, "home-needs-more-memory", p).on_press(open_memory_to_close));
    }
    Some(line)
}

fn needs_section(
    needs: &[&TaskItem],
    proposals: &[PendingProposal],
    projects: bool,
    today: NaiveDate,
    p: Palette,
) -> El {
    let (visible, hidden_tasks, hidden_memory) = needs_items(needs, proposals, today);
    let empty = visible.is_empty().then(|| {
        QUIET_LINE
            .line("Nothing right now.", p.soft)
            .px(Space::X10)
            .py(Space::X6)
    });
    let rows = visible
        .into_iter()
        .enumerate()
        .map(|(index, item)| match item {
            NeedsItem::Task(task) => task_row(index, task, projects, today, p),
            NeedsItem::Memory(pp) => memory_needs_row(pp, p),
        });
    section("home-needs-you", "Needs you", None, p)
        .children(empty)
        .children(rows)
        .children(needs_more_row(hidden_tasks, hidden_memory, p))
}

fn project_status(s: &State) -> Option<&'static str> {
    if s.areas.has_projects_snapshot() {
        None
    } else if s.areas.refresh_failed || s.areas.projects_unreadable {
        Some("Projects unavailable. Try reloading.")
    } else {
        Some("Loading projects...")
    }
}

fn right_section(
    key: &str,
    title: &str,
    all: String,
    all_key: &str,
    on_all: impl Fn(&mut State) + 'static,
    p: Palette,
) -> El {
    let all = quiet_link(all, all_key, p).on_press(on_all);
    section(key, title, Some(all), p)
}

fn task_in_right_column(
    s: &State,
    task: &TaskItem,
    today: NaiveDate,
    future: &HashSet<&str>,
) -> bool {
    s.config.features.tasks
        && !task.done
        && !is_cleared(task, s.tasks.cutoff)
        && !future.contains(task.meeting_id.as_str())
        && !task.title.trim().is_empty()
        && task
            .due_date
            .is_some_and(|d| d <= today + chrono::Duration::days(6))
}

fn short_due_label(task: &TaskItem, today: NaiveDate) -> Option<(String, bool)> {
    match task.due_date {
        Some(date) if date < today => Some(("Late".into(), true)),
        Some(date) if date == today => Some(("Today".into(), false)),
        Some(date) if (date - today).num_days() <= 6 => {
            Some((date.format("%a").to_string(), false))
        }
        Some(date) => Some((date.format("%-d %b").to_string(), false)),
        None => task
            .due
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(|v| (v.to_string(), false)),
    }
}

fn parse_memory_instant(updated_at: &str) -> Option<DateTime<Utc>> {
    let trimmed = updated_at.trim();
    if trimmed.is_empty() {
        return None;
    }
    DateTime::parse_from_rfc3339(trimmed)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

fn memory_record_date(updated_at: &str) -> Option<NaiveDate> {
    if let Some(dt) = parse_memory_instant(updated_at) {
        return Some(dt.with_timezone(&Local).date_naive());
    }
    updated_at
        .trim()
        .get(..10)
        .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
}

fn compare_memory_recency(a: &MemoryRecord, b: &MemoryRecord) -> std::cmp::Ordering {
    parse_memory_instant(&a.updated_at)
        .cmp(&parse_memory_instant(&b.updated_at))
        .then_with(|| a.id.cmp(&b.id))
}

/// Picks a project's Home line in priority order: overdue task, active question,
/// recent decision (yesterday/today), task due within 6 days, recent meeting (yesterday/today).
fn project_update(
    s: &State,
    project_name: &str,
    today: NaiveDate,
    now: DateTime<Local>,
    future: &HashSet<&str>,
) -> Option<(u8, String)> {
    let yesterday = today.pred_opt().unwrap_or(today);
    if let Some(task) = s
        .tasks
        .all
        .iter()
        .filter(|t| {
            t.is_overdue(today)
                && task_in_right_column(s, t, today, future)
                && is_project(&t.project, project_name)
        })
        .min_by_key(|t| t.due_date)
    {
        return Some((0, flat(&task.title)));
    }
    if s.config.features.memory
        && let Some(rec) = s
            .memory
            .records
            .iter()
            .filter(|r| {
                r.status == RecordStatus::Active
                    && r.record_type == RecordType::Question
                    && r.project
                        .as_deref()
                        .is_some_and(|proj| is_project(proj, project_name))
                    && r.text.as_deref().is_some_and(|t| !t.trim().is_empty())
            })
            .max_by(|a, b| compare_memory_recency(a, b))
        && let Some(text) = rec.text.as_deref().map(str::trim).filter(|t| !t.is_empty())
    {
        return Some((1, text.to_string()));
    }
    if s.config.features.memory
        && let Some(rec) = s
            .memory
            .records
            .iter()
            .filter(|r| {
                r.status == RecordStatus::Active
                    && r.record_type == RecordType::Decision
                    && r.project
                        .as_deref()
                        .is_some_and(|proj| is_project(proj, project_name))
                    && r.text.as_deref().is_some_and(|t| !t.trim().is_empty())
                    && memory_record_date(&r.updated_at)
                        .is_some_and(|d| d >= yesterday && d <= today)
            })
            .max_by(|a, b| compare_memory_recency(a, b))
        && let Some(text) = rec.text.as_deref().map(str::trim).filter(|t| !t.is_empty())
    {
        return Some((2, text.to_string()));
    }
    if let Some(task) = s
        .tasks
        .all
        .iter()
        .filter(|t| {
            task_in_right_column(s, t, today, future) && is_project(&t.project, project_name)
        })
        .min_by_key(|t| t.due_date)
    {
        return Some((3, flat(&task.title)));
    }
    if let Some(meeting) = s
        .meetings
        .iter()
        .filter(|m| {
            m.started
                .is_some_and(|at| at <= now && at.date_naive() >= yesterday)
                && !m.title.trim().is_empty()
                && s.nav
                    .meeting_project
                    .get(&m.id)
                    .is_some_and(|proj| is_project(proj, project_name))
        })
        .max_by_key(|m| m.started)
    {
        return Some((4, flat(&meeting.title)));
    }
    None
}

fn active_projects(
    s: &State,
    today: NaiveDate,
    now: DateTime<Local>,
    future: &HashSet<&str>,
    p: Palette,
) -> Option<El> {
    use super::projects_page::{project_dot_color, project_entries};
    if !s.config.features.projects {
        return None;
    }
    if let Some(status) = project_status(s) {
        return Some(
            right_section(
                "home-active-projects",
                "Projects",
                "All".into(),
                "home-all-projects",
                State::open_projects,
                p,
            )
            .child(ROW.wrap(status, p.faint).px(Space::X10).py(Space::X6)),
        );
    }
    let all_entries = project_entries(s);
    let total = all_entries.len();
    let mut rows: Vec<_> = all_entries
        .into_iter()
        .filter(|e| e.active)
        .filter_map(|e| {
            let (priority, detail) = project_update(s, &e.name, today, now, future)?;
            Some((e, priority, detail))
        })
        .collect();
    if rows.is_empty() {
        return None;
    }
    rows.sort_by_key(|(_, priority, _)| *priority);
    rows.truncate(RIGHT_SECTION_CAP);
    let mut section = right_section(
        "home-active-projects",
        "Projects",
        format!("All {total}"),
        "home-all-projects",
        State::open_projects,
        p,
    );
    for (e, _, detail) in rows {
        let id = e.id;
        let dot = project_dot_color(e.color_token.as_deref(), &id, p);
        let row_el = HomeRow {
            key: format!("home-project-{id}"),
            label: None,
            lead: Some(super::widgets::dot(8.0, dot).mx(4.0).a11y_hidden()),
            name: Some(row_name(e.name, p)),
            detail: Some((detail, p.soft)),
            detail_min: 0.0,
            meta: None,
        }
        .el(p)
        .on_press(move |s: &mut State| s.open_project_detail(Some(id.clone())));
        section = section.child(row_el);
    }
    Some(section)
}

fn open_teams(s: &mut State) {
    s.open_people();
    s.people.teams_open = true;
}

fn teams_section(s: &State, today: NaiveDate, future: &HashSet<&str>, p: Palette) -> Option<El> {
    if !s.config.features.people || s.tasks.teams.teams.is_empty() {
        return None;
    }
    let total = s.tasks.teams.teams.len();
    let mut rows: Vec<_> = s
        .tasks
        .teams
        .teams
        .iter()
        .filter_map(|team| {
            let task = s
                .tasks
                .all
                .iter()
                .filter(|t| task_in_right_column(s, t, today, future))
                .filter(|t| {
                    let owner_resolved = t
                        .owner
                        .as_deref()
                        .map(|name| s.people.affiliations.owner_name(name, &s.tasks.teams));
                    let resolved = s
                        .tasks
                        .teams
                        .resolve(owner_resolved.as_deref(), Some(t.team.as_str()));
                    resolved.eq_ignore_ascii_case(&team.name)
                        || t.team.eq_ignore_ascii_case(&team.name)
                })
                .min_by_key(|t| (!t.is_overdue(today), t.due_date))?;
            Some((team, task))
        })
        .collect();
    if rows.is_empty() {
        return None;
    }
    rows.sort_by_key(|(_, task)| (!task.is_overdue(today), task.due_date));
    rows.truncate(RIGHT_SECTION_CAP);
    let mut section = right_section(
        "home-teams",
        "Teams",
        format!("All {total}"),
        "home-all-teams",
        open_teams,
        p,
    );
    for (team, task) in rows {
        let key_id = if team.id.is_empty() {
            &team.name
        } else {
            &team.id
        };
        let row_el = team_row(key_id, &team.name, task, today, p);
        section = section.child(row_el);
    }
    Some(section)
}

fn team_row(key_id: &str, team: &str, task: &TaskItem, today: NaiveDate, p: Palette) -> El {
    let due = short_due_label(task, today)
        .map(|(label, is_late)| (label, if is_late { p.warn } else { p.faint }));
    let title = flat(&task.title);
    let mut label = format!("Open Teams: {team}, {title}");
    let meta = task_meta(task, due, &mut label);
    HomeRow {
        key: format!("home-team-{key_id}"),
        label: Some(label),
        lead: Some(icons::draw(&icons::PEOPLE, 16.0, p.soft).a11y_hidden()),
        name: Some(row_name(team, p)),
        detail: Some((title, p.soft)),
        detail_min: 100.0,
        meta,
    }
    .el(p)
    .on_press(open_teams)
}

fn recent_memory(s: &State, today: NaiveDate) -> Vec<&MemoryRecord> {
    if !s.config.features.memory {
        return Vec::new();
    }
    let yesterday = today.pred_opt().unwrap_or(today);
    s.memory
        .records
        .iter()
        .filter(|r| {
            r.status == RecordStatus::Active
                && r.record_type != RecordType::Question
                && r.text.as_deref().is_some_and(|t| !t.trim().is_empty())
                && memory_record_date(&r.updated_at).is_some_and(|d| d >= yesterday && d <= today)
        })
        .collect()
}

fn memory_section(s: &State, today: NaiveDate, p: Palette) -> Option<El> {
    let mut rows = recent_memory(s, today);
    if rows.is_empty() {
        return None;
    }
    let total = s
        .memory
        .records
        .iter()
        .filter(|r| r.status == RecordStatus::Active)
        .count();
    rows.sort_by(|a, b| compare_memory_recency(b, a));
    rows.truncate(RIGHT_SECTION_CAP);
    let mut section = right_section(
        "home-new-memory",
        "New in Memory",
        format!("All {total}"),
        "home-all-memory",
        |s: &mut State| open_memory_at(s, super::memory::Tab::Accepted, None),
        p,
    );
    for rec in rows {
        let text = rec.text.as_deref().unwrap_or_default().trim();
        let id = rec.id.clone();
        let row_el = HomeRow {
            key: format!("home-memory-{}", rec.id),
            label: None,
            lead: None,
            name: None,
            detail: Some((text.to_string(), p.body)),
            detail_min: 0.0,
            meta: None,
        }
        .el(p)
        .on_press(move |s: &mut State| open_memory_at(s, super::memory::Tab::Accepted, Some(&id)));
        section = section.child(row_el);
    }
    Some(section)
}

fn overview(today: Option<El>, needs: Option<El>, right_sections: Vec<El>, wide: bool) -> El {
    let left = col()
        .key("home-left-col")
        .gap(SECTION_GAP)
        .children([today, needs].into_iter().flatten());
    if right_sections.is_empty() {
        return col().key("home-overview").w_full().child(left.w_full());
    }
    let right = col()
        .key("home-right-col")
        .gap(SECTION_GAP)
        .children(right_sections.into_iter().map(El::w_full));
    if wide {
        row()
            .key("home-overview")
            .w_full()
            .gap(HOME_COL_GAP)
            .items_start()
            .child(left.grow(1.0).min_w(0.0))
            .child(right.w(HOME_RIGHT_COL))
    } else {
        col()
            .key("home-overview")
            .w_full()
            .gap(SECTION_GAP)
            .child(left.w_full())
            .child(right.w_full())
    }
}

/// Hash in-place changes as well as refreshed snapshots for the Home memo.
fn home_fingerprints(s: &State) -> (u64, u64, u64, u64, u64) {
    use super::theme::Fnv;
    let mut meetings = Fnv::new();
    for meeting in &s.meetings {
        meetings.text(&meeting.id);
        meetings.text(&meeting.title);
        match meeting.started {
            Some(started) => {
                meetings.value(1);
                meetings.value(started.timestamp() as u64);
                meetings.value(u64::from(started.timestamp_subsec_nanos()));
            }
            None => meetings.value(0),
        }
        meetings.value(u64::from(meeting.has_summary()));
        for name in &meeting.summary.people {
            meetings.text(name);
        }
    }
    let affiliations_hash = s.people.affiliations.owner_map_hash();
    let mut tasks = Fnv::new();
    tasks.value(affiliations_hash);
    for task in &s.tasks.all {
        tasks.text(&task.meeting_id);
        tasks.text(&task.meeting_title);
        match task.meeting_date {
            Some(date) => {
                tasks.value(1);
                tasks.value(date.num_days_from_ce() as u64);
            }
            None => tasks.value(0),
        }
        tasks.value(task.meeting_rank as u64);
        tasks.value(task.index as u64);
        tasks.text(&task.task);
        tasks.text(&task.stable_id);
        tasks.text(&task.title);
        tasks.text(&task.description);
        tasks.value(match task.status {
            TaskStatus::Todo => 0,
            TaskStatus::Waiting => 1,
            TaskStatus::Review => 2,
        });
        match &task.waiting_on {
            Some(waiting) => {
                tasks.value(1);
                tasks.text(waiting.task_id.as_deref().unwrap_or_default());
                tasks.text(waiting.text.as_deref().unwrap_or_default());
            }
            None => tasks.value(0),
        }
        tasks.text(task.waiting_label.as_deref().unwrap_or_default());
        for subtask in &task.subtasks {
            tasks.text(&subtask.id);
            tasks.text(&subtask.title);
            tasks.value(u64::from(subtask.done));
        }
        tasks.text(&task.team);
        tasks.text(task.owner.as_deref().unwrap_or_default());
        tasks.text(task.due.as_deref().unwrap_or_default());
        match task.due_date {
            Some(date) => {
                tasks.value(1);
                tasks.value(date.num_days_from_ce() as u64);
            }
            None => tasks.value(0),
        }
        tasks.value(u64::from(task.due_default));
        tasks.text(task.stamp.as_deref().unwrap_or_default());
        tasks.text(&task.project);
        tasks.text(task.area_id.as_deref().unwrap_or_default());
        tasks.value(match task.mine {
            None => 0,
            Some(false) => 1,
            Some(true) => 2,
        });
        tasks.value(u64::from(task.done));
        tasks.value(u64::from(task.edited));
        tasks.value(u64::from(task.manual));
    }
    let mut teams = Fnv::new();
    teams.value(affiliations_hash);
    for team in &s.tasks.teams.teams {
        teams.text(&team.id);
        teams.text(&team.name);
        for member in &team.members {
            teams.text(member);
        }
        for (alias, name) in &team.aliases {
            teams.text(alias);
            teams.text(name);
        }
    }
    for name in &s.tasks.names {
        teams.text(name);
    }
    let mut nav = 0u64;
    for (id, name) in &s.nav.meeting_project {
        let mut entry = Fnv::new();
        entry.text(id);
        entry.text(name);
        nav ^= entry.finish().wrapping_add(0x9e37_79b9_7f4a_7c15);
    }
    for (name, count) in &s.nav.project_counts {
        let mut entry = Fnv::new();
        entry.text(name);
        entry.value(*count as u64);
        nav ^= entry.finish();
    }
    for id in &s.areas.activity.projects {
        teams.text(id);
    }
    for name in &s.tasks.projects.projects {
        teams.text(name);
    }
    let mut memory = Fnv::new();
    for rec in &s.memory.records {
        memory.text(&rec.id);
        memory.value(match rec.record_type {
            RecordType::Person => 0,
            RecordType::Project => 1,
            RecordType::Decision => 2,
            RecordType::Commitment => 3,
            RecordType::Question => 4,
            RecordType::Story => 5,
        });
        memory.value(match rec.status {
            RecordStatus::Proposed => 0,
            RecordStatus::Active => 1,
            RecordStatus::Superseded => 2,
            RecordStatus::Retired => 3,
            RecordStatus::Forgotten => 4,
        });
        memory.text(rec.text.as_deref().unwrap_or_default());
        memory.text(rec.project.as_deref().unwrap_or_default());
        memory.text(&rec.updated_at);
    }
    for pp in &s.memory.proposals {
        let pr = &pp.proposal;
        memory.text(&pr.id);
        memory.value(match pr.op {
            ProposalOp::Add => 0,
            ProposalOp::Confirm => 1,
            ProposalOp::Supersede => 2,
            ProposalOp::Retire => 3,
        });
        memory.value(match pp.status {
            ProposalStatus::Pending => 0,
            ProposalStatus::Accepted => 1,
            ProposalStatus::Rejected => 2,
        });
        memory.text(pp.revision_text().unwrap_or(&pr.text));
        memory.text(pr.project.as_deref().unwrap_or_default());
        memory.text(&pp.created_at);
    }
    (
        meetings.finish(),
        tasks.finish(),
        teams.finish(),
        nav,
        memory.finish(),
    )
}

fn content(s: &State, p: Palette, wide: bool, now: DateTime<Local>) -> El {
    let today = now.date_naive();
    let owner = your_name(s);
    let header = |sentence: String| {
        let hello = text(greeting(now.hour(), owner))
            .key("home-greeting")
            .px(Space::X10);
        let date = DAY_LINE
            .wrap(sentence, p.soft)
            .key("home-date")
            .px(Space::X10);
        home_screen_header(hello, date, p)
    };
    let on = s.config.features.tasks;
    let t = &s.tasks;
    let body_content = if s.launch_preview.is_some() && s.meetings.is_empty() {
        col()
            .child(header(day_sentence(today, (0, 0), &[], on, false)))
            .child(
                empty_state(
                    "Loading your notes...",
                    "Your summaries and tasks will appear here in a moment.",
                    None,
                    p,
                )
                .px(Space::X10),
            )
    } else if s.scan_errors.is_empty()
        && s.meetings.is_empty()
        && (!on || t.all.is_empty())
        && (!s.config.features.memory || s.memory.proposals.is_empty())
        && recent_memory(s, today).is_empty()
        && !(s.config.features.projects
            && (s.areas.projects_unreadable
                || (s.areas.has_projects_snapshot()
                    && super::projects_page::project_entries(s)
                        .iter()
                        .any(|e| e.active))))
    {
        col()
            .child(header(day_sentence(today, (0, 0), &[], on, true)))
            .child(
                empty_state(
                    "No meetings yet",
                    "Summaries and follow-ups from your meetings will appear here.",
                    None,
                    p,
                )
                .px(Space::X10),
            )
    } else {
        let (meetings_fp, tasks_fp, teams_fp, nav_fp, memory_fp) = home_fingerprints(s);
        let meetings_today = today_meeting_counts(&s.meetings, now);
        let future_count = s.meetings.iter().filter(|m| m.started > Some(now)).count();
        let data_ready = s.launch_preview.is_none() && s.scan_errors.is_empty();
        rune::memo::memo(
            "home-cards",
            (
                (
                    wide,
                    now.minute(),
                    today,
                    owner,
                    s.people.affiliations.owner_name(owner, &s.tasks.teams),
                    (
                        s.config.features.tasks,
                        s.config.features.projects,
                        s.config.features.people,
                        s.config.features.memory,
                    ),
                    s.tasks.items_rev,
                    s.tasks.pending_rev,
                    t.cutoff,
                ),
                (
                    meetings_fp,
                    tasks_fp,
                    teams_fp,
                    nav_fp,
                    memory_fp,
                    project_status(s),
                    t.today,
                    s.areas.catalog_revision.as_str(),
                    super::theme::palette_epoch(&p),
                    rune::text::font_epoch(),
                    (meetings_today, future_count, data_ready, now.hour()),
                ),
            ),
            || {
                let (needs_rows, _) = home_rows::task_sections(
                    &t.all,
                    owner,
                    &t.teams,
                    &s.people.affiliations,
                    t.cutoff,
                    today,
                );
                let future = s.meetings.iter().filter(|m| m.started > Some(now));
                let future: HashSet<_> = future.map(|m| m.id.as_str()).collect();
                let needs: Vec<_> = needs_rows
                    .iter()
                    .filter(|_| on)
                    .map(|row| &t.all[row.index])
                    .filter(|task| !future.contains(task.meeting_id.as_str()))
                    .collect();
                let late: Vec<_> = needs
                    .iter()
                    .copied()
                    .filter(|task| task.is_overdue(today))
                    .collect();
                let top = header(day_sentence(today, meetings_today, &late, on, data_ready));
                let right_sections: Vec<El> = [
                    active_projects(s, today, now, &future, p),
                    teams_section(s, today, &future, p),
                    memory_section(s, today, p),
                ]
                .into_iter()
                .flatten()
                .collect();
                let proposals: &[PendingProposal] = if s.config.features.memory {
                    &s.memory.proposals
                } else {
                    &[]
                };
                let projects = s.config.features.projects && s.areas.has_projects_snapshot();
                col().child(top).child(overview(
                    meeting_section(&s.meetings, now, meetings_today.0 > 0, p),
                    (on || !proposals.is_empty())
                        .then(|| needs_section(&needs, proposals, projects, today, p)),
                    right_sections,
                    wide,
                ))
            },
        )
    };
    col().pt(24.0).child(body_content).pb(ask::FADE_CLEAR)
}

pub(super) fn pane(s: &State, k: &Kit, p: Palette, narrow: bool, layer: &mut Vec<El>) -> El {
    let now = Local::now();
    #[cfg(test)]
    let now = std::env::var_os(tests::TEST_MARKER).map_or(now, |_| tests::now());
    let body = home_page_shell(narrow, |wide| content(s, p, wide, now), p);
    col()
        .key("meeting-pane")
        .grow(1.0)
        .min_h(0.0)
        .min_w(0.0)
        .children(page_notices(
            s.check
                .notice
                .as_deref()
                .or(s.notice.as_deref())
                .map(|note| notice_bar(note, p)),
        ))
        .child(super::widgets::scroll(body, "home-scroll"))
        .child(ask::overlay(s, k, p, layer))
}

#[cfg(test)]
mod tests {
    use super::super::{isolated_process, memory, nav::Page, theme};
    use super::*;
    use sidenote::core::build_tasks;

    pub(super) const TEST_MARKER: &str = "SIDENOTE_HOME_TEST";

    fn in_parent(name: &str) -> bool {
        let name = format!("ui::home::tests::{name}");
        if isolated_process::run(TEST_MARKER, &name, |_| {}) {
            return true;
        }
        crate::test_paths::isolate();
        false
    }

    fn settle(rt: &mut rune::Runtime<State>) {
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
    }

    fn profile(name: &str) -> sidenote::core::notes::NotesSettings {
        sidenote::core::notes::NotesSettings {
            your_name: name.into(),
            ..Default::default()
        }
    }

    const TODAY: NaiveDate = NaiveDate::from_ymd_opt(2026, 11, 25).unwrap();

    thread_local! {
        static NOW_OVERRIDE: std::cell::Cell<Option<DateTime<Local>>> = const { std::cell::Cell::new(None) };
    }

    pub(super) fn now() -> DateTime<Local> {
        NOW_OVERRIDE.get().unwrap_or_else(|| {
            let time = TODAY.and_hms_opt(18, 0, 0).unwrap();
            time.and_local_timezone(Local).unwrap()
        })
    }

    struct Presses {
        meeting: Meeting,
        pressed: u32,
        window_enter: u32,
    }

    fn home_buttons(s: &Presses, _: &mut rune::Cx<Presses>) -> El {
        let p = theme::palette(false);
        let press = |s: &mut Presses| s.pressed += 1;
        let row = HomeRow {
            key: "home-row".into(),
            label: None,
            lead: None,
            name: Some(row_name("Northwind review", p)),
            detail: None,
            detail_min: 0.0,
            meta: None,
        };
        col()
            .child(row.el(p).on_press(press))
            .child(next_meeting(&s.meeting, "home-next-row", now(), now(), p).on_press(press))
            .child(quiet_link("All tasks".into(), "home-link", p).on_press(press))
    }

    #[test]
    fn enter_presses_every_focused_home_button_once() {
        crate::test_paths::isolate();
        let root = tempfile::tempdir().unwrap();
        let next = meeting(root.path(), TODAY, r#"{"title":"Northwind review"}"#);
        for key in ["home-row", "home-next-row", "home-link"] {
            let state = Presses {
                meeting: next.clone(),
                pressed: 0,
                window_enter: 0,
            };
            let mut rt =
                rune::Runtime::new(state, home_buttons, (600.0, 300.0), rune::Env::default());
            rt.on_key = Some(|s, event, _| {
                let enter = event.key == rune::Key::Enter;
                s.window_enter += u32::from(enter);
                enter
            });
            rt.frame(0.0);
            rt.update(|_, tx| tx.focus(key, true));
            rt.frame(0.0);
            rt.repeat_key(rune::Key::Enter.into());
            rt.frame(0.0);
            assert_eq!(rt.state.pressed, 0, "{key} pressed on key repeat");
            rt.key(rune::Key::Enter.into());
            rt.frame(0.0);
            assert_eq!(rt.state.pressed, 1, "{key} on Enter");
            rt.key(rune::Key::Text(" ".into()).into());
            rt.frame(0.0);
            assert_eq!(rt.state.pressed, 2, "{key} on Space");
            assert_eq!(rt.state.window_enter, 0, "{key} let Enter reach the window");
        }
    }

    #[test]
    fn first_run_shows_one_empty_state() {
        if in_parent("first_run_shows_one_empty_state") {
            return;
        }
        let mut state = State::new();
        state.go_home();
        state.meetings.clear();
        state.tasks.all.clear();
        state.scan_errors = vec!["Synthetic catalog read error".into()];
        state.config.features.tasks = true;
        let mut rt = rune::Runtime::with_text(
            state,
            super::super::view,
            (1320.0, 900.0),
            rune::Env::default(),
            rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.settle_all();
        rt.frame(0.0);
        let first_run_titles = |rt: &rune::Runtime<State>| {
            rt.elements()
                .iter()
                .filter(|el| el.text.as_deref() == Some("No meetings yet"))
                .count()
        };
        assert!(rt.find("refresh-notice").is_some());
        assert_eq!(first_run_titles(&rt), 0);
        rt.update(|s, _| s.scan_errors.clear());
        settle(&mut rt);
        assert!(rt.find("refresh-notice").is_none());
        assert_eq!(first_run_titles(&rt), 1);
        for key in [
            "home-tasks-tile",
            "home-meetings-tile",
            "home-daily-brief",
            "home-needs-you",
            "home-waiting",
        ] {
            assert!(rt.find(key).is_none(), "{key} shown on first run");
        }
        rt.update(|s, _| {
            s.config.features.memory = true;
            s.memory.records.push(memory_record(
                "m-1",
                RecordType::Decision,
                "Saved without a meeting",
                None,
                "2026-11-25T12:00:00+00:00",
            ));
        });
        settle(&mut rt);
        assert_eq!(first_run_titles(&rt), 0);
        assert!(rt.find("home-memory-m-1").is_some());
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn home_empty_messages_align_with_greeting() {
        if in_parent("home_empty_messages_align_with_greeting") {
            return;
        }
        for (preview, title, body) in [
            (
                None,
                "No meetings yet",
                "Summaries and follow-ups from your meetings will appear here.",
            ),
            (
                Some(1),
                "Loading your notes...",
                "Your summaries and tasks will appear here in a moment.",
            ),
        ] {
            let mut state = State::new();
            state.go_home();
            state.meetings.clear();
            state.tasks.all.clear();
            state.scan_errors.clear();
            state.launch_preview = preview;
            let mut rt = rune::Runtime::with_text(
                state,
                super::super::view,
                (1280.0, 900.0),
                rune::Env::default(),
                rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
            );
            settle(&mut rt);
            let elements = rt.elements();
            let left = |e: &rune::ElementInfo| e.rect[0] + e.inset[0];
            let keyed = |key| {
                elements
                    .iter()
                    .find(|e| e.key.as_deref() == Some(key))
                    .unwrap_or_else(|| panic!("missing {key}"))
            };
            let greeting = left(keyed("home-greeting"));
            let date = left(keyed("home-date"));
            assert!(
                (date - greeting).abs() <= 0.5,
                "{title}: date {date}, greeting {greeting}"
            );
            for text in [title, body] {
                let node = elements
                    .iter()
                    .find(|e| e.text.as_deref() == Some(text))
                    .unwrap_or_else(|| panic!("missing {text}"));
                let x = left(node);
                assert!(
                    (x - greeting).abs() <= 0.5,
                    "{text}: {x}, greeting {greeting}"
                );
            }
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn home_cards_update_when_a_meeting_or_task_changes() {
        if in_parent("home_cards_update_when_a_meeting_or_task_changes") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let mut state = State::new();
        state.go_home();
        state.config.features.tasks = true;
        state.config.features.projects = false;
        state.ai_notes.settings = Some(profile("Casey"));
        state.meetings = vec![meeting(
            root.path(),
            TODAY,
            r#"{"title":"Workshop","topics":[{"title":"Plan","points":[{"type":"decided","text":"Alpha decision one"}]}],"todo":[{"task":"Confirm the venue","owner":"Casey"}]}"#,
        )];
        state.tasks.all = build_tasks(
            &state.meetings,
            &Default::default(),
            &Default::default(),
            &Default::default(),
            &Default::default(),
        );
        assert!(!state.tasks.all.is_empty(), "fixture task built");
        for task in &mut state.tasks.all {
            task.mine = Some(true);
        }
        state.tasks.all[0].title = "confirm-venue-token-one".into();
        let mut rt = rune::Runtime::with_text(
            state,
            super::super::view,
            (1300.0, 900.0),
            rune::Env::default(),
            rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        settle(&mut rt);
        let shown = |rt: &rune::Runtime<State>, text: &str| {
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some(text))
        };
        assert!(shown(&rt, "Workshop"));
        assert!(shown(&rt, "confirm-venue-token-one"), "task title shown");
        rt.update(|s, _| {
            s.meetings[0].title = "Updated workshop".into();
            s.tasks.all[0].title = "confirm-venue-token-two".into();
        });
        settle(&mut rt);
        assert!(shown(&rt, "Updated workshop"));
        assert!(
            shown(&rt, "confirm-venue-token-two"),
            "edited task title shown"
        );
        assert!(!shown(&rt, "Workshop"));

        assert!(
            !shown(&rt, "confirm-venue-token-one"),
            "stale task title is gone"
        );
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn home_uses_the_page_shell() {
        use rune::{Env, Runtime, text::TextSystem};

        if in_parent("home_uses_the_page_shell") {
            return;
        }
        for (width, frame_width, column_width) in [(1500.0, 984.0, 920.0), (360.0, 360.0, 328.0)] {
            let root = tempfile::tempdir().unwrap();
            let mut state = State::new();
            state.config.features.people = true;
            state.open_people();
            state.meetings = vec![meeting(root.path(), TODAY, r#"{"title":"Workshop"}"#)];
            state.sidebar_open.set(true);
            state.config.features.tasks = true;
            state.config.features.projects = true;
            let mut rt = Runtime::with_text(
                state,
                super::super::view,
                (width, 900.0),
                Env::default(),
                TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
            );
            rt.settle_all();
            rt.frame(0.0);
            if width > 360.0 {
                let rect = |key| rt.presented(key).unwrap().0;
                let (title, page) = (rect("people-title"), rect("people-page"));
                assert!(title[0] >= page[0] && title[0] < page[0] + page[2]);
                assert!(
                    title[0] + title[2] <= page[0] + page[2]
                        && title[1] + title[3] <= rect("people-grouping")[1]
                );
                let (x, y) = rt.find("nav-home").unwrap();
                rt.pointer_move(x, y);
                rt.pointer_down(x, y);
                rt.pointer_up(x, y);
            } else {
                rt.update(|state, _| state.go_home());
            }
            settle(&mut rt);
            let rect = |key| rt.presented(key).unwrap().0;
            let shell = rect("page-shell");
            let header = rect("screen-header");
            let greeting = rect("home-greeting");
            let date = rect("home-date");
            let overview = rect("home-overview");

            assert_eq!(header[0], shell[0] + (shell[2] - column_width) / 2.0);
            assert_eq!((header[0], header[2]), (greeting[0], column_width));
            assert_eq!(greeting[2], column_width);
            assert_eq!(date[1] - (greeting[1] + greeting[3]), 4.0);
            assert_eq!(overview[1] - (date[1] + date[3]), 28.0);
            assert_eq!(rect("page-frame")[2], frame_width);
            assert_eq!(overview[2], column_width);
            for key in [
                "home-tasks-tile",
                "home-meetings-tile",
                "home-daily-brief",
                "diary-timeline",
                "check-top",
            ] {
                assert!(rt.find(key).is_none(), "{key}");
            }

            let elements = rt.elements();
            let shown = |text| elements.iter().any(|e| e.text.as_deref() == Some(text));
            assert!(shown("One meeting recorded today, and nothing is late."));
            assert!(shown("Today"));
        }
        isolated_process::acknowledge_pass();
    }

    fn click(rt: &mut rune::Runtime<State>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("Missing {key}"));
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle(rt);
    }

    fn enter_overview(mut s: State) -> rune::Runtime<State> {
        s.config.features.people = true;
        s.config.features.tasks = true;
        s.open_people();
        s.sidebar_open.set(false);
        let mut rt = rune::Runtime::with_text(
            s,
            super::super::view,
            (1300.0, 900.0),
            rune::Env::default(),
            rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        settle(&mut rt);
        rt.on_key = Some(crate::ui::on_key);
        rt.update(|s, _| assert!(s.page() == Page::People));
        click(&mut rt, "sidebar-toggle");
        click(&mut rt, "nav-home");
        rt.update(|s, _| assert!(s.page() == Page::Home));
        rt
    }

    #[test]
    fn overview_orders_sections_and_stacks_below_the_pane_breakpoint() {
        use sidenote::core::ThemeMode;
        if in_parent("overview_orders_sections_and_stacks_below_the_pane_breakpoint") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let mut s = State::new();
        let summary = r#"{"title":"Workshop","todo":[{"task":"Confirm the exceptionally long courier window","owner":"Casey"}]}"#;
        s.meetings = vec![meeting(root.path(), TODAY, summary)];
        s.ai_notes.settings = Some(profile("Casey"));
        s.refresh_areas();
        wait_for_areas(&mut s);
        let token = "abcdef0123456789".repeat(4);
        // Edited task titles can exceed the generated title length.
        s.tasks.all[0].title = token.clone();
        let mut rt = enter_overview(s);
        let id = format!("home-today-{}", rt.state.meetings[0].id);
        let rect = |rt: &rune::Runtime<State>, key| rt.presented(key).expect(key).0;
        let sidebar = rect(&rt, "meeting-pane")[0];
        let close = |a: f32, b: f32| assert!((a - b).abs() <= 1.0, "{a} != {b}");
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            rt.update(|s, _| s.theme_mode = mode);
            for (pane, window) in [
                (1300.0 - sidebar, 1300.0),
                (780.0, 780.0 + sidebar),
                (779.0, 779.0 + sidebar),
                (390.0, 390.0),
            ] {
                rt.set_viewport((window, 900.0), 1.0);
                settle(&mut rt);
                close(rect(&rt, "meeting-pane")[2], pane);
                let overview = rect(&rt, "home-overview");
                let today = rect(&rt, "home-today");
                let needs = rect(&rt, "home-needs-you");
                close(today[0], overview[0]);
                close(today[2], needs[2]);
                close(needs[1], today[1] + today[3] + SECTION_GAP);
                close(rect(&rt, &id)[3], 36.0);
                close(rect(&rt, "home-task-0")[3], 36.0);
                assert!(
                    rt.elements()
                        .iter()
                        .any(|e| e.text.as_deref() == Some(token.as_str())
                            && e.rect[0] + e.rect[2] <= needs[0] + needs[2] + 1.0)
                );
            }
        }
        rt.set_viewport((1500.0, 900.0), 1.0);
        rt.update(|s, _| s.config.features.tasks = false);
        settle(&mut rt);
        assert!(rt.find("home-needs-you").is_none());
        assert!(rt.find("home-today").is_some());

        isolated_process::acknowledge_pass();
    }

    #[test]
    fn waiting_is_excluded_from_needs_and_open_tasks_uses_navigation() {
        if in_parent("waiting_is_excluded_from_needs_and_open_tasks_uses_navigation") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let mut s = State::new();
        s.ai_notes.settings = Some(profile("Casey"));
        let workshop = r#"{"title":"Workshop","todo":[
            {"task":"Send agenda","owner":"Casey","due":"2026-11-25"},
            {"task":"File notes","owner":"Casey","due":"2026-11-23"},
            {"task":"Print agendas","owner":"Lee"},
            {"task":"Reserve room","owner":"Casey","status":"waiting","waiting_on":{"text":"Sign-off"}},
            {"task":"Draft notes","owner":"Casey","status":"done"}
        ]}"#;
        let archive = r#"{"title":"Archive","todo":[{"task":"Clear records","owner":"Casey"}]}"#;
        s.meetings = vec![
            meeting(root.path(), TODAY, workshop),
            meeting(root.path(), TODAY.pred_opt().unwrap(), archive),
        ];
        s.tasks.cutoff = Some(TODAY);
        s.refresh_areas();
        wait_for_areas(&mut s);
        let mut rt = enter_overview(s);
        let assert_waiting = |rt: &rune::Runtime<State>| assert!(rt.find("home-waiting").is_none());

        let texts = |rt: &rune::Runtime<State>| {
            rt.elements()
                .into_iter()
                .filter_map(|e| e.text)
                .collect::<Vec<_>>()
        };
        assert_waiting(&rt);
        let home = texts(&rt);
        let order = ["File notes", "Send agenda"];
        let indices = order.map(|label| home.iter().position(|text| text == label).unwrap());
        assert!(indices.windows(2).all(|pair| pair[0] < pair[1]));
        for excluded in [
            "Draft notes",
            "Clear records",
            "Reserve room",
            "Print agendas",
            "Waiting on others",
        ] {
            assert!(!home.iter().any(|text| text == excluded));
        }
        for metadata in ["2 days late", "Today"] {
            assert!(
                home.iter().any(|text| text.contains(metadata)),
                "{metadata}"
            );
        }
        rt.update(|s, tx| {
            // A drawer left open on a phone can survive resizing to desktop.
            s.drawer_open.set(true);
            tx.focus("home-task-0", true);
        });
        settle(&mut rt);
        rt.key(rune::Key::Text(" ".into()).into());
        settle(&mut rt);
        rt.update(|s, _| {
            assert!(s.page() == Page::Tasks);
            assert!(!s.drawer_open.get(), "Tasks route must close the drawer");
        });
        settle_areas(&mut rt);
        assert!(rt.find("tasks-content").is_some());
        assert!(texts(&rt).iter().any(|label| label == "File notes"));
        click(&mut rt, "nav-home");
        assert_waiting(&rt);
        rt.update(|s, _| s.tasks.all.retain(|t| t.status == TaskStatus::Waiting));
        settle(&mut rt);
        assert_waiting(&rt);
        let waiting_only = texts(&rt);
        assert!(!waiting_only.iter().any(|text| text == "Reserve room"));
        assert!(waiting_only.iter().any(|text| text == "Nothing right now."));
        rt.update(|s, _| s.tasks.all.clear());
        settle(&mut rt);
        assert!(rt.find("home-needs-you").is_some() && rt.find("home-waiting").is_none());
        assert!(texts(&rt).iter().any(|text| text == "Nothing right now."));
        isolated_process::acknowledge_pass();
    }

    fn crowded(root: &std::path::Path, needs: usize, waiting: usize) -> rune::Runtime<State> {
        // Most late first in each list, but written last first so the sort has to do the work.
        let tasks = |name: &'static str, owner: &'static str, count: usize| {
            (0..count).rev().map(move |i| {
                let due = TODAY - chrono::Days::new((count - i) as u64);
                format!(r#"{{"task":"{name} {i:02} review","owner":"{owner}","due":"{due}"}}"#)
            })
        };
        let todo: Vec<_> = tasks("Own", "Casey", needs)
            .chain(tasks("Other", "Lee", waiting))
            .collect();
        let todo = todo.join(",");
        let mut s = State::new();
        s.ai_notes.settings = Some(profile("Casey"));
        let summary = format!(r#"{{"title":"Workshop","todo":[{todo}]}}"#);
        s.meetings = vec![meeting(root, TODAY, &summary)];
        s.refresh_areas();
        wait_for_areas(&mut s);
        enter_overview(s)
    }

    #[test]
    fn needs_you_is_capped_and_the_rest_opens_tasks() {
        if in_parent("needs_you_is_capped_and_the_rest_opens_tasks") {
            return;
        }
        let texts = |rt: &rune::Runtime<State>| {
            rt.elements()
                .into_iter()
                .filter_map(|e| e.text)
                .collect::<Vec<_>>()
        };

        for (needs, waiting) in [(0, 0), (5, 3), (6, 4), (40, 40)] {
            let root = tempfile::tempdir().unwrap();
            let mut rt = crowded(root.path(), needs, waiting);
            let text = texts(&rt);
            let rows = |prefix: &str| {
                let rows = text.iter().map(String::as_str);
                let rows = rows.filter(|row| row.starts_with(prefix));
                rows.collect::<Vec<_>>()
            };
            let first = |name: &str, count: usize| -> Vec<String> {
                (0..count)
                    .map(|i| format!("{name} {i:02} review"))
                    .collect()
            };
            let load = format!("{needs} needs, {waiting} waiting");
            assert_eq!(rows("Own "), first("Own", needs.min(4)), "{load}: {text:?}");
            assert!(rows("Other ").is_empty(), "{load}");
            let empty = text.iter().any(|row| row == "Nothing right now.");
            assert_eq!(empty, needs == 0, "{load}");
            let needs_hidden = needs.saturating_sub(4);

            assert_eq!(
                rt.find("home-needs-more").is_some(),
                needs_hidden > 0,
                "home-needs-more, {load}"
            );
            let needs_label = if needs_hidden == 1 {
                "1 more task".to_string()
            } else {
                format!("{needs_hidden} more tasks")
            };
            assert_eq!(
                text.contains(&needs_label),
                needs_hidden > 0,
                "{needs_label}, {load}"
            );
            assert!(rt.find("home-waiting-more").is_none());

            if needs == 40 {
                let has = |label: &str| text.iter().any(|row| row == label);
                assert!(has("36 more tasks") && !has("37 more"));
                click(&mut rt, "home-needs-more");
                rt.update(|s, _| assert!(s.page() == Page::Tasks));
                settle_areas(&mut rt);
                click(&mut rt, "nav-home");
            }
        }

        isolated_process::acknowledge_pass();
    }

    fn meeting(root: &std::path::Path, date: NaiveDate, summary: &str) -> Meeting {
        let dir = root.join(date.to_string());
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("english-summary.json"), summary).unwrap();
        let mut meeting = Meeting::load(&dir).unwrap();
        let noon = date.and_hms_opt(12, 0, 0).unwrap();
        meeting.started = noon.and_local_timezone(Local).single();
        assert!(meeting.started.is_some());
        meeting
    }

    fn wait_for_areas(s: &mut State) {
        use std::time::{Duration, Instant};
        let deadline = Instant::now() + Duration::from_secs(2);
        while s.areas.refresh_pending {
            let event = s
                .events_rx
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap();
            s.apply_event(event);
        }
    }

    fn settle_areas(rt: &mut rune::Runtime<State>) {
        rt.update(|s, _| wait_for_areas(s));
        settle(rt);
    }

    /// Applies worker events until the Memory refresh worker, which reads
    /// `device.json` without write sharing, has finished and nothing is queued.
    fn settle_memory(rt: &mut rune::Runtime<State>) {
        use std::time::{Duration, Instant};
        rt.update(|s, _| {
            let hang_guard = Instant::now() + Duration::from_secs(30);
            while s.memory.refresh_pending {
                let event = s
                    .events_rx
                    .recv_timeout(hang_guard.saturating_duration_since(Instant::now()))
                    .unwrap();
                s.apply_event(event);
            }
        });
        settle(rt);
    }

    fn projects_home(block_device_creation: bool, area_only: bool) -> rune::Runtime<State> {
        use sidenote::core;
        let root = core::state_dir();
        let mut config = core::Config::load_in(&root).unwrap();
        config.features.projects = true;
        config.features.tasks = true;
        config.save(&root).unwrap();
        if block_device_creation {
            // Reads can still load projects, but the Areas worker cannot create the device ID.
            std::fs::create_dir(root.join("device.lock")).unwrap();
        }
        let meetings = core::meetings_dir();
        std::fs::create_dir_all(&meetings).unwrap();
        let sample = meeting(&meetings, TODAY, r#"{"title":"Workshop"}"#);
        let manifest =
            serde_json::json!({"created_at_ms": sample.started.unwrap().timestamp_millis()});
        std::fs::write(sample.folder.join("manifest.json"), manifest.to_string()).unwrap();
        let mut projects = core::Projects::default();
        projects.projects.push("Vendor pilot".into());
        projects
            .meeting_projects
            .insert(sample.id.clone(), "Vendor pilot".into());
        if area_only {
            let area_id = "a".repeat(32);
            projects.other.insert(
                format!("area:{area_id}"),
                serde_json::json!({"id":area_id,"name":"Operations","aliases":[],"status":"active"}),
            );
            projects.other.insert(
                format!("area-link:{}", core::areas::meeting_key(&sample.id)),
                serde_json::json!({
                    "target":{"area_id":area_id,"project_id":null},
                    "baseline":core::areas::meeting_baseline(&projects, &Default::default(), &sample.id)
                }),
            );
        }
        std::fs::write(
            root.join("projects.json"),
            serde_json::to_vec(&projects).unwrap(),
        )
        .unwrap();
        let mut s = State::new();
        s.go_meetings();
        s.sidebar_open.set(false);
        let mut rt = rune::Runtime::with_text(
            s,
            super::super::view,
            (1500.0, 900.0),
            rune::Env::default(),
            rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        settle(&mut rt);
        rt.update(|s, _| s.go_home());
        settle(&mut rt);
        rt
    }

    fn assert_project_count(rt: &rune::Runtime<State>) {
        assert!(rt.find("home-active-projects").is_some());
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("Vendor pilot"))
        );
    }
    fn assert_project_status(rt: &rune::Runtime<State>, expected: &str) {
        assert!(rt.find("home-active-projects").is_some());
        for status in [
            "Loading projects...",
            "Projects unavailable. Try reloading.",
        ] {
            assert_eq!(
                rt.elements()
                    .iter()
                    .any(|e| e.text.as_deref() == Some(status)),
                status == expected
            );
        }
        assert!(rt.find("home-projects-tile").is_none());
    }
    #[test]
    fn active_projects_follows_the_projects_switch() {
        if in_parent("active_projects_follows_the_projects_switch") {
            return;
        }
        let mut rt = projects_home(false, true);
        settle_areas(&mut rt);
        let assert_area_only = |rt: &rune::Runtime<State>| {
            assert!(rt.find("home-active-projects").is_none());
        };
        assert_area_only(&rt);
        rt.update(|s, _| s.toggle_feature(sidenote::core::Feature::Projects));
        settle(&mut rt);
        assert!(rt.find("home-active-projects").is_none());
        let project_data = |text: &str| {
            text.contains("Vendor pilot")
                || text.contains("project moved")
                || text.contains("projects moved")
        };
        assert!(
            !rt.elements()
                .iter()
                .filter_map(|e| e.text.as_deref())
                .any(project_data)
        );
        assert!(
            !rt.accessibility_tree()
                .nodes
                .iter()
                .filter_map(|(_, n)| n.label())
                .any(project_data)
        );
        for (width, column) in [(390.0, 358.0), (780.0, 716.0), (1500.0, 920.0)] {
            rt.set_viewport((width, 900.0), 1.0);
            settle(&mut rt);
            assert_eq!(rt.presented("home-overview").unwrap().0[2], column);
        }
        settle_areas(&mut rt);
        settle_memory(&mut rt);
        let device = sidenote::core::state_dir().join("device.json");
        let saved_device = sidenote::core::DeviceSettings::load().unwrap();
        std::fs::write(&device, "invalid").unwrap();
        rt.update(|s, _| {
            assert_eq!(
                s.nav.meeting_project.values().next().map(String::as_str),
                Some("Vendor pilot")
            );
            s.toggle_feature(sidenote::core::Feature::Projects);
            assert!(s.areas.refresh_pending);
        });
        settle(&mut rt);
        assert_project_status(&rt, "Loading projects...");
        settle_areas(&mut rt);
        settle_memory(&mut rt);
        rt.update(|s, _| assert!(s.areas.error.is_some()));
        settle(&mut rt);
        assert_project_status(&rt, "Projects unavailable. Try reloading.");
        std::fs::write(&device, serde_json::to_vec(&saved_device).unwrap()).unwrap();
        rt.update(|s, _| s.refresh_areas());
        settle(&mut rt);
        settle_areas(&mut rt);
        assert_area_only(&rt);
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn active_projects_waits_for_the_first_snapshot() {
        if in_parent("active_projects_waits_for_the_first_snapshot") {
            return;
        }
        let mut rt = projects_home(true, false);
        assert_project_status(&rt, "Loading projects...");
        let root = sidenote::core::state_dir();
        rt.update(|s, _| {
            assert!(s.areas.refresh_pending && s.areas.error.is_none());
            wait_for_areas(s);
            assert_eq!(s.tasks.projects.projects, ["Vendor pilot"]);
            assert_eq!(
                s.areas.error.as_deref(),
                Some("Could not load Areas. Try reloading.")
            );
        });
        settle(&mut rt);
        assert_project_status(&rt, "Projects unavailable. Try reloading.");
        rt.update(|s, _| s.areas.error = None);
        settle(&mut rt);
        assert_project_status(&rt, "Projects unavailable. Try reloading.");
        std::fs::rename(root.join("device.lock"), root.join("blocked-device-lock")).unwrap();
        for error in [
            None,
            Some("Could not refresh Areas. Showing the last available data. Try reloading."),
        ] {
            if error.is_some() {
                std::fs::write(root.join("device.json"), "invalid").unwrap();
            }
            rt.update(|s, _| s.refresh_areas());
            settle(&mut rt);
            if error.is_none() {
                assert_project_status(&rt, "Loading projects...");
            }
            rt.update(|s, _| {
                wait_for_areas(s);
                assert_eq!(s.areas.error.as_deref(), error);
                let id = super::super::projects_page::project_entries(s)
                    .into_iter()
                    .find(|e| e.name == "Vendor pilot")
                    .unwrap()
                    .id;
                s.areas.activity.projects.insert(id);
            });
            settle(&mut rt);
            assert_project_count(&rt);
            assert!(
                rt.elements()
                    .iter()
                    .any(|e| e.text.as_deref() == Some("Workshop"))
            );
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn today_counts_only_today_and_open_tasks_that_need_you() {
        if in_parent("today_counts_only_today_and_open_tasks_that_need_you") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let summary = r#"{"title":"Workshop","todo":[
            {"task":"Draft notes","due":"2026-11-24"},
            {"task":"Send agenda","owner":"CASEY MORGAN","due":"2026-11-25"},
            {"task":"File notes","owner":"Casey Morgan","due":"2026-11-24"},
            {"task":"Print agendas","owner":"Lee","due":"2026-11-24"},
            {"task":"Reserve room","owner":"Casey Morgan"}
        ]}"#;
        let meetings =
            [0, 1, 2].map(|days| meeting(root.path(), TODAY - chrono::Days::new(days), summary));
        assert_eq!(today_meeting_counts(&meetings, now()), (1, 0));

        let mut tasks = sidenote::core::build_tasks(
            &meetings[..1],
            &Default::default(),
            &Default::default(),
            &Default::default(),
            &Default::default(),
        );
        tasks[0].mine = Some(true);
        tasks[1].mine = Some(false);
        tasks[2].done = true;
        let mut s = State::new();
        s.ai_notes.settings = Some(profile("Casey Morgan"));
        s.tasks.all = tasks;
        assert!(s.tasks.items.is_empty());
        assert_eq!(task_counts(&s, TODAY), (3, 1));
        // Clearing tasks from before tomorrow on the Tasks page clears them here too.
        s.tasks.cutoff = TODAY.succ_opt();
        assert_eq!(task_counts(&s, TODAY), (0, 0));
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn helpers_opened_from_home_offer_summary_setup() {
        if in_parent("helpers_opened_from_home_offer_summary_setup") {
            return;
        }
        let mut s = State::new();
        s.ai_notes.scene = true;
        s.ai_notes.settings = Some(Default::default());
        s.open_ai_notes();
        assert!(super::super::ai_notes::setup_card(&s, theme::palette(false)).is_some());
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn quiet_home_omits_the_diary_and_refreshes_active_projects() {
        if in_parent("quiet_home_omits_the_diary_and_refreshes_active_projects") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let mut s = State::new();
        s.config.features.projects = true;
        s.config.features.daily_check = true;
        s.config.features.memory = true;
        s.meetings = vec![meeting(
            root.path(),
            TODAY - chrono::Duration::days(7),
            r#"{"title":"Past sync"}"#,
        )];
        s.refresh_areas();
        wait_for_areas(&mut s);
        let mut rt = enter_overview(s);
        assert!(rt.find("home-today").is_none());
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("Nothing right now."))
        );
        assert!(rt.find("home-active-projects").is_none());
        assert!(rt.find("diary-timeline").is_none());
        rt.update(|s, _| {
            s.tasks.names.push("Pilot".into());
            s.areas
                .activity
                .projects
                .insert(sidenote::core::areas::project_id("Pilot"));
            let mid = s.meetings[0].id.clone();
            s.tasks.all.push(open_task(
                &mid,
                "Confirm pilot scope",
                "Pilot",
                "",
                Some(TODAY),
            ));
        });
        settle(&mut rt);
        let [needs, projects] =
            ["home-needs-you", "home-active-projects"].map(|key| rt.presented(key).unwrap().0);
        assert!((projects[2] - HOME_RIGHT_COL).abs() <= 1.0);
        assert!((projects[0] - (needs[0] + needs[2] + HOME_COL_GAP)).abs() <= 1.0);
        assert_eq!(projects[1], needs[1]);

        rt.update(|s, _| s.config.features.daily_check = false);
        settle(&mut rt);
        assert!(rt.find("diary-timeline").is_none());
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn quiet_home_orders_and_opens_tomorrows_meetings() {
        if in_parent("quiet_home_orders_and_opens_tomorrows_meetings") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let mut early = meeting(
            root.path(),
            TODAY.succ_opt().unwrap(),
            r#"{"title":"Planning"}"#,
        );
        let mut late = early.clone();
        late.id = "late".into();
        late.started = early
            .started
            .map(|start| start + chrono::Duration::hours(1));
        early.title = "Clinic kickoff planning ".repeat(20);
        early.summary.people = vec!["Priya, Hana".into(); 30];
        let key = format!("home-tomorrow-{}", early.id);
        let mut s = State::new();
        s.meetings = vec![late, early];
        let mut rt = enter_overview(s);
        assert!(
            rt.elements()
                .iter()
                .any(|e| !e.exiting && e.text.as_deref() == Some("Tomorrow"))
        );
        assert!(rt.find("home-today").is_none());
        assert!(rt.find("home-next").is_none());
        let y = |k: &str| rt.presented(k).unwrap().0[1];
        assert!(y(&key) < y("home-tomorrow-late"));
        assert!(y("home-tomorrow-late") < y("home-needs-you"));
        rt.update(|s, _| {
            s.sidebar_open.set(false);
        });
        for width in [360.0, 1320.0] {
            rt.set_viewport((width, 900.0), 1.0);
            settle(&mut rt);
            let row = rt.presented(&key).unwrap().0;
            assert_eq!(row[3], 36.0);
            let elements = rt.elements();
            let path = &elements
                .iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some(key.as_str()))
                .unwrap()
                .path;
            let mut count = 0;
            for e in elements
                .iter()
                .filter(|e| !e.exiting && e.path.starts_with(path) && e.text.is_some())
            {
                count += 1;
                assert!(
                    e.rect[0] >= row[0] - 1.0 && e.rect[0] + e.rect[2] <= row[0] + row[2] + 1.0
                );
            }
            assert_eq!(count, 3);
        }
        click(&mut rt, &key);
        assert_eq!(
            rt.state.selected.as_deref(),
            Some(rt.state.meetings[1].id.as_str())
        );
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn home_meeting_section_follows_local_midnight_and_stops_at_tomorrow() {
        if in_parent("home_meeting_section_follows_local_midnight_and_stops_at_tomorrow") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let tomorrow = TODAY.succ_opt().unwrap();
        let summary = r#"{"title":"Planning"}"#;
        let mut s = State::new();
        s.meetings = vec![meeting(root.path(), tomorrow.succ_opt().unwrap(), summary)];
        let mut rt = enter_overview(s);
        assert!(rt.find("home-today").is_none());
        assert!(rt.find("home-tomorrow").is_none());
        let mut planning = meeting(root.path(), tomorrow, summary);
        planning.id = "planning".into();
        rt.update(|s, _| s.meetings.push(planning));
        settle(&mut rt);
        assert!(rt.find("home-tomorrow-planning").is_some());
        let midnight = tomorrow
            .and_hms_opt(0, 0, 0)
            .unwrap()
            .and_local_timezone(Local)
            .unwrap();
        for hour in [0, 18] {
            NOW_OVERRIDE.set(Some(midnight + chrono::Duration::hours(hour)));
            rt.update(|_, _| {});
            settle(&mut rt);
            assert!(rt.find("home-today-planning").is_some());
            assert!(rt.find("home-tomorrow").is_none());
        }
        NOW_OVERRIDE.set(None);
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn today_replaces_brief_and_diary_and_opens_notes() {
        let _scoped = crate::test_paths::scoped();
        if in_parent("today_replaces_brief_and_diary_and_opens_notes") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let mut s = State::new();
        s.config.features.daily_check = true;
        s.config.features.memory = true;
        s.check.day_summaries.insert(TODAY, "Saved summary".into());
        let past = meeting(
            root.path(),
            TODAY,
            r#"{"title":"Past","topics":[{"title":"Plan","points":[{"type":"decided","text":"Old decision"}]}]}"#,
        );
        let mut next = past.clone();
        next.id = "next".into();
        next.title = "Next".into();
        next.started = Some(now() + chrono::Duration::minutes(25));
        next.summary.people = vec!["Sam".into(), "Ravi".into()];
        let mut later = next.clone();
        later.id = "later".into();
        later.title = "Later".into();
        later.started = Some(now() + chrono::Duration::hours(2));
        let key = format!("home-today-{}", past.id);
        s.meetings = vec![later, next, past];
        let mut rt = enter_overview(s);
        let y = |k: &str| rt.presented(k).unwrap().0[1];
        assert!(
            y(&key) < y("home-today-next")
                && y("home-today-next") < y("home-today-later")
                && y("home-today-later") < y("home-needs-you")
        );
        let elements = rt.elements();
        let shown = |t: &str| elements.iter().any(|e| e.text.as_deref() == Some(t));
        assert!(shown("Notes ready") && shown("In 25 minutes · Sam, Ravi"));
        assert!(!shown("Saved summary") && !shown("Old decision") && !shown("Daily brief"));
        assert_eq!(
            elements
                .iter()
                .filter(|e| e.key.as_deref() == Some("home-next"))
                .count(),
            1
        );
        let rect = |k: &str| rt.presented(k).unwrap().0;
        let section = rect("home-today");
        for row in [key.as_str(), "home-today-later"] {
            assert_eq!(rect(row)[3], 36.0, "{row}");
            assert_eq!(rect(row)[2], section[2], "{row}");
        }
        assert_eq!(rect("home-next")[2], section[2]);
        assert!(rect("home-next")[3] > 36.0);
        let left = |t: &str| {
            let shown = elements
                .iter()
                .find(|e| e.path.contains("/home-today/") && e.text.as_deref() == Some(t));
            shown.expect(t).rect[0]
        };
        for title in ["Past", "Next", "Later"] {
            assert_eq!(left(title) - section[0], 10.0 + TIME_W + 10.0, "{title}");
        }
        click(&mut rt, &key);
        assert!(rt.state.selected.is_some());
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn startup_home_and_meeting_breadcrumb_route() {
        use super::super::{nav::Filter, tasks::View, view};
        use rune::{Env, Runtime, text::TextSystem};
        if in_parent("startup_home_and_meeting_breadcrumb_route") {
            return;
        }
        let mut s = State::new();
        // Without Hex (as on Windows CI) startup opens Hex setup over the Home default.
        s.hex_open = false;
        assert!(s.page() == Page::Home);
        s.sidebar_open.set(true);
        let root = tempfile::tempdir().unwrap();
        let sample = meeting(root.path(), TODAY, r#"{"title":"Workshop"}"#);
        let id = sample.id.clone();
        s.meetings.push(sample);
        let mut rt = Runtime::with_text(
            s,
            view,
            (1200.0, 900.0),
            Env::new(false, 1.0),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.update(|s, _| s.notice = Some("Recover synthetic settled changes".into()));
        rt.settle_all();
        rt.frame(0.0);
        let home = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("nav-home"))
            .unwrap();
        assert_eq!(
            home.fill,
            theme::sidebar_palette(false, theme::palette(false)).sel
        );
        assert!(rt.find("notice-dismiss").is_some());
        let [_, strip, _, height] = super::super::widgets::notice_bounds(&rt);
        let page = rt.presented("home-scroll").unwrap().0[1];
        assert!((page - strip - height - 12.0).abs() < 0.1);
        for key in ["home-greeting", "home-today", "home-needs-you"] {
            assert!(rt.find(key).is_some(), "missing {key}");
        }
        rt.update(|s, _| s.config.features.tasks = false);
        rt.settle_all();
        rt.frame(0.0);
        for key in ["home-tasks-tile", "home-needs-you", "home-waiting"] {
            assert!(rt.find(key).is_none(), "{key} shown with Tasks off");
        }
        assert!(rt.find("home-today").is_some());
        rt.update(|s, _| s.config.features.tasks = true);

        rt.update(|s, tx| {
            s.go_meetings();
            assert!(s.page() == Page::Meetings);
            for origin in [View::Home, View::Meetings] {
                s.view = origin;
                s.open_citation(&id, "sample-answer".into(), tx);
                s.go_back(tx);
                assert_eq!(s.view, origin);
                assert_eq!(s.pending_thread.as_ref().unwrap().key, "sample-answer");
            }
            s.filter = Filter::Peers;
            s.select(&id, tx);
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("meeting-breadcrumb-parent").is_none());
        rt.on_key = Some(crate::ui::on_key);
        rt.key(rune::KeyEvent {
            key: rune::Key::Escape,
            mods: rune::Mods::default(),
        });
        rt.frame(0.2);
        assert!(rt.state.filter == Filter::Peers);
        assert!(rt.state.page() == Page::Meetings);
        assert!(rt.state.selected.is_none());
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn needs_you_excludes_waiting_and_matches_unambiguous_first_name() {
        use rune::{Env, Runtime, text::TextSystem};

        if in_parent("needs_you_excludes_waiting_and_matches_unambiguous_first_name") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let mut state = State::new();
        state.config.features.tasks = true;
        state.ai_notes.settings = Some(profile("Casey Morgan"));
        state.tasks.teams = serde_json::from_value(serde_json::json!({
            "teams": [{
                "name": "Product",
                "members": ["Casey Morgan", "Dana Ortiz"],
                "aliases": {"C. Morgan": "Casey Morgan"}
            }]
        }))
        .unwrap();
        let summary = r#"{"title":"Weekly sync","todo":[
            {"task":"Primary todo task","owner":"Casey Morgan"},
            {"task":"First-name todo task","owner":"Casey"},
            {"task":"Alias todo task","owner":"C. Morgan"},
            {"task":"First-name waiting task","owner":"Casey","status":"waiting","waiting_on":{"text":"Sign-off"}},
            {"task":"Alias waiting task","owner":"C. Morgan","status":"waiting","waiting_on":{"text":"Finance check"}},
            {"task":"Dana waiting task","owner":"Dana Ortiz","status":"waiting","waiting_on":{"text":"Vendor quote"}}
        ]}"#;
        state.meetings = vec![meeting(root.path(), TODAY, summary)];
        state.tasks.all = build_tasks(
            &state.meetings,
            &state.tasks.pipeline,
            &state.tasks.projects,
            &state.tasks.overrides,
            &state.tasks.checked,
        );
        state.go_home();

        let mut rt = Runtime::with_text(
            state,
            super::super::view,
            (1300.0, 900.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        settle(&mut rt);

        let section_texts = |rt: &Runtime<State>| {
            let elements = rt.elements();
            let needs: Vec<_> = elements
                .iter()
                .filter(|e| {
                    e.path.contains("/home-needs-you/") && !e.path.contains("/home-waiting/")
                })
                .filter_map(|e| e.text.clone())
                .collect();
            let waiting: Vec<_> = elements
                .iter()
                .filter(|e| e.path.contains("/home-waiting/"))
                .filter_map(|e| e.text.clone())
                .collect();
            (needs, waiting)
        };

        let (needs_texts, waiting_texts) = section_texts(&rt);
        for title in [
            "Primary todo task",
            "First-name todo task",
            "Alias todo task",
        ] {
            assert!(needs_texts.iter().any(|t| t == title), "missing {title}");
            assert!(
                !waiting_texts.iter().any(|t| t == title),
                "misplaced {title}"
            );
        }
        assert_eq!(task_counts(&rt.state, TODAY), (3, 0));
        assert!(waiting_texts.is_empty());
        assert!(!needs_texts.iter().any(|t| t.contains("waiting task")));

        // Adding another Teams member named Casey makes single-word "Casey" ambiguous.
        rt.update(|s, _| {
            s.tasks.all[3].owner = Some("Casey".into());
            s.tasks.all[3].mine = None;
            s.tasks.teams.teams[0].members.push("Casey Lee".into());
        });
        settle(&mut rt);
        let (needs_ambiguous, waiting_ambiguous) = section_texts(&rt);
        assert_eq!(task_counts(&rt.state, TODAY), (2, 0));
        assert!(needs_ambiguous.iter().any(|t| t == "Primary todo task"));
        assert!(needs_ambiguous.iter().any(|t| t == "Alias todo task"));
        assert!(!needs_ambiguous.iter().any(|t| t == "First-name todo task"));
        assert!(waiting_ambiguous.is_empty());

        isolated_process::acknowledge_pass();
    }

    #[test]
    fn kb_alias_updates_needs_you_late_count_teams_and_refreshes_cache() {
        use rune::{Env, Runtime, text::TextSystem};

        if in_parent("kb_alias_updates_needs_you_late_count_teams_and_refreshes_cache") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let mut state = State::new();
        state.config.features.tasks = true;
        state.config.features.people = true;
        state.ai_notes.settings = Some(profile("Avery Reed"));
        state.tasks.teams = serde_json::from_value(serde_json::json!({
            "teams": [
                {
                    "name": "Product",
                    "members": ["Avery Reed"]
                },
                {
                    "name": "Design",
                    "members": ["Dana Ortiz"]
                }
            ]
        }))
        .unwrap();
        let summary = r#"{"title":"Weekly sync","todo":[
            {"task":"Alias late task","owner":"Avery R"},
            {"task":"Dana alias task","owner":"Dana O"},
            {"task":"Ambiguous alias task","owner":"Avery"}
        ]}"#;
        state.meetings = vec![meeting(root.path(), TODAY, summary)];
        state.tasks.all = build_tasks(
            &state.meetings,
            &state.tasks.pipeline,
            &state.tasks.projects,
            &state.tasks.overrides,
            &state.tasks.checked,
        );
        state.tasks.all[0].due_date = TODAY.checked_sub_signed(chrono::Duration::days(2));
        state.tasks.all[1].due_date = Some(TODAY);
        state.people.affiliations = people::Affiliations::identity(&state.config);
        state.go_home();

        let mut rt = Runtime::with_text(
            state,
            super::super::view,
            (1300.0, 900.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        settle(&mut rt);

        let section_texts = |rt: &Runtime<State>| {
            let elements = rt.elements();
            let needs: Vec<_> = elements
                .iter()
                .filter(|e| {
                    e.path.contains("/home-needs-you/") && !e.path.contains("/home-waiting/")
                })
                .filter_map(|e| e.text.clone())
                .collect();
            let waiting: Vec<_> = elements
                .iter()
                .filter(|e| e.path.contains("/home-waiting/"))
                .filter_map(|e| e.text.clone())
                .collect();
            let teams: Vec<_> = elements
                .iter()
                .filter(|e| e.path.contains("/home-teams/"))
                .filter_map(|e| e.text.clone())
                .collect();
            (needs, waiting, teams)
        };

        let (needs_before, waiting_before, teams_before) = section_texts(&rt);
        assert_eq!(task_counts(&rt.state, TODAY), (1, 0));
        assert!(!needs_before.iter().any(|t| t == "Alias late task"));
        assert!(!waiting_before.iter().any(|t| t == "Alias late task"));
        assert!(needs_before.iter().any(|t| t == "Ambiguous alias task"));
        assert!(!waiting_before.iter().any(|t| t == "Ambiguous alias task"));
        assert!(teams_before.is_empty());

        let roster = "\
| Person | Role | Aliases |
| --- | --- | --- |
| Avery Reed | Lead | Avery R / Avery |
| Avery Patel | Eng | Avery |
| Dana Ortiz | Design | Dana O |
";
        rt.update(|s, _| {
            s.people.affiliations = people::Affiliations::with_roster(&s.config, roster);
        });
        settle(&mut rt);

        let (needs_after, waiting_after, teams_after) = section_texts(&rt);
        assert_eq!(task_counts(&rt.state, TODAY), (1, 1));
        assert!(needs_after.iter().any(|t| t == "Alias late task"));
        assert!(!waiting_after.iter().any(|t| t == "Alias late task"));
        assert!(!needs_after.iter().any(|t| t == "Ambiguous alias task"));
        assert!(!waiting_after.iter().any(|t| t == "Ambiguous alias task"));
        assert!(teams_after.iter().any(|t| t == "Design"));
        assert!(teams_after.iter().any(|t| t == "Dana alias task"));
        assert_eq!(rt.state.tasks.all[0].owner.as_deref(), Some("Avery R"));
        assert!(rt.state.tasks.teams.teams[0].aliases.is_empty());

        let ambiguous_roster = "\
| Person | Role | Aliases |
| --- | --- | --- |
| Avery Reed | Lead | Avery R / Avery |
| Avery Patel | Eng | Avery R / Avery |
| Dana Ortiz | Design | Dana O |
";
        rt.update(|s, _| {
            s.people.affiliations = people::Affiliations::with_roster(&s.config, ambiguous_roster);
        });
        settle(&mut rt);

        let (needs_ambig, waiting_ambig, _) = section_texts(&rt);
        assert_eq!(task_counts(&rt.state, TODAY), (0, 0));
        assert!(!needs_ambig.iter().any(|t| t == "Alias late task"));
        assert!(!waiting_ambig.iter().any(|t| t == "Alias late task"));
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn ambiguous_single_word_kb_alias_refreshes_cached_home_cards() {
        use rune::{Env, Runtime, text::TextSystem};

        if in_parent("ambiguous_single_word_kb_alias_refreshes_cached_home_cards") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let mut state = State::new();
        state.config.features.tasks = true;
        state.config.features.people = true;
        state.ai_notes.settings = Some(profile("Alex Kim"));
        state.tasks.teams = serde_json::from_value(serde_json::json!({
            "teams": [{
                "name": "Eng",
                "members": ["Alex Kim"]
            }]
        }))
        .unwrap();
        let summary = r#"{"title":"Weekly sync","todo":[
            {"task":"First-name late task","owner":"Alex"}
        ]}"#;
        state.meetings = vec![meeting(root.path(), TODAY, summary)];
        state.tasks.all = build_tasks(
            &state.meetings,
            &state.tasks.pipeline,
            &state.tasks.projects,
            &state.tasks.overrides,
            &state.tasks.checked,
        );
        state.tasks.all[0].due_date = TODAY.checked_sub_signed(chrono::Duration::days(2));
        state.people.affiliations = people::Affiliations::identity(&state.config);
        state.go_home();

        let mut rt = Runtime::with_text(
            state,
            super::super::view,
            (1300.0, 900.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        settle(&mut rt);

        let section_texts = |rt: &Runtime<State>| {
            let elements = rt.elements();
            let needs: Vec<_> = elements
                .iter()
                .filter(|e| {
                    e.path.contains("/home-needs-you/") && !e.path.contains("/home-waiting/")
                })
                .filter_map(|e| e.text.clone())
                .collect();
            let waiting: Vec<_> = elements
                .iter()
                .filter(|e| e.path.contains("/home-waiting/"))
                .filter_map(|e| e.text.clone())
                .collect();
            (needs, waiting)
        };

        let (needs_before, waiting_before) = section_texts(&rt);
        assert_eq!(task_counts(&rt.state, TODAY), (1, 1));
        assert!(needs_before.iter().any(|t| t == "First-name late task"));
        assert!(!waiting_before.iter().any(|t| t == "First-name late task"));

        let roster = "\
| Person | Role | Aliases |
| --- | --- | --- |
| Alex Kim | Eng | Alex |
| Alex Lee | Ops | Alex |
";
        rt.update(|s, _| {
            s.people.affiliations = people::Affiliations::with_roster(&s.config, roster);
        });
        settle(&mut rt);

        let (needs_after, waiting_after) = section_texts(&rt);
        assert_eq!(task_counts(&rt.state, TODAY), (0, 0));
        assert!(!needs_after.iter().any(|t| t == "First-name late task"));
        assert!(!waiting_after.iter().any(|t| t == "First-name late task"));
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn malformed_legacy_projects_shows_unavailable_on_home() {
        if in_parent("malformed_legacy_projects_shows_unavailable_on_home") {
            return;
        }
        let root = sidenote::core::state_dir();
        let mut config = sidenote::core::Config::load_in(&root).unwrap();
        config.features.projects = true;
        config.features.tasks = true;
        config.save(&root).unwrap();
        let path = root.join("projects.json");
        let raw = b"{not valid json";
        std::fs::write(&path, raw).unwrap();
        let mut s = State::new();
        s.go_meetings();
        s.sidebar_open.set(false);
        let mut rt = rune::Runtime::with_text(
            s,
            super::super::view,
            (1500.0, 900.0),
            rune::Env::default(),
            rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        settle(&mut rt);
        rt.update(|s, _| s.go_home());
        settle(&mut rt);
        settle_areas(&mut rt);
        rt.update(|s, _| {
            assert_eq!(
                s.tasks.store.load_projects().unwrap(),
                sidenote::core::Projects::default()
            );
            assert!(s.areas.projects_unreadable);
            assert!(!s.areas.has_projects_snapshot());
        });
        assert_project_status(&rt, "Projects unavailable. Try reloading.");
        assert_eq!(std::fs::read(&path).unwrap(), raw);
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn one_unreadable_project_journal_keeps_readable_projects_on_home() {
        if in_parent("one_unreadable_project_journal_keeps_readable_projects_on_home") {
            return;
        }
        let mut rt = projects_home(false, false);
        settle_areas(&mut rt);
        let owner = sidenote::core::DeviceSettings::load().unwrap().id;
        let store_dir = sidenote::core::state_dir()
            .join("state")
            .join(owner)
            .join(blake3::hash(b"projects.json").to_hex().as_str());
        std::fs::create_dir_all(&store_dir).unwrap();
        let journal = store_dir.join("bad.json");
        let raw = b"{corrupt journal";
        std::fs::write(&journal, raw).unwrap();
        rt.update(|s, _| s.refresh_areas());
        settle_areas(&mut rt);
        rt.update(|s, _| {
            assert!(sidenote::core::areas::projects_store_unreadable(
                &sidenote::core::state_dir()
            ));
            assert!(!s.areas.projects_unreadable);
            assert!(s.areas.has_projects_snapshot());
        });
        assert_eq!(std::fs::read(&journal).unwrap(), raw);
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn missing_and_empty_projects_store_are_not_unavailable() {
        if in_parent("missing_and_empty_projects_store_are_not_unavailable") {
            return;
        }
        let mut rt = projects_home(false, false);
        settle_areas(&mut rt);
        settle_memory(&mut rt);
        let path = sidenote::core::state_dir().join("projects.json");
        std::fs::remove_file(&path).unwrap();
        rt.update(|s, _| s.refresh_areas());
        settle_areas(&mut rt);
        rt.update(|s, _| {
            assert!(!s.areas.projects_unreadable);
            assert!(s.areas.has_projects_snapshot());
        });
        std::fs::write(&path, b"{}").unwrap();
        rt.update(|s, _| s.refresh_areas());
        settle_areas(&mut rt);
        rt.update(|s, _| {
            assert!(!s.areas.projects_unreadable);
            assert!(s.areas.has_projects_snapshot());
        });
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn newly_synced_meeting_counts_in_project_before_areas_snapshot() {
        if in_parent("newly_synced_meeting_counts_in_project_before_areas_snapshot") {
            return;
        }
        let mut rt = projects_home(false, false);
        settle_areas(&mut rt);
        let extra_root = tempfile::tempdir().unwrap();
        let mut synced = meeting(
            extra_root.path(),
            TODAY - chrono::Days::new(1),
            r#"{"title":"Synced standup"}"#,
        );
        synced.started = Some(Local::now() - chrono::TimeDelta::hours(1));
        let synced_id = synced.id.clone();
        rt.update(|s, _| {
            s.areas.activity.projects.clear();
            s.tasks.pipeline.insert(
                synced_id.clone(),
                sidenote::core::TasksFile {
                    meeting_project: Some("Vendor pilot".into()),
                    ..Default::default()
                },
            );
            s.meetings.push(synced);
            s.sync_new_meeting_projects();
            assert_eq!(s.nav.project_counts.get("Vendor pilot").copied(), Some(2));
            assert_eq!(
                s.nav.meeting_project.get(&synced_id).map(String::as_str),
                Some("Vendor pilot")
            );
            assert!(
                s.areas
                    .activity
                    .projects
                    .contains(&sidenote::core::areas::project_id("Vendor pilot"))
            );
            if let Some(m) = s.meetings.iter_mut().find(|m| m.id == synced_id) {
                m.started = Some(now() - chrono::TimeDelta::minutes(1));
            }
        });
        settle(&mut rt);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("Synced standup"))
        );
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn newly_synced_meeting_skips_legacy_area_alias() {
        if in_parent("newly_synced_meeting_skips_legacy_area_alias") {
            return;
        }
        let mut rt = projects_home(false, false);
        settle_areas(&mut rt);
        let extra_root = tempfile::tempdir().unwrap();
        let synced = meeting(
            extra_root.path(),
            TODAY - chrono::Days::new(1),
            r#"{"title":"Area alias sync"}"#,
        );
        let synced_id = synced.id.clone();
        let area_id = "a".repeat(32);
        rt.update(|s, _| {
            s.tasks.projects.other.insert(
                format!("area:{area_id}"),
                serde_json::json!({"id": area_id, "name": "Operations", "aliases": [], "status": "active"}),
            );
            s.tasks.projects.other.insert(
                "area-alias:OpsAlias".into(),
                serde_json::json!({"kind": "area", "area_id": area_id}),
            );
            s.tasks.pipeline.insert(
                synced_id.clone(),
                sidenote::core::TasksFile {
                    meeting_project: Some("OpsAlias".into()),
                    ..Default::default()
                },
            );
            s.meetings.push(synced);
            s.sync_new_meeting_projects();
            assert_eq!(s.nav.project_counts.get("OpsAlias").copied(), None);
            assert_eq!(s.nav.meeting_project.get(&synced_id), None);
        });
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn newly_synced_meeting_uses_tasks_when_no_meeting_project() {
        if in_parent("newly_synced_meeting_uses_tasks_when_no_meeting_project") {
            return;
        }
        let mut rt = projects_home(false, false);
        settle_areas(&mut rt);
        let extra_root = tempfile::tempdir().unwrap();
        let mut synced = meeting(
            extra_root.path(),
            TODAY - chrono::Days::new(1),
            r#"{"title":"Task tagged sync","todo":[{"task":"Follow up with vendor"}]}"#,
        );
        synced.started = Some(Local::now() - chrono::TimeDelta::hours(1));
        let synced_id = synced.id.clone();
        rt.update(|s, _| {
            s.tasks.pipeline.insert(
                synced_id.clone(),
                sidenote::core::TasksFile {
                    meeting_project: None,
                    tasks: vec![sidenote::core::TaskTag {
                        i: 0,
                        project: "Vendor pilot".into(),
                        new: false,
                        mine: None,
                    }],
                },
            );
            s.meetings.push(synced);
            s.sync_new_meeting_projects();
            assert_eq!(s.nav.project_counts.get("Vendor pilot").copied(), Some(2));
            assert_eq!(
                s.nav.meeting_project.get(&synced_id).map(String::as_str),
                Some("Vendor pilot")
            );
        });
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn day_sentence_covers_meetings_late_and_unloaded_data() {
        let root = tempfile::tempdir().unwrap();
        let upcoming_root = tempfile::tempdir().unwrap();
        let mut past = meeting(
            root.path(),
            TODAY,
            r#"{"title":"Morning standup","todo":[
                {"task":"Confirm the clinic list","owner":"Casey","due":"2026-11-23"},
                {"task":"Send deck","owner":"Casey","due":"2026-11-24"},
                {"task":"Draft note","owner":"Casey","due":"2026-11-24"}
            ]}"#,
        );
        past.started = Some(now() - chrono::TimeDelta::hours(2));
        let mut upcoming = meeting(upcoming_root.path(), TODAY, r#"{"title":"Evening sync"}"#);
        upcoming.started = Some(now() + chrono::TimeDelta::hours(1));
        let mut yesterday = meeting(
            root.path(),
            TODAY - chrono::Days::new(1),
            r#"{"title":"Yesterday sync"}"#,
        );
        yesterday.started = Some(now() - chrono::TimeDelta::days(1));
        let tasks = build_tasks(
            std::slice::from_ref(&past),
            &Default::default(),
            &Default::default(),
            &Default::default(),
            &Default::default(),
        );
        let late_one = &tasks[0];
        let late_day = &tasks[1];
        let mut late_blank = tasks[2].clone();
        late_blank.title = String::new();
        assert_eq!(
            day_sentence(TODAY, (0, 0), &[], true, false),
            "Wednesday, 25 November"
        );
        assert_eq!(
            day_sentence(TODAY, (0, 0), &[], true, true),
            "No meetings today, and nothing is late."
        );
        assert_eq!(
            day_sentence(TODAY, (1, 1), &[], true, true),
            "One meeting left today, and nothing is late."
        );
        assert_eq!(
            day_sentence(TODAY, (2, 2), &[], true, true),
            "Two meetings left today, and nothing is late."
        );
        assert_eq!(
            day_sentence(TODAY, (1, 0), &[], true, true),
            "One meeting recorded today, and nothing is late."
        );
        assert_eq!(
            day_sentence(TODAY, (2, 0), &[], true, true),
            "Two meetings recorded today, and nothing is late."
        );
        assert_eq!(
            day_sentence(TODAY, (2, 2), &[late_one], true, true),
            "Two meetings left today. Confirm the clinic list is 2 days late."
        );
        assert_eq!(
            day_sentence(TODAY, (1, 1), &[late_day], true, true),
            "One meeting left today. Send deck is 1 day late."
        );
        assert_eq!(
            day_sentence(TODAY, (1, 0), &[&late_blank], true, true),
            "One meeting recorded today. One task is 1 day late."
        );
        assert_eq!(
            day_sentence(TODAY, (2, 1), &[late_one, late_day], true, true),
            "One meeting left today. Two tasks are late."
        );

        assert_eq!(
            day_sentence(TODAY, (0, 0), &[], false, true),
            "No meetings today."
        );
        assert_eq!(
            day_sentence(TODAY, (2, 1), &[], false, true),
            "One meeting left today."
        );
        assert_eq!(
            day_sentence(TODAY, (2, 2), &[], false, true),
            "Two meetings left today."
        );
        assert_eq!(
            day_sentence(TODAY, (1, 0), &[], false, true),
            "One meeting recorded today."
        );
        assert_eq!(
            day_sentence(TODAY, (2, 0), &[], false, true),
            "Two meetings recorded today."
        );
        assert_eq!(
            today_meeting_counts(&[past, upcoming, yesterday], now()),
            (2, 1)
        );
    }

    #[test]
    fn time_until_rounds_up_and_names_hours() {
        for (seconds, label) in [
            (1, "In 1 minute"),
            (25 * 60, "In 25 minutes"),
            (3600, "In 1 hour"),
            (2 * 3600 - 59, "In 2 hours"),
            (2 * 3600 - 60, "In 1 hour 59 minutes"),
        ] {
            let start = now() + chrono::Duration::seconds(seconds);
            assert_eq!(time_until(start, now()), label);
        }
    }

    #[test]
    fn day_sentence_updates_when_meeting_start_passes() {
        if in_parent("day_sentence_updates_when_meeting_start_passes") {
            return;
        }
        let before = TODAY
            .and_hms_opt(11, 0, 0)
            .unwrap()
            .and_local_timezone(Local)
            .unwrap();
        let after = TODAY
            .and_hms_opt(13, 0, 0)
            .unwrap()
            .and_local_timezone(Local)
            .unwrap();
        NOW_OVERRIDE.set(Some(before));
        let root = tempfile::tempdir().unwrap();
        let mut s = State::new();
        s.go_home();
        s.config.features.tasks = true;
        s.config.features.projects = false;
        s.meetings = vec![meeting(root.path(), TODAY, r#"{"title":"Noon sync"}"#)];
        let mut rt = rune::Runtime::with_text(
            s,
            super::super::view,
            (1300.0, 900.0),
            rune::Env::default(),
            rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        let shown = |rt: &rune::Runtime<State>, text: &str| {
            rt.elements()
                .iter()
                .any(|el| el.text.as_deref() == Some(text))
        };
        settle(&mut rt);
        assert!(shown(&rt, "One meeting left today, and nothing is late."));
        assert!(shown(&rt, "In 1 hour"));
        NOW_OVERRIDE.set(Some(before + chrono::Duration::minutes(1)));
        rt.update(|_, _| {});
        settle(&mut rt);
        assert!(shown(&rt, "In 59 minutes"));
        NOW_OVERRIDE.set(Some(after));
        rt.update(|_, _| {});
        settle(&mut rt);
        assert!(shown(
            &rt,
            "One meeting recorded today, and nothing is late."
        ));
        assert!(!shown(&rt, "One meeting left today, and nothing is late."));
        NOW_OVERRIDE.set(None);
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn home_due_text_leaves_room_for_task_titles() {
        if in_parent("home_due_text_leaves_room_for_task_titles") {
            return;
        }
        const TITLE: &str = "Send the contract";
        const TEAM: &str = "Customer Success";
        const LONG: &str = "as soon as the client's legal team has signed off the revised data processing terms and sent them back to us";
        let mut s = State::new();
        let mut task = open_task("sync", TITLE, "", "Operations", None);
        task.due = Some(LONG.into());
        s.tasks.all = vec![task];
        let mut rt = rune::Runtime::with_text(
            s,
            |s, _| {
                let p = theme::palette(false);
                let task = &s.tasks.all[0];
                col()
                    .w_full()
                    .max_w(660.0)
                    .px(16.0)
                    .child(task_row(0, task, false, TODAY, p))
                    .child(team_row("ops", TEAM, task, TODAY, p))
            },
            (480.0, 800.0),
            rune::Env::default(),
            rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        for (due, shown, cut) in [
            (LONG, LONG, true),
            ("3 days late", "3 days late", false),
            ("by\nFriday\nnoon", "by Friday noon", false),
            ("by\r\nFriday\r\nnoon", "by Friday noon", false),
        ] {
            rt.update(|s, _| s.tasks.all[0].due = Some(due.into()));
            for width in [480.0, 900.0] {
                rt.set_viewport((width, 800.0), 1.0);
                settle(&mut rt);
                let warnings = rt.overflow_warnings();
                assert!(warnings.is_empty(), "{width}: {warnings:?}");
                let elements = rt.elements();
                let team = elements.iter().find(|e| e.text.as_deref() == Some(TEAM));
                assert!(!team.unwrap().text_cut, "team name at {width}");
                for (key, action) in [
                    ("home-task-0", "Open Tasks"),
                    ("home-team-ops", "Open Teams"),
                ] {
                    let row = elements
                        .iter()
                        .find(|e| e.key.as_deref() == Some(key))
                        .unwrap();
                    assert_eq!(row.rect[3], row_height(Size::ROW), "{key} at {width}");
                    let child = |value: &str| {
                        elements
                            .iter()
                            .find(|e| {
                                e.path.starts_with(&row.path) && e.text.as_deref() == Some(value)
                            })
                            .unwrap()
                    };
                    let title = child(TITLE);
                    let meta = child(shown);
                    assert!(title.rect[2] >= 100.0, "{key} at {width}: {:?}", title.rect);
                    assert!(title.rect[0] + title.rect[2] <= meta.rect[0] + 1.0);
                    assert!(meta.rect[0] + meta.rect[2] <= row.rect[0] + row.rect[2] + 1.0);
                    assert!(meta.rect[2] > 0.0);
                    assert_eq!(meta.text_cut, cut, "{key} at {width}");
                    if !cut {
                        assert!(meta.rect[2] + 1.0 >= meta.text_size.unwrap()[0]);
                    }
                    let name = row.accessible_name.as_deref().unwrap();
                    assert!(
                        name.starts_with(action) && name.contains(TITLE) && name.contains(shown)
                    );
                }
            }
            assert_eq!(rt.state.tasks.all[0].due.as_deref(), Some(due));
        }
        for raw_title in ["Send\nthe\ncontract", "Send\r\nthe\r\ncontract"] {
            rt.update(|s, _| {
                s.tasks.all[0].title = raw_title.into();
                s.tasks.all[0].due = Some("by\nFriday\nnoon".into());
            });
            rt.set_viewport((480.0, 800.0), 1.0);
            settle(&mut rt);
            let elements = rt.elements();
            for key in ["home-task-0", "home-team-ops"] {
                let row = elements
                    .iter()
                    .find(|e| e.key.as_deref() == Some(key))
                    .unwrap();
                assert_eq!(row.rect[3], row_height(Size::ROW), "{key}");
                assert!(
                    elements
                        .iter()
                        .any(|e| e.path.starts_with(&row.path) && e.text.as_deref() == Some(TITLE)),
                    "{key}"
                );
            }
            assert_eq!(rt.state.tasks.all[0].title, raw_title);
        }
        rt.update(|s, _| {
            s.tasks.all[0].title = TITLE.into();
            s.tasks.all[0].due_date = Some(TODAY);
        });
        for width in [320.0, 480.0, 900.0] {
            rt.set_viewport((width, 800.0), 1.0);
            settle(&mut rt);
            let warnings = rt.overflow_warnings();
            assert!(warnings.is_empty(), "{width}: {warnings:?}");
            let elements = rt.elements();
            for (key, name) in [
                ("home-task-0", format!("Open Tasks: {TITLE}, Today")),
                (
                    "home-team-ops",
                    format!("Open Teams: {TEAM}, {TITLE}, Today"),
                ),
            ] {
                let row = elements
                    .iter()
                    .find(|e| e.key.as_deref() == Some(key))
                    .unwrap();
                assert_eq!(row.accessible_name.as_deref(), Some(name.as_str()));
                let meta = elements
                    .iter()
                    .find(|e| e.path.starts_with(&row.path) && e.text.as_deref() == Some("Today"))
                    .unwrap();
                assert!(!meta.text_cut, "{key} at {width}");
            }
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn home_two_column_layout_stacks_and_fits_small_window() {
        if in_parent("home_two_column_layout_stacks_and_fits_small_window") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let mut s = State::new();
        s.config.features.projects = true;
        s.config.features.tasks = true;
        s.meetings = vec![meeting(
            root.path(),
            TODAY,
            r#"{"title":"Planning sync","todo":[{"task":"Send updated schedule"}]}"#,
        )];
        s.refresh_areas();
        wait_for_areas(&mut s);
        s.tasks.names.push("Pilot".into());
        s.areas
            .activity
            .projects
            .insert(sidenote::core::areas::project_id("Pilot"));
        let mid = s.meetings[0].id.clone();
        s.tasks.all.push(open_task(
            &mid,
            "Review pilot checklist",
            "Pilot",
            "",
            Some(TODAY),
        ));
        let mut rt = enter_overview(s);
        let rect = |rt: &rune::Runtime<State>, key| rt.presented(key).expect(key).0;
        let close = |a: f32, b: f32| assert!((a - b).abs() <= 1.0, "{a} != {b}");
        let sidebar = rect(&rt, "meeting-pane")[0];

        rt.set_viewport((1500.0, 900.0), 1.0);
        settle(&mut rt);
        let overview = rect(&rt, "home-overview");
        let left = rect(&rt, "home-left-col");
        let right = rect(&rt, "home-right-col");
        close(overview[2], 920.0);
        close(right[2], HOME_RIGHT_COL);
        close(left[2], 920.0 - HOME_RIGHT_COL - HOME_COL_GAP);
        close(right[0], left[0] + left[2] + HOME_COL_GAP);
        for open in [false, true] {
            rt.update(|s, _| s.sidebar_open.set(open));
            settle(&mut rt);
            close(rect(&rt, "home-overview")[2], 920.0);
            close(rect(&rt, "home-right-col")[2], 320.0);
            close(
                rect(&rt, "home-right-col")[0]
                    - rect(&rt, "home-left-col")[0]
                    - rect(&rt, "home-left-col")[2],
                56.0,
            );
        }

        for window in [779.0 + sidebar, 360.0] {
            rt.set_viewport((window, 900.0), 1.0);
            settle(&mut rt);
            let overview = rect(&rt, "home-overview");
            let left = rect(&rt, "home-left-col");
            let right = rect(&rt, "home-right-col");
            close(left[2], overview[2]);
            close(right[2], overview[2]);
            close(right[0], left[0]);
            close(right[1], left[1] + left[3] + SECTION_GAP);
            for el in rt
                .elements()
                .into_iter()
                .filter(|el| el.text.is_some() && el.path.contains("/home-overview/"))
            {
                assert!(
                    el.rect[0] >= overview[0] - 1.0
                        && el.rect[0] + el.rect[2] <= overview[0] + overview[2] + 1.0,
                    "{:?} overflows at {window}",
                    el.text
                );
            }
        }
        isolated_process::acknowledge_pass();
    }

    /// Home shows two columns from this pane width up. `home_page_shell` compares the measured
    /// pane with the same number, written there as a literal.
    const TWO_COLUMN_PANE: f32 = 780.0;

    #[test]
    fn home_from_the_drawer_keeps_sections_apart_in_the_pane_and_above_ask() {
        const SECTIONS: [&str; 5] = [
            "home-today",
            "home-needs-you",
            "home-active-projects",
            "home-teams",
            "home-new-memory",
        ];
        if in_parent("home_from_the_drawer_keeps_sections_apart_in_the_pane_and_above_ask") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let mut s = State::new();
        s.config.features.projects = true;
        s.config.features.people = true;
        s.config.features.tasks = true;
        s.config.features.memory = true;
        s.ai_notes.settings = Some(profile("Casey"));
        s.meetings = vec![meeting(
            root.path(),
            TODAY,
            r#"{"title":"Weekly sync","todo":[{"task":"Send the schedule","owner":"Casey"}]}"#,
        )];
        let mid = s.meetings[0].id.clone();
        s.refresh_areas();
        wait_for_areas(&mut s);
        for idx in 1..=3 {
            let project = format!("Project {idx}");
            let team = format!("Team {idx}");
            s.tasks.names.push(project.clone());
            s.areas
                .activity
                .projects
                .insert(sidenote::core::areas::project_id(&project));
            s.tasks.all.push(open_task(
                &mid,
                &format!("Task for {project}"),
                &project,
                &team,
                Some(TODAY + chrono::Duration::days(idx)),
            ));
            s.tasks.teams.teams.push(sidenote::core::Team {
                id: format!("t-{idx}"),
                name: team,
                members: vec![],
                aliases: Default::default(),
            });
            s.memory.records.push(memory_record(
                &format!("m-{idx}"),
                RecordType::Decision,
                &format!("Fresh decision {idx}"),
                None,
                &format!("{}T10:0{idx}:00+00:00", TODAY.format("%Y-%m-%d")),
            ));
        }
        s.open_people();
        s.sidebar_open.set(false);
        let mut rt = rune::Runtime::with_text(
            s,
            super::super::view,
            (390.0, 844.0),
            rune::Env::default(),
            rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        settle(&mut rt);
        let rect = |rt: &rune::Runtime<State>, key: &str| rt.presented(key).expect(key).0;
        let sections = |rt: &rune::Runtime<State>| SECTIONS.map(|key| rect(rt, key));
        let assert_apart = |rt: &rune::Runtime<State>, context: &str| {
            let rects = sections(rt);
            for (i, a) in rects.iter().enumerate() {
                assert!(a[2] > 0.0 && a[3] > 0.0, "{context}: {} {a:?}", SECTIONS[i]);
                for (j, b) in rects.iter().enumerate().skip(i + 1) {
                    assert!(
                        a[0] + a[2] <= b[0]
                            || b[0] + b[2] <= a[0]
                            || a[1] + a[3] <= b[1]
                            || b[1] + b[3] <= a[1],
                        "{context}: {} {a:?} overlaps {} {b:?}",
                        SECTIONS[i],
                        SECTIONS[j]
                    );
                }
            }
        };
        let assert_in_pane = |rt: &rune::Runtime<State>, context: &str| {
            let pane = rect(rt, "meeting-pane");
            assert_eq!((pane[0], pane[2]), (0.0, 390.0), "{context}");
            for (key, r) in SECTIONS.iter().zip(sections(rt)) {
                assert!(
                    r[0] >= pane[0] && r[0] + r[2] <= pane[0] + pane[2],
                    "{context}: {key} {r:?} leaves {pane:?}"
                );
            }
        };
        let assert_clears_ask = |rt: &mut rune::Runtime<State>, context: &str| {
            let [x, y, w, h] = rect(rt, "home-scroll");
            rt.wheel(x + w / 2.0, y + h / 2.0, -5000.0);
            settle(rt);
            let end = rt.scroll_offset_f64("home-scroll").unwrap().1;
            assert!(end > 0.0, "{context}: Home does not scroll");
            rt.wheel(x + w / 2.0, y + h / 2.0, -5000.0);
            settle(rt);
            assert_eq!(rt.scroll_offset_f64("home-scroll").unwrap().1, end);
            let last = sections(rt)
                .iter()
                .map(|r| r[1] + r[3])
                .fold(f32::MIN, f32::max);
            let bar = rect(rt, "ask-overlay")[1].min(rect(rt, "ask-pill")[1]);
            assert!(
                last > y && last <= bar,
                "{context}: the last section ends at {last}, the Ask bar starts at {bar}"
            );
        };

        assert!(rt.state.page() == Page::People);
        assert!(!rt.state.sidebar_is_open());
        assert!(rt.find("nav-home").is_none());
        click(&mut rt, "sidebar-toggle");
        assert!(rt.state.sidebar_is_open());
        click(&mut rt, "nav-home");
        assert!(rt.state.page() == Page::Home);
        assert!(!rt.state.sidebar_is_open());
        assert!(rt.find("nav-home").is_none() && rt.find("nav-scrim").is_none());
        assert_apart(&rt, "390, drawer closed");
        assert_in_pane(&rt, "390, drawer closed");

        let closed = sections(&rt);
        click(&mut rt, "sidebar-toggle");
        assert!(rt.state.sidebar_is_open() && rt.state.page() == Page::Home);
        let (drawer, scrim) = (rect(&rt, "nav"), rect(&rt, "nav-scrim"));
        assert_eq!((drawer[0], scrim[0], scrim[2]), (0.0, 0.0, 390.0));
        assert!(drawer[2] > closed[0][0], "the drawer lies over Home");
        assert_in_pane(&rt, "390, drawer open");
        assert_eq!(sections(&rt), closed, "the drawer moves nothing");
        click(&mut rt, "sidebar-toggle");
        assert!(!rt.state.sidebar_is_open());
        assert_clears_ask(&mut rt, "390");

        for docked in [false, true] {
            rt.update(|s, _| s.sidebar_open.set(docked));
            rt.set_viewport((1500.0, 900.0), 1.0);
            settle(&mut rt);
            assert_apart(&rt, "1500");
            let sidebar = rect(&rt, "meeting-pane")[0];
            assert_eq!(sidebar > 0.0, docked);
            for (pane, wide) in [(TWO_COLUMN_PANE, true), (TWO_COLUMN_PANE - 1.0, false)] {
                let context = format!("pane {pane}, docked {docked}");
                rt.set_viewport((pane + sidebar, 900.0), 1.0);
                settle(&mut rt);
                assert_eq!(rect(&rt, "page-shell")[2], pane, "{context}");
                let left = rect(&rt, "home-left-col");
                let right = rect(&rt, "home-right-col");
                if wide {
                    assert_eq!(left[1], right[1], "{context}");
                    assert!(left[0] + left[2] < right[0], "{context}");
                } else {
                    assert_eq!(left[0], right[0], "{context}");
                    assert!(left[1] + left[3] < right[1], "{context}");
                }
                assert_apart(&rt, &context);
            }
        }
        rt.set_viewport((1500.0, 480.0), 1.0);
        settle(&mut rt);
        assert_clears_ask(&mut rt, "1500");
        isolated_process::acknowledge_pass();
    }

    fn memory_record(
        id: &str,
        record_type: RecordType,
        text: &str,
        project: Option<&str>,
        updated_at: &str,
    ) -> sidenote::core::memory::MemoryRecord {
        sidenote::core::memory::MemoryRecord {
            assignment: None,
            id: id.into(),
            record_type,
            text: Some(text.into()),
            project: project.map(Into::into),
            people: vec![],
            sources: vec![],
            first_seen: None,
            last_confirmed: None,
            status: RecordStatus::Active,
            basis: sidenote::core::memory::Basis::OwnerConfirmed,
            supersedes: None,
            updated_at: updated_at.into(),
            source_fingerprint: String::new(),
            source_fingerprints: vec![],
        }
    }

    fn open_task(
        meeting_id: &str,
        title: &str,
        project: &str,
        team: &str,
        due: Option<NaiveDate>,
    ) -> TaskItem {
        TaskItem {
            meeting_id: meeting_id.into(),
            meeting_title: String::new(),
            meeting_date: None,
            meeting_rank: 0,
            index: 0,
            task: title.into(),
            stable_id: String::new(),
            title: title.into(),
            description: String::new(),
            status: TaskStatus::Todo,
            waiting_on: None,
            waiting_label: None,
            subtasks: Vec::new(),
            team: team.into(),
            owner: None,
            due: None,
            due_date: due,
            due_default: false,
            stamp: None,
            project: project.into(),
            area_id: None,
            mine: None,
            done: false,
            edited: false,
            manual: false,
        }
    }

    #[test]
    fn right_column_caps_each_section_at_three_and_opens_all_links() {
        if in_parent("right_column_caps_each_section_at_three_and_opens_all_links") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let mut s = State::new();
        s.config.features.projects = true;
        s.config.features.people = true;
        s.config.features.tasks = true;
        s.config.features.memory = true;
        s.meetings = vec![meeting(root.path(), TODAY, r#"{"title":"Weekly sync"}"#)];
        let mid = s.meetings[0].id.clone();
        s.refresh_areas();
        wait_for_areas(&mut s);

        for idx in 1..=4 {
            let pname = format!("Project {idx}");
            s.tasks.names.push(pname.clone());
            s.areas
                .activity
                .projects
                .insert(sidenote::core::areas::project_id(&pname));
            s.tasks.all.push(open_task(
                &mid,
                &format!("Task for {pname}"),
                &pname,
                &format!("Team {idx}"),
                Some(TODAY + chrono::Duration::days(idx)),
            ));
            s.tasks.teams.teams.push(sidenote::core::Team {
                id: format!("t-{idx}"),
                name: format!("Team {idx}"),
                members: vec![],
                aliases: Default::default(),
            });
            s.memory.records.push(memory_record(
                &format!("m-{idx}"),
                RecordType::Decision,
                &format!("Fresh decision {idx}"),
                None,
                &format!("{}T10:0{idx}:00+00:00", TODAY.format("%Y-%m-%d")),
            ));
        }
        s.memory.records.push(memory_record(
            "m-old",
            RecordType::Story,
            "Old background fact",
            None,
            &format!(
                "{}T10:00:00+00:00",
                (TODAY - chrono::Duration::days(10)).format("%Y-%m-%d")
            ),
        ));

        let mut rt = enter_overview(s);
        let project_rows = rt
            .elements()
            .into_iter()
            .filter(|e| {
                e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("home-project-"))
            })
            .count();
        let team_rows = rt
            .elements()
            .into_iter()
            .filter(|e| {
                e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("home-team-"))
            })
            .count();
        let memory_rows = rt
            .elements()
            .into_iter()
            .filter(|e| {
                e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("home-memory-"))
            })
            .count();
        assert_eq!(project_rows, 3, "Projects capped at 3");
        assert_eq!(team_rows, 3, "Teams capped at 3");
        assert_eq!(memory_rows, 3, "New in Memory capped at 3");

        let has_text = |rt: &rune::Runtime<State>, txt: &str| {
            rt.elements().iter().any(|e| e.text.as_deref() == Some(txt))
        };
        assert!(
            has_text(&rt, "All 4"),
            "Projects and Teams All 4 link shown"
        );
        assert!(has_text(&rt, "All 5"), "Memory All 5 link shown");

        let py = rt.presented("home-active-projects").unwrap().0[1];
        let ty = rt.presented("home-teams").unwrap().0[1];
        let my = rt.presented("home-new-memory").unwrap().0[1];
        assert!(
            py < ty && ty < my,
            "Expected Projects < Teams < New in Memory ({py}, {ty}, {my})"
        );

        click(&mut rt, "home-all-projects");
        rt.update(|s, _| assert!(s.page() == Page::Projects));

        rt.update(|s, _| s.go_home());
        settle(&mut rt);
        click(&mut rt, "home-all-teams");
        rt.update(|s, _| {
            assert!(s.page() == Page::People);
            assert!(s.people.teams_open);
        });

        rt.update(|s, _| s.go_home());
        settle(&mut rt);
        let memory_row = rt
            .elements()
            .into_iter()
            .filter_map(|e| e.key)
            .find_map(|k| k.strip_prefix("home-memory-").map(str::to_owned))
            .unwrap();
        for (key, opened) in [
            ("home-all-memory".to_owned(), None),
            (format!("home-memory-{memory_row}"), Some(memory_row)),
        ] {
            rt.update(|s, _| {
                s.memory.tab = memory::Tab::Review;
                s.memory.project = Some("Another project".into());
                s.go_home();
            });
            settle(&mut rt);
            click(&mut rt, &key);
            rt.update(|s, _| {
                assert!(s.on_memory());
                assert_eq!(s.memory.tab, memory::Tab::Accepted);
                assert_eq!(s.memory.project, None);
                assert_eq!(s.memory.panel, opened.is_some());
                if opened.is_some() {
                    assert_eq!(s.memory.cursor, opened);
                }
            });
        }

        isolated_process::acknowledge_pass();
    }

    #[test]
    fn right_column_hides_quiet_items_and_empty_sections() {
        if in_parent("right_column_hides_quiet_items_and_empty_sections") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let mut s = State::new();
        s.config.features.projects = true;
        s.config.features.people = true;
        s.config.features.tasks = true;
        s.config.features.memory = true;
        s.meetings = vec![meeting(root.path(), TODAY, r#"{"title":"Planning"}"#)];
        s.refresh_areas();
        wait_for_areas(&mut s);

        s.tasks.names.push("QuietProject".into());
        s.areas
            .activity
            .projects
            .insert(sidenote::core::areas::project_id("QuietProject"));
        s.tasks.teams.teams.push(sidenote::core::Team {
            id: "t-quiet".into(),
            name: "QuietTeam".into(),
            members: vec![],
            aliases: Default::default(),
        });
        s.memory.records.push(memory_record(
            "m-old",
            RecordType::Decision,
            "Old decision",
            None,
            &format!(
                "{}T10:00:00+00:00",
                (TODAY - chrono::Duration::days(5)).format("%Y-%m-%d")
            ),
        ));
        s.memory.records.push(memory_record(
            "m-q",
            RecordType::Question,
            "Open question text",
            None,
            &format!("{}T10:00:00+00:00", TODAY.format("%Y-%m-%d")),
        ));

        let rt = enter_overview(s);
        assert!(rt.find("home-active-projects").is_none());
        assert!(rt.find("home-teams").is_none());
        assert!(rt.find("home-new-memory").is_none());
        assert!(rt.find("home-right-col").is_none());
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn right_column_updates_when_project_team_or_memory_changes() {
        if in_parent("right_column_updates_when_project_team_or_memory_changes") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let mut s = State::new();
        s.config.features.projects = true;
        s.config.features.people = true;
        s.config.features.tasks = true;
        s.config.features.memory = true;
        s.meetings = vec![meeting(root.path(), TODAY, r#"{"title":"Sync"}"#)];
        let mid = s.meetings[0].id.clone();
        s.refresh_areas();
        wait_for_areas(&mut s);

        s.tasks.names.push("Vendor pilot".into());
        s.areas
            .activity
            .projects
            .insert(sidenote::core::areas::project_id("Vendor pilot"));
        s.tasks.teams.teams.push(sidenote::core::Team {
            id: "t-ops".into(),
            name: "Operations".into(),
            members: vec![],
            aliases: Default::default(),
        });
        s.tasks.all.push(open_task(
            &mid,
            "delivery-window-v1",
            "Vendor pilot",
            "Operations",
            Some(TODAY - chrono::Duration::days(1)),
        ));
        s.memory.records.push(memory_record(
            "m-1",
            RecordType::Decision,
            "pilot-price-v1",
            None,
            &format!("{}T10:00:00+00:00", TODAY.format("%Y-%m-%d")),
        ));

        let mut rt = enter_overview(s);
        let has_text = |rt: &rune::Runtime<State>, txt: &str| {
            rt.elements().iter().any(|e| e.text.as_deref() == Some(txt))
        };
        assert!(has_text(&rt, "delivery-window-v1"));
        assert!(has_text(&rt, "Late"));
        assert!(has_text(&rt, "pilot-price-v1"));

        rt.update(|s, _| {
            s.tasks.all[0].title = "delivery-window-v2".into();
            s.tasks.all[0].due_date = Some(TODAY);
            s.memory.records[0].text = Some("pilot-price-v2".into());
        });
        settle(&mut rt);

        assert!(!has_text(&rt, "delivery-window-v1"), "stale task text gone");
        assert!(!has_text(&rt, "pilot-price-v1"), "stale memory text gone");
        assert!(
            has_text(&rt, "delivery-window-v2"),
            "updated task text shown"
        );
        assert!(has_text(&rt, "Today"), "updated due label shown");
        assert!(has_text(&rt, "pilot-price-v2"), "updated memory text shown");
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn right_column_filters_tasks_decisions_and_meetings_by_window() {
        if in_parent("right_column_filters_tasks_decisions_and_meetings_by_window") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let mut s = State::new();
        s.config.features.projects = true;
        s.config.features.people = true;
        s.config.features.tasks = true;
        s.config.features.memory = true;
        let old_meeting = meeting(
            root.path(),
            TODAY - chrono::Duration::days(5),
            r#"{"title":"Old project meeting"}"#,
        );
        let old_mid = old_meeting.id.clone();
        s.meetings = vec![old_meeting];
        s.refresh_areas();
        wait_for_areas(&mut s);

        let add_project = |s: &mut State, name: &str| {
            s.tasks.names.push(name.into());
            s.areas
                .activity
                .projects
                .insert(sidenote::core::areas::project_id(name));
        };
        let add_team = |s: &mut State, id: &str, name: &str| {
            s.tasks.teams.teams.push(sidenote::core::Team {
                id: id.into(),
                name: name.into(),
                members: vec![],
                aliases: Default::default(),
            });
        };

        add_project(&mut s, "UndatedProj");
        add_team(&mut s, "t-undated", "UndatedTeam");
        s.tasks.all.push(open_task(
            &old_mid,
            "undated-task",
            "UndatedProj",
            "UndatedTeam",
            None,
        ));

        add_project(&mut s, "FarProj");
        add_team(&mut s, "t-far", "FarTeam");
        s.tasks.all.push(open_task(
            &old_mid,
            "far-task",
            "FarProj",
            "FarTeam",
            Some(TODAY + chrono::Duration::days(10)),
        ));

        add_project(&mut s, "OldDecisionProj");
        s.memory.records.push(memory_record(
            "m-old-dec",
            RecordType::Decision,
            "old-project-decision",
            Some("OldDecisionProj"),
            &format!(
                "{}T10:00:00+00:00",
                (TODAY - chrono::Duration::days(5)).format("%Y-%m-%d")
            ),
        ));

        add_project(&mut s, "OldMeetingProj");
        s.nav
            .meeting_project
            .insert(old_mid.clone(), "OldMeetingProj".into());

        add_project(&mut s, "QuestionProj");
        s.memory.records.push(memory_record(
            "m-old-q",
            RecordType::Question,
            "old-active-question",
            Some("QuestionProj"),
            &format!(
                "{}T10:00:00+00:00",
                (TODAY - chrono::Duration::days(30)).format("%Y-%m-%d")
            ),
        ));

        add_project(&mut s, "SoonProj");
        add_team(&mut s, "t-soon", "SoonTeam");
        s.tasks.all.push(open_task(
            &old_mid,
            "soon-task",
            "SoonProj",
            "SoonTeam",
            Some(TODAY + chrono::Duration::days(6)),
        ));

        let rt = enter_overview(s);
        let has_in = |section: &str, txt: &str| {
            let prefix = format!("/{section}/");
            rt.elements()
                .iter()
                .any(|e| e.path.contains(&prefix) && e.text.as_deref() == Some(txt))
        };
        assert!(rt.find("home-active-projects").is_some());
        assert!(rt.find("home-teams").is_some());
        assert!(rt.find("home-new-memory").is_none());
        for shown in [
            "QuestionProj",
            "old-active-question",
            "SoonProj",
            "soon-task",
        ] {
            assert!(
                has_in("home-active-projects", shown),
                "{shown} must show in home-active-projects"
            );
        }
        for shown in ["SoonTeam", "soon-task"] {
            assert!(
                has_in("home-teams", shown),
                "{shown} must show in home-teams"
            );
        }
        for quiet in [
            "UndatedProj",
            "FarProj",
            "OldDecisionProj",
            "OldMeetingProj",
            "UndatedTeam",
            "FarTeam",
            "undated-task",
            "far-task",
            "old-project-decision",
            "Old project meeting",
        ] {
            assert!(
                !has_in("home-right-col", quiet),
                "{quiet} must stay off home-right-col"
            );
        }
        isolated_process::acknowledge_pass();
    }

    fn pending_proposal(id: &str, text: &str, project: Option<&str>) -> PendingProposal {
        PendingProposal {
            proposal: sidenote::core::memory::MemoryProposal {
                id: id.into(),
                op: ProposalOp::Add,
                target_id: None,
                text: text.into(),
                record_type: RecordType::Question,
                project: project.map(Into::into),
                people: vec![],
                sources: vec![],
                rationale: String::new(),
                target_updated_at: None,
            },
            status: ProposalStatus::Pending,
            created_at: format!("{}T09:00:00+00:00", TODAY.format("%Y-%m-%d")),
            decided_at: None,
            comment: None,
            revision: None,
        }
    }

    #[test]
    fn needs_you_mixes_tasks_and_memory_in_order_capped_at_four() {
        if in_parent("needs_you_mixes_tasks_and_memory_in_order_capped_at_four") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let mut s = State::new();
        s.config.features.tasks = true;
        s.config.features.memory = true;
        s.ai_notes.settings = Some(profile("Casey"));
        s.meetings = vec![meeting(root.path(), TODAY, r#"{"title":"Sync"}"#)];
        let mid = s.meetings[0].id.clone();
        let mut overdue = open_task(
            &mid,
            "Overdue task",
            "",
            "",
            Some(TODAY - chrono::Duration::days(1)),
        );
        overdue.mine = Some(true);
        let mut due_today = open_task(&mid, "Due today task", "", "", Some(TODAY));
        due_today.mine = Some(true);
        let mut later_one = open_task(
            &mid,
            "Later task one",
            "",
            "",
            Some(TODAY + chrono::Duration::days(2)),
        );
        later_one.mine = Some(true);
        let mut later_two = open_task(
            &mid,
            "Later task two",
            "",
            "",
            Some(TODAY + chrono::Duration::days(3)),
        );
        later_two.mine = Some(true);
        s.tasks.all = vec![later_two, due_today, later_one, overdue];
        s.memory.proposals = vec![
            pending_proposal("p-1", "Pilot end date?", Some("Vendor pilot")),
            pending_proposal("p-2", "Consent owner?", None),
            pending_proposal("p-3", "Extra question?", None),
        ];

        let mut rt = enter_overview(s);
        let text: Vec<_> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        let pos = |label: &str| {
            text.iter()
                .position(|t| t == label)
                .unwrap_or_else(|| panic!("Missing {label} in {text:?}"))
        };
        assert!(pos("Overdue task") < pos("Due today task"));
        assert!(pos("Due today task") < pos("Pilot end date?"));
        assert!(pos("Pilot end date?") < pos("Consent owner?"));
        assert!(!text.iter().any(|t| t == "Extra question?"));
        assert!(!text.iter().any(|t| t == "Later task one"));
        assert!(!text.iter().any(|t| t == "Later task two"));
        assert!(text.iter().any(|t| t == "2 more tasks"));
        assert!(text.iter().any(|t| t == "1 more to close"));
        assert!(rt.find("home-needs-more").is_some());
        assert!(rt.find("home-needs-more-memory").is_some());

        click(&mut rt, "home-needs-more");
        rt.update(|s, _| assert!(s.page() == Page::Tasks));

        rt.update(|s, _| s.go_home());
        settle(&mut rt);
        click(&mut rt, "home-needs-more-memory");
        rt.update(|s, _| {
            assert!(s.on_memory());
            assert_eq!(s.memory.tab, memory::Tab::Review);
        });

        rt.update(|s, _| s.go_home());
        settle(&mut rt);
        click(&mut rt, "home-needs-memory-p-1");
        rt.update(|s, _| {
            assert!(s.on_memory());
            assert_eq!(s.memory.tab, memory::Tab::Review);
            assert_eq!(s.memory.cursor.as_deref(), Some("p-1"));
            assert!(s.memory.panel);
        });

        for link in ["home-needs-more-memory", "home-needs-memory-p-2"] {
            rt.update(|s, _| {
                s.go_home();
                s.memory.project = Some("Another project".into());
                s.memory.meeting = Some("1760000000000-9".into());
                s.memory.person = Some("Someone else".into());
            });
            settle(&mut rt);
            click(&mut rt, link);
            rt.update(|s, _| {
                assert_eq!(s.memory.tab, memory::Tab::Review, "{link}");
                assert_eq!(s.memory.project, None, "{link}");
                assert_eq!(s.memory.meeting, None, "{link}");
                assert_eq!(s.memory.person, None, "{link}");
            });
        }

        rt.update(|s, _| {
            s.config.features.tasks = false;
            s.go_home();
        });
        settle(&mut rt);
        let text: Vec<_> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        for question in ["Pilot end date?", "Consent owner?", "Extra question?"] {
            assert!(text.iter().any(|t| t == question), "{question}: {text:?}");
        }
        for task in [
            "Overdue task",
            "Due today task",
            "Later task one",
            "Later task two",
        ] {
            assert!(!text.iter().any(|t| t == task), "{task}: {text:?}");
        }
        assert!(rt.find("home-needs-more").is_none());
        assert!(rt.find("home-needs-you").is_some());
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn needs_you_overflow_covers_tasks_only_memory_only_and_singular() {
        if in_parent("needs_you_overflow_covers_tasks_only_memory_only_and_singular") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let mut s = State::new();
        s.config.features.tasks = true;
        s.config.features.memory = true;
        s.ai_notes.settings = Some(profile("Casey"));
        s.meetings = vec![meeting(root.path(), TODAY, r#"{"title":"Sync"}"#)];
        let mid = s.meetings[0].id.clone();
        let mut rt = enter_overview(s);
        let texts = |rt: &rune::Runtime<State>| -> Vec<String> {
            rt.elements().into_iter().filter_map(|e| e.text).collect()
        };
        let task = |i: usize| {
            let mut t = open_task(
                &mid,
                &format!("Task {i}"),
                "",
                "",
                Some(TODAY + chrono::Duration::days(1)),
            );
            t.mine = Some(true);
            t
        };

        rt.update(|s, _| {
            s.tasks.all = (0..5).map(task).collect();
            s.memory.proposals.clear();
        });
        settle(&mut rt);
        assert!(texts(&rt).iter().any(|t| t == "1 more task"));
        assert!(rt.find("home-needs-more").is_some());
        assert!(rt.find("home-needs-more-memory").is_none());

        rt.update(|s, _| {
            s.tasks.all.clear();
            s.memory.proposals = (0..5)
                .map(|i| pending_proposal(&format!("m-{i}"), &format!("Question {i}?"), None))
                .collect();
        });
        settle(&mut rt);
        assert!(texts(&rt).iter().any(|t| t == "1 more to close"));
        assert!(rt.find("home-needs-more").is_none());
        assert!(rt.find("home-needs-more-memory").is_some());

        rt.update(|s, _| {
            let mut urgent = open_task(&mid, "Urgent task", "", "", Some(TODAY));
            urgent.mine = Some(true);
            s.tasks.all = vec![urgent, task(0)];
            s.memory.proposals = (0..4)
                .map(|i| pending_proposal(&format!("m-{i}"), &format!("Question {i}?"), None))
                .collect();
        });
        settle(&mut rt);
        let both = texts(&rt);
        assert!(both.iter().any(|t| t == "1 more task"));
        assert!(both.iter().any(|t| t == "1 more to close"));
        assert!(rt.find("home-needs-more").is_some());
        assert!(rt.find("home-needs-more-memory").is_some());

        rt.update(|s, _| {
            s.tasks.all = (0..2).map(task).collect();
            s.memory.proposals = (0..2)
                .map(|i| pending_proposal(&format!("m-{i}"), &format!("Question {i}?"), None))
                .collect();
        });
        settle(&mut rt);
        assert!(rt.find("home-needs-more").is_none());
        assert!(rt.find("home-needs-more-memory").is_none());
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn needs_you_hides_memory_when_switched_off_and_quiet_day_stays_quiet() {
        if in_parent("needs_you_hides_memory_when_switched_off_and_quiet_day_stays_quiet") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let mut s = State::new();
        s.config.features.tasks = true;
        s.config.features.memory = false;
        s.config.features.projects = false;
        s.ai_notes.settings = Some(profile("Casey"));
        s.meetings = vec![meeting(root.path(), TODAY, r#"{"title":"Sync"}"#)];
        let mid = s.meetings[0].id.clone();
        s.tasks.all = (0..5)
            .map(|i| {
                let mut t = open_task(
                    &mid,
                    &format!("Only task {i}"),
                    "",
                    "",
                    Some(TODAY + chrono::Duration::days(1)),
                );
                t.mine = Some(true);
                t
            })
            .collect();
        s.memory.proposals = vec![pending_proposal("p-off", "Hidden question?", None)];
        let mut rt = enter_overview(s);
        let text: Vec<_> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(!text.iter().any(|t| t == "Hidden question?"));
        assert!(rt.find("home-needs-memory-p-off").is_none());
        assert!(rt.find("home-needs-more-memory").is_none());
        assert!(text.iter().any(|t| t == "1 more task"));
        assert!(text.iter().any(|t| t == "Only task 3"));
        assert!(!text.iter().any(|t| t == "Only task 4"));

        let old_meeting = meeting(
            root.path(),
            TODAY - chrono::Duration::days(7),
            r#"{"title":"Past sync"}"#,
        );
        rt.update(|s, _| {
            s.meetings = vec![old_meeting];
            s.tasks.all.clear();
            s.memory.proposals.clear();
            s.config.features.memory = true;
        });
        settle(&mut rt);
        assert!(rt.find("home-needs-you").is_some());
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("Nothing right now."))
        );

        assert!(rt.find("home-needs-more").is_none());
        assert!(rt.find("home-needs-more-memory").is_none());
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn memory_recency_orders_instants_and_unparseable_values() {
        let earlier_instant_later_text = memory_record(
            "z-earlier",
            RecordType::Decision,
            "earlier",
            None,
            "2026-11-25T10:00:00+02:00",
        );
        let later_instant_earlier_text = memory_record(
            "a-later",
            RecordType::Decision,
            "later",
            None,
            "2026-11-25T09:30:00+00:00",
        );
        let unparseable_a = memory_record("a-bad", RecordType::Question, "bad a", None, "nope");
        let unparseable_b = memory_record("b-bad", RecordType::Question, "bad b", None, "");
        let utf8_bad = memory_record("c-utf8", RecordType::Question, "bad utf8", None, "éééééé");

        assert_eq!(
            compare_memory_recency(&earlier_instant_later_text, &later_instant_earlier_text),
            std::cmp::Ordering::Less
        );
        assert_eq!(
            compare_memory_recency(&unparseable_a, &earlier_instant_later_text),
            std::cmp::Ordering::Less
        );
        assert_eq!(
            compare_memory_recency(&earlier_instant_later_text, &unparseable_a),
            std::cmp::Ordering::Greater
        );
        assert_eq!(
            compare_memory_recency(&unparseable_a, &unparseable_b),
            std::cmp::Ordering::Less
        );
        assert_eq!(
            compare_memory_recency(&utf8_bad, &earlier_instant_later_text),
            std::cmp::Ordering::Less
        );
        assert_eq!(memory_record_date("2026-11-25"), Some(TODAY));
        assert_eq!(memory_record_date("nope"), None);
        assert_eq!(memory_record_date("éééééé"), None);
    }

    #[test]
    fn right_column_team_row_with_id_opens_people_teams_view() {
        if in_parent("right_column_team_row_with_id_opens_people_teams_view") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let mut s = State::new();
        s.config.features.people = true;
        s.config.features.tasks = true;
        s.meetings = vec![meeting(root.path(), TODAY, r#"{"title":"Sync"}"#)];
        let mid = s.meetings[0].id.clone();
        s.tasks.teams.teams.push(sidenote::core::Team {
            id: "t-1".into(),
            name: "Operations".into(),
            members: vec![],
            aliases: Default::default(),
        });
        s.tasks.all.push(open_task(
            &mid,
            "Confirm launch checklist",
            "",
            "Operations",
            Some(TODAY),
        ));

        let mut rt = enter_overview(s);
        click(&mut rt, "home-team-t-1");
        rt.update(|s, _| {
            assert!(s.page() == Page::People);
            assert!(s.people.teams_open);
        });
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn right_column_leaves_out_cleared_and_switched_off_tasks() {
        if in_parent("right_column_leaves_out_cleared_and_switched_off_tasks") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let mut s = State::new();
        s.config.features.projects = true;
        s.config.features.people = true;
        s.config.features.tasks = true;
        s.meetings = vec![meeting(root.path(), TODAY, r#"{"title":"Sync"}"#)];
        let mid = s.meetings[0].id.clone();
        s.tasks.teams.teams.push(sidenote::core::Team {
            id: "t-1".into(),
            name: "Operations".into(),
            members: vec![],
            aliases: Default::default(),
        });
        for (title, due) in [
            ("Late checklist", TODAY - chrono::Duration::days(1)),
            ("Coming checklist", TODAY + chrono::Duration::days(1)),
        ] {
            let mut task = open_task(&mid, title, "Pilot", "Operations", Some(due));
            task.meeting_date = Some(TODAY - chrono::Duration::days(40));
            s.tasks.all.push(task);
        }
        let update = |s: &State| {
            project_update(s, "Pilot", TODAY, now(), &HashSet::new()).map(|(rank, _)| rank)
        };
        assert_eq!(update(&s), Some(0));
        let p = theme::palette(false);
        assert!(teams_section(&s, TODAY, &HashSet::new(), p).is_some());

        s.config.features.tasks = false;
        assert_eq!(update(&s), None);
        assert!(teams_section(&s, TODAY, &HashSet::new(), p).is_none());
        s.config.features.memory = true;
        s.memory.records.push(memory_record(
            "m-1",
            RecordType::Question,
            "Pilot end date?",
            Some("Pilot"),
            "2026-11-25T09:00:00+00:00",
        ));
        assert_eq!(update(&s), Some(1));

        s.config.features.memory = false;
        s.config.features.tasks = true;
        assert_eq!(update(&s), Some(0));
        s.tasks.cutoff = Some(TODAY - chrono::Duration::days(30));
        assert_eq!(update(&s), None);
        assert!(teams_section(&s, TODAY, &HashSet::new(), p).is_none());
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn right_column_ranks_memory_and_project_updates_by_instant() {
        if in_parent("right_column_ranks_memory_and_project_updates_by_instant") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let mut s = State::new();
        s.config.features.projects = true;
        s.config.features.tasks = true;
        s.config.features.memory = true;
        s.meetings = vec![meeting(root.path(), TODAY, r#"{"title":"Sync"}"#)];
        s.refresh_areas();
        wait_for_areas(&mut s);

        let add_project = |s: &mut State, name: &str| {
            s.tasks.names.push(name.into());
            s.areas
                .activity
                .projects
                .insert(sidenote::core::areas::project_id(name));
        };
        add_project(&mut s, "QuestionProj");
        add_project(&mut s, "DecisionProj");
        add_project(&mut s, "BadDateProj");

        s.memory.records.push(memory_record(
            "m-z-oldest",
            RecordType::Decision,
            "oldest-by-instant",
            None,
            "2026-11-25T10:00:00+02:00",
        ));
        s.memory.records.push(memory_record(
            "m-third",
            RecordType::Decision,
            "third-by-instant",
            None,
            "2026-11-25T08:45:00+00:00",
        ));
        s.memory.records.push(memory_record(
            "m-second",
            RecordType::Decision,
            "second-by-instant",
            None,
            "2026-11-25T09:30:00+00:00",
        ));
        s.memory.records.push(memory_record(
            "m-first",
            RecordType::Decision,
            "first-by-instant",
            None,
            "2026-11-25T09:50:00+00:00",
        ));

        s.memory.records.push(memory_record(
            "q-z-earlier",
            RecordType::Question,
            "question-earlier-instant",
            Some("QuestionProj"),
            "2026-11-25T10:00:00+02:00",
        ));
        s.memory.records.push(memory_record(
            "q-a-later",
            RecordType::Question,
            "question-later-instant",
            Some("QuestionProj"),
            "2026-11-25T09:30:00+00:00",
        ));
        s.memory.records.push(memory_record(
            "q-z-bad",
            RecordType::Question,
            "question-bad-date",
            Some("QuestionProj"),
            "not-a-date",
        ));

        s.memory.records.push(memory_record(
            "d-z-earlier",
            RecordType::Decision,
            "decision-earlier-instant",
            Some("DecisionProj"),
            "2026-11-25T08:00:00+02:00",
        ));
        s.memory.records.push(memory_record(
            "d-a-later",
            RecordType::Decision,
            "decision-later-instant",
            Some("DecisionProj"),
            "2026-11-25T07:30:00+00:00",
        ));

        s.memory.records.push(memory_record(
            "q-only-bad",
            RecordType::Question,
            "only-bad-date-question",
            Some("BadDateProj"),
            "not-a-date",
        ));

        let rt = enter_overview(s);
        let y_first = rt.presented("home-memory-m-first").unwrap().0[1];
        let y_second = rt.presented("home-memory-m-second").unwrap().0[1];
        let y_third = rt.presented("home-memory-m-third").unwrap().0[1];
        assert!(
            y_first < y_second && y_second < y_third,
            "Expected newest memory rows first ({y_first}, {y_second}, {y_third})"
        );
        assert!(rt.find("home-memory-m-z-oldest").is_none());

        let has_in = |section: &str, txt: &str| {
            let prefix = format!("/{section}/");
            rt.elements()
                .iter()
                .any(|e| e.path.contains(&prefix) && e.text.as_deref() == Some(txt))
        };
        assert!(has_in("home-active-projects", "question-later-instant"));
        assert!(!has_in("home-active-projects", "question-earlier-instant"));
        assert!(!has_in("home-active-projects", "question-bad-date"));
        assert!(has_in("home-active-projects", "decision-later-instant"));
        assert!(!has_in("home-active-projects", "decision-earlier-instant"));
        assert!(has_in("home-active-projects", "only-bad-date-question"));
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn today_meeting_titles_flatten_line_breaks_without_changing_saved_text() {
        let _scoped = crate::test_paths::scoped();
        if in_parent("today_meeting_titles_flatten_line_breaks_without_changing_saved_text") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let base = meeting(
            root.path(),
            TODAY,
            r#"{"title":"Base","topics":[{"title":"Plan","points":[{"type":"decided","text":"Keep one line"}]}]}"#,
        );
        for raw in ["Supplier\ncatch up", "Supplier\r\ncatch up"] {
            let mut s = State::new();
            let mut past = base.clone();
            past.id = "past".into();
            past.title = raw.into();
            past.started = Some(now() - chrono::Duration::hours(2));
            let mut next = base.clone();
            next.id = "next".into();
            next.title = raw.into();
            next.started = Some(now() + chrono::Duration::minutes(25));
            next.summary.people = vec!["Sam".into()];
            let mut later = base.clone();
            later.id = "later".into();
            later.title = raw.into();
            later.started = Some(now() + chrono::Duration::hours(2));
            s.meetings = vec![later, next, past];

            let rt = enter_overview(s);
            let elements = rt.elements();
            for key in ["home-today-past", "home-today-next", "home-today-later"] {
                let row = elements
                    .iter()
                    .find(|e| !e.exiting && e.key.as_deref() == Some(key))
                    .unwrap_or_else(|| panic!("missing {key} for {raw:?}"));
                let shown = elements
                    .iter()
                    .find(|e| {
                        !e.exiting
                            && e.path.starts_with(&row.path)
                            && e.text.as_deref() == Some("Supplier catch up")
                    })
                    .unwrap_or_else(|| panic!("missing flattened title in {key} for {raw:?}"));
                assert!(
                    !shown.text_cut && shown.rect[3] <= NEXT_TITLE.lh + 1.0,
                    "{key} ({raw:?}): {:?}",
                    shown.rect
                );
                assert!(
                    !elements.iter().any(|e| {
                        !e.exiting
                            && e.path.starts_with(&row.path)
                            && e.text.as_deref().is_some_and(|t| t.contains(['\n', '\r']))
                    }),
                    "{key} ({raw:?}): raw line break remained"
                );
                let accessible = row.accessible_name.as_deref().unwrap_or_default();
                assert!(
                    accessible.contains("Supplier catch up") && !accessible.contains(['\n', '\r']),
                    "{key} ({raw:?}): {accessible:?}"
                );
            }
            for saved in &rt.state.meetings {
                assert_eq!(saved.title, raw);
            }
        }
        isolated_process::acknowledge_pass();
    }
}
