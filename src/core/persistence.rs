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
#[cfg(test)]
thread_local! {
    static SYNC_LOADS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn note_sync_load() {
    SYNC_LOADS.with(|count| count.set(count.get() + 1));
}

#[cfg(test)]
fn take_sync_loads() -> usize {
    SYNC_LOADS.with(|count| count.replace(0))
}

impl StateStore {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }
    /// Reads the merged view. Peer files and legacy inputs are never rewritten.
    pub fn load(&self, id: &str) -> io::Result<Saved> {
        checked_path(&self.root, id)?;
        #[cfg(test)]
        note_sync_load();
        super::sync_state::load(&self.root, &format!("{id}.json"))
    }
    pub fn load_many<'a>(
        &self,
        ids: impl IntoIterator<Item = &'a str>,
    ) -> Vec<(&'a str, io::Result<Saved>)> {
        let index = super::sync_state::StoreIndex::scan(&self.root).ok();
        ids.into_iter()
            .map(|id| {
                let result = checked_path(&self.root, id).and_then(|_| {
                    let store = format!("{id}.json");
                    if index.as_ref().is_some_and(|idx| !idx.may_exist(&store)) {
                        return Ok(Saved::default());
                    }
                    #[cfg(test)]
                    note_sync_load();
                    super::sync_state::load(&self.root, &store)
                });
                (id, result)
            })
            .collect()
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

#[cfg(test)]
mod load_many_tests {
    use super::*;

    fn seed_stores() -> (tempfile::TempDir, StateStore, Vec<String>) {
        let dir = tempfile::tempdir().unwrap();
        let store = StateStore::new(dir.path().to_path_buf());
        let ids: Vec<String> = (0..200).map(|i| format!("179395560{i:04}-1")).collect();
        for id in &ids[..10] {
            store.set_tick(id, "Follow up", true).unwrap();
        }
        std::fs::write(
            dir.path().join(format!("{}.json", ids[10])),
            r#"{"checked":["Legacy task"],"messages":[]}"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join(format!(
                "{}.sync-conflict-20260101-120000-DEV.json",
                ids[11]
            )),
            r#"{"checked":["Conflict task"],"messages":[]}"#,
        )
        .unwrap();
        (dir, store, ids)
    }

    #[test]
    fn load_many_matches_load_across_empty_journaled_legacy_and_conflict_stores() {
        let (_dir, store, ids) = seed_stores();
        let id_refs: Vec<&str> = ids.iter().map(String::as_str).collect();

        take_sync_loads();
        let actual: Vec<Saved> = store
            .load_many(id_refs.iter().copied())
            .into_iter()
            .map(|(_, r)| r.unwrap())
            .collect();
        let after_loads = take_sync_loads();

        let expected: Vec<Saved> = id_refs.iter().map(|id| store.load(id).unwrap()).collect();
        let before_loads = take_sync_loads();

        assert_eq!(before_loads, 200);
        assert_eq!(after_loads, 12);
        assert_eq!(actual, expected);
        assert!(actual[0].checked.contains("Follow up"));
        assert!(actual[10].checked.contains("Legacy task"));
        assert!(actual[11].checked.contains("Conflict task"));
        assert!(actual[12].checked.is_empty());

        let invalid = store.load_many(["../bad", "unsupported-store"]);
        assert_eq!(invalid.len(), 2);
        assert!(invalid[0].1.is_err());
        assert!(invalid[1].1.is_err());
    }

    #[test]
    fn load_many_matches_load_inside_refresh_scope() {
        let (_dir, store, ids) = seed_stores();
        let id_refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        let _scope = crate::core::file_reads::Scope::begin();

        take_sync_loads();
        let expected: Vec<Saved> = id_refs.iter().map(|id| store.load(id).unwrap()).collect();
        let before_loads = take_sync_loads();

        let actual: Vec<Saved> = store
            .load_many(id_refs.iter().copied())
            .into_iter()
            .map(|(_, r)| r.unwrap())
            .collect();
        let after_loads = take_sync_loads();

        assert_eq!(before_loads, 200);
        assert_eq!(after_loads, 12);
        assert_eq!(actual, expected);
        assert!(actual[0].checked.contains("Follow up"));
        assert!(actual[10].checked.is_empty());
        assert!(actual[11].checked.is_empty());
        assert!(actual[12].checked.is_empty());
    }

    #[test]
    #[ignore = "benchmark"]
    fn measure_load_many() {
        use std::hint::black_box;

        let (_dir, store, ids) = seed_stores();
        let id_refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        let _scope = crate::core::file_reads::Scope::begin();

        let before_start = std::time::Instant::now();
        let expected: Vec<Saved> = id_refs
            .iter()
            .map(|id| black_box(store.load(black_box(id)).unwrap()))
            .collect();
        let before_ms = before_start.elapsed().as_secs_f64() * 1000.0;

        let after_start = std::time::Instant::now();
        let actual: Vec<Saved> = store
            .load_many(id_refs.iter().copied())
            .into_iter()
            .map(|(_, r)| black_box(r.unwrap()))
            .collect();
        let after_ms = after_start.elapsed().as_secs_f64() * 1000.0;

        assert_eq!(actual, expected);
        eprintln!(
            "10WH load_many 200 stores (12 populated, 188 empty): before={before_ms:.2}ms after={after_ms:.2}ms"
        );
    }
}
