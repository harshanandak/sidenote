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
use std::{collections::VecDeque, thread, time::Duration};

const FIELD: &str = "transcribe-search";
const TOAST_FOR: Duration = Duration::from_secs(6);
const PROGRESS_EVERY: Duration = Duration::from_millis(500);
const LIST_ROWS: f32 = 7.0;
/// The languages listed first, in this order. The rest wait behind "More languages".
const USUAL: [&str; 3] = ["en", "hi", "te"];
const STOPPED_EARLY: &str =
    "Sidenote could not finish transcribing. The transcript has not changed.";

const RESTORE: &str = "Restore previous transcript";

pub(super) struct Picker {
    restore: bool,
    restore_only: bool,
    meeting: String,
    trigger: String,
    /// `None` until the downloaded models have been looked up.
    languages: Option<Result<Vec<Language>, NoLanguages>>,
    pub(super) search: TextEdit,
    chosen: Option<Language>,
    /// "More languages" was pressed.
    more: bool,
}

struct Run {
    first: bool,
    meeting: String,
    language: &'static str,
    handle: Handle,
    shown: u8,
}

#[derive(Default)]
pub(in crate::ui) struct TranscribeUi {
    pub(super) picker: Option<Picker>,
    pub(in crate::ui) status: Option<(String, retranscribe::TranscriptStatus)>,
    actions: Option<(String, bool, bool)>,
    request: u64,
    run: Option<Run>,
    restoring: bool,
    finished: VecDeque<String>,
}

pub enum Msg {
    Actions(u64, String, bool, bool),
    Languages(Result<Vec<Language>, NoLanguages>),
    Finished(Result<bool, Failure>),
    Restored(Result<(), Failure>),
}

impl State {
    pub(in crate::ui) fn refresh_transcript_status(&mut self) {
        self.transcribe.status = self
            .current()
            .filter(|m| m.device.is_none())
            .map(|m| (m.id.clone(), retranscribe::transcript_status(&m.id)));
    }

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
        if self.transcribe.run.as_ref().is_some_and(|run| run.first) {
            Some("A meeting is being transcribed")
        } else if self.transcribe.run.is_some() {
            Some("A meeting is being transcribed again")
        } else if self.transcribe.restoring {
            Some("Restoring\u{2026}")
        } else if self.hex_recording() || self.native_recording_active() {
            Some("Finish the current recording first")
        } else {
            None
        }
    }

    pub(in crate::ui) fn check_transcribe_actions(&mut self, id: &str) {
        self.transcribe.actions = None;
        self.transcribe.request += 1;
        let request = self.transcribe.request;
        let Some(m) = self
            .current()
            .filter(|m| m.id == id && m.device.is_none())
            .cloned()
        else {
            return;
        };
        self.transcribe_work(move || {
            let audio = retranscribe::has_audio(&m);
            let previous = retranscribe::has_previous(&m);
            Msg::Actions(request, m.id, audio, previous)
        });
    }

    fn pick_language(&mut self, id: &str, trigger: &str, restore: bool, restore_only: bool) {
        self.more_menu = None;
        let mut search = TextEdit::new("");
        search.focused = true;
        self.transcribe.picker = Some(Picker {
            restore,
            restore_only,
            meeting: id.into(),
            trigger: trigger.into(),
            languages: None,
            search,
            chosen: None,
            more: false,
        });
        if !restore_only
            && !self.transcribe_work(|| Msg::Languages(retranscribe::available_languages()))
        {
            self.transcribe_message(Msg::Languages(Err(NoLanguages::Unknown)));
        }
    }

    fn start_transcribing(&mut self, tx: &mut Tx) {
        let Some(picker) = &self.transcribe.picker else {
            return;
        };
        let Some(language) = chosen(picker, &listed(picker).0) else {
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
        let first = picker.trigger == "meeting-transcribe";
        self.transcribe.picker = None;
        let Some(meeting) = meeting else {
            return;
        };
        let handle = Handle::default();
        self.transcribe.run = Some(Run {
            first,
            meeting: meeting.id.clone(),
            language: language.name,
            handle: handle.clone(),
            shown: 0,
        });
        tx.announce(
            if first {
                format!("Transcribing in {}", language.name)
            } else {
                format!("Transcribing again in {}", language.name)
            },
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
            Msg::Actions(request, id, audio, previous) => {
                if request == self.transcribe.request {
                    self.transcribe.actions = Some((id, audio, previous));
                }
                return;
            }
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
                        let mut words = if run.first {
                            format!("Transcribed in {}.", run.language)
                        } else {
                            format!("Transcribed again in {}.", run.language)
                        };
                        if !complete {
                            words.push_str(" Some audio could not be transcribed.");
                        }
                        if !run.first
                            && self
                                .meetings
                                .iter()
                                .any(|m| m.id == run.meeting && m.has_summary())
                        {
                            words.push_str(" The summary still uses the old transcript.");
                        }
                        words
                    }
                    Err(Failure::Cancelled) if run.first => "Stopped.".into(),
                    Err(Failure::Failed(words)) if run.first => words
                        .replace(" The transcript has not changed.", "")
                        .replace(" Its transcript has not changed.", "")
                        .replace("transcribe this meeting again", "transcribe this meeting")
                        .replace("transcribed again", "transcribed")
                        .replace("transcribe it again", "transcribe it")
                        .replace("Transcribe it again", "Transcribe it"),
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
        self.transcribe.finished.push_back(words);
        self.request_refresh();
    }

    /// Shows the next finished message once no toast is up, and redraws while a run is going.
    /// True when the window changed.
    pub(in crate::ui) fn transcribe_tick(&mut self, tx: &mut Tx) -> bool {
        let mut changed = false;
        if self.toast_slot_free()
            && let Some(words) = self.transcribe.finished.pop_front()
        {
            tx.announce(words.as_str(), rune::LiveRegion::Polite);
            self.show_toast_for(words, TOAST_FOR, tx);
            changed = true;
        }
        if let Some(run) = &mut self.transcribe.run {
            tx.wake_after(PROGRESS_EVERY);
            let percent = run.handle.percent();
            changed |= std::mem::replace(&mut run.shown, percent) != percent;
        }
        changed
    }
}

/// The languages on show, and those waiting behind "More languages". A search looks through all
/// of them, and a picked language never waits.
fn listed(picker: &Picker) -> (Vec<Language>, Vec<Language>) {
    let place = |language: &Language| USUAL.iter().position(|code| *code == language.code);
    let mut all: Vec<Language> = picker
        .languages
        .iter()
        .flatten()
        .flatten()
        .copied()
        .collect();
    all.sort_by_key(|language| place(language).unwrap_or(USUAL.len()));
    let wanted = sidenote::core::normalize_search_text(&picker.search.text);
    if !wanted.is_empty() {
        all.retain(|language| {
            sidenote::core::normalize_search_text(language.name).contains(&wanted)
        });
        return (all, Vec::new());
    }
    if picker.more || !all.iter().any(|language| place(language).is_some()) {
        return (all, Vec::new());
    }
    all.into_iter()
        .partition(|language| place(language).is_some() || picker.chosen == Some(*language))
}

/// The picked language while it is on show, or the only one a search leaves.
fn chosen(picker: &Picker, shown: &[Language]) -> Option<Language> {
    let picked = picker.chosen.filter(|language| shown.contains(language));
    picked.or(match shown {
        [only] if !picker.search.text.trim().is_empty() => Some(*only),
        _ => None,
    })
}

pub(in crate::ui) fn needs_check(m: &Meeting) -> bool {
    m.device.is_none() && m.interrupted && m.lines.is_empty()
}

/// Whether notes must wait: the saved words are still being checked, or there are none to use.
pub(in crate::ui) fn notes_blocked(s: &State, m: &Meeting) -> bool {
    needs_check(m) && !words_saved(s, m)
}

/// Whether the check found words in the recording's folder, even when the page has no lines.
pub(super) fn words_saved(s: &State, m: &Meeting) -> bool {
    matches!(&s.transcribe.status, Some((id, status)) if id == &m.id && status.saved_words)
}

pub(in crate::ui) fn missing_reason(s: &State, m: &Meeting) -> Option<&'static str> {
    if !needs_check(m) || s.selected.as_ref() != Some(&m.id) {
        return None;
    }
    match &s.transcribe.status {
        Some((id, status)) if id == &m.id => status.interruption,
        _ => Some("Checking the recording…"),
    }
}

pub(super) fn missing_notice(s: &State, m: &Meeting, message: &'static str, p: Palette) -> El {
    let mut notice = col().items_start().pt(Space::X16).gap(Space::X8).child(
        roles::SMALL
            .wrap(message, p.ink)
            .key("meeting-missing-transcript"),
    );
    if message == core::notes::queue::MISSING_TEXT {
        let id = m.id.clone();
        notice = notice.child(
            button("Transcribe meeting", ButtonVariant::Neutral, p)
                .key("meeting-transcribe")
                .disabled(s.transcribe_busy().is_some())
                .on_press(move |s: &mut State| {
                    s.pick_language(&id, "meeting-transcribe", false, false)
                }),
        );
    }
    notice
}

pub(super) fn menu_rows(s: &State, m: &Meeting, p: Palette) -> Vec<El> {
    let Some((id, audio, previous)) = &s.transcribe.actions else {
        return vec![];
    };
    let restore_only = !audio || missing_reason(s, m).is_some();
    if id != &m.id || (restore_only && !previous) {
        return vec![];
    }
    let previous = *previous;
    let busy = s.transcribe_busy();
    let name = if restore_only {
        RESTORE
    } else {
        "Transcribe in another language"
    };
    let mut entry = menu_row(name, p, busy, None, None).key("transcribe-again");
    if busy.is_some() {
        entry = entry.disabled(true).focusable(false).layer_opacity(0.5);
    }
    let (id, trigger) = (m.id.clone(), format!("more-meeting-{}-button", m.id));
    vec![
        entry.on_press(move |s: &mut State| s.pick_language(&id, &trigger, previous, restore_only)),
    ]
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

fn language_key(language: Language) -> String {
    format!("transcribe-language-{}", language.code)
}

pub(in crate::ui) fn overlay(s: &State, k: &DialogKit, p: Palette, layer: &mut Vec<El>) {
    let Some(picker) = &s.transcribe.picker else {
        return;
    };
    let restore = picker.restore.then(|| {
        let id = picker.meeting.clone();
        row().child(
            button(RESTORE, ButtonVariant::Ghost, p)
                .key("transcribe-restore")
                .disabled(s.transcribe_busy().is_some())
                .on_press(move |s: &mut State| {
                    close(s);
                    s.restore_transcript(&id);
                }),
        )
    });
    let cancel = button("Cancel", ButtonVariant::Ghost, p)
        .key("transcribe-close")
        .on_press(close);
    if picker.restore_only {
        dialog(
            ("transcribe-dialog", RESTORE, &picker.trigger),
            [roles::SECTION.wrap(RESTORE, p.ink)]
                .into_iter()
                .chain(restore)
                .chain([row().justify_end().child(cancel)]),
            close,
            p,
            layer,
        );
        return;
    }
    let (shown, waiting) = listed(picker);
    let chosen = chosen(picker, &shown);
    let rows: Vec<_> = shown
        .into_iter()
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
            .key(language_key(language))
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
    let more = waiting.first().map(|&first| {
        row().child(
            button("More languages", ButtonVariant::Ghost, p)
                .key("transcribe-more")
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    if let Some(picker) = &mut s.transcribe.picker {
                        picker.more = true;
                        tx.focus(language_key(first), true);
                    }
                }),
        )
    });
    let mut go = button("Transcribe", ButtonVariant::Primary, p)
        .key("transcribe-start")
        .on_press(|s: &mut State, tx: &mut Tx| s.start_transcribing(tx));
    if chosen.is_none() {
        go = go.disabled(true).focusable(false).layer_opacity(0.5);
    }
    let (title, description) = if picker.trigger == "meeting-transcribe" {
        (
            "Transcribe meeting",
            "Choose the recording’s language. Sidenote transcribes the audio on this device.",
        )
    } else {
        (
            "Transcribe in another language",
            "Reads the saved audio again on this device. Your notes stay as they are, and you can restore the current transcript.",
        )
    };
    let top = [
        roles::SECTION.wrap(title, p.ink),
        roles::SMALL.wrap(description, p.soft),
        dialog_field(
            &picker.search,
            (FIELD, "Search languages"),
            field,
            State::start_transcribing,
            k,
            p,
        ),
        list,
    ];
    let actions = row().gap(Space::X8).justify_end().child(cancel).child(go);
    dialog(
        ("transcribe-dialog", title, &picker.trigger),
        top.into_iter().chain(more).chain(restore).chain([actions]),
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
            first: false,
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
        restore: false,
        restore_only: false,
        trigger: format!("more-meeting-{id}-button"),
        meeting: id,
        languages: Some(Ok(languages.into())),
        search: TextEdit::new(""),
        chosen: Some(languages[4]),
        more: false,
    });
}

#[cfg(test)]
#[path = "transcribe_toast_tests.rs"]
mod toast_tests;
