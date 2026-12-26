use super::{Helper, JobState, Request};
use crate::core::{
    file_reads,
    meeting_router::fallback::{self, RoutingFallback},
};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::SystemTime,
};

type Stamp = (u64, Option<SystemTime>, Option<SystemTime>);
fn stamp(meta: &fs::Metadata) -> Stamp {
    (meta.len(), meta.modified().ok(), meta.created().ok())
}
#[derive(Default)]
struct Cache {
    root: PathBuf,
    jobs: BTreeMap<String, (Stamp, StatusReceipt)>,
}

#[derive(Clone, Deserialize)]
struct StatusReceipt {
    #[serde(flatten)]
    detail: StatusDetail,
    #[serde(default)]
    input_revision: Option<String>,
}

impl StatusReceipt {
    fn with_binding_state(mut self, root: &Path, id: &str) -> StatusDetail {
        let transcript_wait = self.detail.waiting_for_transcript();
        self.detail.state = super::queue::visible_state(
            root,
            id,
            self.input_revision.as_deref(),
            self.detail.state,
            transcript_wait,
        );
        self.detail
    }
}

pub fn status_records<'a>(
    root: &Path,
    ids: impl IntoIterator<Item = &'a str>,
) -> BTreeMap<String, StatusDetail> {
    let ids: Vec<_> = ids
        .into_iter()
        .filter(|id| super::queue::valid_id(id))
        .collect();
    let mut result = BTreeMap::new();
    if ids.is_empty() {
        return result;
    }
    let directory = root.join("local/notes-jobs");
    if crate::core::store_io::reject_reparse(&directory).is_err() {
        return result;
    }
    let mut available = BTreeMap::new();
    if let Ok(entries) = fs::read_dir(&directory) {
        for entry in entries.take(file_reads::ENTRIES_MAX).flatten() {
            let name = entry.file_name();
            let Some((id, extension)) = name.to_str().and_then(|name| name.rsplit_once('.')) else {
                continue;
            };
            if !extension.eq_ignore_ascii_case("json") {
                continue;
            }
            if let Ok(meta) = entry.metadata()
                && file_reads::regular(&meta)
            {
                available.insert(id.to_owned(), stamp(&meta));
            }
        }
    }
    for id in &ids {
        if !available.contains_key(*id)
            && let Ok(meta) = fs::symlink_metadata(directory.join(format!("{id}.json")))
            && file_reads::regular(&meta)
        {
            available.insert((*id).to_owned(), stamp(&meta));
        }
    }
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    let mut cache = CACHE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|poisoned| {
            let mut cache = poisoned.into_inner();
            cache.jobs.clear();
            cache
        });
    if cache.root != root {
        cache.root = root.to_owned();
        cache.jobs.clear();
    }
    cache.jobs.retain(|id, _| available.contains_key(id));
    for id in ids {
        let Some(before) = available.get(id) else {
            continue;
        };
        let job = if before.1.is_some()
            && let Some((_, job)) = cache.jobs.get(id).filter(|(saved, _)| saved == before)
        {
            Some(job.clone())
        } else {
            cache.jobs.remove(id);
            let job = read_status(root, id);
            let path = directory.join(format!("{id}.json"));
            if before.1.is_some()
                && let Some(job) = &job
                && fs::symlink_metadata(path)
                    .is_ok_and(|meta| file_reads::regular(&meta) && stamp(&meta) == *before)
            {
                cache.jobs.insert(id.to_owned(), (*before, job.clone()));
            }
            job
        };
        if let Some(job) = job {
            result.insert(id.to_owned(), job.with_binding_state(root, id));
        }
    }
    result
}

#[derive(Clone, Debug, Deserialize)]
pub struct TranslationStatus {
    reason: String,
}

/// The persisted pin and its routing warning travel together to every notes surface.
#[derive(Clone, Debug, Deserialize)]
pub struct StatusDetail {
    #[serde(flatten)]
    pub state: JobState,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub generation: Option<super::Generation>,
    #[serde(default)]
    pub helper: Option<Helper>,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default)]
    pub request: Option<Request>,
    #[serde(default)]
    pub transcript_revision: Option<String>,
    #[serde(default)]
    pub routing_fallbacks: Vec<RoutingFallback>,
    #[serde(default)]
    pub translation: Option<TranslationStatus>,
}

impl StatusDetail {
    pub fn transcript_unavailable(&self) -> bool {
        matches!(
            self.state,
            JobState::BackendError {
                next_try_ms: None,
                ..
            }
        ) && self.recording_reason().is_some()
    }
    pub fn recording_reason(&self) -> Option<&'static str> {
        use super::queue::{
            ABANDONED, INTERRUPTED, MISSING_AUDIO, MISSING_TEXT, SHORT, UNAVAILABLE_TRANSCRIPT,
        };
        match self.message.as_str() {
            "There is no transcript to summarise yet. Transcribe this meeting again, then generate notes." =>
            {
                return Some(MISSING_TEXT);
            }
            "There is no usable transcript for this meeting. If its audio was kept, transcribe it again, then press Try again." =>
            {
                return Some(UNAVAILABLE_TRANSCRIPT);
            }
            _ => {}
        }
        [
            SHORT,
            INTERRUPTED,
            ABANDONED,
            MISSING_TEXT,
            MISSING_AUDIO,
            UNAVAILABLE_TRANSCRIPT,
        ]
        .into_iter()
        .find(|reason| *reason == self.message)
    }
    pub fn retry_request(&self) -> Request {
        self.request.unwrap_or(Request::TryAgain)
    }
    pub fn queued() -> Self {
        Self {
            state: JobState::Queued,
            message: String::new(),
            generation: None,
            helper: None,
            updated_at: 0,
            request: None,
            transcript_revision: None,
            routing_fallbacks: Vec::new(),
            translation: None,
        }
    }
    pub fn waiting_for_transcript(&self) -> bool {
        self.state == JobState::Queued
            && matches!(
                self.message.as_str(),
                super::queue::WAITING_FOR_TRANSCRIPT | super::queue::CHECK_RECOVERY
            )
    }
    pub fn routing_message(&self) -> String {
        if self.transcript_revision.is_some() {
            fallback::message(&self.routing_fallbacks)
        } else {
            String::new()
        }
    }
    pub fn translation_message(&self) -> &'static str {
        match self.translation.as_ref().map(|t| t.reason.as_str()) {
            None | Some("translation_off" | "no_non_english" | "language_passes_not_available") => {
                ""
            }
            Some("translated") => "",
            Some("helper_unqualified") => {
                "Translation provider is not qualified. Notes use the original transcript."
            }
            Some("translation_consent_changed") => {
                "Translation permission changed. Notes use the original transcript."
            }
            Some("translation_payment_route_unavailable") => {
                "Translation subscription route could not be verified. Notes use the original transcript."
            }
            Some(_) => "Translation is unavailable. Notes use the original transcript.",
        }
    }
}
pub fn status_record(root: &Path, id: &str) -> Option<StatusDetail> {
    read_status(root, id).map(|job| job.with_binding_state(root, id))
}

fn read_status(root: &Path, id: &str) -> Option<StatusReceipt> {
    if !super::queue::valid_id(id) {
        return None;
    }
    let path = root.join("local/notes-jobs").join(format!("{id}.json"));
    serde_json::from_str(&file_reads::text(&path, file_reads::JOURNAL_MAX).ok()?).ok()
}
