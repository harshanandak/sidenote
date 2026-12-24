//! An Ask answer that could not be saved stays in memory, under its own chat, until a save works.
//! Closing the app loses it.
use super::{keep_question_focus, message};
use crate::ui::{
    State,
    kit::{Kit, tokens::Space},
    theme::Palette,
    widgets::{ButtonRole, button, state::error_state},
};
use rune::{El, Tx, col};
use sidenote::core::{self, Message, Saved, chat_store::ChatStore};
use std::io;

pub(super) const TITLE: &str = "Could not save the answer.";
const BODY: &str =
    "Sidenote keeps it here until you close the app. Save it before you ask something else.";
const ELSEWHERE: &str = "Could not save an answer. Open its chat to try again.";
pub(super) const RETRY: &str = "ask-save-answer";

impl State {
    /// Saves an answer under `id`, or keeps it for another try. The id and time are fixed before
    /// the first try, because a save can report an error after its write reached the disk.
    pub(in crate::ui) fn save_answer(
        &mut self,
        id: &str,
        mut message: Message,
    ) -> io::Result<Saved> {
        message.at.get_or_insert_with(|| {
            chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
        });
        let result = self.write_answer(id, &mut message);
        if result.is_ok() {
            self.drop_unsaved_answer(id);
        } else {
            self.ask_settings.unsaved_answers.insert(id.into(), message);
        }
        result
    }

    fn write_answer(&self, id: &str, message: &mut Message) -> io::Result<Saved> {
        if message.id.is_none() {
            let ids = ChatStore::new_deferred_index(self.store.root.clone());
            message.id = Some(ids.new_message_id()?);
        }
        self.store.update(id, |saved| {
            if !saved.messages.iter().any(|m| m.id == message.id) {
                saved.messages.push(message.clone());
            }
        })
    }

    /// The kept answer of chat `id`, unless the open thread already shows it as saved. One without
    /// an id was never written.
    pub(super) fn unsaved_answer(&self, id: &str) -> Option<&Message> {
        self.ask_settings.unsaved_answers.get(id).filter(|kept| {
            kept.id.is_none() || !self.saved.messages.iter().any(|m| m.id == kept.id)
        })
    }

    /// Tries the kept answer of chat `id` again. True when nothing is left to save there.
    pub(in crate::ui) fn save_unsaved_answer(&mut self, id: &str) -> bool {
        let Some(message) = self.ask_settings.unsaved_answers.get(id).cloned() else {
            return true;
        };
        let _visibility = core::meeting_delete::read_visibility();
        let result = match core::meeting_delete::suppressed_ids(&self.store.root) {
            Ok(deleted) if deleted.contains(id) => {
                self.drop_unsaved_answer(id);
                return true;
            }
            Ok(_) => self.save_answer(id, message),
            Err(error) => Err(error),
        };
        match result {
            Ok(saved) => {
                if self.ask_key() == id {
                    self.saved = saved;
                    self.show_latest_question();
                }
                true
            }
            Err(_) => {
                self.thread_hidden = false;
                false
            }
        }
    }

    pub(in crate::ui) fn drop_unsaved_answer(&mut self, id: &str) {
        if self.ask_settings.unsaved_answers.remove(id).is_some()
            && self.ask_settings.unsaved_answers.is_empty()
            && self.notice.as_deref() == Some(ELSEWHERE)
        {
            self.notice = None;
        }
    }

    /// Says a save failed: in the thread when it is on screen, else in the page notice.
    pub(in crate::ui) fn report_unsaved_answer(&mut self, id: &str) {
        if !self.ask_settings.unsaved_answers.contains_key(id) {
            self.notice = Some(TITLE.into());
        } else if self.ask_key() == id && !self.ask_hidden {
            self.thread_hidden = false;
            self.show_latest_question();
        } else {
            self.notice = Some(ELSEWHERE.into());
        }
    }
}

/// The kept answer, drawn like a saved one, and the notice that saves it again.
pub(super) fn tail(s: &State, k: &Kit, id: &str, answer: &Message, p: Palette) -> [El; 2] {
    let chat = id.to_string();
    let retry = button("Try again", RETRY, ButtonRole::Secondary, p)
        .self_start()
        .on_press(move |s: &mut State, tx: &mut Tx| {
            s.save_unsaved_answer(&chat);
            keep_question_focus(s, tx);
        });
    [
        message(s, k, s.saved.messages.len(), answer, p),
        col()
            .w_full()
            .px(Space::X8)
            .pb(Space::X8)
            .child(error_state(TITLE, BODY, Some(retry), p).key("ask-unsaved-answer")),
    ]
}
