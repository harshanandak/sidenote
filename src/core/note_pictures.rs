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
    #[serde(flatten)]
    extra: Map<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ArriveOutcome {
    Idle,
    Waiting,
    Ambiguous,
    Linked { capture_id: String, note_id: String },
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

    fn load_fresh(&self) -> io::Result<NotePictures> {
        let _uncached = file_reads::Uncached::begin();
        self.load()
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
        let _lock = store_io::background_lock(&self.lock_path())?;
        let mut data = self.load_fresh()?;
        data.waiting = Some(Waiting {
            note_id: note_id.to_owned(),
            pressed_at_ms,
            extra: Map::new(),
        });
        self.save(&data)
    }

    pub fn cancel(&self) -> io::Result<bool> {
        self.cancel_if(|_| true)
    }

    /// Cancels the pending press only if it is still the one made at `pressed_at_ms`, so a
    /// newer press from another window stays.
    pub fn cancel_pressed_at(&self, pressed_at_ms: i64) -> io::Result<bool> {
        self.cancel_if(|press| press.pressed_at_ms == pressed_at_ms)
    }

    fn cancel_if(&self, matches: impl FnOnce(&Waiting) -> bool) -> io::Result<bool> {
        let _lock = store_io::background_lock(&self.lock_path())?;
        let mut data = self.load_fresh()?;
        if data.waiting.take_if(|press| matches(press)).is_none() {
            return Ok(false);
        }
        self.save(&data)?;
        Ok(true)
    }

    /// Matches a pending Mark-the-screen press using `created_at_ms` as capture start time.
    /// A pending press for a note ID that cannot be linked is dropped, so it never blocks later ones.
    pub fn arrive(&self, captures: &[Capture]) -> io::Result<ArriveOutcome> {
        let _lock = store_io::background_lock(&self.lock_path())?;
        let mut data = self.load_fresh()?;
        let Some(waiting) = data.waiting.as_ref() else {
            return Ok(ArriveOutcome::Idle);
        };
        if !valid_note_id(&waiting.note_id) {
            data.waiting = None;
            self.save(&data)?;
            return Ok(ArriveOutcome::Idle);
        }
        let end_ms = waiting.pressed_at_ms.saturating_add(WAIT_WINDOW_MS);
        let mut candidates = BTreeSet::new();
        for capture in captures {
            let id = capture.data.id.as_str();
            if !valid_capture_id(id) || data.links.contains_key(id) {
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
                if data.links.len() >= MAX_LINKS {
                    return Err(io::Error::other("NOTE_PICTURES_FULL"));
                }
                let capture_id = (*candidates.iter().next().expect("one candidate")).to_owned();
                let note_id = data.waiting.take().expect("waiting entry").note_id;
                data.links
                    .insert(capture_id.clone(), Value::String(note_id.clone()));
                self.save(&data)?;
                Ok(ArriveOutcome::Linked {
                    capture_id,
                    note_id,
                })
            }
            _ => {
                data.waiting = None;
                self.save(&data)?;
                Ok(ArriveOutcome::Ambiguous)
            }
        }
    }

    pub fn link(&self, capture_id: &str, note_id: &str) -> io::Result<Option<String>> {
        validate_capture_id(capture_id)?;
        validate_note_id(note_id)?;
        let _lock = store_io::background_lock(&self.lock_path())?;
        let mut data = self.load_fresh()?;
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
        let _lock = store_io::background_lock(&self.lock_path())?;
        let mut data = self.load_fresh()?;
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
