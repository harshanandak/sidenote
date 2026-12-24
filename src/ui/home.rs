use super::kit::tokens::{Radius, Space};
use super::{
    State, ask, cards, icons, roles,
    tasks::View,
    theme::Palette,
    widgets::{home_page_shell, home_screen_header, link, notice_bar, state::empty_state},
};
use chrono::{DateTime, Datelike, Local, NaiveDate, Timelike, Utc};
use rune::{Color, El, col, el, row, text};
use rune_kit::Kit;
#[cfg(test)]
use sidenote::core::Teams;
use sidenote::core::{
    Meeting, TaskItem, TaskStatus, UNSORTED,
    home_rows::{self, BRIEF_ROWS, BriefItem},
    is_cleared,
    memory::{MemoryRecord, PendingProposal, ProposalOp, ProposalStatus, RecordStatus, RecordType},
    people,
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

#[cfg(test)]
fn recent_meetings(meetings: &[Meeting], now: DateTime<Local>) -> impl Iterator<Item = &Meeting> {
    home_rows::recent_meetings(meetings, now)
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
    let (needs, _) = task_sections(
        &t.all,
        your_name(s),
        &t.teams,
        &s.people.affiliations,
        t.cutoff,
        today,
    );
    let late = late_tasks(&needs, today).0;
    (needs.len(), late)
}

fn late_tasks(needs: &[&TaskItem], today: NaiveDate) -> (usize, String) {
    let mut overdue = needs.iter().filter(|task| task.is_overdue(today));
    let first = overdue.next().and_then(|task| task.due_date);
    let late = usize::from(first.is_some()) + overdue.count();
    let label = if let (1, Some(date)) = (late, first) {
        let days = (today - date).num_days();
        let unit = if days == 1 { "day" } else { "days" };
        format!("1 is {days} {unit} late")
    } else {
        format!("{late} late")
    };
    (late, label)
}

const MEETING_LABELS: [&str; 2] = ["meeting since yesterday", "meetings since yesterday"];

fn counted_label(count: usize, labels: [&str; 2]) -> &str {
    labels[usize::from(count != 1)]
}

fn meetings_label(n: usize) -> String {
    format!("{n} {}", counted_label(n, MEETING_LABELS))
}

fn tile(
    key: &str,
    count: usize,
    labels: [&str; 2],
    subline: String,
    sub_ink: Color,
    p: Palette,
) -> El {
    let label = counted_label(count, labels);
    let separator = if subline.is_empty() { "" } else { ". " };
    let accessible = format!("{count} {label}{separator}{subline}");
    let detail = roles::META.line(subline, sub_ink).a11y_hidden();
    cards::panel(p)
        .key(key)
        .label(accessible)
        .px(16.0)
        .py(12.0)
        .gap(1.0)
        .child(
            row()
                .a11y_hidden()
                .items_end()
                .gap(8.0)
                .child(roles::METRIC.wrap(count.to_string(), p.ink))
                .child(roles::SMALL.medium().wrap(label, p.ink).mb(roles::META_GAP)),
        )
        .child(detail)
}

const BRIEF_ITEM: roles::Role = roles::Role {
    lh: 20.0,
    ..roles::COMPACT_READ
};
const BRIEF_GROUP_LABEL: roles::Role = roles::Role {
    lh: 20.0,
    ..roles::META.bold()
};

fn brief_row(item: &BriefItem, marker: Color, p: Palette) -> El {
    row()
        .items_start()
        .gap(8.0)
        .child(
            el().size(5.0, 5.0)
                .radius(2.5)
                .fill(marker)
                .mt(7.0)
                .a11y_hidden(),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(BRIEF_ITEM.wrap(&item.text, p.ink).wrap_anywhere())
                .child(roles::META.line(&item.attribution, p.faint)),
        )
}

fn brief_group(label: &str, items: &[BriefItem], expanded: bool, marker: Color, p: Palette) -> El {
    let limit = if expanded { items.len() } else { BRIEF_ROWS };
    row()
        .items_start()
        .gap(12.0)
        .child(BRIEF_GROUP_LABEL.wrap(label, p.faint).w(72.0))
        .child(
            col().grow(1.0).min_w(0.0).gap(6.0).children(
                items
                    .iter()
                    .take(limit)
                    .map(|item| brief_row(item, marker, p)),
            ),
        )
}

fn counted_phrase(count: usize, singular: &str, plural: &str) -> String {
    format!("{count} {}", if count == 1 { singular } else { plural })
}

fn brief_opener(decisions: usize, questions: usize) -> String {
    match (decisions, questions) {
        (0, 0) => "A quiet page since yesterday: no new decisions or open questions.".into(),
        (_, 0) => format!(
            "A clean sweep since yesterday: {} landed and nothing was left open.",
            counted_phrase(decisions, "decision", "decisions")
        ),
        (0, _) => format!(
            "A few threads are still open since yesterday: {} {} an answer.",
            counted_phrase(questions, "open question", "open questions"),
            if questions == 1 { "needs" } else { "need" }
        ),
        (_, _) => format!(
            "A little momentum since yesterday: {} landed and {} {}.",
            counted_phrase(decisions, "decision", "decisions"),
            counted_phrase(questions, "open question", "open questions"),
            if questions == 1 { "remains" } else { "remain" }
        ),
    }
}

fn open_full_brief(s: &mut State) {
    s.open_check();
    if let Some(date) = s.check.dates.first().copied() {
        s.open_report(date);
    }
}

fn toggle_brief(s: &mut State) {
    s.brief_expanded = !s.brief_expanded;
}

fn brief_more(hidden: usize, expanded: bool, p: Palette) -> El {
    let (label, accessible) = if expanded {
        (
            "Show less".to_string(),
            "Show less. Collapse the brief".to_string(),
        )
    } else {
        let label = format!("{hidden} more in the brief");
        let accessible = format!("{label}. Show all");
        (label, accessible)
    };
    link(label, p)
        .key("home-brief-more")
        .label(accessible)
        .expanded(expanded)
        .focus_ring(1.0, 0.0, p.accent)
        .on_press(toggle_brief)
        .ml(84.0)
}

const BRIEF_LEAD: roles::Role = roles::Role {
    size: 14.0,
    ..roles::COMPACT_READ.medium()
};
const TASK_TITLE: roles::Role = roles::Role {
    size: 13.0,
    ..roles::SMALL
};
const OVERVIEW_GAP: f32 = 16.0;
const HOME_RIGHT_COL: f32 = 320.0;
const HOME_COL_GAP: f32 = 56.0;
const RIGHT_SECTION_GAP: f32 = 26.0;
const RIGHT_ROW_H: f32 = 36.0;
const RIGHT_ROW_GAP: f32 = 10.0;
const RIGHT_ROW_PAD_X: f32 = 10.0;
const RIGHT_SECTION_CAP: usize = 3;
// Home is an overview: the rest of each list sits behind a row that opens Tasks.
const NEEDS_CAP: usize = 4;
const WAITING_CAP: usize = 3;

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
    waiting_count: usize,
    tasks_enabled: bool,
    data_ready: bool,
) -> String {
    if !data_ready {
        return today.format("%A, %-d %B").to_string();
    }
    let meetings_part = match meetings {
        (0, _) => "No meetings recorded today".to_string(),
        (1, 0) => "1 meeting recorded today".to_string(),
        (total, 0) => format!("{total} meetings recorded today"),
        (_, 1) => "1 meeting left today".to_string(),
        (_, left) => format!("{left} meetings left today"),
    };
    if !tasks_enabled {
        return format!("{meetings_part}.");
    }
    let holding_up = match late {
        [] if waiting_count == 0 => None,
        [] if waiting_count == 1 => Some("1 task is waiting on others.".to_string()),
        [] => Some(format!("{waiting_count} tasks are waiting on others.")),
        [single] => {
            let days = single.due_date.map_or(0, |d| (today - d).num_days().max(1));
            let unit = if days == 1 { "day" } else { "days" };
            let title = single.title.trim();
            if title.is_empty() {
                Some(format!("1 task is {days} {unit} late."))
            } else {
                Some(format!("{title} is {days} {unit} late."))
            }
        }
        many => Some(format!("{} tasks are late.", many.len())),
    };
    match holding_up {
        None => format!("{meetings_part}, and nothing is late."),
        Some(rest) => format!("{meetings_part}. {rest}"),
    }
}

fn overview_card(key: &str, title: &str, action: Option<El>, p: Palette) -> El {
    cards::panel(p).key(key).px(16.0).py(14.0).gap(10.0).child(
        row()
            .items_center()
            .min_h(20.0)
            .gap(8.0)
            .child(roles::NAV.bold().wrap(title, p.ink).grow(1.0))
            .children(action),
    )
}

fn daily_brief(
    decided_items: &[BriefItem],
    open_items: &[BriefItem],
    recent_count: usize,
    summary: Option<&str>,
    can_read_check: bool,
    expanded: bool,
    p: Palette,
) -> (El, usize, usize) {
    let decisions = decided_items.len();
    let questions = open_items.len();
    let opener = summary
        .map(home_rows::tidy)
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| brief_opener(decisions, questions));
    let groups = col()
        .gap(8.0)
        .children(
            (!decided_items.is_empty())
                .then(|| brief_group("Decided", decided_items, expanded, p.ok, p)),
        )
        .children(
            (!open_items.is_empty())
                .then(|| brief_group("Still open", open_items, expanded, p.open, p)),
        );
    let body = if decisions + questions == 0 {
        roles::SMALL
            .wrap(
                "Decisions and open questions will land here after your next meeting.",
                p.soft,
            )
            .key("home-brief-empty")
    } else {
        groups
    };
    let read = can_read_check.then(|| {
        link("Read the check", p)
            .key("home-read-check")
            .label("Read the full daily check")
            .focus_ring(1.0, 0.0, p.accent)
            .on_press(open_full_brief)
    });
    let hidden = decisions.saturating_sub(BRIEF_ROWS) + questions.saturating_sub(BRIEF_ROWS);
    let brief = overview_card("home-daily-brief", "Daily brief", read, p)
        .child(BRIEF_LEAD.wrap(opener, p.ink))
        .child(body)
        .children((hidden > 0).then(|| brief_more(hidden, expanded, p)))
        .child(roles::META.wrap(format!("From {}", meetings_label(recent_count)), p.soft));
    (brief, decisions, questions)
}

#[cfg(test)]
fn task_sections<'a>(
    tasks: &'a [TaskItem],
    owner: &str,
    teams: &Teams,
    affiliations: &people::Affiliations,
    cutoff: Option<NaiveDate>,
    today: NaiveDate,
) -> (Vec<&'a TaskItem>, Vec<&'a TaskItem>) {
    let (needs, waiting) =
        home_rows::task_sections(tasks, owner, teams, affiliations, cutoff, today);
    (
        needs.iter().map(|row| &tasks[row.index]).collect(),
        waiting.iter().map(|row| &tasks[row.index]).collect(),
    )
}

fn task_row(
    task: &TaskItem,
    waiting: bool,
    show_owner: bool,
    projects: bool,
    today: NaiveDate,
    p: Palette,
) -> El {
    let (due, due_ink) = match task.due_date {
        Some(date) if date < today => {
            let days = (today - date).num_days();
            let unit = if days == 1 { "day" } else { "days" };
            (Some(format!("{days} {unit} late")), p.warn)
        }
        Some(date) if date == today => (Some("Today".into()), p.ink),
        Some(date) => (Some(date.format("%-d %b").to_string()), p.soft),
        None => (task.due.clone(), p.soft),
    };
    let blocker = task.waiting_label.as_deref().or_else(|| {
        task.waiting_on
            .as_ref()
            .and_then(|value| value.text.as_deref())
    });
    let project = (projects && task.project != UNSORTED).then_some(task.project.as_str());
    let meta = [
        task.owner.as_deref().filter(|_| show_owner),
        project,
        blocker.filter(|_| waiting),
        (task.status == TaskStatus::Review).then_some("In review"),
    ]
    .into_iter()
    .flatten()
    .filter(|value| !value.trim().is_empty())
    .collect::<Vec<_>>()
    .join(" · ");
    let separator = (!meta.is_empty() && due.is_some()).then(|| roles::META.wrap("·", p.faint));
    let meta = row()
        .gap(6.0)
        .flex_wrap()
        .children((!meta.is_empty()).then(|| roles::META.wrap(meta, p.faint).shrink()))
        .children(separator)
        .children(due.map(|label| roles::META.medium().wrap(label, due_ink).shrink()));
    let mark = icons::draw(&icons::CIRCLE, 16.0, p.faint)
        .mt(1.0)
        .a11y_hidden();
    let copy = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(1.0)
        .child(TASK_TITLE.wrap(&task.title, p.ink).wrap_anywhere())
        .child(meta);
    row().items_start().py(5.0).gap(9.0).child(mark).child(copy)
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
    let mut r = super::widgets::pressable(row())
        .key(format!("home-needs-memory-{}", pr.id))
        .label(accessible)
        .focus_ring(1.0, 0.0, p.accent)
        .w_full()
        .min_h(crate::ui::kit::tokens::row_height(RIGHT_ROW_H))
        .radius(crate::ui::kit::tokens::corner(Radius::ROW))
        .items_center()
        .gap(9.0)
        .child(icons::draw(&icons::MEMORY, 16.0, p.soft).a11y_hidden());
    if let Some(label) = what {
        r = r
            .child(roles::SMALL.bold().line(label, p.ink).shrink())
            .child(
                roles::SMALL
                    .line(question, p.soft)
                    .grow(1.0)
                    .min_w(Space::X0),
            );
    } else {
        r = r.child(
            roles::SMALL
                .line(question, p.ink)
                .grow(1.0)
                .min_w(Space::X0),
        );
    }
    r.on_press(move |s: &mut State| open_memory_at(s, super::memory::Tab::Review, Some(&id)))
}

fn needs_more_row(hidden_tasks: usize, hidden_memory: usize, p: Palette) -> Option<El> {
    if hidden_tasks == 0 && hidden_memory == 0 {
        return None;
    }
    let mut line = row().ml(21.0).items_center().flex_wrap();
    if hidden_tasks > 0 {
        let label = counted_phrase(hidden_tasks, "more task", "more tasks");
        line = line.child(
            link(label, p)
                .key("home-needs-more")
                .focus_ring(1.0, 0.0, p.accent)
                .on_press(open_tasks),
        );
    }
    if hidden_tasks > 0 && hidden_memory > 0 {
        line = line.child(roles::META.wrap(",", p.faint));
    }
    if hidden_memory > 0 {
        let label = format!("{hidden_memory} more to close");
        line = line.child(
            link(label, p)
                .key("home-needs-more-memory")
                .focus_ring(1.0, 0.0, p.accent)
                .on_press(open_memory_to_close),
        );
    }
    Some(line)
}

fn more_row(key: &str, hidden: usize, p: Palette) -> Option<El> {
    (hidden > 0).then(|| {
        // Lines up with the task titles: the 16px mark and 9px gap, less the link's own padding.
        let more = link(format!("{hidden} more"), p)
            .key(key)
            .focus_ring(1.0, 0.0, p.accent)
            .on_press(open_tasks);
        row().ml(21.0).child(more)
    })
}

fn tasks_card(
    s: &State,
    needs: &[&TaskItem],
    proposals: &[PendingProposal],
    waiting: &[&TaskItem],
    today: NaiveDate,
    p: Palette,
) -> El {
    let open = if s.config.features.tasks {
        link("Open Tasks", p)
            .key("home-open-tasks")
            .focus_ring(1.0, 0.0, p.accent)
            .on_press(open_tasks)
    } else {
        link("Open Memory", p)
            .key("home-open-memory")
            .focus_ring(1.0, 0.0, p.accent)
            .on_press(open_memory_to_close)
    };
    let projects = s.config.features.projects && s.areas.has_projects_snapshot();
    let owner = people::key(
        &s.people
            .affiliations
            .owner_name(your_name(s), &s.tasks.teams),
    );
    let render_task = |task: &TaskItem, waiting| {
        let show_owner = waiting
            && !home_rows::owned_by_you(task, &owner, &s.tasks.teams, &s.people.affiliations);
        task_row(task, waiting, show_owner, projects, today, p)
    };
    let (visible, hidden_tasks, hidden_memory) = needs_items(needs, proposals, today);
    let empty = visible
        .is_empty()
        .then(|| roles::SMALL.wrap("No tasks", p.soft));
    let (waiting, waiting_hidden) = waiting.split_at(waiting.len().min(WAITING_CAP));
    let waiting = (!waiting.is_empty()).then(|| {
        col()
            .key("home-waiting")
            .mt(4.0)
            .child(roles::META.bold().wrap("Waiting on others", p.faint))
            .children(waiting.iter().map(|task| render_task(task, true)))
            .children(more_row("home-waiting-more", waiting_hidden.len(), p))
    });
    let body = col()
        .children(empty)
        .children(visible.into_iter().map(|item| match item {
            NeedsItem::Task(task) => render_task(task, false),
            NeedsItem::Memory(pp) => memory_needs_row(pp, p),
        }))
        .children(needs_more_row(hidden_tasks, hidden_memory, p))
        .children(waiting);
    overview_card("home-needs-you", "Needs you", Some(open), p).child(body)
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
    action_label: String,
    action_key: &str,
    on_action: impl Fn(&mut State) + 'static,
    p: Palette,
) -> El {
    let action = link(action_label, p)
        .key(action_key)
        .focus_ring(1.0, 0.0, p.accent)
        .on_press(on_action);
    col().key(key).gap(Space::X2).child(
        row()
            .items_center()
            .px(RIGHT_ROW_PAD_X)
            .mb(4.0)
            .gap(Space::X8)
            .child(roles::NAV.bold().line(title, p.ink).grow(1.0))
            .child(action),
    )
}

struct RightRow {
    key: String,
    lead: Option<El>,
    name: Option<String>,
    detail: String,
    detail_color: Color,
    meta: Option<(String, Color)>,
}

fn right_row(spec: RightRow, on_press: impl Fn(&mut State) + 'static, p: Palette) -> El {
    let mut r = super::widgets::pressable(row())
        .key(spec.key)
        .w_full()
        .min_h(crate::ui::kit::tokens::row_height(RIGHT_ROW_H))
        .px(RIGHT_ROW_PAD_X)
        .radius(crate::ui::kit::tokens::corner(Radius::ROW))
        .gap(RIGHT_ROW_GAP)
        .items_center();
    if let Some(lead) = spec.lead {
        r = r.child(lead);
    }
    if let Some(name) = spec.name {
        r = r.child(roles::SMALL.bold().line(name, p.ink).shrink());
    }
    r = r.child(
        roles::SMALL
            .line(spec.detail, spec.detail_color)
            .grow(1.0)
            .min_w(Space::X0),
    );
    if let Some((label, color)) = spec.meta {
        r = r.child(roles::META.line(label, color).shrink());
    }
    r.on_press(on_press)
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
                && t.project.eq_ignore_ascii_case(project_name)
        })
        .min_by_key(|t| t.due_date)
    {
        return Some((0, task.title.trim().to_string()));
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
                        .is_some_and(|proj| proj.eq_ignore_ascii_case(project_name))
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
                        .is_some_and(|proj| proj.eq_ignore_ascii_case(project_name))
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
            task_in_right_column(s, t, today, future)
                && t.project.eq_ignore_ascii_case(project_name)
        })
        .min_by_key(|t| t.due_date)
    {
        return Some((3, task.title.trim().to_string()));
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
                    .is_some_and(|proj| proj.eq_ignore_ascii_case(project_name))
        })
        .max_by_key(|m| m.started)
    {
        return Some((4, meeting.title.trim().to_string()));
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
            .child(roles::SMALL.wrap(status, p.faint).px(RIGHT_ROW_PAD_X)),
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
        let dot = project_dot_color(e.color_token.as_deref(), true, p);
        let row_el = right_row(
            RightRow {
                key: format!("home-project-{id}"),
                lead: Some(super::widgets::dot(8.0, dot).mx(4.0).a11y_hidden()),
                name: Some(e.name),
                detail,
                detail_color: p.soft,
                meta: None,
            },
            move |s: &mut State| s.open_project_detail(Some(id.clone())),
            p,
        );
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
            team.name.clone()
        } else {
            team.id.clone()
        };
        let meta = short_due_label(task, today)
            .map(|(label, is_late)| (label, if is_late { p.warn } else { p.faint }));
        let row_el = right_row(
            RightRow {
                key: format!("home-team-{key_id}"),
                lead: Some(icons::draw(&icons::PEOPLE, 16.0, p.soft).a11y_hidden()),
                name: Some(team.name.clone()),
                detail: task.title.trim().to_string(),
                detail_color: p.soft,
                meta,
            },
            open_teams,
            p,
        );
        section = section.child(row_el);
    }
    Some(section)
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
        let row_el = right_row(
            RightRow {
                key: format!("home-memory-{}", rec.id),
                lead: None,
                name: None,
                detail: text.to_string(),
                detail_color: p.body,
                meta: None,
            },
            move |s: &mut State| open_memory_at(s, super::memory::Tab::Accepted, Some(&id)),
            p,
        );
        section = section.child(row_el);
    }
    Some(section)
}

fn overview(brief: El, needs: Option<El>, right_sections: Vec<El>, wide: bool) -> El {
    let left = col()
        .key("home-left-col")
        .gap(OVERVIEW_GAP)
        .children([Some(brief), needs].into_iter().flatten());
    if right_sections.is_empty() {
        return col().key("home-overview").w_full().child(left.w_full());
    }
    let right = col()
        .key("home-right-col")
        .gap(RIGHT_SECTION_GAP)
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
            .gap(OVERVIEW_GAP)
            .child(left.w_full())
            .child(right.w_full())
    }
}

/// Fingerprints of everything the home cards derive from. There is no
/// meetings revision counter -- meetings are replaced and mutated in place on
/// many paths (refresh, scenes, in-place edits) -- so the inputs are hashed
/// directly instead: meeting ids, titles, starts and the points and questions
/// the brief renders; every rendered task field; team name resolution and the
/// project names tasks resolve against; and the nav meeting-to-project map
/// (order-free, as a hash map). Hashing these strings is far cheaper than the
/// collects and row builds the memo skips, and any edit, insertion or removal
/// changes a fingerprint however it reached the state.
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
        for point in meeting.points() {
            meetings.text(&point.kind);
            meetings.text(&point.text);
            meetings.text(point.who.as_deref().unwrap_or_default());
            for at in &point.at {
                meetings.text(at);
            }
        }
        for settle in &meeting.summary.to_settle {
            meetings.text(&settle.question);
            meetings.text(settle.waits_on.as_deref().unwrap_or_default());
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

fn content(
    s: &State,
    k: &Kit,
    p: Palette,
    wide: bool,
    narrow: bool,
    layer: &mut Vec<El>,
    now: DateTime<Local>,
) -> El {
    let today = now.date_naive();
    let owner = your_name(s);
    let summary = s.check.day_summaries.get(&today).or_else(|| {
        today
            .pred_opt()
            .and_then(|day| s.check.day_summaries.get(&day))
    });
    let header = |sentence: String| {
        let hello = text(greeting(now.hour(), owner)).key("home-greeting");
        let date = roles::SMALL.wrap(sentence, p.soft).key("home-date");
        home_screen_header(hello, date, p)
    };
    let on = s.config.features.tasks;
    let t = &s.tasks;
    let body_content = if s.launch_preview.is_some() && s.meetings.is_empty() {
        col()
            .child(header(day_sentence(today, (0, 0), &[], 0, on, false)))
            .child(empty_state(
                "Loading your notes...",
                "Your summaries and tasks will appear here in a moment.",
                None,
                p,
            ))
    } else if s.scan_errors.is_empty()
        && s.meetings.is_empty()
        && (!on || t.all.is_empty())
        && (!s.config.features.memory || s.memory.proposals.is_empty())
        && recent_memory(s, today).is_empty()
        && summary.is_none()
        && !(s.config.features.projects
            && (s.areas.projects_unreadable
                || (s.areas.has_projects_snapshot()
                    && super::projects_page::project_entries(s)
                        .iter()
                        .any(|e| e.active))))
    {
        col()
            .child(header(day_sentence(today, (0, 0), &[], 0, on, true)))
            .child(empty_state(
                "No meetings yet",
                "Summaries and follow-ups from your meetings will appear here.",
                None,
                p,
            ))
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
                    s.brief_expanded,
                    today,
                    owner,
                    s.people.affiliations.owner_name(owner, &s.tasks.teams),
                    (
                        s.config.features.tasks,
                        s.config.features.projects,
                        s.config.features.people,
                        s.config.features.daily_check,
                        s.config.features.memory,
                    ),
                    summary,
                    home_rows::recent_meetings(&s.meetings, now).count(),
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
                    !s.check.dates.is_empty(),
                    super::theme::palette_epoch(&p),
                    rune::text::font_epoch(),
                    (meetings_today, future_count, data_ready, now.hour()),
                ),
            ),
            || {
                let recent: Vec<&Meeting> = home_rows::recent_meetings(&s.meetings, now).collect();
                let can_read_check = s.config.features.daily_check
                    && s.config.features.memory
                    && !s.check.dates.is_empty();
                let decided = home_rows::collect_brief_items(&recent, "decided", false);
                let open = home_rows::collect_brief_items(&recent, "open", true);
                let (brief, decisions, questions) = daily_brief(
                    &decided,
                    &open,
                    recent.len(),
                    summary.map(String::as_str),
                    can_read_check,
                    s.brief_expanded,
                    p,
                );
                let (needs_rows, waiting_rows) = home_rows::task_sections(
                    &t.all,
                    owner,
                    &t.teams,
                    &s.people.affiliations,
                    t.cutoff,
                    today,
                );
                let future = s.meetings.iter().filter(|m| m.started > Some(now));
                let future: HashSet<_> = future.map(|m| m.id.as_str()).collect();
                let visible_tasks = |rows: &[home_rows::TaskRow]| {
                    rows.iter()
                        .filter(|_| on)
                        .map(|row| &t.all[row.index])
                        .filter(|task| !future.contains(task.meeting_id.as_str()))
                        .collect::<Vec<_>>()
                };
                let needs = visible_tasks(&needs_rows);
                let waiting = visible_tasks(&waiting_rows);
                let late: Vec<_> = needs
                    .iter()
                    .copied()
                    .filter(|task| task.is_overdue(today))
                    .collect();
                let top = header(day_sentence(
                    today,
                    meetings_today,
                    &late,
                    waiting.len(),
                    on,
                    data_ready,
                ));
                let tasks = on.then(|| {
                    let (late, subline) = late_tasks(&needs, today);
                    tile(
                        "home-tasks-tile",
                        needs.len(),
                        ["task needs you", "tasks need you"],
                        subline,
                        if late == 0 { p.faint } else { p.warn },
                        p,
                    )
                });
                let ds = if decisions == 1 { "" } else { "s" };
                let qs = if questions == 1 { "" } else { "s" };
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
                if recent.is_empty()
                    && summary.is_none()
                    && needs.is_empty()
                    && waiting.is_empty()
                    && proposals.is_empty()
                    && right_sections.is_empty()
                {
                    return col().child(top).child(
                        cards::panel(p)
                            .key("home-quiet")
                            .px(OVERVIEW_GAP)
                            .py(roles::SECTION_GAP)
                            .child(roles::SMALL.wrap("Quiet day — nothing needs you", p.soft)),
                    );
                }
                let meetings = tile(
                    "home-meetings-tile",
                    recent.len(),
                    MEETING_LABELS,
                    format!("{decisions} decision{ds} · {questions} open question{qs}"),
                    p.faint,
                    p,
                );
                let tiles = if wide {
                    col().equal_columns(1 + usize::from(tasks.is_some()))
                } else {
                    col()
                };
                let tiles = tiles.children(tasks).child(meetings);
                col().child(top).child(
                    col().gap(16.0).child(tiles.gap(16.0)).child(overview(
                        brief,
                        (on || !proposals.is_empty())
                            .then(|| tasks_card(s, &needs, proposals, &waiting, today, p)),
                        right_sections,
                        wide,
                    )),
                )
            },
        )
    };
    let body = col().pt(24.0).child(body_content);
    if s.config.features.daily_check && s.config.features.memory {
        body.child(
            roles::SECTION
                .wrap("Diary", p.ink)
                .key("check-top")
                .focusable(true)
                .mt(24.0),
        )
        .child(super::diary::feed(s, k, p, narrow, layer))
    } else {
        body.pb(ask::FADE_CLEAR)
    }
}

pub(super) fn pane(s: &State, k: &Kit, p: Palette, narrow: bool, layer: &mut Vec<El>) -> El {
    let now = Local::now();
    #[cfg(test)]
    let now = std::env::var_os(tests::TEST_MARKER).map_or(now, |_| tests::now());
    let body = home_page_shell(narrow, |wide| content(s, k, p, wide, narrow, layer, now), p);
    col()
        .key("meeting-pane")
        .grow(1.0)
        .min_h(0.0)
        .min_w(0.0)
        .children(
            s.check
                .notice
                .as_deref()
                .or(s.notice.as_deref())
                .map(|note| notice_bar(note, p)),
        )
        .child(ask::page_scroll(s, body, "home-scroll"))
        .child(ask::overlay(s, k, p, "home-scroll", layer))
}

#[cfg(test)]
mod tests {
    use super::super::{isolated_process, memory, nav::Page, project, theme};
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
        assert!(shown(&rt, "Alpha decision one"), "brief point shown");
        assert!(shown(&rt, "confirm-venue-token-one"), "task title shown");
        rt.update(|s, _| {
            s.meetings[0].summary.topics[0].points[0].text = "Alpha decision two".into();
            s.tasks.all[0].title = "confirm-venue-token-two".into();
        });
        settle(&mut rt);
        assert!(shown(&rt, "Alpha decision two"), "edited brief point shown");
        assert!(
            shown(&rt, "confirm-venue-token-two"),
            "edited task title shown"
        );
        assert!(
            !shown(&rt, "Alpha decision one"),
            "stale brief point is gone"
        );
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
                assert_eq!(rt.presented("people-title").unwrap().0[2], 640.0);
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
            let tile = rect("home-tasks-tile");
            let meetings = rect("home-meetings-tile");
            assert_eq!(header[0], shell[0] + (shell[2] - column_width) / 2.0);
            assert_eq!((header[0], header[2]), (greeting[0], column_width));
            assert_eq!(greeting[2], column_width);
            assert_eq!(date[1] - (greeting[1] + greeting[3]), 2.0);
            assert_eq!(tile[1] - (date[1] + date[3]), 16.0);
            assert_eq!(rect("page-frame")[2], frame_width);
            if width == 360.0 {
                assert_eq!([tile[2], meetings[2]], [column_width; 2]);
                assert_eq!(meetings[1], tile[1] + tile[3] + 16.0);
            } else {
                assert_eq!(tile[1], meetings[1]);
                assert!((meetings[0] + meetings[2] - tile[0] - column_width).abs() <= 1.0);
            }
            let elements = rt.elements();
            let shown = |text| elements.iter().any(|e| e.text.as_deref() == Some(text));
            assert!(shown("1 meeting recorded today, and nothing is late."));
            assert!(shown("From 1 meeting since yesterday"));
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
    fn overview_pairs_cards_and_stacks_below_the_pane_breakpoint() {
        use sidenote::core::ThemeMode;
        if in_parent("overview_pairs_cards_and_stacks_below_the_pane_breakpoint") {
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
        let [brief_key, needs_key] = ["home-daily-brief", "home-needs-you"];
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
                let brief = rect(&rt, brief_key);
                let needs = rect(&rt, needs_key);
                close(brief[0], overview[0]);
                let width = pane.min(984.0) - if pane >= 780.0 { 64.0 } else { 32.0 };
                close(overview[2], width);
                close(brief[2], width);
                close(needs[2], width);
                close(needs[0], brief[0]);
                close(needs[1], brief[1] + brief[3] + 16.0);
                let elements = rt.elements();
                let title = elements
                    .iter()
                    .find(|e| e.text.as_deref() == Some(&token))
                    .expect("Owned task title");
                if pane == 390.0 {
                    assert!(title.rect[3] > 18.0, "Unbroken title should wrap");
                }
                for (key, card) in [(brief_key, brief), (needs_key, needs)] {
                    let prefix = format!("/{key}/");
                    for e in elements
                        .iter()
                        .filter(|e| e.text.is_some() && e.path.contains(&prefix))
                    {
                        assert!(
                            e.rect[0] >= card[0]
                                && e.rect[0] + e.rect[2] <= card[0] + card[2] + 1.0,
                            "{:?}",
                            e.text
                        );
                    }
                }
            }
        }
        rt.set_viewport((390.0, 550.0), 1.0);
        settle(&mut rt);
        rt.update(|_, tx| tx.scroll_to_bottom_instant("home-scroll"));
        settle(&mut rt);
        let needs = rect(&rt, needs_key);
        assert!(needs[1] + needs[3] <= rect(&rt, "ask-overlay")[1] + 1.0);
        rt.set_viewport((1300.0, 900.0), 1.0);
        rt.update(|s, _| s.config.features.tasks = false);
        settle(&mut rt);
        close(rect(&rt, brief_key)[2], 920.0);
        assert!(rt.find(needs_key).is_none() && rt.find("home-open-tasks").is_none());
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn waiting_is_inside_needs_and_open_tasks_uses_navigation() {
        if in_parent("waiting_is_inside_needs_and_open_tasks_uses_navigation") {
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
        let assert_waiting = |rt: &rune::Runtime<State>| {
            let elements = rt.elements();
            let paths = ["home-needs-you", "home-waiting"].map(|key| {
                let mut matching = elements.iter().filter(|e| e.key.as_deref() == Some(key));
                let path = &matching.next().expect(key).path;
                assert!(matching.next().is_none(), "Duplicate {key}");
                path.clone()
            });
            assert!(paths[1].starts_with(&format!("{}/", paths[0])), "{paths:?}");
        };
        let texts = |rt: &rune::Runtime<State>| {
            rt.elements()
                .into_iter()
                .filter_map(|e| e.text)
                .collect::<Vec<_>>()
        };
        assert_waiting(&rt);
        let home = texts(&rt);
        let order = [
            "File notes",
            "Send agenda",
            "Waiting on others",
            "Print agendas",
            "Reserve room",
        ];
        let indices = order.map(|label| home.iter().position(|text| text == label).unwrap());
        assert!(indices.windows(2).all(|pair| pair[0] < pair[1]));
        for excluded in ["Draft notes", "Clear records"] {
            assert!(!home.iter().any(|text| text == excluded));
        }
        for metadata in ["2 days late", "Today", "Lee", "Sign-off"] {
            assert!(
                home.iter().any(|text| text.contains(metadata)),
                "{metadata}"
            );
        }
        rt.update(|s, tx| {
            // A drawer left open on a phone can survive resizing to desktop.
            s.drawer_open.set(true);
            tx.focus("home-open-tasks", true);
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
        assert!(waiting_only.iter().any(|text| text == "Reserve room"));
        assert!(waiting_only.iter().any(|text| text == "No tasks"));
        rt.update(|s, _| s.tasks.all.clear());
        settle(&mut rt);
        assert!(rt.find("home-needs-you").is_some() && rt.find("home-waiting").is_none());
        assert!(texts(&rt).iter().any(|text| text == "No tasks"));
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
    fn needs_you_and_waiting_are_capped_and_the_rest_opens_tasks() {
        if in_parent("needs_you_and_waiting_are_capped_and_the_rest_opens_tasks") {
            return;
        }
        let texts = |rt: &rune::Runtime<State>| {
            rt.elements()
                .into_iter()
                .filter_map(|e| e.text)
                .collect::<Vec<_>>()
        };
        let rect = |rt: &rune::Runtime<State>, key| rt.presented(key).expect(key).0;
        // Brief and Needs-you heights at a wide pane, the stacking breakpoint and a phone.
        let heights = |rt: &mut rune::Runtime<State>| {
            let sidebar = rect(&*rt, "meeting-pane")[0];
            let windows = [1300.0, 780.0 + sidebar, 390.0];
            let cards = ["home-daily-brief", "home-needs-you"];
            let sizes = windows.map(|window| {
                rt.set_viewport((window, 900.0), 1.0);
                settle(rt);
                cards.map(|key| rect(&*rt, key)[3])
            });
            rt.set_viewport((1300.0, 900.0), 1.0);
            settle(rt);
            sizes
        };
        let mut all = Vec::new();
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
            assert_eq!(rows("Other "), first("Other", waiting.min(3)), "{load}");
            let empty = text.iter().any(|row| row == "No tasks");
            assert_eq!(empty, needs == 0, "{load}");
            let needs_hidden = needs.saturating_sub(4);
            let waiting_hidden = waiting.saturating_sub(3);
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
            assert_eq!(
                rt.find("home-waiting-more").is_some(),
                waiting_hidden > 0,
                "home-waiting-more, {load}"
            );
            let waiting_label = format!("{waiting_hidden} more");
            assert_eq!(
                text.contains(&waiting_label),
                waiting_hidden > 0,
                "{waiting_label}, {load}"
            );
            all.push(heights(&mut rt));
            if needs == 40 {
                let has = |label: &str| text.iter().any(|row| row == label);
                assert!(has("36 more tasks") && has("37 more"));
                click(&mut rt, "home-needs-more");
                rt.update(|s, _| assert!(s.page() == Page::Tasks));
                settle_areas(&mut rt);
                click(&mut rt, "nav-home");
                rt.update(|s, tx| {
                    assert!(s.page() == Page::Home);
                    tx.focus("home-waiting-more", true);
                });
                settle(&mut rt);
                rt.key(rune::Key::Text(" ".into()).into());
                settle(&mut rt);
                rt.update(|s, _| assert!(s.page() == Page::Tasks));
            }
        }
        // 40 tasks take no more room than 6: the cards stop growing at the cap.
        for (just_over, crowd) in all[2].iter().flatten().zip(all[3].iter().flatten()) {
            assert!((just_over - crowd).abs() <= 1.0, "{all:?}");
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
            let [x, y, w, h] = rt.presented("home-tasks-tile").unwrap().0;
            let [mx, my, mw, _] = rt.presented("home-meetings-tile").unwrap().0;
            if width < 780.0 {
                assert_eq!((mx, my, w, mw), (x, y + h + 16.0, column, column));
            } else {
                assert_eq!((mx - x - w, my, w, mw), (16.0, y, (column - 16.0) / 2.0, w));
            }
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
    fn tiles_count_recent_meetings_and_open_tasks_that_need_you() {
        if in_parent("tiles_count_recent_meetings_and_open_tasks_that_need_you") {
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
        assert_eq!(
            meetings_label(recent_meetings(&meetings, now()).count()),
            "2 meetings since yesterday"
        );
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
    fn quiet_home_keeps_the_diary_and_refreshes_active_projects() {
        if in_parent("quiet_home_keeps_the_diary_and_refreshes_active_projects") {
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
        assert!(rt.find("home-quiet").is_some());
        assert!(rt.find("home-active-projects").is_none());
        assert!(rt.find("diary-timeline").is_some());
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
        assert!(rt.find("home-quiet").is_none());
        let [brief, needs, projects] =
            ["home-daily-brief", "home-needs-you", "home-active-projects"]
                .map(|key| rt.presented(key).expect(key).0);
        assert!((needs[2] - brief[2]).abs() <= 1.0);
        assert_eq!(needs[0], brief[0]);
        assert!((needs[1] - (brief[1] + brief[3] + 16.0)).abs() <= 1.0);
        assert!((projects[2] - HOME_RIGHT_COL).abs() <= 1.0);
        assert!((projects[0] - (brief[0] + brief[2] + HOME_COL_GAP)).abs() <= 1.0);
        assert_eq!(projects[1], brief[1]);
        rt.update(|s, _| s.config.features.daily_check = false);
        settle(&mut rt);
        assert!(rt.find("diary-timeline").is_none());
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn empty_brief_has_a_warm_quiet_state() {
        if in_parent("empty_brief_has_a_warm_quiet_state") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let mut state = State::new();
        state.meetings = vec![meeting(root.path(), TODAY, r#"{"title":"Quiet sync"}"#)];
        let rt = enter_overview(state);
        let text: Vec<_> = rt.elements().into_iter().filter_map(|el| el.text).collect();
        let has = |row: &str| text.iter().any(|text| text == row);
        for row in [
            "A quiet page since yesterday: no new decisions or open questions.",
            "Decisions and open questions will land here after your next meeting.",
            "From 1 meeting since yesterday",
        ] {
            assert!(has(row), "{row}");
        }
        for excluded in ["Decided", "Still open"] {
            assert!(!has(excluded), "{excluded}");
        }
        assert_eq!(
            brief_opener(0, 1),
            "A few threads are still open since yesterday: 1 open question needs an answer."
        );
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn long_brief_is_capped_attributed_and_toggles_in_place() {
        if in_parent("long_brief_is_capped_attributed_and_toggles_in_place") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let mut state = State::new();
        state.meetings = vec![meeting(
            root.path(),
            TODAY,
            r#"{"title":"Vendor pilot sync","topics":[{"points":[
                {"type":"decided","text":"Pilot price stays at the current rate until March.","who":"Ravi"},
                {"type":"decided","text":"Two clinics start the pilot next week."},
                {"type":"decided","text":"Courier pickups move to 09:00 from Monday."},
                {"type":"decided","text":"The March end date stays fixed."},
                {"type":"open","text":"Volume discount above 500 orders?"}
            ]}],"to_settle":[
                {"question":"Who signs the consent form at each clinic?","waits_on":"Priya"},
                {"question":"When does the courier pilot end?"},
                {"question":"Which courier covers rural clinics?"},
                {"question":"What does the pilot cost?"}]}"#,
        )];
        let mut rt = enter_overview(state);
        let visible_rows = [
            "Pilot price stays at the current rate until March.",
            "Two clinics start the pilot next week.",
            "Volume discount above 500 orders?",
            "Who signs the consent form at each clinic?",
        ];
        let hidden_rows = [
            "Courier pickups move to 09:00 from Monday.",
            "The March end date stays fixed.",
            "When does the courier pilot end?",
            "Which courier covers rural clinics?",
            "What does the pilot cost?",
        ];
        let assert_brief_bounds =
            |rt: &rune::Runtime<State>, elements: &[rune::ElementInfo], width: f32| {
                let brief = rt.presented("home-daily-brief").unwrap().0;
                let prefix = "/home-daily-brief/";
                for e in elements
                    .iter()
                    .filter(|e| e.text.is_some() && e.path.contains(prefix))
                {
                    assert!(
                        e.rect[0] >= brief[0] && e.rect[0] + e.rect[2] <= brief[0] + brief[2] + 1.0,
                        "{:?} escapes the brief at {width}",
                        e.text
                    );
                }
            };
        let assert_capped = |rt: &mut rune::Runtime<State>| {
            for width in [390.0, 1300.0] {
                rt.set_viewport((width, 900.0), 1.0);
                settle(rt);
                let elements = rt.elements();
                let text: Vec<_> = elements
                    .iter()
                    .filter_map(|el| el.text.as_deref())
                    .collect();
                for row in visible_rows {
                    assert!(text.contains(&row), "{row} at {width}");
                }
                for row in hidden_rows {
                    assert!(!text.contains(&row), "{row} at {width}");
                }
                for row in [
                    "Ravi · Vendor pilot sync",
                    "Vendor pilot sync",
                    "Waiting on Priya · Vendor pilot sync",
                    "5 more in the brief",
                ] {
                    assert!(text.contains(&row), "{row} at {width}");
                }
                assert!(
                    !text.contains(&"Show less"),
                    "Show less while capped at {width}"
                );
                assert!(
                    rt.accessibility_tree()
                        .nodes
                        .iter()
                        .any(|(_, node)| { node.label() == Some("5 more in the brief. Show all") }),
                    "more row label at {width}"
                );
                let more = elements
                    .iter()
                    .find(|e| e.key.as_deref() == Some("home-brief-more"))
                    .unwrap();
                assert_eq!(
                    more.expanded,
                    Some(false),
                    "collapsed expanded state at {width}"
                );
                assert_brief_bounds(rt, &elements, width);
                let decided = elements
                    .iter()
                    .find(|e| e.text.as_deref() == Some("Decided"))
                    .unwrap();
                let first = elements
                    .iter()
                    .find(|e| e.text.as_deref() == Some(visible_rows[0]))
                    .unwrap();
                assert!(
                    first.rect[0] >= decided.rect[0] + 72.0,
                    "brief item column at {width}"
                );
                assert!(
                    (first.rect[1] - decided.rect[1]).abs() <= 1.0,
                    "brief label baseline at {width}"
                );
            }
        };
        assert_capped(&mut rt);

        // Even with a saved daily check, the more row expands in place and Read the check opens the check.
        rt.update(|s, _| {
            s.config.features.daily_check = true;
            s.config.features.memory = true;
            s.check.dates = vec![TODAY];
        });
        settle(&mut rt);
        assert!(rt.find("home-read-check").is_some());
        rt.update(|_, tx| tx.focus("home-brief-more", true));
        settle(&mut rt);
        rt.key(rune::Key::Text(" ".into()).into());
        settle(&mut rt);
        assert!(rt.state.page() == Page::Home);
        assert!(rt.state.selected.is_none());
        assert!(!rt.state.check_open);
        assert!(rt.state.brief_expanded);
        assert!(rt.find("home-read-check").is_some());

        for width in [390.0, 1300.0] {
            rt.set_viewport((width, 900.0), 1.0);
            settle(&mut rt);
            let elements = rt.elements();
            let text: Vec<_> = elements
                .iter()
                .filter_map(|el| el.text.as_deref())
                .collect();
            for row in visible_rows.into_iter().chain(hidden_rows) {
                assert!(text.contains(&row), "expanded {row} at {width}");
            }
            assert!(text.contains(&"Show less"), "Show less at {width}");
            assert!(
                !text.contains(&"5 more in the brief"),
                "count row while expanded at {width}"
            );
            assert!(
                rt.accessibility_tree()
                    .nodes
                    .iter()
                    .any(|(_, node)| { node.label() == Some("Show less. Collapse the brief") }),
                "expanded more row label at {width}"
            );
            let more = elements
                .iter()
                .find(|e| e.key.as_deref() == Some("home-brief-more"))
                .unwrap();
            assert_eq!(more.expanded, Some(true), "expanded state at {width}");
            assert_brief_bounds(&rt, &elements, width);
        }

        rt.set_viewport((1300.0, 1600.0), 1.0);
        settle(&mut rt);
        click(&mut rt, "home-brief-more");
        assert!(!rt.state.brief_expanded);
        assert!(rt.state.page() == Page::Home);
        assert_capped(&mut rt);

        // Navigating away via Read the check opens the saved check and resets brief_expanded.
        click(&mut rt, "home-brief-more");
        assert!(rt.state.brief_expanded);
        click(&mut rt, "home-read-check");
        assert!(rt.state.page() == Page::Check);
        assert!(!rt.state.brief_expanded);
        click(&mut rt, "nav-home");
        assert!(rt.state.page() == Page::Home);
        assert!(!rt.state.brief_expanded);

        // Changing the brief's meetings via refresh resets brief_expanded; 0 hidden omits the row.
        click(&mut rt, "home-brief-more");
        assert!(rt.state.brief_expanded);
        let short_root = tempfile::tempdir().unwrap();
        let short_meeting = meeting(
            short_root.path(),
            TODAY,
            r#"{"title":"Short sync","topics":[{"points":[
                {"type":"decided","text":"Decision one."},
                {"type":"decided","text":"Decision two."},
                {"type":"open","text":"Question one?"},
                {"type":"open","text":"Question two?"}
            ]}]}"#,
        );
        rt.update(|s, _| {
            let options = s.refresh_options();
            let mut data = super::super::refresh::Data::read(options);
            data.meetings = vec![short_meeting];
            data.check = None;
            s.apply_event(super::super::Event::Refreshed(
                super::super::refresh::Result {
                    generation: sidenote::core::mutation_generation(),
                    options,
                    data: Some(Box::new(data)),
                },
            ));
        });
        settle(&mut rt);
        assert!(!rt.state.brief_expanded);
        for width in [390.0, 1300.0] {
            rt.set_viewport((width, 900.0), 1.0);
            settle(&mut rt);
            assert!(
                rt.find("home-brief-more").is_none(),
                "more row shown with 0 hidden at {width}"
            );
            let elements = rt.elements();
            let text: Vec<_> = elements
                .iter()
                .filter_map(|el| el.text.as_deref())
                .collect();
            for row in [
                "Decision one.",
                "Decision two.",
                "Question one?",
                "Question two?",
            ] {
                assert!(text.contains(&row), "short brief {row} at {width}");
            }
            assert!(
                !text
                    .iter()
                    .any(|line| line.contains("more in the brief") || *line == "Show less"),
                "unexpected toggle label with 0 hidden at {width}"
            );
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn brief_duplicate_question_keeps_waiting_on_and_speaker_order() {
        if in_parent("brief_duplicate_question_keeps_waiting_on_and_speaker_order") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let mut state = State::new();
        state.meetings = vec![meeting(
            root.path(),
            TODAY,
            r#"{"title":"Brief dedup sync","topics":[{"points":[
                {"type":"open","text":"Who signs the consent form at each clinic?"},
                {"type":"open","text":"Which courier covers rural clinics?","who":"Ravi"}
            ]}],"to_settle":[
                {"question":"Who signs the consent form at each clinic?","waits_on":"Priya"},
                {"question":"Which courier covers rural clinics?","waits_on":"Ana"}]}"#,
        )];
        let rt = enter_overview(state);
        let elements = rt.elements();
        let text: Vec<_> = elements
            .iter()
            .filter_map(|el| el.text.as_deref())
            .collect();
        for row in [
            "Who signs the consent form at each clinic?",
            "Which courier covers rural clinics?",
        ] {
            assert_eq!(
                text.iter().filter(|&&value| value == row).count(),
                1,
                "{row} duplicated"
            );
        }
        assert!(
            text.contains(&"Waiting on Priya · Brief dedup sync"),
            "missing Waiting on Priya attribution"
        );
        assert!(
            text.contains(&"Ravi · Brief dedup sync"),
            "speaker attribution lost"
        );
        assert!(
            !text.iter().any(|value| value.contains("Waiting on Ana")),
            "speaker item should keep its own attribution"
        );
        let position = |value| text.iter().position(|&text| text == value).unwrap();
        assert!(
            position("Who signs the consent form at each clinic?")
                < position("Which courier covers rural clinics?"),
            "brief order changed"
        );
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn brief_and_tasks_use_recent_meetings_and_order_work_that_needs_you() {
        use rune::{Env, Runtime, text::TextSystem};

        if in_parent("brief_and_tasks_use_recent_meetings_and_order_work_that_needs_you") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let today = TODAY;
        let mut state = State::new();
        state.config.features.projects = true;
        state.refresh_areas();
        wait_for_areas(&mut state);
        state.ai_notes.settings = Some(profile("Casey Morgan"));
        state.meetings = vec![
            meeting(
                root.path(),
                today,
                r#"{"title":"Workshop","topics":[{"points":[
                {"type":"decided","text":"Ship the sample."},
                {"type":"open","text":"Who reviews the sample?"}
            ]}],"to_settle":[{"question":"Who reviews  the sample?"},{"question":"Which room hosts it?"}]}"#,
            ),
            meeting(
                root.path(),
                today - chrono::Days::new(1),
                r#"{"title":"Planning","topics":[{"points":[
                {"type":"decided","text":"Ship the sample."}
            ]}]}"#,
            ),
            meeting(
                root.path(),
                today - chrono::Days::new(2),
                r#"{"title":"Archive","topics":[{"points":[
                {"type":"decided","text":"Use the old sample."}
            ]}],"todo":[{"task":"Archive follow-up","owner":"Casey Morgan"}]}"#,
            ),
        ];
        state.meetings[0].summary.todo = serde_json::from_str(
            r#"[
            {"task":"Future sample task","owner":"Casey Morgan"},
            {"task":"External sample task","owner":"Lee"},
            {"task":"Today sample task","owner":"Casey Morgan"},
            {"task":"Late sample task","owner":"Casey Morgan"},
            {"task":"Waiting sample task","owner":"Casey Morgan","status":"waiting","waiting_on":{"text":"Sign-off"}},
            {"task":"Released sample task","owner":"Casey Morgan","waiting_on":{"text":"Done blocker"}}
        ]"#,
        )
        .unwrap();
        let future = r#"{"title":"Future","topics":[{"points":[{"type":"decided","text":"Future decision"}]}],
            "to_settle":[{"question":"Future question"}],"todo":[
                {"task":"Future item","owner":"Casey Morgan","due":"2026-11-24"},
                {"task":"Future delegation","owner":"Lee","due":"2026-11-24"},
                {"task":"Future blocker","owner":"Casey Morgan","status":"waiting","waiting_on":{"text":"Approval"}}
            ]}"#;
        state.meetings.extend(
            [1, 2].map(|days| meeting(root.path(), today + chrono::Days::new(days), future)),
        );
        state.meetings[4].started = Some(now() + chrono::TimeDelta::hours(1));
        state
            .meetings
            .push(meeting(root.path(), today - chrono::Days::new(3), "{}"));
        state.meetings[5].started = Some(now());
        let [vendor, proposal, design, future] =
            ["Vendor pilot", "New project", "Design", "Future project"];
        let t = &mut state.tasks;
        let meetings = &state.meetings;
        let overrides = Default::default();
        t.projects.projects = [vendor, design, future].map(String::from).into();
        let names = [vendor, proposal, "", future, future, design];
        for (m, name) in meetings.iter().zip(names) {
            let file = sidenote::core::TasksFile {
                meeting_project: Some(name.into()),
                ..Default::default()
            };
            t.pipeline.insert(m.id.clone(), file);
        }
        let checked = Default::default();
        t.all = build_tasks(meetings, &t.pipeline, &t.projects, &overrides, &checked);
        t.names = sidenote::core::project_names(&t.projects, &t.all);
        state.areas.meeting_projects =
            project::cache(&t.projects, &t.pipeline, &overrides, &t.all, meetings);
        state.rebuild_nav();
        state.tasks.all[2].due_date = Some(today);
        state.tasks.all[3].due_date = today.pred_opt();

        state.go_home();
        let mut rt = Runtime::with_text(
            state,
            super::super::view,
            (1200.0, 1200.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        settle(&mut rt);
        let elements = rt.elements();
        let text: Vec<_> = elements
            .iter()
            .filter_map(|el| el.text.as_deref())
            .collect();
        for row in [
            "Which room hosts it?",
            "Decided",
            "Ship the sample.",
            "Still open",
            "Who reviews the sample?",
            "A little momentum since yesterday: 1 decision landed and 2 open questions remain.",
            "From 3 meetings since yesterday",
        ] {
            assert_eq!(
                text.iter().filter(|&&value| value == row).count(),
                1,
                "{row}"
            );
        }
        let keys = elements.iter().filter_map(|e| e.key.as_deref());
        let is_tile = |key: &&str| key.starts_with("home-") && key.ends_with("-tile");
        assert_eq!(keys.filter(is_tile).count(), 2);
        for excluded in [
            "Changed",
            "Conflict",
            "Use the old sample.",
            "Future item",
            "Future delegation",
            "Future blocker",
            "Archive follow-up",
        ] {
            assert!(!text.contains(&excluded), "{excluded}");
        }
        assert!(rt.find("home-waiting-more").is_none());
        let position = |value| text.iter().position(|&text| text == value).unwrap();
        let order = [
            "Needs you",
            "Late sample task",
            "Today sample task",
            "Future sample task",
            "Released sample task",
            "1 more task",
            "Waiting on others",
            "External sample task",
            "Waiting sample task",
        ];
        assert!(
            order
                .windows(2)
                .all(|pair| position(pair[0]) < position(pair[1]))
        );

        let keys = ["home-tasks-tile", "home-meetings-tile"];
        let brief_counts = "1 decision · 2 open questions";
        let expectations = [
            ["5", "tasks need you", "1 is 1 day late"],
            ["3", "meetings since yesterday", brief_counts],
        ];
        for width in [1500.0, 780.0, 360.0] {
            rt.set_viewport((width, 1200.0), 1.0);
            settle(&mut rt);
            let elements = rt.elements();
            let tree = rt.accessibility_tree();
            for (key, expected) in keys.into_iter().zip(expectations) {
                let [left, top, w, h] = rt.presented(key).unwrap().0;
                let visible: Vec<_> = elements
                    .iter()
                    .filter(|e| {
                        let [x, y, ew, eh] = e.visible;
                        let inside =
                            x >= left && x + ew <= left + w && y >= top && y + eh <= top + h;
                        ew > 0.0 && eh > 0.0 && inside
                    })
                    .filter_map(|e| e.text.as_deref())
                    .collect();
                assert_eq!(visible, expected, "{key} at {width}");
                let label = format!("{} {}. {}", expected[0], expected[1], expected[2]);
                let nodes = &tree.nodes;
                let mut nodes = nodes
                    .iter()
                    .filter(|(_, n)| n.label() == Some(label.as_str()));
                assert!(nodes.next().unwrap().1.children().is_empty(), "{label}");
                assert!(nodes.next().is_none(), "{label}");
            }
        }
        rt.update(|state, _| {
            state
                .check
                .day_summaries
                .insert(today.pred_opt().unwrap(), "Saved sample brief".into());
        });
        settle(&mut rt);
        assert!(
            rt.elements()
                .iter()
                .any(|el| el.text.as_deref() == Some("Saved sample brief"))
        );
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
        for key in ["home-greeting", "home-tasks-tile", "home-meetings-tile"] {
            assert!(rt.find(key).is_some(), "missing {key}");
        }
        rt.update(|s, _| s.config.features.tasks = false);
        rt.settle_all();
        rt.frame(0.0);
        for key in ["home-tasks-tile", "home-needs-you", "home-waiting"] {
            assert!(rt.find(key).is_none(), "{key} shown with Tasks off");
        }
        assert!(rt.find("home-meetings-tile").is_some());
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
    fn waiting_on_others_omits_device_owner_name_and_matches_unambiguous_first_name() {
        use rune::{Env, Runtime, text::TextSystem};

        if in_parent("waiting_on_others_omits_device_owner_name_and_matches_unambiguous_first_name")
        {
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
        for (title, blocker) in [
            ("First-name waiting task", "Sign-off"),
            ("Alias waiting task", "Finance check"),
        ] {
            assert!(waiting_texts.iter().any(|t| t == title), "missing {title}");
            assert!(
                waiting_texts.iter().any(|t| t == blocker),
                "missing {blocker}"
            );
        }
        assert!(waiting_texts.iter().any(|t| t == "Dana waiting task"));
        assert!(
            waiting_texts
                .iter()
                .any(|t| t.contains("Dana Ortiz") && t.contains("Vendor quote"))
        );
        assert!(
            !waiting_texts
                .iter()
                .any(|t| t.contains("Casey") || t.contains("C. Morgan")),
            "owner name leaked into Waiting on others: {waiting_texts:?}"
        );

        // mine == Some(true) also hides the owner label even if the owner string differs.
        rt.update(|s, _| {
            s.tasks.all[3].owner = Some("Assigned Name".into());
            s.tasks.all[3].mine = Some(true);
        });
        settle(&mut rt);
        let (_, waiting_mine) = section_texts(&rt);
        assert!(waiting_mine.iter().any(|t| t == "First-name waiting task"));
        assert!(waiting_mine.iter().any(|t| t == "Sign-off"));
        assert!(!waiting_mine.iter().any(|t| t.contains("Assigned Name")));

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
        assert!(
            waiting_ambiguous
                .iter()
                .any(|t| t == "First-name todo task")
        );
        assert!(waiting_ambiguous.iter().any(|t| t == "Casey"));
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
        assert!(waiting_before.iter().any(|t| t == "Alias late task"));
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
        assert!(waiting_after.iter().any(|t| t == "Ambiguous alias task"));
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
        assert!(waiting_ambig.iter().any(|t| t == "Alias late task"));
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
        assert!(waiting_after.iter().any(|t| t == "First-name late task"));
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
    fn day_sentence_covers_meetings_waiting_and_unloaded_data() {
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
            day_sentence(TODAY, (0, 0), &[], 0, true, false),
            "Wednesday, 25 November"
        );
        assert_eq!(
            day_sentence(TODAY, (0, 0), &[], 0, true, true),
            "No meetings recorded today, and nothing is late."
        );
        assert_eq!(
            day_sentence(TODAY, (1, 1), &[], 0, true, true),
            "1 meeting left today, and nothing is late."
        );
        assert_eq!(
            day_sentence(TODAY, (2, 2), &[], 0, true, true),
            "2 meetings left today, and nothing is late."
        );
        assert_eq!(
            day_sentence(TODAY, (1, 0), &[], 0, true, true),
            "1 meeting recorded today, and nothing is late."
        );
        assert_eq!(
            day_sentence(TODAY, (2, 0), &[], 0, true, true),
            "2 meetings recorded today, and nothing is late."
        );
        assert_eq!(
            day_sentence(TODAY, (2, 2), &[late_one], 0, true, true),
            "2 meetings left today. Confirm the clinic list is 2 days late."
        );
        assert_eq!(
            day_sentence(TODAY, (1, 1), &[late_day], 0, true, true),
            "1 meeting left today. Send deck is 1 day late."
        );
        assert_eq!(
            day_sentence(TODAY, (1, 0), &[&late_blank], 0, true, true),
            "1 meeting recorded today. 1 task is 1 day late."
        );
        assert_eq!(
            day_sentence(TODAY, (2, 1), &[late_one, late_day], 0, true, true),
            "1 meeting left today. 2 tasks are late."
        );
        assert_eq!(
            day_sentence(TODAY, (0, 0), &[], 1, true, true),
            "No meetings recorded today. 1 task is waiting on others."
        );
        assert_eq!(
            day_sentence(TODAY, (0, 0), &[], 3, true, true),
            "No meetings recorded today. 3 tasks are waiting on others."
        );
        assert_eq!(
            day_sentence(TODAY, (0, 0), &[], 0, false, true),
            "No meetings recorded today."
        );
        assert_eq!(
            day_sentence(TODAY, (2, 1), &[], 0, false, true),
            "1 meeting left today."
        );
        assert_eq!(
            day_sentence(TODAY, (2, 2), &[], 0, false, true),
            "2 meetings left today."
        );
        assert_eq!(
            day_sentence(TODAY, (1, 0), &[], 0, false, true),
            "1 meeting recorded today."
        );
        assert_eq!(
            day_sentence(TODAY, (2, 0), &[], 0, false, true),
            "2 meetings recorded today."
        );
        assert_eq!(
            today_meeting_counts(&[past, upcoming, yesterday], now()),
            (2, 1)
        );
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
        assert!(shown(&rt, "1 meeting left today, and nothing is late."));
        NOW_OVERRIDE.set(Some(after));
        rt.update(|_, _| {});
        settle(&mut rt);
        assert!(shown(&rt, "1 meeting recorded today, and nothing is late."));
        assert!(!shown(&rt, "1 meeting left today, and nothing is late."));
        NOW_OVERRIDE.set(None);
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
        close(right[1], left[1]);

        for window in [779.0 + sidebar, 360.0] {
            rt.set_viewport((window, 900.0), 1.0);
            settle(&mut rt);
            let overview = rect(&rt, "home-overview");
            let left = rect(&rt, "home-left-col");
            let right = rect(&rt, "home-right-col");
            close(left[2], overview[2]);
            close(right[2], overview[2]);
            close(right[0], left[0]);
            close(right[1], left[1] + left[3] + OVERVIEW_GAP);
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
        assert!(rt.find("home-open-memory").is_some());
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
        assert!(rt.find("home-quiet").is_some());
        assert!(rt.find("home-needs-you").is_none());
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
}
