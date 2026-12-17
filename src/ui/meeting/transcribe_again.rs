//! Transcribing a saved meeting again in another language: the picker, the running job and what
//! it says when it ends. The work itself is `core::retranscribe`, on its own thread.
use super::*;
use crate::ui::{
    Event, icons,
    kit::{
        Kit as DialogKit,
        button::{ButtonVariant, button},
        chip::{ChipVariant, chip as status_chip},
        dialog::{dialog, dialog_field},
        menu::menu_item,
        tokens::Size as KitSize,
    },
    widgets::menu_row,
};
use rune::ScrollSpec;
use sidenote::core::retranscribe::{self, Failure, Handle, Language, NoLanguages};
use std::{thread, time::Duration};

const FIELD: &str = "transcribe-search";
const TOAST_FOR: Duration = Duration::from_secs(6);
const PROGRESS_EVERY: Duration = Duration::from_millis(500);
const LIST_ROWS: f32 = 7.0;
const STOPPED_EARLY: &str =
    "Sidenote could not finish transcribing. The transcript has not changed.";

pub(super) struct Picker {
    meeting: String,
    trigger: String,
    /// `None` until the downloaded models have been looked up.
    languages: Option<Result<Vec<Language>, NoLanguages>>,
    pub(super) search: TextEdit,
    chosen: Option<Language>,
}

struct Run {
    meeting: String,
    language: &'static str,
    handle: Handle,
    shown: u8,
}

#[derive(Default)]
pub(in crate::ui) struct TranscribeUi {
    pub(super) picker: Option<Picker>,
    run: Option<Run>,
    restoring: bool,
    finished: Option<String>,
}

pub enum Msg {
    Languages(Result<Vec<Language>, NoLanguages>),
    Finished(Result<bool, Failure>),
    Restored(Result<(), Failure>),
}

impl State {
    fn transcribe_work(&self, work: impl FnOnce() -> Msg + Send + 'static) -> bool {
        let (events, waker) = (self.events_tx.clone(), self.waker.clone());
        thread::Builder::new()
            .name("transcribe-again".into())
            .spawn(move || {
                let _ = events.send(Event::TranscribeAgain(work()));
                if let Some(waker) = waker {
                    waker();
                }
            })
            .is_ok()
    }

    fn transcribe_busy(&self) -> Option<&'static str> {
        if self.transcribe.run.is_some() {
            Some("A meeting is being transcribed again")
        } else if self.transcribe.restoring {
            Some("Restoring\u{2026}")
        } else if self.hex_recording() || self.native_recording_active() {
            Some("Finish the current recording first")
        } else {
            None
        }
    }

    fn pick_language(&mut self, id: &str, trigger: &str) {
        self.more_menu = None;
        let mut search = TextEdit::new("");
        search.focused = true;
        self.transcribe.picker = Some(Picker {
            meeting: id.into(),
            trigger: trigger.into(),
            languages: None,
            search,
            chosen: None,
        });
        if !self.transcribe_work(|| Msg::Languages(retranscribe::available_languages())) {
            self.transcribe_message(Msg::Languages(Err(NoLanguages::Unknown)));
        }
    }

    fn start_transcribing(&mut self, tx: &mut Tx) {
        let Some(picker) = &self.transcribe.picker else {
            return;
        };
        let Some(language) = chosen(picker) else {
            return;
        };
        if let Some(reason) = self.transcribe_busy() {
            self.show_toast_for(reason, TOAST_FOR, tx);
            return;
        }
        let meeting = self
            .meetings
            .iter()
            .find(|m| m.id == picker.meeting)
            .cloned();
        self.transcribe.picker = None;
        let Some(meeting) = meeting else {
            return;
        };
        let handle = Handle::default();
        self.transcribe.run = Some(Run {
            meeting: meeting.id.clone(),
            language: language.name,
            handle: handle.clone(),
            shown: 0,
        });
        tx.announce(
            format!("Transcribing again in {}", language.name),
            rune::LiveRegion::Polite,
        );
        let started = self.transcribe_work(move || {
            let run = std::panic::AssertUnwindSafe(|| {
                retranscribe::run(&meeting, language.code, &handle)
            });
            Msg::Finished(
                std::panic::catch_unwind(run)
                    .unwrap_or_else(|_| Err(Failure::Failed(STOPPED_EARLY.into()))),
            )
        });
        if !started {
            self.transcribe_message(Msg::Finished(Err(Failure::Failed(STOPPED_EARLY.into()))));
        }
    }

    fn restore_transcript(&mut self, id: &str) {
        self.more_menu = None;
        let Some(meeting) = self.meetings.iter().find(|m| m.id == id).cloned() else {
            return;
        };
        self.transcribe.restoring = true;
        if !self.transcribe_work(move || Msg::Restored(retranscribe::restore(&meeting))) {
            self.transcribe_message(Msg::Restored(Err(Failure::Failed(
                "Could not restore the previous transcript. Try again.".into(),
            ))));
        }
    }

    pub(in crate::ui) fn transcribe_message(&mut self, message: Msg) {
        let words = match message {
            Msg::Languages(languages) => {
                if let Some(picker) = &mut self.transcribe.picker {
                    picker.languages = Some(languages);
                }
                return;
            }
            Msg::Finished(result) => {
                let Some(run) = self.transcribe.run.take() else {
                    return;
                };
                match result {
                    Ok(complete) => {
                        let mut words = format!("Transcribed again in {}.", run.language);
                        if !complete {
                            words.push_str(" Some audio could not be transcribed.");
                        }
                        if self
                            .meetings
                            .iter()
                            .any(|m| m.id == run.meeting && m.has_summary())
                        {
                            words.push_str(" The summary still uses the old transcript.");
                        }
                        words
                    }
                    Err(Failure::Cancelled) => "Stopped. The transcript has not changed.".into(),
                    Err(Failure::Failed(words)) => words,
                }
            }
            Msg::Restored(result) => {
                self.transcribe.restoring = false;
                match result {
                    Ok(()) => "Previous transcript restored.".into(),
                    Err(Failure::Failed(words)) => words,
                    Err(Failure::Cancelled) => return,
                }
            }
        };
        self.transcribe.finished = Some(words);
        self.request_refresh();
    }

    /// Shows how a run ended once no toast with an Undo is up, and redraws while one is going.
    /// True when the window changed.
    pub(in crate::ui) fn transcribe_tick(&mut self, tx: &mut Tx) -> bool {
        let undo = self.toast.is_some()
            && (self.delete_ui.undo.is_some()
                || self.memory.settle_toast_action.is_some()
                || self.memory.bulk_toast_action);
        if !undo && let Some(words) = self.transcribe.finished.take() {
            tx.announce(words.as_str(), rune::LiveRegion::Polite);
            self.show_toast_for(words, TOAST_FOR, tx);
            return true;
        }
        let Some(run) = &mut self.transcribe.run else {
            return false;
        };
        tx.wake_after(PROGRESS_EVERY);
        let percent = run.handle.percent();
        std::mem::replace(&mut run.shown, percent) != percent
    }
}

fn matching(picker: &Picker) -> impl Iterator<Item = Language> {
    let wanted = picker.search.text.trim().to_lowercase();
    picker
        .languages
        .iter()
        .flatten()
        .flatten()
        .copied()
        .filter(move |language| language.name.to_lowercase().contains(&wanted))
}

/// The picked language while the search still shows it, or the only one the search leaves.
fn chosen(picker: &Picker) -> Option<Language> {
    let mut found = matching(picker);
    matching(picker)
        .find(|language| picker.chosen == Some(*language))
        .or_else(|| found.next().filter(|_| found.next().is_none()))
}

pub(super) fn menu_rows(s: &State, m: &Meeting, p: Palette) -> Vec<El> {
    let busy = s.transcribe_busy();
    let entry = |name: &str, key: &str| {
        let entry = menu_row(name, p, busy, None, None).key(key);
        if busy.is_some() {
            entry.disabled(true).focusable(false).layer_opacity(0.5)
        } else {
            entry
        }
    };
    let mut rows = Vec::new();
    if retranscribe::has_audio(m) {
        let (id, trigger) = (m.id.clone(), format!("more-meeting-{}-button", m.id));
        rows.push(
            entry("Transcribe in another language", "transcribe-again")
                .on_press(move |s: &mut State| s.pick_language(&id, &trigger)),
        );
    }
    if retranscribe::has_previous(m) {
        let id = m.id.clone();
        rows.push(
            entry("Restore previous transcript", "transcribe-restore")
                .on_press(move |s: &mut State| s.restore_transcript(&id)),
        );
    }
    rows
}

/// The running job on its meeting's page.
pub(super) fn progress(s: &State, m: &Meeting, p: Palette) -> Option<El> {
    let run = s
        .transcribe
        .run
        .as_ref()
        .filter(|run| run.meeting == m.id)?;
    let (stopping, saving) = (run.handle.cancelled(), run.handle.saving());
    let words = if saving {
        "Saving the new transcript\u{2026}".to_owned()
    } else if stopping {
        "Stopping\u{2026}".to_owned()
    } else {
        format!("Transcribing in {} \u{b7} {}%", run.language, run.shown)
    };
    let stop = (!stopping && !saving).then(|| {
        button("Cancel", ButtonVariant::Ghost, p)
            .key("transcribe-cancel")
            .label("Cancel transcribing")
            .on_press(|s: &mut State| {
                if let Some(run) = &s.transcribe.run {
                    run.handle.cancel();
                }
            })
    });
    Some(
        row()
            .key("transcribe-progress")
            .gap(Space::X4)
            .items_center()
            .child(status_chip(words, ChipVariant::Quiet, p).role("status"))
            .children(stop),
    )
}

fn close(s: &mut State) {
    s.transcribe.picker = None;
}

/// The open picker's search. A late key after it closes lands in an unused box.
fn field(s: &mut State) -> &mut TextEdit {
    match &mut s.transcribe.picker {
        Some(picker) => &mut picker.search,
        None => &mut s.transcript_jump,
    }
}

pub(in crate::ui) fn overlay(s: &State, k: &DialogKit, p: Palette, layer: &mut Vec<El>) {
    let Some(picker) = &s.transcribe.picker else {
        return;
    };
    let chosen = chosen(picker);
    let rows: Vec<_> = matching(picker)
        .map(|language| {
            let on = chosen == Some(language);
            menu_item(
                language.name,
                None,
                on.then_some(&*icons::CHECK),
                None,
                false,
                p,
            )
            .key(format!("transcribe-language-{}", language.code))
            .role("radio")
            .focus_selected(on)
            .hover(p.chip)
            .focus_highlight(p.chip)
            .on_press(move |s: &mut State| {
                if let Some(picker) = &mut s.transcribe.picker {
                    picker.chosen = Some(language);
                }
            })
        })
        .collect();
    let empty = match &picker.languages {
        None => Some("Checking your speech models\u{2026}"),
        Some(Err(NoLanguages::NoModel)) => {
            Some("No speech model is downloaded. Get one in Settings, then come back.")
        }
        Some(Err(NoLanguages::NoWorker)) => {
            Some("Sidenote's speech worker is missing. Reinstall Sidenote, then come back.")
        }
        Some(Err(NoLanguages::Unknown)) => {
            Some("Could not check your speech models. Close this and try again.")
        }
        Some(Ok(_)) if rows.is_empty() => {
            Some("No language matches. Another speech model may have it.")
        }
        Some(Ok(_)) => None,
    };
    let list = match empty {
        Some(words) => roles::SMALL
            .wrap(words, p.soft)
            .key("transcribe-empty")
            .role("status"),
        None => col()
            .key("transcribe-languages")
            .role("radiogroup")
            .label("Language")
            .focus_group()
            .w_full()
            .max_h(KitSize::NAV * LIST_ROWS)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .children(rows),
    };
    let mut go = button("Transcribe", ButtonVariant::Primary, p)
        .key("transcribe-start")
        .on_press(|s: &mut State, tx: &mut Tx| s.start_transcribing(tx));
    if chosen.is_none() {
        go = go.disabled(true).focusable(false).layer_opacity(0.5);
    }
    let body = [
        roles::SECTION.wrap("Transcribe in another language", p.ink),
        roles::SMALL.wrap(
            "Reads the saved audio again on this device. Your notes stay as they are, and you can restore the current transcript.",
            p.soft,
        ),
        dialog_field(
            &picker.search,
            (FIELD, "Search languages"),
            field,
            State::start_transcribing,
            k,
            p,
        ),
        list,
        row()
            .gap(Space::X8)
            .justify_end()
            .child(
                button("Cancel", ButtonVariant::Ghost, p)
                    .key("transcribe-close")
                    .on_press(close),
            )
            .child(go),
    ];
    dialog(
        (
            "transcribe-dialog",
            "Transcribe in another language",
            &picker.trigger,
        ),
        body,
        close,
        p,
        layer,
    );
}

/// The open meeting with the picker over it, or with a run on its page.
pub(in crate::ui) fn scene(s: &mut State, running: bool) {
    let Some(id) = s.current().map(|m| m.id.clone()) else {
        return;
    };
    if running {
        s.transcribe.run = Some(Run {
            meeting: id,
            language: "Hindi",
            handle: Handle::default(),
            shown: 0,
        });
        return;
    }
    let languages = [
        ("en", "English"),
        ("es", "Spanish"),
        ("fr", "French"),
        ("de", "German"),
        ("hi", "Hindi"),
        ("te", "Telugu"),
        ("ta", "Tamil"),
        ("mr", "Marathi"),
    ]
    .map(|(code, name)| Language { code, name });
    s.transcribe.picker = Some(Picker {
        trigger: format!("more-meeting-{id}-button"),
        meeting: id,
        languages: Some(Ok(languages.into())),
        search: TextEdit::new(""),
        chosen: Some(languages[4]),
    });
}

#[cfg(test)]
#[path = "transcribe_toast_tests.rs"]
mod toast_tests;
