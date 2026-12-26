//! Close protection for unsaved Memory proposal comments and claim edits.
use super::MemState;
use crate::ui::{
    State,
    edit_worker::Job,
    kit::{
        button::{ButtonVariant, button},
        dialog::dialog,
        tokens::Space,
    },
    roles,
    tasks::AfterSave,
    theme::Palette,
};
use rune::{El, Tx, el, row};

#[derive(Default)]
pub(in crate::ui) struct CloseGuard {
    pub(in crate::ui) open: bool,
    pub(in crate::ui) saving: bool,
    pub(super) settled: bool,
    pub(super) error: Option<String>,
}

impl CloseGuard {
    pub(super) fn reset(&mut self) {
        self.open = false;
        self.saving = false;
        self.settled = false;
        self.error = None;
    }
}

impl MemState {
    pub(super) fn dirty_edit(&self) -> Option<&str> {
        if !self.editing {
            return None;
        }
        let id = self.cursor.as_deref()?;
        let saved = self
            .edit_base
            .as_ref()
            .filter(|r| r.id == id)
            .or_else(|| self.records.iter().find(|r| r.id == id))
            .and_then(|r| r.text.as_deref())
            .unwrap_or_default();
        (self.edit.text != saved).then_some(id)
    }

    pub(in crate::ui) fn has_unsaved_draft(&self) -> bool {
        self.dirty_proposal().is_some() || self.dirty_edit().is_some()
    }
}

impl State {
    pub(in crate::ui) fn memory_close(&mut self) -> bool {
        if !self.memory.has_unsaved_draft() && !self.memory.close_guard.saving {
            self.memory.close_guard.reset();
            return true;
        }
        if !self.on_memory() && self.config.features.memory {
            self.go_home();
            self.memory_open = true;
            if self.memory.dirty_edit().is_some() {
                self.memory.panel = true;
            }
        }
        self.memory.close_guard.open = true;
        false
    }

    pub(in crate::ui) fn memory_close_stay(&mut self) {
        self.tasks.closing = None;
        self.memory.close_guard.reset();
    }

    pub(in crate::ui) fn memory_close_discard(&mut self, tx: &mut Tx) {
        if self.memory.close_guard.saving {
            return;
        }
        if self.memory.dirty_proposal().is_some() {
            self.memory.cancel_comment();
        }
        if self.memory.dirty_edit().is_some() {
            self.cancel_memory_edit();
        }
        self.memory.close_guard.reset();
        self.resume_after_draft(tx);
    }

    pub(in crate::ui) fn memory_close_save(&mut self, tx: &mut Tx) {
        if self.memory.close_guard.saving {
            return;
        }
        self.memory.close_guard.error = None;
        if !self.memory.has_unsaved_draft() {
            self.memory.close_guard.reset();
            self.resume_after_draft(tx);
            return;
        }
        let comment = self
            .memory
            .dirty_proposal()
            .map(|pp| (pp.proposal.id.clone(), self.memory.comment.text.clone()));
        let edit = self
            .memory
            .dirty_edit()
            .map(|id| (id.to_owned(), self.memory.edit.text.clone()));
        let mut waiting_in_flight = false;
        let edit_job = if let Some((id, text)) = edit {
            if text.trim().is_empty() {
                let msg = "A claim needs some text.";
                self.memory.edit_sent = None;
                self.memory.errors.insert(id, msg.into());
                self.memory_close_failed(msg.into());
                return;
            }
            let Some(base) = self
                .memory
                .edit_base
                .clone()
                .filter(|r| r.id == id)
                .or_else(|| self.memory.record(&id).cloned())
            else {
                let msg = "This item is no longer available. Your changes are kept.";
                self.memory.errors.insert(id, msg.into());
                self.memory_close_failed(msg.into());
                return;
            };
            if self.edit_busy && self.memory.edit_sent.as_deref() == Some(text.as_str()) {
                waiting_in_flight = true;
                None
            } else {
                Some((id, base, text))
            }
        } else {
            None
        };
        let mut started = waiting_in_flight;
        if let Some((id, text)) = comment {
            self.cancel_rewrite(&id);
            self.publish_edit(Job::MemoryComment {
                store: self.memory_store(),
                id,
                comment: text,
            });
            started = true;
        }
        if let Some((id, base, text)) = edit_job {
            self.memory.record_retries.remove(&id);
            self.memory.edit_sent = Some(text.clone());
            self.publish_edit(Job::Memory {
                store: self.memory_store(),
                base: Box::new(base),
                text,
                session: self.memory.editor_generation,
            });
            started = true;
        }
        if started {
            self.memory.close_guard.saving = true;
        }
    }

    pub(in crate::ui) fn memory_close_note_error(&mut self, error: String) {
        if self.memory.close_guard.saving {
            self.memory_close_failed(error);
        }
    }

    /// The prompt stays open with the error. A waiting install is dropped; a close goes on
    /// once a later answer settles the text.
    fn memory_close_failed(&mut self, error: String) {
        self.memory.close_guard.saving = false;
        self.memory.close_guard.error = Some(error);
        if matches!(self.tasks.closing, Some(AfterSave::Install(_))) {
            self.tasks.closing = None;
        }
    }

    pub(in crate::ui) fn memory_close_after_edit(&mut self) {
        if !self.memory.close_guard.saving {
            return;
        }
        if !self.memory.has_unsaved_draft() {
            self.memory.close_guard.reset();
            self.memory.close_guard.settled = true;
        } else if !self.edit_busy {
            self.memory_close_failed("Could not save. Your changes are kept. Try again.".into());
        }
    }

    pub(in crate::ui) fn memory_close_tick(&mut self, tx: &mut Tx) -> bool {
        if std::mem::take(&mut self.memory.close_guard.settled) {
            self.resume_after_draft(tx);
            return true;
        }
        if self.memory.close_guard.open
            && !self.memory.close_guard.saving
            && !self.memory.has_unsaved_draft()
        {
            self.memory_close_stay();
            return true;
        }
        false
    }
}

pub(in crate::ui) fn overlay(s: &State, p: Palette, layer: &mut Vec<El>) {
    if !s.memory.close_guard.open {
        return;
    }
    let dirty_comment = s.memory.dirty_proposal().is_some();
    let dirty_edit = s.memory.dirty_edit().is_some();
    let saving = s.memory.close_guard.saving;
    if !dirty_comment && !dirty_edit && !saving {
        return;
    }
    let (title, summary, trigger) = match (dirty_comment, dirty_edit) {
        (true, false) => (
            "Save your Memory comment before quitting?",
            "You have an unsaved comment on a Memory proposal. Save it before quitting, discard it, or stay to keep editing.",
            "memory-comment-input",
        ),
        (false, true) => (
            "Save your Memory edit before quitting?",
            "You have an unsaved edit to a Memory claim. Save it before quitting, discard it, or stay to keep editing.",
            "mem-edit",
        ),
        _ => (
            "Save your Memory changes before quitting?",
            "You have unsaved text in Memory. Save it before quitting, discard it, or stay to keep editing.",
            "memory-landing",
        ),
    };
    let mut body = vec![
        roles::SECTION.wrap(title, p.ink),
        roles::SMALL.wrap(summary, p.soft),
    ];
    if let Some(error) = &s.memory.close_guard.error {
        body.push(roles::SMALL.medium().wrap(error, p.warn).role("alert"));
    }
    let mut discard = button("Discard", ButtonVariant::Danger, p)
        .key("memory-close-discard")
        .on_press(State::memory_close_discard);
    let mut save = button(
        if saving { "Saving..." } else { "Save" },
        ButtonVariant::Primary,
        p,
    )
    .key("memory-close-save")
    .on_press(State::memory_close_save);
    if saving {
        discard = discard.disabled(true).focusable(false).layer_opacity(0.5);
        save = save.disabled(true).focusable(false).layer_opacity(0.5);
    }
    let stay = button("Stay", ButtonVariant::Ghost, p)
        .key("memory-close-stay")
        .on_press(State::memory_close_stay);
    body.push(
        row()
            .gap(Space::X8)
            .items_center()
            .child(discard)
            .child(el().grow(1.0))
            .child(stay)
            .child(save),
    );
    dialog(
        ("memory-close-dialog", title, trigger),
        body,
        State::memory_close_stay,
        p,
        layer,
    );
}
