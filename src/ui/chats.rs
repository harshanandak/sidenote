//! Persistent multi-turn Chats workspace with global, project and meeting scopes (Slice 5c).
use super::{
    Event, State,
    ask::DOCK_BUTTON,
    cards, icons,
    kit::{
        Kit,
        ask_pill::ask_pill_field,
        button::{ButtonVariant, button},
        dialog::{dialog_field, dialog_field_with},
        empty_state::empty_state,
        segmented::{SegmentedVariant, segment, segment_label, segmented_track},
        tokens::{Elevation, Radius, Size, Space, corner, row_height},
    },
    list::flat,
    projects_page::project_entries,
    refresh::{ChatSummary, ChatsIndex},
    roles,
    theme::{self, Palette},
    widgets::{
        ButtonRole, ORDINARY_ASK_WIDTH, dot, icon_button, pressable, screen_header, wide_page_shell,
    },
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
        AskScope, ScopeInputs, ScopeRequest, ScopedContext, ScopedContextBuilder, ScopedRunOptions,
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
    pub effort: Option<String>,
    pub handoff_from_msg_id: Option<String>,
    pub context_meeting_ids: Vec<String>,
    pub context_capped: bool,
    pub started: Instant,
}

struct ChatRunPlan {
    runner: String,
    options: core::ask_options::Options,
    local_target: bool,
    context: ScopedContext,
    visibility: u64,
    reply_msg_id: String,
}

/// Session state for the full-page Chats workspace.
#[derive(Default)]
pub struct ChatsUi {
    pending: Option<ChatRead>,
    pub filter: ChatFilter,
    pub active: Option<ChatThreadFull>,
    pub composer: TextEdit,
    pub drafts: HashMap<String, String>,
    pub renaming: bool,
    pub rename_input: TextEdit,
    rename_error: Option<String>,
    pub scope_picker: bool,
    scope_cursor: usize,
    pub scope_filter: TextEdit,
    pub retry_model_menu: Option<String>,
    pub running: Option<ChatRun>,
    pub unsaved_replies: Vec<ChatMessageRecord>,
    pub thread_errors: HashMap<String, String>,
    pub error: Option<String>,
    /// A history refresh changed the index but the open chat has not been reconciled yet.
    pub reconcile_pending: bool,
}

struct ChatRead {
    reply: Receiver<ChatResult>,
    generation: u64,
    requested: Option<String>,
    reconcile: bool,
    index: Arc<ChatsIndex>,
}

struct ChatResult {
    index: Option<ChatsIndex>,
    id: Option<String>,
    thread: std::io::Result<Option<ChatThreadFull>>,
}

impl ChatsUi {
    pub(super) fn cancel_read(&mut self) {
        self.pending = None;
    }

    fn opening(&self) -> bool {
        self.pending.as_ref().is_some_and(|read| !read.reconcile)
    }

    fn close_rename(&mut self) {
        self.renaming = false;
        self.rename_input.focused = false;
        super::project::clear_matching_notice(&mut self.error, &mut self.rename_error);
    }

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
        ChatScope::Organization(_) => "Company",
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

pub(super) fn to_chat_scope(scope: &AskScope) -> ChatScope {
    match scope {
        AskScope::AllMeetings => ChatScope::AllMeetings,
        AskScope::Meeting(id) => ChatScope::Meeting(id.clone()),
        AskScope::Project(id) => ChatScope::Project(id.clone()),
        AskScope::Team(id) => ChatScope::Team(id.clone()),
        AskScope::Organization(id) => ChatScope::Organization(id.clone()),
        AskScope::Person(id) => ChatScope::Person(id.clone()),
        AskScope::None => ChatScope::None,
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
                .map(|m| flat(&m.title))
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
            format!("Company: {name}")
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
const SEND_FAILED: &str = "Could not send the message. Try again.";
const PIN_FAILED: &str = "Could not pin the chat. Try again.";
const UNPIN_FAILED: &str = "Could not unpin the chat. Try again.";
const RENAME_FAILED: &str = "Could not rename the chat. Try again.";

fn chat_error(error: &std::io::Error, plain: &str) -> String {
    super::project::save_notice_for("chats", error, plain)
}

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

    /// Opens the first chat the new filter shows, or none, when it hides the open one.
    fn set_chat_filter(&mut self, filter: ChatFilter) {
        self.chats.filter = filter;
        if self.chats.active.is_some() && !self.filter_hides_active_chat() {
            return;
        }
        self.switch_chat_draft(None);
        self.chats.active = None;
        self.hub.chat_id = None;
        self.sync_active_chat(None);
    }

    fn filter_hides_active_chat(&self) -> bool {
        self.chats.active.as_ref().is_some_and(|active| {
            self.chats_index
                .threads
                .iter()
                .any(|t| t.id == active.meta.id && !filter_matches(t, self.chats.filter))
        })
    }

    /// Shows every chat again when the open one no longer fits the filter, so a chat someone
    /// opened or is typing in stays open.
    fn keep_active_chat_listed(&mut self) {
        if self.filter_hides_active_chat() {
            self.chats.filter = ChatFilter::All;
        }
    }

    fn switch_chat_draft(&mut self, next_id: Option<&str>) {
        let prev_id = self.chats.active.as_ref().map(|t| t.meta.id.clone());
        if prev_id.as_deref() == next_id {
            return;
        }
        if let Some(prev) = prev_id {
            let text = self.chats.composer.text.clone();
            if text.is_empty() {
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

    /// Reloads the open chat after a history refresh. A stream on another chat does not block
    /// it; a stream on the open chat defers it, leaving `reconcile_pending` set. Returns whether
    /// a reload was scheduled.
    pub(super) fn reconcile_active_chat(&mut self) -> bool {
        self.keep_active_chat_listed();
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
        self.chats.reconcile_pending = false;
        self.begin_chat_read(Some(id), true);
        true
    }

    fn install_chat(&mut self, full: ChatThreadFull) {
        self.switch_chat_draft(Some(&full.meta.id));
        if matches!(
            full.meta.scope,
            ChatScope::Project(_) | ChatScope::Person(_) | ChatScope::Team(_)
        ) {
            let key = format!("scope-{}", to_ask_scope(&full.meta.scope).hash());
            self.ask_settings
                .scoped_threads
                .insert(key, full.meta.id.clone());
        }
        self.upsert_chat_summary(&full);
        self.hub.chat_id = Some(full.meta.id.clone());
        self.chats.active = Some(full);
        self.keep_active_chat_listed();
    }

    fn show_created_chat(&mut self, full: ChatThreadFull) {
        self.enter_chats_page();
        self.chats.close_rename();
        self.chats.scope_picker = false;
        self.chats.error = None;
        self.install_chat(full);
    }

    pub(super) fn sync_active_chat(&mut self, requested: Option<String>) {
        self.chats.close_rename();
        self.chats.scope_picker = false;
        self.chats.error = None;
        self.switch_chat_draft(None);
        self.chats.active = None;
        self.hub.chat_id = requested.or_else(|| self.hub.chat_id.clone());
        self.begin_chat_read(self.hub.chat_id.clone(), false);
    }

    fn begin_chat_read(&mut self, requested: Option<String>, reconcile: bool) {
        let store = chat_store(self);
        let wake = self.waker.clone();
        let index = self.chats_index.clone();
        let filter = self.chats.filter;
        let (send, reply) = std::sync::mpsc::channel();
        self.chats.pending = Some(ChatRead {
            reply,
            generation: core::mutation_generation(),
            requested: requested.clone(),
            reconcile,
            index: index.clone(),
        });
        if std::thread::Builder::new()
            .name("chat-read".into())
            .spawn(move || {
                let mut result = ChatResult {
                    index: None,
                    id: requested,
                    thread: Ok(None),
                };
                result.thread = (|| {
                    if !reconcile && index.threads.is_empty() {
                        match store.list_cached_or_rebuild() {
                            Ok(entries) => {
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

                                result.index = Some(ChatsIndex { threads });
                            }
                            Err(error) if result.id.is_none() => return Err(error),
                            Err(_) => {}
                        }
                    }
                    if result.id.is_none() {
                        result.id = result
                            .index
                            .as_ref()
                            .unwrap_or(&index)
                            .threads
                            .iter()
                            .find(|t| filter_matches(t, filter))
                            .map(|t| t.id.clone());
                    }
                    let Some(id) = &result.id else {
                        return Ok(None);
                    };
                    let full = store.load_thread(id)?;
                    if !reconcile
                        && *id == core::chat_store::legacy_thread_id(core::ALL_KEY)
                        && let Some(thread) = &full
                    {
                        let _ = store.ensure_legacy_thread(
                            core::ALL_KEY,
                            ChatScope::AllMeetings,
                            &thread.meta.title,
                        );
                    }
                    Ok(full)
                })();
                if send.send(result).is_ok()
                    && let Some(wake) = wake
                {
                    wake();
                }
            })
            .is_err()
        {
            self.chats.cancel_read();
            self.chats.error = Some("Could not start loading the chat.".into());
        }
    }

    pub(super) fn poll_chat_read(&mut self) -> bool {
        let Some(read) = self.chats.pending.take() else {
            return false;
        };
        let result = match read.reply.try_recv() {
            Ok(result) => result,
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                self.chats.pending = Some(read);
                return false;
            }
            Err(_) => {
                self.chats.error = Some("Could not load the chat. Try again.".into());
                return true;
            }
        };
        if read.reconcile {
            if self.chats.active.as_ref().map(|t| &t.meta.id) != read.requested.as_ref() {
                return false;
            }
            if self
                .chats
                .running
                .as_ref()
                .is_some_and(|run| Some(&run.thread_id) == read.requested.as_ref())
            {
                self.chats.reconcile_pending = true;
                return false;
            }
        } else if self.hub.chat_id != read.requested || self.chats.active.is_some() {
            return false;
        }
        if read.generation != core::mutation_generation()
            || !Arc::ptr_eq(&read.index, &self.chats_index)
        {
            self.begin_chat_read(read.requested, read.reconcile);
            return false;
        }
        if let Some(index) = result.index {
            self.chats_index = Arc::new(index);
        }
        match result.thread {
            Ok(Some(full)) if result.id.as_ref() == Some(&full.meta.id) => {
                if read.reconcile {
                    self.chats.active = Some(full);
                } else {
                    self.install_chat(full);
                }
            }
            Ok(Some(_)) => self.chats.error = Some("Could not verify the selected chat.".into()),
            Ok(None) => {
                if let Some(id) = result.id {
                    self.remove_chat_summary(&id);
                }
                self.chats.close_rename();
                self.switch_chat_draft(None);
                self.chats.active = None;
                self.hub.chat_id = None;
            }
            Err(_) if read.reconcile => {
                self.chats.reconcile_pending = true;
                return false;
            }
            Err(error) => {
                self.chats.error = Some(chat_error(&error, "Could not open the chat. Try again."));
            }
        }
        true
    }

    pub fn start_new_chat(&mut self, scope: ChatScope) {
        self.chats.error = None;
        match chat_store(self).create_thread(scope, None, false) {
            Ok(meta) => {
                let full = ChatThreadFull {
                    meta: meta.clone(),
                    messages: Vec::new(),
                };
                self.show_created_chat(full);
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
            Err(error) => {
                self.chats.error =
                    Some(chat_error(&error, "Could not start a new chat. Try again."));
            }
        }
    }

    pub fn toggle_active_chat_pin(&mut self) {
        let Some(meta) = self.chats.active.as_ref().map(|t| t.meta.clone()) else {
            return;
        };
        match chat_store(self).set_pinned(&meta.id, !meta.pinned) {
            Ok(updated) => {
                if matches!(self.chats.error.as_deref(), Some(PIN_FAILED | UNPIN_FAILED)) {
                    self.chats.error = None;
                }
                if let Some(active) = &mut self.chats.active {
                    active.meta = updated;
                    let snapshot = active.clone();
                    self.upsert_chat_summary(&snapshot);
                    self.keep_active_chat_listed();
                }
                self.request_refresh();
            }
            Err(error) => {
                let plain = if meta.pinned {
                    UNPIN_FAILED
                } else {
                    PIN_FAILED
                };
                self.chats.error = Some(chat_error(&error, plain));
            }
        }
    }

    pub fn start_rename_active_chat(&mut self) {
        let Some(title) = self.chats.active.as_ref().map(|t| t.meta.title.clone()) else {
            return;
        };
        super::project::clear_matching_notice(&mut self.chats.error, &mut self.chats.rename_error);
        let mut edit = TextEdit::new(&title);
        edit.focused = true;
        self.chats.rename_input = edit;
        self.chats.renaming = true;
    }

    pub fn cancel_rename_active_chat(&mut self) {
        self.chats.close_rename();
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
                self.chats.close_rename();
                if let Some(active) = &mut self.chats.active {
                    active.meta = updated;
                    let snapshot = active.clone();
                    self.upsert_chat_summary(&snapshot);
                }
                self.request_refresh();
            }
            Err(error) => {
                let message = chat_error(&error, RENAME_FAILED);
                self.chats.rename_error = Some(message.clone());
                self.chats.error = Some(message);
            }
        }
    }

    /// Also closes a chat that is already gone from the store, and stops its answer.
    pub fn delete_chat(&mut self, id: &str) {
        if self
            .chats
            .running
            .as_ref()
            .is_some_and(|r| r.thread_id == id)
        {
            self.stop_chat_stream();
        }
        let store = chat_store(self);
        let deleted = match store.load_thread(id) {
            Ok(None) => Ok(()),
            _ => store.delete_thread(id).map(drop),
        };
        match deleted {
            Ok(()) => {
                self.chats.unsaved_replies.retain(|r| r.thread_id != id);
                self.chats.drafts.remove(id);
                self.chats.thread_errors.remove(id);
                self.remove_chat_summary(id);
                if self.chats.active.as_ref().is_some_and(|t| t.meta.id == id) {
                    self.hub.chat_id = None;
                    self.chats.active = None;
                    self.chats.composer = TextEdit::new("");
                    self.sync_active_chat(None);
                }
                self.request_refresh();
            }
            Err(error) => {
                self.chats.error =
                    Some(chat_error(&error, "Could not delete the chat. Try again."));
            }
        }
    }

    /// Whether this session holds a question or reply for the chat that the store may not show.
    fn chat_has_pending_work(&self, id: &str) -> bool {
        self.chats
            .running
            .as_ref()
            .is_some_and(|r| r.thread_id == id)
            || self.chats.unsaved_replies.iter().any(|r| r.thread_id == id)
            || self.chats.thread_errors.contains_key(id)
    }

    /// Whether a new scope goes to the open chat itself instead of starting a separate chat.
    /// The store still checks for messages that this session has not seen.
    fn scope_changes_in_place(&self) -> bool {
        self.chats.active.as_ref().is_some_and(|t| {
            t.messages.is_empty()
                && t.meta.promoted_from.is_none()
                && !self.chat_has_pending_work(&t.meta.id)
        })
    }

    /// Changes the scope of an empty chat in place. Any other chat starts a separate one.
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
        let store = chat_store(self);
        let result = if self.scope_changes_in_place() {
            store.fork_on_scope_change(&id, scope, None)
        } else {
            store.fork_thread(&id, scope, None)
        };
        match result {
            Ok(forked) => {
                let full = ChatThreadFull {
                    meta: forked.clone(),
                    messages: Vec::new(),
                };
                if forked.id == id {
                    self.ask_settings.scoped_threads.retain(|_, tid| *tid != id);
                }
                self.show_created_chat(full);
                self.request_refresh();
            }
            Err(error) => {
                self.chats.error = Some(chat_error(
                    &error,
                    "Could not change the chat scope. Try again.",
                ));
            }
        }
    }

    pub fn stop_chat_stream(&mut self) {
        if let Some(run) = &self.chats.running {
            run.cancel.stop();
        }
    }

    pub(super) fn load_scoped_ask_saved(&mut self, scope: &AskScope) -> (String, core::Saved) {
        let key = format!("scope-{}", scope.hash());
        let target_scope = to_chat_scope(scope);
        let Some(tid) = self.ask_settings.scoped_threads.get(&key).cloned() else {
            return (key, core::Saved::default());
        };
        match chat_store(self).load_thread(&tid) {
            Ok(Some(full)) if full.meta.scope == target_scope => (
                key,
                core::Saved {
                    messages: to_ask_messages(&full.messages),
                    ..Default::default()
                },
            ),
            _ => {
                self.ask_settings.scoped_threads.remove(&key);
                (key, core::Saved::default())
            }
        }
    }

    pub(super) fn stop_scoped_ask(&mut self, scope: &AskScope) {
        let key = format!("scope-{}", scope.hash());
        if let Some(tid) = self.ask_settings.scoped_threads.get(&key)
            && self
                .chats
                .running
                .as_ref()
                .is_some_and(|r| r.thread_id == *tid)
        {
            self.stop_chat_stream();
        }
    }

    pub(super) fn clear_scoped_ask_thread(&mut self, scope: &AskScope) {
        let key = format!("scope-{}", scope.hash());
        if let Some(tid) = self.ask_settings.scoped_threads.remove(&key)
            && self
                .chats
                .running
                .as_ref()
                .is_some_and(|r| r.thread_id == tid)
        {
            self.stop_chat_stream();
        }
        self.ask_errors.remove(&key);
        self.saved = core::Saved::default();
        self.show_latest_question();
    }

    pub(super) fn send_scoped_ask(
        &mut self,
        scope: AskScope,
        text: &str,
        retained_id: Option<&str>,
    ) {
        let key = format!("scope-{}", scope.hash());
        let question = text.trim().to_string();
        if question.is_empty() {
            return;
        }
        if self.chats.running.is_some() {
            self.ask_errors.insert(
                key,
                "Another answer is still being written. Wait for it to finish or stop it, then try again."
                    .into(),
            );
            return;
        }
        let target_scope = to_chat_scope(&scope);
        let store = chat_store(self);
        let saved_tid = self.ask_settings.scoped_threads.get(&key).cloned();
        if let Some(tid) = &saved_tid
            && self
                .chats
                .unsaved_replies
                .iter()
                .any(|r| r.thread_id == *tid)
        {
            self.ask_errors.insert(key, PENDING_REPLY_WARNING.into());
            return;
        }
        let existing = match saved_tid {
            Some(tid) => match store.load_thread(&tid) {
                Ok(Some(full)) if full.meta.scope == target_scope => Some(full),
                _ => {
                    self.ask_settings.scoped_threads.remove(&key);
                    None
                }
            },
            None => None,
        };
        let local_locked = existing.as_ref().is_some_and(|t| t.meta.local_locked);
        let preview_id = existing
            .as_ref()
            .map(|t| t.meta.id.clone())
            .unwrap_or_else(|| "pending".into());
        let prev_chat_err = self.chats.error.take();
        let Some(plan) = self.prepare_chat_run(&preview_id, &target_scope, local_locked) else {
            if let Some(err) = self.chats.error.take() {
                self.ask_errors.insert(key, err);
            }
            self.chats.error = prev_chat_err;
            return;
        };
        self.chats.error = prev_chat_err;
        let thread = match existing {
            Some(full) => full,
            None => match store.create_thread(target_scope, None, false) {
                Ok(meta) => ChatThreadFull {
                    meta,
                    messages: Vec::new(),
                },
                Err(error) => {
                    self.ask_errors.insert(key, chat_error(&error, SEND_FAILED));
                    return;
                }
            },
        };
        self.ask_settings
            .scoped_threads
            .insert(key.clone(), thread.meta.id.clone());
        let retained = retained_id.and_then(|rid| {
            thread
                .messages
                .iter()
                .find(|m| m.msg_id == rid && m.role == ChatRole::User)
                .cloned()
        });
        let saved_msg = match retained {
            Some(record) => {
                if plan.local_target
                    && !thread.meta.local_locked
                    && let Err(error) = store.lock_local(&thread.meta.id)
                {
                    self.ask_errors.insert(key, chat_error(&error, SEND_FAILED));
                    return;
                }
                record
            }
            None => match store.append_message(
                &thread.meta.id,
                ChatRole::User,
                question,
                MessageStatus::Complete,
                MessageProvenance::default(),
                Vec::new(),
                AppendOptions {
                    lock_local: plan.local_target,
                    expected_scope: Some(thread.meta.scope.clone()),
                    ..Default::default()
                },
            ) {
                Ok(record) => record,
                Err(error) => {
                    self.ask_errors.insert(key, chat_error(&error, SEND_FAILED));
                    return;
                }
            },
        };
        let saved_msg_id = saved_msg.msg_id.clone();
        let mut thread = match store.load_thread(&thread.meta.id) {
            Ok(Some(reloaded)) => reloaded,
            _ => thread,
        };
        thread.meta.local_locked |= plan.local_target;
        if !thread.messages.iter().any(|m| m.msg_id == saved_msg.msg_id) {
            thread.meta.updated_at = saved_msg.created_at.clone();
            thread.messages.push(saved_msg);
        }
        self.switch_chat_draft(Some(&thread.meta.id));
        self.saved = core::Saved {
            messages: to_ask_messages(&thread.messages),
            ..Default::default()
        };
        self.clear_question_draft();
        self.ask_errors.remove(&key);
        self.ask_settings.loaded_scope = key;
        self.thread_hidden = false;
        self.show_latest_question();
        self.start_prepared_chat_run(thread, &saved_msg_id, plan);
    }

    fn prepare_chat_run(
        &mut self,
        preview_thread_id: &str,
        scope: &ChatScope,
        local_locked: bool,
    ) -> Option<ChatRunPlan> {
        let Some(runner) = self.ask_runner_name().map(str::to_owned) else {
            self.chats.error = Some("Choose a model in Settings before chatting.".into());
            return None;
        };
        let settings = &self.ask_settings.connection.settings;
        let connection = settings.enabled.then(|| settings.clone());
        let options = core::ask_options::Options {
            connection,
            thinking: self.ask_thinking(),
            model: self.ask_model(),
            ..Default::default()
        };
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
            return None;
        }
        let visibility_guard = core::meeting_delete::read_visibility();
        let suppressed = match core::meeting_delete::suppressed_ids(&self.store.root) {
            Ok(ids) => ids,
            Err(error) => {
                self.chats.error = Some(chat_error(
                    &error,
                    "Could not verify deleted meetings. Refresh before chatting.",
                ));
                self.request_refresh();
                return None;
            }
        };
        let req = ScopeRequest {
            workspace_id: PERSONAL_WORKSPACE_ID,
            thread_id: preview_thread_id.to_owned(),
            scope: to_ask_scope(scope),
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
        let context = match ScopedContextBuilder::default().build(&req, &inputs) {
            Ok(ctx) => ctx,
            Err(error) => {
                self.chats.error = Some(error.to_string());
                return None;
            }
        };
        let reply_msg_id = match chat_store(self).new_message_id() {
            Ok(id) => id,
            Err(error) => {
                self.chats.error = Some(chat_error(&error, SEND_FAILED));
                return None;
            }
        };
        Some(ChatRunPlan {
            runner,
            options,
            local_target,
            context,
            visibility: *visibility_guard,
            reply_msg_id,
        })
    }

    fn start_prepared_chat_run(
        &mut self,
        thread: ChatThreadFull,
        question_msg_id: &str,
        plan: ChatRunPlan,
    ) {
        let Some(history) = history_through_question(&thread.messages, question_msg_id) else {
            self.chats.error =
                Some("Your question was removed before the chat started. Try again.".into());
            return;
        };
        let requested_model = match &plan.options.connection {
            Some(connection) => {
                let model = connection.model.trim();
                (!model.is_empty()).then(|| model.to_owned())
            }
            None => plan.options.model.clone(),
        };
        let endpoint_local = plan.options.connection.as_ref().map(is_local_connection);
        let effort = self
            .runners
            .iter()
            .find(|r| r.name == plan.runner)
            .filter(|r| core::ask_options::supports_thinking(r))
            .map(|_| plan.options.thinking.label().to_owned());
        let handoff_from_msg_id = thread
            .messages
            .iter()
            .rev()
            .find(|m| m.role == ChatRole::Assistant)
            .and_then(|m| {
                let model = m.provenance.model_requested.as_ref();
                (m.provenance.runner.as_deref() != Some(plan.runner.as_str())
                    || model != requested_model.as_ref())
                .then(|| m.msg_id.clone())
            });
        let thread_id = thread.meta.id.clone();
        self.chats.thread_errors.remove(&thread_id);
        let local_only = thread.meta.local_locked || plan.local_target;
        self.chats.cancel_read();
        self.switch_chat_draft(Some(&thread_id));
        self.hub.chat_id = Some(thread_id.clone());
        self.upsert_chat_summary(&thread);
        self.chats.active = Some(thread);

        self.generation += 1;
        let generation = self.generation;
        let events = self.events_tx.clone();
        let waker = self.waker.clone();
        let notify_id = thread_id.clone();
        let cancel = Cancel::new();
        let mut context = plan.context;
        context.thread_id = thread_id.clone();
        let context_meeting_ids = context.authorized_meeting_ids.clone();
        let context_capped = context.left_out > 0;
        #[cfg(test)]
        tests::capture_chat_run(&thread_id, &history, local_only);
        let run = ScopedRunOptions {
            options: plan.options,
            local_only,
            allow_cloud_fallback: false,
            expected_visibility: Some(plan.visibility),
        };
        let rx = spawn_with_options(
            context,
            history,
            plan.runner.clone(),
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
        if !self.ask_live_meeting() {
            self.ask_settings.pick = None;
        }
        self.chats.running = Some(ChatRun {
            thread_id,
            generation,
            reply_msg_id: plan.reply_msg_id,
            visibility: plan.visibility,
            cancel,
            rx,
            text: String::new(),
            runner: plan.runner,
            requested_model,
            endpoint_local,
            reported_model: None,
            effort,
            handoff_from_msg_id,
            context_meeting_ids,
            context_capped,
            started: Instant::now(),
        });
        self.request_refresh();
    }

    pub(super) fn retry_chat_answer(&mut self, answer_msg_id: &str) {
        if self.chats.running.is_some() {
            return;
        }
        let Some(mut thread) = self.chats.active.clone() else {
            return;
        };
        if self
            .chats
            .unsaved_replies
            .iter()
            .any(|r| r.thread_id == thread.meta.id)
        {
            self.chats.error = Some(PENDING_REPLY_WARNING.into());
            return;
        }
        let latest_answer = thread
            .messages
            .iter()
            .rev()
            .find(|m| m.role == ChatRole::Assistant)
            .map(|m| m.msg_id.as_str());
        if latest_answer != Some(answer_msg_id) {
            return;
        }
        let Some(answer_index) = thread
            .messages
            .iter()
            .position(|m| m.msg_id == answer_msg_id && m.role == ChatRole::Assistant)
        else {
            return;
        };
        let Some(question_msg_id) = thread.messages[..answer_index]
            .iter()
            .rev()
            .find(|m| m.role == ChatRole::User)
            .map(|m| m.msg_id.clone())
        else {
            return;
        };
        self.chats.retry_model_menu = None;
        self.chats.error = None;
        let thread_id = thread.meta.id.clone();
        let scope = thread.meta.scope.clone();
        let local_locked = thread.meta.local_locked;
        let Some(plan) = self.prepare_chat_run(&thread_id, &scope, local_locked) else {
            return;
        };
        if plan.local_target && !thread.meta.local_locked {
            if let Err(error) = chat_store(self).lock_local(&thread_id) {
                self.chats.error =
                    Some(chat_error(&error, "Could not retry the answer. Try again."));
                return;
            }
            thread.meta.local_locked = true;
        }
        self.start_prepared_chat_run(thread, &question_msg_id, plan);
    }

    pub fn send_chat_message(&mut self) {
        if self.chats.opening() || self.chats.running.is_some() {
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
        let preview_id = self
            .chats
            .active
            .as_ref()
            .map(|t| t.meta.id.clone())
            .unwrap_or_else(|| "pending".into());
        let Some(plan) = self.prepare_chat_run(&preview_id, &target_scope, local_locked) else {
            return;
        };

        let store = chat_store(self);
        let thread = match self.chats.active.clone() {
            Some(full) => full,
            None => match store.create_thread(target_scope, None, false) {
                Ok(meta) => ChatThreadFull {
                    meta,
                    messages: Vec::new(),
                },
                Err(error) => {
                    self.chats.error = Some(chat_error(&error, SEND_FAILED));
                    return;
                }
            },
        };
        let saved_msg = match store.append_message(
            &thread.meta.id,
            ChatRole::User,
            question,
            MessageStatus::Complete,
            MessageProvenance::default(),
            Vec::new(),
            AppendOptions {
                lock_local: plan.local_target,
                expected_scope: Some(thread.meta.scope.clone()),
                ..Default::default()
            },
        ) {
            Ok(record) => record,
            Err(error) => {
                self.chats.error = Some(chat_error(&error, SEND_FAILED));
                if let Ok(Some(stored)) = store.load_thread(&thread.meta.id)
                    && stored.meta.scope != thread.meta.scope
                {
                    self.upsert_chat_summary(&stored);
                    self.chats.active = Some(stored);
                }
                return;
            }
        };
        let saved_msg_id = saved_msg.msg_id.clone();
        let mut thread = match store.load_thread(&thread.meta.id) {
            Ok(Some(reloaded)) => reloaded,
            _ => thread,
        };
        thread.meta.local_locked |= plan.local_target;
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
        let thread_id = thread.meta.id.clone();
        self.chats.drafts.remove(&thread_id);
        self.chats.composer = TextEdit::new("");
        self.chats.retry_model_menu = None;
        self.start_prepared_chat_run(thread, &saved_msg_id, plan);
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
        self.apply_chat_progress_guarded(
            thread_id,
            generation,
            event,
            core::meeting_delete::read_visibility(),
        );
    }

    fn apply_chat_progress_guarded(
        &mut self,
        thread_id: String,
        generation: u64,
        event: AskProgress,
        visibility_guard: std::sync::RwLockReadGuard<'_, u64>,
    ) {
        let matches = self
            .chats
            .running
            .as_ref()
            .is_some_and(|r| r.thread_id == thread_id && r.generation == generation);
        if !matches {
            return;
        }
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
                    Some(_) if stopped => {
                        let partial = (!run.text.trim().is_empty()).then_some(run.text);
                        (partial, MessageStatus::Stopped, None)
                    }
                    Some(Ok(answer)) => (Some(answer), MessageStatus::Complete, None),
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
                        effort: run.effort,
                        duration_ms: Some(duration_ms),
                        context_meeting_ids: run.context_meeting_ids,
                        context_capped: run.context_capped,
                        handoff_from_msg_id: run.handoff_from_msg_id,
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
                            ..Default::default()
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
                                "Reply generated but could not be saved. {}",
                                chat_error(&save_err, "Try again.")
                            ));
                        }
                    }
                }
                if let Some(msg) = &err_msg {
                    self.chats
                        .thread_errors
                        .insert(run.thread_id.clone(), msg.clone());
                } else {
                    self.chats.thread_errors.remove(&run.thread_id);
                }
                if self.active_scoped_thread_id() == Some(run.thread_id.as_str())
                    && let Some(key) = self.active_scoped_key()
                {
                    if let Some(msg) = &err_msg {
                        self.ask_errors.insert(key, msg.clone());
                    } else {
                        self.ask_errors.remove(&key);
                    }
                    if let Some(record) = &saved_reply {
                        self.saved
                            .messages
                            .extend(to_ask_messages(std::slice::from_ref(record)));
                        self.show_latest_question();
                    }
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
                ..Default::default()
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
                    format!(
                        "Still could not save the reply. {}",
                        chat_error(&error, "Try again.")
                    ),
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
        .on_press(move |s: &mut State| s.set_chat_filter(f))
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

    if filtered.is_empty() && s.chats.opening() {
        list = list.child(roles::META.wrap("Loading chats…", p.faint));
    } else if filtered.is_empty() {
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
                            .py(row_height(2.0 * Space::X10) / 2.0)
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
                    .radius(corner(Radius::CARD))
                    .fill(if selected { p.sel } else { p.card })
                    .hover(p.chip)
                    .on_press(move |s: &mut State| s.open_chats(Some(id.clone()))),
                ),
            );
        }
    }
    list
}

/// The date comes first so a long title cannot cut it off.
fn meeting_choice(m: &core::Meeting) -> String {
    let title = flat(&m.title);
    match m.started {
        Some(at) => format!("Meeting {}: {title}", at.format("%-d %b %Y, %H:%M")),
        None => format!("Meeting: {title}"),
    }
}

const SCOPE_WIDTH: f32 = 480.0;
const SCOPE_HEIGHT: f32 = 46.0;
const SCOPE_VISIBLE: usize = 6;

enum ScopeItem {
    All,
    Project(String, String),
    Organization(String, String),
    Meeting(usize),
}

impl ScopeItem {
    fn scope(&self, s: &State) -> ChatScope {
        match self {
            Self::All => ChatScope::AllMeetings,
            Self::Project(id, _) => ChatScope::Project(id.clone()),
            Self::Organization(id, _) => ChatScope::Organization(id.clone()),
            Self::Meeting(i) => ChatScope::Meeting(s.meetings[*i].id.clone()),
        }
    }

    fn key(&self, s: &State) -> String {
        match self {
            Self::All => "chat-scope-all".into(),
            Self::Project(id, _) => format!("chat-scope-proj-{id}"),
            Self::Organization(id, _) => format!("chat-scope-org-{id}"),
            Self::Meeting(i) => format!("chat-scope-meeting-{}", s.meetings[*i].id),
        }
    }

    fn row(&self, s: &State, p: Palette, index: usize) -> El {
        let (name, kind, label, icon) = match self {
            Self::All => (
                "All notes".into(),
                "",
                "All notes".into(),
                &icons::FILE_TEXT,
            ),
            Self::Project(_, name) => (
                flat(name),
                "Project",
                format!("Project: {}", flat(name)),
                &icons::FOLDER,
            ),
            Self::Organization(_, name) => (
                flat(name),
                "Company",
                format!("Company: {}", flat(name)),
                &icons::BUILDING_2,
            ),
            Self::Meeting(i) => {
                let m = &s.meetings[*i];
                (
                    flat(&m.title),
                    "Meeting",
                    meeting_choice(m),
                    &icons::CALENDAR_CHECK,
                )
            }
        };
        let date = match self {
            Self::Meeting(i) => s.meetings[*i]
                .started
                .map(|at| at.format("%-d %b %Y, %H:%M").to_string()),
            _ => None,
        };
        let scope = self.scope(s);
        let selected = s
            .chats
            .active
            .as_ref()
            .is_some_and(|t| t.meta.scope == scope);
        super::widgets::scope_list_row(name, kind, date.as_deref(), icon, selected, p.ink, p)
            .h(SCOPE_HEIGHT)
            .key(self.key(s))
            .label(label)
            .fill(if index == s.chats.scope_cursor {
                p.sel
            } else {
                p.card
            })
            .on_key(scope_key)
            .on_press(move |s: &mut State, tx: &mut Tx| choose_scope(s, tx, scope.clone()))
    }
}

fn scope_items(s: &State) -> Vec<ScopeItem> {
    let query = core::normalize_search_text(&s.chats.scope_filter.text);
    let matches =
        |name: &str| query.is_empty() || core::normalize_search_text(name).contains(&query);
    let mut items = Vec::new();
    if matches("All notes") {
        items.push(ScopeItem::All);
    }
    items.extend(
        project_entries(s)
            .into_iter()
            .filter(|x| matches(&x.name))
            .map(|x| ScopeItem::Project(x.id, x.name)),
    );
    items.extend(
        super::companies::live_orgs(&s.orgs)
            .into_iter()
            .filter(|(_, org)| matches(&org.name))
            .map(|(id, org)| ScopeItem::Organization(id.to_owned(), org.name.clone())),
    );
    items.extend(
        s.meetings
            .iter()
            .enumerate()
            .filter(|(_, m)| matches(&m.title))
            .map(|(i, _)| ScopeItem::Meeting(i)),
    );
    items
}

fn choose_scope(s: &mut State, tx: &mut Tx, scope: ChatScope) {
    s.fork_active_chat_scope(scope);
    tx.focus("chat-scope-toggle", true);
}

fn scope_list_key(s: &State) -> String {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hash = DefaultHasher::new();
    s.chats.scope_filter.text.hash(&mut hash);
    format!("chat-scope-list-{}", hash.finish())
}

fn submit_scope(s: &mut State, tx: &mut Tx) {
    if let Some(item) = scope_items(s).get(s.chats.scope_cursor) {
        let scope = item.scope(s);
        choose_scope(s, tx, scope);
    }
}

fn scope_key(s: &mut State, e: &rune::KeyEvent, tx: &mut Tx) -> bool {
    match e.key {
        rune::Key::Escape => {
            s.chats.scope_picker = false;
            tx.focus("chat-scope-toggle", true);
        }
        rune::Key::Up | rune::Key::Down => {
            let last = scope_items(s).len().saturating_sub(1);
            let current = s.chats.scope_cursor;
            let next = if e.key == rune::Key::Up {
                current.saturating_sub(1)
            } else {
                (current + 1).min(last)
            };
            s.chats.scope_cursor = next;
            tx.focus("chat-scope-search", true);
            tx.scroll_to_y(
                scope_list_key(s),
                next.saturating_sub(SCOPE_VISIBLE - 1) as f32 * SCOPE_HEIGHT,
            );
        }
        _ => return false,
    }
    true
}

fn scope_picker_panel(s: &State, k: &Kit, p: Palette) -> El {
    let items = Arc::new(scope_items(s));
    let active = items.get(s.chats.scope_cursor).map(|item| item.key(s));
    let n = items.len();
    let list = if n == 0 {
        roles::META
            .wrap(
                s.company_read_status().unwrap_or("No matching notes."),
                p.faint,
            )
            .key("chat-scope-empty")
    } else {
        let rows = if n <= SCOPE_VISIBLE {
            col()
                .w_full()
                .children(items.iter().enumerate().map(|(i, item)| item.row(s, p, i)))
        } else {
            let keys = items.clone();
            col()
                .w_full()
                .growth(rune::GrowthSpec::default())
                .virtual_rows(
                    n,
                    SCOPE_HEIGHT,
                    move |s: &State, i| std::borrow::Cow::Owned(keys[i].key(s)),
                    move |s: &State, i| items[i].row(s, p, i),
                )
        };
        col()
            .w_full()
            .h(n.min(SCOPE_VISIBLE) as f32 * SCOPE_HEIGHT)
            .key(scope_list_key(s))
            .role("listbox")
            .label("Chat scope")
            .scroll(rune::ScrollSpec {
                stick_bottom: false,
            })
            .child(rows)
    };
    col().w_full().items_start().child(
        cards::panel(p)
            .key("chats-scope-picker")
            .w_full()
            .max_w(SCOPE_WIDTH)
            .px(Space::X6)
            .py(Space::X6)
            .gap(Space::X6)
            .child(dialog_field_with(
                &s.chats.scope_filter,
                (
                    "chat-scope-search",
                    "Filter projects, companies or meetings...",
                ),
                |s| &mut s.chats.scope_filter,
                submit_scope,
                k,
                p,
                |input| {
                    input
                        .active_descendant(active)
                        .on_change(|s: &mut State, tx: &mut Tx| {
                            s.chats.scope_cursor = 0;
                            tx.scroll_to_y(scope_list_key(s), 0.0);
                        })
                        .on_key(scope_key)
                },
            ))
            .child(list)
            .child(roles::META.wrap(
                if s.scope_changes_in_place() {
                    "Choose which notes this chat can use."
                } else {
                    "Changing the scope starts a new chat, so notes don't mix."
                },
                p.faint,
            )),
    )
}

fn retry_model_choices(s: &State, local_locked: bool) -> Vec<(String, String, Option<String>)> {
    if s.ask_settings.connection.settings.enabled {
        return Vec::new();
    }
    let mut choices = Vec::new();
    for (agent, runner_name, models, _) in super::ask_settings::picker_groups(s) {
        let runner = s.runners.iter().find(|r| r.name == runner_name);
        for (model_name, model) in models {
            if local_locked && !runner.is_some_and(|r| is_local_runner(r, model.as_deref())) {
                continue;
            }
            choices.push((
                format!("{agent} \u{b7} {model_name}"),
                runner_name.clone(),
                model,
            ));
        }
    }
    choices
}

fn message_card(
    s: &State,
    msg: &ChatMessageRecord,
    answer_actions: bool,
    k: &Kit,
    p: Palette,
    layer: &mut Vec<El>,
) -> El {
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
    let actions = (!is_user).then(|| {
        let copy_text = msg.text.clone();
        let copy = button("Copy", ButtonVariant::Ghost, p)
            .key(format!("chat-copy-{}", msg.msg_id))
            .on_press(move |_s: &mut State, tx: &mut Tx| tx.copy(copy_text.clone()));
        let mut row = row().items_center().gap(Space::X6).child(copy);
        if answer_actions {
            let running = s.chats.running.is_some();
            let retry_id = msg.msg_id.clone();
            let retry =
                button("Retry", ButtonVariant::Ghost, p).key(format!("chat-retry-{}", msg.msg_id));
            let retry = if running {
                retry.disabled(true).inert()
            } else {
                retry.on_press(move |s: &mut State| s.retry_chat_answer(&retry_id))
            };
            row = row.child(retry);

            let local_locked = s.chats.active.as_ref().is_some_and(|t| t.meta.local_locked);
            let choices = retry_model_choices(s, local_locked);
            if !choices.is_empty() {
                let menu_key = format!("chat-retry-model-{}", msg.msg_id);
                let open =
                    !running && s.chats.retry_model_menu.as_deref() == Some(msg.msg_id.as_str());
                let toggle_id = msg.msg_id.clone();
                let retry_with = button("Retry with...", ButtonVariant::Ghost, p)
                    .key(menu_key.clone())
                    .expanded(open);
                let retry_with = if running {
                    retry_with.disabled(true).inert()
                } else {
                    retry_with.on_press(move |s: &mut State| {
                        s.chats.retry_model_menu =
                            if s.chats.retry_model_menu.as_deref() == Some(toggle_id.as_str()) {
                                None
                            } else {
                                Some(toggle_id.clone())
                            };
                    })
                };
                let retry_with = super::ask_settings::retry_model_menu(
                    &menu_key,
                    retry_with,
                    open,
                    &msg.msg_id,
                    choices,
                    k,
                    layer,
                );
                row = row.child(retry_with);
            }
        }
        row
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
        .children(actions)
}

fn header_row(content: impl IntoIterator<Item = El>, actions: impl IntoIterator<Item = El>) -> El {
    row()
        .w_full()
        .min_w(Space::X0)
        .items_center()
        .gap(Space::X8)
        .child(
            row()
                .grow(Space::X1)
                .shrink()
                .min_w(Space::X0)
                .items_center()
                .gap(Space::X8)
                .clip_rounded(Space::X0)
                .children(content),
        )
        .children(actions)
}

fn scope_chip(label: String, p: Palette) -> El {
    row()
        .key("chat-scope-chip")
        .h(Size::CHIP)
        .px(Space::X12)
        .items_center()
        .shrink()
        .min_w(Space::X0)
        .radius(Radius::CHIP)
        .fill(p.chip)
        .child(
            text(label.as_str())
                .font(roles::control_style(
                    rune::TextStyle::new(12.0, 500.0).lh(Size::CHIP),
                ))
                .color(p.soft)
                .truncate()
                .shrink()
                .min_w(Space::X0),
        )
        .label(label)
}

fn conversation_pane(s: &State, k: &Kit, p: Palette, narrow: bool, layer: &mut Vec<El>) -> El {
    if s.chats.opening() {
        return col().child(roles::SMALL.wrap("Loading chat…", p.soft));
    }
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
    let (delete_id, delete_title) = (active.meta.id.clone(), active.meta.title.clone());
    let delete_key = format!("chat-delete-{delete_id}");
    let streaming_here = s
        .chats
        .running
        .as_ref()
        .filter(|r| r.thread_id == active.meta.id);

    let title_block = if s.chats.renaming {
        let field = dialog_field(
            &s.chats.rename_input,
            ("chat-rename-input", "Chat title"),
            |s| &mut s.chats.rename_input,
            |s, _tx: &mut Tx| s.submit_rename_active_chat(),
            k,
            p,
        )
        .grow(Space::X1)
        .shrink()
        .min_w(Space::X0);
        header_row(
            [field],
            [
                button("Save", ButtonVariant::Primary, p)
                    .key("chat-rename-save")
                    .on_press(|s: &mut State| s.submit_rename_active_chat()),
                button("Cancel", ButtonVariant::Ghost, p)
                    .key("chat-rename-cancel")
                    .on_press(State::cancel_rename_active_chat),
            ],
        )
        .on_key_preview(|s: &mut State, e: &rune::KeyEvent, tx: &mut Tx| {
            if e.key == rune::Key::Escape {
                s.cancel_rename_active_chat();
                tx.blur();
                return true;
            }
            false
        })
    } else {
        let title = roles::SECTION.line(active.meta.title.clone(), p.ink);
        let chip = scope_chip(scope_text, p);
        let actions = [
            button("Scope", ButtonVariant::Neutral, p)
                .key("chat-scope-toggle")
                .on_press(|s: &mut State, tx: &mut Tx| {
                    s.chats.scope_picker = !s.chats.scope_picker;
                    if s.chats.scope_picker {
                        if s.orgs.orgs.is_empty() && !s.companies.read_error {
                            s.retry_company_read();
                            #[cfg(test)]
                            if s.scan_tx.is_none() {
                                s.load_missing_orgs();
                            }
                        }
                        s.chats.scope_filter = TextEdit::new("");
                        s.chats.scope_cursor = 0;
                        tx.focus("chat-scope-search", true);
                    }
                }),
            button(
                if active.meta.pinned { "Pinned" } else { "Pin" },
                ButtonVariant::Ghost,
                p,
            )
            .key("chat-pin-toggle")
            .on_press(State::toggle_active_chat_pin),
            button("Rename", ButtonVariant::Ghost, p)
                .key("chat-rename-start")
                .on_press(State::start_rename_active_chat),
            button("Delete", ButtonVariant::Danger, p)
                .key(delete_key.clone())
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    s.ask_to_delete_chat(&delete_id, &delete_title, &delete_key, tx)
                }),
        ];
        if narrow {
            col().w_full().gap(Space::X4).child(title.w_full()).child(
                row()
                    .w_full()
                    .gap(Space::X4)
                    .items_center()
                    .child(chip.px(Space::X8))
                    .children(actions.map(|action| action.px(Space::X4))),
            )
        } else {
            header_row([title.grow(Space::X1).shrink(), chip], actions)
        }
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
        let latest_answer_id = active
            .messages
            .iter()
            .rev()
            .find(|m| m.role == ChatRole::Assistant)
            .map(|m| m.msg_id.as_str());
        let mut msgs = col().w_full().gap(Space::X10);
        for msg in &active.messages {
            let answer_actions = latest_answer_id == Some(msg.msg_id.as_str());
            msgs = msgs.child(message_card(s, msg, answer_actions, k, p, layer));
        }
        for unsaved in unsaved_here {
            let retry_id = unsaved.msg_id.clone();
            msgs = msgs.child(
                col()
                    .key(format!("chat-unsaved-{}", unsaved.msg_id))
                    .w_full()
                    .gap(Space::X6)
                    .child(message_card(s, unsaved, false, k, p, layer))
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

    body
}

/// The shared Ask bar below the chats scroll viewport, writing to the open chat.
fn composer_dock(s: &State, k: &Kit, p: Palette, narrow: bool) -> Option<El> {
    let active = s.chats.active.as_ref()?;
    let streaming_here = s
        .chats
        .running
        .as_ref()
        .is_some_and(|run| run.thread_id == active.meta.id);
    let action = if streaming_here {
        icon_button(
            &icons::STOP,
            "Stop",
            "chat-stop-button",
            ButtonRole::Primary,
            quiet(p),
        )
        .on_press(State::stop_chat_stream)
    } else {
        let ready = !s.chats.composer.text.trim().is_empty();
        icon_button(
            &icons::ARROW_UP,
            "Send (Enter)",
            "chat-send-button",
            ButtonRole::Primary,
            if ready { p } else { quiet(p) },
        )
        .on_press(State::send_chat_message)
    }
    .size(DOCK_BUTTON, DOCK_BUTTON)
    .radius(DOCK_BUTTON / 2.0)
    .preserve_focus_on_press(true);
    let input = ask_pill_field(
        &s.chats.composer,
        ("chat-composer-input", "Ask a question in this chat"),
        DOCK_BUTTON,
        |s| &mut s.chats.composer,
        |s, _tx: &mut Tx| s.send_chat_message(),
        k,
    );
    let ring = if s.chats.composer.focused {
        p.accent
    } else {
        p.line
    };
    let composer = row()
        .w_full()
        .h(Size::ASK)
        .pl(Space::X20)
        .pr(Space::X8)
        .gap(Space::X4)
        .items_center()
        .radius(Radius::ASK)
        .fill(p.card)
        .shadow(Space::X2, Space::X12, p.shadow)
        .box_shadow(Elevation::ring(ring))
        .child(input)
        .child(super::ask::options_button(s, p))
        .child(action)
        .key("chat-composer")
        .max_w(ORDINARY_ASK_WIDTH)
        .on_press(|_: &mut State, tx: &mut Tx| tx.focus("chat-composer-input", false));

    Some(
        col()
            .w_full()
            .items_center()
            .px(if narrow { 16.0 } else { Size::PAGE_GUTTER })
            .pt(Space::X10)
            .pb(Space::X14)
            .fill(p.bg)
            .child(composer),
    )
}

/// The Ask bar's own button colours while there is nothing to send.
fn quiet(p: Palette) -> Palette {
    Palette {
        button_fill: p.chip,
        button_ink: p.ink,
        button_primary_hover: p.button_hover,
        button_primary_pressed: p.button_pressed,
        ..p
    }
}

/// Renders the full-page Persistent Chats workspace.
pub fn pane(s: &State, k: &Kit, p: Palette, narrow: bool) -> El {
    let mut layer = Vec::new();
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
            .child(conversation_pane(s, k, p, narrow, &mut layer))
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
                    .child(conversation_pane(s, k, p, narrow, &mut layer)),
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

    if s.chats.active.is_some() {
        super::ask::mount_ask_menus(s, k, p, &mut layer);
    }
    let viewport = super::widgets::scroll(wide_page_shell(narrow, body, p), "chats-scroll");
    col()
        .key("chats-pane")
        .grow(Space::X1)
        .min_w(Space::X0)
        .min_h(Space::X0)
        .child(viewport.frame_motion(rune::Anim::INSTANT))
        .children(composer_dock(s, k, p, narrow))
        .children(layer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::nav::Page;
    use sidenote::core::{StateStore, chat_store::SCOPE_CHANGED};

    #[cfg(test)]
    thread_local! {
        static CHAT_RUN_CAPTURES: std::cell::RefCell<Vec<(String, Vec<core::Message>, bool)>> =
            const { std::cell::RefCell::new(Vec::new()) };
    }

    #[cfg(test)]
    pub(super) fn capture_chat_run(thread_id: &str, history: &[core::Message], local_only: bool) {
        CHAT_RUN_CAPTURES.with(|captures| {
            captures
                .borrow_mut()
                .push((thread_id.to_owned(), history.to_vec(), local_only));
        });
    }

    #[cfg(test)]
    fn chat_run_captures() -> Vec<(String, Vec<core::Message>, bool)> {
        CHAT_RUN_CAPTURES.with(|captures| captures.borrow().clone())
    }

    #[cfg(test)]
    fn clear_chat_run_captures() {
        CHAT_RUN_CAPTURES.with(|captures| captures.borrow_mut().clear());
    }

    #[cfg(test)]
    thread_local! {
        static CARD_TEST_RECORD: std::cell::RefCell<Option<(ChatMessageRecord, bool)>> =
            const { std::cell::RefCell::new(None) };
    }

    #[cfg(test)]
    fn card_test_view(s: &State, _: &mut rune::Cx<State>) -> El {
        CARD_TEST_RECORD.with(|record| {
            let record = record.borrow();
            let (record, answer_actions) = record.as_ref().unwrap();
            let p = theme::palette(true);
            let k = theme::kit(&p);
            let mut layer = Vec::new();
            message_card(s, record, *answer_actions, &k, p, &mut layer)
        })
    }

    #[cfg(test)]
    fn assert_buttons_fit(
        elements: &[rune::ElementInfo],
        keys: &[&str],
        window_w: f32,
        context: &str,
    ) {
        let mut rects = Vec::with_capacity(keys.len());
        for key in keys {
            let button = elements
                .iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some(*key))
                .unwrap_or_else(|| panic!("missing {key} for {context}"));
            let [x, _, width, _] = button.rect;
            assert!(
                width > 0.0 && x >= 0.0 && x + width <= window_w,
                "{key} at {x} with width {width} exceeds {window_w} for {context}"
            );
            rects.push((*key, x, x + width));
        }
        for pair in rects.windows(2) {
            let (left_key, _, left_end) = pair[0];
            let (right_key, right_start, _) = pair[1];
            assert!(
                left_end <= right_start,
                "{left_key} ends at {left_end} past {right_key} starting at {right_start} for {context}"
            );
        }
    }

    #[test]
    fn scope_list_tells_meetings_with_one_name_apart() {
        use chrono::TimeZone as _;
        let _scoped = crate::test_paths::scoped();
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path(), "0");
        for (id, day) in [("a", 3), ("b", 10)] {
            let mut m = meeting(id);
            m.started = chrono::Local
                .with_ymd_and_hms(2026, 12, day, 14, 30, 0)
                .single();
            state.meetings.push(m);
        }
        state.start_new_chat(ChatScope::AllMeetings);
        state.chats.scope_picker = true;
        let mut rt = rune::Runtime::new(
            state,
            crate::ui::view,
            (1000.0, 700.0),
            rune::Env::default(),
        );
        rt.settle_all();
        rt.frame(0.0);
        let elements = rt.elements();
        for (key, label) in [
            (
                "chat-scope-meeting-a",
                "Meeting 3 Dec 2026, 14:30: Launch review",
            ),
            (
                "chat-scope-meeting-b",
                "Meeting 10 Dec 2026, 14:30: Launch review",
            ),
        ] {
            let choice = elements
                .iter()
                .find(|e| e.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("missing {key}"));
            assert_eq!(choice.label.as_deref(), Some(label));
        }
        rt.set_viewport((360.0, 700.0), 1.0);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        for key in ["chat-scope-meeting-a", "chat-scope-meeting-b"] {
            assert_buttons_fit(&rt.elements(), &[key], 360.0, "scope list at 360");
        }
    }

    fn add_scope_project(state: &mut State, id: &str, name: &str) {
        state.areas.catalog.projects.insert(
            id.into(),
            core::areas::Project {
                schema_version: 1,
                id: id.into(),
                name: name.into(),
                area_id: None,
                status: core::areas::Status::Active,
                converted_to: None,
                extra: std::collections::BTreeMap::new(),
            },
        );
    }

    fn scope_picker_runtime(state: State, width: f32) -> rune::Runtime<State> {
        let mut rt = rune::Runtime::with_text(
            state,
            crate::ui::view,
            (width, 900.0),
            rune::Env::default(),
            rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        rt
    }

    #[test]
    fn scope_menu_reaches_every_project_and_meeting_and_handles_empty_search() {
        let _scoped = crate::test_paths::scoped();
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path(), "0");
        for i in 0..30 {
            let id = format!("item-{i:02}");
            let name = format!("Harbour {i:02}");
            add_scope_project(&mut state, &id, &name);
            let mut m = meeting(&id);
            m.title = name;
            state.meetings.push(m);
        }
        state.start_new_chat(ChatScope::AllMeetings);
        state.chats.scope_picker = true;
        let mut rt = scope_picker_runtime(state, 1320.0);
        let items = scope_items(&rt.state);
        assert_eq!(items.len(), 61);
        assert_eq!(items[0].scope(&rt.state), ChatScope::AllMeetings);
        rt.update(|s, tx| tx.scroll_to_bottom_instant(scope_list_key(s)));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("chat-scope-meeting-item-29").is_some());
        for i in 0..30 {
            rt.update(|s, _| s.chats.scope_filter = TextEdit::new(format!("harbour {i:02}")));
            rt.frame(0.0);
            let found = scope_items(&rt.state);
            assert_eq!(found.len(), 2);
            for (index, kind) in ["proj", "meeting"].iter().enumerate() {
                let key = format!("chat-scope-{kind}-item-{i:02}");
                assert_eq!(found[index].key(&rt.state), key);
                assert!(rt.find(&key).is_some());
            }
        }
        rt.update(|s, _| s.chats.scope_filter = TextEdit::new("no such harbour"));
        rt.frame(0.0);
        assert!(rt.find("chat-scope-empty").is_some());
        assert!(rt.find(&scope_list_key(&rt.state)).is_none());
    }

    #[test]
    fn chats_first_loads_saved_companies_and_uses_company_throughout() {
        let _scoped = crate::test_paths::scoped();
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path(), "0");
        core::TaskStore::new(dir.path().to_path_buf())
            .update_org("fern", |o| o.name = "Fernwick".into())
            .unwrap();
        state.start_new_chat(ChatScope::AllMeetings);
        assert!(state.orgs.orgs.is_empty());
        let mut rt = scope_picker_runtime(state, 1280.0);
        press(&mut rt, "chat-scope-toggle");
        rt.key(rune::Key::Text("fernwick".into()).into());
        rt.frame(0.0);
        let elements = rt.elements();
        let option = elements
            .iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some("chat-scope-org-fern"))
            .unwrap();
        assert_eq!(option.accessible_name.as_deref(), Some("Company: Fernwick"));
        assert!(
            elements
                .iter()
                .any(|e| e.path.starts_with(&format!("{}/", option.path))
                    && e.text.as_deref() == Some("Company"))
        );
        rt.key(rune::Key::Enter.into());
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let elements = rt.elements();
        assert!(elements.iter().any(|e| !e.exiting
            && e.key.as_deref() == Some("chat-scope-chip")
            && e.label.as_deref() == Some("Company: Fernwick")));
        assert!(
            elements
                .iter()
                .any(|e| !e.exiting && e.text.as_deref() == Some("Company · 0 msgs"))
        );
    }

    #[test]
    fn scope_search_distinguishes_pending_and_failed_reads_from_no_matches() {
        let _scoped = crate::test_paths::scoped();
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path(), "0");
        state.start_new_chat(ChatScope::AllMeetings);
        state.chats.scope_picker = true;
        state.chats.scope_filter = TextEdit::new("fernwick");
        assert!(state.companies.begin_catalog_read());
        let mut rt = scope_picker_runtime(state, 1280.0);
        for expected in ["Reading companies...", "Could not read companies."] {
            assert!(rt.elements().iter().any(|e| !e.exiting
                && e.key.as_deref() == Some("chat-scope-empty")
                && e.text.as_deref() == Some(expected)));
            rt.update(|s, _| {
                s.companies.finish_catalog_read();
                s.companies.org_read_error = true;
            });
            rt.frame(0.0);
        }
    }

    #[test]
    fn dated_scope_titles_and_all_notes_fit_on_desktop_and_mobile() {
        let _scoped = crate::test_paths::scoped();
        let started = chrono::Local::now();
        for width in [1280.0, 360.0] {
            let dir = tempfile::tempdir().unwrap();
            let mut state = state_in(dir.path(), "0");
            let titles = ["Harbour planning 01", "Harbour planning 02"];
            for title in titles {
                let mut m = meeting(title);
                m.title = title.into();
                m.started = Some(started);
                state.meetings.push(m);
            }
            state.start_new_chat(ChatScope::AllMeetings);
            let mut rt = scope_picker_runtime(state, width);
            press(&mut rt, "chat-scope-toggle");
            let elements = rt.elements();
            let chip = elements
                .iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some("chat-scope-chip"))
                .unwrap();
            assert!(
                elements
                    .iter()
                    .any(|e| e.path.starts_with(&format!("{}/", chip.path))
                        && e.text.as_deref() == Some("All notes")
                        && !e.text_cut)
            );
            let panel = elements
                .iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some("chats-scope-picker"))
                .unwrap();
            assert!(panel.rect[0] >= 0.0 && panel.rect[0] + panel.rect[2] <= width);
            for title in titles {
                assert!(
                    elements.iter().any(|e| !e.exiting
                        && e.path.starts_with(&format!("{}/", panel.path))
                        && e.text.as_deref() == Some(title)
                        && !e.text_cut),
                    "{title} at {width}"
                );
            }
        }
    }

    #[test]
    fn scope_search_selects_company_by_name() {
        let _scoped = crate::test_paths::scoped();
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path(), "0");
        let mut orgs = core::orgs::OrgsSnapshot::default();
        orgs.orgs.insert(
            "fern".into(),
            meetings_domain::entity::Register::new(
                meetings_domain::PERSONAL_WORKSPACE_ID,
                core::orgs::Organization {
                    name: "Fernwick".into(),
                    ..Default::default()
                },
            ),
        );
        state.orgs = Arc::new(orgs);
        state.start_new_chat(ChatScope::AllMeetings);
        let mut rt = scope_picker_runtime(state, 1320.0);
        press(&mut rt, "chat-scope-toggle");
        rt.key(rune::Key::Text("fernwick".into()).into());
        rt.frame(0.0);
        assert!(rt.find("chat-scope-org-fern").is_some());
        rt.key(rune::Key::Enter.into());
        rt.frame(0.0);
        assert_eq!(
            rt.state.chats.active.as_ref().unwrap().meta.scope,
            ChatScope::Organization("fern".into())
        );
    }

    #[test]
    fn scope_down_sets_search_active_descendant() {
        fn find<'a>(node: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
            if node.get("key").and_then(|k| k.as_str()) == Some(key) {
                return Some(node);
            }
            node.get("children")?
                .as_array()?
                .iter()
                .find_map(|child| find(child, key))
        }

        let _scoped = crate::test_paths::scoped();
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path(), "0");
        add_scope_project(&mut state, "bay", "Bay");
        state.start_new_chat(ChatScope::AllMeetings);
        let mut rt = scope_picker_runtime(state, 1320.0);
        press(&mut rt, "chat-scope-toggle");
        rt.key(rune::Key::Down.into());
        rt.frame(0.0);
        let tree = rt.accessibility_json();
        let search = find(&tree, "chat-scope-search").unwrap();
        let input = find(search, "input").unwrap_or(search);
        assert_eq!(input["activeDescendant"], "chat-scope-proj-bay");
    }

    #[test]
    fn clearing_scope_filter_selects_the_first_row() {
        let _scoped = crate::test_paths::scoped();
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path(), "0");
        add_scope_project(&mut state, "bay", "Bay");
        state.start_new_chat(ChatScope::AllMeetings);
        let mut rt = scope_picker_runtime(state, 1320.0);
        press(&mut rt, "chat-scope-toggle");
        rt.key(rune::Key::Down.into());
        rt.frame(0.0);
        assert_eq!(rt.state.chats.scope_cursor, 1);
        rt.key(rune::Key::Text("b".into()).into());
        rt.frame(0.0);
        assert_eq!(rt.state.chats.scope_filter.text, "b");
        rt.key(rune::Key::Backspace.into());
        rt.frame(0.0);
        assert!(rt.state.chats.scope_filter.text.is_empty());
        rt.key(rune::Key::Enter.into());
        rt.frame(0.0);
        assert!(!rt.state.chats.scope_picker);
        assert_eq!(
            rt.state.chats.active.as_ref().unwrap().meta.scope,
            ChatScope::AllMeetings
        );
    }

    #[test]
    fn scope_keyboard_returns_focus_and_preserves_the_draft() {
        let _scoped = crate::test_paths::scoped();
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path(), "0");
        add_scope_project(&mut state, "bay", "Bay");
        state.meetings.push(meeting("pier"));
        state.start_new_chat(ChatScope::AllMeetings);
        state.chats.composer = TextEdit::new("Half a question");
        let mut rt = scope_picker_runtime(state, 1320.0);
        press(&mut rt, "chat-scope-toggle");
        rt.key(rune::Key::Escape.into());
        rt.frame(0.0);
        assert!(!rt.state.chats.scope_picker);
        rt.update(|_, tx| assert_eq!(tx.focused(), Some("chat-scope-toggle")));
        rt.frame(1.0);
        press(&mut rt, "chat-scope-toggle");
        for key in [
            rune::Key::Down,
            rune::Key::Down,
            rune::Key::Up,
            rune::Key::Enter,
        ] {
            rt.key(key.into());
            rt.frame(0.0);
        }
        assert_eq!(
            rt.state.chats.active.as_ref().unwrap().meta.scope,
            ChatScope::Project("bay".into())
        );
        assert_eq!(rt.state.chats.composer.text, "Half a question");
        assert!(!rt.state.chats.scope_picker);
    }

    #[test]
    fn scope_kinds_fit_beside_identical_long_names_in_both_themes() {
        fn view<const DARK: bool>(s: &State, _: &mut rune::Cx<State>) -> El {
            let p = theme::palette(DARK);
            col()
                .w_full()
                .child(scope_picker_panel(s, &theme::kit(&p), p))
        }
        let _scoped = crate::test_paths::scoped();
        for width in [360.0, 1320.0] {
            for dark in [false, true] {
                let dir = tempfile::tempdir().unwrap();
                let mut state = state_in(dir.path(), "0");
                let name = "Harbour lighthouse navigation workshop and shoreline review";
                add_scope_project(&mut state, "bay", name);
                let mut m = meeting("bay");
                m.title = name.into();
                state.meetings.push(m);
                let mut rt = rune::Runtime::with_text(
                    state,
                    if dark { view::<true> } else { view::<false> },
                    (width, 700.0),
                    rune::Env::default(),
                    rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
                );
                rt.frame(0.0);
                rt.settle_all();
                rt.frame(0.0);
                let elements = rt.elements();
                let panel = elements
                    .iter()
                    .find(|e| e.key.as_deref() == Some("chats-scope-picker"))
                    .unwrap();
                assert!(
                    panel.rect[2] <= SCOPE_WIDTH
                        && panel.rect[0] >= 0.0
                        && panel.rect[0] + panel.rect[2] <= width
                );
                for kind in ["Project", "Meeting", "All notes"] {
                    let label = elements
                        .iter()
                        .find(|e| e.text.as_deref() == Some(kind))
                        .unwrap();
                    assert!(!label.text_cut);
                    assert!(label.rect[0] + label.rect[2] <= panel.rect[0] + panel.rect[2] + 0.5);
                }
                assert_eq!(
                    elements
                        .iter()
                        .filter(|e| e.text.as_deref() == Some(name))
                        .count(),
                    2
                );
            }
        }
    }

    #[test]
    fn scope_picker_truncates_long_project_names_and_keeps_them_pressable() {
        let _scoped = crate::test_paths::scoped();
        let cases = [
            (
                390.0_f32,
                52_usize,
                "Invented lighthouse research and navigation workshop",
            ),
            (
                900.0_f32,
                108_usize,
                "Invented lighthouse research and navigation workshop covering coastal beacon engineering and harbour manuals",
            ),
        ];
        for (width, expected_len, name) in cases {
            assert_eq!(name.chars().count(), expected_len);
            let dir = tempfile::tempdir().unwrap();
            let mut state = state_in(dir.path(), "0");
            add_scope_project(&mut state, "proj-short", "Harbour");
            add_scope_project(&mut state, "proj-long", name);
            state.start_new_chat(ChatScope::AllMeetings);
            state.chats.scope_picker = true;
            let mut rt = scope_picker_runtime(state, width);
            let elements = rt.elements();
            let panel = elements
                .iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some("chats-scope-picker"))
                .unwrap_or_else(|| panic!("missing scope picker at {width}"));
            let panel_right = panel.rect[0] + panel.rect[2];

            let expected_label = format!("Project: {name}");
            let button = elements
                .iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some("chat-scope-proj-proj-long"))
                .unwrap_or_else(|| panic!("missing long project button at {width}"));
            assert!(
                button.rect[2] > 0.0
                    && button.rect[0] >= panel.rect[0]
                    && button.rect[0] + button.rect[2] <= panel_right,
                "project button {:?} escaped panel {:?} at {width}",
                button.rect,
                panel.rect
            );
            assert_eq!(
                button.accessible_name.as_deref(),
                Some(expected_label.as_str()),
                "accessible name lost full project title at {width}"
            );
            let button_prefix = format!("{}/", button.path);
            let label_el = elements
                .iter()
                .find(|e| {
                    !e.exiting
                        && e.path.starts_with(&button_prefix)
                        && e.text.as_deref() == Some(name)
                })
                .unwrap_or_else(|| panic!("missing long project text at {width}"));
            assert!(
                label_el.truncate && label_el.text_cut,
                "expected truncated text for {expected_len}-char project at {width}: truncate={} text_cut={}",
                label_el.truncate,
                label_el.text_cut
            );
            assert!(
                label_el.rect[0] + label_el.rect[2] <= button.rect[0] + button.rect[2] + 0.5,
                "project text {:?} overflowed button {:?} at {width}",
                label_el.rect,
                button.rect
            );

            let short_button = elements
                .iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some("chat-scope-proj-proj-short"))
                .unwrap_or_else(|| panic!("missing short project button at {width}"));
            assert!(
                short_button.rect[2] > 0.0
                    && short_button.rect[0] >= panel.rect[0]
                    && short_button.rect[0] + short_button.rect[2] <= panel_right,
                "short project button {:?} escaped panel {:?} at {width}",
                short_button.rect,
                panel.rect
            );
            let short_prefix = format!("{}/", short_button.path);
            let short_text = elements
                .iter()
                .find(|e| {
                    !e.exiting
                        && e.path.starts_with(&short_prefix)
                        && e.text.as_deref() == Some("Harbour")
                })
                .unwrap_or_else(|| panic!("missing short project text at {width}"));
            assert!(
                !short_text.text_cut,
                "short project name was unexpectedly cut at {width}"
            );

            rt.update(|_, tx| tx.scroll_into_view("chat-scope-proj-proj-long"));
            rt.settle_all();
            rt.frame(0.0);
            press(&mut rt, "chat-scope-proj-proj-long");
            assert_eq!(
                rt.state.chats.active.as_ref().map(|t| &t.meta.scope),
                Some(&ChatScope::Project("proj-long".into())),
                "pressing long project button did not select project at {width}"
            );
            assert!(!rt.state.chats.scope_picker);
        }
    }

    #[test]
    fn scope_search_finds_projects_and_meetings_by_the_names_shown() {
        let _scoped = crate::test_paths::scoped();
        for name in [
            "Contoso\nautumn review",
            "Contoso\r\nautumn review",
            "Contoso  autumn review",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let mut state = state_in(dir.path(), "0");
            add_scope_project(&mut state, "a", name);
            add_scope_project(&mut state, "b", "Harbour");
            let mut named = meeting("a");
            named.title = name.into();
            state.meetings = vec![named, meeting("b")];
            state.start_new_chat(ChatScope::AllMeetings);
            state.chats.scope_picker = true;
            let mut rt = scope_picker_runtime(state, 900.0);
            for (typed, all) in [
                ("contoso autumn", false),
                ("Contoso  autumn", false),
                ("  ", true),
            ] {
                rt.update(|s, _| s.chats.scope_filter = TextEdit::new(typed));
                rt.frame(0.0);
                rt.settle_all();
                rt.frame(0.0);
                for kind in ["proj", "meeting"] {
                    let shown = |id: &str| rt.find(&format!("chat-scope-{kind}-{id}")).is_some();
                    assert!(shown("a"), "{kind} {name:?} {typed:?}");
                    assert_eq!(shown("b"), all, "{kind} {name:?} {typed:?}");
                }
            }
        }
    }

    #[test]
    fn scope_picker_truncates_long_meeting_titles_with_ellipsis() {
        let _scoped = crate::test_paths::scoped();
        let title = "Invented lighthouse research and navigation workshop";
        assert_eq!(title.chars().count(), 52);
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path(), "0");
        let mut m = meeting("m-long");
        m.title = title.into();
        let expected_label = meeting_choice(&m);
        state.meetings.push(m);
        state.start_new_chat(ChatScope::AllMeetings);
        state.chats.scope_picker = true;

        let mut rt = scope_picker_runtime(state, 390.0);
        let elements = rt.elements();
        let panel = elements
            .iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some("chats-scope-picker"))
            .expect("missing scope picker");
        let button = elements
            .iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some("chat-scope-meeting-m-long"))
            .expect("missing long meeting button");
        assert!(
            button.rect[2] > 0.0
                && button.rect[0] >= panel.rect[0]
                && button.rect[0] + button.rect[2] <= panel.rect[0] + panel.rect[2],
            "meeting button {:?} escaped panel {:?}",
            button.rect,
            panel.rect
        );
        assert_eq!(
            button.accessible_name.as_deref(),
            Some(expected_label.as_str())
        );
        let button_prefix = format!("{}/", button.path);
        let label_el = elements
            .iter()
            .find(|e| {
                !e.exiting && e.path.starts_with(&button_prefix) && e.text.as_deref() == Some(title)
            })
            .expect("missing long meeting text");
        assert!(
            label_el.truncate && label_el.text_cut,
            "expected truncated meeting text: truncate={} text_cut={}",
            label_el.truncate,
            label_el.text_cut
        );
        assert!(
            label_el.rect[0] + label_el.rect[2] <= button.rect[0] + button.rect[2] + 0.5,
            "meeting text {:?} overflowed button {:?}",
            label_el.rect,
            button.rect
        );

        rt.update(|_, tx| tx.scroll_into_view("chat-scope-meeting-m-long"));
        rt.settle_all();
        rt.frame(0.0);
        press(&mut rt, "chat-scope-meeting-m-long");
        assert_eq!(
            rt.state.chats.active.as_ref().map(|t| &t.meta.scope),
            Some(&ChatScope::Meeting("m-long".into()))
        );
        assert!(!rt.state.chats.scope_picker);
    }

    #[test]
    fn chat_header_actions_fit_beside_long_scopes() {
        let _scoped = crate::test_paths::scoped();
        let scopes = [
            (
                "short",
                ChatScope::AllMeetings,
                None,
                "All notes".to_owned(),
            ),
            (
                "meeting-60",
                ChatScope::Meeting("m-60".into()),
                Some("Quarterly planning review with the design and research teams".to_owned()),
                "Meeting: Quarterly planning review with the design and research teams".to_owned(),
            ),
            (
                "meeting-unbroken",
                ChatScope::Meeting("m-300".into()),
                Some("m".repeat(300)),
                format!("Meeting: {}", "m".repeat(300)),
            ),
        ];
        for size in [(1000.0, 700.0), (360.0, 480.0)] {
            let dir = tempfile::tempdir().unwrap();
            let mut state = state_in(dir.path(), "0");
            for (_, scope, title, _) in &scopes {
                if let (ChatScope::Meeting(id), Some(title)) = (scope, title) {
                    let mut m = meeting(id);
                    m.title = title.clone();
                    state.meetings.push(m);
                }
            }
            state.start_new_chat(ChatScope::AllMeetings);
            let id = open_id(&state).unwrap();
            state.open_chats(Some(id.clone()));
            settle_chat(&mut state);
            let delete = format!("chat-delete-{id}");
            let mut rt = rune::Runtime::new(state, crate::ui::view, size, rune::Env::default());
            for (case, scope, _, expected_label) in &scopes {
                let context = format!("{case} at {}x{}", size.0, size.1);
                rt.update(|s, _| {
                    let active = s.chats.active.as_mut().unwrap();
                    active.meta.title = "Delta all".to_owned();
                    active.meta.scope = scope.clone();
                });
                rt.frame(0.0);
                rt.settle_all();
                rt.frame(0.0);
                let elements = rt.elements();
                let chip = elements
                    .iter()
                    .find(|e| !e.exiting && e.key.as_deref() == Some("chat-scope-chip"))
                    .unwrap_or_else(|| panic!("missing chat-scope-chip for {context}"));
                assert_eq!(
                    chip.label.as_deref(),
                    Some(expected_label.as_str()),
                    "scope chip label changed for {context}"
                );
                let scope_btn = elements
                    .iter()
                    .find(|e| !e.exiting && e.key.as_deref() == Some("chat-scope-toggle"))
                    .unwrap();
                assert!(
                    chip.rect[0] >= 0.0 && chip.rect[0] + chip.rect[2] <= scope_btn.rect[0],
                    "chip {:?} overlaps scope button {:?} for {context}",
                    chip.rect,
                    scope_btn.rect
                );
                if *case == "short" && size.0 == 1000.0 {
                    assert!(
                        elements
                            .iter()
                            .any(|e| e.text.as_deref() == Some("Delta all")),
                        "short title missing for {context}"
                    );
                }
                assert_buttons_fit(
                    &elements,
                    &[
                        "chat-scope-toggle",
                        "chat-pin-toggle",
                        "chat-rename-start",
                        delete.as_str(),
                    ],
                    size.0,
                    &context,
                );
            }
        }
    }

    #[test]
    fn chat_rename_actions_fit_beside_long_titles() {
        let _scoped = crate::test_paths::scoped();
        let titles = [
            ("short", "Delta all".to_owned()),
            (
                "url",
                "https://example.com/docs/planning/2026/quarterly-review/follow-up-notes"
                    .to_owned(),
            ),
            ("unbroken", "x".repeat(300)),
        ];
        for size in [(1000.0, 700.0), (360.0, 480.0)] {
            let dir = tempfile::tempdir().unwrap();
            let mut state = state_in(dir.path(), "0");
            state.start_new_chat(ChatScope::AllMeetings);
            let id = open_id(&state).unwrap();
            state.open_chats(Some(id));
            settle_chat(&mut state);
            let mut rt = rune::Runtime::new(state, crate::ui::view, size, rune::Env::default());
            for (case, title) in &titles {
                let context = format!("{case} at {}x{}", size.0, size.1);
                rt.update(|s, _| {
                    s.chats.active.as_mut().unwrap().meta.title = title.clone();
                    s.start_rename_active_chat();
                });
                rt.frame(0.0);
                rt.settle_all();
                rt.frame(0.0);
                let elements = rt.elements();
                assert_buttons_fit(
                    &elements,
                    &["chat-rename-save", "chat-rename-cancel"],
                    size.0,
                    &context,
                );
                let input = elements
                    .iter()
                    .find(|e| !e.exiting && e.key.as_deref() == Some("chat-rename-input"))
                    .unwrap_or_else(|| panic!("missing chat-rename-input for {context}"));
                let save = elements
                    .iter()
                    .find(|e| !e.exiting && e.key.as_deref() == Some("chat-rename-save"))
                    .unwrap();
                assert!(
                    input.rect[2] > 0.0
                        && input.rect[0] >= 0.0
                        && input.rect[0] + input.rect[2] <= save.rect[0],
                    "rename input {:?} overlaps save {:?} for {context}",
                    input.rect,
                    save.rect
                );
            }
        }
    }

    #[test]
    fn chat_header_actions_fit_beside_unbroken_titles() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path(), "0");
        state.start_new_chat(ChatScope::AllMeetings);
        let id = open_id(&state).unwrap();
        state.open_chats(Some(id.clone()));
        settle_chat(&mut state);
        let delete = format!("chat-delete-{id}");
        let mut rt = rune::Runtime::new(
            state,
            crate::ui::view,
            (1000.0, 700.0),
            rune::Env::default(),
        );
        for title in [
            "Delta all".to_owned(),
            "https://example.com/docs/planning/2026/quarterly-review/follow-up-notes".to_owned(),
            "x".repeat(300),
        ] {
            rt.update(|s, _| s.chats.active.as_mut().unwrap().meta.title = title.clone());
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            let elements = rt.elements();
            assert!(
                elements
                    .iter()
                    .any(|e| e.text.as_deref() == Some(title.as_str()))
            );
            for key in [
                "chat-pin-toggle",
                "chat-scope-toggle",
                "chat-rename-start",
                delete.as_str(),
            ] {
                let button = elements
                    .iter()
                    .find(|e| !e.exiting && e.key.as_deref() == Some(key))
                    .unwrap();
                let [x, _, width, _] = button.rect;
                assert!(
                    width > 0.0 && x >= 0.0 && x + width <= 1000.0,
                    "{key} at {x} with width {width} for {title}"
                );
            }
        }
    }

    #[test]
    fn chat_model_menu_fits_and_applies_to_the_next_send() {
        use crate::ui::ask_switch_tests::settle_ask_bar;
        fn view<const DARK: bool>(s: &State, _: &mut rune::Cx<State>) -> El {
            let p = theme::palette(DARK);
            pane(s, &theme::kit(&p), p, s.app_w.get() < 600.0)
        }
        fn check(rt: &rune::Runtime<State>, action: &str) {
            let elements = rt.elements();
            let get = |key: &str| {
                elements
                    .iter()
                    .find(|e| !e.exiting && e.key.as_deref() == Some(key))
                    .unwrap()
            };
            let [x, y, w, h] = get("chat-composer").rect;
            let input = get("chat-composer-input").rect;
            let model = get("ask-options");
            let button = get(action).rect;
            assert_eq!(h, Size::ASK);
            assert_eq!(model.visible, model.rect);
            assert_eq!(&model.rect[2..], &[DOCK_BUTTON, DOCK_BUTTON]);
            assert!(input[2] > 0.0 && input[0] + input[2] <= model.rect[0]);
            assert_eq!(model.rect[0] + DOCK_BUTTON + Space::X4, button[0]);
            assert_eq!(button[0] + button[2] + Space::X8, x + w);
            assert!(x >= 0.0 && x + w <= rt.state.app_w.get() && y + h <= 800.0);
        }

        for width in [360.0, 390.0, 1320.0] {
            for dark in [false, true] {
                let _scope = crate::test_paths::scoped();
                let dir = tempfile::tempdir().unwrap();
                let mut state = state_in(dir.path(), "3");
                state.app_w.set(width);
                state.meetings = vec![meeting("1700000000001-1")];
                install_fixture_runners(&mut state);
                state.start_new_chat(ChatScope::AllMeetings);
                state.ask_settings.pick = Some(("Claude Sonnet".into(), None));
                let mut rt = rune::Runtime::new(
                    state,
                    if dark { view::<true> } else { view::<false> },
                    (width, 800.0),
                    rune::Env::default(),
                );
                rt.set_full_keyboard_access(true);
                settle_ask_bar(&mut rt);
                check(&rt, "chat-send-button");
                rt.update(|s, tx| {
                    s.chats.composer = TextEdit::new("What was decided?");
                    tx.focus("ask-options", true);
                });
                settle_ask_bar(&mut rt);
                check(&rt, "chat-send-button");
                rt.key(rune::Key::Enter.into());
                settle_ask_bar(&mut rt);
                let menu = rt
                    .elements()
                    .into_iter()
                    .find(|e| !e.exiting && e.key.as_deref() == Some("ask-options-menu"))
                    .unwrap();
                assert_eq!(menu.visible, menu.rect);
                let [x, y, w, h] = menu.rect;
                assert_eq!(w, 240.0);
                assert!(x >= 0.0 && y >= 0.0 && x + w <= width && y + h <= 800.0);
                assert!(rt.find("ask-options-all-meetings").is_none());
                rt.key(rune::Key::Escape.into());
                settle_ask_bar(&mut rt);
                assert!(rt.find("ask-options-menu").is_none());
                assert!(
                    rt.elements().iter().any(|e| !e.exiting
                        && e.focused
                        && e.key.as_deref() == Some("ask-options"))
                );
                press(&mut rt, "ask-options");
                settle_ask_bar(&mut rt);
                press(&mut rt, "ask-options-agent-Codex");
                settle_ask_bar(&mut rt);
                assert_eq!(rt.state.chats.composer.text, "What was decided?");
                assert_eq!(rt.state.ask_runner_name(), Some("Codex"));
                let model = rt.state.ask_model();
                let effort = rt.state.ask_thinking().label().to_owned();
                press(&mut rt, "chat-send-button");
                settle_ask_bar(&mut rt);
                let run = rt.state.chats.running.as_ref().unwrap();
                assert_eq!(run.runner, "Codex");
                assert_eq!(run.requested_model, model);
                assert_eq!(run.effort.as_deref(), Some(effort.as_str()));
                assert!(rt.state.ask_settings.pick.is_none());
                check(&rt, "chat-stop-button");
                press(&mut rt, "chat-stop-button");
                assert!(rt.state.chats.running.as_ref().unwrap().cancel.stopped());
                rt.update(|s, _| {
                    finish_chat_run(s, &"Northwind approved the launch.\n\n".repeat(80));
                });
                settle_ask_bar(&mut rt);
                rt.update(|_, tx| tx.scroll_to_y("chats-scroll", 10_000.0));
                settle_ask_bar(&mut rt);
                check(&rt, "chat-send-button");
            }
        }
    }

    #[test]
    fn composer_stays_below_the_scroll_viewport_only_with_an_active_chat() {
        fn view<const NARROW: bool>(s: &State, _: &mut rune::Cx<State>) -> El {
            let p = theme::palette(true);
            pane(s, &theme::kit(&p), p, NARROW)
        }

        for narrow in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let state = state_in(dir.path(), "0");
            let size = if narrow {
                (480.0, 500.0)
            } else {
                (1100.0, 500.0)
            };
            let mut rt = rune::Runtime::new(
                state,
                if narrow { view::<true> } else { view::<false> },
                size,
                rune::Env::default(),
            );
            rt.frame(0.0);
            assert!(
                rt.elements()
                    .iter()
                    .all(|e| e.key.as_deref() != Some("chat-composer"))
            );

            rt.update(|s, _| s.start_new_chat(ChatScope::AllMeetings));
            rt.frame(0.0);
            let elements = rt.elements();
            let element = |key: &str| {
                elements
                    .iter()
                    .find(|e| e.key.as_deref() == Some(key))
                    .unwrap()
            };
            let pane = element("chats-pane");
            let scroll = element("chats-scroll");
            let composer = element("chat-composer");
            assert!(composer.path.starts_with(&format!("{}/", pane.path)));
            assert!(!composer.path.starts_with(&format!("{}/", scroll.path)));
            assert!(composer.rect[1] >= scroll.rect[1] + scroll.rect[3]);
            assert!(composer.rect[1] + composer.rect[3] <= size.1);
            assert!(rt.find("chat-composer-input").is_some());
            assert!(rt.find("chat-send-button").is_some());
            let gutter = if narrow { 16.0 } else { Size::PAGE_GUTTER };
            let room = pane.rect[2] - 2.0 * gutter;
            assert_eq!(composer.rect[2], ORDINARY_ASK_WIDTH.min(room));
            assert_eq!(composer.rect[3], Size::ASK);
            assert!(rt.find("ask-mic").is_none());
        }
    }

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

        state.start_new_chat(ChatScope::Project("proj-alpha".into()));
        let second_id = state.chats.active.as_ref().unwrap().meta.id.clone();
        assert_ne!(first_id, second_id);
        assert_eq!(
            state.chats.active.as_ref().unwrap().meta.scope,
            ChatScope::Project("proj-alpha".into())
        );

        add_question(dir.path(), &second_id);
        state.sync_active_chat(Some(second_id.clone()));
        settle_chat(&mut state);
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

        state.delete_chat(&third_id);
        settle_chat(&mut state);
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
            interrupted: false,
            notes_freshness: Default::default(),
            notes: "Launch notes".into(),
            lines: Default::default(),
            started: None,
            minutes: None,
            export_path: None,
            tags: Vec::new(),
            search: Default::default(),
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
            interrupted: false,
            notes_freshness: Default::default(),
            notes: "Launch notes".into(),
            lines: Default::default(),
            started: None,
            minutes: None,
            export_path: None,
            tags: Vec::new(),
            search: Default::default(),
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
            let reply_id = finish_chat_run(&mut state, "endpoint answer");
            let active = state.chats.active.as_ref().unwrap();
            let answer = active
                .messages
                .iter()
                .find(|m| m.msg_id == reply_id)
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
            effort: None,
            handoff_from_msg_id: None,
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

    fn queue_chat_result(state: &mut State) {
        let read = state.chats.pending.as_mut().unwrap();
        let result = read
            .reply
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();
        let (send, reply) = std::sync::mpsc::channel();
        assert!(send.send(result).is_ok());
        read.reply = reply;
    }

    fn settle_chat(state: &mut State) {
        while state.chats.pending.is_some() {
            queue_chat_result(state);
            state.poll_chat_read();
        }
    }

    #[test]
    fn cold_chat_open_reads_off_window_and_switching_keeps_drafts() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path(), "4");
        state.start_new_chat(ChatScope::AllMeetings);
        let first = open_id(&state).unwrap();
        state.chats.composer = TextEdit::new("A draft");
        state.start_new_chat(ChatScope::Project("orion".into()));
        let second = open_id(&state).unwrap();
        state.chats.composer = TextEdit::new("Another draft");
        state.chats_index = Arc::default();
        let reads = core::file_reads::Scope::begin();
        state.open_chats(Some(first.clone()));
        assert_eq!(reads.stats().reads, 0);
        assert!(state.chats.opening());
        assert!(state.chats.active.is_none());
        queue_chat_result(&mut state);
        state.open_chats(Some(second.clone()));
        settle_chat(&mut state);
        assert_eq!(open_id(&state), Some(second));
        assert_eq!(state.chats.composer.text, "Another draft");
        state.open_chats(Some(first.clone()));
        settle_chat(&mut state);
        assert_eq!(reads.stats().reads, 0);
        assert_eq!(open_id(&state), Some(first));
        assert_eq!(state.chats.composer.text, "A draft");
        assert_eq!(state.chats_index.threads.len(), 2);
    }

    #[test]
    fn saved_or_deleted_while_opening_rejects_the_old_chat() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path(), "4");
        state.start_new_chat(ChatScope::AllMeetings);
        let id = open_id(&state).unwrap();
        state.open_chats(Some(id.clone()));
        queue_chat_result(&mut state);
        add_question(dir.path(), &id);
        settle_chat(&mut state);
        assert_eq!(state.chats.active.as_ref().unwrap().messages.len(), 1);
        state.open_chats(Some(id.clone()));
        queue_chat_result(&mut state);
        ChatStore::new(dir.path().to_owned())
            .delete_thread(&id)
            .unwrap();
        settle_chat(&mut state);
        assert!(state.chats.active.is_none());
        assert!(state.hub.chat_id.is_none());
        assert!(state.chats_index.threads.iter().all(|t| t.id != id));
    }

    #[test]
    fn failed_chat_read_shows_error_and_preserves_draft_for_retry() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path(), "4");
        state.start_new_chat(ChatScope::AllMeetings);
        let id = open_id(&state).unwrap();
        state.chats.composer = TextEdit::new("Keep this");
        let path = dir.path().join("device.json");
        let original = std::fs::read(&path).unwrap();
        std::fs::write(&path, b"{").unwrap();
        state.open_chats(Some(id.clone()));
        settle_chat(&mut state);
        assert!(state.chats.error.is_some());
        assert!(state.chats.active.is_none());
        std::fs::write(path, original).unwrap();
        state.open_chats(Some(id));
        settle_chat(&mut state);
        assert_eq!(state.chats.composer.text, "Keep this");
    }

    #[test]
    fn failed_background_reload_keeps_the_open_chat_and_tries_again() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path(), "4");
        state.start_new_chat(ChatScope::AllMeetings);
        let id = open_id(&state).unwrap();
        let path = dir.path().join("device.json");
        let original = std::fs::read(&path).unwrap();
        std::fs::write(&path, b"{").unwrap();
        assert!(state.reconcile_active_chat());
        settle_chat(&mut state);
        assert_eq!(open_id(&state), Some(id.clone()));
        assert_eq!(state.chats.error, None);
        assert!(state.chats.reconcile_pending);
        std::fs::write(path, original).unwrap();
        add_question(dir.path(), &id);
        assert!(state.reconcile_active_chat());
        settle_chat(&mut state);
        assert_eq!(state.chats.active.as_ref().unwrap().messages.len(), 1);
        assert!(!state.chats.reconcile_pending);
    }

    fn state_in(dir: &std::path::Path, device: &str) -> State {
        let dev = serde_json::json!({"id": device.repeat(32), "name": format!("dev-{device}")});
        std::fs::write(dir.join("device.json"), serde_json::to_vec(&dev).unwrap()).unwrap();
        let detect = crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);
        let state = State::new_in(Some(StateStore::new(dir.to_path_buf())), false);
        crate::ui::hex::SKIP_INSTALL_DETECT.set(detect);
        state
    }

    fn meeting(id: &str) -> core::Meeting {
        core::Meeting {
            source_device_id: None,
            folder: Default::default(),
            device: None,
            id: id.into(),
            title: "Launch review".into(),
            diary_title: String::new(),
            summary: Default::default(),
            summary_raw: String::new(),
            draft_raw: String::new(),
            transcript_raw: "We decided to ship on Friday.".into(),
            routed: None,
            routed_revision: String::new(),
            summary_language: None,
            interrupted: false,
            notes_freshness: Default::default(),
            notes: "Launch notes".into(),
            lines: Default::default(),
            started: None,
            minutes: None,
            export_path: None,
            tags: Vec::new(),
            search: Default::default(),
        }
    }

    fn install_fixture_runners(state: &mut State) {
        let runners: Vec<core::Runner> =
            serde_json::from_str(include_str!("../../default-runners.json")).unwrap();
        state.runner_found = runners.iter().map(|r| r.name.clone()).collect();
        state.runners = runners;
    }

    fn finish_chat_run(state: &mut State, answer: &str) -> String {
        let run = state.chats.running.as_mut().unwrap();
        let thread_id = run.thread_id.clone();
        let generation = run.generation;
        let reply_id = run.reply_msg_id.clone();
        let visibility = std::sync::RwLock::new(run.visibility);
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(Ok(answer.to_owned())).unwrap();
        run.cancel.stop();
        run.cancel = core::ask::Cancel::new();
        run.rx = rx;
        state.apply_chat_progress_guarded(
            thread_id,
            generation,
            AskProgress::Finished,
            visibility.read().unwrap(),
        );
        let active = state.chats.active.as_ref().unwrap();
        let reply = active
            .messages
            .iter()
            .find(|m| m.msg_id == reply_id)
            .expect("the synthetic answer must be saved under this run's reply ID");
        assert_eq!(reply.role, ChatRole::Assistant);
        assert_eq!(reply.status, MessageStatus::Complete);
        assert_eq!(reply.text, answer);
        reply_id
    }

    fn send_and_finish(state: &mut State, question: &str, answer: &str) -> String {
        state.chats.composer.text = question.into();
        state.send_chat_message();
        assert!(
            state.chats.running.is_some(),
            "chat run did not start: {:?}",
            state.chats.error
        );
        finish_chat_run(state, answer)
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
                    ..Default::default()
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
            interrupted: false,
            notes_freshness: Default::default(),
            notes: String::new(),
            lines: Default::default(),
            started: None,
            minutes: None,
            export_path: None,
            tags: Vec::new(),
            search: Default::default(),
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

    fn answering(thread_id: &str) -> ChatRun {
        ChatRun {
            thread_id: thread_id.into(),
            generation: 1,
            reply_msg_id: "reply-test".into(),
            visibility: 0,
            cancel: core::ask::Cancel::new(),
            rx: std::sync::mpsc::channel().1,
            text: String::new(),
            runner: "fixture".into(),
            requested_model: None,
            endpoint_local: None,
            reported_model: None,
            effort: None,
            handoff_from_msg_id: None,
            context_meeting_ids: Vec::new(),
            context_capped: false,
            started: Instant::now(),
        }
    }

    /// The Chats page with a pinned chat about all notes, listed first, and two meeting chats.
    /// Returns their ids in that order; the pinned one is open.
    fn chats_page(dir: &std::path::Path) -> (rune::Runtime<State>, [String; 3]) {
        fn view(s: &State, _: &mut rune::Cx<State>) -> El {
            let p = theme::palette(true);
            let mut layer = Vec::new();
            crate::ui::meeting_delete::overlay(s, p, &mut layer);
            rune_kit::root(pane(s, &theme::kit(&p), p, false), layer)
        }
        let mut state = state_in(dir, "0");
        let ids = [
            ChatScope::AllMeetings,
            ChatScope::Meeting("m-1".into()),
            ChatScope::Meeting("m-2".into()),
        ]
        .map(|scope| {
            state.start_new_chat(scope);
            open_id(&state).unwrap()
        });
        state.open_chats(Some(ids[0].clone()));
        settle_chat(&mut state);
        state.toggle_active_chat_pin();
        let mut rt = rune::Runtime::new(state, view, (1280.0, 900.0), rune::Env::default());
        rt.frame(0.0);
        (rt, ids)
    }

    fn open_id(state: &State) -> Option<String> {
        state.chats.active.as_ref().map(|t| t.meta.id.clone())
    }

    fn press(rt: &mut rune::Runtime<State>, key: &str) {
        rt.click(key);
        rt.frame(0.0);
        if rt.state.chats.pending.is_some() {
            settle_chat(&mut rt.state);
            rt.frame(0.0);
        }
    }

    fn delete_key(rt: &rune::Runtime<State>) -> Option<String> {
        rt.elements()
            .into_iter()
            .filter(|e| !e.exiting)
            .filter_map(|e| e.key)
            .find(|key| key.starts_with("chat-delete"))
    }

    /// Asks to delete the open chat and waits until a click no longer counts as a double-click.
    fn ask_to_delete(rt: &mut rune::Runtime<State>) -> String {
        let delete = delete_key(rt).unwrap();
        press(rt, &delete);
        rt.frame(1.0);
        assert!(rt.find("delete-confirm").is_some());
        delete
    }

    fn listed(rt: &rune::Runtime<State>) -> Vec<String> {
        let threads = &rt.state.chats_index.threads;
        threads.iter().map(|t| t.id.clone()).collect()
    }

    #[test]
    fn delete_questions_keep_the_keyboard_until_dismissed() {
        use crate::ui::meeting_delete;
        use rune::{Key, KeyEvent, Mods};

        fn view(s: &State, _: &mut rune::Cx<State>) -> El {
            let p = theme::palette(true);
            let mut layer = Vec::new();
            meeting_delete::overlay(s, p, &mut layer);
            rune_kit::root(meeting_delete::menu_row("m", "delete-meeting", p), layer)
        }

        let shortcut = || KeyEvent {
            key: Key::Command('k'),
            mods: Mods {
                ctrl: true,
                ..Default::default()
            },
        };
        for chat in [true, false] {
            for dismiss in [Key::Escape, Key::Enter] {
                let dir = tempfile::tempdir().unwrap();
                let mut rt = if chat {
                    chats_page(dir.path()).0
                } else {
                    let mut state = state_in(dir.path(), "0");
                    state.meetings = vec![meeting("m")];
                    rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::default())
                };
                rt.on_key = Some(crate::ui::on_key);
                rt.frame(0.0);
                if chat {
                    ask_to_delete(&mut rt);
                } else {
                    press(&mut rt, "delete-meeting");
                }
                assert!(rt.state.delete_ui.asking());
                let before = listed(&rt);
                rt.key(shortcut());
                rt.frame(0.0);
                assert!(rt.state.finder.is_none());
                rt.update(|_, tx| assert_eq!(tx.focused(), Some("delete-cancel")));
                rt.key(Key::Text("Gamma".into()).into());
                rt.frame(0.0);
                assert!(rt.state.delete_ui.asking());
                assert!(rt.state.chats.composer.text.is_empty());
                assert!(rt.state.search.text.is_empty());
                rt.key(dismiss.into());
                rt.frame(0.0);
                assert!(!rt.state.delete_ui.asking());
                assert_eq!(listed(&rt), before);
                assert!(rt.state.selected.is_none());
                rt.key(shortcut());
                rt.frame(0.0);
                assert!(rt.state.finder.is_some());
            }
        }
    }

    #[test]
    fn delete_questions_block_all_app_shortcuts() {
        use crate::ui::meeting_delete;
        use rune::{Key, KeyEvent, Mods};

        #[derive(Clone, Debug, PartialEq, Eq)]
        struct Snapshot {
            route: &'static str,
            finder: bool,
            ask_hidden: bool,
            sidebar_open: bool,
            sidebar_mode: core::SidebarMode,
            search_focused: bool,
            selected: Option<String>,
            toast: Option<String>,
        }

        fn snapshot(s: &State) -> Snapshot {
            Snapshot {
                route: crate::ui::route_key(s),
                finder: s.finder.is_some(),
                ask_hidden: s.ask_hidden,
                sidebar_open: s.sidebar_is_open(),
                sidebar_mode: s.sidebar_mode,
                search_focused: s.search.focused,
                selected: s.selected.clone(),
                toast: s.toast.as_ref().map(|(text, _)| text.clone()),
            }
        }

        fn view(s: &State, _: &mut rune::Cx<State>) -> El {
            let p = theme::palette(true);
            let mut layer = Vec::new();
            meeting_delete::overlay(s, p, &mut layer);
            rune_kit::root(meeting_delete::menu_row("m", "delete-meeting", p), layer)
        }

        /// Ctrl+N then only says why it can't start, so the test never records.
        fn block_recording(s: &mut State) {
            s.updates.applying = true;
            s.updates.status.phase = sidenote::updates::Phase::Preparing;
        }

        fn press_of(ch: char, shift: bool) -> KeyEvent {
            if ch == '/' {
                return Key::Text("/".into()).into();
            }
            KeyEvent {
                key: Key::Command(ch),
                mods: Mods {
                    ctrl: true,
                    shift,
                    ..Default::default()
                },
            }
        }

        let cases = [
            ("Ctrl+,", ',', false),
            ("Ctrl+\\", '\\', false),
            ("Ctrl+K", 'k', false),
            ("Ctrl+J", 'j', false),
            ("Ctrl+N", 'n', false),
            ("Ctrl+F", 'f', false),
            ("Ctrl+B", 'b', false),
            ("Ctrl+Shift+L", 'l', true),
            ("Ctrl+Shift+C", 'c', true),
            ("/", '/', false),
        ];

        for (name, ch, shift) in cases {
            let dir = tempfile::tempdir().unwrap();
            let mut state = state_in(dir.path(), "0");
            state.config.features.projects = true;
            state.meetings = vec![meeting("m")];
            state.selected = Some("m".into());
            block_recording(&mut state);
            let mut rt = rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::default());
            rt.on_key = Some(crate::ui::on_key);
            rt.frame(0.0);
            let before = snapshot(&rt.state);
            rt.key(press_of(ch, shift));
            rt.frame(0.0);
            assert_ne!(
                snapshot(&rt.state),
                before,
                "{name} did not act with no delete question open"
            );
        }

        for chat in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let mut rt = if chat {
                let (mut rt, _) = chats_page(dir.path());
                rt.update(|s, _| s.config.features.projects = true);
                rt
            } else {
                let mut state = state_in(dir.path(), "0");
                state.config.features.projects = true;
                state.meetings = vec![meeting("m")];
                state.selected = Some("m".into());
                rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::default())
            };
            rt.on_key = Some(crate::ui::on_key);
            rt.frame(0.0);
            if chat {
                ask_to_delete(&mut rt);
            } else {
                press(&mut rt, "delete-meeting");
            }
            assert!(rt.state.delete_ui.asking());
            rt.update(|s, _| block_recording(s));
            let before = snapshot(&rt.state);
            for (name, ch, shift) in cases {
                rt.key(press_of(ch, shift));
                rt.frame(0.0);
                assert!(
                    rt.state.delete_ui.asking(),
                    "{name} dismissed the delete question (chat={chat})"
                );
                assert_eq!(
                    snapshot(&rt.state),
                    before,
                    "{name} acted behind the delete question (chat={chat})"
                );
            }
            rt.key(Key::Escape.into());
            rt.frame(0.0);
            assert!(!rt.state.delete_ui.asking());
            rt.key(press_of('k', false));
            rt.frame(0.0);
            assert!(rt.state.finder.is_some());
        }
    }

    #[test]
    fn deleting_under_a_filter_only_opens_chats_the_list_shows() {
        let dir = tempfile::tempdir().unwrap();
        let (mut rt, [pinned, first, second]) = chats_page(dir.path());
        rt.update(|s, _| s.open_chats(Some(first.clone())));
        settle_chat(&mut rt.state);
        press(&mut rt, "chats-filter-meetings");
        assert_eq!(open_id(&rt.state), Some(first));

        ask_to_delete(&mut rt);
        press(&mut rt, "delete-confirm");
        assert_eq!(open_id(&rt.state), Some(second));

        ask_to_delete(&mut rt);
        press(&mut rt, "delete-confirm");
        assert_eq!(open_id(&rt.state), None);
        assert_eq!(rt.state.hub.chat_id, None);
        assert_eq!(delete_key(&rt), None);
        assert!(rt.find("chats-empty-new").is_some());

        press(&mut rt, "chats-filter-all");
        assert_eq!(open_id(&rt.state), Some(pinned));
        assert_eq!(rt.state.chats_index.threads.len(), 1);
    }

    #[test]
    fn hiding_the_open_chat_keeps_its_draft_and_its_answer() {
        let dir = tempfile::tempdir().unwrap();
        let (mut rt, [pinned, first, second]) = chats_page(dir.path());
        rt.update(|s, _| {
            s.chats.composer.text = "half typed".into();
            s.chats.running = Some(answering(&pinned));
        });
        rt.frame(0.0);
        press(&mut rt, "chats-filter-meetings");
        let open = open_id(&rt.state).unwrap();
        assert!(open == first || open == second);
        assert_eq!(rt.state.chats.composer.text, "");

        press(&mut rt, "chats-filter-projects");
        assert_eq!(open_id(&rt.state), None);
        assert_eq!(delete_key(&rt), None);
        assert!(rt.find("chat-composer-input").is_none());
        let run = rt.state.chats.running.as_ref().unwrap();
        assert!(run.thread_id == pinned && !run.cancel.stopped());

        press(&mut rt, "chats-filter-pinned");
        assert_eq!(open_id(&rt.state), Some(pinned));
        assert_eq!(rt.state.chats.composer.text, "half typed");
    }

    #[test]
    fn delete_acts_on_the_chat_it_was_drawn_for() {
        let dir = tempfile::tempdir().unwrap();
        let (mut rt, [pinned, first, second]) = chats_page(dir.path());
        let (x, y) = rt.find(&delete_key(&rt).unwrap()).unwrap();
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.update(|s, _| s.open_chats(Some(first.clone())));
        settle_chat(&mut rt.state);
        rt.frame(0.0);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert_eq!(rt.state.chats_index.threads.len(), 3);
        assert_eq!(open_id(&rt.state), Some(first.clone()));
        assert!(rt.find("delete-confirm").is_none());

        rt.update(|s, _| {
            s.chats.composer.text = "half typed".into();
            s.delete_chat(&pinned);
        });
        assert_eq!(open_id(&rt.state), Some(first.clone()));
        assert_eq!(rt.state.chats.composer.text, "half typed");
        let left = &rt.state.chats_index.threads;
        assert_eq!(left.len(), 2);
        assert!(left.iter().all(|t| t.id == first || t.id == second));
    }

    #[test]
    fn two_quick_clicks_on_delete_delete_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let (mut rt, _) = chats_page(dir.path());
        let before = listed(&rt);
        let (x, y) = rt.find(&delete_key(&rt).unwrap()).unwrap();
        rt.pointer_move(x, y);
        for _ in 0..2 {
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.1);
        }
        assert_eq!(listed(&rt), before);
        rt.frame(1.0);
        if rt.find("delete-cancel").is_some() {
            press(&mut rt, "delete-cancel");
        }

        let delete = delete_key(&rt).unwrap();
        press(&mut rt, &delete);
        press(&mut rt, "delete-confirm");
        assert_eq!(listed(&rt), before);
        assert!(rt.find("delete-confirm").is_some());

        rt.frame(1.0);
        press(&mut rt, "delete-confirm");
        assert_eq!(listed(&rt).len(), before.len() - 1);
    }

    #[test]
    fn confirm_deletes_the_named_chat_even_if_another_one_opens() {
        let dir = tempfile::tempdir().unwrap();
        let (mut rt, [pinned, first, second]) = chats_page(dir.path());
        let title = rt.state.chats.active.as_ref().unwrap().meta.title.clone();
        ask_to_delete(&mut rt);
        let question = format!("Delete {title}?");
        let elements = rt.elements();
        assert!(
            elements
                .iter()
                .any(|e| e.text.as_deref() == Some(question.as_str()))
        );

        rt.update(|s, _| {
            s.sync_active_chat(Some(first.clone()));
            settle_chat(s);
            s.chats.composer.text = "half typed".into();
        });
        rt.frame(0.0);
        press(&mut rt, "delete-confirm");
        assert!(rt.find("delete-confirm").is_none());
        assert_eq!(open_id(&rt.state), Some(first.clone()));
        assert_eq!(rt.state.chats.composer.text, "half typed");
        let left = listed(&rt);
        assert_eq!(left.len(), 2);
        assert!(left.contains(&first) && left.contains(&second) && !left.contains(&pinned));
    }

    #[test]
    fn cancel_and_escape_delete_nothing_and_return_to_the_delete_button() {
        fn focused(rt: &rune::Runtime<State>) -> Option<String> {
            let mut elements = rt.elements().into_iter();
            elements.find(|e| e.focused).and_then(|e| e.key)
        }
        let dir = tempfile::tempdir().unwrap();
        let (mut rt, _) = chats_page(dir.path());
        rt.set_full_keyboard_access(true);
        let before = listed(&rt);
        for escape in [false, true] {
            let delete = ask_to_delete(&mut rt);
            for _ in 0..4 {
                if focused(&rt).as_deref() == Some("delete-cancel") {
                    break;
                }
                rt.key(rune::Key::Tab.into());
                rt.frame(0.0);
            }
            assert_eq!(focused(&rt).as_deref(), Some("delete-cancel"));
            let key = if escape {
                rune::Key::Escape
            } else {
                rune::Key::Enter
            };
            rt.key(key.into());
            rt.frame(1.0);
            assert!(rt.find("delete-confirm").is_none());
            assert_eq!(listed(&rt), before);
            assert_eq!(focused(&rt), Some(delete));
        }
    }

    #[test]
    fn confirming_a_chat_that_is_already_gone_just_closes() {
        let dir = tempfile::tempdir().unwrap();
        let (mut rt, [pinned, first, _]) = chats_page(dir.path());
        ask_to_delete(&mut rt);
        rt.update(|s, _| s.sync_active_chat(Some(first.clone())));
        settle_chat(&mut rt.state);
        let store = ChatStore::new(dir.path().to_path_buf());
        store.delete_thread(&pinned).unwrap();
        press(&mut rt, "delete-confirm");
        assert!(rt.find("delete-confirm").is_none());
        assert_eq!(rt.state.chats.error, None);
        assert_eq!(open_id(&rt.state), Some(first));
        assert_eq!(store.list_threads().unwrap().len(), 2);
    }

    #[test]
    fn confirming_an_answering_chat_that_is_already_gone_stops_and_closes_it() {
        let dir = tempfile::tempdir().unwrap();
        let (mut rt, [pinned, first, second]) = chats_page(dir.path());
        ask_to_delete(&mut rt);
        rt.update(|s, _| s.chats.running = Some(answering(&pinned)));
        let store = ChatStore::new(dir.path().to_path_buf());
        store.delete_thread(&pinned).unwrap();
        press(&mut rt, "delete-confirm");
        let run = rt.state.chats.running.as_ref().unwrap();
        assert!(run.thread_id == pinned && run.cancel.stopped());
        let open = open_id(&rt.state).unwrap();
        assert!(open == first || open == second);
        assert!(!listed(&rt).contains(&pinned));
        assert_eq!(rt.state.chats.error, None);
    }

    #[test]
    fn a_chat_that_stays_open_brings_back_the_full_list() {
        let dir = tempfile::tempdir().unwrap();
        let (mut rt, [pinned, _, _]) = chats_page(dir.path());
        let state = &mut rt.state;
        state.set_chat_filter(ChatFilter::Pinned);
        state.toggle_active_chat_pin();
        assert_eq!(state.chats.filter, ChatFilter::All);
        assert_eq!(open_id(state), Some(pinned.clone()));

        state.set_chat_filter(ChatFilter::Meetings);
        state.open_chats(Some(pinned.clone()));
        settle_chat(state);
        assert_eq!(state.chats.filter, ChatFilter::All);

        state.toggle_active_chat_pin();
        state.set_chat_filter(ChatFilter::Pinned);
        let mut threads = state.chats_index.threads.clone();
        threads.iter_mut().for_each(|t| t.pinned = false);
        state.chats_index = Arc::new(ChatsIndex { threads });
        state.reconcile_active_chat();
        settle_chat(state);
        assert_eq!(state.chats.filter, ChatFilter::All);
        assert_eq!(open_id(state), Some(pinned));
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
        state.chats.running = Some(answering("other-thread"));
        state.chats.reconcile_pending = true;

        assert!(state.reconcile_active_chat());
        settle_chat(&mut state);
        assert!(state.chats.active.is_none());
        assert!(!state.chats.reconcile_pending);
    }

    #[test]
    fn same_requested_model_does_not_stamp_handoff_after_alias_resolution() {
        clear_chat_run_captures();
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path(), "3");
        state.meetings = vec![meeting("1700000000001-1")];
        install_fixture_runners(&mut state);
        state.start_new_chat(ChatScope::AllMeetings);

        let pick = ("Codex".into(), Some("gpt-6.1-terra".into()));
        state.ask_settings.pick = Some(pick.clone());
        state.chats.composer.text = "What was decided?".into();
        state.send_chat_message();
        state.chats.running.as_mut().unwrap().reported_model =
            Some("gpt-6.1-terra-2026-01-01".into());
        let first = finish_chat_run(&mut state, "Codex answer");
        let messages = &state.chats.active.as_ref().unwrap().messages;
        let reply = messages.iter().find(|m| m.msg_id == first).unwrap();
        assert_eq!(reply.provenance.model_requested, pick.1);
        assert_eq!(
            reply.provenance.model_reported.as_deref(),
            Some("gpt-6.1-terra-2026-01-01")
        );

        state.ask_settings.pick = Some(pick);
        let second = send_and_finish(&mut state, "Say that another way", "Codex again");
        let messages = &state.chats.active.as_ref().unwrap().messages;
        let reply = messages.iter().find(|m| m.msg_id == second).unwrap();
        assert_eq!(reply.provenance.handoff_from_msg_id, None);
    }

    #[test]
    fn assistant_replies_stamp_effort_and_handoff_only_on_runner_or_model_switch() {
        clear_chat_run_captures();
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path(), "3");
        state.meetings = vec![meeting("1700000000001-1")];
        install_fixture_runners(&mut state);
        state.start_new_chat(ChatScope::AllMeetings);

        state.ask_settings.pick = Some(("Codex".into(), Some("gpt-6.1-terra".into())));
        let first = send_and_finish(&mut state, "What was decided?", "Codex answer");
        let first_reply = state
            .chats
            .active
            .as_ref()
            .unwrap()
            .messages
            .iter()
            .find(|m| m.msg_id == first)
            .unwrap();
        assert_eq!(first_reply.provenance.effort.as_deref(), Some("Medium"));
        assert_eq!(first_reply.provenance.handoff_from_msg_id.as_deref(), None);

        state.ask_settings.pick = Some(("Claude Sonnet".into(), Some("claude-sonnet-5-5".into())));
        let second = send_and_finish(&mut state, "Say that another way", "Claude answer");
        let second_reply = state
            .chats
            .active
            .as_ref()
            .unwrap()
            .messages
            .iter()
            .find(|m| m.msg_id == second)
            .unwrap();
        assert_eq!(
            second_reply.provenance.handoff_from_msg_id.as_deref(),
            Some(first.as_str())
        );
        assert_eq!(second_reply.provenance.effort.as_deref(), Some("Medium"));

        state.ask_settings.pick = Some(("Claude Sonnet".into(), Some("claude-sonnet-5-5".into())));
        let third = send_and_finish(&mut state, "Once more", "Claude again");
        let third_reply = state
            .chats
            .active
            .as_ref()
            .unwrap()
            .messages
            .iter()
            .find(|m| m.msg_id == third)
            .unwrap();
        assert_eq!(third_reply.provenance.handoff_from_msg_id.as_deref(), None);
    }

    #[test]
    fn retry_after_runner_or_model_switch_stamps_the_retried_answer() {
        clear_chat_run_captures();
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path(), "4");
        state.meetings = vec![meeting("1700000000007-1")];
        install_fixture_runners(&mut state);
        state.start_new_chat(ChatScope::AllMeetings);

        state.ask_settings.pick = Some(("Codex".into(), Some("gpt-6.1-terra".into())));
        let retried = send_and_finish(&mut state, "What was decided?", "Codex answer");
        state.ask_settings.pick = Some(("Claude Sonnet".into(), Some("claude-sonnet-5-5".into())));
        state.retry_chat_answer(&retried);
        assert!(
            state.chats.running.is_some(),
            "retry did not start: {:?}",
            state.chats.error
        );
        let retry = finish_chat_run(&mut state, "Claude retry");
        let retry_reply = state
            .chats
            .active
            .as_ref()
            .unwrap()
            .messages
            .iter()
            .find(|m| m.msg_id == retry)
            .unwrap();
        assert_eq!(
            retry_reply.provenance.handoff_from_msg_id.as_deref(),
            Some(retried.as_str())
        );
    }

    #[test]
    fn scope_fork_sends_none_of_the_parent_threads_history() {
        clear_chat_run_captures();
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path(), "2");
        state.meetings = vec![meeting("1700000000002-1")];
        install_fixture_runners(&mut state);
        state.start_new_chat(ChatScope::AllMeetings);
        let parent_id = state.chats.active.as_ref().unwrap().meta.id.clone();
        let store = ChatStore::new(dir.path().to_path_buf());
        for (id, role, text) in [
            ("parent-q", ChatRole::User, "parent secret question"),
            ("parent-a", ChatRole::Assistant, "parent secret answer"),
        ] {
            store
                .append_message(
                    &parent_id,
                    role,
                    text.to_owned(),
                    MessageStatus::Complete,
                    MessageProvenance::default(),
                    Vec::new(),
                    AppendOptions {
                        msg_id: Some(id.into()),
                        ..Default::default()
                    },
                )
                .unwrap();
        }
        state.sync_active_chat(Some(parent_id));
        settle_chat(&mut state);
        assert_eq!(state.chats.active.as_ref().unwrap().messages.len(), 2);

        state.fork_active_chat_scope(ChatScope::Meeting("1700000000002-1".into()));
        let fork_id = state.chats.active.as_ref().unwrap().meta.id.clone();
        assert!(state.chats.active.as_ref().unwrap().messages.is_empty());
        state.ask_settings.pick = Some(("Codex".into(), Some("gpt-6.1-terra".into())));
        state.chats.composer.text = "fork question".into();
        state.send_chat_message();
        assert!(state.chats.running.is_some());

        let captures = chat_run_captures();
        let (captured_thread, history, _) = captures.last().unwrap();
        assert_eq!(captured_thread, &fork_id);
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].text, "fork question");
        assert!(history.iter().all(|m| !m.text.contains("parent secret")));
        state.stop_chat_stream();
        state.chats.running = None;
    }

    fn add_question(dir: &std::path::Path, thread_id: &str) {
        ChatStore::new(dir.to_path_buf())
            .append_message(
                thread_id,
                ChatRole::User,
                "When do we launch?".into(),
                MessageStatus::Complete,
                MessageProvenance::default(),
                Vec::new(),
                AppendOptions::default(),
            )
            .unwrap();
    }

    #[test]
    fn changing_the_scope_of_an_empty_chat_keeps_one_chat_and_the_typed_text() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path(), "3");
        let store = ChatStore::new(dir.path().to_path_buf());
        state.start_new_chat(ChatScope::Person("person-1".into()));
        let id = open_id(&state).unwrap();
        state.chats.composer.text = "half a question".into();
        assert_eq!(state.ask_settings.scoped_threads.len(), 1);
        state.chats.filter = ChatFilter::Projects;

        for (scope, label, remembered) in [
            (ChatScope::Project("proj-alpha".into()), "Project", true),
            (ChatScope::Meeting("1-1".into()), "Meeting", false),
            (ChatScope::AllMeetings, "All notes", false),
        ] {
            state.chats.scope_picker = true;
            state.fork_active_chat_scope(scope.clone());
            assert_eq!(state.chats.error, None);
            assert!(!state.chats.scope_picker);
            let active = state.chats.active.as_ref().unwrap();
            assert_eq!(active.meta.id, id);
            assert_eq!(active.meta.scope, scope);
            assert_eq!(state.hub.chat_id.as_deref(), Some(id.as_str()));
            assert_eq!(state.chats.composer.text, "half a question");
            assert_eq!(state.chats_index.threads.len(), 1);
            assert_eq!(state.chats_index.threads[0].id, id);
            assert_eq!(state.chats_index.threads[0].scope, label);
            assert!(!state.filter_hides_active_chat());
            let key = format!("scope-{}", to_ask_scope(&scope).hash());
            let threads = &state.ask_settings.scoped_threads;
            assert_eq!(threads.len(), usize::from(remembered));
            assert_eq!(threads.contains_key(&key), remembered);
            let listed = store.list_threads().unwrap();
            assert_eq!(listed.len(), 1);
            assert_eq!(listed[0].scope, scope);
        }

        add_question(dir.path(), &id);
        state.fork_active_chat_scope(ChatScope::Meeting("1-1".into()));
        assert_ne!(open_id(&state).unwrap(), id);
        assert_eq!(state.chats_index.threads.len(), 2);
        let first = store.load_thread(&id).unwrap().unwrap();
        assert_eq!(first.meta.scope, ChatScope::AllMeetings);
        assert_eq!(
            state.chats.drafts.get(&id).map(String::as_str),
            Some("half a question")
        );
    }

    #[test]
    fn the_scope_picker_says_whether_a_new_chat_starts() {
        const IN_PLACE: &str = "Choose which notes this chat can use.";
        const NEW_CHAT: &str = "Changing the scope starts a new chat, so notes don't mix.";
        type Setup = fn(&mut State, &str);
        let _scoped = crate::test_paths::scoped();
        let setups: [(Setup, bool); 4] = [
            (|_, _| {}, true),
            (|state, id| state.chats.running = Some(answering(id)), false),
            (
                |state, id| {
                    state
                        .chats
                        .thread_errors
                        .insert(id.into(), "No answer".into());
                },
                false,
            ),
            (
                |state, _| {
                    let active = state.chats.active.as_mut().unwrap();
                    active.meta.promoted_from = Some("all".into());
                },
                false,
            ),
        ];
        for (setup, in_place) in setups {
            let dir = tempfile::tempdir().unwrap();
            let mut state = state_in(dir.path(), "3");
            state.start_new_chat(ChatScope::AllMeetings);
            let id = open_id(&state).unwrap();
            setup(&mut state, &id);
            state.chats.scope_picker = true;
            let mut rt = rune::Runtime::new(
                state,
                crate::ui::view,
                (1000.0, 700.0),
                rune::Env::default(),
            );
            rt.settle_all();
            rt.frame(0.0);
            let shows = |line: &str| {
                rt.elements()
                    .iter()
                    .any(|e| e.text.as_deref() == Some(line))
            };
            assert_eq!(shows(IN_PLACE), in_place);
            assert_eq!(shows(NEW_CHAT), !in_place);
            rt.update(|s, _| s.fork_active_chat_scope(ChatScope::Meeting("1-1".into())));
            assert_eq!(open_id(&rt.state).unwrap() == id, in_place);
        }
    }

    #[test]
    fn a_chat_with_a_running_unsaved_or_failed_reply_is_not_empty() {
        let setups: [fn(&mut State, &str); 3] = [
            |state, id| state.chats.running = Some(answering(id)),
            |state, id| {
                let mut reply = rec(
                    "unsaved-reply",
                    ChatRole::Assistant,
                    "unsaved answer",
                    "2026-01-01T00:00:00Z",
                );
                reply.thread_id = id.into();
                state.chats.unsaved_replies.push(reply);
            },
            |state, id| {
                state
                    .chats
                    .thread_errors
                    .insert(id.into(), "No answer".into());
            },
        ];
        for setup in setups {
            let dir = tempfile::tempdir().unwrap();
            let mut state = state_in(dir.path(), "3");
            state.start_new_chat(ChatScope::AllMeetings);
            let id = open_id(&state).unwrap();
            setup(&mut state, &id);
            state.fork_active_chat_scope(ChatScope::Meeting("1-1".into()));
            assert_ne!(open_id(&state).unwrap(), id);
            let kept = ChatStore::new(dir.path().to_path_buf())
                .load_thread(&id)
                .unwrap()
                .unwrap();
            assert_eq!(kept.meta.scope, ChatScope::AllMeetings);
        }
    }

    #[test]
    fn a_question_is_not_sent_with_a_scope_that_was_changed_elsewhere() {
        clear_chat_run_captures();
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path(), "3");
        state.meetings = vec![meeting("1700000000002-1")];
        install_fixture_runners(&mut state);
        state.ask_settings.pick = Some(("Codex".into(), Some("gpt-6.1-terra".into())));
        state.start_new_chat(ChatScope::AllMeetings);
        let id = open_id(&state).unwrap();
        let store = ChatStore::new(dir.path().to_path_buf());
        let scope = ChatScope::Meeting("1700000000002-1".into());
        store
            .fork_on_scope_change(&id, scope.clone(), None)
            .unwrap();

        state.chats.composer.text = "What was decided?".into();
        state.send_chat_message();
        assert!(state.chats.running.is_none());
        assert!(chat_run_captures().is_empty());
        assert_eq!(state.chats.error.as_deref(), Some(SCOPE_CHANGED));
        assert_eq!(state.chats.composer.text, "What was decided?");
        assert_eq!(state.chats.active.as_ref().unwrap().meta.scope, scope);
        let stored = store.load_thread(&id).unwrap().unwrap();
        assert!(stored.messages.is_empty());

        send_and_finish(&mut state, "What was decided?", "Friday");
        assert_eq!(open_id(&state).unwrap(), id);
    }

    #[test]
    fn retry_appends_one_answer_without_duplicating_the_question_and_stays_local() {
        clear_chat_run_captures();
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path(), "1");
        state.meetings = vec![meeting("1700000000003-1")];
        let mut local = core::provider::Settings::local();
        local.enabled = true;
        local.base_url = "http://127.0.0.1:1/v1".into();
        state.ask_settings.connection.settings = local;
        state.start_new_chat(ChatScope::AllMeetings);

        let first_answer = send_and_finish(&mut state, "What was decided?", "first answer");
        let before = state.chats.active.as_ref().unwrap().messages.len();
        state.retry_chat_answer(&first_answer);
        assert!(state.chats.running.is_some());
        assert_eq!(state.chats.active.as_ref().unwrap().messages.len(), before);

        let second_answer = finish_chat_run(&mut state, "retried answer");
        assert_ne!(first_answer, second_answer);
        let messages = &state.chats.active.as_ref().unwrap().messages;
        assert_eq!(messages.len(), before + 1);
        assert_eq!(
            messages.iter().filter(|m| m.role == ChatRole::User).count(),
            1
        );
        assert_eq!(
            messages
                .iter()
                .filter(|m| m.role == ChatRole::Assistant)
                .count(),
            2
        );
        let captures = chat_run_captures();
        assert!(captures.last().unwrap().2);
    }

    #[test]
    fn retrying_unlocked_thread_with_local_target_persists_lock_and_blocks_later_cloud_turns() {
        clear_chat_run_captures();
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path(), "7");
        state.meetings = vec![meeting("1700000000005-1")];
        let mut cloud = core::provider::Settings::openrouter();
        cloud.enabled = true;
        state.ask_settings.connection.settings = cloud.clone();
        state.start_new_chat(ChatScope::AllMeetings);
        let thread_id = state.chats.active.as_ref().unwrap().meta.id.clone();

        let answer = send_and_finish(&mut state, "What was decided?", "cloud answer");
        assert!(!state.chats.active.as_ref().unwrap().meta.local_locked);

        let mut local = core::provider::Settings::local();
        local.enabled = true;
        local.base_url = "http://127.0.0.1:1/v1".into();
        state.ask_settings.connection.settings = local;
        state.retry_chat_answer(&answer);

        assert!(state.chats.running.is_some());
        assert!(state.chats.active.as_ref().unwrap().meta.local_locked);
        let persisted = ChatStore::new(dir.path().to_path_buf())
            .load_thread(&thread_id)
            .unwrap()
            .unwrap();
        assert!(persisted.meta.local_locked);

        finish_chat_run(&mut state, "retried locally");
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
    }

    #[test]
    fn retry_on_non_latest_answer_starts_no_run() {
        clear_chat_run_captures();
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path(), "8");
        state.meetings = vec![meeting("1700000000006-1")];
        let mut local = core::provider::Settings::local();
        local.enabled = true;
        local.base_url = "http://127.0.0.1:1/v1".into();
        state.ask_settings.connection.settings = local;
        state.start_new_chat(ChatScope::AllMeetings);

        let first_answer = send_and_finish(&mut state, "First question", "first answer");
        send_and_finish(&mut state, "Second question", "second answer");
        let capture_count = chat_run_captures().len();
        let message_count = state.chats.active.as_ref().unwrap().messages.len();

        state.retry_chat_answer(&first_answer);

        assert!(state.chats.running.is_none());
        assert_eq!(chat_run_captures().len(), capture_count);
        assert_eq!(
            state.chats.active.as_ref().unwrap().messages.len(),
            message_count
        );
    }

    #[test]
    fn retry_respects_pending_reply_guard() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path(), "9");
        state.meetings = vec![meeting("1700000000004-1")];
        let mut local = core::provider::Settings::local();
        local.enabled = true;
        local.base_url = "http://127.0.0.1:1/v1".into();
        state.ask_settings.connection.settings = local;
        state.start_new_chat(ChatScope::AllMeetings);

        let first_answer = send_and_finish(&mut state, "What was decided?", "first answer");
        let thread_id = state.chats.active.as_ref().unwrap().meta.id.clone();
        let mut unsaved = rec(
            "unsaved-reply",
            ChatRole::Assistant,
            "unsaved answer",
            "2026-01-01T00:00:00Z",
        );
        unsaved.thread_id = thread_id;
        state.chats.unsaved_replies.push(unsaved);

        state.retry_chat_answer(&first_answer);

        assert!(state.chats.running.is_none());
        assert_eq!(state.chats.error.as_deref(), Some(PENDING_REPLY_WARNING));
    }

    #[test]
    fn locked_retry_model_choices_hide_cloud_runners() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path(), "8");
        install_fixture_runners(&mut state);
        assert!(!retry_model_choices(&state, false).is_empty());
        assert!(retry_model_choices(&state, true).is_empty());
    }

    #[test]
    fn enabled_provider_connection_hides_retry_with_choices_and_button() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path(), "8");
        install_fixture_runners(&mut state);
        assert!(!retry_model_choices(&state, false).is_empty());
        let mut cloud = core::provider::Settings::openrouter();
        cloud.enabled = true;
        state.ask_settings.connection.settings = cloud;
        assert!(retry_model_choices(&state, false).is_empty());

        let keys = rendered_card_keys_with(
            rec(
                "connected-answer",
                ChatRole::Assistant,
                "answer",
                "2026-01-01T00:00:01Z",
            ),
            true,
            |state| {
                let mut cloud = core::provider::Settings::openrouter();
                cloud.enabled = true;
                state.ask_settings.connection.settings = cloud;
            },
        );
        assert!(keys.iter().any(|k| k == "chat-copy-connected-answer"));
        assert!(keys.iter().any(|k| k == "chat-retry-connected-answer"));
        assert!(
            !keys
                .iter()
                .any(|k| k == "chat-retry-model-connected-answer")
        );
    }

    #[test]
    fn non_latest_assistant_card_keeps_copy_but_hides_retry_actions() {
        let keys = rendered_card_keys(
            rec(
                "old-answer",
                ChatRole::Assistant,
                "answer",
                "2026-01-01T00:00:01Z",
            ),
            false,
        );
        assert!(keys.iter().any(|k| k == "chat-copy-old-answer"));
        assert!(!keys.iter().any(|k| k.starts_with("chat-retry-")));
    }

    fn rendered_card_keys(record: ChatMessageRecord, answer_actions: bool) -> Vec<String> {
        rendered_card_keys_with(record, answer_actions, |_| {})
    }

    fn rendered_card_keys_with(
        record: ChatMessageRecord,
        answer_actions: bool,
        configure: impl FnOnce(&mut State),
    ) -> Vec<String> {
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path(), "0");
        install_fixture_runners(&mut state);
        configure(&mut state);
        CARD_TEST_RECORD.with(|slot| *slot.borrow_mut() = Some((record, answer_actions)));
        let mut runtime =
            rune::Runtime::new(state, card_test_view, (800.0, 500.0), rune::Env::default());
        runtime.frame(0.0);
        let keys = runtime
            .elements()
            .into_iter()
            .filter_map(|element| element.key)
            .collect();
        CARD_TEST_RECORD.with(|slot| *slot.borrow_mut() = None);
        keys
    }

    #[test]
    fn assistant_cards_expose_answer_actions_and_user_cards_do_not() {
        let assistant_keys = rendered_card_keys(
            rec(
                "answer-1",
                ChatRole::Assistant,
                "answer",
                "2026-01-01T00:00:01Z",
            ),
            true,
        );
        for key in [
            "chat-copy-answer-1",
            "chat-retry-answer-1",
            "chat-retry-model-answer-1",
        ] {
            assert!(
                assistant_keys.iter().any(|k| k == key),
                "missing {key} in {assistant_keys:?}"
            );
        }

        let user_keys = rendered_card_keys(
            rec(
                "question-1",
                ChatRole::User,
                "question",
                "2026-01-01T00:00:00Z",
            ),
            false,
        );
        assert!(
            !user_keys
                .iter()
                .any(|k| k.starts_with("chat-copy-") || k.starts_with("chat-retry-"))
        );
    }

    #[test]
    fn a_blocked_store_shows_a_plain_message_when_renaming_or_sending_a_chat() {
        let _scoped = crate::test_paths::scoped();
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path(), "4");
        state.meetings = vec![meeting("1700000000010-1")];
        let mut local = core::provider::Settings::local();
        local.enabled = true;
        local.base_url = "http://127.0.0.1:1/v1".into();
        state.ask_settings.connection.settings = local;
        state.start_new_chat(ChatScope::AllMeetings);
        let id = open_id(&state).unwrap();
        let bucket = core::chat_store::bucket_store(&id);
        let lock = dir
            .path()
            .join("local/locks")
            .join(format!("{}.lock", blake3::hash(bucket.as_bytes()).to_hex()));
        let _ = std::fs::remove_file(&lock);
        std::fs::create_dir_all(&lock).unwrap();

        state.start_rename_active_chat();
        state.chats.rename_input = TextEdit::new("Harbor sync");
        state.submit_rename_active_chat();
        assert_eq!(
            state.chats.error.as_deref(),
            Some("Could not rename the chat. Try again.")
        );
        assert!(state.chats.renaming);

        state.chats.composer.text = "What did Harbor decide?".into();
        state.send_chat_message();
        assert_eq!(state.chats.error.as_deref(), Some(SEND_FAILED));
        assert!(state.chats.running.is_none());
        assert_eq!(state.chats.composer.text, "What did Harbor decide?");

        let busy = std::io::Error::new(
            std::io::ErrorKind::WouldBlock,
            std::io::Error::from_raw_os_error(32),
        );
        assert_eq!(chat_error(&busy, SEND_FAILED), SEND_FAILED);

        state.chats.unsaved_replies.push(ChatMessageRecord {
            thread_id: id.clone(),
            msg_id: "reply-1".into(),
            role: ChatRole::Assistant,
            text: "Harbor chose Tuesday".into(),
            status: MessageStatus::Complete,
            provenance: MessageProvenance::default(),
            citations: Vec::new(),
            created_at: chrono::Utc::now().to_rfc3339(),
            device_id: String::new(),
            legacy_order: None,
        });
        state.retry_save_unsaved_reply("reply-1");
        assert_eq!(
            state.chats.thread_errors.get(&id).map(String::as_str),
            Some("Still could not save the reply. Try again.")
        );
        state.chats.unsaved_replies.clear();
        crate::ui::project::tests::assert_logged("chats io_error kind=", &["Harbor"]);

        std::fs::remove_dir(&lock).unwrap();
        state.submit_rename_active_chat();
        assert!(!state.chats.renaming);
        assert_eq!(
            state.chats.active.as_ref().unwrap().meta.title,
            "Harbor sync"
        );
    }

    #[test]
    fn a_refusal_from_the_chat_store_keeps_its_own_message() {
        let _scoped = crate::test_paths::scoped();
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path(), "4");
        state.meetings = vec![meeting("1700000000011-1")];
        let mut local = core::provider::Settings::local();
        local.enabled = true;
        local.base_url = "http://127.0.0.1:1/v1".into();
        state.ask_settings.connection.settings = local;
        state.start_new_chat(ChatScope::AllMeetings);
        let id = open_id(&state).unwrap();
        ChatStore::new(dir.path().to_path_buf())
            .delete_thread(&id)
            .unwrap();

        state.chats.composer.text = "Still there?".into();
        state.send_chat_message();

        assert_eq!(
            state.chats.error.as_deref(),
            Some("Chat thread was deleted")
        );
        assert!(state.chats.running.is_none());
        assert_eq!(state.chats.composer.text, "Still there?");
    }

    fn chat_bucket_lock(root: &std::path::Path, thread_id: &str) -> std::path::PathBuf {
        let bucket = core::chat_store::bucket_store(thread_id);
        root.join("local/locks")
            .join(format!("{}.lock", blake3::hash(bucket.as_bytes()).to_hex()))
    }

    #[test]
    fn pin_and_unpin_clear_their_error_when_retry_succeeds() {
        let _scoped = crate::test_paths::scoped();
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path(), "4");
        state.start_new_chat(ChatScope::AllMeetings);
        let id = open_id(&state).unwrap();
        let lock = chat_bucket_lock(dir.path(), &id);
        let _ = std::fs::remove_file(&lock);
        std::fs::create_dir_all(&lock).unwrap();

        state.toggle_active_chat_pin();
        assert_eq!(state.chats.error.as_deref(), Some(PIN_FAILED));
        assert!(!state.chats.active.as_ref().unwrap().meta.pinned);

        std::fs::remove_dir(&lock).unwrap();
        state.toggle_active_chat_pin();
        assert_eq!(state.chats.error, None);
        assert!(state.chats.active.as_ref().unwrap().meta.pinned);

        let _ = std::fs::remove_file(&lock);
        std::fs::create_dir_all(&lock).unwrap();
        state.toggle_active_chat_pin();
        assert_eq!(state.chats.error.as_deref(), Some(UNPIN_FAILED));
        assert!(state.chats.active.as_ref().unwrap().meta.pinned);

        std::fs::remove_dir(&lock).unwrap();
        state.toggle_active_chat_pin();
        assert_eq!(state.chats.error, None);
        assert!(!state.chats.active.as_ref().unwrap().meta.pinned);
    }

    #[test]
    fn rename_clears_its_error_when_retry_succeeds() {
        let _scoped = crate::test_paths::scoped();
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path(), "4");
        state.start_new_chat(ChatScope::AllMeetings);
        let id = open_id(&state).unwrap();
        let lock = chat_bucket_lock(dir.path(), &id);
        let _ = std::fs::remove_file(&lock);
        std::fs::create_dir_all(&lock).unwrap();

        state.start_rename_active_chat();
        state.chats.rename_input = TextEdit::new("Harbor notes");
        state.submit_rename_active_chat();
        assert_eq!(state.chats.error.as_deref(), Some(RENAME_FAILED));
        assert!(state.chats.renaming);

        std::fs::remove_dir(&lock).unwrap();
        state.submit_rename_active_chat();
        assert_eq!(state.chats.error, None);
        assert!(!state.chats.renaming);
        assert_eq!(
            state.chats.active.as_ref().unwrap().meta.title,
            "Harbor notes"
        );
    }

    #[test]
    fn pending_reply_warning_survives_successful_pin_and_rename() {
        let _scoped = crate::test_paths::scoped();
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path(), "4");
        state.start_new_chat(ChatScope::AllMeetings);
        let id = open_id(&state).unwrap();
        state.chats.unsaved_replies.push(ChatMessageRecord {
            thread_id: id,
            msg_id: "pending-1".into(),
            role: ChatRole::Assistant,
            text: "Pending answer".into(),
            status: MessageStatus::Complete,
            provenance: MessageProvenance::default(),
            citations: Vec::new(),
            created_at: "2026-01-01T00:00:00Z".into(),
            device_id: String::new(),
            legacy_order: None,
        });
        state.chats.composer.text = "Follow up".into();
        state.send_chat_message();
        assert_eq!(state.chats.error.as_deref(), Some(PENDING_REPLY_WARNING));

        state.toggle_active_chat_pin();
        assert!(state.chats.active.as_ref().unwrap().meta.pinned);
        assert_eq!(state.chats.error.as_deref(), Some(PENDING_REPLY_WARNING));

        state.start_rename_active_chat();
        state.chats.rename_input = TextEdit::new("Cedar check-in");
        state.submit_rename_active_chat();
        assert_eq!(
            state.chats.active.as_ref().unwrap().meta.title,
            "Cedar check-in"
        );
        assert_eq!(state.chats.error.as_deref(), Some(PENDING_REPLY_WARNING));
    }

    #[test]
    fn rename_cancel_and_escape_clear_failed_rename_error() {
        let _scoped = crate::test_paths::scoped();
        let dir = tempfile::tempdir().unwrap();
        let (mut rt, [id, _, _]) = chats_page(dir.path());
        let lock = chat_bucket_lock(dir.path(), &id);
        let _ = std::fs::remove_file(&lock);
        std::fs::create_dir_all(&lock).unwrap();

        let shows_error = |rt: &rune::Runtime<State>| {
            rt.elements()
                .into_iter()
                .any(|e| !e.exiting && e.text.as_deref() == Some(RENAME_FAILED))
        };

        press(&mut rt, "chat-rename-start");
        rt.update(|s, _| s.chats.rename_input = TextEdit::new("Northwind notes"));
        rt.frame(0.0);
        press(&mut rt, "chat-rename-save");
        assert_eq!(rt.state.chats.error.as_deref(), Some(RENAME_FAILED));
        assert!(rt.state.chats.renaming);
        assert!(shows_error(&rt));

        press(&mut rt, "chat-rename-cancel");
        assert!(!rt.state.chats.renaming);
        assert_eq!(rt.state.chats.error, None);
        assert!(!shows_error(&rt));

        press(&mut rt, "chat-rename-start");
        rt.update(|s, _| {
            let mut edit = TextEdit::new("Contoso notes");
            edit.focused = true;
            s.chats.rename_input = edit;
        });
        rt.frame(0.0);
        rt.key(rune::Key::Enter.into());
        rt.frame(0.0);
        assert_eq!(rt.state.chats.error.as_deref(), Some(RENAME_FAILED));
        assert!(rt.state.chats.renaming);

        rt.key(rune::Key::Escape.into());
        rt.frame(0.0);
        assert!(!rt.state.chats.renaming);
        assert_eq!(rt.state.chats.error, None);
        assert!(!shows_error(&rt));

        press(&mut rt, "chat-rename-start");
        rt.update(|s, _| s.chats.rename_input = TextEdit::new("Fabrikam notes"));
        rt.frame(0.0);
        press(&mut rt, "chat-rename-save");
        assert_eq!(rt.state.chats.error.as_deref(), Some(RENAME_FAILED));
        assert!(rt.state.chats.renaming);

        rt.key(rune::Key::Escape.into());
        rt.frame(0.0);
        assert!(!rt.state.chats.renaming);
        assert_eq!(rt.state.chats.error, None);
        assert!(!shows_error(&rt));

        std::fs::remove_dir(&lock).unwrap();
    }

    #[test]
    fn unrelated_messages_survive_rename_cancel() {
        let _scoped = crate::test_paths::scoped();
        let dir = tempfile::tempdir().unwrap();
        let (mut rt, [id, _, _]) = chats_page(dir.path());
        let lock = chat_bucket_lock(dir.path(), &id);

        rt.update(|s, _| {
            s.chats.unsaved_replies.push(ChatMessageRecord {
                thread_id: id.clone(),
                msg_id: "pending-cancel-1".into(),
                role: ChatRole::Assistant,
                text: "Pending answer".into(),
                status: MessageStatus::Complete,
                provenance: MessageProvenance::default(),
                citations: Vec::new(),
                created_at: "2026-01-01T00:00:00Z".into(),
                device_id: String::new(),
                legacy_order: None,
            });
            s.chats.composer.text = "Follow up".into();
            s.send_chat_message();
        });
        rt.frame(0.0);
        assert_eq!(rt.state.chats.error.as_deref(), Some(PENDING_REPLY_WARNING));

        press(&mut rt, "chat-rename-start");
        press(&mut rt, "chat-rename-cancel");
        assert!(!rt.state.chats.renaming);
        assert_eq!(rt.state.chats.error.as_deref(), Some(PENDING_REPLY_WARNING));

        let _ = std::fs::remove_file(&lock);
        std::fs::create_dir_all(&lock).unwrap();
        press(&mut rt, "chat-rename-start");
        rt.update(|s, _| s.chats.rename_input = TextEdit::new("Northwind notes"));
        rt.frame(0.0);
        press(&mut rt, "chat-rename-save");
        assert_eq!(rt.state.chats.error.as_deref(), Some(RENAME_FAILED));
        rt.update(|s, _| s.send_chat_message());
        rt.frame(0.0);
        assert_eq!(rt.state.chats.error.as_deref(), Some(PENDING_REPLY_WARNING));
        press(&mut rt, "chat-rename-cancel");
        assert!(!rt.state.chats.renaming);
        assert_eq!(rt.state.chats.error.as_deref(), Some(PENDING_REPLY_WARNING));

        rt.update(|s, _| {
            s.chats.unsaved_replies.clear();
            s.toggle_active_chat_pin();
        });
        rt.frame(0.0);
        assert_eq!(rt.state.chats.error.as_deref(), Some(UNPIN_FAILED));
        std::fs::remove_dir(&lock).unwrap();

        press(&mut rt, "chat-rename-start");
        press(&mut rt, "chat-rename-cancel");
        assert!(!rt.state.chats.renaming);
        assert_eq!(rt.state.chats.error.as_deref(), Some(UNPIN_FAILED));
    }

    #[test]
    fn rename_validation_error_clears_on_cancel_and_successful_retry() {
        let _scoped = crate::test_paths::scoped();
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path(), "4");
        state.start_new_chat(ChatScope::AllMeetings);
        let real_id = open_id(&state).unwrap();
        let missing = "Chat thread does not exist";

        state.chats.active.as_mut().unwrap().meta.id = "missing-chat".into();
        state.start_rename_active_chat();
        state.chats.rename_input = TextEdit::new("Northwind sync");
        state.submit_rename_active_chat();
        assert_eq!(state.chats.error.as_deref(), Some(missing));
        assert_ne!(state.chats.error.as_deref(), Some(RENAME_FAILED));
        assert!(state.chats.renaming);

        state.cancel_rename_active_chat();
        assert!(!state.chats.renaming);
        assert_eq!(state.chats.error, None);

        state.start_rename_active_chat();
        state.chats.rename_input = TextEdit::new("Contoso sync");
        state.submit_rename_active_chat();
        assert_eq!(state.chats.error.as_deref(), Some(missing));
        assert!(state.chats.renaming);

        state.chats.active.as_mut().unwrap().meta.id = real_id.clone();
        state.submit_rename_active_chat();
        assert!(!state.chats.renaming);
        assert_eq!(state.chats.error, None);
        assert_eq!(
            state.chats.active.as_ref().unwrap().meta.title,
            "Contoso sync"
        );

        let lock = chat_bucket_lock(dir.path(), &real_id);
        let _ = std::fs::remove_file(&lock);
        std::fs::create_dir_all(&lock).unwrap();
        state.start_rename_active_chat();
        state.chats.rename_input = TextEdit::new("Fabrikam sync");
        state.submit_rename_active_chat();
        assert_eq!(state.chats.error.as_deref(), Some(RENAME_FAILED));
        std::fs::remove_dir(&lock).unwrap();

        ChatStore::new(dir.path().to_path_buf())
            .delete_thread(&real_id)
            .unwrap();
        assert!(state.reconcile_active_chat());
        settle_chat(&mut state);
        assert!(!state.chats.renaming);
        assert_eq!(state.chats.error, None);
        assert!(state.chats.active.is_none());
    }

    #[test]
    fn chat_scope_names_put_the_meeting_title_on_one_line() {
        use crate::ui::list::{TITLED_MEETING, assert_titles_on_one_line};
        assert_titles_on_one_line(
            &[
                "Meeting: Supplier catch up",
                "Meeting 12 Nov 2026, 09:00: Supplier catch up",
            ],
            |_| {},
            |s, _| {
                let p = theme::palette(true);
                let scope = scope_display(s, &ChatScope::Meeting(TITLED_MEETING.into()));
                col()
                    .child(scope_chip(scope, p))
                    .child(scope_picker_panel(s, &theme::kit(&p), p))
            },
        );
    }
}
