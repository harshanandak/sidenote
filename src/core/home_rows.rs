//! Task row derivation for Home, reusable by a later startup preview.
//!
//! Pure data in, plain structs out: no Rune, palette or other UI types.
//! Every row carries a stable id that includes its kind.
use super::{TaskItem, TaskStatus, Teams, is_cleared, people};
use chrono::NaiveDate;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskRow {
    pub index: usize,
    pub id: String,
}

pub fn task_row_id(waiting: bool, meeting_id: &str, index: usize) -> String {
    let kind = if waiting { "waiting" } else { "needs-you" };
    format!("home-{kind}-task-{meeting_id}-{index}")
}

pub fn owned_by_you(task: &TaskItem, owner: &str, teams: &Teams) -> bool {
    if task.mine == Some(true) {
        return true;
    }
    if owner.is_empty() {
        return false;
    }
    let Some(name) = task.owner.as_deref() else {
        return false;
    };
    let resolved = people::key(&teams.owner_name(name));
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
    !teams
        .teams
        .iter()
        .flat_map(|team| &team.members)
        .any(|member| {
            let member_key = people::key(&teams.owner_name(member));
            member_key != owner
                && (member_key.split_whitespace().next() == Some(first)
                    || people::key(member).split_whitespace().next() == Some(first))
        })
}

pub fn needs_you(task: &TaskItem, owner: &str, teams: &Teams) -> bool {
    !task.done && task.status != TaskStatus::Waiting && owned_by_you(task, owner, teams)
}

pub fn task_sections(
    tasks: &[TaskItem],
    owner: &str,
    teams: &Teams,
    cutoff: Option<NaiveDate>,
    today: NaiveDate,
) -> (Vec<TaskRow>, Vec<TaskRow>) {
    let owner = people::key(&teams.owner_name(owner));
    let mut needs = Vec::new();
    let mut waiting = Vec::new();
    // Tasks the user cleared on the Tasks page stay cleared here.
    for (index, task) in tasks
        .iter()
        .enumerate()
        .filter(|(_, task)| !task.done && !is_cleared(task, cutoff))
    {
        let mine = needs_you(task, &owner, teams);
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
            })
            .collect()
    };
    (rows(needs, false), rows(waiting, true))
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
