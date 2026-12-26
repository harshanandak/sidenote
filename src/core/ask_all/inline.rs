use super::{Message, excerpts};
use crate::core::ask_scope::AuthorizedTranscript;

const CAP: usize = 60_000;
const GAP: &str = "[truncated] [part of the transcript omitted for size]\n";
const NOTICE: &str =
    "\n\nSome of the transcript was too long to include, so this answer may miss details.";

#[derive(Clone, Default)]
pub(in crate::core) struct Coverage {
    partial: bool,
}

impl Coverage {
    pub(in crate::core) fn answer(&self, mut text: String) -> String {
        if self.partial && !text.trim().is_empty() {
            text.push_str(NOTICE);
        }
        text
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
            Some((size, header, text))
        })
        .collect();
    entries.sort_by_key(|entry| entry.0);
    let mut out = String::new();
    let mut coverage = Coverage::default();
    let mut remaining = CAP;
    let count = entries.len();
    for (index, (size, header, text)) in entries.into_iter().enumerate() {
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
    }
    (out, coverage)
}

/// Splits lines longer than `max` characters, so one huge line still leaves something to keep.
fn pieces(text: &str, max: usize) -> Vec<&str> {
    let mut out = Vec::new();
    for mut line in text.lines() {
        while let Some((end, _)) = line.char_indices().nth(max) {
            let cut = line[..end]
                .rfind(' ')
                .map(|space| space + 1)
                .filter(|&cut| cut > end / 2)
                .unwrap_or(end);
            let (piece, rest) = line.split_at(cut);
            out.push(piece);
            line = rest;
        }
        out.push(line);
    }
    out
}

/// Start with one gap. Keeping a line replaces its gap with zero, one or two smaller gaps.
fn select(text: &str, history: &[Message], budget: usize, out: &mut String) {
    let lines = pieces(text, (budget / 8).max(1));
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
