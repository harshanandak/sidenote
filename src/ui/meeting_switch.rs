use super::{PendingScroll, Saved, State, chats, core, meeting};
use std::{collections::HashMap, sync::mpsc};

#[derive(Default)]
pub(super) struct Switch {
    cache: HashMap<String, Saved>,
    cache_generation: u64,
    pending: Option<Pending>,
}

/// Each selection owns a new channel. Dropping its receiver also rejects A-B-A replies.
struct Pending {
    reply: mpsc::Receiver<Loaded>,
    id: Option<String>,
    key: String,
    thread: Option<String>,
    generation: u64,
    initial: Saved,
    refreshed: bool,
    opening: bool,
    return_key: Option<String>,
}

struct Loaded {
    saved: std::io::Result<Saved>,
    notes: bool,
    transcript: Option<core::retranscribe::TranscriptStatus>,
    suggestions: bool,
    missing_thread: bool,
}

impl Switch {
    pub(super) fn remember_return(&mut self, key: &str) {
        if let Some(pending) = &mut self.pending {
            pending.return_key = Some(key.to_owned());
        }
    }

    pub(super) fn loading(&self) -> bool {
        self.pending.is_some()
    }

    pub(super) fn cancel(&mut self) {
        self.pending = None;
    }

    pub(super) fn remember(&mut self, saved: HashMap<String, Saved>, generation: u64) {
        if let Some(pending) = &mut self.pending {
            pending.refreshed |= saved.contains_key(&pending.key);
        }
        self.cache_generation = generation;
        self.cache = saved;
    }
}

impl State {
    pub(super) fn begin_meeting_switch(&mut self, id: &str) {
        self.begin_saved_read(Some(id.to_owned()), true);
    }

    pub(super) fn reload_saved(&mut self) {
        let opening = self
            .current()
            .is_some_and(meeting::transcribe_again::needs_check)
            || self
                .meeting_switch
                .pending
                .as_ref()
                .is_some_and(|pending| pending.opening && pending.id == self.selected);
        self.begin_saved_read(self.selected.clone(), opening);
    }

    fn begin_saved_read(&mut self, id: Option<String>, opening: bool) {
        let key = self.ask_key();
        let scope = self.active_scoped_ask().map(chats::to_chat_scope);
        let thread = self.active_scoped_thread_id().map(str::to_owned);
        if let Some(handle) = &self.scan_tx {
            handle.invalidate_transcript();
        }
        self.transcribe.status = None;
        let generation = core::mutation_generation();
        if self.meeting_switch.cache_generation != generation {
            self.meeting_switch.cache.clear();
            self.meeting_switch.cache_generation = generation;
        }
        if self.ask_settings.loaded_scope != key {
            self.saved = self
                .meeting_switch
                .cache
                .get(&key)
                .cloned()
                .unwrap_or_default();
            if id.as_ref() == Some(&key)
                && let Some(checked) = self.tasks.checked.get(&key)
            {
                self.saved.checked.clone_from(checked);
            }
        }
        self.ask_settings.loaded_scope.clone_from(&key);
        self.show_latest_question();
        let local = self.current().is_some_and(|m| m.device.is_none());
        let notes = opening
            && self
                .current()
                .is_some_and(|m| !m.notes.is_empty() && !m.has_summary());
        let return_key = self
            .meeting_switch
            .pending
            .take()
            .filter(|old| old.id == id && old.key == key && old.thread == thread)
            .and_then(|old| old.return_key);
        let store = self.store.clone();
        let wake = self.waker.clone();
        let (send, reply) = mpsc::channel();
        self.meeting_switch.pending = Some(Pending {
            reply,
            id: id.clone(),
            key: key.clone(),
            thread: thread.clone(),
            generation,
            initial: self.saved.clone(),
            refreshed: false,
            opening,
            return_key: None,
        });
        if let Some(key) = return_key {
            self.return_to_answer(key);
        }
        if std::thread::Builder::new()
            .name("meeting-switch".into())
            .spawn(move || {
                let mut missing_thread = false;
                let saved = match (scope, thread) {
                    (None, _) => store.load(&key),
                    (Some(_), None) => Ok(Saved::default()),
                    (Some(scope), Some(thread)) => {
                        core::chat_store::ChatStore::new_deferred_index(store.root.clone())
                            .load_thread(&thread)
                            .map(|full| {
                                let full = full.filter(|full| full.meta.scope == scope);
                                missing_thread = full.is_none();
                                full.map(|full| Saved {
                                    messages: core::chat_store::to_ask_messages(&full.messages),
                                    ..Default::default()
                                })
                                .unwrap_or_default()
                            })
                    }
                };
                let id = id.as_deref().unwrap_or_default();
                let notes = notes
                    && core::meeting_parts::read(&core::state_dir(), id).is_ok_and(|m| {
                        m.is_some_and(|m| m.parts.is_empty() && m.pending_start_ms.is_none())
                    });
                let transcript = local.then(|| {
                    if opening {
                        core::retranscribe::recording_status(id)
                    } else {
                        core::retranscribe::transcript_status(id)
                    }
                });
                let suggestions = opening
                    && local
                    && core::recognition::RecognitionCache::load(&core::state_dir()).is_ok_and(
                        |cache| cache.meetings.get(id).is_some_and(|rows| !rows.is_empty()),
                    );
                if send
                    .send(Loaded {
                        saved,
                        notes,
                        transcript,
                        suggestions,
                        missing_thread,
                    })
                    .is_ok()
                    && let Some(wake) = wake
                {
                    wake();
                }
            })
            .is_err()
        {
            self.meeting_switch.cancel();
            self.notice = Some("Could not start loading the meeting.".into());
        }
    }

    pub(super) fn poll_meeting_switch(&mut self) -> bool {
        let Some(pending) = self.meeting_switch.pending.take() else {
            return false;
        };
        let loaded = match pending.reply.try_recv() {
            Ok(loaded) => loaded,
            Err(mpsc::TryRecvError::Empty) => {
                self.meeting_switch.pending = Some(pending);
                return false;
            }
            Err(mpsc::TryRecvError::Disconnected) => return false,
        };
        self.apply_meeting_switch(pending, loaded)
    }

    #[cfg(test)]
    pub(super) fn finish_meeting_switch(&mut self) {
        while let Some(pending) = self.meeting_switch.pending.take() {
            let loaded = pending.reply.recv().unwrap();
            assert!(self.apply_meeting_switch(pending, loaded));
        }
    }

    /// Loaded answers take room from the transcript, often after the jump's own retries ran out.
    fn recenter_cited_line(&mut self) {
        if self.meeting_tab == meeting::Tab::Transcript
            && let Some(line) = self.highlight
        {
            self.pending_scroll = Some(PendingScroll {
                key: format!("line-{line}"),
                center: true,
                left: 3,
            });
        }
    }

    /// Reads again when something was saved while the files were being read.
    fn apply_meeting_switch(&mut self, pending: Pending, loaded: Loaded) -> bool {
        if self.selected != pending.id
            || (pending.id.is_some() && self.current().is_none())
            || self.ask_key() != pending.key
            || self.ask_settings.loaded_scope != pending.key
            || self.active_scoped_thread_id() != pending.thread.as_deref()
        {
            return false;
        }
        if loaded.notes
            && self.meeting_tab == meeting::Tab::Summary
            && self
                .current()
                .is_some_and(|m| !m.notes.is_empty() && !m.has_summary())
        {
            self.meeting_tab = meeting::Tab::Notes;
        }
        if self.transcribe.status.is_none() && self.current().is_some_and(|m| m.device.is_none()) {
            self.transcribe.status = pending.id.clone().zip(loaded.transcript);
        }
        if !pending.refreshed && loaded.suggestions {
            self.refresh_speaker_suggestions();
        }
        if !pending.refreshed && self.saved == pending.initial {
            if pending.generation != core::mutation_generation() {
                self.begin_saved_read(pending.id, pending.opening);
                if let Some(key) = pending.return_key {
                    self.meeting_switch.remember_return(&key);
                }
                return true;
            }
            match loaded.saved {
                Ok(saved) => {
                    if loaded.missing_thread {
                        self.ask_settings.scoped_threads.remove(&pending.key);
                    }
                    if pending.id.as_ref() == Some(&pending.key) {
                        self.meeting_switch
                            .cache
                            .insert(pending.key.clone(), saved.clone());
                        self.tasks
                            .checked
                            .insert(pending.key, saved.checked.clone());
                    }
                    if self.saved != saved {
                        self.saved = saved;
                        self.show_latest_question();
                        self.recenter_cited_line();
                    }
                }
                Err(_) => {
                    self.notice.get_or_insert_with(|| {
                        "Could not read the saved ticks and answers. Check the app data folder."
                            .into()
                    });
                    return true;
                }
            }
        }
        if let Some(key) = pending.return_key {
            self.return_to_answer(key);
        }
        true
    }
}
