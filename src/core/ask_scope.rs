//! Fail-closed Ask scope types, isolated runner views, and local-model failover policy.
#[path = "ask_scope_builder.rs"]
mod builder;
#[cfg(test)]
#[path = "ask_scope_tests.rs"]
mod builder_tests;
#[path = "ask_scope_resolve.rs"]
mod resolve;
#[cfg(test)]
#[path = "ask_scope_resolve_tests.rs"]
mod resolve_tests;
pub use builder::*;
pub use resolve::*;

use super::{Message, Runner, provider, runners};
use meetings_domain::chat::ChatScope;
use std::{fmt, path::Path};

const LOCAL_PREFIXES: &[&str] = &[
    "ollama/",
    "lmstudio/",
    "lm-studio/",
    "local/",
    "llamacpp/",
    "llama.cpp/",
    "llamafile/",
    "localhost/",
    "127.0.0.1/",
];
const LOCAL_FALLBACK_REFUSED: &str =
    "This thread uses a local model. Confirm before switching to a cloud runner.";

/// Explicit Ask scope. Empty, deleted, unresolved, or cross-workspace targets fail closed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AskScope {
    AllMeetings,
    Meeting(String),
    Project(String),
    Team(String),
    Organization(String),
    Person(String),
    None,
}

impl From<&ChatScope> for AskScope {
    fn from(scope: &ChatScope) -> Self {
        match scope {
            ChatScope::AllMeetings => Self::AllMeetings,
            ChatScope::Meeting(id) => Self::Meeting(id.to_string()),
            ChatScope::Project(id) => Self::Project(id.to_string()),
            ChatScope::Team(id) => Self::Team(id.to_string()),
            ChatScope::Organization(id) => Self::Organization(id.to_string()),
            ChatScope::Person(id) => Self::Person(id.to_string()),
            ChatScope::None => Self::None,
        }
    }
}

impl AskScope {
    /// Canonical domain-separated hash used to key warm runner sessions.
    pub fn hash(&self) -> String {
        let (kind, id) = match self {
            Self::AllMeetings => ("all_meetings", ""),
            Self::Meeting(id) => ("meeting", id.as_str()),
            Self::Project(id) => ("project", id.as_str()),
            Self::Team(id) => ("team", id.as_str()),
            Self::Organization(id) => ("organization", id.as_str()),
            Self::Person(id) => ("person", id.as_str()),
            Self::None => ("none", ""),
        };
        let mut h = blake3::Hasher::new();
        h.update(b"ask-scope/v1\0");
        h.update(kind.as_bytes());
        h.update(b"\0");
        h.update(&(id.len() as u64).to_le_bytes());
        h.update(id.as_bytes());
        h.finalize().to_hex().to_string()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScopeError {
    WrongWorkspace,
    EmptyScope,
    Unresolved,
    Deleted,
    EmptyMeetings,
    InvalidTarget,
    StoreUnavailable,
}
impl fmt::Display for ScopeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::WrongWorkspace => "That scope belongs to another workspace.",
            Self::EmptyScope => "No scope is selected for Ask.",
            Self::Unresolved => "That scope could not be found.",
            Self::Deleted => "That scope is no longer active.",
            Self::EmptyMeetings => "No meetings in this scope yet.",
            Self::InvalidTarget => "Invalid Ask scope target.",
            Self::StoreUnavailable => "Could not read scope data.",
        })
    }
}
impl std::error::Error for ScopeError {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthorizedTranscript {
    pub meeting_id: String,
    pub transcript: String,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunnerAccess {
    AllMeetings,
    Scoped(Vec<AuthorizedTranscript>),
}
pub(crate) struct ScopedView {
    dir: tempfile::TempDir,
    has_files: bool,
}
impl ScopedView {
    pub(crate) fn materialize(transcripts: &[AuthorizedTranscript]) -> Result<Self, String> {
        let dir = tempfile::Builder::new()
            .prefix("sidenote-ask-scope-")
            .tempdir()
            .map_err(|_| "Could not create an isolated Ask workspace.")?;
        for item in transcripts {
            let ok = !item.meeting_id.is_empty()
                && item.meeting_id.len() <= 128
                && item
                    .meeting_id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
            if !ok {
                return Err("Invalid authorized meeting id.".into());
            }
            let folder = dir
                .path()
                .join("authorized-meetings")
                .join(&item.meeting_id);
            std::fs::create_dir_all(&folder)
                .and_then(|_| {
                    std::fs::write(folder.join("english-transcript.md"), &item.transcript)
                })
                .map_err(|_| "Could not write isolated meeting transcript.")?;
        }
        Ok(Self {
            dir,
            has_files: !transcripts.is_empty(),
        })
    }
    pub(crate) fn path(&self) -> &Path {
        self.dir.path()
    }
    pub(crate) fn has_files(&self) -> bool {
        self.has_files
    }
}

pub fn is_local_model_id(model: &str) -> bool {
    let lower = model.trim().to_ascii_lowercase();
    LOCAL_PREFIXES.iter().any(|p| lower.starts_with(p))
}
pub fn is_local_runner(runner: &Runner, model_override: Option<&str>) -> bool {
    runners::kind(runner) == Ok("opencode")
        && model_override
            .or(runner.model.as_deref())
            .is_some_and(is_local_model_id)
}
pub fn is_local_connection(settings: &provider::Settings) -> bool {
    settings.endpoint().is_ok_and(|u| provider::is_local(&u))
}
pub fn thread_started_local(history: &[Message]) -> bool {
    history.iter().any(|m| {
        m.role == "assistant"
            && m.endpoint_local.unwrap_or_else(|| {
                m.requested_model.as_deref().is_some_and(is_local_model_id)
                    || m.model.as_deref().is_some_and(is_local_model_id)
            })
    })
}
pub(super) fn local_fallback_refused() -> String {
    LOCAL_FALLBACK_REFUSED.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_hashes_are_domain_separated_across_variants() {
        let hashes = [
            AskScope::AllMeetings.hash(),
            AskScope::Meeting("same-id".into()).hash(),
            AskScope::Project("same-id".into()).hash(),
            AskScope::Team("same-id".into()).hash(),
            AskScope::Organization("same-id".into()).hash(),
            AskScope::Person("same-id".into()).hash(),
            AskScope::None.hash(),
        ];
        let unique: std::collections::BTreeSet<_> = hashes.iter().collect();
        assert_eq!(unique.len(), hashes.len());
    }

    #[test]
    fn scoped_view_materializes_only_authorized_meetings_and_rejects_traversal() {
        let view = ScopedView::materialize(&[AuthorizedTranscript {
            meeting_id: "1700000000000-1".into(),
            transcript: "CANARY_ALLOWED_101".into(),
        }])
        .unwrap();
        assert!(view.has_files());
        let saved = std::fs::read_to_string(
            view.path()
                .join("authorized-meetings/1700000000000-1/english-transcript.md"),
        )
        .unwrap();
        assert_eq!(saved, "CANARY_ALLOWED_101");
        let root_path = view.path().to_path_buf();
        drop(view);
        assert!(!root_path.exists());

        for bad in ["", "../escape", "a/b", "a\\b", "dot.name"] {
            assert!(
                ScopedView::materialize(&[AuthorizedTranscript {
                    meeting_id: bad.into(),
                    transcript: "x".into(),
                }])
                .is_err(),
                "expected invalid meeting id {bad:?} to fail closed"
            );
        }
    }

    #[test]
    fn local_model_detection_distinguishes_local_and_cloud_targets() {
        assert!(is_local_model_id("ollama/llama3.2"));
        assert!(is_local_model_id("LMStudio/qwen2.5"));
        assert!(is_local_model_id("local/gemma"));
        assert!(!is_local_model_id("claude-sonnet-5-5"));
        assert!(!is_local_model_id("openai/gpt-6.1-terra-fast"));
        assert!(is_local_connection(&provider::Settings::local()));
        assert!(!is_local_connection(&provider::Settings::openrouter()));
    }

    #[test]
    fn thread_locality_prefers_the_persisted_endpoint_over_model_id_prefixes() {
        let local_bare_model: Message = serde_json::from_str(
            r#"{"role":"assistant","text":"local answer","requested_model":"llama3.2","endpoint_local":true}"#,
        )
        .unwrap();
        assert!(thread_started_local(&[local_bare_model]));

        let cloud_prefixed_model: Message = serde_json::from_str(
            r#"{"role":"assistant","text":"cloud answer","requested_model":"ollama/llama3.2","endpoint_local":false}"#,
        )
        .unwrap();
        assert!(!thread_started_local(&[cloud_prefixed_model]));
    }

    #[test]
    fn legacy_messages_without_endpoint_locality_keep_model_prefix_inference() {
        for (json, want) in [
            (
                r#"{"role":"assistant","text":"legacy local","requested_model":"ollama/llama3.2"}"#,
                true,
            ),
            (
                r#"{"role":"assistant","text":"legacy cloud","requested_model":"openai/gpt-4.1-mini"}"#,
                false,
            ),
        ] {
            let message: Message = serde_json::from_str(json).unwrap();
            assert_eq!(thread_started_local(&[message]), want);
        }
    }
}
