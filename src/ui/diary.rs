//! Daily history with inline outcomes, a month calendar and current follow-ups across days.
//! Report briefs stay in the full check. Opening Diary never calls a model.
use super::{
    State, check,
    list::{flat, text_title},
    memory::{AutoTab, Tab, proposal_tab},
    roles,
    tasks::chevron,
    theme::Palette,
    widgets::{ButtonDisabled, label, link, pressable},
};
use chrono::{DateTime, Datelike, Duration, Local, Months, NaiveDate};
use rune::{El, Key, KeyEvent, Tx, col, el, row};
use rune_kit::Kit;
use sidenote::core::{
    self, TaskItem,
    memory::{PendingProposal, ProposalStatus},
};
use std::collections::{BTreeSet, HashMap};

/// Days added by "Show earlier days".
pub const PAGE: usize = 10;
/// Rows listed in an open section before "and N more".
const MOST: usize = 12;

/// One day with something in it.
struct Day<'a> {
    date: NaiveDate,
    meetings: Vec<&'a core::Meeting>,
    created: Vec<&'a TaskItem>,
    done: Vec<&'a TaskItem>,
    /// Claims accepted into memory that day: record id and text.
    memories: Vec<(String, String)>,
    proposals: usize,
    check: bool,
    decisions: Vec<(String, String)>,
}

/// The folded sections of a day.
#[derive(Clone, Copy)]
pub enum Part {
    Outcomes,
    Summary,
    Tasks,
    Memories,
    Done,
    Attention,
    Low,
}

impl Part {
    fn name(self) -> &'static str {
        match self {
            Self::Outcomes => "outcomes",
            Self::Summary => "summary",
            Self::Tasks => "tasks",
            Self::Memories => "memories",
            Self::Done => "done",
            Self::Attention => "attention",
            Self::Low => "low",
        }
    }
}

/// The key of one day's section in `CheckState::open_parts`.
pub fn part_key(date: NaiveDate, part: Part) -> String {
    format!("{date}:{}", part.name())
}

fn local_day(at: &str) -> Option<NaiveDate> {
    DateTime::parse_from_rfc3339(at)
        .ok()
        .map(|t| t.with_timezone(&Local).date_naive())
}

/// A claim the owner accepted into memory: the event that creates a record.
fn created(op: &str) -> bool {
    op == "accept_proposal"
}

/// Every day with content, newest first.
fn days(s: &State) -> Vec<NaiveDate> {
    content_days(s, s.check.diary_selected)
}

pub(super) fn origin_exists(s: &State, key: &str) -> bool {
    key.strip_prefix("diary-")
        .and_then(|date| date.parse::<NaiveDate>().ok())
        .is_none_or(|date| content_days(s, None).contains(&date))
}

fn content_days(s: &State, selected: Option<NaiveDate>) -> Vec<NaiveDate> {
    let f = &s.config.features;
    let mut dates = BTreeSet::new();
    dates.extend(selected);
    for m in &s.meetings {
        if let Some(t) = m.started {
            dates.insert(t.date_naive());
        }
    }
    if f.tasks {
        dates.extend(s.check.done_on.values().copied());
        dates.extend(
            s.tasks
                .all
                .iter()
                .filter(|t| t.manual)
                .filter_map(|t| t.meeting_date),
        );
    }
    if f.memory {
        dates.extend(
            s.memory
                .events
                .iter()
                .filter(|e| created(&e.operation))
                .filter_map(|e| local_day(&e.at)),
        );
        dates.extend(
            s.memory
                .proposals
                .iter()
                .filter(|p| p.status == ProposalStatus::Pending)
                .filter_map(|p| local_day(&p.created_at)),
        );
    }
    if f.daily_check {
        dates.extend(s.check.dates.iter().copied());
    }
    if dates.last().is_some_and(|date| *date > s.check.today) {
        dates.insert(s.check.today);
    }
    let mut timeline: Vec<_> = dates.into_iter().rev().collect();
    let future = timeline.partition_point(|date| *date > s.check.today);
    timeline.rotate_left(future);
    timeline
}

fn day_proposals(
    all: &[PendingProposal],
    date: NaiveDate,
) -> impl Iterator<Item = &PendingProposal> {
    all.iter().filter(move |p| {
        p.status == ProposalStatus::Pending && local_day(&p.created_at) == Some(date)
    })
}

/// The Memory tab for a Diary link: Review only when all the work it counts is there. A day with
/// nothing left goes by every proposal, so the link does not land on an empty list.
pub(super) fn link_tab(all: &[PendingProposal], day: Option<NaiveDate>) -> Tab {
    let mut tabs: Vec<Tab> = day
        .into_iter()
        .flat_map(|date| day_proposals(all, date))
        .map(proposal_tab)
        .collect();
    if tabs.is_empty() {
        tabs = all.iter().map(proposal_tab).collect();
    }
    if !tabs.is_empty() && tabs.iter().all(|tab| *tab == Tab::Conflicts) {
        Tab::Conflicts
    } else {
        Tab::Review
    }
}

/// What one day holds. Only the days on screen are gathered.
fn day(s: &State, date: NaiveDate) -> Day<'_> {
    let f = &s.config.features;
    let mut meetings: Vec<&core::Meeting> = s
        .meetings
        .iter()
        .filter(|m| m.started.is_some_and(|t| t.date_naive() == date))
        .collect();
    meetings.sort_by_key(|m| m.started);
    let (mut created_tasks, mut done) = (Vec::new(), Vec::new());
    if f.tasks {
        let ids: BTreeSet<&str> = meetings.iter().map(|m| m.id.as_str()).collect();
        created_tasks = s
            .tasks
            .all
            .iter()
            .filter(|t| {
                if t.manual {
                    t.meeting_date == Some(date)
                } else {
                    ids.contains(t.meeting_id.as_str())
                }
            })
            .collect();
        // Yours first, then in the meeting's order.
        created_tasks.sort_by_key(|t| (t.mine != Some(true), t.meeting_rank, t.index));
        done = s
            .check
            .done_on
            .iter()
            .filter(|(_, d)| **d == date)
            .filter_map(|((id, index), _)| {
                s.tasks
                    .all
                    .iter()
                    .find(|t| t.done && !t.manual && &t.meeting_id == id && t.index == *index)
            })
            .collect();
        done.sort_by(|a, b| (&a.meeting_id, a.index).cmp(&(&b.meeting_id, b.index)));
    }
    let mut memories = Vec::new();
    let mut proposals = 0;
    if f.memory {
        for e in &s.memory.events {
            if !created(&e.operation) || local_day(&e.at) != Some(date) {
                continue;
            }
            if let Some(text) = s
                .memory
                .records
                .iter()
                .find(|r| r.id == e.record_id)
                .and_then(|r| r.text.clone())
            {
                memories.push((e.record_id.clone(), text));
            }
        }
        proposals = day_proposals(&s.memory.proposals, date).count();
    }
    Day {
        date,
        meetings: meetings.clone(),
        created: created_tasks,
        done,
        memories,
        proposals,
        check: f.daily_check && s.check.dates.contains(&date),
        decisions: meetings_decisions(&meetings),
    }
}

fn meetings_decisions(meetings: &[&core::Meeting]) -> Vec<(String, String)> {
    let mut seen = BTreeSet::new();
    meetings
        .iter()
        .flat_map(|m| {
            m.summary.topics.iter().flat_map(move |topic| {
                topic
                    .points
                    .iter()
                    .filter(|point| {
                        matches!(
                            point.kind.trim().to_lowercase().as_str(),
                            "decision" | "decided"
                        )
                    })
                    .map(move |point| {
                        (
                            m.id.clone(),
                            display_text(&point.text, "Review the decision in Meeting summary"),
                        )
                    })
            })
        })
        .filter(|(id, text)| seen.insert((id.clone(), text.to_lowercase())))
        .collect()
}

/// Free-form model copy containing technical evidence is withheld, rather than partially scrubbed.
fn display_text(value: &str, fallback: &str) -> String {
    static INTERNAL: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)(?:\[\[|\b(?:finding|claim|proposal|record|decision|memory|task)[-_:][a-z0-9_-]+|\b(?:DEC|D)[-_]?\d+\b|\b[a-f0-9]{7,}\b|\b\d{13}-\d+\b|\brev(?:ision)?\s*[:#=])").unwrap()
    });
    if INTERNAL.is_match(value) {
        return fallback.into();
    }
    value.trim().replace('\u{2014}', ", ")
}

/// Saved names stay verbatim on one line, falling back only when empty.
fn saved_line(value: &str, fallback: &str) -> String {
    let shown = flat(value);
    if shown.is_empty() {
        fallback.into()
    } else {
        shown
    }
}

/// Saved names and facts built from them stay as saved, falling back only when empty.
fn saved_text(value: &str, fallback: &str) -> String {
    if value.trim().is_empty() {
        fallback.into()
    } else {
        value.into()
    }
}

fn short_summary(value: &str) -> (String, bool) {
    let mut end = 0;
    for _ in 0..2 {
        let rest = value[end..].trim_start();
        if rest.is_empty() {
            break;
        }
        let sentence = first_sentence(rest);
        end = (value.len() - rest.len() + sentence.len()).min(value.len());
    }
    // Keep a very long first sentence readable without changing its stored value.
    let limit = value
        .char_indices()
        .nth(280)
        .map(|(i, _)| i)
        .unwrap_or(value.len());
    end = end.min(limit);
    (value[..end].trim().to_string(), end < value.len())
}

/// The first sentence of a line: up to the first full stop, question or exclamation mark that
/// ends a word.
fn first_sentence(line: &str) -> String {
    let line = line.trim();
    let end = line
        .char_indices()
        .find(|&(i, c)| {
            matches!(c, '.' | '?' | '!')
                && line[i + c.len_utf8()..]
                    .chars()
                    .next()
                    .is_none_or(char::is_whitespace)
        })
        .map_or(line.len(), |(i, c)| i + c.len_utf8());
    let mut out = line[..end].to_string();
    if !out.ends_with(['.', '?', '!']) && !out.is_empty() {
        out.push('.');
    }
    out
}

/// The day in a few plain sentences: the check's summary of it, else the first sentence of
/// each meeting's own summary.
fn summary(s: &State, d: &Day) -> String {
    if let Some(text) = s.check.day_summaries.get(&d.date) {
        return text.clone();
    }
    d.meetings
        .iter()
        .filter_map(|m| m.summary.context.first())
        .map(|l| first_sentence(l))
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

// ---- pieces of an entry --------------------------------------------------------------------

/// A meeting as one compact link: its time, its title and its length.
fn meeting_row(m: &core::Meeting, origin: String, p: Palette) -> El {
    let time = m
        .started
        .map(|t| t.format("%H:%M").to_string())
        .unwrap_or_else(|| "Time unknown".into());
    let minutes = m
        .minutes
        .filter(|n| *n > 0)
        .map(|n| format!("{n} min"))
        .unwrap_or_default();
    let id = m.id.clone();
    let title = saved_line(&m.diary_title, "Untitled meeting");
    pressable(
        row()
            .w_full()
            .py(14.0)
            .gap(8.0)
            .items_start()
            .child(roles::META.wrap(time, p.faint).w(48.0))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(roles::META_GAP)
                    .child(roles::NAME.wrap(title.as_str(), p.ink).w_full())
                    .children((!m.summary.people.is_empty()).then(|| {
                        roles::META
                            .wrap(
                                m.summary.people.join(", ").replace('\u{2014}', ","),
                                p.faint,
                            )
                            .w_full()
                    })),
            )
            .child(roles::META.wrap(minutes, p.faint)),
    )
    .key(format!("diary-meeting-{}", m.id))
    .label(format!("Open the meeting: {title}"))
    .w_full()
    .px(8.0)
    .radius(crate::ui::kit::tokens::corner(6.0))
    .hover(p.chip)
    .on_press(move |s: &mut State, tx: &mut rune::Tx| {
        s.open_check_citation(&id, origin.clone(), tx)
    })
}

/// A row inside a section, lined up with the section's name.
fn item(mark: El, words: El) -> El {
    row()
        .w_full()
        .gap(8.0)
        .items_start()
        .pl(8.0)
        .py(3.0)
        .child(col().w(12.0).pt(1.0).items_center().child(mark))
        .child(words.grow(1.0).min_w(0.0))
}

fn tick(done: bool, p: Palette) -> El {
    if done {
        label("\u{2713}", 12.0, 700.0, p.ok).mt(1.0)
    } else {
        el().size(9.0, 9.0).radius(5.0).border(1.5, p.soft).mt(6.0)
    }
}

fn more(n: usize, what: &str, p: Palette) -> El {
    roles::META
        .wrap(format!("and {n} more {what}"), p.faint)
        .pl(28.0)
        .py(2.0)
}

fn task_rows(tasks: &[&TaskItem], with_owner: bool, date: NaiveDate, p: Palette) -> El {
    let mut out = col().w_full().pb(6.0);
    for t in tasks.iter().take(MOST) {
        let who = match (t.mine, t.owner.as_deref()) {
            (Some(true), _) => "You".to_string(),
            (_, Some(o)) => o.to_string(),
            _ => String::new(),
        };
        let mut facts = vec![t.meeting_title.clone()];
        if with_owner {
            facts.insert(0, who);
        }
        let id = t.meeting_id.clone();
        let stable = core::diary::task_identity(t);
        let index = t.index;
        out = out.child(
            pressable(item(
                tick(t.done, p),
                col()
                    .w_full()
                    .child(roles::SMALL.wrap(
                        saved_line(
                            if t.title.trim().is_empty() {
                                &t.task
                            } else {
                                &t.title
                            },
                            "Review this task",
                        ),
                        if t.done { p.soft } else { p.ink },
                    ))
                    .child(roles::META.wrap(saved_line(&facts.join(roles::DOT), ""), p.faint)),
            ))
            .key(format!(
                "diary-task-{}-{}-{with_owner}",
                t.meeting_id, t.index
            ))
            .label("Open this task")
            .hover(p.chip)
            .on_press(move |s: &mut State| {
                s.check.diary_selected = Some(date);
                s.diary_task(&id, &stable, index);
            }),
        );
    }
    if tasks.len() > MOST {
        let keys: BTreeSet<_> = tasks
            .iter()
            .map(|t| core::diary::task_route(t).key())
            .collect();
        out = out.child(
            link(format!("See all {} tasks", tasks.len()), p)
                .key(format!("diary-tasks-all-{date}-{with_owner}"))
                .on_press(move |s: &mut State| {
                    s.diary_tasks_filter(
                        "Tasks from this day".into(),
                        core::diary::TaskSelection::Keys(keys.clone()),
                    )
                }),
        );
    }
    out
}

fn memory_rows(d: &Day, p: Palette) -> El {
    let mut out = col().w_full().pb(6.0);
    for (id, text) in d.memories.iter().take(MOST) {
        let id = id.clone();
        let date = d.date;
        out = out.child(
            pressable(item(
                el().size(5.0, 5.0).radius(3.0).fill(p.faint).mt(8.0),
                roles::SMALL.wrap(display_text(text, "Open accepted memory"), p.ink),
            ))
            .key(format!("diary-memory-{}-{id}", d.date))
            .label("Open this memory claim")
            .radius(crate::ui::kit::tokens::corner(6.0))
            .hover(p.chip)
            .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                s.check.diary_selected = Some(date);
                s.diary_route(&core::diary::Route::Memory(id.clone()), tx);
            }),
        );
    }
    if d.memories.len() > MOST {
        out = out.child(more(d.memories.len() - MOST, "in Memory", p));
    }
    if d.proposals > 0 {
        let n = d.proposals;
        let date = d.date;
        out = out.child(
            link(
                format!(
                    "{n} currently pending {} to review \u{203a}",
                    if n == 1 { "proposal" } else { "proposals" }
                ),
                p,
            )
            .key(format!("diary-proposals-{}", d.date))
            .label("Review the memory proposals")
            .ml(24.0)
            .mt(2.0)
            .on_press(move |s: &mut State| s.diary_memory_review(Some(date))),
        );
    }
    out
}

fn day_head(d: &Day, today: NaiveDate, p: Palette, compact: bool) -> El {
    let mut name = d.date.format("%A %-d %B").to_string();
    if d.date.year() != today.year() {
        name.push_str(&format!(" {}", d.date.year()));
    }
    let when = if d.date == today {
        Some("Today")
    } else if today.pred_opt() == Some(d.date) {
        Some("Yesterday")
    } else {
        None
    };
    let mut head = row().w_full().items_center().flex_wrap().gap(12.0);
    if let Some(w) = when {
        head = head.child(roles::SMALL.wrap(w, p.faint));
    }
    head.child(if compact {
        roles::COMPACT_SECTION.wrap(name, p.ink)
    } else {
        roles::SECTION.wrap(name, p.ink)
    })
}

fn quiet(s: &State, d: &Day) -> bool {
    d.date < s.check.today
        && d.check
        && d.meetings.is_empty()
        && d.created.is_empty()
        && d.done.is_empty()
        && d.memories.is_empty()
        && d.proposals == 0
        && d.decisions.is_empty()
        && !s.check.diary_read_error
        && s.check.errors.is_empty()
        && s.check.snooze_error.is_none()
        && matches!(s.check.totals.get(&d.date), Some((0, None | Some(0))))
        && summary(s, d).trim().is_empty()
}

fn quiet_groups<'a, 'b>(
    s: &'a State,
    entries: &'a [Day<'b>],
) -> impl Iterator<Item = &'a [Day<'b>]> {
    entries.chunk_by(move |a, b| a.date.pred_opt() == Some(b.date) && quiet(s, a) && quiet(s, b))
}

fn foldable(s: &State, group: &[Day]) -> bool {
    group.len() > 1 && !group.iter().any(|d| Some(d.date) == s.check.diary_selected)
}

fn entry(s: &State, _k: &Kit, d: &Day, _newest_check: bool, p: Palette) -> El {
    let mut out = col()
        .key(format!("diary-{}", d.date))
        .w_full()
        .gap(12.0)
        .child(day_head(d, s.check.today, p, s.app_w.get() < 600.0));
    let line = flat(&display_text(&summary(s, d), ""));
    if !line.is_empty() {
        let (short, more) = short_summary(&line);
        let key = part_key(d.date, Part::Summary);
        let on = s.check.open_parts.contains(&key);
        out = out.child(
            (if s.app_w.get() < 600.0 {
                roles::COMPACT_READ
            } else {
                roles::READ
            })
            .wrap(if on { line } else { short }, p.soft)
            .max_w(720.0),
        );
        if more {
            out = out.child(disclosure(
                key,
                if on { "Show less" } else { "Show more" },
                on,
                p,
            ));
        }
    } else if d.meetings.is_empty() {
        out = out.child(roles::SMALL.wrap("No meetings", p.soft));
    }
    let mut list = col().w_full();
    for m in &d.meetings {
        list = list.child(meeting_row(m, format!("diary-{}", d.date), p));
    }
    out = out.child(list);
    let mut counts = Vec::new();
    for (n, singular, plural) in [
        (d.created.len(), "task", "tasks"),
        (d.decisions.len(), "decision", "decisions"),
        (d.memories.len(), "memory accepted", "memories accepted"),
        (d.proposals, "memory proposal", "memory proposals"),
        (d.done.len(), "completed task", "completed tasks"),
        (usize::from(d.check), "check-in", "check-ins"),
    ] {
        if n > 0 {
            counts.push(format!("{n} {}", if n == 1 { singular } else { plural }));
        }
    }
    if !counts.is_empty() {
        let key = part_key(d.date, Part::Outcomes);
        let on = s.check.open_parts.contains(&key);
        out = out.child(disclosure(key, &counts.join(roles::DOT), on, p));
        if on {
            let mut detail = col()
                .w_full()
                .gap(8.0)
                .pl(8.0)
                .key(format!("diary-outcomes-{}", d.date));
            if !d.created.is_empty() {
                detail = detail
                    .child(roles::GROUP.wrap("Tasks from this day", p.soft))
                    .child(task_rows(&d.created, true, d.date, p));
            }
            if !d.decisions.is_empty() {
                detail = detail.child(roles::GROUP.wrap("Decisions", p.soft));
                for (n, (id, text)) in d.decisions.iter().enumerate() {
                    let id = id.clone();
                    let origin = format!("diary-{}", d.date);
                    detail = detail.child(
                        pressable(roles::SMALL.wrap(text, p.ink).py(6.0).w_full())
                            .key(format!("diary-decision-{}-{n}", d.date))
                            .label("Open decision in Meeting summary")
                            .hover(p.chip)
                            .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                                s.open_check_citation(&id, origin.clone(), tx)
                            }),
                    );
                }
            }
            if !d.memories.is_empty() || d.proposals > 0 {
                detail = detail
                    .child(roles::GROUP.wrap("Memory accepted and currently pending", p.soft))
                    .child(memory_rows(d, p));
            }
            if !d.done.is_empty() {
                detail = detail
                    .child(roles::GROUP.wrap("Completed", p.soft))
                    .child(task_rows(&d.done, false, d.date, p));
            }
            if d.check {
                detail = detail.child(check::day_line(s, d.date, p));
            }
            out = out.child(detail);
        }
    }
    out
}

fn disclosure(key: String, words: &str, open: bool, p: Palette) -> El {
    let toggle = key.clone();
    pressable(
        row()
            .w_full()
            .items_center()
            .gap(8.0)
            .child(chevron(open, p))
            .child(roles::META.wrap(words, p.soft).grow(1.0).min_w(0.0)),
    )
    .key(format!("diary-fold-{key}"))
    .label(words)
    .expanded(open)
    .py(8.0)
    .radius(crate::ui::kit::tokens::corner(6.0))
    .hover(p.chip)
    .on_key({
        let toggle = toggle.clone();
        move |s: &mut State, event: &KeyEvent, _| {
            if event.key == Key::Enter {
                if !s.check.open_parts.remove(&toggle) {
                    s.check.open_parts.insert(toggle.clone());
                }
                return true;
            }
            false
        }
    })
    .on_press(move |s: &mut State| {
        if !s.check.open_parts.remove(&toggle) {
            s.check.open_parts.insert(toggle.clone());
        }
    })
}

// ---- the page ------------------------------------------------------------------------------

fn month_start(date: NaiveDate) -> NaiveDate {
    date.with_day(1).unwrap_or(date)
}

fn calendar(s: &State, p: Palette) -> El {
    use super::widgets::{ButtonRole, button};
    let selected = s.check.diary_selected.unwrap_or(s.check.today);
    let cursor = s.check.diary_cursor.unwrap_or(selected);
    let month = month_start(s.check.diary_month.unwrap_or(selected));
    let mut out = col()
        .w_full()
        .gap(8.0)
        .key("diary-calendar")
        .role("group")
        .label("Calendar. Dots mark days with meetings");
    out = out.child(
        row()
            .w_full()
            .items_center()
            .justify_between()
            .child(roles::GROUP.wrap(month.format("%B %Y").to_string(), p.ink))
            .child(
                row()
                    .gap(2.0)
                    .child(
                        button("\u{2039}", "diary-month-prev", ButtonRole::Ghost, p)
                            .label("Previous month")
                            .on_press(move |s: &mut State| {
                                s.check.diary_month = month.checked_sub_months(Months::new(1))
                            }),
                    )
                    .child(
                        button("\u{203a}", "diary-month-next", ButtonRole::Ghost, p)
                            .label("Next month")
                            .on_press(move |s: &mut State| {
                                s.check.diary_month = month.checked_add_months(Months::new(1))
                            }),
                    ),
            ),
    );
    let mut weekdays = row().w_full();
    for day in ["M", "T", "W", "T", "F", "S", "S"] {
        weekdays = weekdays.child(
            col()
                .grow(1.0)
                .items_center()
                .child(roles::META.wrap(day, p.faint)),
        );
    }
    out = out.child(weekdays);
    let meeting_days: BTreeSet<_> = s
        .meetings
        .iter()
        .filter_map(|m| m.started.map(|t| t.date_naive()))
        .collect();
    let mut grid = col()
        .w_full()
        .gap(8.0)
        .key(format!(
            "diary-calendar-grid-{}",
            s.check.diary_calendar_epoch
        ))
        .focusable(true)
        .role("group")
        .label(format!(
            "Calendar, {}. Arrow keys move by day or week. Enter selects. Escape returns to Diary.",
            cursor.format("%A %-d %B %Y")
        ))
        .on_key(calendar_key)
        .focus_return("check-top");
    let offset = month.weekday().num_days_from_monday() as i64;
    for week in 0..6 {
        let mut line = row().w_full();
        let mut any = false;
        for weekday in 0..7 {
            let date = month + Duration::days(week * 7 + weekday - offset);
            let cell = if date.month() == month.month() {
                any = true;
                let dot = meeting_days.contains(&date);
                let action = pressable(
                    col()
                        .w_full()
                        .items_center()
                        .py(4.0)
                        .child(roles::META.wrap(
                            date.day().to_string(),
                            if selected == date { p.bg } else { p.ink },
                        ))
                        .child(el().size(3.0, 3.0).radius(2.0).fill(if dot {
                            if selected == date { p.bg } else { p.faint }
                        } else {
                            rune::Color::TRANSPARENT
                        })),
                )
                .key(format!("diary-date-{date}"))
                .label(format!(
                    "{}{}",
                    date.format("%A %-d %B %Y"),
                    if dot { ", meetings" } else { ", no meetings" }
                ))
                .focusable(false)
                .checked(selected == date)
                .radius(crate::ui::kit::tokens::corner(6.0))
                .hover(if selected == date { p.ink } else { p.chip })
                .on_press(move |s: &mut State| s.diary_jump(date));
                if selected == date {
                    action.fill(p.ink)
                } else if cursor == date {
                    action.border(1.0, p.soft)
                } else {
                    action
                }
            } else {
                el()
            };
            line = line.child(col().grow(1.0).min_w(0.0).child(cell));
        }
        if any {
            grid = grid.child(line);
        }
    }
    out.child(grid).child(
        row()
            .w_full()
            .justify_between()
            .items_center()
            .child(roles::META.wrap("\u{2022} Meetings", p.faint))
            .child(
                button("Today", "diary-today", ButtonRole::Ghost, p)
                    .on_press(|s: &mut State| s.diary_jump(s.check.today)),
            ),
    )
}

fn calendar_key(s: &mut State, e: &KeyEvent, tx: &mut Tx) -> bool {
    let delta = match e.key {
        Key::Enter => {
            s.diary_jump(
                s.check
                    .diary_cursor
                    .or(s.check.diary_selected)
                    .unwrap_or(s.check.today),
            );
            return true;
        }
        Key::Left => -1,
        Key::Right => 1,
        Key::Up => -7,
        Key::Down => 7,
        Key::Escape => {
            s.check.diary_calendar_epoch = !s.check.diary_calendar_epoch;
            tx.scroll_into_view("check-top");
            return true;
        }
        _ => return false,
    };
    let date = s
        .check
        .diary_cursor
        .or(s.check.diary_selected)
        .unwrap_or(s.check.today)
        + Duration::days(delta);
    s.check.diary_cursor = Some(date);
    s.check.diary_month = Some(month_start(date));
    tx.scroll_into_view(format!("diary-date-{date}"));
    true
}

impl State {
    /// Dates each meeting task was ticked, from the tick journal. Read when the Diary opens.
    /// Ticks from before the journal have no time, so they never show under Done.
    pub fn refresh_diary(&mut self) {
        let mut times: HashMap<String, _> = HashMap::new();
        let mut done_on = HashMap::new();
        for t in self.tasks.all.iter().filter(|t| t.done && !t.manual) {
            let stamps = times
                .entry(t.meeting_id.clone())
                .or_insert_with(|| self.store.tick_times(&t.meeting_id).unwrap_or_default());
            let original = self
                .meetings
                .iter()
                .find(|m| m.id == t.meeting_id)
                .and_then(|m| m.summary.todo.get(t.index))
                .map(|todo| todo.task.as_str());
            if let Some(at) = original.and_then(|o| stamps.get(o)) {
                done_on.insert(
                    (t.meeting_id.clone(), t.index),
                    at.with_timezone(&Local).date_naive(),
                );
            }
        }
        self.check.done_on = done_on;
    }

    pub(super) fn diary_task(&mut self, id: &str, stable: &str, index: usize) {
        let matches: Vec<_> = self
            .tasks
            .all
            .iter()
            .filter(|t| {
                t.meeting_id == id
                    && if stable.is_empty() {
                        t.index == index
                    } else {
                        core::diary::task_identity(t) == stable
                    }
            })
            .cloned()
            .collect();
        if matches.len() != 1 {
            self.check.notice =
                Some("Source unavailable. Open Tasks to browse current work.".into());
            return;
        }
        let t = matches.into_iter().next().unwrap();
        if !self.leave_panel() {
            self.check.notice =
                Some("Your task draft is kept. Save or cancel it in Tasks first.".into());
            return;
        }
        self.remember_diary();
        self.set_view(super::tasks::View::Tasks);
        if !self
            .tasks
            .items
            .iter()
            .any(|row| row.meeting_id == t.meeting_id && row.index == t.index)
        {
            self.tasks.items.push(t.clone());
            self.tasks.items_changed();
        }
        self.tasks.diary_filter = None;
        self.tasks.diary_label = None;
        self.open_task(&t.meeting_id, t.index);
    }

    /// The day picker: show enough days to reach it, then scroll to its entry.
    pub(super) fn diary_jump(&mut self, date: NaiveDate) {
        self.check.diary_selected = Some(date);
        self.check.diary_cursor = Some(date);
        self.check.diary_month = Some(month_start(date));
        let index = days(self).iter().position(|d| *d == date).unwrap_or(0);
        // Historical summaries are read only when their date is visited.
        if !self.check.day_summaries.contains_key(&date) {
            for &report_date in &self.check.dates {
                if report_date < date {
                    continue;
                }
                if let Ok(report) = core::load_check(report_date)
                    && report.content.day_summary_date == Some(date)
                {
                    self.check
                        .day_summaries
                        .insert(date, report.content.day_summary);
                    break;
                }
            }
        }
        self.check.picker_open = false;
        self.check.shown = self.check.shown.max(index + 1);
        self.pending_scroll = Some(super::PendingScroll {
            key: format!("diary-{date}"),
            center: false,
            left: 3,
        });
    }
}

fn attention(s: &State) -> Vec<core::diary::Attention> {
    core::diary::aggregate(
        if s.config.features.enabled(core::Feature::DailyCheck) {
            &s.check.diary_reports
        } else {
            &[]
        },
        if s.config.features.tasks {
            &s.tasks.all
        } else {
            &[]
        },
        &s.meetings,
        if s.config.features.memory {
            &s.memory.records
        } else {
            &[]
        },
        if s.config.features.memory {
            &s.memory.proposals
        } else {
            &[]
        },
        s.check.today,
    )
    .into_iter()
    .filter(|a| match a.route {
        core::diary::Route::Task { .. } => s.config.features.tasks,
        core::diary::Route::Memory(_) | core::diary::Route::Proposal(_) => s.config.features.memory,
        core::diary::Route::Review { date, ref finding } => {
            let source = s
                .check
                .diary_reports
                .iter()
                .find(|r| r.report.date == date)
                .and_then(|r| {
                    if let Some(index) = finding
                        .strip_prefix("v1:")
                        .and_then(|i| i.parse::<usize>().ok())
                    {
                        r.report.content.findings.get(index)
                    } else {
                        r.report.content.findings.iter().find(|f| f.id == *finding)
                    }
                });
            source.is_none_or(|f| {
                (s.config.features.tasks
                    || (f.action.is_none()
                        && !f.subject_refs.iter().any(|r| r.starts_with("task:"))))
                    && (s.config.features.memory
                        || !f
                            .subject_refs
                            .iter()
                            .any(|r| r.starts_with("memory:") || r.starts_with("proposal:")))
            })
        }
        _ => true,
    })
    .collect()
}

impl State {
    fn diary_memory_review(&mut self, day: Option<NaiveDate>) {
        if self.memory.editing || !self.leave_panel() {
            self.check.notice =
                Some("Your draft is kept. Save or cancel it before opening Memory Review.".into());
            return;
        }
        self.remember_diary();
        self.open_memory();
        self.memory.kind = None;
        self.memory.project = None;
        self.memory.meeting = None;
        self.memory.person = None;
        self.memory.search = rune::TextEdit::default();
        self.memory.tab = link_tab(&self.memory.proposals, day);
        self.memory.auto_tab = AutoTab::Diary(day);
        self.memory.tab_auto = true;
    }
    fn remember_diary(&mut self) {
        self.check.diary_return = Some(format!(
            "diary-{}",
            self.check
                .diary_selected
                .unwrap_or_else(|| days(self).first().copied().unwrap_or(self.check.today))
        ));
    }
    fn diary_route(&mut self, route: &core::diary::Route, tx: &mut Tx) {
        use core::diary::Route;
        if self.memory.editing {
            self.check.notice =
                Some("Your Memory draft is kept. Save or cancel it in Memory first.".into());
            return;
        }
        if !self.leave_panel() {
            self.check.notice =
                Some("Your task draft is kept. Save or cancel it in Tasks first.".into());
            return;
        }
        self.remember_diary();
        match route {
            Route::Task {
                meeting,
                stable,
                index,
            } => self.diary_task(meeting, stable, *index),
            Route::Memory(id) => {
                let Some(record) = self.memory.records.iter().find(|r| r.id == *id) else {
                    self.check.notice =
                        Some("Source unavailable. Open Memory to browse current claims.".into());
                    return;
                };
                let kind = record.record_type;
                self.open_memory();
                self.memory.tab = Tab::All;
                self.memory.kind = self.memory.kind.filter(|selected| *selected == kind);
                self.memory.scope = super::memory::Scope::Active;
                self.memory.project = None;
                self.memory.meeting = None;
                self.memory.search = rune::TextEdit::default();
                self.open_record(id);
            }
            Route::Proposal(id) => {
                let Some(proposal) = self
                    .memory
                    .proposals
                    .iter()
                    .find(|r| r.proposal.id == *id && r.status == ProposalStatus::Pending)
                else {
                    self.check.notice = Some(
                        "Source unavailable. Open Memory Review to browse current proposals."
                            .into(),
                    );
                    return;
                };
                let kind = proposal.proposal.record_type;
                let tab = proposal_tab(proposal);
                self.open_memory();
                self.memory.tab = tab;
                self.memory.kind = self.memory.kind.filter(|selected| *selected == kind);
                self.memory.project = None;
                self.memory.meeting = None;
                self.memory.search = rune::TextEdit::default();
                self.open_record(id);
            }
            Route::Meeting(id) => self.open_check_citation(
                id,
                self.check.diary_return.clone().unwrap_or_default(),
                tx,
            ),
            Route::Review { date, finding } => {
                self.open_report(*date);
                if self
                    .check
                    .report
                    .as_ref()
                    .is_some_and(|report| report.date == *date)
                {
                    self.open_finding(finding);
                } else {
                    self.check.report_open = false;
                    self.check.diary_review_open = true;
                    self.check.notice =
                        Some("Source unavailable. Review the remaining follow-ups.".into());
                }
            }
        }
    }
    fn diary_tasks_filter(&mut self, label: String, filter: core::diary::TaskSelection) {
        if !self.leave_panel() {
            self.check.notice =
                Some("Your task draft is kept. Save or cancel it in Tasks first.".into());
            return;
        }
        self.remember_diary();
        self.set_view(super::tasks::View::Tasks);
        self.tasks.items = self.tasks.all.clone();
        self.tasks.items_changed();
        self.tasks.done = core::DoneFilter::All;
        self.tasks.who = core::Who::Everyone;
        self.tasks.search = rune::TextEdit::default();
        self.tasks.collapsed.clear();
        self.tasks.grouping = core::TaskGrouping::Due;
        self.tasks.diary_filter = Some(filter);
        self.tasks.diary_label = Some(label);
        self.tasks.cancel_hidden_rename();
    }
    pub(super) fn diary_return(&mut self) {
        if self.memory.editing {
            self.memory.notice = Some("Save or cancel your Memory draft before returning.".into());
            return;
        }
        if !self.leave_panel() {
            return;
        }
        let key = self.check.diary_return.take();
        self.go_home();
        self.check_open = true;
        self.check.report_open = false;
        self.check.refresh();
        self.pending_scroll = key.map(|key| super::PendingScroll {
            key,
            center: false,
            left: 3,
        });
    }
}

pub(super) fn return_link(s: &State, p: Palette) -> El {
    if s.check.diary_return.is_none() {
        return el();
    }
    link("\u{2039} Back to Diary", p)
        .key("diary-return")
        .px(16.0)
        .py(8.0)
        .on_press(|s: &mut State| s.diary_return())
}

/// Whether a follow-up row shows saved names or model-written evidence.
#[derive(Clone, Copy)]
enum SourceText {
    Saved,
    Evidence,
}

fn attention_text_kind(route: &core::diary::Route) -> SourceText {
    if matches!(route, core::diary::Route::Task { .. }) {
        SourceText::Saved
    } else {
        SourceText::Evidence
    }
}

fn source_row(
    title: &str,
    context: &str,
    kind: SourceText,
    route: core::diary::Route,
    key: String,
    p: Palette,
) -> El {
    let icon = if matches!(
        route,
        core::diary::Route::Memory(_) | core::diary::Route::Proposal(_)
    ) {
        &super::icons::MEMORY
    } else {
        &super::icons::TASKS
    };
    let title = match kind {
        SourceText::Saved => saved_line(title, "Review this follow-up"),
        SourceText::Evidence => flat(&display_text(title, "Review this follow-up")),
    };
    let context = match kind {
        SourceText::Saved => flat(&saved_text(context, "Open source for details")),
        SourceText::Evidence => flat(&display_text(context, "Open source for details")),
    };
    pressable(
        row()
            .w_full()
            .gap(10.0)
            .items_start()
            .child(super::icons::draw(icon, 18.0, p.faint).mt(2.0))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(roles::META_GAP)
                    .child(roles::CONTROL.wrap(title.as_str(), p.ink).w_full())
                    .child(roles::META.wrap(context, p.faint).w_full()),
            )
            .child(roles::META.wrap("\u{203a}", p.faint)),
    )
    .key(key)
    .label(title)
    .py(10.0)
    .radius(crate::ui::kit::tokens::corner(6.0))
    .hover(p.chip)
    .on_key({
        let route = route.clone();
        move |s: &mut State, event: &KeyEvent, tx| {
            if event.key == Key::Enter {
                s.diary_route(&route, tx);
                return true;
            }
            false
        }
    })
    .on_press(move |s: &mut State, tx: &mut rune::Tx| s.diary_route(&route, tx))
}
fn rail_heading(name: &str, count: usize, action: El, p: Palette) -> El {
    col()
        .w_full()
        .gap(12.0)
        .mt(24.0)
        .child(super::widgets::hairline(p))
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(8.0)
                .mt(8.0)
                .child(roles::GROUP.wrap(format!("{name} ({count})"), p.ink))
                .child(action),
        )
}
fn rail(s: &State, followups: &[core::diary::Attention], p: Palette) -> El {
    let mut claimed: BTreeSet<_> = followups.iter().map(|a| a.route.key()).collect();
    let pad = if s.app_w.get() >= 1100.0 {
        super::ask::FADE_CLEAR
    } else {
        24.0
    };
    let mut out = col().w_full().pb(pad).child(calendar(s, p));
    if s.config.features.memory && s.memory.refresh_pending {
        out = out.child(
            roles::META
                .wrap("Loading Memory follow-ups...", p.faint)
                .role("status")
                .py(8.0),
        );
    } else if s.config.features.memory && s.memory.refresh_error.is_some() {
        out = out
            .child(
                roles::SMALL
                    .wrap("Could not load Memory follow-ups", p.warn)
                    .role("alert")
                    .py(8.0),
            )
            .child(
                super::widgets::action("Retry Memory", p)
                    .key("diary-memory-retry")
                    .on_press(|s: &mut State| s.refresh_memory(true)),
            );
    }
    if s.check.diary_read_error {
        out = out
            .child(
                roles::SMALL
                    .wrap("Could not load follow-ups", p.warn)
                    .role("alert")
                    .mt(16.0),
            )
            .child(
                super::widgets::action("Retry", p)
                    .key("diary-retry")
                    .on_press(|s: &mut State| s.check.refresh()),
            );
    }
    if !followups.is_empty() {
        let keys: BTreeSet<_> = followups
            .iter()
            .filter(|a| matches!(a.route, core::diary::Route::Task { .. }))
            .map(|a| a.route.key())
            .collect();
        let mixed = followups
            .iter()
            .any(|a| !matches!(a.route, core::diary::Route::Task { .. }));
        out = out.child(rail_heading(
            "Needs you",
            followups.len(),
            link("See all", p)
                .key("diary-needs-all")
                .on_press(move |s: &mut State| {
                    if mixed {
                        s.check.diary_review_open = true;
                    } else {
                        s.diary_tasks_filter(
                            "Needs you".into(),
                            core::diary::TaskSelection::Needs(keys.clone()),
                        );
                    }
                }),
            p,
        ));
        for (i, a) in followups.iter().take(5).enumerate() {
            out = out.child(source_row(
                &a.title,
                &format!("{}{}{}", a.reason.text(), roles::DOT, a.context),
                attention_text_kind(&a.route),
                a.route.clone(),
                format!("diary-needs-{i}"),
                p,
            ));
        }
    }
    if s.config.features.tasks {
        for waiting in [false, true] {
            let selection = if waiting {
                core::diary::TaskSelection::Waiting {
                    exclude: claimed.clone(),
                }
            } else {
                core::diary::TaskSelection::Due {
                    start: s.check.today,
                    end: core::diary::week_end(s.check.today),
                    exclude: claimed.clone(),
                }
            };
            let tasks = core::diary::rail_tasks(&s.tasks.all, &selection, &mut claimed);
            if tasks.is_empty() {
                continue;
            }
            let title = if waiting {
                "Waiting on others"
            } else {
                "Due this week"
            };
            let label = if waiting {
                title.into()
            } else {
                format!(
                    "Due this week, {} to {}",
                    s.check.today.format("%-d %b"),
                    core::diary::week_end(s.check.today).format("%-d %b")
                )
            };
            out = out.child(rail_heading(
                title,
                tasks.len(),
                link("See all", p)
                    .key(if waiting {
                        "diary-waiting-all"
                    } else {
                        "diary-due-all"
                    })
                    .on_press(move |s: &mut State| {
                        s.diary_tasks_filter(label.clone(), selection.clone())
                    }),
                p,
            ));
            for (i, t) in tasks.into_iter().take(3).enumerate() {
                let context = if waiting {
                    t.waiting_label
                        .clone()
                        .or_else(|| t.waiting_on.as_ref().and_then(|w| w.text.clone()))
                        .unwrap_or_else(|| "Waiting for a task dependency".into())
                } else {
                    format!(
                        "{}{}You",
                        t.due_date.unwrap().format("%a %-d %b"),
                        roles::DOT
                    )
                };
                out = out.child(source_row(
                    super::tasks::shown_title(s, t),
                    &context,
                    SourceText::Saved,
                    core::diary::task_route(t),
                    format!("diary-{}-{i}", if waiting { "waiting" } else { "due" }),
                    p,
                ));
            }
        }
    }
    if s.config.features.memory {
        let proposals: Vec<_> = s
            .memory
            .proposals
            .iter()
            .filter(|p| p.status == ProposalStatus::Pending)
            .filter(|p| claimed.insert(core::diary::Route::Proposal(p.proposal.id.clone()).key()))
            .collect();
        if !proposals.is_empty() {
            out = out.child(rail_heading(
                "Memory proposals",
                proposals.len(),
                link("Open Memory", p)
                    .key("diary-memory-all")
                    .on_press(|s: &mut State| {
                        s.diary_memory_review(None);
                    }),
                p,
            ));
            for (i, proposal) in proposals.into_iter().take(2).enumerate() {
                out = out.child(source_row(
                    &proposal.proposal.text,
                    "Currently pending review",
                    SourceText::Evidence,
                    core::diary::Route::Proposal(proposal.proposal.id.clone()),
                    format!("diary-proposal-{i}"),
                    p,
                ));
            }
        }
    }
    out
}

/// The real app shell owns navigation and the top-right New meeting button.
pub fn feed(s: &State, k: &Kit, p: Palette, narrow: bool, _layer: &mut Vec<El>) -> El {
    let all = days(s);
    let followups = attention(s);
    let mut timeline = col()
        .w_full()
        .pb(super::ask::FADE_CLEAR)
        .key("diary-timeline");
    if s.check.diary_review_open {
        timeline = timeline
            .child(roles::SECTION.wrap(format!("Follow-ups ({})", followups.len()), p.ink))
            .child(
                super::widgets::action("Back to days", p)
                    .key("diary-review-close")
                    .on_press(|s: &mut State| s.check.diary_review_open = false),
            );
        for (i, a) in followups.iter().enumerate() {
            timeline = timeline.child(source_row(
                &a.title,
                &format!("{}{}{}", a.reason.text(), roles::DOT, a.context),
                attention_text_kind(&a.route),
                a.route.clone(),
                format!("diary-review-{i}"),
                p,
            ));
        }
    } else {
        if all.is_empty() && s.meetings.is_empty() && s.check_open {
            timeline = timeline
                .child(roles::SECTION.wrap("No meetings yet", p.ink).mt(24.0))
                .child(roles::SMALL.wrap("Record a meeting to begin your Diary.", p.soft))
                .child(
                    super::widgets::button(
                        "New note",
                        "diary-new-meeting",
                        super::widgets::ButtonRole::Primary,
                        p,
                    )
                    .button_disabled(super::hex::start_blocked(s).is_some())
                    .on_press(|s: &mut State| s.new_meeting())
                    .mt(12.0),
                );
        }
        let newest_check = s.check.report.as_ref().map(|r| r.date);
        let entries: Vec<_> = all
            .iter()
            .take(s.check.shown)
            .map(|&date| day(s, date))
            .collect();
        let mut margin = 24.0;
        for group in quiet_groups(s, &entries) {
            if foldable(s, group) {
                let newest = group[0].date;
                let oldest = group[group.len() - 1].date;
                let key = format!("quiet-{newest}");
                let open = s.check.open_parts.contains(&key);
                let label = format!(
                    "{} to {} · {} check-ins",
                    oldest.format("%b %-d, %Y"),
                    newest.format("%b %-d, %Y"),
                    group.len()
                );
                timeline = timeline.child(disclosure(key, &label, open, p).mt(margin));
                margin = roles::SECTION_TOP + 8.0;
                if !open {
                    continue;
                }
            }
            for d in group {
                timeline =
                    timeline.child(entry(s, k, d, newest_check == Some(d.date), p).mt(margin));
                margin = roles::SECTION_TOP + 8.0;
            }
        }
        let undated: Vec<_> = s.meetings.iter().filter(|m| m.started.is_none()).collect();
        if !undated.is_empty() {
            let mut group = col()
                .w_full()
                .key("diary-undated")
                .mt(roles::SECTION_TOP)
                .child(roles::SECTION.wrap("Date unknown", p.ink));
            for meeting in undated {
                group = group.child(meeting_row(meeting, "diary-undated".into(), p));
            }
            timeline = timeline.child(group);
        }
        if all.len() > s.check.shown {
            timeline = timeline.child(
                link("Browse earlier days", p)
                    .key("diary-more")
                    .mt(roles::SECTION_TOP)
                    .on_press(|s: &mut State| s.check.shown += PAGE),
            );
        }
    }
    let embedded = s.page() == super::nav::Page::Home;
    let mut page = col().key("diary-feed").w_full();
    if !embedded {
        page = page
            .grow(1.0)
            .min_w(0.0)
            .min_h(0.0)
            .w_full()
            .max_w(1536.0)
            .px(if narrow { 16.0 } else { 40.0 })
            .pt(if narrow { 8.0 } else { 18.0 })
            .child(
                text_title("Diary", if narrow { 26.0 } else { 30.0 }, p)
                    .key("check-top")
                    .focusable(true),
            );
    }
    if s.config.features.memory {
        page = page.child(super::memory::refresh_status(&s.memory, p));
    }
    if !embedded && s.app_w.get() >= 1100.0 {
        page.child(
            row()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .items_start()
                .gap(48.0)
                .child(super::widgets::scroll(timeline, "check-scroll").h_full())
                .child(
                    col().w(320.0).h_full().min_h(0.0).pt(24.0).child(
                        super::widgets::scroll(rail(s, &followups, p), "diary-rail-scroll")
                            .focusable(true)
                            .role("region")
                            .label("This week and follow-ups")
                            .on_key(rail_key),
                    ),
                ),
        )
    } else {
        let open = s.check.diary_week_open;
        let week_label = if s.check.diary_read_error
            || (s.config.features.memory && s.memory.refresh_error.is_some())
        {
            format!("This week{}Could not load follow-ups", roles::DOT)
        } else if s.config.features.memory && s.memory.refresh_pending {
            format!("This week{}Loading follow-ups", roles::DOT)
        } else {
            format!("This week{}{} need attention", roles::DOT, followups.len())
        };
        let toggle = pressable(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(chevron(open, p))
                .child(
                    roles::CONTROL
                        .wrap(week_label.clone(), p.soft)
                        .grow(1.0)
                        .min_w(0.0),
                ),
        )
        .key("diary-week-toggle")
        .label(week_label)
        .expanded(open)
        .py(12.0)
        .radius(crate::ui::kit::tokens::corner(6.0))
        .hover(p.chip)
        .on_key(|s: &mut State, event: &KeyEvent, _| {
            if event.key == Key::Enter {
                s.check.diary_week_open = !s.check.diary_week_open;
                return true;
            }
            false
        })
        .on_press(|s: &mut State| s.check.diary_week_open = !s.check.diary_week_open);
        let days = col()
            .w_full()
            .child(toggle)
            .children(open.then(|| rail(s, &followups, p).focus_return("diary-week-toggle")))
            .child(timeline);
        if embedded {
            page.child(days)
        } else {
            page.child(super::widgets::scroll(days, "check-scroll"))
        }
    }
}
fn rail_key(_s: &mut State, event: &KeyEvent, tx: &mut Tx) -> bool {
    match event.key {
        Key::PageDown | Key::Down => tx.scroll_page("diary-rail-scroll", 1),
        Key::PageUp | Key::Up => tx.scroll_page("diary-rail-scroll", -1),
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiet_ranges_stop_at_gaps_content_and_today_and_reveal_selection() {
        let _scoped = crate::test_paths::scoped();
        let mut s = State::new();
        s.config.features.daily_check = true;
        let today = s.check.today;
        s.check.dates = [0, 1, 2, 4].map(|n| today - Duration::days(n)).to_vec();
        for &date in &s.check.dates {
            s.check.totals.insert(date, (0, None));
        }
        s.check.diary_selected = None;
        let entries: Vec<_> = s.check.dates.iter().map(|&date| day(&s, date)).collect();
        assert_eq!(
            quiet_groups(&s, &entries)
                .map(|g| g.len())
                .collect::<Vec<_>>(),
            [1, 2, 1]
        );
        assert!(foldable(&s, &entries[1..3]));
        drop(entries);
        let linked = s.check.dates[2];
        s.check.diary_selected = Some(linked);
        assert!(!foldable(&s, &[day(&s, s.check.dates[1]), day(&s, linked)]));
        s.check
            .day_summaries
            .insert(linked, "Plan the launch".into());
        assert!(!quiet(&s, &day(&s, linked)));
    }

    #[test]
    fn future_recording_does_not_lead_the_diary() {
        let _scoped = crate::test_paths::scoped();
        let mut s = State::new();
        let future = chrono::Local::now() + Duration::days(2);
        s.check.today = future.date_naive().pred_opt().unwrap();
        s.check.diary_selected = None;
        s.meetings = vec![crate::ui::perf_meeting(
            "1800002000000-2".into(),
            "Practice meeting".into(),
            future,
            Default::default(),
        )];
        assert_eq!(days(&s).first(), Some(&s.check.today));
    }

    #[test]
    fn diary_conflicts_only() {
        let date = local_day(&super::super::memory::sample_proposal().created_at).unwrap();
        let fold = format!("diary-fold-{date}:outcomes");
        let link = format!("diary-proposals-{date}");
        check_proposal_route("diary_conflicts_only", false, &[&fold, &link]);
    }

    #[test]
    fn diary_mixed_queue() {
        check_proposal_route("diary_mixed_queue", true, &["diary-memory-all"]);
    }

    #[test]
    fn diary_supersede() {
        check_proposal_route("diary_supersede", false, &["diary-proposal-0"]);
    }

    fn check_proposal_route(name: &str, mixed: bool, links: &[&str]) {
        use crate::ui::{self, isolated_process, memory::sample_proposal, theme};
        use rune::{Env, Runtime, text::TextSystem};
        use sidenote::core::memory::{MemoryFile, MigrationInfo, ProposalOp};
        use std::fs;

        let name = format!("ui::diary::tests::{name}");
        if isolated_process::run("SIDENOTE_DIARY_PROPOSAL_TEST", &name, |root| {
            let mut conflict = sample_proposal();
            conflict.proposal.id = "conflict".into();
            conflict.proposal.op = ProposalOp::Supersede;
            let accepted_at = conflict.created_at.clone();
            let mut proposals = vec![conflict];
            proposals.extend(mixed.then(sample_proposal));
            let file = MemoryFile {
                proposals,
                migration: Some(MigrationInfo {
                    version: 1,
                    source_path: "synthetic".into(),
                    fingerprint: "fixture".into(),
                    accepted_at,
                }),
                ..Default::default()
            };
            fs::create_dir_all(root.join("memory")).unwrap();
            fs::write(
                root.join("memory/records.json"),
                serde_json::to_vec(&file).unwrap(),
            )
            .unwrap();
        }) {
            return;
        }

        let mut state = State::new_in(Some(core::StateStore::new(core::state_dir())), false);
        state.config.features.memory = true;
        state.config.features.daily_check = true;
        state.app_w.set(1320.0);
        ui::scene_sidebar(&mut state, true);
        let mut rt = Runtime::with_text(
            state,
            ui::view,
            (1320.0, 900.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.on_key = Some(ui::on_key);
        rt.poll = Some(ui::poll);
        rt.update(|s, _| s.open_check());
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        ui::memory::wait_for_workers(&mut rt);
        for key in links.iter().copied() {
            rt.update(|_, tx| tx.focus(key, true));
            rt.frame(0.0);
            rt.key(Key::Text(" ".into()).into());
            ui::memory::wait_for_workers(&mut rt);
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
        }
        let (tab, id, expected) = if mixed {
            (Tab::Review, "sample", vec!["conflict", "sample"])
        } else {
            (Tab::Conflicts, "conflict", vec!["conflict"])
        };
        assert!(rt.state.on_memory());
        assert_eq!(rt.state.memory.tab, tab);
        assert!(rt.find(&format!("mprop-{id}")).is_some());
        assert_eq!(rt.state.memory.shown_ids(), expected);
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn diary_memory_routes_reveal_targets_without_overwriting_saved_type() {
        use sidenote::core::{UiPrefs, diary::Route, memory::RecordType};
        let root = tempfile::tempdir().unwrap();
        let prefs = UiPrefs {
            memory_kind: Some(RecordType::Decision),
            ..UiPrefs::default()
        };
        prefs.save(root.path()).unwrap();
        let mut state = State::new();
        state.store.root = root.path().into();
        state.config.features.memory = true;
        state.memory.migrated = true;
        let mut proposal = super::super::memory::sample_proposal();
        proposal.proposal.record_type = RecordType::Person;
        state.memory.proposals = vec![proposal];
        state.memory.records = vec![serde_json::from_value(serde_json::json!({
            "id": "person-record", "type": "person", "text": "Synthetic person", "sources": [],
            "status": "active", "basis": "source_supported", "updated_at": "2026-11-01T00:00:00Z",
            "source_fingerprint": "synthetic"
        })).unwrap()];

        state.diary_memory_review(None);
        assert!(state.on_memory());
        assert_eq!(state.memory.kind, None);
        assert_eq!(state.memory.shown_ids(), ["sample"]);
        state.set_memory_view(Tab::All);
        assert_eq!(state.memory.tab, Tab::All);
        assert_eq!(state.memory.kind, None);
        let mut reopened = State::new();
        reopened.store.root = root.path().into();
        reopened.config.features.memory = true;
        reopened.open_memory();
        assert_eq!(reopened.memory.tab, Tab::Accepted);
        assert_eq!(reopened.memory.kind, Some(RecordType::Decision));
        for (route, id) in [
            (Route::Memory("person-record".into()), "person-record"),
            (Route::Proposal("sample".into()), "sample"),
        ] {
            state.memory.kind = Some(RecordType::Decision);
            state.diary_route(&route, &mut Tx::default());
            assert_eq!(state.memory.kind, None);
            assert_eq!(state.memory.shown_ids(), [id]);
            assert_eq!(state.memory.cursor.as_deref(), Some(id));
            assert!(state.memory.panel_target().is_some());
        }
        state.memory.kind = Some(RecordType::Person);
        state.diary_route(&Route::Proposal("sample".into()), &mut Tx::default());
        assert_eq!(state.memory.kind, Some(RecordType::Person));
        assert_eq!(
            UiPrefs::load(root.path()).memory_kind,
            Some(RecordType::Decision)
        );
    }

    #[test]
    fn display_copy_and_summary_boundaries() {
        assert_eq!(
            display_text("Decision DEC-12 at revision: abcdef12", "Review the update"),
            "Review the update"
        );
        assert_eq!(display_text("Paper workshop", ""), "Paper workshop");
        assert_eq!(display_text("Two\u{2014}parts", ""), "Two, parts");
        assert_eq!(
            short_summary("One. Two. Three."),
            ("One. Two.".into(), true)
        );
        assert_eq!(short_summary("Short"), ("Short".into(), false));
        assert_eq!(
            month_start(NaiveDate::from_ymd_opt(2027, 1, 31).unwrap())
                .checked_sub_months(Months::new(1))
                .unwrap()
                .to_string(),
            "2026-12-01"
        );
    }

    #[test]
    fn diary_notice_keeps_scroll_position() {
        use crate::ui::{theme, widgets};
        use rune::{Env, Runtime, text::TextSystem};

        let mut state = State::new();
        state.go_home();
        state.sidebar_open.set(true);
        state.config.features.daily_check = true;
        state.config.features.memory = true;
        state.check_open = true;
        state.check.report_open = false;
        state.check.shown = 20;
        let base = Local::now();
        state.check.today = base.date_naive();
        state.check.diary_selected = None;
        state.meetings = (0_i64..18)
            .map(|i| {
                crate::ui::perf_meeting(
                    format!("1800000000{i:03}-1"),
                    format!("Harbor review {i}"),
                    base - Duration::days(i),
                    Default::default(),
                )
            })
            .collect();
        state.app_w.set(1320.0);
        let mut rt = Runtime::with_text(
            state,
            crate::ui::view,
            (1320.0, 720.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        let settle = |rt: &mut Runtime<State>| {
            for _ in 0..4 {
                rt.frame(0.2);
            }
            rt.settle_all();
            rt.frame(0.0);
        };
        settle(&mut rt);

        rt.update(|_, tx| tx.scroll_to_instant("check-scroll", 0.0, 240.0));
        settle(&mut rt);
        let scrolled = rt.scroll_offset_f64("check-scroll").unwrap().1;
        assert!(scrolled > 0.0, "diary page did not scroll");

        rt.update(|s, _| s.notice = Some("Synthetic diary notice.".into()));
        settle(&mut rt);
        assert!(
            rt.elements()
                .iter()
                .any(|e| !e.exiting && e.key.as_deref() == Some(widgets::PAGE_NOTICES))
        );
        assert_eq!(
            rt.scroll_offset_f64("check-scroll").unwrap().1,
            scrolled,
            "showing a notice reset diary scroll"
        );

        let (x, y) = rt.find("notice-dismiss").expect("notice-dismiss");
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle(&mut rt);
        assert!(rt.state.notice.is_none());
        assert!(
            !rt.elements()
                .iter()
                .any(|e| !e.exiting && e.key.as_deref() == Some(widgets::PAGE_NOTICES))
        );
        assert_eq!(
            rt.scroll_offset_f64("check-scroll").unwrap().1,
            scrolled,
            "dismissing a notice reset diary scroll"
        );
    }

    #[test]
    fn diary_needs_you_flattens_line_breaks_in_text_and_labels() {
        let _scoped = crate::test_paths::scoped();
        let mut state = State::new();
        state.config.features.tasks = true;
        state.config.features.daily_check = true;
        state.config.features.memory = true;
        state.app_w.set(1320.0);
        state.open_check();
        let today = NaiveDate::from_ymd_opt(2026, 11, 10).unwrap();
        let tomorrow = today.succ_opt().unwrap();
        state.check.today = today;
        let cases = [
            ("lf", "Pack\nthe\nblue\nbox\ntoday"),
            ("crlf", "Pack\r\nthe\r\nblue\r\nbox\r\ntoday"),
        ];
        state.tasks.all = cases
            .iter()
            .map(|&(id, raw)| TaskItem {
                meeting_id: format!("synthetic-{id}"),
                meeting_title: "Synthetic meeting".into(),
                meeting_date: Some(today),
                meeting_rank: 0,
                index: 0,
                task: raw.into(),
                stable_id: format!("task-{id}"),
                title: raw.into(),
                description: String::new(),
                status: Default::default(),
                waiting_on: None,
                waiting_label: None,
                subtasks: Vec::new(),
                team: String::new(),
                owner: Some("You".into()),
                due: Some("tomorrow".into()),
                due_date: Some(tomorrow),
                due_default: false,
                stamp: None,
                project: core::UNSORTED.into(),
                area_id: None,
                mine: Some(true),
                done: false,
                edited: false,
                manual: false,
            })
            .collect();
        let mut rt = rune::Runtime::with_text(
            state,
            crate::ui::view,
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
        for i in 0..cases.len() {
            let key = format!("diary-needs-{i}");
            let row = elements
                .iter()
                .find(|e| e.key.as_deref() == Some(key.as_str()))
                .unwrap_or_else(|| panic!("missing {key}"));
            assert_eq!(
                row.label.as_deref(),
                Some("Pack the blue box today"),
                "{key}"
            );
            let shown = elements
                .iter()
                .find(|e| {
                    e.path.starts_with(&row.path)
                        && e.text.as_deref() == Some("Pack the blue box today")
                })
                .unwrap_or_else(|| panic!("missing flattened text in {key}"));
            assert!(
                shown.rect[3] <= roles::CONTROL.lh + 1.0,
                "{key}: {:?}",
                shown.rect
            );
        }
        for (saved, (_, raw)) in rt.state.tasks.all.iter().zip(cases) {
            assert_eq!(saved.task, raw);
            assert_eq!(saved.title, raw);
        }
    }

    #[test]
    fn diary_needs_you_shows_saved_task_names_and_opens_task() {
        let _scoped = crate::test_paths::scoped();
        assert_eq!(
            saved_line("   ", "Review this follow-up"),
            "Review this follow-up"
        );
        assert_eq!(saved_line("", "Review this task"), "Review this task");
        assert_eq!(saved_text("   ", "Untitled meeting"), "Untitled meeting");
        assert_eq!(
            saved_line("Order D-20 \u{2014} urgent", "Review this follow-up"),
            "Order D-20 \u{2014} urgent"
        );

        let today = NaiveDate::from_ymd_opt(2026, 11, 10).unwrap();
        let tomorrow = today.succ_opt().unwrap();
        let batches: [&[&str]; 2] = [
            &[
                "Ring the courier on 9876543210",
                "Finish the record-keeping form",
                "Send Maya the task-list",
            ],
            &[
                "Book the memory-foam mattress",
                "Order D-20 bulbs",
                "Ring the courier on Monday",
            ],
        ];
        for (batch_idx, names) in batches.iter().enumerate() {
            let mut state = State::new();
            state.go_home();
            state.config.features.tasks = true;
            state.config.features.daily_check = true;
            state.config.features.memory = true;
            state.check_open = true;
            state.check.report_open = false;
            state.check.shown = PAGE;
            state.check.today = today;
            state.app_w.set(1320.0);
            state.tasks.all = names
                .iter()
                .enumerate()
                .map(|(i, &name)| TaskItem {
                    meeting_id: format!("synthetic-{batch_idx}-{i:02}"),
                    meeting_title: "Northwind sync".into(),
                    meeting_date: Some(today),
                    meeting_rank: 0,
                    index: 0,
                    task: name.into(),
                    stable_id: format!("task-{batch_idx}-{i:02}"),
                    title: name.into(),
                    description: String::new(),
                    status: Default::default(),
                    waiting_on: None,
                    waiting_label: None,
                    subtasks: Vec::new(),
                    team: String::new(),
                    owner: Some("You".into()),
                    due: Some("tomorrow".into()),
                    due_date: Some(tomorrow),
                    due_default: false,
                    stamp: None,
                    project: core::UNSORTED.into(),
                    area_id: None,
                    mine: Some(true),
                    done: false,
                    edited: false,
                    manual: false,
                })
                .collect();
            let mut rt = rune::Runtime::with_text(
                state,
                crate::ui::view,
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
            for (i, &name) in names.iter().enumerate() {
                let key = format!("diary-needs-{i}");
                let row = elements
                    .iter()
                    .find(|e| !e.exiting && e.key.as_deref() == Some(key.as_str()))
                    .unwrap_or_else(|| panic!("missing {key} for {name}"));
                assert_eq!(row.label.as_deref(), Some(name), "{key}");
                let shown = elements
                    .iter()
                    .find(|e| {
                        !e.exiting
                            && e.path.starts_with(&row.path)
                            && e.text.as_deref() == Some(name)
                    })
                    .unwrap_or_else(|| panic!("missing saved name {name} in {key}"));
                assert!(
                    shown.rect[3] <= roles::CONTROL.lh + 1.0,
                    "{key}: {:?}",
                    shown.rect
                );
            }
            if batch_idx == 0 {
                let (x, y) = rt.find("diary-needs-0").expect("diary-needs-0");
                rt.pointer_move(x, y);
                rt.pointer_down(x, y);
                rt.pointer_up(x, y);
                rt.frame(0.0);
                rt.settle_all();
                rt.frame(0.0);
                assert_eq!(
                    rt.state.tasks.panel,
                    Some(crate::ui::tasks::Panel::Task(("synthetic-0-00".into(), 0)))
                );
                assert_eq!(
                    rt.state.tasks.edit_item.as_ref().map(|t| t.title.as_str()),
                    Some("Ring the courier on 9876543210")
                );
            }
        }
    }

    #[test]
    fn diary_shows_meeting_title_with_ten_digit_number() {
        let _scoped = crate::test_paths::scoped();
        let mut state = State::new();
        state.go_home();
        state.config.features.tasks = true;
        state.config.features.daily_check = true;
        state.config.features.memory = true;
        state.check_open = true;
        state.check.report_open = false;
        state.check.shown = PAGE;
        let now = Local::now();
        state.check.today = now.date_naive();
        state.check.diary_selected = None;
        state.app_w.set(1320.0);
        let title = "Call with Northwind on 9876543210";
        let mut meeting = crate::ui::perf_meeting(
            "synthetic-meeting-1".into(),
            title.into(),
            now,
            Default::default(),
        );
        meeting.diary_title = title.into();
        state.meetings = vec![meeting];
        let mut rt = rune::Runtime::with_text(
            state,
            crate::ui::view,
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
        let row = elements
            .iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some("diary-meeting-synthetic-meeting-1"))
            .expect("missing meeting row");
        assert_eq!(
            row.label.as_deref(),
            Some("Open the meeting: Call with Northwind on 9876543210")
        );
        assert!(elements.iter().any(|e| {
            !e.exiting && e.path.starts_with(&row.path) && e.text.as_deref() == Some(title)
        }));
    }

    #[test]
    fn diary_still_withholds_internal_ids_in_model_written_findings() {
        let _scoped = crate::test_paths::scoped();
        let today = NaiveDate::from_ymd_opt(2026, 11, 10).unwrap();
        let mut state = State::new();
        state.go_home();
        state.config.features.tasks = true;
        state.config.features.daily_check = true;
        state.config.features.memory = true;
        state.check_open = true;
        state.check.report_open = false;
        state.check.shown = PAGE;
        state.check.today = today;
        state.app_w.set(1320.0);
        state.memory.records = vec![
            serde_json::from_value(serde_json::json!({
                "id": "claim-internal",
                "type": "decision",
                "text": "Decision DEC-12 at revision: abcdef12",
                "sources": [],
                "status": "active",
                "basis": "source_supported",
                "updated_at": "2026-11-10T08:00:00Z",
                "source_fingerprint": "synthetic"
            }))
            .unwrap(),
        ];
        let memory_finding: core::daily_check::Finding =
            serde_json::from_value(serde_json::json!({
                "id": "finding-1",
                "kind": "missing_followup",
                "severity": "high",
                "title": "DEC-123 revision abcdef123456",
                "explanation": "Internal model evidence",
                "evidence": [],
                "subject_refs": ["memory:claim-internal"],
                "subject_keys": ["memory:claim-internal"],
                "evidence_keys": ["synthetic"],
                "material_state": "synthetic"
            }))
            .unwrap();
        let raw_finding: core::daily_check::Finding = serde_json::from_value(serde_json::json!({
            "id": "finding-2",
            "kind": "missing_followup",
            "severity": "high",
            "title": "DEC-123 revision abcdef123456",
            "explanation": "Internal model evidence",
            "evidence": [],
            "subject_refs": [],
            "subject_keys": [],
            "evidence_keys": ["synthetic"],
            "material_state": "synthetic"
        }))
        .unwrap();
        state.check.diary_reports = vec![core::diary::Report {
            report: core::daily_check::DailyCheck {
                schema_version: 2,
                date: today,
                runner: "Synthetic fixture".into(),
                prompt_bytes: 0,
                elapsed_seconds: 0.0,
                meeting_count: 0,
                task_count: 0,
                kb: core::daily_check::KbSnapshot {
                    revision: "synthetic".into(),
                    captured_at: String::new(),
                    path: Default::default(),
                    stale: false,
                },
                warnings: Vec::new(),
                memory_updated: false,
                content: core::daily_check::CheckContent {
                    findings: vec![memory_finding, raw_finding],
                    ..Default::default()
                },
            },
            open: BTreeSet::from([0, 1]),
        }];
        let mut rt = rune::Runtime::with_text(
            state,
            crate::ui::view,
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
        let claim_row = elements
            .iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some("diary-needs-0"))
            .expect("missing claim finding row");
        assert_eq!(claim_row.label.as_deref(), Some("Review this follow-up"));
        assert!(elements.iter().any(|e| {
            !e.exiting
                && e.path.starts_with(&claim_row.path)
                && e.text.as_deref() == Some("Review this follow-up")
        }));
        let raw_row = elements
            .iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some("diary-needs-1"))
            .expect("missing standalone finding row");
        assert_eq!(raw_row.label.as_deref(), Some("Review a follow-up"));
        for forbidden in ["DEC-12", "DEC-123", "abcdef12", "abcdef123456"] {
            assert!(
                !elements.iter().filter(|e| !e.exiting).any(|e| {
                    e.text.as_deref().is_some_and(|t| t.contains(forbidden))
                        || e.label.as_deref().is_some_and(|l| l.contains(forbidden))
                }),
                "internal id leaked: {forbidden}"
            );
        }
    }

    #[test]
    fn diary_flattens_meeting_titles_and_day_summary_line_breaks() {
        let _scoped = crate::test_paths::scoped();
        let now = Local::now();
        let today = now.date_naive();
        let day_key = format!("diary-{today}");
        for (id, raw_title, raw_summary) in [
            (
                "lf",
                "Supplier\ncatch up",
                "Call\nthe\nsupplier about lamps",
            ),
            (
                "crlf",
                "Supplier\r\ncatch up",
                "Call\r\nthe\r\nsupplier about lamps",
            ),
        ] {
            let mut state = State::new();
            state.go_home();
            state.config.features.tasks = true;
            state.config.features.daily_check = true;
            state.config.features.memory = true;
            state.check_open = true;
            state.check.report_open = false;
            state.check.shown = PAGE;
            state.check.today = today;
            state.check.diary_selected = None;
            state.app_w.set(1320.0);
            let meeting_id = format!("synthetic-meeting-{id}");
            let mut meeting = crate::ui::perf_meeting(
                meeting_id.clone(),
                raw_title.into(),
                now,
                core::Summary {
                    title: raw_title.into(),
                    context: vec![raw_summary.into()],
                    ..Default::default()
                },
            );
            meeting.diary_title = raw_title.into();
            state.meetings = vec![meeting];
            let mut rt = rune::Runtime::with_text(
                state,
                crate::ui::view,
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
            let row_key = format!("diary-meeting-{meeting_id}");
            let row = elements
                .iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some(row_key.as_str()))
                .unwrap_or_else(|| panic!("missing {row_key}"));
            assert_eq!(
                row.label.as_deref(),
                Some("Open the meeting: Supplier catch up"),
                "{id}"
            );
            let shown_title = elements
                .iter()
                .find(|e| {
                    !e.exiting
                        && e.path.starts_with(&row.path)
                        && e.text.as_deref() == Some("Supplier catch up")
                })
                .unwrap_or_else(|| panic!("missing flattened title for {id}"));
            assert!(
                shown_title.rect[3] <= roles::NAME.lh + 1.0,
                "{id}: {:?}",
                shown_title.rect
            );
            let day_el = elements
                .iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some(day_key.as_str()))
                .unwrap_or_else(|| panic!("missing {day_key}"));
            let shown_summary = elements
                .iter()
                .find(|e| {
                    !e.exiting
                        && e.path.starts_with(&day_el.path)
                        && e.text.as_deref() == Some("Call the supplier about lamps.")
                })
                .unwrap_or_else(|| panic!("missing flattened day summary for {id}"));
            assert!(
                shown_summary.rect[3] <= roles::READ.lh + 1.0,
                "{id}: {:?}",
                shown_summary.rect
            );
            assert!(
                !elements.iter().any(|e| {
                    !e.exiting
                        && e.path.starts_with(&day_el.path)
                        && (e.text.as_deref().is_some_and(|t| t.contains(['\n', '\r']))
                            || e.label.as_deref().is_some_and(|l| l.contains(['\n', '\r'])))
                }),
                "{id}: raw line break remained in diary day"
            );
            let saved = &rt.state.meetings[0];
            assert_eq!(saved.title, raw_title);
            assert_eq!(saved.diary_title, raw_title);
            assert_eq!(saved.summary.context, vec![raw_summary.to_string()]);
        }
    }

    #[test]
    fn diary_follow_ups_put_the_meeting_title_on_one_line() {
        crate::ui::list::assert_titles_on_one_line(
            &["Due today \u{b7} Supplier catch up"],
            |_| {},
            |s, _| {
                let p = crate::ui::theme::palette(true);
                let context = format!("Due today \u{b7} {}", s.meetings[0].title);
                let follow_up = |kind, key: &str| {
                    let route = core::diary::Route::Memory("m".into());
                    source_row("Send the quote", &context, kind, route, key.into(), p)
                };
                col()
                    .child(follow_up(SourceText::Saved, "saved"))
                    .child(follow_up(SourceText::Evidence, "evidence"))
            },
        );
    }

    #[test]
    fn quiet_days_open_by_click_and_enter_and_selected_days_stay_visible() {
        let _scoped = crate::test_paths::scoped();
        let mut s = State::new();
        let today = NaiveDate::from_ymd_opt(2026, 4, 10).unwrap();
        s.check.today = today;
        s.check.diary_selected = None;
        s.config.features.daily_check = true;
        s.check.shown = 10;
        s.check.dates = (0..3).map(|n| today - Duration::days(n)).collect();
        for &date in &s.check.dates {
            s.check.totals.insert(date, (0, None));
        }
        let mut rt = rune::Runtime::new(
            s,
            |s: &State, _| {
                let p = crate::ui::theme::palette(false);
                feed(s, &crate::ui::theme::kit(&p), p, false, &mut Vec::new())
            },
            (900.0, 900.0),
            rune::Env::default(),
        );
        let fold = "diary-fold-quiet-2026-04-09";
        let day = "diary-2026-04-08";
        rt.frame(0.0);
        assert!(rt.find("diary-2026-04-10").is_some());
        assert!(rt.find(day).is_none());
        rt.click(fold);
        rt.frame(0.0);
        assert!(rt.find(day).is_some());
        rt.click(fold);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find(day).is_none());
        rt.update(|_, tx| tx.focus(fold, true));
        rt.frame(0.0);
        rt.key(Key::Enter.into());
        rt.frame(0.0);
        assert!(rt.find(day).is_some());
        rt.update(|s, _| {
            s.check.open_parts.clear();
            s.check.diary_selected = Some(s.check.dates[2]);
        });
        rt.frame(0.0);
        assert!(rt.find(day).is_some());
    }
}
