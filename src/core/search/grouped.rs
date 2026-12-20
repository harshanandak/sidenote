use super::{Meeting, SearchSource, match_ranges};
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
}

#[derive(Default, Debug, PartialEq, Eq)]
pub struct SearchGroups {
    pub meetings: Vec<GroupedHit>,
    pub transcript: Vec<GroupedHit>,
    pub notes: Vec<GroupedHit>,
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
