//! Matches short spoken English answers against offered choices without reading the clock, filesystem, or network.
//! Adding another language means supplying its own phrase, filler, ordinal, negator, and month tables to the same matcher.

use std::ops::Range;

use chrono::{Datelike, Duration, NaiveDate, Weekday};

use crate::core::tasks::{next_week, parse_due};

/// Inputs longer than this many UTF-8 bytes are rejected as not a short spoken answer.
pub const MAX_INPUT_BYTES: usize = 256;

/// A fixed reply action spoken without picking a named option or date.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Action {
    Yes,
    No,
    Skip,
    Undo,
}

/// What a short spoken answer resolved to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Action(Action),
    Choice(usize),
    Date(NaiveDate),
}

/// Outcome of matching a spoken utterance against offered choices.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MatchResult {
    Matched(Answer),
    Unsure { candidates: Vec<Answer> },
    NoMatch,
}

const YES_PHRASES: &str = "yes|yeah|yep|yup|aye|sure|ok|okay|correct|right|confirm|confirmed|approve|approved|accept|agreed|affirmative|definitely|absolutely|do it|sounds good|go ahead|keep it|of course";
const NO_PHRASES: &str = "no|nope|nah|nay|reject|rejected|decline|declined|cancel|deny|denied|stop|negative|no thanks|no thank you|nope thanks|drop it|delete it";
const SKIP_PHRASES: &str = "skip|skip it|pass|leave|leave it|later|defer|postpone|ignore|ignore it|move on|next|next one|not now|maybe later|leave for now|come back later";
const UNDO_PHRASES: &str = "undo|undo that|undo it|revert|revert that|go back|take it back|take that back|put it back|restore|restore it|roll back|rollback|step back";
const STRONG_NEGATORS: &str = "not|don't|dont|never|neither|nor|without|except|unless|isn't|isnt|wasn't|wasnt|won't|wont|can't|cant|shouldn't|shouldnt|wouldn't|wouldnt";
const FILLER_WORDS: &str = "the|a|an|one|option|choice|item|keep|pick|choose|select|use|take|with|for|of|to|on|in|at|is|it|that|this|make|move|set|by|please";
const ORDINAL_WORDS: &[&str] = &[
    "first", "second", "third", "fourth", "fifth", "sixth", "seventh", "eighth", "ninth", "tenth",
];
const NUMBER_WORDS: &[&str] = &[
    "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten",
];
const POSITION_MARKERS: &[&str] = &["option", "choice", "item", "number"];
const MONTHS: &str = "jan|january|feb|february|mar|march|apr|april|may|jun|june|jul|july|aug|august|sep|sept|september|oct|october|nov|november|dec|december";

/// Matches a short spoken English answer against `choices`, using `today` for relative dates.
pub fn match_answer(input: &str, choices: &[&str], today: NaiveDate) -> MatchResult {
    if input.len() > MAX_INPUT_BYTES {
        return MatchResult::NoMatch;
    }
    let owned = tokenize(input);
    let tokens: Vec<&str> = owned.iter().map(String::as_str).collect();
    if tokens.is_empty() {
        return MatchResult::NoMatch;
    }
    let exact: Vec<usize> = choices
        .iter()
        .enumerate()
        .filter(|(_, c)| tokenize(c) == owned)
        .map(|(i, _)| i)
        .collect();
    if let [only] = exact.as_slice() {
        return MatchResult::Matched(Answer::Choice(*only));
    }
    let mut used: Vec<bool> = tokens.iter().map(|t| in_list(FILLER_WORDS, t)).collect();
    if tokens.iter().any(|t| in_list(STRONG_NEGATORS, t)) {
        let not_now = find_spans(&tokens, &["not", "now"]);
        if not_now.is_empty() {
            return MatchResult::NoMatch;
        }
        for s in not_now {
            used[s].fill(true);
        }
        return finish(vec![Answer::Action(Action::Skip)], &used);
    }

    let dates = collect_dates(&tokens, today);
    let date_spans: Vec<Range<usize>> = dates.iter().map(|(_, s)| s.clone()).collect();
    let action_hits = collect_actions(&tokens, &date_spans);
    let positions = match_positions(&tokens, choices.len());
    for s in action_hits
        .iter()
        .map(|(_, s)| s)
        .chain(&date_spans)
        .chain(positions.iter().map(|(_, s)| s))
    {
        used[s.clone()].fill(true);
    }

    let in_action = |i: usize| action_hits.iter().any(|(_, s)| s.contains(&i));
    let winners = match_choices_by_name(&tokens, choices, &in_action);
    let single_exact = winners.len() == 1 && winners[0].1;
    let winner_has_action = winners
        .iter()
        .any(|(_, _, q)| q.iter().any(|&i| in_action(i)));
    winners
        .iter()
        .flat_map(|(_, _, q)| q)
        .for_each(|&i| used[i] = true);

    let mut actions = Vec::new();
    for (action, span) in &action_hits {
        let owned = single_exact && span.clone().all(|i| winners[0].2.contains(&i));
        if !owned && !actions.contains(action) {
            actions.push(*action);
        }
    }

    let mut candidates = Vec::new();
    let mut push = |a: Answer| {
        if !candidates.contains(&a) {
            candidates.push(a);
        }
    };
    let has_target = !winners.is_empty() || !positions.is_empty() || !dates.is_empty();
    let suppress_yes =
        has_target && (single_exact || !winner_has_action) && actions.as_slice() == [Action::Yes];
    if !suppress_yes {
        for a in actions {
            push(Answer::Action(a));
        }
    }
    for (idx, _, _) in &winners {
        push(Answer::Choice(*idx));
    }
    for (idx, _) in positions {
        push(Answer::Choice(idx));
    }
    if winners.is_empty() {
        for (date, _) in dates {
            push(Answer::Date(date));
        }
    }
    finish(candidates, &used)
}

fn finish(mut candidates: Vec<Answer>, used: &[bool]) -> MatchResult {
    let leftover = used.iter().any(|u| !*u);
    match candidates.len() {
        0 => MatchResult::NoMatch,
        1 if !leftover => MatchResult::Matched(candidates.remove(0)),
        _ => MatchResult::Unsure { candidates },
    }
}

fn in_list(list: &str, token: &str) -> bool {
    list.split('|').any(|entry| entry == token)
}

fn find_spans(tokens: &[&str], needle: &[&str]) -> Vec<Range<usize>> {
    if needle.is_empty() || needle.len() > tokens.len() {
        return Vec::new();
    }
    (0..=tokens.len() - needle.len())
        .filter(|&i| &tokens[i..i + needle.len()] == needle)
        .map(|i| i..i + needle.len())
        .collect()
}

fn tokenize(input: &str) -> Vec<String> {
    input
        .split(|ch: char| !ch.is_alphanumeric() && !matches!(ch, '\'' | '\u{2018}' | '\u{2019}'))
        .filter_map(|raw| {
            let s: String = raw
                .chars()
                .map(|c| {
                    if matches!(c, '\u{2018}' | '\u{2019}') {
                        '\''
                    } else {
                        c
                    }
                })
                .flat_map(char::to_lowercase)
                .collect();
            let t = s.trim_matches('\'');
            (!t.is_empty()).then(|| t.to_string())
        })
        .collect()
}

fn collect_actions(tokens: &[&str], date_spans: &[Range<usize>]) -> Vec<(Action, Range<usize>)> {
    let mut hits = Vec::new();
    for (action, phrases) in [
        (Action::Yes, YES_PHRASES),
        (Action::No, NO_PHRASES),
        (Action::Skip, SKIP_PHRASES),
        (Action::Undo, UNDO_PHRASES),
    ] {
        for phrase in phrases.split('|') {
            let parts: Vec<&str> = phrase.split(' ').collect();
            for span in find_spans(tokens, &parts) {
                let inside_date = date_spans
                    .iter()
                    .any(|d| d.start <= span.start && span.end <= d.end);
                if !inside_date {
                    hits.push((action, span));
                }
            }
        }
    }
    hits
}

fn match_choices_by_name(
    tokens: &[&str],
    choices: &[&str],
    in_action: &dyn Fn(usize) -> bool,
) -> Vec<(usize, bool, Vec<usize>)> {
    let (mut best_rank, mut best) = ((0, false), Vec::new());
    for (idx, choice) in choices.iter().enumerate() {
        let owned = tokenize(choice);
        let words: Vec<&str> = owned.iter().map(String::as_str).collect();
        if words.is_empty() {
            continue;
        }
        let content: Vec<&str> = words
            .iter()
            .copied()
            .filter(|w| !in_list(FILLER_WORDS, w))
            .collect();
        let keys = if content.is_empty() { &words } else { &content };
        let q: Vec<usize> = (0..tokens.len())
            .filter(|&i| {
                !in_list(FILLER_WORDS, tokens[i]) && (!in_action(i) || keys.contains(&tokens[i]))
            })
            .collect();
        if q.is_empty() || !q.iter().all(|&i| keys.contains(&tokens[i])) {
            continue;
        }
        let exact =
            keys.len() == q.len() && keys.iter().all(|w| q.iter().any(|&i| tokens[i] == *w));
        let rank = (q.len(), exact);
        if rank > best_rank {
            (best_rank, best) = (rank, vec![(idx, exact, q)]);
        } else if rank == best_rank {
            best.push((idx, exact, q));
        }
    }
    best
}

fn match_positions(tokens: &[&str], len: usize) -> Vec<(usize, Range<usize>)> {
    let mut out = Vec::new();
    for (i, token) in tokens.iter().enumerate() {
        let hit = if *token == "last" && len > 0 {
            Some((len - 1, i..i + 1))
        } else if let Some(idx) = ORDINAL_WORDS.iter().position(|w| w == token) {
            Some((idx, i..i + 1))
        } else if let Some(n) = parse_ordinal_number(token) {
            n.checked_sub(1).map(|idx| (idx, i..i + 1))
        } else if i > 0 && POSITION_MARKERS.contains(&tokens[i - 1]) {
            NUMBER_WORDS
                .iter()
                .position(|w| w == token)
                .or_else(|| token.parse::<usize>().ok().and_then(|n| n.checked_sub(1)))
                .map(|idx| (idx, i - 1..i + 1))
        } else {
            None
        };
        if let Some((idx, span)) = hit
            && idx < len
        {
            out.push((idx, span));
        }
    }
    out
}

fn collect_dates(tokens: &[&str], today: NaiveDate) -> Vec<(NaiveDate, Range<usize>)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        let t = tokens[i];
        if t == "next"
            && let Some(day) = tokens.get(i + 1).and_then(|w| w.parse::<Weekday>().ok())
        {
            let off = i64::from(day.num_days_from_monday());
            out.push((next_week(today) + Duration::days(off), i..i + 2));
            i += 2;
        } else if let Some((date, step)) = parse_calendar_date(&tokens[i..], today) {
            out.push((date, i..i + step));
            i += step;
        } else if let Ok(weekday) = t.parse::<Weekday>() {
            if let Some((date, cal_step)) = parse_calendar_date(&tokens[i + 1..], today) {
                if date.weekday() != weekday
                    && let Some(wd_date) = parse_due(t, today)
                {
                    out.push((wd_date, i..i + 1));
                }
                out.push((date, i..i + 1 + cal_step));
                i += 1 + cal_step;
            } else {
                if let Some(d) = parse_due(t, today) {
                    out.push((d, i..i + 1));
                }
                i += 1;
            }
        } else if t == "today" || t == "tomorrow" {
            if let Some(d) = parse_due(t, today) {
                out.push((d, i..i + 1));
            }
            i += 1;
        } else if let Some(day) = parse_ordinal_number(t).filter(|n| (1..=31).contains(n)) {
            let pos_ctx = tokens
                .get(i + 1)
                .is_some_and(|w| matches!(*w, "one" | "option" | "choice" | "item"))
                || (i > 0 && POSITION_MARKERS.contains(&tokens[i - 1]));
            if !pos_ctx && let Some(d) = next_day_of_month(day as u32, today) {
                out.push((d, i..i + 1));
            }
            i += 1;
        } else {
            i += 1;
        }
    }
    out
}

fn parse_calendar_date(tokens: &[&str], today: NaiveDate) -> Option<(NaiveDate, usize)> {
    let first = *tokens.first()?;
    if first.len() == 4
        && first.bytes().all(|b| b.is_ascii_digit())
        && let (Some(m), Some(d)) = (tokens.get(1), tokens.get(2))
        && let Some(date) = parse_due(&format!("{first}-{m}-{d}"), today)
    {
        return Some((date, 3));
    }
    if let Some(day) = parse_day_token(first)
        && let Some((month, mut step)) = month_after_day(tokens, 0)
    {
        let year = parse_year_token(tokens.get(step).copied());
        if year.is_some() {
            step += 1;
        }
        return parse_day_month(day, month, year, today).map(|d| (d, step));
    }
    if in_list(MONTHS, first)
        && let Some(day) = tokens.get(1).and_then(|w| parse_day_token(w))
    {
        let year = parse_year_token(tokens.get(2).copied());
        let step = if year.is_some() { 3 } else { 2 };
        return parse_day_month(day, first, year, today).map(|d| (d, step));
    }
    None
}

fn parse_year_token(token: Option<&str>) -> Option<&str> {
    token.filter(|t| t.len() == 4 && t.bytes().all(|b| b.is_ascii_digit()))
}

fn month_after_day<'a>(tokens: &[&'a str], i: usize) -> Option<(&'a str, usize)> {
    let next = tokens.get(i + 1)?;
    if in_list(MONTHS, next) {
        Some((next, 2))
    } else if *next == "of" {
        tokens
            .get(i + 2)
            .filter(|m| in_list(MONTHS, m))
            .map(|m| (*m, 3))
    } else {
        None
    }
}

fn parse_day_month(
    day: u32,
    month: &str,
    year: Option<&str>,
    today: NaiveDate,
) -> Option<NaiveDate> {
    let m = if month == "sept" { "sep" } else { month };
    let text = match year {
        Some(y) => format!("{day} {m} {y}"),
        None => format!("{day} {m}"),
    };
    parse_due(&text, today)
}

fn parse_day_token(token: &str) -> Option<u32> {
    parse_ordinal_number(token)
        .or_else(|| token.parse::<usize>().ok())
        .filter(|n| (1..=31).contains(n))
        .map(|n| n as u32)
}

fn parse_ordinal_number(token: &str) -> Option<usize> {
    let suffix = ["st", "nd", "rd", "th"]
        .into_iter()
        .find(|s| token.ends_with(s))?;
    let digits = &token[..token.len() - suffix.len()];
    let n = (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
        .then(|| digits.parse::<usize>().ok())??;
    let expected = match (n % 10, n % 100) {
        (1, 11) | (2, 12) | (3, 13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    (suffix == expected).then_some(n)
}

fn next_day_of_month(day: u32, today: NaiveDate) -> Option<NaiveDate> {
    let (mut y, mut m) = (today.year(), today.month());
    for offset in 0..13 {
        if offset > 0 || day < today.day() {
            (y, m) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
        }
        if let Some(d) = NaiveDate::from_ymd_opt(y, m, day).filter(|d| *d >= today) {
            return Some(d);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    #[test]
    fn matches_yes_no_skip_and_undo_phrases() {
        let today = d(2026, 11, 4);
        let cases = [
            ("yes", Action::Yes),
            ("yeah", Action::Yes),
            ("Yep!", Action::Yes),
            ("sure", Action::Yes),
            ("sounds good", Action::Yes),
            ("go ahead", Action::Yes),
            ("keep it", Action::Yes),
            ("okay, please", Action::Yes),
            ("no", Action::No),
            ("nope", Action::No),
            ("nah", Action::No),
            ("no thanks", Action::No),
            ("reject", Action::No),
            ("drop it", Action::No),
            ("skip", Action::Skip),
            ("leave it", Action::Skip),
            ("pass", Action::Skip),
            ("not now", Action::Skip),
            ("maybe later", Action::Skip),
            ("move on", Action::Skip),
            ("undo", Action::Undo),
            ("undo that", Action::Undo),
            ("go back", Action::Undo),
            ("take it back", Action::Undo),
            ("revert", Action::Undo),
        ];
        for (phrase, expected) in cases {
            assert_eq!(
                match_answer(phrase, &[], today),
                MatchResult::Matched(Answer::Action(expected)),
                "phrase={phrase}"
            );
        }
    }

    #[test]
    fn matches_choices_by_name_and_position() {
        let today = d(2026, 11, 4);
        let choices = ["Friday release", "Monday release", "Hold for review"];
        assert_eq!(
            match_answer("keep the Friday one", &choices, today),
            MatchResult::Matched(Answer::Choice(0))
        );
        assert_eq!(
            match_answer("yes, the Friday one", &choices, today),
            MatchResult::Matched(Answer::Choice(0))
        );
        assert_eq!(
            match_answer("Monday", &choices, today),
            MatchResult::Matched(Answer::Choice(1))
        );
        assert_eq!(
            match_answer("the second one", &choices, today),
            MatchResult::Matched(Answer::Choice(1))
        );
        assert_eq!(
            match_answer("the 2nd one", &choices, today),
            MatchResult::Matched(Answer::Choice(1))
        );
        assert_eq!(
            match_answer("option 3", &choices, today),
            MatchResult::Matched(Answer::Choice(2))
        );
        assert_eq!(
            match_answer("the last one", &choices, today),
            MatchResult::Matched(Answer::Choice(2))
        );
        assert_eq!(
            match_answer("option 9", &choices, today),
            MatchResult::NoMatch
        );
    }

    #[test]
    fn rejects_ambiguous_extra_words_and_conflicting_commands() {
        let today = d(2026, 11, 4);
        let release = ["Friday release", "Monday release"];
        let calls = ["Friday call", "Friday call with the whole team"];
        let cases: &[(&str, &[&str])] = &[
            ("no idea", &[]),
            ("no problem", &[]),
            ("I have no preference", &[]),
            ("right, let me think", &[]),
            ("ok wait", &[]),
            ("next week", &[]),
            ("skip the Friday one", &release),
            ("drop Friday", &release),
            ("delete the second one", &release),
            ("undo Friday", &release),
            ("anything but Friday", &release),
            ("other than Friday", &release),
            ("the Friday one", &calls),
            ("Friday release or Monday", &release),
            ("the 2nd", &release),
        ];
        for (phrase, choices) in cases {
            let res = match_answer(phrase, choices, today);
            assert!(
                !matches!(res, MatchResult::Matched(_)),
                "phrase={phrase} unexpectedly matched {res:?}"
            );
        }
        assert_eq!(
            match_answer("Friday call", &calls, today),
            MatchResult::Matched(Answer::Choice(0))
        );
    }

    #[test]
    fn matches_relative_and_calendar_dates() {
        let wed = d(2026, 11, 4);
        assert_eq!(
            match_answer("today", &[], wed),
            MatchResult::Matched(Answer::Date(d(2026, 11, 4)))
        );
        assert_eq!(
            match_answer("tomorrow", &[], wed),
            MatchResult::Matched(Answer::Date(d(2026, 11, 5)))
        );
        assert_eq!(
            match_answer("Friday", &[], wed),
            MatchResult::Matched(Answer::Date(d(2026, 11, 6)))
        );
        assert_eq!(
            match_answer("next Tuesday", &[], wed),
            MatchResult::Matched(Answer::Date(d(2026, 11, 10)))
        );
        assert_eq!(
            match_answer("next Tuesday", &[], d(2026, 11, 2)),
            MatchResult::Matched(Answer::Date(d(2026, 11, 10)))
        );
        assert_eq!(
            match_answer("the 14th", &[], wed),
            MatchResult::Matched(Answer::Date(d(2026, 11, 14)))
        );
        assert_eq!(
            match_answer("14 January", &[], wed),
            MatchResult::Matched(Answer::Date(d(2027, 1, 14)))
        );
        assert_eq!(
            match_answer("on the 14th of January", &[], wed),
            MatchResult::Matched(Answer::Date(d(2027, 1, 14)))
        );
        assert_eq!(
            match_answer("January 14th", &[], wed),
            MatchResult::Matched(Answer::Date(d(2027, 1, 14)))
        );
        assert_eq!(
            match_answer("next Friday", &[], wed),
            MatchResult::Matched(Answer::Date(d(2026, 11, 13)))
        );
        assert_eq!(
            match_answer("Monday Monday", &[], wed),
            MatchResult::Matched(Answer::Date(d(2026, 11, 9)))
        );
        assert_eq!(
            match_answer("Sat 7 Nov", &[], wed),
            MatchResult::Matched(Answer::Date(d(2026, 11, 7)))
        );
        assert_eq!(
            match_answer("Saturday 7 November 2026", &[], wed),
            MatchResult::Matched(Answer::Date(d(2026, 11, 7)))
        );
        assert_eq!(
            match_answer("Monday 2026-11-09", &[], wed),
            MatchResult::Matched(Answer::Date(d(2026, 11, 9)))
        );
        assert_eq!(
            match_answer("Monday Friday", &[], wed),
            MatchResult::Unsure {
                candidates: vec![Answer::Date(d(2026, 11, 9)), Answer::Date(d(2026, 11, 6))]
            }
        );
        assert_eq!(
            match_answer("Friday Monday", &[], wed),
            MatchResult::Unsure {
                candidates: vec![Answer::Date(d(2026, 11, 6)), Answer::Date(d(2026, 11, 9))]
            }
        );
        assert_eq!(
            match_answer("Monday tomorrow", &[], wed),
            MatchResult::Unsure {
                candidates: vec![Answer::Date(d(2026, 11, 9)), Answer::Date(d(2026, 11, 5))]
            }
        );
        assert_eq!(
            match_answer("Sunday 7 Nov", &[], wed),
            MatchResult::Unsure {
                candidates: vec![Answer::Date(d(2026, 11, 8)), Answer::Date(d(2026, 11, 7))]
            }
        );
    }

    #[test]
    fn treats_calendar_ordinal_and_skip_with_date_as_unsure() {
        let wed = d(2026, 11, 4);
        let choices = ["Friday release", "Monday release"];
        assert_eq!(
            match_answer("January 2nd", &choices, wed),
            MatchResult::Unsure {
                candidates: vec![Answer::Choice(1), Answer::Date(d(2027, 1, 2))]
            }
        );
        assert_eq!(
            match_answer("skip tomorrow", &[], wed),
            MatchResult::Unsure {
                candidates: vec![Answer::Action(Action::Skip), Answer::Date(d(2026, 11, 5))]
            }
        );
    }

    #[test]
    fn handles_month_and_year_ends_and_short_months() {
        assert_eq!(
            match_answer("tomorrow", &[], d(2026, 12, 31)),
            MatchResult::Matched(Answer::Date(d(2027, 1, 1)))
        );
        assert_eq!(
            match_answer("the 14th", &[], d(2026, 12, 20)),
            MatchResult::Matched(Answer::Date(d(2027, 1, 14)))
        );
        assert_eq!(
            match_answer("the 29th", &[], d(2026, 2, 10)),
            MatchResult::Matched(Answer::Date(d(2026, 3, 29)))
        );
        assert_eq!(
            match_answer("the 30th", &[], d(2026, 2, 10)),
            MatchResult::Matched(Answer::Date(d(2026, 3, 30)))
        );
        assert_eq!(
            match_answer("the 31st", &[], d(2026, 4, 15)),
            MatchResult::Matched(Answer::Date(d(2026, 5, 31)))
        );
        assert_eq!(
            match_answer("the 29th", &[], d(2028, 2, 10)),
            MatchResult::Matched(Answer::Date(d(2028, 2, 29)))
        );
        assert_eq!(
            match_answer("31 April", &[], d(2026, 4, 1)),
            MatchResult::NoMatch
        );
        assert_eq!(
            match_answer("29 February", &[], d(2026, 1, 15)),
            MatchResult::NoMatch
        );
    }

    #[test]
    fn handles_negations_without_false_matches() {
        let today = d(2026, 11, 4);
        let choices = ["Friday release", "Monday release"];
        assert_eq!(
            match_answer("not Friday", &choices, today),
            MatchResult::NoMatch
        );
        assert_eq!(
            match_answer("don't keep Friday", &choices, today),
            MatchResult::NoMatch
        );
        assert_eq!(match_answer("not today", &[], today), MatchResult::NoMatch);
        assert_eq!(
            match_answer("don\u{2019}t skip", &[], today),
            MatchResult::NoMatch
        );
        assert_eq!(
            match_answer("don't even skip", &[], today),
            MatchResult::NoMatch
        );
        assert_eq!(match_answer("not yes", &[], today), MatchResult::NoMatch);
        assert_eq!(
            match_answer("not the second one", &choices, today),
            MatchResult::NoMatch
        );
    }

    #[test]
    fn returns_unsure_on_ties_and_mixed_signals() {
        let today = d(2026, 11, 4);
        assert_eq!(
            match_answer("yes no", &[], today),
            MatchResult::Unsure {
                candidates: vec![Answer::Action(Action::Yes), Answer::Action(Action::No)]
            }
        );
        assert_eq!(
            match_answer("yeah actually nope", &[], today),
            MatchResult::Unsure {
                candidates: vec![Answer::Action(Action::Yes), Answer::Action(Action::No)]
            }
        );
        assert_eq!(
            match_answer("skip and undo", &[], today),
            MatchResult::Unsure {
                candidates: vec![Answer::Action(Action::Skip), Answer::Action(Action::Undo)]
            }
        );
        let tied = ["Friday meeting", "Friday call"];
        assert_eq!(
            match_answer("the Friday one", &tied, today),
            MatchResult::Unsure {
                candidates: vec![Answer::Choice(0), Answer::Choice(1)]
            }
        );
        assert_eq!(
            match_answer("no, Friday meeting", &tied, today),
            MatchResult::Unsure {
                candidates: vec![Answer::Action(Action::No), Answer::Choice(0)]
            }
        );
        assert_eq!(
            match_answer("Monday or Friday", &[], today),
            MatchResult::Unsure {
                candidates: vec![Answer::Date(d(2026, 11, 9)), Answer::Date(d(2026, 11, 6))]
            }
        );
    }

    #[test]
    fn matches_choices_containing_action_words() {
        let today = d(2026, 11, 4);
        let budget = ["Approve budget", "Budget"];
        assert_eq!(
            match_answer("approve budget", &budget, today),
            MatchResult::Matched(Answer::Choice(0))
        );
        assert_eq!(
            match_answer("approve the budget", &budget, today),
            MatchResult::Matched(Answer::Choice(0))
        );
        assert_eq!(
            match_answer("yes approve budget", &budget, today),
            MatchResult::Matched(Answer::Choice(0))
        );
        assert_eq!(
            match_answer("budget", &budget, today),
            MatchResult::Matched(Answer::Choice(1))
        );
        assert_eq!(
            match_answer("approve", &budget, today),
            MatchResult::Unsure {
                candidates: vec![Answer::Action(Action::Yes), Answer::Choice(0)]
            }
        );
        assert_eq!(
            match_answer("approve budget", &["Budget", "Approve budget"], today),
            MatchResult::Matched(Answer::Choice(1))
        );
        assert_eq!(
            match_answer("skip review", &["Skip review", "Review"], today),
            MatchResult::Matched(Answer::Choice(0))
        );
        assert!(matches!(
            match_answer("delete it", &["Delete draft", "Keep draft"], today),
            MatchResult::Unsure { .. }
        ));
        assert!(matches!(
            match_answer(
                "approve budget",
                &["Approve budget", "Approve budget"],
                today
            ),
            MatchResult::Unsure { .. }
        ));
        let with_yes_vote = ["Friday release", "Monday release", "Yes vote"];
        assert_eq!(
            match_answer("yes, the Friday one", &with_yes_vote, today),
            MatchResult::Matched(Answer::Choice(0))
        );
        assert_eq!(
            match_answer("yes vote", &with_yes_vote, today),
            MatchResult::Matched(Answer::Choice(2))
        );
        assert_eq!(
            match_answer("yes, Friday", &["Approve budget", "Friday call"], today),
            MatchResult::Matched(Answer::Choice(1))
        );
        assert!(matches!(
            match_answer("skip review", &["Skip intro", "Review"], today),
            MatchResult::Unsure { .. }
        ));
        assert!(matches!(
            match_answer("no approve budget", &budget, today),
            MatchResult::Unsure { .. }
        ));
    }

    #[test]
    fn matches_exact_full_labels_before_filler_and_negation() {
        let today = d(2026, 11, 4);
        assert_eq!(
            match_answer("one", &["One", "Two"], today),
            MatchResult::Matched(Answer::Choice(0))
        );
        let keep_delete = ["Keep it", "Delete it"];
        assert_eq!(
            match_answer("keep it", &keep_delete, today),
            MatchResult::Matched(Answer::Choice(0))
        );
        assert_eq!(
            match_answer("delete it", &keep_delete, today),
            MatchResult::Matched(Answer::Choice(1))
        );
        assert_eq!(
            match_answer("don't send", &["Send", "Don't send"], today),
            MatchResult::Matched(Answer::Choice(1))
        );
        assert_eq!(
            match_answer("don't send", &["Send", "Archive"], today),
            MatchResult::NoMatch
        );
        assert!(!matches!(
            match_answer("keep it", &["Keep it", "Keep it"], today),
            MatchResult::Matched(Answer::Choice(_))
        ));
    }

    #[test]
    fn handles_empty_very_long_and_unicode_inputs_without_panic() {
        let today = d(2026, 11, 4);
        assert_eq!(match_answer("", &[], today), MatchResult::NoMatch);
        assert_eq!(match_answer("   \n\t  ", &[], today), MatchResult::NoMatch);
        assert_eq!(match_answer("...", &[], today), MatchResult::NoMatch);
        assert_eq!(
            match_answer(&"yes ".repeat(100), &[], today),
            MatchResult::NoMatch
        );
        assert_eq!(
            match_answer("😀🔥 café 日本語", &[], today),
            MatchResult::NoMatch
        );
        let choices = ["Café launch", "Other"];
        assert_eq!(
            match_answer("café", &choices, today),
            MatchResult::Matched(Answer::Choice(0))
        );
    }
}
