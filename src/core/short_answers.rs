//! Matches short spoken English answers against offered choices without reading the clock, filesystem, or network.
//! Adding another language means supplying its own phrase, filler, ordinal, negator, and month tables to the same matcher.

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
    let tokens = tokenize(input);
    if tokens.is_empty() {
        return MatchResult::NoMatch;
    }
    let refs: Vec<&str> = tokens.iter().map(String::as_str).collect();
    let has_negator = refs.iter().any(|t| in_pipe_list(STRONG_NEGATORS, t));
    let actions = collect_actions(&refs, has_negator);
    if has_negator && actions.is_empty() {
        return MatchResult::NoMatch;
    }
    if !has_negator {
        let picks = match_choices(&refs, choices);
        if !picks.is_empty() {
            return finalize(
                picks.into_iter().map(Answer::Choice).collect(),
                actions.contains(&Action::No),
            );
        }
        let dates = collect_dates(&refs, today);
        if !dates.is_empty() {
            return finalize(
                dates.into_iter().map(Answer::Date).collect(),
                actions.contains(&Action::No),
            );
        }
    }
    finalize(actions.into_iter().map(Answer::Action).collect(), false)
}

fn finalize(mut candidates: Vec<Answer>, mixed_with_no: bool) -> MatchResult {
    if mixed_with_no && !candidates.is_empty() {
        let mut mixed = vec![Answer::Action(Action::No)];
        mixed.extend(candidates);
        return MatchResult::Unsure { candidates: mixed };
    }
    match candidates.len() {
        0 => MatchResult::NoMatch,
        1 => MatchResult::Matched(candidates.remove(0)),
        _ => MatchResult::Unsure { candidates },
    }
}

fn in_pipe_list(list: &str, token: &str) -> bool {
    list.split('|').any(|entry| entry == token)
}

fn month_after_day<'a>(tokens: &[&'a str], i: usize) -> Option<(&'a str, usize)> {
    let next = tokens.get(i + 1)?;
    if in_pipe_list(MONTHS, next) {
        Some((next, 2))
    } else if *next == "of" {
        tokens
            .get(i + 2)
            .filter(|m| in_pipe_list(MONTHS, m))
            .map(|m| (*m, 3))
    } else {
        None
    }
}

fn parse_day_month(day: u32, month: &str, today: NaiveDate) -> Option<NaiveDate> {
    parse_due(
        &format!("{day} {}", if month == "sept" { "sep" } else { month }),
        today,
    )
}

fn tokenize(input: &str) -> Vec<String> {
    input
        .split(|ch: char| !ch.is_alphanumeric() && !matches!(ch, '\'' | '\u{2018}' | '\u{2019}'))
        .filter_map(|raw| {
            let normalized: String = raw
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
            let trimmed = normalized.trim_matches('\'');
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        })
        .collect()
}

fn collect_actions(tokens: &[&str], has_negator: bool) -> Vec<Action> {
    if has_negator {
        return contains_subslice(tokens, &["not", "now"])
            .then_some(Action::Skip)
            .into_iter()
            .collect();
    }
    [
        (Action::Yes, YES_PHRASES),
        (Action::No, NO_PHRASES),
        (Action::Skip, SKIP_PHRASES),
        (Action::Undo, UNDO_PHRASES),
    ]
    .into_iter()
    .filter(|(_, phrases)| {
        phrases.split('|').any(|p| {
            let parts: Vec<&str> = p.split(' ').collect();
            contains_subslice(tokens, &parts)
        })
    })
    .map(|(action, _)| action)
    .collect()
}

fn match_choices(tokens: &[&str], choices: &[&str]) -> Vec<usize> {
    if choices.is_empty() {
        return Vec::new();
    }
    let positions = match_positions(tokens, choices.len());
    let utt_content = content_words(tokens);
    let (mut best_score, mut best) = (None::<(bool, usize, usize)>, Vec::new());
    for (idx, choice) in choices.iter().enumerate() {
        let owned = tokenize(choice);
        let words: Vec<&str> = owned.iter().map(String::as_str).collect();
        if words.is_empty() {
            continue;
        }
        let content = content_words(&words);
        let keys = if content.is_empty() { &words } else { &content };
        let exact = utt_content == keys || contains_subslice(tokens, &words);
        let matched = keys.iter().filter(|w| tokens.contains(w)).count();
        if matched == 0 && !exact {
            continue;
        }
        let score = (exact, matched, matched * 100 / keys.len());
        match best_score {
            Some(prev) if score < prev => {}
            Some(prev) if score == prev => best.push(idx),
            _ => (best_score, best) = (Some(score), vec![idx]),
        }
    }
    if best.is_empty() {
        return positions;
    }
    if best_score.is_some_and(|(exact, _, _)| !exact) {
        for pos in positions.into_iter().filter(|p| !best.contains(p)) {
            best.push(pos);
        }
    }
    best.sort_unstable();
    best
}

fn match_positions(tokens: &[&str], len: usize) -> Vec<usize> {
    let mut out = Vec::new();
    for (i, token) in tokens.iter().enumerate() {
        let candidate = if *token == "last" {
            Some(len - 1)
        } else if let Some(idx) = ORDINAL_WORDS.iter().position(|w| w == token) {
            Some(idx)
        } else if let Some(n) = parse_ordinal_number(token) {
            n.checked_sub(1)
        } else if i > 0 && POSITION_MARKERS.contains(&tokens[i - 1]) {
            NUMBER_WORDS
                .iter()
                .position(|w| w == token)
                .or_else(|| token.parse::<usize>().ok().and_then(|n| n.checked_sub(1)))
        } else {
            None
        };
        if let Some(idx) = candidate
            && idx < len
            && !out.contains(&idx)
        {
            out.push(idx);
        }
    }
    out
}

fn content_words<'a>(tokens: &[&'a str]) -> Vec<&'a str> {
    tokens
        .iter()
        .copied()
        .filter(|w| !in_pipe_list(FILLER_WORDS, w))
        .collect()
}

fn contains_subslice(haystack: &[&str], needle: &[&str]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

fn collect_dates(tokens: &[&str], today: NaiveDate) -> Vec<NaiveDate> {
    if let Some(d) = parse_due(&tokens.join(" "), today) {
        return vec![d];
    }
    let mut dates = Vec::new();
    let mut push = |d: Option<NaiveDate>| {
        if let Some(date) = d
            && !dates.contains(&date)
        {
            dates.push(date);
        }
    };
    let mut i = 0;
    while i < tokens.len() {
        let t = tokens[i];
        if t == "next"
            && let Some(day) = tokens.get(i + 1).and_then(|w| w.parse::<Weekday>().ok())
        {
            let offset = i64::from(day.num_days_from_monday());
            push(Some(next_week(today) + Duration::days(offset)));
            i += 2;
        } else if let Some(day) = parse_day_token(t)
            && let Some((month, step)) = month_after_day(tokens, i)
        {
            push(parse_day_month(day, month, today));
            i += step;
        } else if let Some(day) = in_pipe_list(MONTHS, t)
            .then(|| tokens.get(i + 1).and_then(|w| parse_day_token(w)))
            .flatten()
        {
            push(parse_day_month(day, t, today));
            i += 2;
        } else if t == "today" || t == "tomorrow" || t.parse::<Weekday>().is_ok() {
            push(parse_due(t, today));
            i += 1;
        } else {
            if let Some(day) = parse_ordinal_number(t).filter(|n| (1..=31).contains(n)) {
                push(next_day_of_month(day as u32, today));
            }
            i += 1;
        }
    }
    dates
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
            match_answer("Monday", &choices, today),
            MatchResult::Matched(Answer::Choice(1))
        );
        assert_eq!(
            match_answer("the second one", &choices, today),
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
