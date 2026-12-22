//! Device-local links between notes and Hex capture IDs (`local/note-pictures.json`).
use super::{
    annotations::{Capture, valid_capture_id},
    file_reads,
    note_catalog::{self, NoteRef},
    personal_notes::PersonalNoteId,
    state_dir, store_io,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    io,
    path::PathBuf,
};

pub const STORE_REL: &str = "local/note-pictures.json";
pub const LOCK_REL: &str = "local/note-pictures.lock";
pub const MAX_LINKS: usize = file_reads::ENTRIES_MAX;
pub const MAX_BYTES: u64 = file_reads::JOURNAL_MAX;
pub const WAIT_WINDOW_MS: i64 = 30 * 60 * 1000;
const RECORDING_PREFIX: &str = "recording:";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Waiting {
    pub note_id: String,
    pub pressed_at_ms: i64,
    #[serde(flatten)]
    extra: Map<String, Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NotePictures {
    links: BTreeMap<String, Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    waiting: Option<Waiting>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pending_recordings: BTreeMap<String, Vec<String>>,
    #[serde(flatten)]
    extra: Map<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ArriveOutcome {
    Idle,
    Waiting,
    Ambiguous,
    Linked {
        capture_id: String,
        note_id: String,
    },
    Recorded {
        capture_id: String,
        recording_id: String,
    },
}

pub struct NotePicturesStore {
    root: PathBuf,
}

impl Default for NotePicturesStore {
    fn default() -> Self {
        Self::new(state_dir())
    }
}

fn valid_note_id(id: &str) -> bool {
    matches!(note_catalog::parse(id), Some(NoteRef::Meeting(_)))
        || id.parse::<PersonalNoteId>().is_ok()
}

fn validate_capture_id(id: &str) -> io::Result<()> {
    if valid_capture_id(id) {
        Ok(())
    } else {
        Err(store_io::invalid("NOTE_PICTURES_INVALID_CAPTURE_ID"))
    }
}

fn validate_note_id(id: &str) -> io::Result<()> {
    if valid_note_id(id) {
        Ok(())
    } else {
        Err(store_io::invalid("NOTE_PICTURES_INVALID_NOTE_ID"))
    }
}

fn valid_recording_id(id: &str) -> bool {
    !id.is_empty() && !id.chars().any(char::is_control)
}

fn recording_key(id: &str) -> String {
    format!("{RECORDING_PREFIX}{id}")
}

fn validate_recording_id(id: &str) -> io::Result<()> {
    if valid_recording_id(id) {
        Ok(())
    } else {
        Err(store_io::invalid("NOTE_PICTURES_INVALID_RECORDING_ID"))
    }
}

fn invalid_store() -> io::Error {
    store_io::invalid("NOTE_PICTURES_INVALID")
}

impl NotePictures {
    pub fn waiting(&self) -> Option<&Waiting> {
        self.waiting.as_ref()
    }

    pub fn links_len(&self) -> usize {
        self.links.len()
    }

    pub fn pending_captures_of(&self, recording_id: &str) -> &[String] {
        self.pending_recordings
            .get(recording_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    fn claimed_count(&self) -> usize {
        let pending: usize = self.pending_recordings.values().map(Vec::len).sum();
        self.links.len().saturating_add(pending)
    }

    fn is_claimed(&self, capture_id: &str) -> bool {
        self.links.contains_key(capture_id)
            || self
                .pending_recordings
                .values()
                .any(|ids| ids.iter().any(|id| id == capture_id))
    }

    pub fn note_of(&self, capture_id: &str) -> Option<&str> {
        self.links.get(capture_id).and_then(Value::as_str)
    }

    pub fn pictures_of<'a>(&self, note_id: &str, captures: &'a [Capture]) -> Vec<&'a Capture> {
        let mut out: Vec<&'a Capture> = captures
            .iter()
            .filter(|capture| {
                valid_capture_id(&capture.data.id)
                    && self.note_of(&capture.data.id) == Some(note_id)
            })
            .collect();
        sort_captures(&mut out);
        out
    }

    /// Returns captures that have no link or whose linked note is absent from `known_notes`.
    /// Stored links are not modified, so restoring a note restores its pictures.
    pub fn unlinked_captures<'a>(
        &self,
        captures: &'a [Capture],
        known_notes: &HashSet<String>,
    ) -> Vec<&'a Capture> {
        let mut out: Vec<&'a Capture> = captures
            .iter()
            .filter(|capture| {
                if !valid_capture_id(&capture.data.id) {
                    return true;
                }
                match self.note_of(&capture.data.id) {
                    Some(note_id) => !known_notes.contains(note_id),
                    None => true,
                }
            })
            .collect();
        sort_captures(&mut out);
        out
    }
}

fn sort_captures(captures: &mut [&Capture]) {
    captures.sort_by(|a, b| {
        a.data
            .created_at_ms
            .cmp(&b.data.created_at_ms)
            .then_with(|| a.data.id.cmp(&b.data.id))
            .then_with(|| a.folder.cmp(&b.folder))
    });
}

impl NotePicturesStore {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn path(&self) -> PathBuf {
        self.root.join(STORE_REL)
    }

    fn lock_path(&self) -> PathBuf {
        self.root.join(LOCK_REL)
    }

    pub fn load(&self) -> io::Result<NotePictures> {
        let bytes = match store_io::read_bounded(&self.path(), MAX_BYTES) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(NotePictures::default());
            }
            Err(error) => return Err(error),
        };
        let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
        let value: Value = serde_json::from_slice(bytes).map_err(|_| invalid_store())?;
        if !value.is_object() {
            return Err(invalid_store());
        }
        serde_json::from_value(value).map_err(|_| invalid_store())
    }

    fn save(&self, data: &NotePictures) -> io::Result<()> {
        let bytes = serde_json::to_vec_pretty(data)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(io::Error::other("NOTE_PICTURES_FULL"));
        }
        store_io::atomic_write(&self.path(), &bytes)
    }

    pub fn begin(&self, note_id: &str, pressed_at_ms: i64) -> io::Result<()> {
        validate_note_id(note_id)?;
        self.set_waiting(note_id, pressed_at_ms)
    }

    pub fn begin_recording(&self, recording_id: &str, pressed_at_ms: i64) -> io::Result<()> {
        validate_recording_id(recording_id)?;
        self.set_waiting(&recording_key(recording_id), pressed_at_ms)
    }

    fn set_waiting(&self, target: &str, pressed_at_ms: i64) -> io::Result<()> {
        let _lock = store_io::lock(&self.lock_path())?;
        let mut data = self.load()?;
        data.waiting = Some(Waiting {
            note_id: target.to_owned(),
            pressed_at_ms,
            extra: Map::new(),
        });
        self.save(&data)
    }

    pub fn cancel(&self) -> io::Result<bool> {
        let _lock = store_io::lock(&self.lock_path())?;
        let mut data = self.load()?;
        if data.waiting.take().is_none() {
            return Ok(false);
        }
        self.save(&data)?;
        Ok(true)
    }

    /// Matches a pending Mark-the-screen press using `created_at_ms` as capture start time.
    pub fn arrive(&self, captures: &[Capture]) -> io::Result<ArriveOutcome> {
        let _lock = store_io::lock(&self.lock_path())?;
        let mut data = self.load()?;
        let Some(waiting) = data.waiting.as_ref() else {
            return Ok(ArriveOutcome::Idle);
        };
        let end_ms = waiting.pressed_at_ms.saturating_add(WAIT_WINDOW_MS);
        let mut candidates = BTreeSet::new();
        for capture in captures {
            let id = capture.data.id.as_str();
            if !valid_capture_id(id) || data.is_claimed(id) {
                continue;
            }
            let created = capture.data.created_at_ms;
            if created >= waiting.pressed_at_ms && created <= end_ms {
                candidates.insert(id);
            }
        }
        match candidates.len() {
            0 => Ok(ArriveOutcome::Waiting),
            1 => {
                if data.claimed_count() >= MAX_LINKS {
                    return Err(io::Error::other("NOTE_PICTURES_FULL"));
                }
                let capture_id = (*candidates.iter().next().expect("one candidate")).to_owned();
                let target = data.waiting.take().expect("waiting entry").note_id;
                if let Some(recording_id) = target.strip_prefix(RECORDING_PREFIX) {
                    let recording_id = recording_id.to_owned();
                    let list = data
                        .pending_recordings
                        .entry(recording_id.clone())
                        .or_default();
                    if !list.iter().any(|id| id == &capture_id) {
                        list.push(capture_id.clone());
                    }
                    self.save(&data)?;
                    Ok(ArriveOutcome::Recorded {
                        capture_id,
                        recording_id,
                    })
                } else {
                    data.links
                        .insert(capture_id.clone(), Value::String(target.clone()));
                    self.save(&data)?;
                    Ok(ArriveOutcome::Linked {
                        capture_id,
                        note_id: target,
                    })
                }
            }
            _ => {
                data.waiting = None;
                self.save(&data)?;
                Ok(ArriveOutcome::Ambiguous)
            }
        }
    }

    pub fn commit_recording(&self, recording_id: &str, note_id: &str) -> io::Result<Vec<String>> {
        validate_recording_id(recording_id)?;
        validate_note_id(note_id)?;
        let _lock = store_io::lock(&self.lock_path())?;
        let mut data = self.load()?;
        let mut changed = false;
        let key = recording_key(recording_id);
        if data.waiting.as_ref().is_some_and(|w| w.note_id == key) {
            data.waiting = None;
            changed = true;
        }
        let pending = data
            .pending_recordings
            .remove(recording_id)
            .unwrap_or_default();
        let mut linked = Vec::new();
        for capture_id in pending {
            changed = true;
            if !valid_capture_id(&capture_id) || data.links.contains_key(&capture_id) {
                continue;
            }
            if data.links.len() >= MAX_LINKS {
                return Err(io::Error::other("NOTE_PICTURES_FULL"));
            }
            data.links
                .insert(capture_id.clone(), Value::String(note_id.to_owned()));
            linked.push(capture_id);
        }
        if changed {
            self.save(&data)?;
        }
        Ok(linked)
    }

    pub fn discard_recording(&self, recording_id: &str) -> io::Result<usize> {
        validate_recording_id(recording_id)?;
        let _lock = store_io::lock(&self.lock_path())?;
        let mut data = self.load()?;
        let mut changed = false;
        let key = recording_key(recording_id);
        if data.waiting.as_ref().is_some_and(|w| w.note_id == key) {
            data.waiting = None;
            changed = true;
        }
        let removed = data
            .pending_recordings
            .remove(recording_id)
            .map_or(0, |ids| ids.len());
        if removed > 0 {
            changed = true;
        }
        if changed {
            self.save(&data)?;
        }
        Ok(removed)
    }

    pub fn link(&self, capture_id: &str, note_id: &str) -> io::Result<Option<String>> {
        validate_capture_id(capture_id)?;
        validate_note_id(note_id)?;
        let _lock = store_io::lock(&self.lock_path())?;
        let mut data = self.load()?;
        if let Some(existing) = data.links.get(capture_id) {
            let Some(previous) = existing.as_str() else {
                return Err(store_io::invalid("NOTE_PICTURES_UNKNOWN_ENTRY"));
            };
            let previous = previous.to_owned();
            if previous == note_id {
                return Ok(Some(previous));
            }
            data.links
                .insert(capture_id.to_owned(), Value::String(note_id.to_owned()));
            self.save(&data)?;
            return Ok(Some(previous));
        }
        if data.links.len() >= MAX_LINKS {
            return Err(io::Error::other("NOTE_PICTURES_FULL"));
        }
        data.links
            .insert(capture_id.to_owned(), Value::String(note_id.to_owned()));
        self.save(&data)?;
        Ok(None)
    }

    pub fn unlink(&self, capture_id: &str) -> io::Result<Option<String>> {
        validate_capture_id(capture_id)?;
        let _lock = store_io::lock(&self.lock_path())?;
        let mut data = self.load()?;
        let Some(existing) = data.links.get(capture_id) else {
            return Ok(None);
        };
        let Some(previous) = existing.as_str() else {
            return Err(store_io::invalid("NOTE_PICTURES_UNKNOWN_ENTRY"));
        };
        let previous = previous.to_owned();
        data.links.remove(capture_id);
        self.save(&data)?;
        Ok(Some(previous))
    }

    pub fn note_of(&self, capture_id: &str) -> io::Result<Option<String>> {
        Ok(self.load()?.note_of(capture_id).map(str::to_owned))
    }
}

#[cfg(test)]
mod tests;
