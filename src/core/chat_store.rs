//! Fixed 64-bucket persistent chat store, rebuildable index, and continuous legacy import.
use super::{
    DeviceSettings, Message, StateStore,
    store_io::{self, invalid},
    sync_state,
};
use meetings_domain::{
    PERSONAL_WORKSPACE_ID,
    chat::{ChatRole, ChatThread, MessageStatus, TitleSource},
    entity::Register,
    ids::{Id, NS_THREAD},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
};

pub const CHAT_BUCKETS: usize = 64;
pub const MAX_MESSAGE_BYTES: usize = 1024 * 1024;
const META_PREFIX: &str = "thread_meta:";
const MSG_PREFIX: &str = "msg:";
const INDEX_REL: &str = "local/chats-index.json";
const AUTO_TITLE_MAX: usize = 72;
const PREVIEW_MAX: usize = 140;

type BucketStore = BTreeMap<String, Value>;

/// Deterministic shard bucket in `0..64` for a chat thread id.
pub fn bucket_index(thread_id: &str) -> u8 {
    blake3::hash(thread_id.as_bytes()).as_bytes()[0] & 0x3f
}

/// Sync store path for the thread's fixed bucket (`chats/b-00.json`..`chats/b-3f.json`).
pub fn bucket_store(thread_id: &str) -> String {
    format!("chats/b-{:02x}.json", bucket_index(thread_id))
}

/// Deterministic `UUIDv5` thread id for continuous import of a legacy Ask store key.
pub fn legacy_thread_id(legacy_key: &str) -> String {
    Id::<ChatThread>::new_v5(&NS_THREAD, format!("legacy:{legacy_key}").as_bytes()).to_string()
}

/// Model, runner, and handoff provenance stamped on each chat message.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct MessageProvenance {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runner: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_reported: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_requested: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint_local: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(skip_serializing_if = "is_false")]
    pub fallback: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub context_meeting_ids: Vec<String>,
    #[serde(skip_serializing_if = "is_false")]
    pub context_capped: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handoff_from_msg_id: Option<String>,
}

fn is_false(v: &bool) -> bool {
    !*v
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChatCitation {
    pub meeting_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_ms: Option<u64>,
}

/// Persistent scope of a chat thread (wire-compatible with `meetings_domain::chat::ChatScope`).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum ChatScope {
    #[default]
    AllMeetings,
    Meeting(String),
    Project(String),
    Team(String),
    Organization(String),
    Person(String),
    None,
}

/// Flat depth-1 metadata register stored at `thread_meta:<thread_id>`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ChatThreadMeta {
    pub id: String,
    pub title: String,
    pub title_source: TitleSource,
    pub scope: ChatScope,
    pub pinned: bool,
    pub archived: bool,
    pub deleted: bool,
    pub local_locked: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub promoted_from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub forked_from_thread_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub forked_at_msg_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

impl Default for ChatThreadMeta {
    fn default() -> Self {
        Self {
            id: String::new(),
            title: "New chat".into(),
            title_source: TitleSource::Auto,
            scope: ChatScope::AllMeetings,
            pinned: false,
            archived: false,
            deleted: false,
            local_locked: false,
            promoted_from: None,
            forked_from_thread_id: None,
            forked_at_msg_id: None,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }
}

/// Flat depth-1 message register stored at `msg:<thread_id>:<msg_id>`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChatMessageRecord {
    pub thread_id: String,
    pub msg_id: String,
    pub role: ChatRole,
    pub text: String,
    pub status: MessageStatus,
    #[serde(default)]
    pub provenance: MessageProvenance,
    #[serde(default)]
    pub citations: Vec<ChatCitation>,
    pub created_at: String,
    pub device_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_order: Option<usize>,
}

#[derive(Clone, Debug, Default)]
pub struct AppendOptions {
    pub msg_id: Option<String>,
    pub lock_local: bool,
    /// The scope the caller prepared for. The append is refused if the chat now has another one.
    pub expected_scope: Option<ChatScope>,
}

pub const SCOPE_CHANGED: &str = "The scope of this chat was changed in another window or on another device. Check it, then send again.";

#[derive(Serialize, Deserialize)]
/// Complete hydrated chat thread with sorted messages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatThreadFull {
    pub meta: ChatThreadMeta,
    pub messages: Vec<ChatMessageRecord>,
}

/// Rebuildable directory entry stored in `local/chats-index.json` and hydrated into UI.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChatIndexEntry {
    pub id: String,
    pub title: String,
    pub scope: ChatScope,
    pub pinned: bool,
    pub archived: bool,
    pub local_locked: bool,
    pub updated_at: String,
    pub message_count: usize,
    pub preview: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
struct LocalIndexFile {
    version: u16,
    entries: Vec<ChatIndexEntry>,
}

/// Persistent multi-turn chat store backed by 64 sharded sync_state buckets.
#[derive(Clone, Debug)]
pub struct ChatStore {
    pub root: PathBuf,
    defer_index: bool,
}

fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && !id.contains(':') && !id.chars().any(char::is_control)
}

fn auto_title(question: &str) -> String {
    let clean: String = question.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = clean.chars();
    let head: String = chars.by_ref().take(AUTO_TITLE_MAX).collect();
    if chars.next().is_some() {
        format!("{}\u{2026}", head.trim_end())
    } else if head.is_empty() {
        "New chat".into()
    } else {
        head
    }
}

fn preview_text(text: &str) -> String {
    let clean: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = clean.chars();
    let head: String = chars.by_ref().take(PREVIEW_MAX).collect();
    if chars.next().is_some() {
        format!("{}\u{2026}", head.trim_end())
    } else {
        head
    }
}

fn decode<T: DeserializeOwned>(value: &Value) -> io::Result<Register<T>> {
    let reg: Register<T> = serde_json::from_value(value.clone())
        .map_err(|_| invalid("Chat record is unreadable; update Sidenote before editing it"))?;
    if reg.workspace_id != PERSONAL_WORKSPACE_ID {
        return Err(invalid("Chat record belongs to another workspace"));
    }
    Ok(reg)
}

fn validate_message_text(text: &str) -> io::Result<()> {
    if text.len() > MAX_MESSAGE_BYTES {
        return Err(invalid("Chat messages are limited to 1 MiB inline"));
    }
    Ok(())
}

fn same_message_content(a: &ChatMessageRecord, b: &ChatMessageRecord) -> bool {
    a.thread_id == b.thread_id
        && a.msg_id == b.msg_id
        && a.role == b.role
        && a.text == b.text
        && a.status == b.status
        && a.provenance == b.provenance
        && a.citations == b.citations
        && a.legacy_order == b.legacy_order
}

fn encode_register<T: Serialize>(data: T) -> io::Result<Value> {
    serde_json::to_value(Register::new(PERSONAL_WORKSPACE_ID, data))
        .map_err(|_| invalid("Could not encode chat register"))
}

/// Reads the persisted thread meta, or falls back to the synthesized legacy seed only when the
/// key is absent so unreadable, future-schema, and deleted records keep failing closed.
fn meta_or_legacy_seed(
    bucket: &BucketStore,
    meta_key: &str,
    legacy_seed: Option<&ChatThreadMeta>,
) -> io::Result<Register<ChatThreadMeta>> {
    match (bucket.get(meta_key), legacy_seed) {
        (Some(v), _) => decode(v),
        (None, Some(seed)) => Ok(Register::new(PERSONAL_WORKSPACE_ID, seed.clone())),
        (None, None) => Err(invalid("Chat thread does not exist")),
    }
}

fn convert_legacy_messages(
    thread_id: &str,
    legacy_key: &str,
    messages: &[Message],
) -> Vec<ChatMessageRecord> {
    messages
        .iter()
        .enumerate()
        .map(|(index, m)| {
            let seq = m.legacy_order.unwrap_or(index);
            let msg_id = m.id.clone().unwrap_or_else(|| {
                let hash =
                    blake3::hash(format!("{legacy_key}:{seq}:{}:{}", m.role, m.text).as_bytes())
                        .to_hex();
                format!("legacy-{}", &hash.as_str()[..16])
            });
            let fallback_at = chrono::DateTime::<chrono::Utc>::from_timestamp_millis(seq as i64)
                .unwrap_or_default()
                .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
            ChatMessageRecord {
                thread_id: thread_id.to_string(),
                msg_id,
                role: if m.role == "user" {
                    ChatRole::User
                } else {
                    ChatRole::Assistant
                },
                text: m.text.clone(),
                status: if m.stopped {
                    MessageStatus::Stopped
                } else {
                    MessageStatus::Complete
                },
                provenance: MessageProvenance {
                    runner: m.runner.clone(),
                    model_reported: m.model.clone(),
                    model_requested: m.requested_model.clone(),
                    endpoint_local: m.endpoint_local,
                    fallback: m.fallback,
                    ..Default::default()
                },
                citations: Vec::new(),
                created_at: m.at.clone().unwrap_or(fallback_at),
                device_id: "legacy".into(),
                legacy_order: Some(seq),
            }
        })
        .collect()
}

pub(super) fn cmp_rfc3339(a: &str, b: &str) -> std::cmp::Ordering {
    match (
        chrono::DateTime::parse_from_rfc3339(a),
        chrono::DateTime::parse_from_rfc3339(b),
    ) {
        (Ok(ta), Ok(tb)) => ta
            .with_timezone(&chrono::Utc)
            .cmp(&tb.with_timezone(&chrono::Utc)),
        _ => a.cmp(b),
    }
}

fn sort_messages(messages: &mut [ChatMessageRecord]) {
    messages.sort_by(|a, b| {
        cmp_rfc3339(&a.created_at, &b.created_at)
            .then_with(|| a.legacy_order.cmp(&b.legacy_order))
            .then_with(|| a.msg_id.cmp(&b.msg_id))
    });
}

/// Converts persistent chat messages into legacy `Message` values for Ask prompt rendering.
pub fn to_ask_messages(messages: &[ChatMessageRecord]) -> Vec<Message> {
    messages
        .iter()
        .filter(|m| matches!(m.role, ChatRole::User | ChatRole::Assistant))
        .map(|m| Message {
            role: if m.role == ChatRole::User {
                "user".into()
            } else {
                "assistant".into()
            },
            text: m.text.clone(),
            id: Some(m.msg_id.clone()),
            at: Some(m.created_at.clone()),
            legacy_order: None,
            runner: m.provenance.runner.clone(),
            model: m.provenance.model_reported.clone(),
            requested_model: m.provenance.model_requested.clone(),
            endpoint_local: m.provenance.endpoint_local,
            fallback: m.provenance.fallback,
            stopped: m.status == MessageStatus::Stopped,
        })
        .collect()
}

impl ChatStore {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            defer_index: false,
        }
    }

    /// Creates a store handle that skips synchronous 64-bucket index rebuilds on writes
    /// so UI handlers can delegate index rebuilding to the background refresh worker.
    pub fn new_deferred_index(root: PathBuf) -> Self {
        Self {
            root,
            defer_index: true,
        }
    }

    fn maybe_rebuild_index(&self) {
        if !self.defer_index {
            let _ = self.rebuild_index();
        }
    }

    fn device_id(&self) -> String {
        DeviceSettings::read_in(&self.root)
            .map(|d| d.id)
            .unwrap_or_else(|_| "local".into())
    }

    pub fn new_message_id(&self) -> io::Result<String> {
        sync_state::new_id(&self.root)
    }

    /// Creates a brand-new persistent chat thread in its deterministic shard bucket.
    pub fn create_thread(
        &self,
        scope: ChatScope,
        title: Option<&str>,
        local_locked: bool,
    ) -> io::Result<ChatThreadMeta> {
        let id = sync_state::new_id(&self.root)?;
        let now = now_iso();
        let (title, title_source) = match title.map(str::trim).filter(|t| !t.is_empty()) {
            Some(t) => (t.to_string(), TitleSource::User),
            None => ("New chat".into(), TitleSource::Auto),
        };
        let meta = ChatThreadMeta {
            id: id.clone(),
            title,
            title_source,
            scope,
            local_locked,
            created_at: now.clone(),
            updated_at: now,
            ..Default::default()
        };
        let store_name = bucket_store(&id);
        let key = format!("{META_PREFIX}{id}");
        sync_state::update_checked(&self.root, &store_name, |bucket: &mut BucketStore| {
            bucket.insert(key.clone(), encode_register(meta.clone())?);
            Ok(())
        })?;
        self.maybe_rebuild_index();
        Ok(meta)
    }

    /// Creates or loads a deterministic thread bridged from a legacy Ask key (`all`, meeting id, etc.).
    pub fn ensure_legacy_thread(
        &self,
        legacy_key: &str,
        scope: ChatScope,
        default_title: &str,
    ) -> io::Result<ChatThreadMeta> {
        let id = legacy_thread_id(legacy_key);
        if let Some(existing) = self.load_meta(&id)? {
            return Ok(existing);
        }
        let now = now_iso();
        let meta = ChatThreadMeta {
            id: id.clone(),
            title: default_title.trim().to_string(),
            title_source: TitleSource::Auto,
            scope,
            promoted_from: Some(legacy_key.to_string()),
            created_at: now.clone(),
            updated_at: now,
            ..Default::default()
        };
        let store_name = bucket_store(&id);
        let key = format!("{META_PREFIX}{id}");
        let mut stored = meta;
        sync_state::update_checked(&self.root, &store_name, |bucket: &mut BucketStore| {
            if let Some(raw) = bucket.get(&key) {
                stored = decode::<ChatThreadMeta>(raw)?.data;
            } else {
                bucket.insert(key.clone(), encode_register(stored.clone())?);
            }
            Ok(())
        })?;
        self.maybe_rebuild_index();
        Ok(stored)
    }

    /// Appends one message to an existing thread, auto-titling on the first user question.
    /// A busy bucket returns `WouldBlock` before the edit. Once the edit is staged,
    /// preserve publication errors because the message may already be durable.
    #[allow(clippy::too_many_arguments)]
    pub fn append_message(
        &self,
        thread_id: &str,
        role: ChatRole,
        text: String,
        status: MessageStatus,
        provenance: MessageProvenance,
        citations: Vec<ChatCitation>,
        options: AppendOptions,
    ) -> io::Result<ChatMessageRecord> {
        if !valid_id(thread_id) {
            return Err(invalid("Invalid chat thread id"));
        }
        validate_message_text(&text)?;
        let AppendOptions {
            msg_id,
            lock_local,
            expected_scope,
        } = options;
        let msg_id = match msg_id {
            Some(id) => {
                if !valid_id(&id) {
                    return Err(invalid("Invalid chat message id"));
                }
                id
            }
            None => sync_state::new_id(&self.root)?,
        };
        let device_id = self.device_id();
        let store_name = bucket_store(thread_id);
        let meta_key = format!("{META_PREFIX}{thread_id}");
        let msg_key = format!("{MSG_PREFIX}{thread_id}:{msg_id}");
        let legacy_seed = self.legacy_seed_if_meta_absent(thread_id)?;
        let mut saved = None;
        sync_state::update_checked(&self.root, &store_name, |bucket: &mut BucketStore| {
            let now = now_iso();
            let record = ChatMessageRecord {
                thread_id: thread_id.to_string(),
                msg_id: msg_id.clone(),
                role,
                text,
                status,
                provenance,
                citations,
                created_at: now.clone(),
                device_id,
                legacy_order: None,
            };
            let mut reg = meta_or_legacy_seed(bucket, &meta_key, legacy_seed.as_ref())?;
            if reg.data.deleted {
                return Err(invalid("Chat thread was deleted"));
            }
            if expected_scope.is_some_and(|scope| scope != reg.data.scope) {
                return Err(invalid(SCOPE_CHANGED));
            }
            let record = match bucket.get(&msg_key) {
                Some(raw) => {
                    let existing = decode::<ChatMessageRecord>(raw)?.data;
                    if !same_message_content(&existing, &record) {
                        return Err(invalid(
                            "Chat message id already exists with different content",
                        ));
                    }
                    existing
                }
                None => {
                    if role == ChatRole::User
                        && reg.data.title_source == TitleSource::Auto
                        && (reg.data.title == "New chat" || reg.data.title.trim().is_empty())
                    {
                        reg.data.title = auto_title(&record.text);
                    }
                    reg.data.updated_at = now.clone();
                    bucket.insert(msg_key.clone(), encode_register(record.clone())?);
                    record
                }
            };
            if lock_local && !reg.data.local_locked {
                reg.data.local_locked = true;
                reg.data.updated_at = now;
            }
            bucket.insert(meta_key.clone(), serde_json::to_value(&reg)?);
            saved = Some(record);
            Ok(())
        })
        .map_err(|error| {
            if cfg!(windows)
                && saved.is_none()
                && matches!(store_io::os_code(&error), Some(32 | 33))
            {
                io::Error::new(io::ErrorKind::WouldBlock, error)
            } else {
                error
            }
        })?;
        self.maybe_rebuild_index();
        saved.ok_or_else(|| invalid("Chat message append failed"))
    }

    fn update_meta(
        &self,
        thread_id: &str,
        change: impl FnOnce(&mut ChatThreadMeta) -> io::Result<()>,
    ) -> io::Result<ChatThreadMeta> {
        if !valid_id(thread_id) {
            return Err(invalid("Invalid chat thread id"));
        }
        let store_name = bucket_store(thread_id);
        let meta_key = format!("{META_PREFIX}{thread_id}");
        let mut updated = None;
        let legacy_seed = self.legacy_seed_if_meta_absent(thread_id)?;
        sync_state::update_checked(&self.root, &store_name, |bucket: &mut BucketStore| {
            let mut reg = meta_or_legacy_seed(bucket, &meta_key, legacy_seed.as_ref())?;
            change(&mut reg.data)?;
            reg.data.updated_at = now_iso();
            updated = Some(reg.data.clone());
            bucket.insert(meta_key.clone(), serde_json::to_value(&reg)?);
            Ok(())
        })?;
        self.maybe_rebuild_index();
        updated.ok_or_else(|| invalid("Chat thread update failed"))
    }

    pub fn rename_thread(&self, thread_id: &str, title: &str) -> io::Result<ChatThreadMeta> {
        let title = title.trim();
        if title.is_empty() {
            return Err(invalid("Enter a chat title"));
        }
        let title = title.to_string();
        self.update_meta(thread_id, move |m| {
            m.title = title;
            m.title_source = TitleSource::User;
            Ok(())
        })
    }

    pub fn set_pinned(&self, thread_id: &str, pinned: bool) -> io::Result<ChatThreadMeta> {
        self.update_meta(thread_id, |m| {
            m.pinned = pinned;
            Ok(())
        })
    }

    pub fn set_archived(&self, thread_id: &str, archived: bool) -> io::Result<ChatThreadMeta> {
        self.update_meta(thread_id, |m| {
            m.archived = archived;
            Ok(())
        })
    }

    /// Permanently locks a thread to local-only models once a local turn is sent.
    pub fn lock_local(&self, thread_id: &str) -> io::Result<ChatThreadMeta> {
        self.update_meta(thread_id, |m| {
            if m.deleted {
                return Err(invalid("Chat thread was deleted"));
            }
            m.local_locked = true;
            Ok(())
        })
    }

    pub fn delete_thread(&self, thread_id: &str) -> io::Result<ChatThreadMeta> {
        self.update_meta(thread_id, |m| {
            m.deleted = true;
            m.pinned = false;
            Ok(())
        })
    }

    /// Gives an empty chat the new scope in place, keeping its id and name. A chat with messages
    /// is forked instead, and `title` names only that fork.
    pub fn fork_on_scope_change(
        &self,
        source_thread_id: &str,
        new_scope: ChatScope,
        title: Option<&str>,
    ) -> io::Result<ChatThreadMeta> {
        match self.rescope_if_empty(source_thread_id, &new_scope)? {
            Some(meta) => Ok(meta),
            None => self.fork_thread(source_thread_id, new_scope, title),
        }
    }

    /// Changes the scope inside the checked update that also proves the chat has no messages.
    /// Messages share the bucket of their chat, and an unreadable one still counts. A chat
    /// bridged from a legacy Ask store is never empty here, because that store lives outside the
    /// bucket and keeps being imported. Returns `None`, with nothing changed, when it must fork.
    fn rescope_if_empty(
        &self,
        thread_id: &str,
        new_scope: &ChatScope,
    ) -> io::Result<Option<ChatThreadMeta>> {
        if !valid_id(thread_id) {
            return Ok(None);
        }
        let meta_key = format!("{META_PREFIX}{thread_id}");
        let msg_prefix = format!("{MSG_PREFIX}{thread_id}:");
        let mut updated = None;
        sync_state::update_checked(
            &self.root,
            &bucket_store(thread_id),
            |bucket: &mut BucketStore| {
                let Some(raw) = bucket.get(&meta_key) else {
                    return Ok(());
                };
                let mut reg = decode::<ChatThreadMeta>(raw)?;
                if reg.data.deleted
                    || reg.data.promoted_from.is_some()
                    || bucket.keys().any(|key| key.starts_with(&msg_prefix))
                {
                    return Ok(());
                }
                reg.data.scope = new_scope.clone();
                reg.data.updated_at = now_iso();
                bucket.insert(meta_key.clone(), serde_json::to_value(&reg)?);
                updated = Some(reg.data);
                Ok(())
            },
        )?;
        if updated.is_some() {
            self.maybe_rebuild_index();
        }
        Ok(updated)
    }

    /// Forks a new empty thread on scope change so broader-scope answers never leak into narrower scopes.
    pub fn fork_thread(
        &self,
        source_thread_id: &str,
        new_scope: ChatScope,
        title: Option<&str>,
    ) -> io::Result<ChatThreadMeta> {
        let source = self
            .load_thread(source_thread_id)?
            .ok_or_else(|| invalid("Source chat thread does not exist"))?;
        let last_msg_id = source.messages.last().map(|m| m.msg_id.clone());
        let id = sync_state::new_id(&self.root)?;
        let now = now_iso();
        let (title, title_source) = match title.map(str::trim).filter(|t| !t.is_empty()) {
            Some(t) => (t.to_string(), TitleSource::User),
            None if source.messages.is_empty() => {
                (source.meta.title.clone(), source.meta.title_source)
            }
            None => {
                let base = source.meta.title.trim_end_matches(" (fork)");
                (format!("{base} (fork)"), TitleSource::Auto)
            }
        };
        let meta = ChatThreadMeta {
            id: id.clone(),
            title,
            title_source,
            scope: new_scope,
            local_locked: source.meta.local_locked
                || crate::core::ask_scope::thread_started_local(&to_ask_messages(&source.messages)),
            forked_from_thread_id: Some(source.meta.id),
            forked_at_msg_id: last_msg_id,
            created_at: now.clone(),
            updated_at: now,
            ..Default::default()
        };
        let store_name = bucket_store(&id);
        let key = format!("{META_PREFIX}{id}");
        sync_state::update_checked(&self.root, &store_name, |bucket: &mut BucketStore| {
            bucket.insert(key.clone(), encode_register(meta.clone())?);
            Ok(())
        })?;
        self.maybe_rebuild_index();
        Ok(meta)
    }

    pub(super) fn restore_thread(
        &self,
        thread: ChatThreadFull,
    ) -> io::Result<Option<(usize, usize)>> {
        let id = &thread.meta.id;
        if !valid_id(id) {
            return Err(invalid("Invalid chat thread id"));
        }
        const BUDGET: usize = super::file_reads::JOURNAL_MAX as usize - 64 * 1024;
        const CHANGE_OVERHEAD: usize = 128;
        if let Some(legacy_key) = &thread.meta.promoted_from {
            super::persistence::checked_path(Path::new(""), legacy_key)?;
        }
        for msg in &thread.messages {
            if &msg.thread_id != id || !valid_id(&msg.msg_id) {
                return Err(invalid("Invalid chat message identity"));
            }
            let key_len = MSG_PREFIX.len() + id.len() + 1 + msg.msg_id.len();
            let size = serde_json::to_vec(&encode_register(msg)?)?.len() + key_len;
            if size + CHANGE_OVERHEAD > BUDGET {
                return Err(invalid("Chat message is too large to restore"));
            }
        }
        if thread.meta.deleted {
            return Ok(None);
        }
        let mut messages = thread.messages.into_iter().peekable();
        let mut totals = (0, 0);
        loop {
            let mut deleted = false;
            sync_state::update_checked_complete(
                &self.root,
                &bucket_store(id),
                |bucket: &mut BucketStore| {
                    let key = format!("{META_PREFIX}{id}");
                    let mut used = 0;
                    match bucket.get(&key) {
                        Some(raw) => {
                            let mut reg = decode::<ChatThreadMeta>(raw)?;
                            if reg.data.deleted {
                                deleted = true;
                                return Ok(());
                            }
                            if thread.meta.local_locked && !reg.data.local_locked {
                                reg.data.local_locked = true;
                                let meta = serde_json::to_value(&reg)?;
                                used =
                                    serde_json::to_vec(&meta)?.len() + key.len() + CHANGE_OVERHEAD;
                                bucket.insert(key, meta);
                            }
                        }
                        None => {
                            let meta = encode_register(&thread.meta)?;
                            used = serde_json::to_vec(&meta)?.len() + key.len() + CHANGE_OVERHEAD;
                            bucket.insert(key, meta);
                            totals.0 += 1;
                        }
                    }
                    while let Some(msg) = messages.peek() {
                        let key = format!("{MSG_PREFIX}{id}:{}", msg.msg_id);
                        if let std::collections::btree_map::Entry::Vacant(entry) = bucket.entry(key)
                        {
                            let value = encode_register(msg)?;
                            let size = serde_json::to_vec(&value)?.len()
                                + entry.key().len()
                                + CHANGE_OVERHEAD;
                            if used > 0 && used + size > BUDGET {
                                break;
                            }
                            entry.insert(value);
                            used += size;
                            totals.1 += 1;
                        }
                        messages.next();
                    }
                    Ok(())
                },
                |_| Ok(()),
            )?;
            if deleted {
                return Ok(None);
            }
            if messages.peek().is_none() {
                return Ok(Some(totals));
            }
        }
    }

    fn load_meta(&self, thread_id: &str) -> io::Result<Option<ChatThreadMeta>> {
        if !valid_id(thread_id) {
            return Ok(None);
        }
        let store_name = bucket_store(thread_id);
        let bucket: BucketStore = sync_state::load(&self.root, &store_name)?;
        let key = format!("{META_PREFIX}{thread_id}");
        match bucket.get(&key) {
            Some(v) => Ok(decode::<ChatThreadMeta>(v).ok().map(|r| r.data)),
            None => Ok(None),
        }
    }

    /// Builds the read-only thread for a nonempty legacy `all.json` that has no persisted chat meta.
    fn synthesize_legacy_all(&self, thread_id: &str) -> io::Result<Option<ChatThreadFull>> {
        if thread_id != legacy_thread_id(super::ALL_KEY) {
            return Ok(None);
        }
        let saved = StateStore::new(self.root.clone()).load(super::ALL_KEY)?;
        if saved.messages.is_empty() {
            return Ok(None);
        }
        let mut messages = convert_legacy_messages(thread_id, super::ALL_KEY, &saved.messages);
        sort_messages(&mut messages);
        let title = saved
            .messages
            .iter()
            .find(|m| m.role == "user")
            .map(|m| auto_title(&m.text))
            .unwrap_or_else(|| "All notes chat".into());
        let created_at = messages
            .first()
            .map(|m| m.created_at.clone())
            .unwrap_or_default();
        let updated_at = messages
            .last()
            .map(|m| m.created_at.clone())
            .unwrap_or_default();
        Ok(Some(ChatThreadFull {
            meta: ChatThreadMeta {
                id: thread_id.to_string(),
                title,
                title_source: TitleSource::Auto,
                scope: ChatScope::AllMeetings,
                promoted_from: Some(super::ALL_KEY.to_string()),
                created_at,
                updated_at,
                ..Default::default()
            },
            messages,
        }))
    }

    /// Meta to persist lazily when a mutation targets the synthesized legacy thread.
    fn legacy_all_seed(&self, thread_id: &str) -> io::Result<Option<ChatThreadMeta>> {
        Ok(self.synthesize_legacy_all(thread_id)?.map(|t| t.meta))
    }

    /// Seed for a mutation, read from the legacy `all.json` only when no chat meta key is
    /// persisted, so an unreadable or oversized legacy store never blocks an existing thread.
    fn legacy_seed_if_meta_absent(&self, thread_id: &str) -> io::Result<Option<ChatThreadMeta>> {
        let bucket: BucketStore = sync_state::load(&self.root, &bucket_store(thread_id))?;
        if bucket.contains_key(&format!("{META_PREFIX}{thread_id}")) {
            return Ok(None);
        }
        self.legacy_all_seed(thread_id)
    }

    /// Loads one thread and its messages, merging any continuous legacy messages if promoted.
    pub fn load_thread(&self, thread_id: &str) -> io::Result<Option<ChatThreadFull>> {
        if !valid_id(thread_id) {
            return Ok(None);
        }
        let store_name = bucket_store(thread_id);
        let bucket: BucketStore = sync_state::load(&self.root, &store_name)?;
        let meta_key = format!("{META_PREFIX}{thread_id}");
        let Some(raw_meta) = bucket.get(&meta_key) else {
            return self.synthesize_legacy_all(thread_id);
        };
        let Some(meta) = decode::<ChatThreadMeta>(raw_meta)
            .ok()
            .map(|r| r.data)
            .filter(|m| !m.deleted)
        else {
            return Ok(None);
        };
        let prefix = format!("{MSG_PREFIX}{thread_id}:");
        let mut messages = Vec::new();
        let mut seen_ids = BTreeSet::new();
        for (key, value) in &bucket {
            if key.starts_with(&prefix)
                && let Ok(reg) = decode::<ChatMessageRecord>(value)
            {
                seen_ids.insert(reg.data.msg_id.clone());
                messages.push(reg.data);
            }
        }
        if let Some(legacy_key) = &meta.promoted_from {
            let legacy_store = StateStore::new(self.root.clone());
            let saved = legacy_store.load(legacy_key)?;
            for rec in convert_legacy_messages(thread_id, legacy_key, &saved.messages) {
                if seen_ids.insert(rec.msg_id.clone()) {
                    messages.push(rec);
                }
            }
        }
        sort_messages(&mut messages);
        Ok(Some(ChatThreadFull { meta, messages }))
    }

    /// Scans sharded buckets and legacy `all.json`, rebuilding `local/chats-index.json` when changed.
    pub fn rebuild_index(&self) -> io::Result<Vec<ChatIndexEntry>> {
        let mut entries = Vec::new();
        let mut seen_legacy = BTreeSet::new();
        let legacy_all_id = legacy_thread_id(super::ALL_KEY);
        let mut has_raw_all_meta = false;
        for index in 0..CHAT_BUCKETS {
            let store_name = format!("chats/b-{index:02x}.json");
            let bucket: BucketStore = sync_state::load(&self.root, &store_name)?;
            if bucket.is_empty() {
                continue;
            }
            let mut metas: BTreeMap<String, ChatThreadMeta> = BTreeMap::new();
            let mut msgs: BTreeMap<String, Vec<ChatMessageRecord>> = BTreeMap::new();
            for (key, value) in &bucket {
                if let Some(id) = key.strip_prefix(META_PREFIX) {
                    if id == legacy_all_id {
                        has_raw_all_meta = true;
                    }
                    if let Ok(reg) = decode::<ChatThreadMeta>(value) {
                        if let Some(legacy) = &reg.data.promoted_from {
                            seen_legacy.insert(legacy.clone());
                        }
                        if !reg.data.deleted {
                            metas.insert(id.to_string(), reg.data);
                        }
                    }
                } else if let Some(rest) = key.strip_prefix(MSG_PREFIX)
                    && let Some((tid, _)) = rest.split_once(':')
                    && let Ok(reg) = decode::<ChatMessageRecord>(value)
                {
                    msgs.entry(tid.to_string()).or_default().push(reg.data);
                }
            }
            for (tid, meta) in metas {
                let mut thread_msgs = msgs.remove(&tid).unwrap_or_default();
                if let Some(legacy_key) = &meta.promoted_from {
                    let saved = StateStore::new(self.root.clone()).load(legacy_key)?;
                    let mut have: BTreeSet<_> =
                        thread_msgs.iter().map(|m| m.msg_id.clone()).collect();
                    for rec in convert_legacy_messages(&tid, legacy_key, &saved.messages) {
                        if have.insert(rec.msg_id.clone()) {
                            thread_msgs.push(rec);
                        }
                    }
                }
                sort_messages(&mut thread_msgs);
                let latest_msg_at =
                    thread_msgs
                        .last()
                        .map(|m| m.created_at.as_str())
                        .filter(|ts| {
                            cmp_rfc3339(ts, meta.updated_at.as_str()) == std::cmp::Ordering::Greater
                        });
                let updated_at = latest_msg_at
                    .unwrap_or(meta.updated_at.as_str())
                    .to_string();
                let preview = thread_msgs
                    .last()
                    .map(|m| preview_text(&m.text))
                    .unwrap_or_default();
                entries.push(ChatIndexEntry {
                    id: meta.id,
                    title: meta.title,
                    scope: meta.scope,
                    pinned: meta.pinned,
                    archived: meta.archived,
                    local_locked: meta.local_locked,
                    updated_at,
                    message_count: thread_msgs.len(),
                    preview,
                });
            }
        }
        if !has_raw_all_meta && !seen_legacy.contains(super::ALL_KEY) {
            let saved = StateStore::new(self.root.clone()).load(super::ALL_KEY)?;
            if !saved.messages.is_empty() {
                let tid = legacy_all_id;
                let mut legacy_msgs =
                    convert_legacy_messages(&tid, super::ALL_KEY, &saved.messages);
                sort_messages(&mut legacy_msgs);
                let title = saved
                    .messages
                    .iter()
                    .find(|m| m.role == "user")
                    .map(|m| auto_title(&m.text))
                    .unwrap_or_else(|| "All notes chat".into());
                let updated_at = legacy_msgs
                    .last()
                    .map(|m| m.created_at.clone())
                    .unwrap_or_default();
                let preview = legacy_msgs
                    .last()
                    .map(|m| preview_text(&m.text))
                    .unwrap_or_default();
                entries.push(ChatIndexEntry {
                    id: tid,
                    title,
                    scope: ChatScope::AllMeetings,
                    pinned: false,
                    archived: false,
                    local_locked: false,
                    updated_at,
                    message_count: legacy_msgs.len(),
                    preview,
                });
            }
        }
        entries.sort_by(|a, b| {
            b.pinned
                .cmp(&a.pinned)
                .then_with(|| cmp_rfc3339(&b.updated_at, &a.updated_at))
                .then_with(|| a.id.cmp(&b.id))
        });
        let index_path = self.root.join(INDEX_REL);
        let next = LocalIndexFile {
            version: 1,
            entries: entries.clone(),
        };
        let unchanged = store_io::read::<LocalIndexFile>(&index_path).is_ok_and(|cur| cur == next);
        if !unchanged {
            let _ = store_io::write(&index_path, &next);
        }
        Ok(entries)
    }

    /// Lists persistent chat threads, rebuilding the local index cache when absent.
    pub fn list_threads(&self) -> io::Result<Vec<ChatIndexEntry>> {
        self.rebuild_index()
    }

    /// Reads the cached local index without scanning buckets if present, else rebuilds it.
    pub fn list_cached_or_rebuild(&self) -> io::Result<Vec<ChatIndexEntry>> {
        let path = self.root.join(INDEX_REL);
        if let Ok(cached) = store_io::read::<LocalIndexFile>(&path)
            && cached.version == 1
        {
            return Ok(cached.entries);
        }
        self.rebuild_index()
    }

    /// Helper for UI refresh workers: reads index safely for a state directory.
    pub fn load_index(root: &Path) -> io::Result<Vec<ChatIndexEntry>> {
        Self::new(root.to_path_buf()).list_threads()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{
        fs,
        sync::{Arc, Barrier},
        thread,
    };

    fn test_store() -> (tempfile::TempDir, ChatStore) {
        let dir = tempfile::tempdir().unwrap();
        let dev = DeviceSettings {
            id: "a".repeat(32),
            ..Default::default()
        };
        fs::write(
            dir.path().join("device.json"),
            serde_json::to_vec(&dev).unwrap(),
        )
        .unwrap();
        let store = ChatStore::new(dir.path().to_path_buf());
        (dir, store)
    }

    #[test]
    fn fixed_64_bucket_names_are_valid_flat_stores_and_out_of_range_rejected() {
        for i in 0..CHAT_BUCKETS {
            let name = format!("chats/b-{i:02x}.json");
            assert!(sync_state::flat_store(&name), "{name}");
        }
        for bad in [
            "chats/b-40.json",
            "chats/b-ff.json",
            "chats/b-0.json",
            "chats/x.json",
        ] {
            assert!(!sync_state::flat_store(bad), "{bad}");
        }
    }

    #[test]
    fn endpoint_locality_survives_legacy_and_chat_ask_history_conversion() {
        let legacy: Message = serde_json::from_str(
            r#"{"role":"assistant","text":"local answer","requested_model":"llama3.2","endpoint_local":true}"#,
        )
        .unwrap();
        let converted = convert_legacy_messages("t", super::super::ALL_KEY, &[legacy]);
        assert_eq!(
            serde_json::to_value(&converted[0].provenance).unwrap()["endpoint_local"],
            json!(true)
        );
        let ask = to_ask_messages(&converted);
        assert_eq!(
            serde_json::to_value(&ask[0]).unwrap()["endpoint_local"],
            json!(true)
        );

        let provenance: MessageProvenance =
            serde_json::from_str(r#"{"model_requested":"ollama/llama3.2","endpoint_local":false}"#)
                .unwrap();
        let record = ChatMessageRecord {
            thread_id: "t".into(),
            msg_id: "m".into(),
            role: ChatRole::Assistant,
            text: "cloud answer".into(),
            status: MessageStatus::Complete,
            provenance,
            citations: Vec::new(),
            created_at: "2026-01-01T00:00:00Z".into(),
            device_id: "test".into(),
            legacy_order: None,
        };
        let ask = to_ask_messages(&[record]);
        assert_eq!(
            serde_json::to_value(&ask[0]).unwrap()["endpoint_local"],
            json!(false)
        );
    }

    #[test]
    fn scope_fork_locks_a_thread_with_a_local_endpoint_reply() {
        let (_dir, store) = test_store();
        let source = store
            .create_thread(ChatScope::Project("project".into()), None, false)
            .unwrap();
        store
            .append_message(
                &source.id,
                ChatRole::Assistant,
                "local answer".into(),
                MessageStatus::Complete,
                MessageProvenance {
                    model_requested: Some("llama3.2".into()),
                    endpoint_local: Some(true),
                    ..Default::default()
                },
                Vec::new(),
                AppendOptions::default(),
            )
            .unwrap();
        let fork = store
            .fork_on_scope_change(&source.id, ChatScope::Meeting("1-1".into()), None)
            .unwrap();
        assert!(fork.local_locked);
    }

    #[test]
    fn changing_scope_again_never_piles_up_fork_names() {
        let (_dir, store) = test_store();
        let scope = |id: &str| ChatScope::Meeting(id.into());
        let ask = |id: &str| {
            store
                .append_message(
                    id,
                    ChatRole::User,
                    "When do we launch?".into(),
                    MessageStatus::Complete,
                    MessageProvenance::default(),
                    Vec::new(),
                    AppendOptions::default(),
                )
                .unwrap();
        };
        let empty = store
            .create_thread(ChatScope::AllMeetings, None, false)
            .unwrap();
        let first = store
            .fork_on_scope_change(&empty.id, scope("1-1"), None)
            .unwrap();
        let second = store
            .fork_on_scope_change(&first.id, scope("2-1"), None)
            .unwrap();
        assert_eq!(first.id, empty.id);
        assert_eq!(second.id, empty.id);
        assert_eq!(first.title, "New chat");
        assert_eq!(second.title, "New chat");

        ask(&second.id);
        let third = store
            .fork_on_scope_change(&second.id, scope("3-1"), None)
            .unwrap();
        assert_eq!(third.title, "When do we launch? (fork)");
        ask(&third.id);
        let fourth = store
            .fork_on_scope_change(&third.id, scope("4-1"), None)
            .unwrap();
        assert_eq!(fourth.title, "When do we launch? (fork)");

        let empty = store
            .create_thread(ChatScope::AllMeetings, None, false)
            .unwrap();
        store.rename_thread(&empty.id, "New chat").unwrap();
        let named = store
            .fork_on_scope_change(&empty.id, scope("5-1"), None)
            .unwrap();
        ask(&named.id);
        let named = store.load_thread(&named.id).unwrap().unwrap();
        assert_eq!(named.meta.title, "New chat", "a chosen name is kept");
    }

    #[test]
    fn an_empty_chat_changes_scope_in_place_until_it_has_a_message() {
        let (dir, store) = test_store();
        let chat = store
            .create_thread(ChatScope::AllMeetings, Some("Launch plan"), true)
            .unwrap();
        store.set_pinned(&chat.id, true).unwrap();
        for scope in [
            ChatScope::Project("proj-1".into()),
            ChatScope::Meeting("1-1".into()),
            ChatScope::Meeting("2-1".into()),
        ] {
            let changed = store
                .fork_on_scope_change(&chat.id, scope.clone(), None)
                .unwrap();
            assert_eq!(changed.id, chat.id);
            let saved = store.load_thread(&chat.id).unwrap().unwrap().meta;
            assert_eq!(saved, changed);
            assert_eq!(saved.scope, scope);
            assert_eq!(saved.title, "Launch plan");
            assert_eq!(saved.title_source, TitleSource::User);
            assert!(saved.pinned && saved.local_locked);
            assert_eq!(saved.created_at, chat.created_at);
            assert_eq!(saved.forked_from_thread_id, None);
            let listed = store.list_cached_or_rebuild().unwrap();
            assert_eq!(listed.len(), 1);
            assert_eq!(listed[0].scope, scope);
        }

        ChatStore::new(dir.path().to_path_buf())
            .append_message(
                &chat.id,
                ChatRole::User,
                "Asked in another window".into(),
                MessageStatus::Complete,
                MessageProvenance::default(),
                Vec::new(),
                AppendOptions::default(),
            )
            .unwrap();
        assert_eq!(
            store
                .rescope_if_empty(&chat.id, &ChatScope::AllMeetings)
                .unwrap(),
            None
        );
        let fork = store
            .fork_on_scope_change(&chat.id, ChatScope::AllMeetings, None)
            .unwrap();
        assert_ne!(fork.id, chat.id);
        assert_eq!(
            fork.forked_from_thread_id.as_deref(),
            Some(chat.id.as_str())
        );
        let source = store.load_thread(&chat.id).unwrap().unwrap();
        assert_eq!(source.meta.scope, ChatScope::Meeting("2-1".into()));
        assert_eq!(source.messages.len(), 1);
        assert_eq!(store.list_threads().unwrap().len(), 2);
    }

    #[test]
    fn a_chat_bridged_from_a_legacy_store_or_deleted_never_changes_scope_in_place() {
        let (_dir, store) = test_store();
        let bridged = store
            .ensure_legacy_thread(
                crate::core::ALL_KEY,
                ChatScope::AllMeetings,
                "All notes chat",
            )
            .unwrap();
        let fork = store
            .fork_on_scope_change(&bridged.id, ChatScope::Meeting("1-1".into()), None)
            .unwrap();
        assert_ne!(fork.id, bridged.id);
        let kept = store.load_thread(&bridged.id).unwrap().unwrap();
        assert_eq!(kept.meta.scope, ChatScope::AllMeetings);

        store.delete_thread(&fork.id).unwrap();
        assert!(
            store
                .fork_on_scope_change(&fork.id, ChatScope::AllMeetings, None)
                .is_err()
        );
    }

    #[test]
    fn thread_crud_auto_title_pin_fork_and_index_rebuild() {
        let (dir, store) = test_store();
        let thread = store
            .create_thread(ChatScope::Project("proj-1".into()), None, true)
            .unwrap();
        assert_eq!(thread.title, "New chat");
        assert!(thread.local_locked);

        let m1 = store
            .append_message(
                &thread.id,
                ChatRole::User,
                "What did we decide about Q4 milestones?".into(),
                MessageStatus::Complete,
                MessageProvenance::default(),
                Vec::new(),
                AppendOptions::default(),
            )
            .unwrap();
        let _m2 = store
            .append_message(
                &thread.id,
                ChatRole::Assistant,
                "We locked the December launch date.".into(),
                MessageStatus::Complete,
                MessageProvenance {
                    runner: Some("Claude".into()),
                    model_reported: Some("claude-sonnet-5-5".into()),
                    ..Default::default()
                },
                vec![ChatCitation {
                    meeting_id: "1-1".into(),
                    at_ms: Some(12_000),
                }],
                AppendOptions::default(),
            )
            .unwrap();

        let full = store.load_thread(&thread.id).unwrap().unwrap();
        assert_eq!(full.meta.title, "What did we decide about Q4 milestones?");
        assert_eq!(full.messages.len(), 2);
        assert_eq!(full.messages[0].msg_id, m1.msg_id);
        assert_eq!(to_ask_messages(&full.messages).len(), 2);

        store.rename_thread(&thread.id, "Q4 Planning").unwrap();
        store.set_pinned(&thread.id, true).unwrap();

        let forked = store
            .fork_on_scope_change(&thread.id, ChatScope::Meeting("1-1".into()), None)
            .unwrap();
        assert_eq!(
            forked.forked_from_thread_id.as_deref(),
            Some(thread.id.as_str())
        );
        assert!(forked.forked_at_msg_id.is_some());
        assert!(forked.local_locked);
        let forked_full = store.load_thread(&forked.id).unwrap().unwrap();
        assert!(forked_full.messages.is_empty());

        let index_path = dir.path().join(INDEX_REL);
        assert!(index_path.is_file());
        fs::remove_file(&index_path).unwrap();
        let listed = store.list_cached_or_rebuild().unwrap();
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].id, thread.id);
        assert!(listed[0].pinned);
        assert_eq!(listed[0].title, "Q4 Planning");

        store.delete_thread(&forked.id).unwrap();
        assert!(store.load_thread(&forked.id).unwrap().is_none());
        assert_eq!(store.list_threads().unwrap().len(), 1);
    }

    #[test]
    fn oversize_message_is_rejected() {
        let (_dir, store) = test_store();
        let thread = store
            .create_thread(ChatScope::AllMeetings, None, false)
            .unwrap();
        let err = store
            .append_message(
                &thread.id,
                ChatRole::User,
                "x".repeat(MAX_MESSAGE_BYTES + 1),
                MessageStatus::Complete,
                MessageProvenance::default(),
                Vec::new(),
                AppendOptions::default(),
            )
            .unwrap_err();
        assert!(err.to_string().contains("1 MiB"));
    }

    #[test]
    fn continuous_legacy_import_is_deterministic_and_picks_up_peer_appends() {
        let (dir, store) = test_store();
        let legacy = StateStore::new(dir.path().to_path_buf());
        legacy
            .append_message(
                super::super::ALL_KEY,
                Message {
                    role: "user".into(),
                    text: "Legacy question 1".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        let listed = store.list_threads().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, legacy_thread_id(super::super::ALL_KEY));
        assert_eq!(listed[0].message_count, 1);
        let direct = store.load_thread(&listed[0].id).unwrap().unwrap();
        assert_eq!(direct.messages.len(), 1);
        assert_eq!(direct.messages[0].text, "Legacy question 1");

        let bridged = store
            .ensure_legacy_thread(super::super::ALL_KEY, ChatScope::AllMeetings, "All notes")
            .unwrap();
        legacy
            .append_message(
                super::super::ALL_KEY,
                Message {
                    role: "assistant".into(),
                    text: "Peer reply from older app".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        let full = store.load_thread(&bridged.id).unwrap().unwrap();
        assert_eq!(full.messages.len(), 2);
        assert_eq!(full.messages[1].text, "Peer reply from older app");

        let index_after_peer = store.list_threads().unwrap();
        assert!(index_after_peer[0].updated_at >= full.messages[1].created_at);

        store.delete_thread(&bridged.id).unwrap();
        assert!(store.list_threads().unwrap().is_empty());
        assert!(store.load_thread(&bridged.id).unwrap().is_none());

        let many: Vec<Message> = (0..75)
            .map(|i| Message {
                role: if i % 2 == 0 { "user" } else { "assistant" }.into(),
                text: format!("msg-{i}"),
                id: Some(format!("id-{:03}", 100 - i)),
                at: (i < 10).then(|| "2026-01-01T00:00:00Z".into()),
                legacy_order: Some(i),
                ..Default::default()
            })
            .collect();
        let mut converted = convert_legacy_messages("t-ord", "all", &many);
        sort_messages(&mut converted);
        for (i, rec) in converted.iter().enumerate() {
            assert_eq!(
                rec.text,
                format!("msg-{}", if i < 65 { i + 10 } else { i - 65 })
            );
        }
    }

    fn legacy_only_store() -> (tempfile::TempDir, ChatStore, String) {
        let (dir, store) = test_store();
        StateStore::new(dir.path().to_path_buf())
            .append_message(
                super::super::ALL_KEY,
                Message {
                    role: "user".into(),
                    text: "Legacy question".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        let id = legacy_thread_id(super::super::ALL_KEY);
        (dir, store, id)
    }

    fn persisted_meta_exists(store: &ChatStore, id: &str) -> bool {
        store.load_meta(id).unwrap().is_some()
    }

    #[test]
    fn synthesized_legacy_thread_accepts_mutations_and_persists_lazily() {
        let (_dir, store, id) = legacy_only_store();
        store.list_threads().unwrap();
        assert!(
            !persisted_meta_exists(&store, &id),
            "listing stays read-only"
        );

        let appended = store
            .append_message(
                &id,
                ChatRole::Assistant,
                "Reply".into(),
                MessageStatus::Complete,
                MessageProvenance::default(),
                Vec::new(),
                AppendOptions::default(),
            )
            .unwrap();
        assert!(persisted_meta_exists(&store, &id));
        let full = store.load_thread(&id).unwrap().unwrap();
        assert_eq!(full.messages.len(), 2);
        assert!(full.messages.iter().any(|m| m.msg_id == appended.msg_id));
        assert_eq!(store.list_threads().unwrap().len(), 1);
    }

    #[test]
    fn synthesized_legacy_thread_supports_rename_pin_archive_and_delete() {
        for op in 0..4 {
            let (_dir, store, id) = legacy_only_store();
            match op {
                0 => assert_eq!(
                    store.rename_thread(&id, "Renamed").unwrap().title,
                    "Renamed"
                ),
                1 => assert!(store.set_pinned(&id, true).unwrap().pinned),
                2 => assert!(store.set_archived(&id, true).unwrap().archived),
                _ => {
                    assert!(store.delete_thread(&id).unwrap().deleted);
                    assert!(store.load_thread(&id).unwrap().is_none());
                    assert!(store.list_threads().unwrap().is_empty());
                    let err = store
                        .append_message(
                            &id,
                            ChatRole::User,
                            "again".into(),
                            MessageStatus::Complete,
                            MessageProvenance::default(),
                            Vec::new(),
                            AppendOptions::default(),
                        )
                        .unwrap_err();
                    assert!(err.to_string().contains("deleted"));
                }
            }
            assert!(persisted_meta_exists(&store, &id));
        }
    }

    /// Pushes the legacy `all.json` store past the byte limit so any read of it fails.
    fn oversize_legacy_all(root: &std::path::Path) {
        let file = fs::File::create(root.join("all.json")).unwrap();
        file.set_len(crate::core::file_reads::STORE_MAX + 1)
            .unwrap();
    }

    #[test]
    fn persisted_legacy_thread_mutates_when_legacy_store_is_unreadable() {
        let (dir, store, id) = legacy_only_store();
        store.set_pinned(&id, true).unwrap();
        oversize_legacy_all(dir.path());
        assert!(
            StateStore::new(dir.path().to_path_buf())
                .load(super::super::ALL_KEY)
                .is_err(),
            "the legacy store must be unreadable for this test to mean anything"
        );
        assert_eq!(
            store.rename_thread(&id, "Renamed").unwrap().title,
            "Renamed"
        );
        assert!(store.set_archived(&id, true).unwrap().archived);
        store
            .append_message(
                &id,
                ChatRole::Assistant,
                "Reply".into(),
                MessageStatus::Complete,
                MessageProvenance::default(),
                Vec::new(),
                AppendOptions::default(),
            )
            .unwrap();
        assert!(store.delete_thread(&id).unwrap().deleted);
        let err = store
            .append_message(
                &id,
                ChatRole::User,
                "again".into(),
                MessageStatus::Complete,
                MessageProvenance::default(),
                Vec::new(),
                AppendOptions::default(),
            )
            .unwrap_err();
        assert!(err.to_string().contains("deleted"));
    }

    #[test]
    fn mutating_without_legacy_history_still_fails() {
        let (_dir, store) = test_store();
        let id = legacy_thread_id(super::super::ALL_KEY);
        let err = store.set_pinned(&id, true).unwrap_err();
        assert!(err.to_string().contains("does not exist"));
        assert!(!persisted_meta_exists(&store, &id));
    }

    #[test]
    fn future_schema_register_quarantines_without_hiding_or_blocking_valid_threads() {
        let (_dir, store) = test_store();
        let valid = store
            .create_thread(ChatScope::AllMeetings, Some("Healthy"), false)
            .unwrap();
        let b = bucket_store(&valid.id);
        let future = json!({
            "schema_version": 2,
            "workspace_id": PERSONAL_WORKSPACE_ID,
            "id": "future-1",
            "title": "Future"
        });
        let peer_dev = DeviceSettings {
            id: "b".repeat(32),
            ..Default::default()
        };
        crate::core::graph_version::record(&store.root, &peer_dev).unwrap();
        let peer_dir = store
            .root
            .join("state")
            .join(&peer_dev.id)
            .join(blake3::hash(b.as_bytes()).to_hex().to_string());
        fs::create_dir_all(&peer_dir).unwrap();
        #[derive(Serialize)]
        struct TestChange {
            key: Vec<String>,
            at: u64,
            value: Option<Value>,
        }
        let changes = vec![TestChange {
            key: vec!["thread_meta:future-1".into()],
            at: 100,
            value: Some(future),
        }];
        let sources: Vec<String> = Vec::new();
        let checksum = blake3::hash(
            &serde_json::to_vec(&(2u32, "b".repeat(32), "c".repeat(32), &b, &changes, &sources))
                .unwrap(),
        )
        .to_hex()
        .to_string();
        let journal = json!({
            "version": 2,
            "device": "b".repeat(32),
            "id": "c".repeat(32),
            "store": b,
            "changes": changes,
            "sources": sources,
            "checksum": checksum,
        });
        fs::write(
            peer_dir.join(format!("{}.json", "c".repeat(32))),
            serde_json::to_vec(&journal).unwrap(),
        )
        .unwrap();

        let bucket_before: BucketStore = sync_state::load(&store.root, &b).unwrap();
        assert_eq!(
            bucket_before["thread_meta:future-1"]["schema_version"],
            json!(2)
        );

        let listed = store.list_threads().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, valid.id);

        store.rename_thread(&valid.id, "Still editable").unwrap();
        let after = store.load_thread(&valid.id).unwrap().unwrap();
        assert_eq!(after.meta.title, "Still editable");
        let bucket_after: BucketStore = sync_state::load(&store.root, &b).unwrap();
        assert_eq!(
            bucket_after["thread_meta:future-1"]["schema_version"],
            json!(2)
        );
    }

    #[test]
    fn busy_bucket_defers_the_entire_append_until_the_writer_releases_it() {
        let (_dir, store) = test_store();
        let thread = store
            .create_thread(ChatScope::AllMeetings, None, false)
            .unwrap();
        let append = || {
            store.append_message(
                &thread.id,
                ChatRole::User,
                "First question".into(),
                MessageStatus::Complete,
                MessageProvenance::default(),
                Vec::new(),
                AppendOptions {
                    msg_id: Some("retry-after-lock".into()),
                    lock_local: true,
                    ..Default::default()
                },
            )
        };
        let stores = BTreeSet::from([bucket_store(&thread.id)]);
        let held = sync_state::settle_locks(&store.root, &stores).unwrap();
        let error = append().unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        #[cfg(windows)]
        assert!(matches!(store_io::os_code(&error), Some(32 | 33)));
        let before = store.load_thread(&thread.id).unwrap().unwrap();
        assert_eq!(before.meta, thread);
        assert!(before.messages.is_empty());
        drop(held);

        let saved = append().unwrap();
        let after = store.load_thread(&thread.id).unwrap().unwrap();
        assert_eq!(after.messages, [saved]);
        assert!(after.meta.local_locked);
        assert_eq!(after.meta.title, "First question");
    }

    fn concurrent_appends(
        root: std::path::PathBuf,
        thread_id: String,
        jobs: Vec<(String, String)>,
    ) -> Vec<io::Result<ChatMessageRecord>> {
        let barrier = Arc::new(Barrier::new(jobs.len()));
        let handles: Vec<_> = jobs
            .into_iter()
            .enumerate()
            .map(|(worker, (msg_id, text))| {
                let root = root.clone();
                let thread_id = thread_id.clone();
                let barrier = Arc::clone(&barrier);
                thread::spawn(move || {
                    let store = ChatStore::new_deferred_index(root);
                    barrier.wait();
                    let mut attempt = 0;
                    loop {
                        attempt += 1;
                        match store.append_message(
                            &thread_id,
                            ChatRole::User,
                            text.clone(),
                            MessageStatus::Complete,
                            MessageProvenance::default(),
                            Vec::new(),
                            AppendOptions {
                                msg_id: Some(msg_id.clone()),
                                ..Default::default()
                            },
                        ) {
                            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                                assert!(
                                    attempt < 500,
                                    "append {msg_id} busy after 500 attempts: {err}"
                                );
                                thread::sleep(std::time::Duration::from_millis(
                                    5 + worker as u64 % 16,
                                ));
                            }
                            result => return result,
                        }
                    }
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    }

    #[test]
    fn concurrent_caller_supplied_appends_persist_once_and_keep_meta_consistent() {
        let (_dir, store) = test_store();
        let thread = store
            .create_thread(ChatScope::AllMeetings, None, false)
            .unwrap();
        let jobs = (0..8)
            .map(|i| (format!("distinct-{i}"), format!("distinct message {i}")))
            .collect();
        let results = concurrent_appends(store.root.clone(), thread.id.clone(), jobs);
        for result in results {
            result.unwrap();
        }

        let full = store.load_thread(&thread.id).unwrap().unwrap();
        assert_eq!(full.messages.len(), 8);
        let ids: BTreeSet<_> = full.messages.iter().map(|m| m.msg_id.as_str()).collect();
        assert_eq!(ids.len(), 8);
        let listed = store.list_threads().unwrap();
        let entry = listed.iter().find(|e| e.id == thread.id).unwrap();
        assert_eq!(entry.message_count, 8);
        assert_eq!(entry.updated_at, full.meta.updated_at);
    }

    #[test]
    fn concurrent_retries_of_one_caller_id_store_one_message() {
        let (_dir, store) = test_store();
        let thread = store
            .create_thread(ChatScope::AllMeetings, None, false)
            .unwrap();
        let jobs = vec![("retry-id".to_string(), "same retry".to_string()); 8];
        let results = concurrent_appends(store.root.clone(), thread.id.clone(), jobs);
        let full = store.load_thread(&thread.id).unwrap().unwrap();
        assert_eq!(full.messages.len(), 1);
        assert_eq!(results.len(), 8);
        for result in results {
            let record = result.unwrap();
            assert_eq!(record.msg_id, "retry-id");
            assert_eq!(record, full.messages[0]);
        }
        assert_eq!(full.messages[0].msg_id, "retry-id");
        assert_eq!(full.messages[0].text, "same retry");
    }

    #[test]
    fn append_locks_local_atomically_and_failed_validation_persists_neither_half() {
        let (_dir, store) = test_store();
        let locked = store
            .create_thread(ChatScope::AllMeetings, None, false)
            .unwrap();
        store
            .append_message(
                &locked.id,
                ChatRole::User,
                "local question".into(),
                MessageStatus::Complete,
                MessageProvenance::default(),
                Vec::new(),
                AppendOptions {
                    lock_local: true,
                    ..Default::default()
                },
            )
            .unwrap();
        let full = store.load_thread(&locked.id).unwrap().unwrap();
        assert!(full.meta.local_locked);
        assert_eq!(full.messages.len(), 1);

        let invalid_thread = store
            .create_thread(ChatScope::AllMeetings, None, false)
            .unwrap();
        let err = store
            .append_message(
                &invalid_thread.id,
                ChatRole::User,
                "x".repeat(MAX_MESSAGE_BYTES + 1),
                MessageStatus::Complete,
                MessageProvenance::default(),
                Vec::new(),
                AppendOptions {
                    msg_id: Some("oversize".into()),
                    lock_local: true,
                    ..Default::default()
                },
            )
            .unwrap_err();
        assert!(err.to_string().contains("1 MiB"));
        let full = store.load_thread(&invalid_thread.id).unwrap().unwrap();
        assert!(!full.meta.local_locked);
        assert!(full.messages.is_empty());
    }

    #[test]
    fn a_question_prepared_for_another_scope_is_not_saved() {
        let (_dir, store) = test_store();
        let chat = store
            .create_thread(ChatScope::AllMeetings, None, false)
            .unwrap();
        let scope = ChatScope::Meeting("1-1".into());
        store
            .fork_on_scope_change(&chat.id, scope.clone(), None)
            .unwrap();
        let ask = |expected: ChatScope| {
            store.append_message(
                &chat.id,
                ChatRole::User,
                "What was decided?".into(),
                MessageStatus::Complete,
                MessageProvenance::default(),
                Vec::new(),
                AppendOptions {
                    lock_local: true,
                    expected_scope: Some(expected),
                    ..Default::default()
                },
            )
        };

        let error = ask(ChatScope::AllMeetings).unwrap_err();
        assert_eq!(error.to_string(), SCOPE_CHANGED);
        let kept = store.load_thread(&chat.id).unwrap().unwrap();
        assert!(kept.messages.is_empty());
        assert!(!kept.meta.local_locked);
        assert_eq!(kept.meta.title, "New chat");

        ask(scope).unwrap();
        let saved = store.load_thread(&chat.id).unwrap().unwrap();
        assert_eq!(saved.messages.len(), 1);
    }

    #[test]
    fn caller_id_retry_is_idempotent_and_conflicting_content_errors() {
        let (_dir, store) = test_store();
        let thread = store
            .create_thread(ChatScope::AllMeetings, None, false)
            .unwrap();
        let options = || AppendOptions {
            msg_id: Some("reply-1".into()),
            ..Default::default()
        };
        let first = store
            .append_message(
                &thread.id,
                ChatRole::Assistant,
                "saved reply".into(),
                MessageStatus::Complete,
                MessageProvenance::default(),
                Vec::new(),
                options(),
            )
            .unwrap();
        let retry = store
            .append_message(
                &thread.id,
                ChatRole::Assistant,
                "saved reply".into(),
                MessageStatus::Complete,
                MessageProvenance::default(),
                Vec::new(),
                options(),
            )
            .unwrap();
        assert_eq!(retry, first);
        assert_eq!(
            store
                .load_thread(&thread.id)
                .unwrap()
                .unwrap()
                .messages
                .len(),
            1
        );

        let err = store
            .append_message(
                &thread.id,
                ChatRole::Assistant,
                "different reply".into(),
                MessageStatus::Complete,
                MessageProvenance::default(),
                Vec::new(),
                options(),
            )
            .unwrap_err();
        assert!(err.to_string().contains("already exists"));
        assert_eq!(
            store
                .load_thread(&thread.id)
                .unwrap()
                .unwrap()
                .messages
                .len(),
            1
        );
    }
}
