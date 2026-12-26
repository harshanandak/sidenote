//! Naming a transcript's speakers: press a name, then rename it everywhere or only here.
use super::*;
use crate::ui::kit::{
    button::{ButtonVariant, button},
    chip::{ChipVariant, chip as name_chip},
    dialog::{dialog, dialog_field},
    segmented::{SegmentedVariant, segment, segment_label, segmented_track},
};
use sidenote::core::speaker_labels::{self, Change, Words};
use sidenote::core::{
    graph::{PersonCore, PersonName, key},
    recognition::{ActionBand, DecisionKind, RecognitionCache, ScoredSuggestion},
};
use std::ops::RangeInclusive;

const MAX_SUGGESTED: usize = 6;

pub(in crate::ui) struct Naming {
    meeting: String,
    shown: String,
    words: Words,
    target: Option<speaker_labels::Target>,
    ranked: Vec<(String, String, String)>,
    /// The seconds the pressed paragraph covers, when its lines have times to find them by.
    seconds: Option<RangeInclusive<u64>>,
    here: bool,
    given: bool,
    others: Vec<String>,
    pub(super) edit: TextEdit,
    error: Option<String>,
    trigger: String,
}

/// What pressing a paragraph's name can change: its own seconds, or only the whole speaker.
/// `None` when neither can be named. The original view keeps its own times, which are not the
/// saved lines' times, so it has no seconds to name. A saved transcript without times can't carry
/// names.
pub(super) fn target(
    lines: &[core::Line],
    para: &paragraphs::Paragraph,
    original: bool,
) -> Option<(usize, Option<RangeInclusive<u64>>)> {
    let who = &lines[para.first].who;
    if who.is_empty() || (!original && lines[para.first].seconds.is_none()) {
        return None;
    }
    let seconds = lines[para.first]
        .seconds
        .zip(lines[para.last].seconds)
        .filter(|(first, last)| !original && first <= last)
        .map(|(first, last)| first..=last);
    (seconds.is_some() || who != "You").then_some((para.first, seconds))
}

/// Makes a speaker's name in the transcript open the dialog. `row` is the key of its transcript
/// row: focus goes back to the first control in it, because names in every row share one key.
pub(super) fn pressable_name(
    name: El,
    who: &str,
    row: String,
    (index, seconds): (usize, Option<RangeInclusive<u64>>),
    p: Palette,
) -> El {
    let shown = who.to_owned();
    pressable(name)
        .label(format!("Name speaker {who}"))
        .hover(p.chip)
        .focus_ring(Space::X2, Space::X1, p.accent)
        .on_press(move |s: &mut State| s.name_speaker(index, &shown, seconds.clone(), &row))
}

struct HintMemo {
    lines: Arc<[core::Line]>,
    recognition_hash: String,
    candidates: Vec<(String, String)>,
    disk_stamp: Option<(String, String)>,
}

#[derive(Default)]
pub(in crate::ui) struct Suggestions {
    meeting: String,
    rows: Vec<ScoredSuggestion>,
    hint: Option<Hint>,
    memo: Option<HintMemo>,
}

pub(super) struct Hint {
    index: usize,
    raw: String,
    name: String,
    second: u64,
}

fn eligible(r: &ScoredSuggestion, raw: &str) -> bool {
    r.decision == DecisionKind::SpeakerTurn
        && r.target_speaker.as_deref() == Some(raw)
        && r.score >= 55
        && matches!(
            r.band,
            ActionBand::Suggest | ActionBand::Picker | ActionBand::AutoLinked
        )
}

fn first_unbound<'a>(
    rows: &'a [ScoredSuggestion],
    bound: &[(String, String)],
    ambiguous: impl Fn(&str) -> bool,
) -> Vec<&'a str> {
    let mut seen = std::collections::HashSet::new();
    rows.iter()
        .filter_map(|r| {
            let raw = r.target_speaker.as_deref()?;
            (eligible(r, raw)
                && !ambiguous(raw)
                && !bound.iter().any(|(id, _)| id == raw)
                && seen.insert(raw))
            .then_some(raw)
        })
        .collect()
}

fn unnamed(who: &str) -> bool {
    matches!(who, "Them" | "Speaker")
}

/// Whether `who` stands in for a name nobody has given yet, so it is never offered as one.
fn placeholder(who: &str) -> bool {
    unnamed(who) || core::is_number_label(who)
}

pub(super) fn hint<'a>(s: &'a State, m: &Meeting) -> Option<&'a Hint> {
    let data = &s.meeting_ui.suggestions;
    let h = data.hint.as_ref()?;
    let line = m.lines.get(h.index)?;
    (m.device.is_none()
        && data.meeting == m.id
        && unnamed(&line.who)
        && line.seconds == Some(h.second))
    .then_some(h)
}

pub(super) fn suggestion_chip(s: &State, m: &Meeting, p: Palette) -> Option<El> {
    let h = hint(s, m)?;
    let (index, second, raw, id) = (h.index, h.second, h.raw.clone(), m.id.clone());
    let label = format!("Maybe {}?", h.name);
    Some(
        pressable(name_chip(label.clone(), ChipVariant::Quiet, p))
            .key("speaker-suggestion")
            .label(label)
            .hover(p.chip)
            .on_press(move |s: &mut State| {
                let Some(m) = s.current().filter(|m| m.id == id) else {
                    return;
                };
                let Some(current) = hint(s, m) else { return };
                if current.index != index || current.second != second || current.raw != raw {
                    return;
                }
                let Some(t) = speaker_labels::line_target(m, index) else {
                    return;
                };
                if t.raw_speaker.as_deref() == Some(raw.as_str())
                    && speaker_labels::person_id(&m.folder, Some(second), Some(&raw), &t.shown)
                        .is_none()
                {
                    s.name_speaker(index, &t.shown, Some(second..=second), "speaker-suggestion");
                }
            }),
    )
}

impl State {
    pub(in crate::ui) fn refresh_speaker_suggestions(&mut self) {
        let Some(m) = self.current().filter(|m| m.device.is_none()) else {
            self.meeting_ui.suggestions = Suggestions::default();
            return;
        };
        let (mut rows, recognition_hash) =
            RecognitionCache::load_meeting(&core::state_dir(), &m.id).unwrap_or_default();
        rows.sort_by_key(|r| std::cmp::Reverse(r.score));
        let has_unnamed = m
            .lines
            .iter()
            .any(|line| line.seconds.is_some() && unnamed(&line.who));
        let candidates: Vec<(String, String)> = if has_unnamed && !rows.is_empty() {
            first_unbound(&rows, &[], |raw| {
                speaker_labels::is_ambiguous_raw_speaker(m, raw)
            })
            .into_iter()
            .filter_map(|raw| {
                let (_, name, _) = self.ranked_for(&rows, raw).into_iter().next()?;
                Some((raw.to_owned(), name))
            })
            .collect()
        } else {
            Vec::new()
        };
        if candidates.is_empty() {
            self.meeting_ui.suggestions = Suggestions {
                meeting: m.id.clone(),
                rows,
                hint: None,
                memo: None,
            };
            return;
        }
        let cacheable = !speaker_labels::is_joined(m);
        let disk_stamp = cacheable
            .then(|| speaker_labels::suggestion_disk_stamp(&m.folder))
            .flatten();
        if cacheable
            && self.meeting_ui.suggestions.meeting == m.id
            && self.meeting_ui.suggestions.rows == rows
            && self
                .meeting_ui
                .suggestions
                .memo
                .as_ref()
                .is_some_and(|memo| {
                    Arc::ptr_eq(&memo.lines, &m.lines)
                        && memo.recognition_hash == recognition_hash
                        && memo.candidates == candidates
                        && memo.disk_stamp.is_some()
                        && memo.disk_stamp == disk_stamp
                })
        {
            return;
        }
        let (hint, computed) = match self.speaker_hint(m, &rows, &candidates) {
            Ok(hint) => (hint, true),
            Err(()) => (None, false),
        };
        let memo = (computed && cacheable && disk_stamp.is_some()).then(|| HintMemo {
            lines: Arc::clone(&m.lines),
            recognition_hash,
            candidates,
            disk_stamp,
        });
        self.meeting_ui.suggestions = Suggestions {
            meeting: m.id.clone(),
            rows,
            hint,
            memo,
        };
    }

    fn speaker_hint(
        &self,
        m: &Meeting,
        rows: &[ScoredSuggestion],
        candidates: &[(String, String)],
    ) -> Result<Option<Hint>, ()> {
        if rows.is_empty() || candidates.is_empty() {
            return Ok(None);
        }
        let text = core::file_reads::text(
            &m.folder.join("english-transcript.md"),
            core::live::ROLLING_MAX_BYTES,
        )
        .map_err(|_| ())?;
        let view = speaker_labels::SuggestionView::new(m, text).ok_or(())?;
        let bound = view.bound();
        Ok(
            first_unbound(rows, &bound, |raw| !view.raw_speaker_unique(raw))
                .into_iter()
                .find_map(|raw| {
                    let (_, name) = candidates.iter().find(|(candidate, _)| candidate == raw)?;
                    let (index, second) =
                        m.lines.iter().enumerate().find_map(|(index, line)| {
                            let second = line.seconds?;
                            (unnamed(&line.who)
                                && view.raw_speaker(index) == Some(raw)
                                && view.person(second, raw, &line.who).is_none()
                                && view.target(index)?.raw_speaker.as_deref() == Some(raw))
                            .then_some((index, second))
                        })?;
                    Some(Hint {
                        index,
                        raw: raw.into(),
                        name: name.clone(),
                        second,
                    })
                }),
        )
    }

    fn ranked_for(&self, rows: &[ScoredSuggestion], raw: &str) -> Vec<(String, String, String)> {
        let mut ranked = Vec::new();
        for r in rows.iter().filter(|r| eligible(r, raw)) {
            let Some(id) = &r.candidate_person_id else {
                continue;
            };
            let (id, conflict) = self.graph.resolve_person_id(id);
            if conflict
                || ranked.iter().any(|(other, _, _)| other == &id)
                || self.graph.people.get(&id).is_some_and(|p| p.data.hidden)
            {
                continue;
            }
            let Some(name) = self
                .graph
                .person_names
                .get(&id)
                .filter(|name| !placeholder(&name.data.display_name))
            else {
                continue;
            };
            ranked.push((
                id,
                name.data.display_name.clone(),
                r.evidence
                    .first()
                    .cloned()
                    .unwrap_or_else(|| "Suggested match".into()),
            ));
            if ranked.len() == 3 {
                break;
            }
        }
        ranked
    }

    fn name_speaker(
        &mut self,
        index: usize,
        shown: &str,
        seconds: Option<RangeInclusive<u64>>,
        trigger: &str,
    ) {
        let Some(m) = self.current().filter(|m| m.device.is_none()) else {
            return;
        };
        let mut others: Vec<String> = Vec::new();
        for line in m.lines.iter() {
            if !line.who.is_empty() && line.who != shown && !others.contains(&line.who) {
                others.push(line.who.clone());
            }
        }
        let target = seconds
            .as_ref()
            .and_then(|_| speaker_labels::line_target(m, index))
            .filter(|t| t.shown == shown);
        if seconds.is_some() && target.is_none() && speaker_labels::is_joined(m) {
            return;
        }
        let ranked = target
            .as_ref()
            .and_then(|t| t.raw_speaker.as_deref())
            .filter(|_| self.meeting_ui.suggestions.meeting == m.id)
            .filter(|raw| !speaker_labels::is_ambiguous_raw_speaker(m, raw))
            .map(|raw| self.ranked_for(&self.meeting_ui.suggestions.rows, raw))
            .unwrap_or_default();
        let you = shown == "You";
        let mut edit = TextEdit::new(if you || placeholder(shown) { "" } else { shown });
        edit.focused = true;
        self.meeting_ui.naming = Some(Naming {
            meeting: m.id.clone(),
            given: speaker_labels::is_given(&m.folder, shown),
            shown: shown.into(),
            words: Words::of(&m.transcript_raw),
            target,
            ranked,
            here: you,
            seconds,
            others,
            edit,
            error: None,
            trigger: trigger.into(),
        });
    }

    fn change_speaker(&mut self, reset: bool, tx: &mut Tx) {
        self.save_speaker(reset, None, tx);
    }

    fn save_speaker(&mut self, reset: bool, person: Option<(&str, &str)>, tx: &mut Tx) {
        let Some(naming) = &self.meeting_ui.naming else {
            return;
        };
        let Some(m) = self
            .meetings
            .iter()
            .find(|m| m.id == naming.meeting && m.device.is_none())
        else {
            self.meeting_ui.naming = None;
            return;
        };
        let name = person
            .map_or(naming.edit.text.trim(), |(_, name)| name)
            .to_owned();
        let change = match &naming.seconds {
            Some(seconds) if reset && naming.here => Change::ResetLines(seconds.clone()),
            _ if reset => Change::Reset,
            Some(seconds) if naming.here => Change::Lines(seconds.clone(), name),
            _ => Change::Everywhere(name),
        };
        let result = match person {
            Some((id, _)) => {
                let Some(target) = &naming.target else { return };
                speaker_labels::change_target(m, target, change, Some(id))
            }
            None => match &naming.target {
                Some(target) => speaker_labels::change_target(m, target, change, None),
                None => speaker_labels::change(m, &naming.shown, naming.words, change),
            },
        };
        match result {
            Ok(()) => {
                self.meeting_ui.suggestions.hint = None;
                self.meeting_ui.suggestions.memo = None;
                self.meeting_ui.naming = None;
                self.request_refresh();
                let done = if reset {
                    "Original speaker name restored"
                } else {
                    "Speaker name saved"
                };
                self.show_toast(done, tx);
            }
            Err(error) => {
                tx.announce(error.as_str(), rune::LiveRegion::Assertive);
                if let Some(naming) = &mut self.meeting_ui.naming {
                    naming.error = Some(error);
                }
            }
        }
    }
}

fn close(s: &mut State) {
    s.meeting_ui.naming = None;
}

/// The open dialog's box. A late key after it closes lands in an unused one.
fn field(s: &mut State) -> &mut TextEdit {
    match &mut s.meeting_ui.naming {
        Some(naming) => &mut naming.edit,
        None => &mut s.transcript_jump,
    }
}

fn scope(naming: &Naming, p: Palette) -> El {
    const REGULAR: SegmentedVariant = SegmentedVariant::Regular;
    let choices = [(false, "Every line"), (true, "Only here")].map(|(here, name)| {
        let on = naming.here == here;
        let label = segment_label(name, on, REGULAR, p);
        segment("speaker-scope", label, None, on, REGULAR, p)
            .key(if here { "speaker-here" } else { "speaker-all" })
            .label(name)
            .focus_selected(on)
            .focus_ring(Space::X2, Space::X1, p.accent)
            .on_press(move |s: &mut State| {
                if let Some(naming) = &mut s.meeting_ui.naming {
                    naming.here = here;
                    naming.error = None;
                }
            })
    });
    segmented_track(choices, REGULAR, p)
        .label("Which lines to rename")
        .self_start()
}

/// Other speakers in the meeting, so one person heard as two can be merged with a press.
fn suggestions(naming: &Naming, p: Palette) -> Option<El> {
    let names: Vec<_> = naming
        .others
        .iter()
        .filter(|name| naming.here || !matches!(name.as_str(), "You" | "Them"))
        .filter(|name| !core::is_number_label(name))
        .take(MAX_SUGGESTED)
        .map(|name| {
            let pick = name.clone();
            pressable(name_chip(name.as_str(), ChipVariant::Quiet, p))
                .key(format!("speaker-pick-{name}"))
                .hover(p.button_hover)
                .focus_ring(Space::X2, Space::X1, p.accent)
                .on_press(move |s: &mut State| {
                    if let Some(naming) = &mut s.meeting_ui.naming {
                        naming.edit = TextEdit::new(&pick);
                        naming.edit.focused = true;
                    }
                })
        })
        .collect();
    (!names.is_empty()).then(|| {
        row()
            .key("speaker-suggestions")
            .flex_wrap()
            .gap(Space::X6)
            .children(names)
    })
}

fn pick(id: String, name: String, hint: &str, p: Palette) -> El {
    pressable(
        row()
            .gap(Space::X8)
            .items_center()
            .child(roles::SECTION.wrap(&name, p.ink))
            .child(roles::SMALL.wrap(hint, p.soft)),
    )
    .key(format!("speaker-person-{id}"))
    .hover(p.chip)
    .focus_ring(Space::X2, Space::X1, p.accent)
    .on_press(move |s: &mut State, tx: &mut Tx| s.save_speaker(false, Some((&id, &name)), tx))
}

fn people(s: &State, n: &Naming, p: Palette) -> Vec<El> {
    let mut rows: Vec<_> = n
        .ranked
        .iter()
        .map(|(id, name, hint)| pick(id.clone(), name.clone(), hint, p))
        .collect();
    let typed = n.edit.text.trim().to_owned();
    if n.target.as_ref().is_none_or(|t| t.raw_speaker.is_none())
        || typed.is_empty()
        || placeholder(&typed)
    {
        return rows;
    }
    let q = typed.to_lowercase();
    let mut exact = false;
    let mut matches = Vec::new();
    let mut aliases = std::collections::BTreeMap::<String, bool>::new();
    for (key, alias) in &s.graph.person_aliases {
        let Some((source, _)) = key.split_once(':') else {
            continue;
        };
        if !alias.data.active {
            continue;
        }
        let value = alias.data.value.to_lowercase();
        if value.contains(&q) {
            *aliases
                .entry(s.graph.resolve_person_id(source).0)
                .or_default() |= value == q;
        }
    }
    for (id, r) in &s.graph.person_names {
        if s.graph.resolve_person_id(id) != (id.clone(), false)
            || s.graph.people.get(id).is_some_and(|p| p.data.hidden)
        {
            continue;
        }
        let name = &r.data.display_name;
        if placeholder(name) {
            continue;
        }
        let lower = name.to_lowercase();
        let same = lower == q || aliases.get(id) == Some(&true);
        exact |= same;
        if (lower.contains(&q) || aliases.contains_key(id))
            && !n.ranked.iter().any(|(other, _, _)| other == id)
        {
            matches.push((!same, id, name))
        }
    }
    matches.sort_by_key(|m| m.0);
    rows.extend(
        matches
            .into_iter()
            .take(6)
            .map(|(_, id, name)| pick(id.clone(), name.clone(), "", p)),
    );
    if !exact {
        rows.push(
            button(
                format!("+ Create person \"{typed}\""),
                ButtonVariant::Ghost,
                p,
            )
            .key("speaker-create")
            .on_press(move |s: &mut State, tx: &mut Tx| {
                if !s.current().is_some_and(|m| {
                    m.device.is_none()
                        && s.meeting_ui.naming.as_ref().is_some_and(|n| {
                            n.meeting == m.id
                                && n.target.as_ref().is_some_and(|t| t.raw_speaker.is_some())
                        })
                }) {
                    return;
                }
                let typed = match speaker_labels::speaker_name(&typed) {
                    Ok(typed) => typed,
                    Err(e) => {
                        if let Some(n) = &mut s.meeting_ui.naming {
                            n.error = Some(e)
                        }
                        return;
                    }
                };
                let store = &s.tasks.store;
                let id = format!(
                    "p-{}",
                    blake3::hash(
                        format!("{}-{:?}", typed, std::time::SystemTime::now()).as_bytes()
                    )
                    .to_hex()
                );
                let create = || {
                    store.update_graph(key::<PersonCore>(&[&id])?, |_| {})?;
                    store.update_graph(key::<PersonName>(&[&id])?, |n| {
                        n.display_name = typed.clone()
                    })?;
                    store.graph_snapshot()
                };
                match create() {
                    Ok(graph) => {
                        s.graph = graph;
                        s.save_speaker(false, Some((&id, &typed)), tx)
                    }
                    Err(e) => {
                        if let Some(n) = &mut s.meeting_ui.naming {
                            n.error = Some(e.to_string())
                        }
                    }
                }
            }),
        );
    }
    rows
}

pub(in crate::ui) fn overlay(s: &State, k: &crate::ui::kit::Kit, p: Palette, layer: &mut Vec<El>) {
    let Some(naming) = &s.meeting_ui.naming else {
        return;
    };
    let mut body = vec![
        roles::SECTION.wrap(format!("Name {}", naming.shown), p.ink),
        dialog_field(
            &naming.edit,
            ("speaker-name-field", "Speaker name"),
            field,
            |s, tx| s.change_speaker(false, tx),
            k,
            p,
        ),
    ];
    let picks = people(s, naming, p);
    if picks.is_empty() {
        body.extend(suggestions(naming, p));
    }
    body.extend(picks);
    if naming.seconds.is_some() && naming.shown != "You" {
        body.push(scope(naming, p));
    }
    if let Some(error) = &naming.error {
        body.push(
            roles::SMALL
                .wrap(error, p.danger)
                .key("speaker-name-error")
                .role("alert"),
        );
    }
    let reset = naming.given.then(|| {
        button("Reset", ButtonVariant::Ghost, p)
            .key("speaker-reset")
            .help("Go back to the name in the recording")
            .on_press(|s: &mut State, tx: &mut Tx| s.change_speaker(true, tx))
    });
    body.push(
        row()
            .gap(Space::X8)
            .items_center()
            .children(reset)
            .child(el().grow(1.0))
            .child(
                button("Cancel", ButtonVariant::Ghost, p)
                    .key("speaker-cancel")
                    .on_press(close),
            )
            .child(
                button("Save", ButtonVariant::Primary, p)
                    .key("speaker-save")
                    .on_press(|s: &mut State, tx: &mut Tx| s.change_speaker(false, tx)),
            ),
    );
    dialog(
        ("speaker-name", "Name speaker", &naming.trigger),
        body,
        close,
        p,
        layer,
    );
}

/// The open meeting with the dialog over its first other speaker.
pub(in crate::ui) fn scene(s: &mut State) {
    let found = s.current().and_then(|m| {
        let (index, line) = m
            .lines
            .iter()
            .enumerate()
            .find(|(_, line)| line.who != "You")?;
        Some((index, line.who.clone(), line.seconds))
    });
    if let Some((index, who, at)) = found {
        s.set_meeting_tab(Tab::Transcript);
        s.name_speaker(
            index,
            &who,
            at.map(|at| at..=at),
            "line-0/transcript-speaker",
        );
        if let Some(n) = &mut s.meeting_ui.naming {
            n.ranked = vec![
                (
                    "fixture-1".into(),
                    "Priya Rao".into(),
                    "Calendar attendee".into(),
                ),
                ("fixture-2".into(), "Sam Lee".into(), "Roster alias".into()),
            ];
        }
    }
}

pub(in crate::ui) fn scene_chip(s: &mut State) {
    s.meeting_ui.tabs = false;
    let m = &mut s.meetings[0];
    m.lines =
        core::parse_transcript("[00:00:02.000] Them (English): Let us review the launch plan.")
            .into();
    s.meeting_ui.suggestions = Suggestions {
        meeting: m.id.clone(),
        hint: Some(Hint {
            index: 0,
            raw: "s2".into(),
            name: "Priya Rao".into(),
            second: 2,
        }),
        ..Default::default()
    };
}

#[cfg(test)]
mod rail_tests {
    use super::*;

    #[test]
    fn chip_skips_bound_and_ineligible_turns_and_keeps_raw_ids_separate() {
        let row = |raw: &str, score, band| ScoredSuggestion {
            decision: DecisionKind::SpeakerTurn,
            target_speaker: Some(raw.into()),
            candidate_key: raw.into(),
            candidate_person_id: Some(format!("person-{raw}")),
            candidate_name: None,
            candidate_email: None,
            candidate_org: None,
            score,
            band,
            sources: vec![],
            evidence: vec![],
        };
        let rows = [
            row("s4", 100, ActionBand::Authoritative),
            row("s5", 99, ActionBand::Suppressed),
            row("s2", 90, ActionBand::Suggest),
            row("s3", 55, ActionBand::Picker),
            row("s6", 54, ActionBand::Suggest),
            row("s7", 96, ActionBand::AutoLinked),
        ];
        let bound = vec![("s2".into(), "person-s2".into())];
        assert_eq!(first_unbound(&rows, &bound, |_| false), ["s3", "s7"]);
        assert_eq!(first_unbound(&rows, &[], |_| false), ["s2", "s3", "s7"]);
        assert_eq!(first_unbound(&rows, &[], |raw| raw == "s2"), ["s3", "s7"]);
        assert!(!eligible(&rows[2], "s3"));
    }

    #[test]
    fn refresh_suggestions_skips_redundant_reads_and_invalidates_on_changes() {
        if crate::ui::isolated_process::run(
            "SIDENOTE_SPEAKER_SUGGESTIONS_TEST",
            std::thread::current().name().unwrap(),
            |_| {},
        ) {
            return;
        }
        crate::test_paths::isolate();
        crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);

        let state_root = core::state_dir();
        let meetings_root = core::meetings_dir();
        let target_id = "1793955600000-1";
        let folder = meetings_root.join(target_id);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("manifest.json"), r#"{"status":"complete"}"#).unwrap();
        std::fs::write(
            folder.join("english-summary.json"),
            r#"{"title":"Long roadmap review"}"#,
        )
        .unwrap();
        let mut transcript = String::with_capacity(3000 * 64);
        for i in 0..3000usize {
            let sec = i * 2 + 2;
            let speaker = if i == 1500 { "s2" } else { "You" };
            transcript.push_str(&format!(
                "[{:02}:{:02}:{:02}.000] {speaker} (English): Synthetic line {i} covering quarterly milestones.\n",
                sec / 3600,
                (sec / 60) % 60,
                sec % 60
            ));
        }
        std::fs::write(folder.join("english-transcript.md"), &transcript).unwrap();

        let mut cache = RecognitionCache::default();
        for i in 0..177usize {
            let id = format!("179395560{i:04}-1");
            cache.meetings.insert(
                id,
                vec![ScoredSuggestion {
                    decision: DecisionKind::SpeakerTurn,
                    target_speaker: Some("s2".into()),
                    candidate_key: format!("person-{i}"),
                    candidate_person_id: Some(format!("p-{i}")),
                    candidate_name: Some(format!("Person {i}")),
                    candidate_email: Some(format!("person{i}@example.com")),
                    candidate_org: Some("Example".into()),
                    score: 90,
                    band: ActionBand::Suggest,
                    sources: vec!["calendar".into()],
                    evidence: vec!["Calendar attendee".into()],
                }],
            );
        }
        cache.save_if_changed(&state_root).unwrap();

        let meeting = Meeting::load(&folder).unwrap();
        let mut s = State::new();
        s.meetings = vec![meeting];
        s.selected = Some(target_id.into());
        Arc::make_mut(&mut s.graph).person_names.insert(
            "p-0".into(),
            meetings_domain::entity::Register::new(
                meetings_domain::PERSONAL_WORKSPACE_ID,
                PersonName {
                    display_name: "Priya Nair".into(),
                    locked: false,
                    updated_at: "2026-12-17T00:00:00Z".into(),
                },
            ),
        );

        let before_alloc = crate::bench_alloc::allocated_bytes();
        let before_start = std::time::Instant::now();
        for _ in 0..40 {
            let m = s.current().unwrap();
            let mut rows = RecognitionCache::load(&state_root)
                .ok()
                .and_then(|mut c| c.meetings.remove(&m.id))
                .unwrap_or_default();
            rows.sort_by_key(|r| std::cmp::Reverse(r.score));
            let text = core::file_reads::text(
                &m.folder.join("english-transcript.md"),
                core::live::ROLLING_MAX_BYTES,
            )
            .unwrap();
            let lines = core::parse_transcript(&text);
            let view = speaker_labels::SuggestionView::new(m, text).unwrap();
            let bound = view.bound();
            let found = first_unbound(&rows, &bound, |_| false)
                .into_iter()
                .find_map(|raw| {
                    lines
                        .iter()
                        .enumerate()
                        .find(|(_, l)| l.who == raw)
                        .map(|(idx, _)| idx)
                });
            assert_eq!(found, Some(1500));
        }
        let before_ms = before_start.elapsed().as_secs_f64() * 1000.0;
        let before_kb = (crate::bench_alloc::allocated_bytes() - before_alloc) as f64 / 1024.0;

        s.refresh_speaker_suggestions();
        let first_hint = hint(&s, s.current().unwrap()).unwrap();
        assert_eq!(first_hint.index, 1500);
        assert_eq!(first_hint.raw, "s2");
        assert_eq!(first_hint.name, "Priya Nair");
        assert_eq!(first_hint.second, 3002);

        let after_alloc = crate::bench_alloc::allocated_bytes();
        let after_start = std::time::Instant::now();
        let scope = core::file_reads::Scope::begin();
        for _ in 0..40 {
            s.refresh_speaker_suggestions();
        }
        let after_reads = scope.stats().reads;
        drop(scope);
        let after_ms = after_start.elapsed().as_secs_f64() * 1000.0;
        let after_kb = (crate::bench_alloc::allocated_bytes() - after_alloc) as f64 / 1024.0;
        eprintln!(
            "10WH speaker_suggestions 40x (177 meetings, 3000 lines): before={before_ms:.2}ms ({before_kb:.0} KB) after={after_ms:.2}ms ({after_kb:.0} KB, reads={after_reads})"
        );
        assert_eq!(after_reads, 0);
        assert!(
            after_kb * 10.0 <= before_kb,
            "expected >=10x allocation reduction: before={before_kb:.0}KB after={after_kb:.0}KB"
        );

        Arc::make_mut(&mut s.graph)
            .person_names
            .get_mut("p-0")
            .unwrap()
            .data
            .display_name = "Priya Rao".into();
        s.refresh_speaker_suggestions();
        assert_eq!(hint(&s, s.current().unwrap()).unwrap().name, "Priya Rao");

        std::fs::write(
            folder.join("speaker-labels.json"),
            r#"{"schema":2,"names":{"s2":"Priya Rao"},"people":{"s2":"p-0"}}"#,
        )
        .unwrap();
        s.refresh_speaker_suggestions();
        assert!(hint(&s, s.current().unwrap()).is_none());

        crate::ui::isolated_process::acknowledge_pass();
    }
}
