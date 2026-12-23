//! Row derivation shared by Home and the startup preview.
//!
//! Pure data in, plain structs out: no Rune, palette or other UI types.
//! Home renders these rows and the startup preview stores them; both call
//! the helpers below, so the rules live here exactly once. Every row
//! carries an id that includes its kind.
use super::{
    Meeting, TaskItem, TaskStatus, Teams, is_cleared,
    people::{self, Affiliations},
};
use chrono::{DateTime, Local, NaiveDate};
use std::collections::HashMap;

pub const BRIEF_ROWS: usize = 2;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BriefItem {
    pub text: String,
    pub attribution: String,
    pub id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskRow {
    pub index: usize,
    pub id: String,
    pub overdue: bool,
}

/// Position-based brief ids: a row inserted above shifts every id below it.
/// Home renders text and attribution, so content hashes would churn stored
/// previews for no rendered change; documented, not stabilised.
pub fn brief_row_id(kind: &str, position: usize) -> String {
    format!("brief-{kind}-{position}")
}

pub fn task_row_id(waiting: bool, meeting_id: &str, index: usize) -> String {
    let kind = if waiting { "waiting" } else { "needs-you" };
    format!("home-{kind}-task-{meeting_id}-{index}")
}

pub fn tidy(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn brief_attribution(meeting: &Meeting, who: Option<&str>) -> String {
    let source = tidy(&meeting.title);
    match who.map(tidy).filter(|name| !name.is_empty()) {
        Some(person) if source.is_empty() => person,
        Some(person) => format!("{person} · {source}"),
        None => source,
    }
}

fn push_brief_item(
    items: &mut Vec<BriefItem>,
    seen: &mut HashMap<String, bool>,
    meeting: &Meeting,
    text: &str,
    who: Option<&str>,
) {
    let text = tidy(text);
    if text.is_empty() {
        return;
    }
    let who = who.map(tidy).filter(|name| !name.is_empty());
    let attribution = brief_attribution(meeting, who.as_deref());
    let has_person = who.is_some();
    match seen.get(&text) {
        None => {
            seen.insert(text.clone(), has_person);
            items.push(BriefItem {
                text,
                attribution,
                id: String::new(),
            });
        }
        Some(kept_has_person) if !kept_has_person && has_person => {
            if let Some(kept) = items.iter_mut().find(|item| item.text == text) {
                kept.attribution = attribution;
            }
            seen.insert(text, true);
        }
        _ => {}
    }
}

pub fn collect_brief_items(meetings: &[&Meeting], kind: &str, questions: bool) -> Vec<BriefItem> {
    let mut seen = HashMap::new();
    let mut items = Vec::new();
    for meeting in meetings {
        for point in meeting.points().filter(|point| point.kind == kind) {
            push_brief_item(
                &mut items,
                &mut seen,
                meeting,
                &point.text,
                point.who.as_deref(),
            );
        }
        if questions {
            for item in &meeting.summary.to_settle {
                // waits_on names who must answer, not who asked.
                let waits = item.waits_on.as_deref().map(tidy);
                let waits = waits.filter(|name| !name.is_empty());
                let waits = waits.map(|name| format!("Waiting on {name}"));
                push_brief_item(
                    &mut items,
                    &mut seen,
                    meeting,
                    &item.question,
                    waits.as_deref(),
                );
            }
        }
    }
    for (position, item) in items.iter_mut().enumerate() {
        item.id = brief_row_id(kind, position);
    }
    items
}

pub fn recent_meetings(
    meetings: &[Meeting],
    now: DateTime<Local>,
) -> impl Iterator<Item = &Meeting> {
    let today = now.date_naive();
    let yesterday = today.pred_opt().unwrap_or(today);
    let in_window = move |at: DateTime<Local>| at <= now && at.date_naive() >= yesterday;
    meetings
        .iter()
        .filter(move |m| m.started.is_some_and(in_window))
}

pub fn owned_by_you(
    task: &TaskItem,
    owner: &str,
    teams: &Teams,
    affiliations: &Affiliations,
) -> bool {
    if task.mine == Some(true) {
        return true;
    }
    if owner.is_empty() {
        return false;
    }
    let Some(name) = task.owner.as_deref() else {
        return false;
    };
    let resolved = people::key(&affiliations.owner_name(name, teams));
    if resolved == owner {
        return true;
    }
    if resolved.split_whitespace().count() != 1 {
        return false;
    }
    let Some(first) = owner.split_whitespace().next() else {
        return false;
    };
    if resolved != first {
        return false;
    }
    if affiliations.has_roster_name(&resolved) {
        return false;
    }
    !teams
        .teams
        .iter()
        .flat_map(|team| &team.members)
        .any(|member| {
            let member_key = people::key(&affiliations.owner_name(member, teams));
            member_key != owner
                && (member_key.split_whitespace().next() == Some(first)
                    || people::key(member).split_whitespace().next() == Some(first))
        })
}

pub fn needs_you(task: &TaskItem, owner: &str, teams: &Teams, affiliations: &Affiliations) -> bool {
    !task.done
        && task.status != TaskStatus::Waiting
        && owned_by_you(task, owner, teams, affiliations)
}

/// Needs-you and waiting rows, most urgent first. `overdue` is per row in
/// both lists; Home's late tile counts only needs-you rows (`late_tasks`).
pub fn task_sections(
    tasks: &[TaskItem],
    owner: &str,
    teams: &Teams,
    affiliations: &Affiliations,
    cutoff: Option<NaiveDate>,
    today: NaiveDate,
) -> (Vec<TaskRow>, Vec<TaskRow>) {
    let owner = people::key(&affiliations.owner_name(owner, teams));
    let mut needs = Vec::new();
    let mut waiting = Vec::new();
    // Tasks the user cleared on the Tasks page stay cleared here.
    for (index, task) in tasks
        .iter()
        .enumerate()
        .filter(|(_, task)| !task.done && !is_cleared(task, cutoff))
    {
        let mine = needs_you(task, &owner, teams, affiliations);
        // Status, not waiting_on: a finished blocker turns the task back to Todo but keeps the link.
        if task.status == TaskStatus::Waiting || (!mine && task.owner.is_some()) {
            waiting.push(index);
        } else if mine {
            needs.push(index);
        }
    }
    // Most late first, then soonest due, so each list's cap keeps its most urgent rows.
    let urgency = |index: &usize| match tasks[*index].due_date {
        Some(date) if tasks[*index].is_overdue(today) => (0, Some(date)),
        Some(date) if date == today => (1, None),
        Some(date) => (2, Some(date)),
        None => (3, None),
    };
    needs.sort_by_key(urgency);
    waiting.sort_by_key(urgency);
    let rows = |indices: Vec<usize>, waiting: bool| {
        indices
            .into_iter()
            .map(|index| TaskRow {
                id: task_row_id(waiting, &tasks[index].meeting_id, index),
                index,
                overdue: tasks[index].is_overdue(today),
            })
            .collect()
    };
    (rows(needs, false), rows(waiting, true))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(meeting: &str, owner: Option<&str>, status: TaskStatus) -> TaskItem {
        TaskItem {
            meeting_id: meeting.into(),
            meeting_title: String::new(),
            meeting_date: None,
            meeting_rank: 0,
            index: 0,
            task: "t".into(),
            stable_id: String::new(),
            title: "t".into(),
            description: String::new(),
            status,
            waiting_on: None,
            waiting_label: None,
            subtasks: Vec::new(),
            team: String::new(),
            owner: owner.map(str::to_string),
            due: None,
            due_date: None,
            due_default: false,
            stamp: None,
            project: String::new(),
            area_id: None,
            mine: None,
            done: false,
            edited: false,
            manual: false,
        }
    }

    #[test]
    fn task_row_ids_include_kind_and_do_not_collide() {
        let needs = task_row_id(false, "m1", 0);
        let waiting = task_row_id(true, "m1", 0);
        assert!(needs.contains("needs-you"));
        assert!(waiting.contains("waiting"));
        assert_eq!(task_row_id(false, "m1", 0), needs);
        let ids = [needs, waiting, task_row_id(false, "m1", 1)];
        let mut seen = std::collections::HashSet::new();
        for id in ids {
            assert!(seen.insert(id));
        }
    }

    #[test]
    fn task_sections_ids_are_unique_and_carry_the_overdue_flag() {
        let today = NaiveDate::from_ymd_opt(2026, 11, 25).unwrap();
        let mut tasks = vec![
            task("m1", Some("Casey"), TaskStatus::Todo),
            task("m2", Some("Casey"), TaskStatus::Todo),
            task("m3", Some("Lee"), TaskStatus::Todo),
        ];
        tasks[1].due_date = today.pred_opt();
        let (needs, waiting) = task_sections(
            &tasks,
            "Casey",
            &Teams::default(),
            &Affiliations::default(),
            None,
            today,
        );
        assert_eq!(needs.len(), 2);
        assert_eq!(waiting.len(), 1);
        let mut seen = std::collections::HashSet::new();
        for row in needs.iter().chain(&waiting) {
            assert!(seen.insert(row.id.clone()), "duplicate {}", row.id);
            assert_eq!(row.overdue, tasks[row.index].is_overdue(today));
        }
        // Same todo index in different needs-you meetings still differs via the meeting id.
        assert_ne!(needs[0].id, needs[1].id);
    }

    #[test]
    fn brief_row_ids_include_kind() {
        assert!(brief_row_id("decided", 0).contains("decided"));
        assert!(brief_row_id("open", 0).contains("open"));
        assert_ne!(brief_row_id("decided", 0), brief_row_id("open", 0));
    }

    #[test]
    fn kb_alias_resolves_your_late_task_and_waiting_ownership() {
        let today = NaiveDate::from_ymd_opt(2026, 11, 25).unwrap();
        let config = super::super::Config::default();
        let roster = "\
| Person | Role | Aliases |
| --- | --- | --- |
| Avery Reed | Lead | Avery R |
| Dana Ortiz | Design | Dana O |
";
        let affiliations = Affiliations::with_roster(&config, roster);
        let teams = Teams::default();
        let mut late_alias = task("m1", Some("Avery R"), TaskStatus::Todo);
        late_alias.due_date = today.pred_opt();
        let other_alias = task("m2", Some("Dana O"), TaskStatus::Todo);
        let own_waiting = task("m3", Some("Avery R"), TaskStatus::Waiting);
        let tasks = vec![late_alias, other_alias, own_waiting];

        let (needs, waiting) =
            task_sections(&tasks, "Avery Reed", &teams, &affiliations, None, today);
        assert_eq!(needs.len(), 1);
        assert_eq!(needs[0].index, 0);
        assert!(needs[0].overdue);
        assert_eq!(waiting.len(), 2);
        assert!(waiting.iter().all(|row| row.index != 0));
        assert!(owned_by_you(&tasks[2], "avery reed", &teams, &affiliations));
        assert!(!owned_by_you(
            &tasks[1],
            "avery reed",
            &teams,
            &affiliations
        ));
    }

    #[test]
    fn ambiguous_kb_alias_does_not_merge_into_you() {
        let today = NaiveDate::from_ymd_opt(2026, 11, 25).unwrap();
        let config = super::super::Config::default();
        let roster = "\
| Person | Role | Aliases |
| --- | --- | --- |
| Alex Kim | Eng | Alex / Alex K |
| Alex Lee | Ops | Alex / Alex K |
";
        let affiliations = Affiliations::with_roster(&config, roster);
        let teams = Teams::default();
        let tasks = vec![
            task("m1", Some("Alex"), TaskStatus::Todo),
            task("m2", Some("Alex K"), TaskStatus::Todo),
            task("m3", Some("Alex Kim"), TaskStatus::Todo),
        ];

        let (needs, waiting) =
            task_sections(&tasks, "Alex Kim", &teams, &affiliations, None, today);
        assert_eq!(needs.len(), 1);
        assert_eq!(needs[0].index, 2);
        assert_eq!(waiting.len(), 2);
        assert!(!owned_by_you(&tasks[0], "alex kim", &teams, &affiliations));
        assert!(!owned_by_you(&tasks[1], "alex kim", &teams, &affiliations));
    }

    #[test]
    fn affiliations_reload_updates_task_sections_without_task_changes() {
        let today = NaiveDate::from_ymd_opt(2026, 11, 25).unwrap();
        let config = super::super::Config::default();
        let teams = Teams::default();
        let tasks = vec![task("m1", Some("Avery R"), TaskStatus::Todo)];

        let empty = Affiliations::identity(&config);
        let (needs_before, waiting_before) =
            task_sections(&tasks, "Avery Reed", &teams, &empty, None, today);
        assert!(needs_before.is_empty());
        assert_eq!(waiting_before.len(), 1);

        let roster = "\
| Person | Role | Aliases |
| --- | --- | --- |
| Avery Reed | Lead | Avery R |
";
        let reloaded = Affiliations::with_roster(&config, roster);
        let (needs_after, waiting_after) =
            task_sections(&tasks, "Avery Reed", &teams, &reloaded, None, today);
        assert_eq!(needs_after.len(), 1);
        assert!(waiting_after.is_empty());
    }
}
