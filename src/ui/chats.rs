//! Persistent multi-turn Chats workspace with global, project and meeting scopes (Slice 5c).
use super::{
    Event, State, cards, icons,
    kit::{
        Kit,
        button::{ButtonVariant, button},
        chip::{ChipVariant, chip},
        dialog::dialog_field,
        empty_state::empty_state,
        segmented::{SegmentedVariant, segment, segment_label, segmented_track},
        tokens::{Radius, Size, Space},
    },
    projects_page::project_entries,
    refresh::{ChatSummary, ChatsIndex},
    roles,
    theme::{self, Palette},
    widgets::{dot, pressable, screen_header, wide_page_shell},
};
use meetings_domain::{
    PERSONAL_WORKSPACE_ID,
    chat::{ChatRole, MessageStatus},
};
use rune::{El, TextEdit, Tx, col, row, text};
use sidenote::core::{
    self, AskProgress,
    ask::Cancel,
    ask_scope::{
        AskScope, ScopeInputs, ScopeRequest, ScopedContextBuilder, ScopedRunOptions,
        is_local_connection, is_local_runner, spawn_with_options,
    },
    chat_store::{
        AppendOptions, ChatMessageRecord, ChatScope, ChatStore, ChatThreadFull, MessageProvenance,
        to_ask_messages,
    },
};
use std::{
    collections::HashMap,
    sync::{Arc, mpsc::Receiver},
    time::Instant,
};

/// Filter tabs for the Chats history sidebar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChatFilter {
    #[default]
    All,
    Pinned,
    Projects,
    Meetings,
}

impl ChatFilter {
    const ALL: [Self; 4] = [Self::All, Self::Pinned, Self::Projects, Self::Meetings];

    fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Pinned => "Pinned",
            Self::Projects => "Projects",
            Self::Meetings => "Meetings",
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::All => "chats-filter-all",
            Self::Pinned => "chats-filter-pinned",
            Self::Projects => "chats-filter-projects",
            Self::Meetings => "chats-filter-meetings",
        }
    }
}

/// Live streaming state for an in-flight persistent Chat reply.
pub struct ChatRun {
    pub thread_id: String,
    pub generation: u64,
    pub reply_msg_id: String,
    pub visibility: u64,
    pub cancel: Cancel,
    pub rx: Receiver<Result<String, String>>,
    pub text: String,
    pub runner: String,
    pub requested_model: Option<String>,
    pub endpoint_local: Option<bool>,
    pub reported_model: Option<String>,
    pub context_meeting_ids: Vec<String>,
    pub context_capped: bool,
    pub started: Instant,
}

/// Session state for the full-page Chats workspace.
#[derive(Default)]
pub struct ChatsUi {
    pub filter: ChatFilter,
    pub active: Option<ChatThreadFull>,
    pub composer: TextEdit,
    pub drafts: HashMap<String, String>,
    pub renaming: bool,
    pub rename_input: TextEdit,
    pub scope_picker: bool,
    pub scope_filter: TextEdit,
    pub running: Option<ChatRun>,
    pub unsaved_replies: Vec<ChatMessageRecord>,
    pub thread_errors: HashMap<String, String>,
    pub error: Option<String>,
    /// A history refresh changed the index but the open chat has not been reconciled yet.
    pub reconcile_pending: bool,
}

impl ChatsUi {
    pub(super) fn cancel_visibility_stale_run(&mut self, visibility: u64) -> bool {
        if !self
            .running
            .as_ref()
            .is_some_and(|run| run.visibility != visibility)
        {
            return false;
        }
        let Some(run) = self.running.take() else {
            return false;
        };
        run.cancel.stop();
        self.thread_errors.insert(
            run.thread_id,
            "A meeting was deleted while this chat was running. Ask again.".into(),
        );
        true
    }
}

pub(super) fn scope_short_label(scope: &ChatScope) -> &'static str {
    match scope {
        ChatScope::AllMeetings => "All notes",
        ChatScope::Meeting(_) => "Meeting",
        ChatScope::Project(_) => "Project",
        ChatScope::Team(_) => "Team",
        ChatScope::Organization(_) => "Organization",
        ChatScope::Person(_) => "Person",
        ChatScope::None => "None",
    }
}

fn to_ask_scope(scope: &ChatScope) -> AskScope {
    match scope {
        ChatScope::AllMeetings => AskScope::AllMeetings,
        ChatScope::Meeting(id) => AskScope::Meeting(id.clone()),
        ChatScope::Project(id) => AskScope::Project(id.clone()),
        ChatScope::Team(id) => AskScope::Team(id.clone()),
        ChatScope::Organization(id) => AskScope::Organization(id.clone()),
        ChatScope::Person(id) => AskScope::Person(id.clone()),
        ChatScope::None => AskScope::None,
    }
}

fn scope_display(s: &State, scope: &ChatScope) -> String {
    match scope {
        ChatScope::AllMeetings => "All notes".into(),
        ChatScope::Project(target) => {
            let name = project_entries(s)
                .into_iter()
                .find(|p| p.id == *target || p.name.eq_ignore_ascii_case(target))
                .map(|p| p.name)
                .unwrap_or_else(|| target.clone());
            format!("Project: {name}")
        }
        ChatScope::Meeting(id) => {
            let title = s
                .meetings
                .iter()
                .find(|m| m.id == *id)
                .map(|m| m.title.clone())
                .unwrap_or_else(|| id.clone());
            format!("Meeting: {title}")
        }
        ChatScope::Team(id) => {
            let name = s
                .graph
                .teams
                .get(id)
                .map(|t| t.data.name.clone())
                .unwrap_or_else(|| id.clone());
            format!("Team: {name}")
        }
        ChatScope::Organization(id) => {
            let name = s
                .orgs
                .orgs
                .get(id)
                .map(|o| o.data.name.clone())
                .unwrap_or_else(|| id.clone());
            format!("Org: {name}")
        }
        ChatScope::Person(id) => {
            let name = s
                .graph
                .person_names
                .get(id)
                .map(|n| n.data.display_name.clone())
                .unwrap_or_else(|| id.clone());
            format!("Person: {name}")
        }
        ChatScope::None => "No scope".into(),
    }
}

const PENDING_REPLY_WARNING: &str = "Save the pending reply above before sending another message.";

/// History for one Ask: everything up to and including the question this Send saved, so a
/// clock-skewed message from another device cannot become the final turn.
fn history_through_question(
    messages: &[ChatMessageRecord],
    question_id: &str,
) -> Option<Vec<core::Message>> {
    let end = messages.iter().position(|m| m.msg_id == question_id)?;
    Some(to_ask_messages(&messages[..=end]))
}

fn chat_store(s: &State) -> ChatStore {
    ChatStore::new_deferred_index(s.store.root.clone())
}

fn preview_line(text: &str) -> String {
    let trimmed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out: String = trimmed.chars().take(140).collect();
    if trimmed.chars().count() > 140 {
        out.push_str("...");
    }
    out
}

impl State {
    fn upsert_chat_summary(&mut self, full: &ChatThreadFull) {
        let updated_at = full
            .messages
            .last()
            .map(|m| m.created_at.as_str())
            .filter(|ts| *ts > full.meta.updated_at.as_str())
            .unwrap_or(full.meta.updated_at.as_str())
            .to_string();
        let preview = full
            .messages
            .last()
            .map(|m| preview_line(&m.text))
            .unwrap_or_default();
        let summary = ChatSummary {
            id: full.meta.id.clone(),
            title: full.meta.title.clone(),
            scope: scope_short_label(&full.meta.scope).to_string(),
            updated_at,
            message_count: full.messages.len(),
            pinned: full.meta.pinned,
            preview,
        };
        let mut threads = self.chats_index.threads.clone();
        threads.retain(|t| t.id != summary.id);
        threads.push(summary);
        threads.sort_by(|a, b| {
            b.pinned
                .cmp(&a.pinned)
                .then_with(|| b.updated_at.cmp(&a.updated_at))
                .then_with(|| a.id.cmp(&b.id))
        });
        self.chats_index = Arc::new(ChatsIndex { threads });
    }

    fn remove_chat_summary(&mut self, thread_id: &str) {
        let mut threads = self.chats_index.threads.clone();
        threads.retain(|t| t.id != thread_id);
        self.chats_index = Arc::new(ChatsIndex { threads });
    }

    fn switch_chat_draft(&mut self, next_id: Option<&str>) {
        let prev_id = self.chats.active.as_ref().map(|t| t.meta.id.clone());
        if prev_id.as_deref() == next_id {
            return;
        }
        if let Some(prev) = prev_id {
            let text = self.chats.composer.text.clone();
            if text.trim().is_empty() {
                self.chats.drafts.remove(&prev);
            } else {
                self.chats.drafts.insert(prev, text);
            }
        }
        let restored = next_id
            .and_then(|id| self.chats.drafts.get(id).cloned())
            .unwrap_or_default();
        self.chats.composer = TextEdit::new(&restored);
    }

    pub(super) fn refresh_chats_index_now(&mut self) {
        if let Ok(entries) = chat_store(self).list_cached_or_rebuild() {
            let threads = entries
                .into_iter()
                .map(|e| ChatSummary {
                    id: e.id,
                    title: e.title,
                    scope: scope_short_label(&e.scope).to_string(),
                    updated_at: e.updated_at,
                    message_count: e.message_count,
                    pinned: e.pinned,
                    preview: e.preview,
                })
                .collect();
            self.chats_index = Arc::new(ChatsIndex { threads });
        }
    }

    /// Reloads the open chat after a history refresh. A stream on another chat does not block
    /// it; a stream on the open chat defers it, leaving `reconcile_pending` set. Returns whether
    /// the open chat changed.
    pub(super) fn reconcile_active_chat(&mut self) -> bool {
        let Some(id) = self.chats.active.as_ref().map(|t| t.meta.id.clone()) else {
            self.chats.reconcile_pending = false;
            return false;
        };
        if self
            .chats
            .running
            .as_ref()
            .is_some_and(|r| r.thread_id == id)
        {
            return false;
        }
        match chat_store(self).load_thread(&id) {
            Ok(Some(full)) => self.chats.active = Some(full),
            Ok(None) => {
                self.chats.active = None;
                self.hub.chat_id = None;
            }
            Err(_) => return false,
        }
        self.chats.reconcile_pending = false;
        true
    }

    pub(super) fn sync_active_chat(&mut self, requested: Option<String>) {
        self.chats.renaming = false;
        self.chats.scope_picker = false;
        self.chats.error = None;
        if self.chats_index.threads.is_empty() {
            self.refresh_chats_index_now();
        }
        let store = chat_store(self);
        let target_id = requested
            .or_else(|| self.hub.chat_id.clone())
            .or_else(|| self.chats_index.threads.first().map(|t| t.id.clone()));
        let Some(id) = target_id else {
            self.switch_chat_draft(None);
            self.chats.active = None;
            self.hub.chat_id = None;
            return;
        };
        match store.load_thread(&id) {
            Ok(Some(full)) => {
                if id == core::chat_store::legacy_thread_id(core::ALL_KEY) {
                    let _ = store.ensure_legacy_thread(
                        core::ALL_KEY,
                        ChatScope::AllMeetings,
                        &full.meta.title,
                    );
                }
                self.switch_chat_draft(Some(&full.meta.id));
                self.upsert_chat_summary(&full);
                self.hub.chat_id = Some(full.meta.id.clone());
                self.chats.active = Some(full);
            }
            Ok(None) => {
                self.remove_chat_summary(&id);
                self.switch_chat_draft(None);
                self.chats.active = None;
                self.hub.chat_id = None;
            }
            Err(error) => {
                self.chats.error = Some(error.to_string());
            }
        }
    }

    pub fn start_new_chat(&mut self, scope: ChatScope) {
        self.chats.error = None;
        match chat_store(self).create_thread(scope, None, false) {
            Ok(meta) => {
                let full = ChatThreadFull {
                    meta: meta.clone(),
                    messages: Vec::new(),
                };
                self.upsert_chat_summary(&full);
                self.open_chats(Some(meta.id.clone()));
                if self
                    .chats
                    .active
                    .as_ref()
                    .is_some_and(|t| t.meta.id == meta.id)
                {
                    let mut edit = TextEdit::new("");
                    edit.focused = true;
                    self.chats.composer = edit;
                }
                self.request_refresh();
            }
            Err(error) => self.chats.error = Some(error.to_string()),
        }
    }

    pub fn start_project_chat(&mut self, project_id: &str) {
        self.project_workspace.action_error = None;
        self.start_new_chat(ChatScope::Project(project_id.to_string()));
        if self.hub.open != Some(super::nav::HubPage::Chats)
            && let Some(err) = self.chats.error.clone()
        {
            self.project_workspace.action_error = Some(format!("Could not start chat: {err}"));
        }
    }

    pub fn toggle_active_chat_pin(&mut self) {
        let Some(meta) = self.chats.active.as_ref().map(|t| t.meta.clone()) else {
            return;
        };
        match chat_store(self).set_pinned(&meta.id, !meta.pinned) {
            Ok(updated) => {
                if let Some(active) = &mut self.chats.active {
                    active.meta = updated;
                    let snapshot = active.clone();
                    self.upsert_chat_summary(&snapshot);
                }
                self.request_refresh();
            }
            Err(error) => self.chats.error = Some(error.to_string()),
        }
    }

    pub fn start_rename_active_chat(&mut self) {
        let Some(title) = self.chats.active.as_ref().map(|t| t.meta.title.clone()) else {
            return;
        };
        let mut edit = TextEdit::new(&title);
        edit.focused = true;
        self.chats.rename_input = edit;
        self.chats.renaming = true;
    }

    pub fn submit_rename_active_chat(&mut self) {
        let Some(id) = self.chats.active.as_ref().map(|t| t.meta.id.clone()) else {
            return;
        };
        let title = self.chats.rename_input.text.trim().to_string();
        if title.is_empty() {
            return;
        }
        match chat_store(self).rename_thread(&id, &title) {
            Ok(updated) => {
                self.chats.renaming = false;
                if let Some(active) = &mut self.chats.active {
                    active.meta = updated;
                    let snapshot = active.clone();
                    self.upsert_chat_summary(&snapshot);
                }
                self.request_refresh();
            }
            Err(error) => self.chats.error = Some(error.to_string()),
        }
    }

    pub fn delete_active_chat(&mut self) {
        let Some(id) = self.chats.active.as_ref().map(|t| t.meta.id.clone()) else {
            return;
        };
        if self
            .chats
            .running
            .as_ref()
            .is_some_and(|r| r.thread_id == id)
        {
            self.stop_chat_stream();
        }
        match chat_store(self).delete_thread(&id) {
            Ok(_) => {
                self.chats.unsaved_replies.retain(|r| r.thread_id != id);
                self.chats.drafts.remove(&id);
                self.chats.thread_errors.remove(&id);
                self.remove_chat_summary(&id);
                self.hub.chat_id = None;
                self.chats.active = None;
                self.chats.composer = TextEdit::new("");
                self.sync_active_chat(None);
                self.request_refresh();
            }
            Err(error) => self.chats.error = Some(error.to_string()),
        }
    }

    pub fn fork_active_chat_scope(&mut self, scope: ChatScope) {
        self.chats.scope_picker = false;
        let Some(active) = &self.chats.active else {
            self.start_new_chat(scope);
            return;
        };
        if active.meta.scope == scope {
            return;
        }
        let id = active.meta.id.clone();
        match chat_store(self).fork_on_scope_change(&id, scope, None) {
            Ok(forked) => {
                let full = ChatThreadFull {
                    meta: forked.clone(),
                    messages: Vec::new(),
                };
                self.upsert_chat_summary(&full);
                self.open_chats(Some(forked.id));
                self.request_refresh();
            }
            Err(error) => self.chats.error = Some(error.to_string()),
        }
    }

    pub fn stop_chat_stream(&mut self) {
        if let Some(run) = &self.chats.running {
            run.cancel.stop();
        }
    }

    pub fn send_chat_message(&mut self) {
        if self.chats.running.is_some() {
            return;
        }
        if let Some(active) = &self.chats.active
            && self
                .chats
                .unsaved_replies
                .iter()
                .any(|r| r.thread_id == active.meta.id)
        {
            self.chats.error = Some(PENDING_REPLY_WARNING.into());
            return;
        }
        let question = self.chats.composer.text.trim().to_string();
        if question.is_empty() {
            return;
        }
        self.chats.error = None;
        let Some(runner) = self.ask_runner_name().map(str::to_owned) else {
            self.chats.error = Some("Choose a model in Settings before chatting.".into());
            return;
        };
        let connection = self
            .ask_settings
            .connection
            .settings
            .enabled
            .then(|| self.ask_settings.connection.settings.clone());
        let options = core::ask_options::Options {
            connection,
            thinking: self.ask_thinking(),
            model: self.ask_model(),
            ..Default::default()
        };
        let target_scope = self
            .chats
            .active
            .as_ref()
            .map(|t| t.meta.scope.clone())
            .unwrap_or(ChatScope::AllMeetings);
        let local_locked = self
            .chats
            .active
            .as_ref()
            .is_some_and(|t| t.meta.local_locked);
        let local_target = match options.connection.as_ref() {
            Some(settings) => is_local_connection(settings),
            None => self
                .runners
                .iter()
                .find(|r| r.name == runner)
                .is_some_and(|r| is_local_runner(r, options.model.as_deref())),
        };
        if local_locked && !local_target {
            self.chats.error = Some(
                "This chat is locked to local models. Switch back to a local model in Settings, or start a new chat for cloud models."
                    .into(),
            );
            return;
        }
        let visibility_guard = core::meeting_delete::read_visibility();
        let suppressed = match core::meeting_delete::suppressed_ids(&self.store.root) {
            Ok(ids) => ids,
            Err(error) => {
                self.chats.error = Some(format!(
                    "Could not verify deleted meetings ({error}). Refresh before chatting."
                ));
                self.request_refresh();
                return;
            }
        };
        let preview_id = self
            .chats
            .active
            .as_ref()
            .map(|t| t.meta.id.as_str())
            .unwrap_or("pending");
        let req = ScopeRequest {
            workspace_id: PERSONAL_WORKSPACE_ID,
            thread_id: preview_id.to_owned(),
            scope: to_ask_scope(&target_scope),
        };
        let inputs = ScopeInputs {
            active_workspace_id: PERSONAL_WORKSPACE_ID,
            meetings: &self.meetings,
            suppressed_meeting_ids: &suppressed,
            tasks: &self.tasks.all,
            pipeline: &self.tasks.pipeline,
            projects: &self.tasks.projects,
            graph: Some(&self.graph),
            orgs: Some(&self.orgs),
            memory: &self.memory.records,
            today: chrono::Local::now().date_naive(),
        };
        let mut context = match ScopedContextBuilder::default().build(&req, &inputs) {
            Ok(ctx) => ctx,
            Err(error) => {
                self.chats.error = Some(error.to_string());
                return;
            }
        };
        let visibility = *visibility_guard;
        drop(visibility_guard);

        let store = chat_store(self);
        let thread = match self.chats.active.clone() {
            Some(full) => full,
            None => match store.create_thread(target_scope, None, false) {
                Ok(meta) => ChatThreadFull {
                    meta,
                    messages: Vec::new(),
                },
                Err(error) => {
                    self.chats.error = Some(error.to_string());
                    return;
                }
            },
        };
        let reply_msg_id = match store.new_message_id() {
            Ok(id) => id,
            Err(error) => {
                self.chats.error = Some(error.to_string());
                return;
            }
        };
        let saved_msg = match store.append_message(
            &thread.meta.id,
            ChatRole::User,
            question,
            MessageStatus::Complete,
            MessageProvenance::default(),
            Vec::new(),
            AppendOptions {
                msg_id: None,
                lock_local: local_target,
            },
        ) {
            Ok(record) => record,
            Err(error) => {
                self.chats.error = Some(error.to_string());
                return;
            }
        };
        let saved_msg_id = saved_msg.msg_id.clone();
        let mut thread = match store.load_thread(&thread.meta.id) {
            Ok(Some(reloaded)) => reloaded,
            _ => thread,
        };
        thread.meta.local_locked |= local_target;
        if !thread.messages.iter().any(|m| m.msg_id == saved_msg.msg_id) {
            if thread.meta.title_source == meetings_domain::chat::TitleSource::Auto
                && thread.messages.is_empty()
            {
                let first = saved_msg
                    .text
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ");
                let mut auto: String = first.chars().take(72).collect();
                if first.chars().count() > 72 {
                    auto.push_str("...");
                }
                if !auto.is_empty() {
                    thread.meta.title = auto;
                }
            }
            thread.meta.updated_at = saved_msg.created_at.clone();
            thread.messages.push(saved_msg);
        }
        let Some(history) = history_through_question(&thread.messages, &saved_msg_id) else {
            self.chats.error =
                Some("Your question was removed before the chat started. Try again.".into());
            return;
        };
        let thread_id = thread.meta.id.clone();
        self.chats.drafts.remove(&thread_id);
        self.chats.thread_errors.remove(&thread_id);
        self.chats.composer = TextEdit::new("");
        self.hub.chat_id = Some(thread_id.clone());
        self.upsert_chat_summary(&thread);
        self.chats.active = Some(thread.clone());

        let requested_model = match &options.connection {
            Some(connection) => {
                let model = connection.model.trim();
                (!model.is_empty()).then(|| model.to_owned())
            }
            None => options.model.clone(),
        };
        let endpoint_local = options.connection.as_ref().map(is_local_connection);
        self.generation += 1;
        let generation = self.generation;
        let events = self.events_tx.clone();
        let waker = self.waker.clone();
        let notify_id = thread_id.clone();
        let cancel = Cancel::new();
        context.thread_id = thread_id.clone();
        let context_meeting_ids = context.authorized_meeting_ids.clone();
        let context_capped = context.left_out > 0;
        let run = ScopedRunOptions {
            options,
            local_only: thread.meta.local_locked || local_target,
            allow_cloud_fallback: false,
            expected_visibility: Some(visibility),
        };
        let rx = spawn_with_options(
            context,
            history,
            runner.clone(),
            run,
            cancel.clone(),
            move |event| {
                let _ = events.send(Event::ChatProgress {
                    thread_id: notify_id.clone(),
                    generation,
                    event,
                });
                if let Some(w) = &waker {
                    w();
                }
            },
        );
        self.chats.running = Some(ChatRun {
            thread_id,
            generation,
            reply_msg_id,
            visibility,
            cancel,
            rx,
            text: String::new(),
            runner,
            requested_model,
            endpoint_local,
            reported_model: None,
            context_meeting_ids,
            context_capped,
            started: Instant::now(),
        });
        self.request_refresh();
    }

    pub(super) fn apply_chat_progress(
        &mut self,
        thread_id: String,
        generation: u64,
        event: AskProgress,
    ) {
        let matches = self
            .chats
            .running
            .as_ref()
            .is_some_and(|r| r.thread_id == thread_id && r.generation == generation);
        if !matches {
            return;
        }
        let visibility_guard = core::meeting_delete::read_visibility();
        if self.chats.cancel_visibility_stale_run(*visibility_guard) {
            return;
        }
        match event {
            AskProgress::Text { text } => {
                if let Some(run) = &mut self.chats.running {
                    run.text = text;
                }
            }
            AskProgress::Model { model } => {
                if let Some(run) = &mut self.chats.running {
                    run.reported_model = Some(model);
                }
            }
            AskProgress::Started { runner } | AskProgress::Fallback { runner } => {
                if let Some(run) = &mut self.chats.running {
                    run.runner = runner;
                }
            }
            AskProgress::Finished | AskProgress::Failed { .. } => {
                let event_error = match event {
                    AskProgress::Failed { message } => Some(message),
                    _ => None,
                };
                let Some(run) = self.chats.running.take() else {
                    return;
                };
                let stopped = run.cancel.stopped();
                let final_result = run.rx.try_recv().ok();
                let duration_ms = run.started.elapsed().as_millis() as u64;
                let (reply_text, status, err_msg) = match final_result {
                    Some(Ok(answer)) => (Some(answer), MessageStatus::Complete, None),
                    Some(Err(_)) if stopped => {
                        let partial = (!run.text.trim().is_empty()).then_some(run.text);
                        (partial, MessageStatus::Stopped, None)
                    }
                    Some(Err(msg)) => (None, MessageStatus::Failed, Some(msg)),
                    None if !run.text.trim().is_empty() => (
                        Some(run.text),
                        if stopped {
                            MessageStatus::Stopped
                        } else {
                            MessageStatus::Complete
                        },
                        if stopped { None } else { event_error },
                    ),
                    None => (
                        None,
                        MessageStatus::Failed,
                        if stopped { None } else { event_error },
                    ),
                };
                let mut err_msg = err_msg;
                let mut saved_reply = None;
                if let Some(text_body) = reply_text {
                    let provenance = MessageProvenance {
                        runner: Some(run.runner),
                        model_reported: run.reported_model,
                        model_requested: run.requested_model,
                        endpoint_local: run.endpoint_local,
                        duration_ms: Some(duration_ms),
                        context_meeting_ids: run.context_meeting_ids,
                        context_capped: run.context_capped,
                        ..Default::default()
                    };
                    match chat_store(self).append_message(
                        &run.thread_id,
                        ChatRole::Assistant,
                        text_body.clone(),
                        status,
                        provenance.clone(),
                        Vec::new(),
                        AppendOptions {
                            msg_id: Some(run.reply_msg_id.clone()),
                            lock_local: false,
                        },
                    ) {
                        Ok(record) => {
                            saved_reply = Some(record);
                        }
                        Err(save_err) => {
                            self.chats.unsaved_replies.push(ChatMessageRecord {
                                thread_id: run.thread_id.clone(),
                                msg_id: run.reply_msg_id.clone(),
                                role: ChatRole::Assistant,
                                text: text_body,
                                status,
                                provenance,
                                citations: Vec::new(),
                                created_at: chrono::Utc::now().to_rfc3339(),
                                device_id: String::new(),
                                legacy_order: None,
                            });
                            err_msg = Some(format!(
                                "Reply generated but could not be saved: {save_err}"
                            ));
                        }
                    }
                }
                if let Some(msg) = err_msg {
                    self.chats.thread_errors.insert(run.thread_id.clone(), msg);
                } else {
                    self.chats.thread_errors.remove(&run.thread_id);
                }
                if let Some(record) = saved_reply
                    && let Some(active) = &mut self.chats.active
                    && active.meta.id == run.thread_id
                {
                    active.meta.updated_at = record.created_at.clone();
                    active.messages.push(record);
                    let snapshot = active.clone();
                    self.upsert_chat_summary(&snapshot);
                }
                self.request_refresh();
            }
            _ => {}
        }
    }

    fn clear_pending_reply_warning(&mut self, thread_id: &str) {
        let still_pending = self
            .chats
            .unsaved_replies
            .iter()
            .any(|r| r.thread_id == thread_id);
        if !still_pending && self.chats.error.as_deref() == Some(PENDING_REPLY_WARNING) {
            self.chats.error = None;
        }
    }

    pub fn retry_save_unsaved_reply(&mut self, msg_id: &str) {
        let Some(pos) = self
            .chats
            .unsaved_replies
            .iter()
            .position(|r| r.msg_id == msg_id)
        else {
            return;
        };
        let record = self.chats.unsaved_replies[pos].clone();
        let store = chat_store(self);
        match store.append_message(
            &record.thread_id,
            record.role,
            record.text,
            record.status,
            record.provenance,
            record.citations,
            AppendOptions {
                msg_id: Some(record.msg_id.clone()),
                lock_local: false,
            },
        ) {
            Ok(saved) => {
                self.chats.unsaved_replies.remove(pos);
                self.chats.thread_errors.remove(&record.thread_id);
                self.clear_pending_reply_warning(&record.thread_id);
                if let Some(active) = &mut self.chats.active
                    && active.meta.id == record.thread_id
                {
                    if !active.messages.iter().any(|m| m.msg_id == saved.msg_id) {
                        if saved.created_at > active.meta.updated_at {
                            active.meta.updated_at = saved.created_at.clone();
                        }
                        active.messages.push(saved);
                    }
                    let snapshot = active.clone();
                    self.upsert_chat_summary(&snapshot);
                }
                self.request_refresh();
            }
            Err(error) => {
                self.chats.thread_errors.insert(
                    record.thread_id,
                    format!("Still could not save reply: {error}"),
                );
            }
        }
    }
}

fn filter_matches(summary: &ChatSummary, filter: ChatFilter) -> bool {
    match filter {
        ChatFilter::All => true,
        ChatFilter::Pinned => summary.pinned,
        ChatFilter::Projects => summary.scope == "Project",
        ChatFilter::Meetings => summary.scope == "Meeting",
    }
}

fn history_list(s: &State, p: Palette) -> El {
    let segs = ChatFilter::ALL.into_iter().map(|f| {
        let selected = s.chats.filter == f;
        segment(
            "chats-filter",
            segment_label(f.label(), selected, SegmentedVariant::Compact, p),
            None,
            selected,
            SegmentedVariant::Compact,
            p,
        )
        .key(f.key())
        .on_press(move |s: &mut State| s.chats.filter = f)
    });
    let filtered: Vec<&ChatSummary> = s
        .chats_index
        .threads
        .iter()
        .filter(|t| filter_matches(t, s.chats.filter))
        .collect();
    let active_id = s
        .chats
        .active
        .as_ref()
        .map(|t| t.meta.id.as_str())
        .or(s.hub.chat_id.as_deref());

    let mut list = col()
        .key("chats-history-list")
        .w_full()
        .gap(Space::X8)
        .child(segmented_track(segs, SegmentedVariant::Compact, p).w_full());

    if filtered.is_empty() {
        list = list.child(roles::META.wrap("No chats match this filter yet.", p.faint));
    } else {
        for entry in filtered {
            let id = entry.id.clone();
            let selected = active_id == Some(entry.id.as_str());
            let meta = format!(
                "{} \u{b7} {} {}",
                entry.scope,
                entry.message_count,
                if entry.message_count == 1 {
                    "msg"
                } else {
                    "msgs"
                }
            );
            list = list.child(
                cards::panel(p).w_full().child(
                    pressable(
                        col()
                            .w_full()
                            .gap(Space::X4)
                            .px(Space::X12)
                            .py(Space::X10)
                            .child(
                                row()
                                    .w_full()
                                    .items_center()
                                    .gap(Space::X6)
                                    .children(entry.pinned.then(|| dot(Space::X6, p.ok)))
                                    .child(
                                        roles::NAME
                                            .line(entry.title.clone(), p.ink)
                                            .grow(Space::X1),
                                    ),
                            )
                            .child(roles::META.line(meta, p.faint))
                            .children(
                                (!entry.preview.is_empty())
                                    .then(|| roles::SMALL.line(entry.preview.clone(), p.soft)),
                            ),
                    )
                    .key(format!("chat-row-{}", entry.id))
                    .label(format!("Open chat {}", entry.title))
                    .radius(Radius::CARD)
                    .fill(if selected { p.sel } else { p.card })
                    .hover(p.chip)
                    .on_press(move |s: &mut State| s.open_chats(Some(id.clone()))),
                ),
            );
        }
    }
    list
}

fn scope_picker_panel(s: &State, k: &Kit, p: Palette) -> El {
    let query = s.chats.scope_filter.text.trim().to_lowercase();
    let projects: Vec<_> = project_entries(s)
        .into_iter()
        .filter(|proj| query.is_empty() || proj.name.to_lowercase().contains(&query))
        .collect();
    let meetings: Vec<_> = s
        .meetings
        .iter()
        .filter(|m| query.is_empty() || m.title.to_lowercase().contains(&query))
        .collect();
    let mut panel = cards::panel(p)
        .key("chats-scope-picker")
        .w_full()
        .px(Space::X14)
        .py(Space::X12)
        .gap(Space::X8)
        .child(roles::META.line(
            "Changing scope starts a fresh isolated thread so unrelated notes never leak.",
            p.faint,
        ))
        .child(dialog_field(
            &s.chats.scope_filter,
            ("chat-scope-search", "Filter projects or meetings..."),
            |s| &mut s.chats.scope_filter,
            |_s, _tx: &mut Tx| {},
            k,
            p,
        ))
        .child(
            row()
                .w_full()
                .flex_wrap()
                .gap(Space::X6)
                .child(
                    button("All notes", ButtonVariant::Neutral, p)
                        .key("chat-scope-all")
                        .on_press(|s: &mut State| s.fork_active_chat_scope(ChatScope::AllMeetings)),
                )
                .children(projects.into_iter().take(24).map(|proj| {
                    let pid = proj.id.clone();
                    button(format!("Project: {}", proj.name), ButtonVariant::Neutral, p)
                        .key(format!("chat-scope-proj-{}", proj.id))
                        .on_press(move |s: &mut State| {
                            s.fork_active_chat_scope(ChatScope::Project(pid.clone()))
                        })
                })),
        );
    if !meetings.is_empty() {
        panel = panel.child(row().w_full().flex_wrap().gap(Space::X6).children(
            meetings.into_iter().take(24).map(|m| {
                let mid = m.id.clone();
                button(format!("Meeting: {}", m.title), ButtonVariant::Ghost, p)
                    .key(format!("chat-scope-meeting-{}", m.id))
                    .on_press(move |s: &mut State| {
                        s.fork_active_chat_scope(ChatScope::Meeting(mid.clone()))
                    })
            }),
        ));
    }
    panel
}

fn message_card(msg: &ChatMessageRecord, p: Palette) -> El {
    let is_user = msg.role == ChatRole::User;
    let provenance = (!is_user).then(|| {
        let mut parts = Vec::new();
        if let Some(r) = &msg.provenance.runner {
            parts.push(r.clone());
        }
        if let Some(m) = msg
            .provenance
            .model_reported
            .as_ref()
            .or(msg.provenance.model_requested.as_ref())
        {
            parts.push(m.clone());
        }
        if msg.status == MessageStatus::Stopped {
            parts.push("Stopped".into());
        }
        parts.join(" \u{b7} ")
    });
    cards::panel(p)
        .key(format!("chat-msg-{}", msg.msg_id))
        .w_full()
        .px(Space::X16)
        .py(Space::X12)
        .gap(Space::X6)
        .fill(if is_user { p.chip } else { p.card })
        .child(roles::META.line(
            if is_user { "You" } else { "Sidenote" },
            if is_user { p.soft } else { p.ink },
        ))
        .child(roles::READ.wrap(msg.text.clone(), p.ink))
        .children(
            provenance
                .filter(|label| !label.is_empty())
                .map(|label| roles::META.line(label, p.faint)),
        )
}

fn conversation_pane(s: &State, k: &Kit, p: Palette) -> El {
    let Some(active) = &s.chats.active else {
        let mut empty = col().w_full().gap(Space::X12);
        if let Some(error) = &s.chats.error {
            empty = empty.child(
                cards::panel(p)
                    .key("chats-error")
                    .w_full()
                    .px(Space::X14)
                    .py(Space::X10)
                    .child(roles::SMALL.wrap(error.clone(), p.danger)),
            );
        }
        return empty.child(empty_state(
            "Start a persistent chat",
            "Ask across all notes, a specific project, or a single meeting. Conversations stay saved and switch cleanly.",
            Some(
                button("New chat", ButtonVariant::Primary, p)
                    .key("chats-empty-new")
                    .on_press(|s: &mut State| s.start_new_chat(ChatScope::AllMeetings)),
            ),
            p,
        ));
    };

    let scope_text = scope_display(s, &active.meta.scope);
    let streaming_here = s
        .chats
        .running
        .as_ref()
        .filter(|r| r.thread_id == active.meta.id);

    let title_block = if s.chats.renaming {
        row()
            .w_full()
            .items_center()
            .gap(Space::X8)
            .child(
                dialog_field(
                    &s.chats.rename_input,
                    ("chat-rename-input", "Chat title"),
                    |s| &mut s.chats.rename_input,
                    |s, _tx: &mut Tx| s.submit_rename_active_chat(),
                    k,
                    p,
                )
                .grow(Space::X1),
            )
            .child(
                button("Save", ButtonVariant::Primary, p)
                    .key("chat-rename-save")
                    .on_press(|s: &mut State| s.submit_rename_active_chat()),
            )
            .child(
                button("Cancel", ButtonVariant::Ghost, p)
                    .key("chat-rename-cancel")
                    .on_press(|s: &mut State| s.chats.renaming = false),
            )
    } else {
        row()
            .w_full()
            .items_center()
            .gap(Space::X8)
            .child(
                roles::SECTION
                    .wrap(active.meta.title.clone(), p.ink)
                    .grow(Space::X1),
            )
            .child(chip(scope_text, ChipVariant::Quiet, p))
            .child(
                button("Scope", ButtonVariant::Neutral, p)
                    .key("chat-scope-toggle")
                    .on_press(|s: &mut State| s.chats.scope_picker = !s.chats.scope_picker),
            )
            .child(
                button(
                    if active.meta.pinned { "Pinned" } else { "Pin" },
                    ButtonVariant::Ghost,
                    p,
                )
                .key("chat-pin-toggle")
                .on_press(State::toggle_active_chat_pin),
            )
            .child(
                button("Rename", ButtonVariant::Ghost, p)
                    .key("chat-rename-start")
                    .on_press(State::start_rename_active_chat),
            )
            .child(
                button("Delete", ButtonVariant::Danger, p)
                    .key("chat-delete")
                    .on_press(State::delete_active_chat),
            )
    };

    let mut body = col()
        .key("chats-conversation")
        .w_full()
        .gap(Space::X12)
        .child(title_block);

    if s.chats.scope_picker {
        body = body.child(scope_picker_panel(s, k, p));
    }

    let active_error = s
        .chats
        .thread_errors
        .get(&active.meta.id)
        .or(s.chats.error.as_ref());
    if let Some(error) = active_error {
        body = body.child(
            cards::panel(p)
                .key("chats-error")
                .w_full()
                .px(Space::X14)
                .py(Space::X10)
                .child(roles::SMALL.wrap(error.clone(), p.danger)),
        );
    }

    let unsaved_here: Vec<&ChatMessageRecord> = s
        .chats
        .unsaved_replies
        .iter()
        .filter(|r| r.thread_id == active.meta.id)
        .collect();
    if active.messages.is_empty() && unsaved_here.is_empty() && streaming_here.is_none() {
        body = body.child(roles::SMALL.wrap(
            "Ask anything about this scope below. Every turn is saved automatically.",
            p.soft,
        ));
    } else {
        let mut msgs = col().w_full().gap(Space::X10);
        for msg in &active.messages {
            msgs = msgs.child(message_card(msg, p));
        }
        for unsaved in unsaved_here {
            let retry_id = unsaved.msg_id.clone();
            msgs = msgs.child(
                col()
                    .key(format!("chat-unsaved-{}", unsaved.msg_id))
                    .w_full()
                    .gap(Space::X6)
                    .child(message_card(unsaved, p))
                    .child(
                        row()
                            .w_full()
                            .items_center()
                            .gap(Space::X8)
                            .child(
                                roles::META
                                    .line("Not saved to disk yet.", p.danger)
                                    .grow(Space::X1),
                            )
                            .child(
                                button("Retry save", ButtonVariant::Neutral, p)
                                    .key(format!("chat-retry-save-{}", unsaved.msg_id))
                                    .on_press(move |s: &mut State| {
                                        s.retry_save_unsaved_reply(&retry_id)
                                    }),
                            ),
                    ),
            );
        }
        if let Some(run) = streaming_here {
            msgs = msgs.child(
                cards::panel(p)
                    .key("chat-streaming")
                    .w_full()
                    .px(Space::X16)
                    .py(Space::X12)
                    .gap(Space::X6)
                    .child(roles::META.line("Thinking...", p.soft))
                    .child(roles::READ.wrap(
                        if run.text.is_empty() {
                            "Reading scoped context...".to_string()
                        } else {
                            run.text.clone()
                        },
                        p.ink,
                    )),
            );
        }
        body = body.child(msgs);
    }

    let action_btn = if streaming_here.is_some() {
        button("Stop", ButtonVariant::Danger, p)
            .key("chat-stop-button")
            .on_press(State::stop_chat_stream)
    } else {
        button("Send", ButtonVariant::Primary, p)
            .key("chat-send-button")
            .on_press(State::send_chat_message)
    };

    let composer = cards::panel(p)
        .key("chat-composer")
        .w_full()
        .px(Space::X14)
        .py(Space::X12)
        .gap(Space::X8)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(Space::X8)
                .child(
                    dialog_field(
                        &s.chats.composer,
                        ("chat-composer-input", "Ask a question in this chat..."),
                        |s| &mut s.chats.composer,
                        |s, _tx: &mut Tx| s.send_chat_message(),
                        k,
                        p,
                    )
                    .grow(Space::X1),
                )
                .child(action_btn),
        );

    body.child(composer)
}

/// Renders the full-page Persistent Chats workspace.
pub fn pane(s: &State, k: &Kit, p: Palette, narrow: bool) -> El {
    let count = s.chats_index.threads.len();
    let count_copy = format!("{count} {}", if count == 1 { "chat" } else { "chats" });
    let new_btn = button("New chat", ButtonVariant::Primary, p)
        .key("chats-new-button")
        .on_press(|s: &mut State| s.start_new_chat(ChatScope::AllMeetings));

    let workspace = if narrow {
        col()
            .w_full()
            .gap(Space::X16)
            .child(history_list(s, p))
            .child(conversation_pane(s, k, p))
    } else {
        row()
            .w_full()
            .items_start()
            .gap(Space::X20)
            .child(col().w(Size::SEARCH_W).child(history_list(s, p)))
            .child(
                col()
                    .grow(Space::X1)
                    .min_w(Space::X0)
                    .child(conversation_pane(s, k, p)),
            )
    };

    let body = col()
        .key("chats-page")
        .w_full()
        .gap(Space::X16)
        .pb(Space::X32)
        .child(screen_header(
            text("Chats")
                .font(theme::display(theme::PAGE_TITLE))
                .color(p.ink),
            Some(roles::META.line(count_copy, p.faint)),
            vec![new_btn],
            p,
        ))
        .child(
            row()
                .items_center()
                .gap(Space::X6)
                .child(icons::draw(&icons::MESSAGE_SQUARE, icons::INLINE, p.faint).a11y_hidden())
                .child(roles::META.line(
                    "Global, project-scoped, and meeting-scoped conversations saved across sessions.",
                    p.faint,
                )),
        )
        .child(workspace);

    let viewport = super::ask::page_scroll(s, wide_page_shell(narrow, body, p), "chats-scroll");
    col()
        .key("chats-pane")
        .grow(Space::X1)
        .min_w(Space::X0)
        .min_h(Space::X0)
        .child(viewport)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::nav::Page;
    use sidenote::core::StateStore;

    #[test]
    fn chats_workspace_creates_switches_renames_pins_forks_and_deletes_threads() {
        let dir = tempfile::tempdir().unwrap();
        let dev = serde_json::json!({"id": "7".repeat(32), "name": "dev-7"});
        std::fs::write(
            dir.path().join("device.json"),
            serde_json::to_vec(&dev).unwrap(),
        )
        .unwrap();
        let detect = crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);
        let mut state = State::new_in(Some(StateStore::new(dir.path().to_path_buf())), false);
        crate::ui::hex::SKIP_INSTALL_DETECT.set(detect);

        state.start_new_chat(ChatScope::AllMeetings);
        assert!(state.page() == Page::Chats);
        let first_id = state.chats.active.as_ref().unwrap().meta.id.clone();

        state.start_rename_active_chat();
        state.chats.rename_input.text = "Weekly Sync Chat".into();
        state.submit_rename_active_chat();
        assert_eq!(
            state.chats.active.as_ref().unwrap().meta.title,
            "Weekly Sync Chat"
        );

        state.toggle_active_chat_pin();
        assert!(state.chats.active.as_ref().unwrap().meta.pinned);

        state.start_project_chat("proj-alpha");
        let second_id = state.chats.active.as_ref().unwrap().meta.id.clone();
        assert_ne!(first_id, second_id);
        assert_eq!(
            state.chats.active.as_ref().unwrap().meta.scope,
            ChatScope::Project("proj-alpha".into())
        );

        state.fork_active_chat_scope(ChatScope::Meeting("1-1".into()));
        let third_id = state.chats.active.as_ref().unwrap().meta.id.clone();
        assert_ne!(second_id, third_id);
        assert_eq!(
            state
                .chats
                .active
                .as_ref()
                .unwrap()
                .meta
                .forked_from_thread_id
                .as_deref(),
            Some(second_id.as_str())
        );
        assert_eq!(state.chats_index.threads.len(), 3);

        state.delete_active_chat();
        assert_eq!(state.chats_index.threads.len(), 2);
    }

    #[test]
    fn first_local_turn_persists_local_lock_and_blocks_later_cloud_turns() {
        let dir = tempfile::tempdir().unwrap();
        let dev = serde_json::json!({"id": "8".repeat(32), "name": "dev-8"});
        std::fs::write(
            dir.path().join("device.json"),
            serde_json::to_vec(&dev).unwrap(),
        )
        .unwrap();
        let detect = crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);
        let mut state = State::new_in(Some(StateStore::new(dir.path().to_path_buf())), false);
        crate::ui::hex::SKIP_INSTALL_DETECT.set(detect);
        state.meetings = vec![core::Meeting {
            source_device_id: None,
            folder: Default::default(),
            device: None,
            id: "1700000000000-1".into(),
            title: "Launch review".into(),
            diary_title: String::new(),
            summary: Default::default(),
            summary_raw: String::new(),
            draft_raw: String::new(),
            transcript_raw: "We decided to ship on Friday.".into(),
            routed: None,
            routed_revision: String::new(),
            summary_language: None,
            notes_freshness: Default::default(),
            notes: "Launch notes".into(),
            lines: Default::default(),
            started: None,
            minutes: None,
            export_path: None,
            tags: Vec::new(),
            search: String::new(),
        }];

        let mut cloud = core::provider::Settings::openrouter();
        cloud.enabled = true;
        state.ask_settings.connection.settings = cloud.clone();
        state.start_new_chat(ChatScope::AllMeetings);
        let id = state.chats.active.as_ref().unwrap().meta.id.clone();
        assert!(!state.chats.active.as_ref().unwrap().meta.local_locked);

        let mut local = core::provider::Settings::local();
        local.enabled = true;
        local.base_url = "http://127.0.0.1:1/v1".into();
        state.ask_settings.connection.settings = local;
        state.chats.composer.text = "What was decided?".into();
        state.send_chat_message();

        assert!(state.chats.active.as_ref().unwrap().meta.local_locked);
        assert_eq!(state.chats.active.as_ref().unwrap().messages.len(), 1);
        let persisted = ChatStore::new(dir.path().to_path_buf())
            .load_thread(&id)
            .unwrap()
            .unwrap();
        assert!(persisted.meta.local_locked);

        state.stop_chat_stream();
        state.chats.running = None;
        state.ask_settings.connection.settings = cloud;
        state.chats.composer.text = "Send to cloud".into();
        state.send_chat_message();

        assert!(
            state
                .chats
                .error
                .as_deref()
                .is_some_and(|e| e.contains("locked to local models"))
        );
        assert!(state.chats.running.is_none());
        assert_eq!(state.chats.active.as_ref().unwrap().messages.len(), 1);
    }

    #[test]
    fn connected_chat_replies_persist_endpoint_locality() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path(), "7");
        state.meetings = vec![core::Meeting {
            source_device_id: None,
            folder: Default::default(),
            device: None,
            id: "1700000000000-4".into(),
            title: "Launch review".into(),
            diary_title: String::new(),
            summary: Default::default(),
            summary_raw: String::new(),
            draft_raw: String::new(),
            transcript_raw: "We decided to ship on Friday.".into(),
            routed: None,
            routed_revision: String::new(),
            summary_language: None,
            notes_freshness: Default::default(),
            notes: "Launch notes".into(),
            lines: Default::default(),
            started: None,
            minutes: None,
            export_path: None,
            tags: Vec::new(),
            search: String::new(),
        }];
        let settings_dir = dir.path().join("local").join("cloud-ask");
        std::fs::create_dir_all(&settings_dir).unwrap();
        let mut mismatched = core::provider::Settings::local();
        mismatched.enabled = true;
        mismatched.model = "not-the-selected-model".into();
        std::fs::write(
            settings_dir.join("settings.json"),
            serde_json::to_vec(&mismatched).unwrap(),
        )
        .unwrap();

        let mut local = core::provider::Settings::local();
        local.enabled = true;
        local.base_url = "http://127.0.0.1:1/v1".into();
        let mut cloud = core::provider::Settings::openrouter();
        cloud.enabled = true;
        for (settings, want) in [(local, true), (cloud, false)] {
            state.ask_settings.connection.settings = settings;
            state.start_new_chat(ChatScope::AllMeetings);
            state.chats.composer.text = "What was decided?".into();
            state.send_chat_message();
            let (thread_id, generation) = state
                .chats
                .running
                .as_ref()
                .map(|run| (run.thread_id.clone(), run.generation))
                .unwrap();
            let (tx, rx) = std::sync::mpsc::channel();
            tx.send(Ok("endpoint answer".to_string())).unwrap();
            let run = state.chats.running.as_mut().unwrap();
            run.cancel.stop();
            run.rx = rx;
            state.apply_chat_progress(thread_id, generation, AskProgress::Finished);

            let active = state.chats.active.as_ref().unwrap();
            let answer = active
                .messages
                .iter()
                .rev()
                .find(|m| m.role == ChatRole::Assistant)
                .unwrap();
            assert_eq!(
                serde_json::to_value(&answer.provenance).unwrap()["endpoint_local"],
                serde_json::json!(want)
            );
        }
    }

    #[test]
    fn visibility_change_cancels_running_meeting_chat_before_progress() {
        use sidenote::core::meeting_delete::{Eligibility, Storage, read_visibility};

        let dir = tempfile::tempdir().unwrap();
        let dev = serde_json::json!({"id": "9".repeat(32), "name": "dev-9"});
        std::fs::write(
            dir.path().join("device.json"),
            serde_json::to_vec(&dev).unwrap(),
        )
        .unwrap();
        let detect = crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);
        let mut state = State::new_in(Some(StateStore::new(dir.path().to_path_buf())), false);
        crate::ui::hex::SKIP_INSTALL_DETECT.set(detect);

        let meeting_id = "1700000000000-2";
        state.start_new_chat(ChatScope::Meeting(meeting_id.into()));
        let thread_id = state.chats.active.as_ref().unwrap().meta.id.clone();
        let visibility = *read_visibility();
        let cancel = core::ask::Cancel::new();
        let (_tx, rx) = std::sync::mpsc::channel();
        state.chats.running = Some(ChatRun {
            thread_id: thread_id.clone(),
            generation: 1,
            reply_msg_id: "reply-test".into(),
            visibility,
            cancel: cancel.clone(),
            rx,
            text: "unfinished reply".into(),
            runner: "fixture".into(),
            requested_model: None,
            endpoint_local: None,
            reported_model: None,
            context_meeting_ids: vec![meeting_id.into()],
            context_capped: false,
            started: Instant::now(),
        });

        let recycle = tempfile::tempdir().unwrap();
        let meetings = recycle.path().join("meetings");
        let recycle_state = recycle.path().join("state");
        std::fs::create_dir_all(meetings.join(meeting_id)).unwrap();
        std::fs::create_dir_all(&recycle_state).unwrap();
        std::fs::write(
            meetings.join(meeting_id).join("manifest.json"),
            br#"{"status":"complete"}"#,
        )
        .unwrap();
        Storage::new(&meetings, &recycle_state)
            .unwrap()
            .delete(
                meeting_id,
                "Launch review".into(),
                1,
                |_| Ok(Eligibility::Ready),
                |_| Ok(()),
            )
            .unwrap();
        assert_ne!(*read_visibility(), visibility);

        let (changed, _) = crate::ui::apply_pending(&mut state, false, &mut Tx::default());

        assert!(changed);
        assert!(state.chats.running.is_none());
        assert!(cancel.stopped());
        assert_eq!(
            state
                .chats
                .thread_errors
                .get(&thread_id)
                .map(String::as_str),
            Some("A meeting was deleted while this chat was running. Ask again.")
        );
        assert!(state.chats.unsaved_replies.is_empty());
    }

    fn rec(id: &str, role: ChatRole, text: &str, created_at: &str) -> ChatMessageRecord {
        ChatMessageRecord {
            thread_id: "t".into(),
            msg_id: id.into(),
            role,
            text: text.into(),
            status: MessageStatus::Complete,
            provenance: MessageProvenance::default(),
            citations: Vec::new(),
            created_at: created_at.into(),
            device_id: String::new(),
            legacy_order: None,
        }
    }

    fn state_in(dir: &std::path::Path, device: &str) -> State {
        let dev = serde_json::json!({"id": device.repeat(32), "name": format!("dev-{device}")});
        std::fs::write(dir.join("device.json"), serde_json::to_vec(&dev).unwrap()).unwrap();
        let detect = crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);
        let state = State::new_in(Some(StateStore::new(dir.to_path_buf())), false);
        crate::ui::hex::SKIP_INSTALL_DETECT.set(detect);
        state
    }

    #[test]
    fn history_ends_at_the_saved_question_even_with_a_clock_skewed_later_message() {
        let messages = vec![
            rec("a", ChatRole::User, "first", "2026-01-01T00:00:00Z"),
            rec("q", ChatRole::User, "this send", "2026-01-01T00:00:05Z"),
            rec(
                "skew",
                ChatRole::Assistant,
                "from a fast clock",
                "2026-01-01T00:00:09Z",
            ),
        ];
        let history = history_through_question(&messages, "q").unwrap();
        assert_eq!(history.len(), 2);
        assert_eq!(history.last().unwrap().text, "this send");
        assert!(history_through_question(&messages, "gone").is_none());
    }

    #[test]
    fn retry_save_unsaved_reply_confirms_by_id_without_duplicating() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path(), "7");
        state.start_new_chat(ChatScope::AllMeetings);
        let thread_id = state.chats.active.as_ref().unwrap().meta.id.clone();
        let store = ChatStore::new(dir.path().to_path_buf());
        let saved = store
            .append_message(
                &thread_id,
                ChatRole::Assistant,
                "same".into(),
                MessageStatus::Complete,
                MessageProvenance::default(),
                Vec::new(),
                AppendOptions {
                    msg_id: Some("reply-id".into()),
                    lock_local: false,
                },
            )
            .unwrap();
        state.chats.active = store.load_thread(&thread_id).unwrap();
        let mut unsaved = saved.clone();
        unsaved.created_at = "2026-01-01T00:00:00Z".into();
        state.chats.unsaved_replies.push(unsaved);

        state.retry_save_unsaved_reply("reply-id");

        assert!(state.chats.unsaved_replies.is_empty());
        let active = state.chats.active.as_ref().unwrap();
        assert_eq!(
            active
                .messages
                .iter()
                .filter(|m| m.msg_id == "reply-id")
                .count(),
            1
        );
        assert_eq!(
            store
                .load_thread(&thread_id)
                .unwrap()
                .unwrap()
                .messages
                .len(),
            1
        );

        let mut another = saved;
        another.msg_id = "another-reply".into();
        state.chats.unsaved_replies.push(another);
        state.retry_save_unsaved_reply("another-reply");
        assert!(state.chats.unsaved_replies.is_empty());
        let full = store.load_thread(&thread_id).unwrap().unwrap();
        assert_eq!(full.messages.len(), 2);
        assert!(full.messages.iter().any(|m| m.msg_id == "another-reply"));
    }

    #[test]
    fn rejected_oversize_local_question_does_not_lock_the_thread() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path(), "6");
        state.meetings = vec![core::Meeting {
            source_device_id: None,
            folder: Default::default(),
            device: None,
            id: "1700000000000-3".into(),
            title: "Launch review".into(),
            diary_title: String::new(),
            summary: Default::default(),
            summary_raw: String::new(),
            draft_raw: String::new(),
            transcript_raw: "We decided to ship.".into(),
            routed: None,
            routed_revision: String::new(),
            summary_language: None,
            notes_freshness: Default::default(),
            notes: String::new(),
            lines: Default::default(),
            started: None,
            minutes: None,
            export_path: None,
            tags: Vec::new(),
            search: String::new(),
        }];
        state.start_new_chat(ChatScope::AllMeetings);
        let id = state.chats.active.as_ref().unwrap().meta.id.clone();
        let mut local = core::provider::Settings::local();
        local.enabled = true;
        local.base_url = "http://127.0.0.1:1/v1".into();
        state.ask_settings.connection.settings = local;
        state.chats.composer.text = "x".repeat(core::chat_store::MAX_MESSAGE_BYTES + 1);
        state.send_chat_message();

        assert!(state.chats.error.is_some());
        assert!(state.chats.running.is_none());
        let persisted = ChatStore::new(dir.path().to_path_buf())
            .load_thread(&id)
            .unwrap()
            .unwrap();
        assert!(!persisted.meta.local_locked);
        assert!(persisted.messages.is_empty());
    }

    #[test]
    fn pending_reply_warning_clears_only_when_no_reply_remains_unsaved() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path(), "5");
        state.chats.error = Some(PENDING_REPLY_WARNING.into());
        state.chats.unsaved_replies.push(rec(
            "unsaved-1",
            ChatRole::Assistant,
            "r",
            "2026-01-01T00:00:00Z",
        ));
        state.clear_pending_reply_warning("t");
        assert!(state.chats.error.is_some());
        state.chats.unsaved_replies.clear();
        state.clear_pending_reply_warning("t");
        assert!(state.chats.error.is_none());
    }

    #[test]
    fn open_chat_removed_by_refresh_reconciles_while_another_chat_streams() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path(), "4");
        state.start_new_chat(ChatScope::AllMeetings);
        let id = state.chats.active.as_ref().unwrap().meta.id.clone();
        ChatStore::new(dir.path().to_path_buf())
            .delete_thread(&id)
            .unwrap();
        let (_tx, rx) = std::sync::mpsc::channel();
        state.chats.running = Some(ChatRun {
            thread_id: "other-thread".into(),
            generation: 1,
            reply_msg_id: "reply-test".into(),
            visibility: 0,
            cancel: core::ask::Cancel::new(),
            rx,
            text: String::new(),
            runner: "fixture".into(),
            requested_model: None,
            endpoint_local: None,
            reported_model: None,
            context_meeting_ids: Vec::new(),
            context_capped: false,
            started: Instant::now(),
        });
        state.chats.reconcile_pending = true;

        assert!(state.reconcile_active_chat());
        assert!(state.chats.active.is_none());
        assert!(!state.chats.reconcile_pending);
    }
}
