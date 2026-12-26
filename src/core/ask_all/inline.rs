use super::{Message, excerpts};
use crate::core::{ask_scope::AuthorizedTranscript, meetings::milliseconds};
use regex::{Captures, Regex};
use std::{
    collections::{HashMap, HashSet},
    sync::LazyLock,
};

const CAP: usize = 60_000;
const GAP: &str = "[truncated] [part of the transcript omitted for size]\n";
const NOTICE: &str = "\n\nThis answer used less than the full transcript.";

#[derive(Clone, Default)]
pub(in crate::core) struct Coverage {
    pub(super) partial: bool,
    pub(super) times: HashMap<String, HashSet<u64>>,
}

impl Coverage {
    pub(in crate::core) fn answer(&self, text: String) -> String {
        if !self.partial || text.trim().is_empty() {
            return text;
        }
        static CITE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
                r"\[\[(\d+-\d+)@((?:\d{1,2}:)?\d{1,2}:\d{2})\]\]|\]\(cite:(\d+-\d+)@([^)]+)\)",
            )
            .expect("timed citation")
        });
        let mut answer = CITE
            .replace_all(&text, |c: &Captures| {
                let link = c.get(3).is_some();
                let i: usize = if link { 3 } else { 1 };
                let id = &c[i];
                if milliseconds(&c[i + 1])
                    .is_some_and(|at| self.times.get(id).is_some_and(|times| times.contains(&at)))
                {
                    c[0].to_owned()
                } else if link {
                    format!("](cite:{id})")
                } else {
                    format!("[[{id}]]")
                }
            })
            .into_owned();
        answer.push_str(NOTICE);
        answer
    }
}

pub(in crate::core) fn render(
    items: &[AuthorizedTranscript],
    history: &[Message],
) -> (String, Coverage) {
    let mut entries: Vec<_> = items
        .iter()
        .filter_map(|item| {
            let text = item.transcript.trim();
            if text.is_empty() {
                return None;
            }
            let header = format!("\n=== Transcript {} ===\n", item.meeting_id);
            let size = header.chars().count()
                + text
                    .lines()
                    .map(|line| line.chars().count() + 1)
                    .sum::<usize>();
            Some((size, header, item.meeting_id.as_str(), text))
        })
        .collect();
    entries.sort_by_key(|entry| entry.0);
    let mut out = String::new();
    let mut coverage = Coverage::default();
    let mut remaining = CAP;
    let count = entries.len();
    for (index, (size, header, id, text)) in entries.into_iter().enumerate() {
        let share = remaining / (count - index);
        let start = out.len();
        if size <= share {
            out.push_str(&header);
            for line in text.lines() {
                out.push_str(line);
                out.push('\n');
            }
        } else {
            coverage.partial = true;
            let budget = share.saturating_sub(header.chars().count());
            if budget < GAP.len() {
                if remaining >= GAP.len() {
                    out.push_str(GAP);
                }
                break;
            }
            out.push_str(&header);
            select(text, history, budget, &mut out);
        }
        remaining -= out[start..].chars().count();
        let times = coverage.times.entry(id.to_owned()).or_default();
        times.extend(out[start..].lines().filter_map(start_ms));
        if size > share {
            remove_ambiguous(times, text);
        }
    }
    (out, coverage)
}

pub(super) fn start_ms(line: &str) -> Option<u64> {
    milliseconds(line.trim_start().strip_prefix('[')?.split_once("] ")?.0)
}

/// A jump to a repeated timestamp can land on a different, omitted line.
pub(super) fn remove_ambiguous(times: &mut HashSet<u64>, source: &str) {
    let mut seen = HashSet::new();
    for at in source.lines().filter_map(start_ms) {
        if times.contains(&at) && !seen.insert(at) {
            times.remove(&at);
        }
    }
}

/// Start with one gap. Keeping a line replaces its gap with zero, one or two smaller gaps.
fn select(text: &str, history: &[Message], budget: usize, out: &mut String) {
    let lines: Vec<_> = text.lines().collect();
    let n = lines.len();
    let mut kept = vec![false; n];
    let mut used = GAP.len();
    let matches = excerpts::ranked(&lines, history);
    let edges = (0..n.div_ceil(2)).flat_map(|i| [i, n - 1 - i]);
    let hits = matches
        .into_iter()
        .flat_map(|i| [i, i.saturating_sub(1), (i + 1).min(n - 1)]);
    for i in [0, n - 1].into_iter().chain(hits).chain(edges) {
        if kept[i] {
            continue;
        }
        let before = i > 0 && !kept[i - 1];
        let after = i + 1 < n && !kept[i + 1];
        let next = used - GAP.len()
            + lines[i].chars().count()
            + 1
            + (usize::from(before) + usize::from(after)) * GAP.len();
        if next <= budget {
            kept[i] = true;
            used = next;
        }
    }
    for (i, line) in lines.into_iter().enumerate() {
        if kept[i] {
            out.push_str(line);
            out.push('\n');
        } else if i == 0 || kept[i - 1] {
            out.push_str(GAP);
        }
    }
}
