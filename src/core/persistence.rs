use super::state_dir;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    io,
    path::{Path, PathBuf},
    sync::Mutex,
};
static WRITES: Mutex<()> = Mutex::new(());
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Message {
    pub role: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_order: Option<usize>,
    /// The helper that wrote an answer, by runner name. Messages saved before this was
    /// recorded have none, and still load.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runner: Option<String>,
    /// The model the helper reported for this answer. `None` means it did not report one,
    /// which is shown as "model not reported" and never filled in from the request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The model named in the request. Kept apart from `model`: a helper can resolve an alias
    /// or answer on another model, and only `model` says what answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint_local: Option<bool>,
    /// A fallback helper wrote this answer.
    #[serde(default, skip_serializing_if = "is_false")]
    pub fallback: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub stopped: bool,
}
fn is_false(value: &bool) -> bool {
    !*value
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Saved {
    pub checked: BTreeSet<String>,
    pub messages: Vec<Message>,
}
#[derive(Clone, Debug)]
pub struct StateStore {
    pub root: PathBuf,
}
impl Default for StateStore {
    fn default() -> Self {
        Self { root: state_dir() }
    }
}
/// The key of the Ask thread across all meetings, which is not a meeting id.
pub const ALL_KEY: &str = "all";
pub fn live_ask_key(seed: &str) -> String {
    format!("live-{}", blake3::hash(seed.as_bytes()).to_hex())
}
pub(crate) fn is_live_ask_key(id: &str) -> bool {
    id.strip_prefix("live-")
        .is_some_and(|digest| digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()))
}
pub fn company_ask_key(id: &str) -> String {
    format!("company-{}", blake3::hash(id.as_bytes()).to_hex())
}
pub(crate) fn is_company_ask_key(id: &str) -> bool {
    id.strip_prefix("company-")
        .is_some_and(|digest| digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()))
}
pub(super) fn checked_path(root: &Path, id: &str) -> io::Result<PathBuf> {
    let valid = id == ALL_KEY
        || is_live_ask_key(id)
        || is_company_ask_key(id)
        || id.split_once('-').is_some_and(|(a, b)| {
            !a.is_empty() && !b.is_empty() && a.bytes().chain(b.bytes()).all(|c| c.is_ascii_digit())
        });
    if !valid {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid meeting id",
        ));
    }
    Ok(root.join(format!("{id}.json")))
}
impl StateStore {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }
    /// Reads the merged view. Peer files and legacy inputs are never rewritten.
    pub fn load(&self, id: &str) -> io::Result<Saved> {
        checked_path(&self.root, id)?;
        super::sync_state::load(&self.root, &format!("{id}.json"))
    }
    /// Import snapshot additions. Explicit tick/history operations handle removals.
    pub fn save(&self, id: &str, saved: &Saved) -> io::Result<()> {
        self.update(id, |current| {
            current.checked.extend(saved.checked.iter().cloned());
            for message in &saved.messages {
                if !current.messages.iter().any(|m| match (&m.id, &message.id) {
                    (Some(a), Some(b)) => a == b,
                    _ => m.role == message.role && m.text == message.text,
                }) {
                    current.messages.push(message.clone());
                }
            }
        })
        .map(|_| ())
    }
    pub fn update(&self, id: &str, change: impl FnOnce(&mut Saved)) -> io::Result<Saved> {
        let _guard = WRITES
            .lock()
            .map_err(|_| io::Error::other("State lock poisoned"))?;
        checked_path(&self.root, id)?;
        super::sync_state::update(&self.root, &format!("{id}.json"), change)
    }
    /// When each task of one meeting was ticked, by task text. Read only. Ticks imported from
    /// an old file have no time and are left out.
    pub fn tick_times(
        &self,
        id: &str,
    ) -> io::Result<std::collections::BTreeMap<String, chrono::DateTime<chrono::Utc>>> {
        checked_path(&self.root, id)?;
        let stamps = super::sync_state::stamps(&self.root, &format!("{id}.json"))?;
        Ok(stamps
            .into_iter()
            .filter_map(|(key, at)| match key.as_slice() {
                [field, task] if field == "checked" && at > 0 => i64::try_from(at)
                    .ok()
                    .map(|ns| (task.clone(), chrono::DateTime::from_timestamp_nanos(ns))),
                _ => None,
            })
            .collect())
    }
    /// Newest tick or untick of one meeting's tasks, for incremental change times only. Unlike
    /// `tick_times`, an untick counts, so readers see the removal. Checked state is not read here.
    pub fn last_tick_change(&self, id: &str) -> io::Result<Option<chrono::DateTime<chrono::Utc>>> {
        checked_path(&self.root, id)?;
        let (present, removed) =
            super::sync_state::stamps_and_removals(&self.root, &format!("{id}.json"))?;
        Ok(present
            .into_iter()
            .filter_map(|(key, at)| match key.as_slice() {
                [field, _] if field == "checked" => Some(at),
                _ => None,
            })
            .chain(removed)
            .filter(|at| *at > 0)
            .filter_map(|at| i64::try_from(at).ok())
            .max()
            .map(chrono::DateTime::from_timestamp_nanos))
    }
    pub fn set_tick_view(
        &self,
        id: &str,
        task: &str,
        checked: bool,
    ) -> io::Result<super::EditView<Saved>> {
        checked_path(&self.root, id)?;
        super::sync_state::update_merged(&self.root, &format!("{id}.json"), |s: &mut Saved| {
            if checked {
                s.checked.insert(task.into());
            } else {
                s.checked.remove(task);
            }
            Ok(())
        })
    }
    pub fn set_tick(&self, id: &str, task: &str, checked: bool) -> io::Result<Saved> {
        self.update(id, |s| {
            if checked {
                s.checked.insert(task.into());
            } else {
                s.checked.remove(task);
            }
        })
    }
    pub fn append_message(&self, id: &str, message: Message) -> io::Result<Saved> {
        self.append_message_identified(id, message)
            .map(|(saved, _)| saved)
    }
    /// Returns the exact submitted identity even if another device appends during the save.
    pub fn append_message_identified(
        &self,
        id: &str,
        mut message: Message,
    ) -> io::Result<(Saved, String)> {
        let message_id = match message.id.as_ref().filter(|s| !s.is_empty()) {
            Some(id) => id.clone(),
            None => super::sync_state::new_id(&self.root)?,
        };
        message.id = Some(message_id.clone());
        message.at.get_or_insert_with(|| {
            chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
        });
        let saved = self.update(id, |s| s.messages.push(message))?;
        Ok((saved, message_id))
    }
    pub fn clear_history(&self, id: &str) -> io::Result<Saved> {
        self.update(id, |s| s.messages.clear())
    }
}
pub fn read_saved(id: &str) -> io::Result<Saved> {
    StateStore::default().load(id)
}
pub fn save(id: &str, saved: &Saved) -> io::Result<()> {
    StateStore::default().save(id, saved)
}
