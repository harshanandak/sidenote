use super::{Meeting, SearchSource, match_ranges};
use crate::core::{TaskItem, diary};
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchTarget {
    Title,
    /// Zero-based block in Summary::texts order.
    Summary {
        block: usize,
    },
    /// Start of the first match in Meeting.notes.
    Notes {
        offset: usize,
    },
    /// Zero-based parsed line, or raw line when parsed lines are unavailable.
    Transcript {
        line: usize,
        seconds: Option<u64>,
        speaker: bool,
    },
}

impl SearchTarget {
    pub fn source(self) -> SearchSource {
        match self {
            Self::Title => SearchSource::Title,
            Self::Summary { .. } => SearchSource::Summary,
            Self::Notes { .. } => SearchSource::Notes,
            Self::Transcript { .. } => SearchSource::Transcript,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct GroupedHit {
    pub snippet: super::Snippet,
    pub meeting_id: String,
    pub target: SearchTarget,
    /// Byte ranges in the original targeted field, including all occurrences.
    pub matches: Vec<Range<usize>>,
}

#[derive(Clone, Copy, Debug)]
pub struct SearchCaps {
    pub meetings: usize,
    pub transcript: usize,
    pub notes: usize,
    pub tasks: usize,
}

#[derive(Default, Debug, PartialEq, Eq)]
pub struct SearchGroups {
    pub meetings: Vec<GroupedHit>,
    pub transcript: Vec<GroupedHit>,
    pub notes: Vec<GroupedHit>,
    pub tasks: Vec<TaskHit>,
}

/// Caps apply across the catalog, preserving meeting order within each group.
pub fn grouped_search(meetings: &[Meeting], query: &str, caps: SearchCaps) -> SearchGroups {
    let mut groups = SearchGroups::default();
    if query.trim().is_empty() {
        return groups;
    }
    for meeting in meetings {
        let hit = |text: &str, target: SearchTarget| {
            let matches = match_ranges(text, query);
            (!matches.is_empty()).then(|| GroupedHit {
                meeting_id: meeting.id.clone(),
                target,
                snippet: super::snippet_with_ranges(text, &matches),
                matches,
            })
        };
        let fields = std::iter::once((meeting.title.as_str(), SearchTarget::Title)).chain(
            meeting
                .summary
                .texts()
                .enumerate()
                .map(|(block, text)| (text, SearchTarget::Summary { block })),
        );
        groups.meetings.extend(
            fields
                .filter_map(|(text, target)| hit(text, target))
                .take(caps.meetings - groups.meetings.len()),
        );

        if groups.notes.len() < caps.notes {
            let matches = match_ranges(&meeting.notes, query);
            if let Some(first) = matches.first() {
                groups.notes.push(GroupedHit {
                    meeting_id: meeting.id.clone(),
                    snippet: super::snippet_with_ranges(&meeting.notes, &matches),
                    target: SearchTarget::Notes {
                        offset: first.start,
                    },
                    matches,
                });
            }
        }

        let remaining = caps.transcript - groups.transcript.len();
        if meeting.lines.is_empty() {
            groups.transcript.extend(
                meeting
                    .transcript_raw
                    .lines()
                    .enumerate()
                    .filter_map(|(line, text)| {
                        hit(
                            text,
                            SearchTarget::Transcript {
                                line,
                                seconds: None,
                                speaker: false,
                            },
                        )
                    })
                    .take(remaining),
            );
        } else {
            groups.transcript.extend(
                meeting
                    .lines
                    .iter()
                    .enumerate()
                    .flat_map(|(line, entry)| {
                        [(false, &entry.text), (true, &entry.who)]
                            .into_iter()
                            .filter_map(move |(speaker, text)| {
                                hit(
                                    text,
                                    SearchTarget::Transcript {
                                        line,
                                        seconds: entry.seconds,
                                        speaker,
                                    },
                                )
                            })
                    })
                    .take(remaining),
            );
        }
    }
    groups
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskField {
    Title,
    Description,
    Original,
    Owner,
    Project,
}

#[derive(Debug, PartialEq, Eq)]
pub struct TaskHit {
    pub title: String,
    pub snippet: super::Snippet,
    pub route: diary::Route,
    /// The editor checks both original values, even for legacy rows without an ID.
    pub stable_id: String,
    pub text: String,
    pub field: TaskField,
    pub matches: Vec<Range<usize>>,
}

/// One result per task. All words must occur, possibly across different fields.
/// Highlight the first matching field in task filter order.
pub fn grouped_search_with_tasks(
    meetings: &[Meeting],
    tasks: &[TaskItem],
    query: &str,
    caps: SearchCaps,
) -> SearchGroups {
    let mut groups = grouped_search(meetings, query, caps);
    let words: Vec<_> = query.split_whitespace().collect();
    if words.is_empty() {
        return groups;
    }
    groups.tasks = tasks
        .iter()
        .filter_map(|task| {
            let fields = [
                (TaskField::Title, task.title.as_str()),
                (TaskField::Description, task.description.as_str()),
                (TaskField::Original, task.task.as_str()),
                (TaskField::Owner, task.owner.as_deref().unwrap_or_default()),
                (TaskField::Project, task.project.as_str()),
            ];
            let mut found = vec![false; words.len()];
            let mut first = None;
            for (field, text) in fields {
                let mut ranges = Vec::new();
                for (word, seen) in words.iter().zip(&mut found) {
                    if first.is_some() && *seen {
                        continue;
                    }
                    let hits = match_ranges(text, word);
                    *seen |= !hits.is_empty();
                    ranges.extend(hits);
                }
                if first.is_none() && !ranges.is_empty() {
                    ranges.sort_unstable_by_key(|r| (r.start, r.end));
                    ranges.dedup();
                    first = Some((field, text, ranges));
                }
                if found.iter().all(|seen| *seen) {
                    let (field, text, matches) = first?;
                    return Some(TaskHit {
                        title: task.title.clone(),
                        snippet: super::snippet_with_ranges(text, &matches),
                        route: diary::task_route(task),
                        stable_id: task.stable_id.clone(),
                        text: task.task.clone(),
                        field,
                        matches,
                    });
                }
            }
            None
        })
        .take(caps.tasks)
        .collect();
    groups
}
