//! Display-only titles. The original task remains the identity and full description.
pub fn split_title(task: &str) -> (&str, &str) {
    let text = task.trim();
    let dangling = text.split_whitespace().next_back().is_some_and(dangles);
    if text.chars().count() <= 45 && text.split_whitespace().count() <= 6 && !dangling {
        return (text, "");
    }
    // Match ASCII clause markers without changing the original UTF-8 offsets.
    let clause = text
        .char_indices()
        .find_map(|(i, _)| {
            let tail = &text[i..];
            let stop = [
                " so that ",
                " because ",
                " to ensure ",
                "(",
                ":",
                ";",
                ", ",
                " and ",
            ]
            .into_iter()
            .find(|stop| {
                tail.get(..stop.len())
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case(stop))
            })?;
            if (stop == ":" && (is_clock_colon(text, i) || is_drive_colon(text, i)))
                || inside_link(text, i)
            {
                return None;
            }
            let before = &text[..i];
            let trimmed = trim_ending(before);
            let kept = if trimmed.is_empty() { before } else { trimmed };
            (kept.split_whitespace().count() > 1).then_some(i)
        })
        .unwrap_or(text.len());
    let mut end = 0;
    let mut hit_char_limit = false;
    for (n, word) in text[..clause].split_whitespace().enumerate() {
        let start = text[end..clause].find(word).unwrap() + end;
        let next = start + word.len();
        if n == 6 {
            break;
        }
        if text[..next].chars().count() > 45 {
            hit_char_limit = true;
            break;
        }
        end = next;
    }
    let whole_words = end;
    // A budget cut can leave only part of a prepositional phrase. Prefer its start
    // unless the next word opens a new phrase, leaving the selected one complete.
    if end < clause {
        let next = text[end..clause].split_whitespace().next();
        if !next.is_some_and(|word| {
            preposition(word)
                || ["and", "or", "but", "so"]
                    .iter()
                    .any(|stop| word.eq_ignore_ascii_case(stop))
        }) {
            let mut offset = 0;
            let mut phrase = None;
            for word in text[..end].split_whitespace() {
                let start = text[offset..end].find(word).unwrap() + offset;
                if start > 0 && preposition(word) {
                    phrase = Some(start);
                }
                offset = start + word.len();
            }
            if let Some(start) = phrase {
                end = start;
            }
        }
    }
    let mut title = trim_ending(&text[..end]);
    if title.split_whitespace().count() <= 1 {
        title = trim_ending(&text[..whole_words]);
    }
    if hit_char_limit && title.split_whitespace().count() <= 1 {
        let limit = text[..clause]
            .char_indices()
            .nth(45)
            .map_or(clause, |(i, _)| i);
        let bounded = text[..limit].trim_end_matches([' ', ',', ':', ';', '.']);
        title = if bounded.is_empty() {
            text[..limit].trim_end()
        } else {
            bounded
        };
    }
    if title.is_empty() {
        title = &text[..whole_words];
    }
    (title, task)
}

fn trim_ending(text: &str) -> &str {
    let mut title = text.trim_end_matches([' ', ',', ':', ';', '.']);
    while let Some(last) = title.split_whitespace().next_back() {
        if !cannot_end(last) {
            break;
        }
        title = title[..title.len() - last.len()].trim_end();
    }
    title
}

fn is_clock_colon(text: &str, index: usize) -> bool {
    let bytes = text.as_bytes();
    index > 0
        && bytes[index - 1].is_ascii_digit()
        && bytes.get(index + 1).is_some_and(u8::is_ascii_digit)
}

const OPENING_WRAPPERS: [char; 8] = ['(', '[', '<', '"', '\'', '`', '\u{201c}', '\u{2018}'];

fn is_drive_colon(text: &str, index: usize) -> bool {
    let bytes = text.as_bytes();
    index > 0
        && bytes[index - 1].is_ascii_alphabetic()
        && text[..index - 1]
            .trim_end_matches(OPENING_WRAPPERS)
            .chars()
            .next_back()
            .is_none_or(char::is_whitespace)
        && bytes
            .get(index + 1)
            .is_some_and(|&b| matches!(b, b'\\' | b'/'))
}

fn inside_link(text: &str, index: usize) -> bool {
    let token_start = text[..index]
        .char_indices()
        .rev()
        .find(|(_, ch)| ch.is_whitespace())
        .map_or(0, |(i, ch)| i + ch.len_utf8());
    let token_end = text[index..]
        .find(char::is_whitespace)
        .map_or(text.len(), |i| index + i);
    let token = &text[token_start..token_end];
    let trimmed_start = token.trim_start_matches(OPENING_WRAPPERS);
    let link_start = token_start + (token.len() - trimmed_start.len());
    let candidate = trimmed_start.trim_end_matches(['.', ',', ':', ';']);
    let link_end = link_start + candidate.len();
    (link_start..link_end).contains(&index) && is_link(candidate)
}

fn is_link(candidate: &str) -> bool {
    let bytes = candidate.as_bytes();
    if let Some(pos) = candidate.find("://") {
        let scheme = &bytes[..pos];
        return pos + 3 < bytes.len()
            && scheme.first().is_some_and(u8::is_ascii_alphabetic)
            && scheme
                .iter()
                .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'));
    }
    let has_prefix = |p: &[u8]| {
        bytes
            .get(..p.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(p))
    };
    (has_prefix(b"www.") && bytes.get(4).is_some_and(u8::is_ascii_alphanumeric))
        || (has_prefix(b"mailto:") && bytes.len() > 7)
}

fn preposition(word: &str) -> bool {
    [
        "in", "on", "at", "to", "for", "with", "from", "by", "of", "into", "before", "after",
    ]
    .iter()
    .any(|stop| word.eq_ignore_ascii_case(stop))
}

/// A cut can leave a number without what it counts, so a shortened title can't end on one.
fn cannot_end(word: &str) -> bool {
    let number = word.trim_end_matches([',', ':', ';', '.']);
    dangles(word) || (!number.is_empty() && number.chars().all(char::is_numeric))
}

fn dangles(word: &str) -> bool {
    let word = word.trim_end_matches([',', ':', ';', '.']);
    preposition(word)
        || [
            "a", "an", "the", "all", "every", "each", "one", "some", "any", "this", "that", "and",
            "or", "but", "so",
        ]
        .iter()
        .any(|stop| word.eq_ignore_ascii_case(stop))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn anonymised_meeting_shapes() {
        for (task, title) in [
            (
                "Put all production files in one tracker folder on the shared drive: production MIS, batch details and responsibilities",
                "Put all production files",
            ),
            (
                "Send the revised supplier tracker so that the operations team can confirm the next batch",
                "Send the revised supplier tracker",
            ),
            (
                "Review the production plan: confirm batch details, staffing and responsibilities with operations",
                "Review the production plan",
            ),
            (
                "Prepare the weekly report and share the batch details with the planning team before Friday",
                "Prepare the weekly report",
            ),
            (
                "Collect the current figures from the leads to ensure the monthly report reflects the latest results",
                "Collect the current figures",
            ),
            (
                "Share the updated production figures with the team because the current report is incomplete",
                "Share the updated production figures",
            ),
            (
                "Review the supplier schedule, confirm deliveries with operations and publish the updated tracker",
                "Review the supplier schedule",
            ),
        ] {
            let (short, full) = split_title(task);
            assert_eq!(short, title);
            assert_eq!(full, task);
            assert!(short.chars().count() <= 45);
            assert!(short.split_whitespace().count() <= 6);
        }
    }
    #[test]
    fn cuts_before_unfinished_prepositional_phrases() {
        for (task, expected) in [
            (
                "Put all production files in one tracker folder",
                "Put all production files",
            ),
            (
                "Send the revised figures to regional operations leads",
                "Send the revised figures",
            ),
            (
                "Share the latest batch details with the production team",
                "Share the latest batch details",
            ),
            (
                "Collect signed delivery receipts from each warehouse supervisor",
                "Collect signed delivery receipts",
            ),
            (
                "Move approved sample packs into the shared storage room",
                "Move approved sample packs",
            ),
        ] {
            assert_eq!(split_title(task), (expected, task));
        }
        // The next preposition starts a separate phrase; the preceding one is complete.
        assert_eq!(
            split_title("Send the report to the team before Friday morning").0,
            "Send the report to the team"
        );
    }

    #[test]
    fn removes_all_dangling_endings_repeatedly() {
        for word in [
            "in", "on", "at", "to", "for", "with", "from", "by", "of", "into", "before", "after",
            "a", "an", "the", "all", "every", "each", "one", "some", "any", "this", "that", "and",
            "or", "but", "so",
        ] {
            assert_eq!(
                split_title(&format!("Review the draft {word}")).0,
                "Review the draft"
            );
        }
        assert_eq!(
            split_title("Review the draft in one 42").0,
            "Review the draft in one 42"
        );
    }

    #[test]
    fn a_short_name_keeps_the_number_at_its_end() {
        for task in [
            "Pay invoice 4021",
            "Ring Sam on 9876543210",
            "Book room 12",
            "Review the draft 42",
            "Review the draft 123",
        ] {
            assert_eq!(split_title(task), (task, ""));
        }
    }

    #[test]
    fn a_shortened_name_never_ends_on_a_number_cut_from_what_it_counts() {
        for (task, expected) in [
            (
                "Send the Contoso lab team 42 samples this week",
                "Send the Contoso lab team",
            ),
            (
                "Send 42 samples to the Contoso lab before Friday",
                "Send 42 samples",
            ),
        ] {
            assert_eq!(split_title(task), (expected, task));
        }
    }

    #[test]
    fn short_unicode_and_dangling_words() {
        assert_eq!(split_title("Send the report"), ("Send the report", ""));
        assert_eq!(split_title(""), ("", ""));
        let task = "Send all revised reports today directly to the operations team for their monthly review";
        assert_eq!(
            split_title(task).0,
            "Send all revised reports today directly"
        );
        assert_eq!(
            split_title("Send these files to the team and"),
            (
                "Send these files to the team",
                "Send these files to the team and"
            )
        );
        assert_eq!(
            split_title("Share all reports with the and the updated delivery team").0,
            "Share all reports"
        );
        assert_eq!(split_title("Finish the draft and").0, "Finish the draft");
        let long = "\u{754c}".repeat(90);
        assert_eq!(split_title(&long).0.chars().count(), 45);
        let unicode = "\u{130}nclude the caf\u{e9} report: share the revised production details with the operations team";
        assert_eq!(split_title(unicode).0, "\u{130}nclude the caf\u{e9} report");
    }

    #[test]
    fn keeps_clock_times_whole() {
        for (task, expected) in [
            ("Meet at 10:30 with the vendor team", "Meet at 10:30"),
            (
                "Meet at 10:30: confirm the vendor schedule with operations",
                "Meet at 10:30",
            ),
            (
                "Call at 9:05:30 with the regional operations team",
                "Call at 9:05:30",
            ),
        ] {
            assert_eq!(split_title(task), (expected, task));
        }
    }

    #[test]
    fn keeps_links_whole_in_middle_and_at_end() {
        let mid_short = "Read https://docs.example.com/a(1),b;c before Friday";
        assert_eq!(
            split_title(mid_short),
            ("Read https://docs.example.com/a(1),b;c", mid_short)
        );
        let mid_long = "Read https://docs.example.com/projects/alpha-plan/overview before Friday";
        assert_eq!(
            split_title(mid_long),
            ("Read https://docs.example.com/projects/alpha-", mid_long)
        );
        let end_long = "Send https://docs.example.com/projects/alpha-plan/overview/summary-2026";
        assert_eq!(
            split_title(end_long),
            ("Send https://docs.example.com/projects/alpha-", end_long)
        );
        let end_paren = "Send https://docs.example.com/projects/alpha-plan/overview (long link)";
        assert_eq!(
            split_title(end_paren),
            ("Send https://docs.example.com/projects/alpha-", end_paren)
        );
        let after_link_colon =
            "Check https://docs.example.com/plan: confirm the budget before Friday";
        assert_eq!(
            split_title(after_link_colon),
            ("Check https://docs.example.com/plan", after_link_colon)
        );
    }

    #[test]
    fn keeps_whole_words_when_a_phrase_cut_would_leave_one_word() {
        for (task, expected) in [
            (
                "Meet with the design team tomorrow morning",
                "Meet with the design team tomorrow",
            ),
            (
                "Submit to the regional operations leadership committee",
                "Submit to the regional operations leadership",
            ),
        ] {
            assert_eq!(split_title(task), (expected, task));
        }
    }

    #[test]
    fn a_task_with_text_always_has_a_title() {
        for (task, expected) in [
            ("One to one", "One to one"),
            ("One to one: agree the March plan with Sam", "One to one"),
            ("1:1 with Sam", "1:1 with Sam"),
            ("1:1 with Sam to agree the March plan", "1:1 with Sam"),
            ("10:30 call with the vendor team about prices", "10:30 call"),
            ("42", "42"),
            ("the: a", "the: a"),
        ] {
            assert_eq!(split_title(task).0, expected, "{task:?}");
        }
    }

    #[test]
    fn skips_stops_that_would_leave_one_word() {
        for (task, expected) in [
            (
                "Note: call the supplier about the new prices",
                "Note: call the supplier about",
            ),
            (
                "Priya: send the March report to the finance team",
                "Priya: send the March report",
            ),
            (
                "Review, then approve the supplier contract with legal",
                "Review, then approve the supplier contract",
            ),
            (
                "Research and write the plan for the next quarter",
                "Research and write the plan",
            ),
            (
                "Caf\u{e9}: confirm the supplier delivery schedule with operations",
                "Caf\u{e9}: confirm the supplier delivery schedule",
            ),
            (
                "\u{c9}: send the March report to the finance team",
                "\u{c9}: send the March report",
            ),
            (
                "Review (urgent) approve the supplier contract with legal",
                "Review (urgent) approve the supplier contract",
            ),
            (
                "Draft(v2) send the March report to the finance team",
                "Draft(v2) send the March report",
            ),
            (
                "Review (urgent): approve the supplier contract with legal",
                "Review (urgent)",
            ),
            (
                "Meet at: confirm the vendor schedule with operations",
                "Meet at: confirm the vendor schedule",
            ),
        ] {
            assert_eq!(split_title(task), (expected, task), "{task:?}");
        }
    }

    #[test]
    fn keeps_windows_drive_paths_whole() {
        for (task, expected) in [
            (
                "Open C:\\Reports\\March\\plan.xlsx and update the totals for operations",
                "Open C:\\Reports\\March\\plan.xlsx",
            ),
            (
                "Open \"C:\\Reports\\March\\plan.xlsx\" and update the totals for operations",
                "Open \"C:\\Reports\\March\\plan.xlsx\"",
            ),
            (
                "Open (C:\\Reports\\March\\plan.xlsx) and update the totals for operations",
                "Open (C:\\Reports\\March\\plan.xlsx)",
            ),
            (
                "Review 'D:/Shared/budget.xlsx' and send the comments to the finance team",
                "Review 'D:/Shared/budget.xlsx'",
            ),
            (
                "Open [C:\\Reports\\March\\plan.xlsx] and update the totals for operations",
                "Open [C:\\Reports\\March\\plan.xlsx]",
            ),
            (
                "Open \u{201c}C:\\Reports\\March\\plan.xlsx\u{201d} and update the totals for operations",
                "Open \u{201c}C:\\Reports\\March\\plan.xlsx\u{201d}",
            ),
            (
                "Open `C:\\Reports\\March\\plan.xlsx` and update the totals for operations",
                "Open `C:\\Reports\\March\\plan.xlsx`",
            ),
            (
                "Check \"A: confirm the totals with operations before Friday\"",
                "Check \"A",
            ),
            (
                "Review (A: confirm the totals with operations before Friday)",
                "Review (A",
            ),
            (
                "Open C:/Reports/March/plan.xlsx and update the totals for operations",
                "Open C:/Reports/March/plan.xlsx",
            ),
            (
                "C:\\Reports\\plan.xlsx: review with the operations team before Friday",
                "C:\\Reports\\plan.xlsx: review",
            ),
            (
                "C:/Reports/March/plan.xlsx and update the totals for operations",
                "C:/Reports/March/plan.xlsx and update",
            ),
            (
                "Read a://docs.example.com/a(1),b;c before Friday",
                "Read a://docs.example.com/a(1),b;c",
            ),
        ] {
            assert_eq!(split_title(task), (expected, task), "{task:?}");
        }
    }

    #[test]
    fn keeps_more_when_budget_would_leave_one_word() {
        let long_word = format!("Send {}", "a".repeat(160));
        let expected_ascii = format!("Send {}", "a".repeat(40));
        assert_eq!(
            split_title(&long_word),
            (expected_ascii.as_str(), long_word.as_str())
        );
        assert_eq!(expected_ascii.chars().count(), 45);

        let utf8_word = format!("Send {}", "\u{754c}".repeat(60));
        let expected_utf8 = format!("Send {}", "\u{754c}".repeat(40));
        assert_eq!(
            split_title(&utf8_word),
            (expected_utf8.as_str(), utf8_word.as_str())
        );
        assert_eq!(expected_utf8.chars().count(), 45);

        let dangling_long = format!("Check the {}", "a".repeat(160));
        let expected_dangling = format!("Check the {}", "a".repeat(35));
        assert_eq!(
            split_title(&dangling_long),
            (expected_dangling.as_str(), dangling_long.as_str())
        );
    }
}
