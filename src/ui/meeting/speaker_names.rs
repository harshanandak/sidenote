//! Naming a transcript's speakers: press a name, then rename it everywhere or only here.
use super::*;
use crate::ui::kit::{
    button::{ButtonVariant, button},
    chip::{ChipVariant, chip as name_chip},
    dialog::{dialog, dialog_field},
    segmented::{SegmentedVariant, segment, segment_label, segmented_track},
};
use sidenote::core::speaker_labels::{self, Change, Words};
use std::ops::RangeInclusive;

const MAX_SUGGESTED: usize = 6;

pub(in crate::ui) struct Naming {
    meeting: String,
    shown: String,
    words: Words,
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
) -> Option<Option<RangeInclusive<u64>>> {
    let who = &lines[para.first].who;
    if who.is_empty() || (!original && lines[para.first].seconds.is_none()) {
        return None;
    }
    let seconds = lines[para.first]
        .seconds
        .zip(lines[para.last].seconds)
        .filter(|(first, last)| !original && first <= last)
        .map(|(first, last)| first..=last);
    (seconds.is_some() || who != "You").then_some(seconds)
}

/// Makes a speaker's name in the transcript open the dialog.
pub(super) fn pressable_name(
    name: El,
    who: &str,
    row: &str,
    seconds: Option<RangeInclusive<u64>>,
    p: Palette,
) -> El {
    let (shown, trigger) = (who.to_owned(), format!("{row}/transcript-speaker"));
    pressable(name)
        .label(format!("Name speaker {who}"))
        .hover(p.chip)
        .focus_ring(Space::X2, Space::X1, p.accent)
        .on_press(move |s: &mut State| s.name_speaker(&shown, seconds.clone(), &trigger))
}

impl State {
    fn name_speaker(&mut self, shown: &str, seconds: Option<RangeInclusive<u64>>, trigger: &str) {
        let Some(m) = self.current().filter(|m| m.device.is_none()) else {
            return;
        };
        let mut others: Vec<String> = Vec::new();
        for line in m.lines.iter() {
            if !line.who.is_empty() && line.who != shown && !others.contains(&line.who) {
                others.push(line.who.clone());
            }
        }
        let you = shown == "You";
        let mut edit = TextEdit::new(if you || shown == "Them" { "" } else { shown });
        edit.focused = true;
        self.meeting_ui.naming = Some(Naming {
            meeting: m.id.clone(),
            given: speaker_labels::is_given(&m.folder, shown),
            shown: shown.into(),
            words: Words::of(&m.transcript_raw),
            here: you,
            seconds,
            others,
            edit,
            error: None,
            trigger: trigger.into(),
        });
    }

    fn change_speaker(&mut self, reset: bool, tx: &mut Tx) {
        let Some(naming) = &self.meeting_ui.naming else {
            return;
        };
        let Some(m) = self.meetings.iter().find(|m| m.id == naming.meeting) else {
            self.meeting_ui.naming = None;
            return;
        };
        let name = naming.edit.text.trim().to_owned();
        let change = match &naming.seconds {
            Some(seconds) if reset && naming.here => Change::ResetLines(seconds.clone()),
            _ if reset => Change::Reset,
            Some(seconds) if naming.here => Change::Lines(seconds.clone(), name),
            _ => Change::Everywhere(name),
        };
        match speaker_labels::change(m, &naming.shown, naming.words, change) {
            Ok(()) => {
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
    body.extend(suggestions(naming, p));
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
        let line = m.lines.iter().find(|line| line.who != "You")?;
        Some((line.who.clone(), line.seconds))
    });
    if let Some((who, at)) = found {
        s.set_meeting_tab(Tab::Transcript);
        s.name_speaker(&who, at.map(|at| at..=at), "line-0/transcript-speaker");
    }
}
