//! Immutable, device-owned changes. Readers resolve LWW registers without rewriting any input.
use super::{
    DeviceSettings, device,
    store_io::{self, invalid},
};
use chrono::{DateTime, NaiveDate};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
};

static LOCAL_MUTATIONS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
#[cfg(test)]
thread_local! {
    static THREAD_MUTATION_FENCES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}
pub fn mutation_generation() -> u64 {
    LOCAL_MUTATIONS.load(std::sync::atomic::Ordering::Acquire)
}
#[cfg(test)]
fn thread_mutation_fences() -> u64 {
    THREAD_MUTATION_FENCES.with(std::cell::Cell::get)
}
// A successful no-op may adopt peer fields in the UI without publishing a transaction.
fn fence_local_mutation() -> u64 {
    #[cfg(test)]
    THREAD_MUTATION_FENCES.with(|count| count.set(count.get() + 1));
    LOCAL_MUTATIONS.fetch_add(1, std::sync::atomic::Ordering::AcqRel) + 1
}

type Key = Vec<String>;
type Items = BTreeMap<Key, Value>;
const COMPACT_FILES: usize = 512;
const COMPACT_BYTES: u64 = 32 * 1024 * 1024;
const V3_MAX_CHANGES: usize = 10_000;
const V3_MAX_FUTURE_NANOS: u64 = 24 * 60 * 60 * 1_000_000_000;
const CLOCK_FLAG: u64 = 1 << 63;
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    key: Key,
    at: u64,
    // None is a durable tombstone, never an absent change.
    value: Option<Value>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Journal {
    version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    workspace_id: Option<meetings_domain::Id<meetings_domain::entity::Workspace>>,
    device: String,
    id: String,
    store: String,
    changes: Vec<Change>,
    sources: BTreeSet<String>,
    checksum: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    signature: Option<String>,
}
impl Journal {
    fn bytes(&self) -> io::Result<Vec<u8>> {
        let bytes = serde_json::to_vec(self)?;
        if bytes.len() > 4 * 1024 * 1024 {
            return Err(invalid(
                "This change exceeds the 4 MB journal limit. Save smaller groups.",
            ));
        }
        Ok(bytes)
    }
    fn checksum(&self) -> io::Result<String> {
        if self.version == 3 {
            hash_json(&(
                self.version,
                self.workspace_id,
                &self.device,
                &self.id,
                &self.store,
                &self.changes,
                &self.sources,
            ))
        } else {
            hash_json(&(
                self.version,
                &self.device,
                &self.id,
                &self.store,
                &self.changes,
                &self.sources,
            ))
        }
    }
    fn signing_bytes(&self) -> io::Result<Vec<u8>> {
        let mut out = b"sidenote-journal-v3\0".to_vec();
        serde_json::to_writer(
            &mut out,
            &(
                self.version,
                self.workspace_id,
                &self.device,
                &self.id,
                &self.store,
                &self.changes,
                &self.sources,
                &self.checksum,
            ),
        )?;
        Ok(out)
    }
}
#[derive(Clone, PartialEq, Eq)]
struct Register {
    at: u64,
    device: String,
    id: String,
    value: Option<Value>,
}
impl Register {
    fn version(&self) -> (u64, &str, &str) {
        (self.at, &self.device, &self.id)
    }
}
#[derive(Clone)]
struct OwnJournalFile {
    path: PathBuf,
    id: String,
    bytes: u64,
}
#[derive(Default)]
struct View {
    items: BTreeMap<Key, Register>,
    summary_history: BTreeMap<Key, BTreeMap<String, Value>>,
    sources: BTreeSet<String>,
    warnings: Vec<String>,
    own_bad: bool,
    own_files: Vec<OwnJournalFile>,
    own_non_journals: usize,
    /// Bytes of this store in peer journals and legacy files.
    other_bytes: u64,
}
impl View {
    fn merge(&mut self, journal: &Journal) {
        self.sources.extend(
            journal
                .sources
                .iter()
                .map(|s| format!("{}:{s}", journal.device)),
        );
        for change in &journal.changes {
            // A losing text register can still hold versions absent from the winner.
            if let Some(history) = summary_history(&journal.store, &change.key, &change.value) {
                let snapshots = self.summary_history.entry(change.key.clone()).or_default();
                for snapshot in history {
                    snapshots
                        .entry(super::summary_edits::snapshot_id(snapshot))
                        .or_insert_with(|| snapshot.clone());
                }
            }
            let version = (change.at, journal.device.as_str(), journal.id.as_str());
            if self
                .items
                .get(&change.key)
                .is_none_or(|old| version > old.version())
            {
                self.items.insert(
                    change.key.clone(),
                    Register {
                        at: change.at,
                        device: journal.device.clone(),
                        id: journal.id.clone(),
                        value: change.value.clone(),
                    },
                );
            }
        }
    }
    fn merge_owned(&mut self, journal: Journal) {
        let Journal {
            device,
            id,
            store,
            changes,
            sources,
            ..
        } = journal;
        self.sources
            .extend(sources.into_iter().map(|s| format!("{device}:{s}")));
        for change in changes {
            if let Some(history) = summary_history(&store, &change.key, &change.value) {
                let snapshots = self.summary_history.entry(change.key.clone()).or_default();
                for snapshot in history {
                    snapshots
                        .entry(super::summary_edits::snapshot_id(snapshot))
                        .or_insert_with(|| snapshot.clone());
                }
            }
            let version = (change.at, device.as_str(), id.as_str());
            if self
                .items
                .get(&change.key)
                .is_none_or(|old| version > old.version())
            {
                self.items.insert(
                    change.key,
                    Register {
                        at: change.at,
                        device: device.clone(),
                        id: id.clone(),
                        value: change.value,
                    },
                );
            }
        }
    }
    fn values(&self) -> Items {
        self.items
            .iter()
            .filter_map(|(key, register)| {
                let mut value = register.value.clone()?;
                if let Some(snapshots) = self.summary_history.get(key)
                    && let Some(history) = value.get_mut("history").and_then(Value::as_array_mut)
                {
                    let present: BTreeSet<_> = history
                        .iter()
                        .map(super::summary_edits::snapshot_id)
                        .collect();
                    history.extend(
                        snapshots
                            .iter()
                            .filter(|(id, _)| !present.contains(*id))
                            .map(|(_, snapshot)| snapshot.clone()),
                    );
                }
                Some((key.clone(), value))
            })
            .collect()
    }
    fn next_time(&self) -> io::Result<u64> {
        let now = chrono::Utc::now()
            .timestamp_nanos_opt()
            .ok_or_else(|| invalid("Invalid state clock"))?;
        let now = u64::try_from(now).map_err(|_| invalid("Invalid state clock"))? | (1 << 63);
        let last = self.items.values().map(|r| r.at).max().unwrap_or(0);
        Ok(now.max(
            last.checked_add(1)
                .ok_or_else(|| invalid("State clock exhausted"))?,
        ))
    }
}
fn summary_history<'a>(
    store: &str,
    key: &[String],
    value: &'a Option<Value>,
) -> Option<&'a [Value]> {
    if store != super::summary_edits::FILE || !matches!(key, [kind, _] if kind == "edits") {
        return None;
    }
    let value = value.as_ref()?;
    if super::summary_edits::Edit::deserialize(value).is_err() {
        return None;
    }
    value["history"].as_array().map(Vec::as_slice)
}
fn hash(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}
struct Blake3Writer(blake3::Hasher);
impl io::Write for Blake3Writer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.update(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
fn hash_json<T: Serialize>(value: &T) -> io::Result<String> {
    let mut writer = Blake3Writer(blake3::Hasher::new());
    serde_json::to_writer(&mut writer, value)?;
    Ok(writer.0.finalize().to_hex().to_string())
}
fn absent(error: io::Error) -> io::Result<Option<std::sync::Arc<[u8]>>> {
    if error.kind() == io::ErrorKind::NotFound {
        Ok(None)
    } else {
        Err(error)
    }
}
fn read_optional(path: &Path) -> io::Result<Option<std::sync::Arc<[u8]>>> {
    store_io::read_bounded(path, super::file_reads::SUMMARY_MAX)
        .map(|bytes| Some(std::sync::Arc::from(bytes)))
        .or_else(absent)
}
fn parse(bytes: &[u8]) -> io::Result<Value> {
    Ok(serde_json::from_slice(
        bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes),
    )?)
}
fn meeting_store(store: &str) -> bool {
    let Some(stem) = store.strip_suffix(".json") else {
        return false;
    };
    stem == "all"
        || super::persistence::is_live_ask_key(stem)
        || super::persistence::is_company_ask_key(stem)
        || stem.split_once('-').is_some_and(|(a, b)| {
            !a.is_empty() && !b.is_empty() && a.bytes().chain(b.bytes()).all(|c| c.is_ascii_digit())
        })
}
fn report_store(store: &str) -> bool {
    store
        .strip_prefix("checks/")
        .and_then(|s| s.strip_suffix(".json"))
        .is_some_and(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok_and(|d| d.to_string() == s))
}
fn chat_bucket_store(store: &str) -> bool {
    store
        .strip_prefix("chats/b-")
        .and_then(|s| s.strip_suffix(".json"))
        .is_some_and(|hex| hex.len() == 2 && u8::from_str_radix(hex, 16).is_ok_and(|n| n < 64))
}
pub(super) fn flat_store(store: &str) -> bool {
    matches!(
        store,
        "people/graph.json" | "people/meeting-links.json" | "organizations.json"
    ) || chat_bucket_store(store)
}
fn supported(store: &str) -> bool {
    meeting_store(store)
        || report_store(store)
        || flat_store(store)
        || matches!(
            store,
            "projects.json"
                | "companies.json"
                | "task-overrides.json"
                | super::summary_edits::FILE
                | "tasks-settings.json"
                | "agent-instructions.json"
                | "memory/records.json"
                | "memory/legacy.json"
                | "checks/triage.json"
                | "checks/state.json"
        )
}
fn relative_state_path(root: &Path, path: &Path) -> io::Result<String> {
    Ok(path
        .strip_prefix(root)
        .map_err(|_| invalid("Invalid journal path"))?
        .to_string_lossy()
        .replace('\\', "/"))
}
/// The wall clock in the nanosecond unit of every journal change timestamp.
fn clock_nanos() -> io::Result<u64> {
    let now = chrono::Utc::now()
        .timestamp_nanos_opt()
        .ok_or_else(|| invalid("Invalid state clock"))?;
    u64::try_from(now).map_err(|_| invalid("Invalid state clock"))
}
/// Legacy seeds dated after `reference` take that instant as their change version. The payload
/// keeps its original timestamp, and the v3 clock check still applies to every change.
/// Clock-flagged edits already sort above every legacy seed, so they are returned unchanged.
fn normalize_seed_time(at: u64, reference: u64) -> u64 {
    if at & CLOCK_FLAG == 0 {
        at.min(reference)
    } else {
        at
    }
}
fn check_v3_change_time(at: u64) -> io::Result<()> {
    let now = clock_nanos()?;
    let max = now
        .checked_add(V3_MAX_FUTURE_NANOS)
        .ok_or_else(|| invalid("Invalid state clock"))?;
    let raw = at & !CLOCK_FLAG;
    if raw > max {
        return Err(invalid("Journal timestamp is too far in the future"));
    }
    Ok(())
}
fn read_journal_with_bytes(
    root: &Path,
    path: &Path,
    owner: &str,
    store: Option<&str>,
    trust: Option<&super::workspace_trust::LoadedTrust>,
) -> io::Result<(Vec<u8>, String, Journal)> {
    let bytes = store_io::read_bounded(path, super::file_reads::JOURNAL_MAX)?;
    let rel = relative_state_path(root, path)?;
    let journal = parse_journal_with_trust(&bytes, owner, store, &rel, trust)?;
    Ok((bytes, rel, journal))
}

fn read_journal_checked(
    root: &Path,
    path: &Path,
    owner: &str,
    store: Option<&str>,
    trust: Option<&super::workspace_trust::LoadedTrust>,
) -> io::Result<Journal> {
    read_journal_with_bytes(root, path, owner, store, trust).map(|(_, _, journal)| journal)
}
fn parse_journal_envelope(bytes: &[u8], owner: &str, store: Option<&str>) -> io::Result<Journal> {
    let j: Journal = serde_json::from_slice(bytes)?;
    if j.device != owner
        || !device::valid_id(owner)
        || !device::valid_id(&j.id)
        || !supported(&j.store)
        || store.is_some_and(|s| s != j.store)
    {
        return Err(invalid("Invalid device journal, schema or checksum"));
    }
    for change in &j.changes {
        if change.key.is_empty() || change.key.len() > 3 {
            return Err(invalid("Invalid state item key"));
        }
    }
    Ok(j)
}
fn parse_journal(bytes: &[u8], owner: &str, store: Option<&str>) -> io::Result<Journal> {
    let j = parse_journal_envelope(bytes, owner, store)?;
    if j.version != 2
        || j.workspace_id.is_some()
        || j.signature.is_some()
        || j.checksum != j.checksum()?
    {
        return Err(invalid("Invalid device journal, schema or checksum"));
    }
    Ok(j)
}
/// Returns true when `bytes` parse as a valid unsigned v2 journal owned by `owner`.
pub(super) fn is_valid_v2_journal(bytes: &[u8], owner: &str) -> bool {
    parse_journal(bytes, owner, None).is_ok()
}
fn parse_journal_with_trust(
    bytes: &[u8],
    owner: &str,
    store: Option<&str>,
    rel_path: &str,
    trust: Option<&super::workspace_trust::LoadedTrust>,
) -> io::Result<Journal> {
    let Some(trust) = trust else {
        return parse_journal(bytes, owner, store);
    };
    let j = parse_journal_envelope(bytes, owner, store)?;
    match j.version {
        2 => {
            if j.workspace_id.is_some() || j.signature.is_some() || j.checksum != j.checksum()? {
                return Err(invalid("Invalid device journal, schema or checksum"));
            }
            trust.verify_pinned_v2(rel_path, bytes)?;
            Ok(j)
        }
        3 => {
            let ws = j
                .workspace_id
                .ok_or_else(|| invalid("v3 journal missing workspace id"))?;
            let sig = j
                .signature
                .as_deref()
                .ok_or_else(|| invalid("v3 journal missing signature"))?;
            if j.changes.len() > V3_MAX_CHANGES {
                return Err(invalid("v3 journal exceeds change limit"));
            }
            for change in &j.changes {
                check_v3_change_time(change.at)?;
            }
            if j.checksum != j.checksum()? {
                return Err(invalid("Invalid v3 journal checksum"));
            }
            trust.verify_journal_v3(ws, &j.device, rel_path, bytes, &j.signing_bytes()?, sig)?;
            Ok(j)
        }
        _ => Err(invalid("Unsupported journal version")),
    }
}
/// Pins a target device's verified v3 and genesis-pinned v2 journals through shared discovery.
pub(super) fn collect_v3_pins_for_device(
    root: &Path,
    trust: &super::workspace_trust::LoadedTrust,
    device_id: &str,
    mut on_pin: impl FnMut(&str, &[u8], &str) -> io::Result<()>,
) -> io::Result<BTreeMap<String, String>> {
    let mut pins = BTreeMap::new();
    visit_journals(
        root,
        None,
        None,
        Some(device_id),
        Some(trust),
        |rel_path, bytes, _| {
            let digest = hash(bytes);
            on_pin(rel_path, bytes, &digest)?;
            pins.insert(rel_path.to_owned(), digest);
            Ok(())
        },
        |_, _, _| Ok(()),
    )?;
    Ok(pins)
}
fn entries(path: &Path) -> io::Result<Vec<std::sync::Arc<fs::DirEntry>>> {
    store_io::reject_reparse(path)?;
    super::file_reads::entries(path).map_err(|e| {
        if matches!(e.raw_os_error(), Some(32 | 33)) {
            e
        } else {
            invalid("Could not read the saved data")
        }
    })
}

#[derive(Default)]
struct JournalScanSummary {
    own_files: Vec<OwnJournalFile>,
    own_non_journals: usize,
    accepted_logical_bytes: u64,
    accepted_other_bytes: u64,
}

#[cfg(test)]
thread_local! {
    static LIVE_JOURNAL_BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static PEAK_JOURNAL_BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
struct JournalBytesGuard(usize);

#[cfg(test)]
impl JournalBytesGuard {
    fn track(len: usize) -> Self {
        LIVE_JOURNAL_BYTES.with(|live| {
            let next = live.get() + len;
            live.set(next);
            PEAK_JOURNAL_BYTES.with(|peak| {
                if next > peak.get() {
                    peak.set(next);
                }
            });
        });
        Self(len)
    }
}

#[cfg(test)]
impl Drop for JournalBytesGuard {
    fn drop(&mut self) {
        LIVE_JOURNAL_BYTES.with(|live| live.set(live.get() - self.0));
    }
}

#[cfg(test)]
pub(crate) fn reset_peak_journal_bytes() {
    LIVE_JOURNAL_BYTES.with(|live| live.set(0));
    PEAK_JOURNAL_BYTES.with(|peak| peak.set(0));
}

#[cfg(test)]
pub(crate) fn peak_journal_bytes() -> usize {
    PEAK_JOURNAL_BYTES.with(std::cell::Cell::get)
}
#[cfg(test)]
thread_local! {
    static PUBLISH_FAIL_AT_CHUNK: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}
#[cfg(test)]
fn arm_publish_fail_at_chunk(index: usize) {
    PUBLISH_FAIL_AT_CHUNK.set(Some(index));
}
#[cfg(test)]
fn check_publish_chunk_fault() -> io::Result<()> {
    PUBLISH_FAIL_AT_CHUNK.with(|remaining| {
        if let Some(n) = remaining.get() {
            if n == 0 {
                remaining.set(None);
                return Err(invalid("Injected mid-chunk publish failure"));
            }
            remaining.set(Some(n - 1));
        }
        Ok(())
    })
}

/// Streams verified original journals one at a time without buffering the workspace.
type StateFolder = (String, String, PathBuf);
/// Checks per-store physical byte limits and per-directory entry limits from metadata before any journal file is read.
fn preflight_state_folders(
    root: &Path,
    store: Option<&str>,
    own: Option<&str>,
    scan_owner: Option<&str>,
    refreshing: bool,
) -> io::Result<(Vec<StateFolder>, Vec<OwnJournalFile>)> {
    let store_hash = store.map(|s| hash(s.as_bytes()));
    let mut owner_folders: Vec<(String, String, PathBuf)> = Vec::new();
    for owner in entries(&root.join("state"))? {
        let name = owner.file_name().to_string_lossy().into_owned();
        if scan_owner.is_some_and(|id| id != name)
            || !device::valid_id(&name)
            || !super::file_reads::directory(&owner.path())
        {
            continue;
        }
        match store_hash.as_deref() {
            Some(expected) => {
                if refreshing
                    && !entries(&owner.path())?
                        .iter()
                        .any(|entry| entry.file_name().to_str() == Some(expected))
                {
                    continue;
                }
                owner_folders.push((name, expected.to_string(), owner.path().join(expected)));
            }
            None => {
                for folder in entries(&owner.path())? {
                    if super::file_reads::directory(&folder.path()) {
                        owner_folders.push((
                            name.clone(),
                            folder.file_name().to_string_lossy().into_owned(),
                            folder.path(),
                        ));
                    }
                }
            }
        }
    }
    let mut originals_physical: BTreeMap<String, u64> = BTreeMap::new();
    let mut own_files = Vec::new();
    for (name, folder_hash, folder_path) in &owner_folders {
        for entry in entries(folder_path)? {
            if entry.path().extension().is_none_or(|e| e != "json") {
                continue;
            }
            let mut bytes = 0;
            if let Ok(meta) = super::file_reads::checked_metadata(&entry.path()) {
                bytes = meta.len();
                let physical = originals_physical.entry(folder_hash.clone()).or_default();
                *physical = physical
                    .checked_add(bytes)
                    .filter(|n| *n <= super::file_reads::STORE_MAX)
                    .ok_or_else(|| invalid("Store byte limit exceeded"))?;
            }
            if own.is_some_and(|id| id == name) {
                own_files.push(OwnJournalFile {
                    id: entry
                        .file_name()
                        .to_string_lossy()
                        .strip_suffix(".json")
                        .unwrap_or_default()
                        .into(),
                    path: entry.path(),
                    bytes,
                });
            }
        }
    }
    Ok((owner_folders, own_files))
}
/// Collects BLAKE3 pins for valid v2 journals using per-store byte limits and per-directory entry limits.
pub(super) fn collect_v2_pins(root: &Path) -> io::Result<BTreeMap<String, String>> {
    let mut pins = BTreeMap::new();
    if !root.join("state").try_exists()? {
        return Ok(pins);
    }
    visit_journals(
        root,
        None,
        None,
        None,
        None,
        |rel_path, bytes, _| {
            pins.insert(rel_path.to_owned(), hash(bytes));
            Ok(())
        },
        |_, _, _| Ok(()),
    )?;
    Ok(pins)
}
/// Splits a validated `state/<owner>/<store_hash>/<file>.json` pin path into its components.
fn split_pinned_rel_path(rel_path: &str) -> Option<(&str, &str, &str)> {
    let rest = rel_path.strip_prefix("state/")?;
    let (owner, rest) = rest.split_once('/')?;
    let (folder_hash, file_name) = rest.split_once('/')?;
    if file_name.contains('/') || !file_name.ends_with(".json") || !device::valid_id(owner) {
        return None;
    }
    Some((owner, folder_hash, file_name))
}
fn incomplete_history_error(rel_path: &str, detail: &str) -> io::Error {
    invalid(&format!(
        "revoked device history incomplete ({rel_path}): {detail}"
    ))
}
fn read_verified_retained_blob(
    root: &Path,
    owner: &str,
    folder_hash: &str,
    rel_path: &str,
    expected_digest: &str,
    store: Option<&str>,
    trust: &super::workspace_trust::LoadedTrust,
) -> io::Result<(Vec<u8>, Journal)> {
    let blob_path = super::workspace_trust::retained_blob_path(root, expected_digest)
        .map_err(|_| incomplete_history_error(rel_path, "invalid retained digest"))?;
    let raw = store_io::read_bounded(&blob_path, super::file_reads::JOURNAL_MAX)
        .map_err(|_| incomplete_history_error(rel_path, "missing or unreadable retained blob"))?;
    if hash(&raw) != expected_digest {
        return Err(incomplete_history_error(
            rel_path,
            "retained blob digest mismatch",
        ));
    }
    let journal = parse_journal_with_trust(&raw, owner, store, rel_path, Some(trust))
        .map_err(|e| incomplete_history_error(rel_path, &e.to_string()))?;
    if hash(journal.store.as_bytes()) != folder_hash {
        return Err(incomplete_history_error(
            rel_path,
            "retained blob store does not match state directory",
        ));
    }
    Ok((raw, journal))
}
/// Physical scan limits and accepted logical bytes are tracked separately per store so rejected
/// or unpinned replacements never charge the logical total and discovery never shares one budget.
/// A per-store metadata pass checks byte and entry limits before opening any journal file.
/// For revoked devices, each signed pin replays exactly once from a matching original file or,
/// when absent or mismatched, from its digest-verified retained blob under `state/retained-v1`.
fn visit_journals(
    root: &Path,
    store: Option<&str>,
    own: Option<&str>,
    scan_owner: Option<&str>,
    trust: Option<&super::workspace_trust::LoadedTrust>,
    mut on_verified: impl FnMut(&str, &[u8], Journal) -> io::Result<()>,
    mut on_unreadable: impl FnMut(PathBuf, String, io::Error) -> io::Result<()>,
) -> io::Result<JournalScanSummary> {
    let (owner_folders, own_files) = preflight_state_folders(
        root,
        store,
        own,
        scan_owner,
        super::file_reads::refreshing(),
    )?;
    let store_hash = store.map(|s| hash(s.as_bytes()));
    let mut revoked_pins: BTreeMap<&str, (&str, &str, &str)> = BTreeMap::new();
    if let Some(loaded) = trust {
        for (rel, digest) in &loaded.roster.revoked_pins {
            let Some((owner, folder_hash, _)) = split_pinned_rel_path(rel) else {
                return Err(incomplete_history_error(rel, "unsupported pin path"));
            };
            if scan_owner.is_some_and(|id| id != owner)
                || store_hash.as_deref().is_some_and(|h| h != folder_hash)
            {
                continue;
            }
            revoked_pins.insert(rel.as_str(), (owner, folder_hash, digest.as_str()));
        }
    }
    let mut replayed_pins: BTreeSet<String> = BTreeSet::new();
    let mut summary = JournalScanSummary {
        own_files,
        ..JournalScanSummary::default()
    };
    let mut logical_bytes: BTreeMap<String, u64> = BTreeMap::new();
    let mut logical_entries: BTreeMap<(String, String), usize> = BTreeMap::new();
    let charge_accepted = |summary: &mut JournalScanSummary,
                           logical_bytes: &mut BTreeMap<String, u64>,
                           logical_entries: &mut BTreeMap<(String, String), usize>,
                           folder_hash: &str,
                           device: &str,
                           len: u64|
     -> io::Result<()> {
        let count = logical_entries
            .entry((device.to_owned(), folder_hash.to_owned()))
            .or_default();
        *count = count
            .checked_add(1)
            .filter(|n| *n <= super::file_reads::ENTRIES_MAX)
            .ok_or_else(|| invalid("Store entry limit exceeded"))?;
        let logical = logical_bytes.entry(folder_hash.to_owned()).or_default();
        *logical = logical
            .checked_add(len)
            .filter(|n| *n <= super::file_reads::STORE_MAX)
            .ok_or_else(|| invalid("Store byte limit exceeded"))?;
        summary.accepted_logical_bytes = summary.accepted_logical_bytes.saturating_add(len);
        if !own.is_some_and(|id| id == device) {
            summary.accepted_other_bytes = summary.accepted_other_bytes.saturating_add(len);
        }
        Ok(())
    };
    for (name, folder_hash, folder_path) in owner_folders {
        for entry in entries(&folder_path)? {
            if entry.path().extension().is_none_or(|e| e != "json") {
                if own == Some(name.as_str()) {
                    summary.own_non_journals += 1;
                }
                continue;
            }
            let path = entry.path();
            let verified = read_journal_with_bytes(root, &path, &name, store, trust).and_then(
                |(raw, rel_path, journal)| {
                    if hash(journal.store.as_bytes()) == folder_hash {
                        Ok((raw, rel_path, journal))
                    } else {
                        Err(invalid("Journal store does not match state directory"))
                    }
                },
            );
            match verified {
                Ok((raw, rel_path, journal)) => {
                    if let Some((_, _, expected_digest)) = revoked_pins.get(rel_path.as_str())
                        && (hash(&raw) != *expected_digest
                            || !replayed_pins.insert(rel_path.clone()))
                    {
                        continue;
                    }
                    #[cfg(test)]
                    let _guard = JournalBytesGuard::track(raw.len());
                    charge_accepted(
                        &mut summary,
                        &mut logical_bytes,
                        &mut logical_entries,
                        &folder_hash,
                        &journal.device,
                        raw.len() as u64,
                    )?;
                    on_verified(&rel_path, &raw, journal)?;
                }
                Err(error) => {
                    let is_pinned = relative_state_path(root, &path)
                        .ok()
                        .is_some_and(|rel| revoked_pins.contains_key(rel.as_str()));
                    if !is_pinned {
                        on_unreadable(path, name.clone(), error)?;
                    }
                }
            }
        }
    }
    if let Some(loaded) = trust {
        for (&rel_path, &(owner, folder_hash, expected_digest)) in &revoked_pins {
            if replayed_pins.contains(rel_path) {
                continue;
            }
            let (raw, journal) = read_verified_retained_blob(
                root,
                owner,
                folder_hash,
                rel_path,
                expected_digest,
                store,
                loaded,
            )?;
            #[cfg(test)]
            let _guard = JournalBytesGuard::track(raw.len());
            charge_accepted(
                &mut summary,
                &mut logical_bytes,
                &mut logical_entries,
                folder_hash,
                &journal.device,
                raw.len() as u64,
            )?;
            replayed_pins.insert(rel_path.to_owned());
            on_verified(rel_path, &raw, journal)?;
        }
    }
    summary
        .own_files
        .sort_by(|a, b| a.id.cmp(&b.id).then_with(|| a.path.cmp(&b.path)));
    Ok(summary)
}

fn read_view(root: &Path, store: &str, own: &str) -> io::Result<View> {
    let mut failed = BTreeSet::new();
    loop {
        if let Some(view) = read_view_once(root, store, own, &mut failed)? {
            return Ok(view);
        }
    }
}
/// Compaction can remove a journal before or during its read, after publishing a replacement. A
/// first failure therefore asks for a new listing (`None`). A journal that is still listed and
/// fails again is reported as unreadable.
fn read_view_once(
    root: &Path,
    store: &str,
    own: &str,
    failed: &mut BTreeSet<PathBuf>,
) -> io::Result<Option<View>> {
    let mut view = View::default();
    let mut legacy_bytes = 0u64;
    for path in legacy_sources(root, store)? {
        if let Ok(meta) = super::file_reads::checked_metadata(&path) {
            legacy_bytes = legacy_bytes
                .checked_add(meta.len())
                .filter(|n| *n <= super::file_reads::STORE_MAX)
                .ok_or_else(|| invalid("Store byte limit exceeded"))?;
        }
    }
    let trust = super::workspace_trust::load_if_enrolled(root)?;
    let mut again = false;
    let mut own_bad = false;
    let mut warnings = Vec::new();
    let summary = visit_journals(
        root,
        Some(store),
        Some(own),
        None,
        trust.as_ref(),
        |_, _, journal| {
            view.merge_owned(journal);
            Ok(())
        },
        |path, owner, error| {
            if failed.insert(path.clone()) {
                super::file_reads::forget(&path);
                again = true;
            } else {
                super::file_reads::error(&path, &error);
                own_bad |= owner == own;
                warnings.push(format!(
                    "Unreadable or incomplete device state for {store}; original files were retained"
                ));
            }
            Ok(())
        },
    )?;
    view.own_bad = own_bad;
    view.warnings = warnings;
    legacy_bytes
        .checked_add(summary.accepted_logical_bytes)
        .filter(|n| *n <= super::file_reads::STORE_MAX)
        .ok_or_else(|| invalid("Store byte limit exceeded"))?;
    view.own_files = summary.own_files;
    view.own_non_journals = summary.own_non_journals;
    view.other_bytes = legacy_bytes + summary.accepted_other_bytes;
    Ok((!again).then_some(view))
}

type CompactOrder = (u64, String, std::cmp::Reverse<usize>);
#[derive(Clone)]
struct CompactChange {
    change: Change,
    bytes: usize,
}
struct InputJournal {
    path: PathBuf,
    journal: Journal,
    bytes: u64,
}
struct ChunkPlan {
    changes: Vec<CompactChange>,
    sources: BTreeSet<String>,
    len: usize,
}
impl ChunkPlan {
    fn new(shell: usize) -> Self {
        Self {
            changes: Vec::new(),
            sources: BTreeSet::new(),
            len: shell,
        }
    }
    fn fits(&self, bytes: usize, count: usize) -> bool {
        self.len + bytes + usize::from(count > 0) <= super::file_reads::JOURNAL_MAX as usize
    }
    fn add_change(&mut self, change: CompactChange) {
        self.len += change.bytes + usize::from(!self.changes.is_empty());
        self.changes.push(change);
    }
    fn add_source(&mut self, source: String, bytes: usize) {
        self.len += bytes + usize::from(!self.sources.is_empty());
        self.sources.insert(source);
    }
}
enum CompactStage {
    Chunk,
    Published,
    Unlinked,
}
fn own_files(inputs: &[InputJournal]) -> Vec<OwnJournalFile> {
    inputs
        .iter()
        .map(|input| OwnJournalFile {
            path: input.path.clone(),
            id: input.journal.id.clone(),
            bytes: input.bytes,
        })
        .collect()
}
fn plan_compaction<'a>(
    store: &str,
    own: &str,
    trust: Option<&super::workspace_trust::LoadedTrust>,
    inputs: impl Iterator<Item = (&'a String, &'a Vec<Change>, &'a BTreeSet<String>)>,
) -> io::Result<Vec<ChunkPlan>> {
    let mut by_key: BTreeMap<Key, Vec<(CompactOrder, Change)>> = BTreeMap::new();
    let mut sources = BTreeSet::new();
    for (id, changes, markers) in inputs {
        sources.extend(markers.iter().cloned());
        for (index, change) in changes.iter().enumerate() {
            by_key.entry(change.key.clone()).or_default().push((
                (change.at, id.clone(), std::cmp::Reverse(index)),
                change.clone(),
            ));
        }
    }
    let mut selected = Vec::new();
    for versions in by_key.values_mut() {
        versions.sort_by(|a, b| a.0.cmp(&b.0));
        let winner = versions
            .last()
            .ok_or_else(|| invalid("Missing state register"))?;
        selected.push((winner.0.clone(), winner.1.clone()));
        if store != super::summary_edits::FILE {
            continue;
        }
        let mut kept: BTreeSet<String> = summary_history(store, &winner.1.key, &winner.1.value)
            .unwrap_or_default()
            .iter()
            .map(super::summary_edits::snapshot_id)
            .collect();
        for (order, change) in versions[..versions.len() - 1].iter().rev() {
            let ids: Vec<_> = summary_history(store, &change.key, &change.value)
                .unwrap_or_default()
                .iter()
                .map(super::summary_edits::snapshot_id)
                .collect();
            if ids.iter().any(|id| !kept.contains(id)) {
                kept.extend(ids);
                selected.push((order.clone(), change.clone()));
            }
        }
    }
    selected.sort_by(|a, b| a.0.cmp(&b.0));
    let shell = serde_json::to_vec(&Journal {
        version: if trust.is_some() { 3 } else { 2 },
        workspace_id: trust.map(|t| t.workspace_id()),
        device: own.into(),
        id: "0".repeat(32),
        store: store.into(),
        changes: Vec::new(),
        sources: BTreeSet::new(),
        checksum: "0".repeat(64),
        signature: trust.map(|_| "0".repeat(128)),
    })?
    .len();
    let cap = super::file_reads::JOURNAL_MAX as usize;
    let selected_empty = selected.is_empty();
    let mut prepared = Vec::new();
    for (_order, change) in selected {
        let bytes = serde_json::to_vec(&change)?.len();
        if shell + bytes > cap {
            return Err(invalid("A state change exceeds the journal limit"));
        }
        prepared.push(CompactChange { change, bytes });
    }
    let max_changes = trust.is_some().then_some(V3_MAX_CHANGES);
    let mut chunks = if selected_empty && sources.is_empty() {
        Vec::new()
    } else {
        vec![ChunkPlan::new(shell)]
    };
    for change in prepared {
        if !chunks.last().is_some_and(|chunk| {
            max_changes.is_none_or(|cap| chunk.changes.len() < cap)
                && chunk.fits(change.bytes, chunk.changes.len())
        }) {
            chunks.push(ChunkPlan::new(shell));
        }
        chunks
            .last_mut()
            .ok_or_else(|| invalid("Missing journal chunk"))?
            .add_change(change);
    }
    for source in sources {
        let bytes = serde_json::to_vec(&source)?.len();
        if shell + bytes > cap {
            return Err(invalid("A state source exceeds the journal limit"));
        }
        let mut target = None;
        for (index, chunk) in chunks.iter_mut().enumerate() {
            if chunk.fits(bytes, chunk.sources.len()) {
                target = Some(index);
                break;
            }
        }
        let index = match target {
            Some(index) => index,
            None => {
                chunks.push(ChunkPlan::new(shell));
                chunks.len() - 1
            }
        };
        chunks[index].add_source(source, bytes);
    }
    Ok(chunks)
}
/// Ids of the journals that must stay for the rest to be redundant. Each winning change, summary
/// snapshot and source belongs to the highest id that holds it, so removing any other journal
/// loses nothing. Files that share an id are kept or removed together.
fn needed_journals(store: &str, inputs: &[InputJournal]) -> BTreeSet<String> {
    let mut winners: BTreeMap<&Key, (u64, &str)> = BTreeMap::new();
    let mut snapshots: BTreeMap<(&Key, String), &str> = BTreeMap::new();
    let mut sources: BTreeMap<&str, &str> = BTreeMap::new();
    for InputJournal { journal, .. } in inputs {
        let id = journal.id.as_str();
        for change in &journal.changes {
            let winner = winners.entry(&change.key).or_insert((change.at, id));
            *winner = (*winner).max((change.at, id));
            for snapshot in summary_history(store, &change.key, &change.value).unwrap_or_default() {
                let holder = snapshots
                    .entry((&change.key, super::summary_edits::snapshot_id(snapshot)))
                    .or_insert(id);
                *holder = (*holder).max(id);
            }
        }
        for source in &journal.sources {
            let holder = sources.entry(source.as_str()).or_insert(id);
            *holder = (*holder).max(id);
        }
    }
    winners
        .into_values()
        .map(|(_, id)| id)
        .chain(snapshots.into_values())
        .chain(sources.into_values())
        .map(str::to_owned)
        .collect()
}
/// The changes and sources of a compaction plan as sets, because order and chunking can differ.
fn compaction_contents(chunks: Vec<ChunkPlan>) -> io::Result<(BTreeSet<String>, BTreeSet<String>)> {
    let mut changes = BTreeSet::new();
    let mut sources = BTreeSet::new();
    for chunk in chunks {
        for prepared in &chunk.changes {
            changes.insert(hash_json(&prepared.change)?);
        }
        sources.extend(chunk.sources);
    }
    Ok((changes, sources))
}
/// An interruption can leave the old and new files together, so both must fit the read limits.
fn compact_store(
    root: &Path,
    store: &str,
    own: &str,
    other_bytes: u64,
    force: bool,
    mut stopped: impl FnMut(CompactStage) -> io::Result<()>,
) -> io::Result<Vec<OwnJournalFile>> {
    let _trust_lock = super::workspace_trust::trust_read_lock(root)?;
    let trust = super::workspace_trust::load_if_enrolled(root)?;
    let folder = root.join("state").join(own).join(hash(store.as_bytes()));
    let mut inputs = Vec::new();
    let listing = entries(&folder)?;
    let total_inputs = listing.len();
    for entry in listing {
        if entry.path().extension().is_none_or(|e| e != "json") {
            continue;
        }
        let bytes = store_io::read_bounded(&entry.path(), super::file_reads::JOURNAL_MAX)?;
        let rel = relative_state_path(root, &entry.path())?;
        let journal = parse_journal_with_trust(&bytes, own, Some(store), &rel, trust.as_ref())?;
        inputs.push(InputJournal {
            path: entry.path(),
            journal,
            bytes: bytes.len() as u64,
        });
    }
    inputs.sort_by(|a, b| a.journal.id.cmp(&b.journal.id));
    let current_bytes = inputs.iter().map(|input| input.bytes).sum::<u64>();
    let max = inputs
        .iter()
        .map(|input| input.journal.id.as_str())
        .max()
        .map(str::to_owned);
    if trust.is_some() && inputs.iter().any(|input| input.journal.version == 2) {
        return Ok(own_files(&inputs));
    }
    let count_trigger = inputs.len() >= COMPACT_FILES;
    let byte_trigger = current_bytes >= COMPACT_BYTES;
    if inputs.is_empty() || !force && !count_trigger && !byte_trigger {
        return Ok(own_files(&inputs));
    }
    let chunks = plan_compaction(
        store,
        own,
        trust.as_ref(),
        inputs.iter().map(|input| {
            let j = &input.journal;
            (&j.id, &j.changes, &j.sources)
        }),
    )?;
    let max = max.ok_or_else(|| invalid("Missing device journal"))?;
    let mut next = u128::from_str_radix(&max, 16).map_err(|_| invalid("Invalid device journal"))?;
    let mut publications = Vec::new();
    for mut plan in chunks {
        next = next
            .checked_add(1)
            .ok_or_else(|| invalid("Journal identities exhausted"))?;
        let id = format!("{next:032x}");
        plan.changes.reverse();
        let mut journal = Journal {
            version: if trust.is_some() { 3 } else { 2 },
            workspace_id: trust.as_ref().map(|t| t.workspace_id()),
            device: own.into(),
            id: id.clone(),
            store: store.into(),
            changes: plan
                .changes
                .into_iter()
                .map(|prepared| prepared.change)
                .collect(),
            sources: plan.sources,
            checksum: String::new(),
            signature: None,
        };
        journal.checksum = journal.checksum()?;
        if let Some(trust) = &trust {
            if journal.changes.len() > V3_MAX_CHANGES {
                return Err(invalid("v3 journal exceeds change limit"));
            }
            for change in &journal.changes {
                check_v3_change_time(change.at)?;
            }
            journal.signature = Some(trust.sign_journal_v3(&journal.signing_bytes()?)?);
        }
        let bytes = journal.bytes()?;
        if bytes.len() != plan.len {
            return Err(invalid("Journal compaction sizing failed"));
        }
        publications.push((folder.join(format!("{id}.json")), journal, bytes));
    }
    let compacted_bytes = publications
        .iter()
        .map(|(_, _, bytes)| bytes.len() as u64)
        .sum::<u64>();
    let useful = count_trigger && publications.len() * 2 <= inputs.len()
        || byte_trigger && compacted_bytes <= current_bytes - current_bytes / 4;
    let recoverable = other_bytes + current_bytes + compacted_bytes <= super::file_reads::STORE_MAX
        && total_inputs + publications.len() < super::file_reads::ENTRIES_MAX;
    if !recoverable || !force && !useful {
        return Ok(own_files(&inputs));
    }
    for (path, _, bytes) in publications.iter().rev() {
        store_io::publish(path, bytes)?;
        stopped(CompactStage::Chunk)?;
    }
    stopped(CompactStage::Published)?;
    for (path, journal, bytes) in &publications {
        let read = read_journal_checked(root, path, own, Some(store), trust.as_ref())?;
        if read.bytes()? != *bytes || read.checksum != journal.checksum {
            return Err(invalid("Journal compaction verification failed"));
        }
    }
    let mut kept = None;
    for input in &inputs {
        match fs::remove_file(&input.path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => kept = Some(error),
            _ => {}
        }
        stopped(CompactStage::Unlinked)?;
    }
    if let Some(error) = kept {
        return Err(error);
    }
    let mut result: Vec<_> = publications
        .into_iter()
        .map(|(path, journal, bytes)| OwnJournalFile {
            path,
            id: journal.id,
            bytes: bytes.len() as u64,
        })
        .collect();
    result.sort_by(|a, b| a.id.cmp(&b.id).then_with(|| a.path.cmp(&b.path)));
    Ok(result)
}

#[cfg(test)]
pub(super) fn compact_store_for_test(
    root: &Path,
    store: &str,
    own: &str,
    force: bool,
) -> io::Result<()> {
    let _lock = store_io::lock(
        &root
            .join("local/locks")
            .join(format!("{}.lock", hash(store.as_bytes()))),
    )?;
    compact_store(root, store, own, 0, force, |_| Ok(()))?;
    Ok(())
}

type JournalChunk = (String, Vec<Change>, BTreeSet<String>);
/// Splits changes into journal-sized chunks under `V3_MAX_CHANGES` and 4 MiB, attaching
/// `sources` only to the final chunk and assigning deterministic ids per `(base_id, index)`.
fn plan_journal_chunks(
    own: &str,
    store: &str,
    base_id: &str,
    changes: Vec<Change>,
    sources: BTreeSet<String>,
    trust_present: bool,
) -> io::Result<Vec<JournalChunk>> {
    let mut probe = Journal {
        version: if trust_present { 3 } else { 2 },
        workspace_id: trust_present.then(meetings_domain::Id::new_v7),
        device: own.into(),
        id: "0".repeat(32),
        store: store.into(),
        checksum: String::new(),
        sources: BTreeSet::new(),
        changes: Vec::new(),
        signature: trust_present.then(|| "0".repeat(128)),
    };
    probe.checksum = probe.checksum()?;
    let sources_len = serde_json::to_vec(&sources)?.len();
    let shell = probe.bytes()?.len() - 2 + sources_len;
    let max_bytes = super::file_reads::JOURNAL_MAX as usize;
    let mut chunks: Vec<Vec<Change>> = Vec::new();
    let mut current: Vec<Change> = Vec::new();
    let mut current_len = shell;
    for change in changes {
        let len = serde_json::to_vec(&change)?.len();
        if shell + len > max_bytes {
            return Err(invalid("A state change exceeds the journal limit"));
        }
        if !current.is_empty()
            && (current.len() >= V3_MAX_CHANGES || current_len + len + 1 > max_bytes)
        {
            chunks.push(std::mem::take(&mut current));
            current_len = shell;
        }
        current_len += len + 1;
        current.push(change);
    }
    if !current.is_empty() || chunks.is_empty() {
        chunks.push(current);
    }
    let last = chunks.len() - 1;
    let keep_base = chunks.len() == 1 && base_id.len() == 32;
    let mut planned = Vec::with_capacity(chunks.len());
    for (index, chunk) in chunks.into_iter().enumerate() {
        let id = if keep_base {
            base_id.to_owned()
        } else {
            hash(&serde_json::to_vec(&(base_id, index))?)[..32].to_owned()
        };
        let chunk_sources = if index == last {
            sources.clone()
        } else {
            BTreeSet::new()
        };
        planned.push((id, chunk, chunk_sources));
    }
    Ok(planned)
}
struct Session {
    root: PathBuf,
    store: String,
    own: String,
    _lock: Option<store_io::LockGuard>,
    _relay_mode_lock: Option<store_io::LockGuard>,
    preview: Option<std::sync::Arc<super::relay_preview::Preview>>,
    read_only: bool,
    view: View,
}
impl Session {
    fn open(root: &Path, store: &str) -> io::Result<Self> {
        Self::open_mode(root, store, false)
    }
    fn open_mode(root: &Path, store: &str, read_only: bool) -> io::Result<Self> {
        Self::open_mode_preview(root, store, read_only, true)
    }
    fn open_mode_preview(
        root: &Path,
        store: &str,
        read_only: bool,
        use_preview: bool,
    ) -> io::Result<Self> {
        let mut session = Self::open_before_import(root, store, read_only, use_preview)?;
        if !super::file_reads::refreshing() || !use_preview {
            session.import_legacy()?;
        }
        Ok(session)
    }
    fn open_before_import(
        root: &Path,
        store: &str,
        read_only: bool,
        use_preview: bool,
    ) -> io::Result<Self> {
        if !supported(store) {
            return Err(invalid("Unsupported shared store"));
        }
        let settings = if read_only {
            DeviceSettings::read_in(root)?
        } else {
            DeviceSettings::load_in(root)?
        };
        if !read_only && !super::file_reads::refreshing() {
            super::graph_version::record(root, &settings)?;
        }
        let own = settings.id;
        // This lock is machine-local. No peer lock is ever opened or synchronized.
        let lock = if read_only {
            None
        } else {
            Some(store_io::lock(
                &root
                    .join("local/locks")
                    .join(format!("{}.lock", hash(store.as_bytes()))),
            )?)
        };
        let view = read_view(root, store, &own)?;
        let relay_mode_lock = if matches!(super::CHANNEL, super::Channel::Dev)
            && !read_only
            && super::relay_preview::shared::domain(store).is_some()
            && root.join("local/relay/settings.json").try_exists()?
        {
            Some(store_io::lock(&root.join("local/relay/mode.lock"))?)
        } else {
            None
        };
        let preview = if use_preview && super::relay_preview::shared::domain(store).is_some() {
            super::relay_preview::get(root)?
        } else {
            None
        };
        let session = Self {
            root: root.to_owned(),
            store: store.into(),
            own,
            _lock: lock,
            _relay_mode_lock: relay_mode_lock,
            preview,
            read_only,
            view,
        };
        if session.view.own_bad && (!read_only || super::file_reads::refreshing()) {
            return Err(invalid(
                "Own journal is unreadable; refusing to edit or import",
            ));
        }
        Ok(session)
    }
    fn publish(&mut self, changes: Vec<Change>, sources: BTreeSet<String>) -> io::Result<()> {
        let base_id = hash(&serde_json::to_vec(&(
            &self.own,
            &self.store,
            &changes,
            &sources,
        ))?)[..32]
            .to_owned();
        self.publish_as(base_id, changes, sources)
    }
    /// Compaction installs every replacement before unlinking inputs. The final hard link
    /// can coexist with its temporary name. Only plan the exact output near capacity.
    fn fits_entry_budget(
        &self,
        chunks: &[JournalChunk],
        trust: Option<&super::workspace_trust::LoadedTrust>,
    ) -> io::Result<bool> {
        use super::file_reads::{ENTRIES_MAX, JOURNAL_MAX, STORE_MAX};
        let used = self.view.own_files.len() + self.view.own_non_journals;
        let remaining = ENTRIES_MAX.saturating_sub(used + chunks.len());
        /// Each pair of output chunks either fills a 4 MiB journal between them or
        /// contains 10,000 changes of at least 24 bytes each.
        const PAIR_BYTES: u64 = 24 * V3_MAX_CHANGES as u64;
        let bytes = self
            .view
            .own_files
            .iter()
            .map(|file| file.bytes)
            .sum::<u64>()
            + chunks.len() as u64 * JOURNAL_MAX;
        let max_outputs = 2 * (bytes.min(STORE_MAX) / PAIR_BYTES) as usize + 1;
        if remaining > max_outputs {
            return Ok(true);
        }
        let folder = self
            .root
            .join("state")
            .join(&self.own)
            .join(hash(self.store.as_bytes()));
        let _uncached = super::file_reads::Uncached::begin();
        let listing = entries(&folder)?;
        let pending: Vec<_> = chunks
            .iter()
            .filter(|(id, _, _)| {
                let name = format!("{id}.json");
                !listing
                    .iter()
                    .any(|entry| entry.file_name() == name.as_str())
            })
            .collect();
        if pending.is_empty() {
            return Ok(true);
        }
        let available = ENTRIES_MAX.saturating_sub(listing.len() + pending.len());
        if available < 2 {
            return Ok(false);
        }
        let journals = listing
            .iter()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
            .map(|path| {
                read_journal_checked(&self.root, &path, &self.own, Some(&self.store), trust)
            })
            .collect::<io::Result<Vec<_>>>()?;
        let inputs = journals
            .iter()
            .map(|j| (&j.id, &j.changes, &j.sources))
            .chain(
                pending
                    .into_iter()
                    .map(|(id, changes, sources)| (id, changes, sources)),
            );
        Ok(plan_compaction(&self.store, &self.own, trust, inputs)?.len() < available)
    }
    /// Removes this device's journals that its other journals fully hold, such as the inputs of
    /// a compaction that stopped before removing them. Returns whether any file was removed.
    /// The caller holds the workspace trust read lock. A device that is no longer active keeps
    /// every file, because its history is pinned to the exact originals.
    fn remove_held_journals(
        &mut self,
        trust: Option<&super::workspace_trust::LoadedTrust>,
    ) -> io::Result<bool> {
        if self.read_only
            || self.preview.is_some()
            || super::file_reads::refreshing()
            || self.view.own_bad
            || trust.is_some_and(|trust| !trust.is_local_active())
        {
            return Ok(false);
        }
        let folder = self
            .root
            .join("state")
            .join(&self.own)
            .join(hash(self.store.as_bytes()));
        let _uncached = super::file_reads::Uncached::begin();
        let listing = entries(&folder)?;
        let mut inputs = Vec::new();
        for entry in &listing {
            let path = entry.path();
            if path.extension().is_none_or(|ext| ext != "json") {
                continue;
            }
            let journal =
                read_journal_checked(&self.root, &path, &self.own, Some(&self.store), trust)?;
            let bytes = super::file_reads::checked_metadata(&path)?.len();
            inputs.push(InputJournal {
                path,
                journal,
                bytes,
            });
        }
        if trust.is_some() && inputs.iter().any(|input| input.journal.version == 2) {
            return Ok(false);
        }
        inputs.sort_by(|a, b| a.journal.id.cmp(&b.journal.id));
        let needed = needed_journals(&self.store, &inputs);
        let found = inputs.len();
        if inputs
            .iter()
            .any(|input| !needed.contains(&input.journal.id))
        {
            let contents = |all: bool| {
                plan_compaction(
                    &self.store,
                    &self.own,
                    trust,
                    inputs
                        .iter()
                        .map(|input| &input.journal)
                        .filter(|j| all || needed.contains(&j.id))
                        .map(|j| (&j.id, &j.changes, &j.sources)),
                )
                .and_then(compaction_contents)
            };
            if contents(true)? != contents(false)? {
                return Ok(false);
            }
            inputs.retain(|input| {
                needed.contains(&input.journal.id)
                    || fs::remove_file(&input.path)
                        .is_err_and(|error| error.kind() != io::ErrorKind::NotFound)
            });
        }
        self.view.own_files = own_files(&inputs);
        self.view.own_non_journals = listing.len() - found;
        Ok(inputs.len() < found)
    }
    /// Splits oversized edits at `V3_MAX_CHANGES` and 4 MiB using deterministic chunk ids so
    /// retries are byte-identical and already-committed chunks are recognized rather than
    /// conflicting. `sources` are attached only to the final chunk so a source marker commits
    /// only after every preceding chunk is on disk. Partial publication of a split edit is
    /// acceptable because LWW registers converge on retry.
    fn publish_as(
        &mut self,
        id: String,
        changes: Vec<Change>,
        sources: BTreeSet<String>,
    ) -> io::Result<()> {
        if self.read_only {
            return Err(invalid("Cannot publish a read-only state view"));
        }
        if changes.is_empty() && sources.is_empty() {
            return Ok(());
        }
        let _trust_lock = super::workspace_trust::trust_read_lock(&self.root)?;
        let trust = super::workspace_trust::load_if_enrolled(&self.root)?;
        let chunks = plan_journal_chunks(
            &self.own,
            &self.store,
            &id,
            changes,
            sources,
            trust.is_some(),
        )?;
        let fits = self.fits_entry_budget(&chunks, trust.as_ref())?
            || self.remove_held_journals(trust.as_ref()).unwrap_or(false)
                && self.fits_entry_budget(&chunks, trust.as_ref())?;
        if !fits {
            return Err(invalid("Store entry limit exceeded"));
        }
        let mut published_any = false;
        let publish_result = (|| -> io::Result<()> {
            for (chunk_id, chunk_changes, chunk_sources) in chunks {
                #[cfg(test)]
                check_publish_chunk_fault()?;
                let mut j = Journal {
                    version: if trust.is_some() { 3 } else { 2 },
                    workspace_id: trust.as_ref().map(|t| t.workspace_id()),
                    device: self.own.clone(),
                    id: chunk_id,
                    store: self.store.clone(),
                    changes: chunk_changes,
                    sources: chunk_sources,
                    checksum: String::new(),
                    signature: None,
                };
                j.checksum = j.checksum()?;
                if let Some(trust) = &trust {
                    if j.changes.len() > V3_MAX_CHANGES {
                        return Err(invalid("v3 journal exceeds change limit"));
                    }
                    for change in &j.changes {
                        check_v3_change_time(change.at)?;
                    }
                    j.signature = Some(trust.sign_journal_v3(&j.signing_bytes()?)?);
                }
                let path = self
                    .root
                    .join("state")
                    .join(&self.own)
                    .join(hash(self.store.as_bytes()))
                    .join(format!("{}.json", j.id));
                let bytes = j.bytes()?;
                if store_io::read_bounded(&path, super::file_reads::JOURNAL_MAX)
                    .is_ok_and(|existing| existing == bytes)
                {
                    if !self.view.own_files.iter().any(|file| file.id == j.id) {
                        self.view.own_files.push(OwnJournalFile {
                            path,
                            id: j.id.clone(),
                            bytes: bytes.len() as u64,
                        });
                    }
                    self.view.merge(&j);
                    continue;
                }
                let current_bytes = self.view.other_bytes.saturating_add(
                    self.view
                        .own_files
                        .iter()
                        .map(|file| file.bytes)
                        .sum::<u64>(),
                );
                if current_bytes
                    .checked_add(bytes.len() as u64)
                    .is_none_or(|total| total > super::file_reads::STORE_MAX)
                {
                    return Err(invalid("Store byte limit exceeded"));
                }
                let publish_result = store_io::publish(&path, &bytes);
                let installed = match &publish_result {
                    Ok(()) => true,
                    Err(_) => {
                        let _uncached = super::file_reads::Uncached::begin();
                        store_io::read_bounded(&path, super::file_reads::JOURNAL_MAX)
                            .is_ok_and(|existing| existing == bytes)
                    }
                };
                if installed {
                    if !self.view.own_files.iter().any(|file| file.id == j.id) {
                        self.view.own_files.push(OwnJournalFile {
                            path,
                            id: j.id.clone(),
                            bytes: bytes.len() as u64,
                        });
                    }
                    self.view.merge(&j);
                    published_any = true;
                }
                publish_result?;
            }
            Ok(())
        })();
        drop(_trust_lock);
        if published_any {
            if publish_result.is_ok() && self.compact_journals().is_err() {
                self.view
                    .warnings
                    .push("Could not compact device journals; original files were retained".into());
            }
            fence_local_mutation();
        }
        publish_result
    }
    /// Turning the relay preview off requires the exact files saved when it was turned on.
    fn compact_journals(&mut self) -> io::Result<()> {
        if self.read_only
            || self.preview.is_some()
            || super::file_reads::refreshing()
            || self.view.own_bad
            || self.view.own_files.len() < COMPACT_FILES
                && self
                    .view
                    .own_files
                    .iter()
                    .map(|file| file.bytes)
                    .sum::<u64>()
                    < COMPACT_BYTES
        {
            return Ok(());
        }
        self.view.own_files = compact_store(
            &self.root,
            &self.store,
            &self.own,
            self.view.other_bytes,
            false,
            |_| Ok(()),
        )?;
        Ok(())
    }
    /// The instant this device first imported `source`. It is written once, so retries and
    /// later sessions normalize the same seeds to the same version.
    fn import_instant(&self, source: &str) -> io::Result<u64> {
        let path = self
            .root
            .join("backups/sync-migration")
            .join(&self.own)
            .join(source)
            .join("import-at");
        if let Some(bytes) = read_optional(&path)? {
            return std::str::from_utf8(&bytes)
                .ok()
                .and_then(|text| text.parse().ok())
                .ok_or_else(|| invalid("Invalid migration import time"));
        }
        let now = clock_nanos()?;
        if !self.read_only && self.preview.is_none() {
            store_io::publish(&path, now.to_string().as_bytes())?;
        }
        Ok(now)
    }
    fn import_legacy(&mut self) -> io::Result<()> {
        for path in legacy_sources(&self.root, &self.store)? {
            let bytes = match read_optional(&path) {
                Ok(Some(bytes)) => bytes,
                Ok(None) => continue,
                Err(_) => {
                    self.view
                        .warnings
                        .push("Could not read a legacy state file; it was retained".into());
                    continue;
                }
            };
            let relative = path
                .strip_prefix(&self.root)
                .map_err(|_| invalid("Invalid migration source"))?;
            let source = migration_identity(relative, &bytes)?;
            self.import_source(relative, bytes, source, false)?;
        }
        Ok(())
    }
    fn import_source(
        &mut self,
        relative: &Path,
        bytes: std::sync::Arc<[u8]>,
        source: String,
        recovering: bool,
    ) -> io::Result<()> {
        if self
            .view
            .sources
            .contains(&format!("{}:{source}", self.own))
        {
            return Ok(());
        }
        let values = (|| {
            let value = if self.store == "memory/legacy.json" {
                let text = std::str::from_utf8(&bytes)
                    .map_err(|_| invalid("Legacy memory is not UTF-8"))?;
                json!({"documents": { hash(text.as_bytes()): text }})
            } else {
                let value = parse(&bytes)?;
                validate_legacy(&self.store, &value)?;
                value
            };
            legacy_items(
                &self.store,
                value,
                &format!("{}:{}", self.own, relative.to_string_lossy()),
            )
        })();
        let values = match values {
            Ok(values) => values,
            Err(_) => {
                self.view
                    .warnings
                    .push("Could not read a legacy state file; it was retained".into());
                return Ok(());
            }
        };
        // Legacy snapshots seed the same registers in both read and migration modes.
        let reference = self.import_instant(&source)?;
        let changes: Vec<Change> = values
            .into_iter()
            .map(|(key, value)| Change {
                key,
                at: normalize_seed_time(legacy_time(&value), reference),
                value: Some(value),
            })
            .collect();
        let trust = super::workspace_trust::load_if_enrolled(&self.root)?;
        let chunks = match plan_journal_chunks(
            &self.own,
            &self.store,
            &source,
            changes,
            BTreeSet::from([source.clone()]),
            trust.is_some(),
        ) {
            Ok(chunks) => chunks,
            Err(_) => {
                self.view.warnings.push("Could not import a legacy state file within the journal limit; it was retained".into());
                return Ok(());
            }
        };
        let mut oversized = false;
        let mut journals = Vec::new();
        for (id, chunk_changes, chunk_sources) in chunks {
            let mut journal = Journal {
                version: if trust.is_some() { 3 } else { 2 },
                workspace_id: trust.as_ref().map(|t| t.workspace_id()),
                device: self.own.clone(),
                id,
                store: self.store.clone(),
                checksum: String::new(),
                sources: chunk_sources,
                changes: chunk_changes,
                signature: trust.as_ref().map(|_| "0".repeat(128)),
            };
            journal.checksum = journal.checksum()?;
            if journal.bytes().is_err() {
                oversized = true;
                break;
            }
            journals.push(journal);
        }
        if oversized {
            self.view.warnings.push(
                "Could not import a legacy state file within the journal limit; it was retained"
                    .into(),
            );
            return Ok(());
        }
        if self.read_only || self.preview.is_some() {
            // Apply exactly the same seed registers in memory without migration or backups.
            for mut journal in journals {
                journal.sources.clear();
                journal.signature = None;
                self.view.merge_owned(journal);
            }
            return Ok(());
        }
        let backup = self
            .root
            .join("backups/sync-migration")
            .join(&self.own)
            .join(&source)
            .join(relative);
        match read_optional(&backup)? {
            Some(old) if old != bytes => {
                return Err(invalid("Migration backup differs; refusing replacement"));
            }
            Some(_) => {}
            None if recovering => return Err(invalid("Missing migration backup")),
            None => store_io::publish(&backup, &bytes)?,
        }
        super::area_ops::proof_boundary(&self.root, "legacy-backup")?;
        let verified = store_io::read_bounded(&backup, 16 * 1024 * 1024)?;
        if hash(&verified) != hash(&bytes) {
            return Err(invalid("Migration backup verification failed"));
        }
        let label = self
            .root
            .join("backups/sync-migration")
            .join(&self.own)
            .join(&source)
            .join("store");
        if !label.try_exists()? {
            store_io::publish(&label, self.store.as_bytes())?;
        }
        let mut merged = Vec::new();
        for journal in journals {
            merged.extend(journal.changes);
        }
        self.publish_as(source.clone(), merged, BTreeSet::from([source]))
    }
    fn value<T: Serialize + DeserializeOwned + Default>(&self) -> io::Result<Value> {
        self.value_report::<T>().map(|(value, _)| value)
    }
    fn apply_preview(&self, mut value: Value) -> io::Result<Value> {
        if let Some(preview) = &self.preview {
            let shared = preview.shared_value(
                &self.store,
                super::relay_preview::shared::selected(&self.store, value.clone()),
            )?;
            if flat_store(&self.store) {
                value = shared;
            } else if let (Some(target), Some(fields)) = (value.as_object_mut(), shared.as_object())
            {
                target.extend(fields.clone());
            }
            if self.store == "task-overrides.json" {
                value["manual"] = serde_json::to_value(preview.tasks()?)?;
            }
        }
        Ok(value)
    }
    fn value_report<T: Serialize + DeserializeOwned + Default>(
        &self,
    ) -> io::Result<(Value, usize)> {
        let default = serde_json::to_value(T::default())?;
        let all = self.view.values();
        if can_fast_path_inflate(&self.store, &all)
            && let Ok(inflated) = inflate(&self.store, all, default.clone())
            && T::deserialize(&inflated).is_ok()
        {
            return Ok((self.apply_preview(inflated)?, 0));
        }
        let (value, skipped) = inflate_isolating::<T>(&self.store, self.view.values(), default)?;
        Ok((self.apply_preview(value)?, skipped))
    }
    fn into_load_report<T: Serialize + DeserializeOwned + Default>(self) -> io::Result<(T, bool)> {
        self.into_load_report_detail()
            .map(|(value, degraded, _)| (value, degraded))
    }
    fn into_load_report_detail<T: Serialize + DeserializeOwned + Default>(
        self,
    ) -> io::Result<(T, bool, bool)> {
        let own_bad = self.view.own_bad;
        let degraded_view = !self.view.warnings.is_empty() || own_bad;
        let default = serde_json::to_value(T::default())?;
        if self.preview.is_none()
            && can_fast_path_items(&self.store, &self.view.items)
            && let Ok(inflated) = inflate(&self.store, self.view.values(), default.clone())
            && let Ok(typed) = T::deserialize(inflated)
        {
            return Ok((typed, degraded_view, own_bad));
        }
        let (value, skipped) = self.value_report::<T>()?;
        Ok((
            serde_json::from_value(value)?,
            skipped != 0 || degraded_view,
            own_bad,
        ))
    }

    fn diff(&mut self, before: Items, after: Items) -> io::Result<()> {
        // Refresh the clock, without copying unrelated incoming values into this device's edits.
        let latest = read_view(&self.root, &self.store, &self.own)?;
        if latest.own_bad {
            return Err(invalid("Own journal changed or is unreadable"));
        }
        let at = latest.next_time()?;
        self.publish_diff(before, after, at, &latest)
    }
    fn publish_diff(
        &mut self,
        mut before: Items,
        mut after: Items,
        at: u64,
        latest: &View,
    ) -> io::Result<()> {
        let keys: BTreeSet<_> = before.keys().chain(after.keys()).cloned().collect();
        let edits: Vec<_> = keys
            .iter()
            .filter(|k| before.get(*k) != after.get(*k))
            .map(|k| (k.clone(), before.get(k).cloned(), after.get(k).cloned()))
            .collect();
        if super::relay_preview::shared::domain(&self.store).is_some()
            && super::relay_preview::Settings::load(&self.root)?.enabled != self.preview.is_some()
        {
            return Err(invalid("Relay preview mode changed. Reload before saving."));
        }
        if self.store == "task-overrides.json"
            && let Some(preview) = &self.preview
        {
            super::area_version::guard_changes(&self.root, &self.store, &edits)?;
            preview.edit_overrides(
                &inflate(
                    &self.store,
                    before,
                    serde_json::to_value(super::Overrides::default())?,
                )?,
                &inflate(
                    &self.store,
                    after,
                    serde_json::to_value(super::Overrides::default())?,
                )?,
            )?;
            fence_local_mutation();
            return Ok(());
        }
        super::area_version::guard_changes(&self.root, &self.store, &edits)?;
        if !edits.is_empty() {
            if chat_bucket_store(&self.store) {
                super::graph_version::guard_changes(
                    &self.root,
                    &self.store,
                    edits
                        .iter()
                        .filter_map(|(k, _, _)| latest.items.get(k).and_then(|r| r.value.as_ref()))
                        .chain(edits.iter().filter_map(|(_, _, after_v)| after_v.as_ref())),
                )?;
            } else {
                super::graph_version::guard_changes(
                    &self.root,
                    &self.store,
                    latest
                        .items
                        .values()
                        .filter_map(|r| r.value.as_ref())
                        .chain(after.values()),
                )?;
            }
        }
        if let Some(preview) = &self.preview {
            let selected = |key: &Key| {
                self.store != "task-overrides.json" || key.first().is_none_or(|k| k != "manual")
            };
            let keys: BTreeSet<_> = before
                .keys()
                .chain(after.keys())
                .filter(|k| selected(k))
                .cloned()
                .collect();
            let mut relay_before = Items::new();
            let mut relay_after = Items::new();
            for key in keys {
                if self.store != "task-overrides.json"
                    && super::relay_preview::shared::domain(&self.store)
                        .is_some_and(|d| d.starts_with("meeting:"))
                    && key.first().is_none_or(|k| k != "checked")
                {
                    continue;
                }
                if let Some(value) = before.remove(&key) {
                    relay_before.insert(key.clone(), value);
                }
                if let Some(value) = after.remove(&key) {
                    relay_after.insert(key, value);
                }
            }
            if relay_before != relay_after {
                preview.shared_edit(
                    &self.store,
                    &inflate(
                        &self.store,
                        relay_before,
                        super::relay_preview::shared::defaults(&self.store)?,
                    )?,
                    &inflate(
                        &self.store,
                        relay_after,
                        super::relay_preview::shared::defaults(&self.store)?,
                    )?,
                )?;
                fence_local_mutation();
            }
        }
        let keys: BTreeSet<_> = before.keys().chain(after.keys()).cloned().collect();
        let changes = keys
            .into_iter()
            .filter(|k| before.get(k) != after.get(k))
            .map(|key| Change {
                at,
                value: after.get(&key).cloned(),
                key,
            })
            .collect();
        self.view.other_bytes = latest.other_bytes;
        self.view.own_files = latest.own_files.clone();
        self.view.own_non_journals = latest.own_non_journals;
        self.publish(changes, BTreeSet::new())
    }
}
fn store_index_key(name: &str) -> String {
    #[cfg(windows)]
    {
        name.to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        name.to_owned()
    }
}

pub(super) struct StoreIndex {
    state_hashes: std::collections::HashSet<String>,
    legacy_files: std::collections::HashSet<String>,
    has_preview: bool,
}

impl StoreIndex {
    pub(super) fn scan(root: &Path) -> io::Result<Self> {
        let _ = DeviceSettings::read_in(root)?;
        let trust = super::workspace_trust::load_if_enrolled(root)?;
        let mut state_hashes = std::collections::HashSet::new();
        for owner in entries(&root.join("state"))? {
            let name = owner.file_name().to_string_lossy().into_owned();
            if !device::valid_id(&name) || !super::file_reads::directory(&owner.path()) {
                continue;
            }
            for folder in entries(&owner.path())? {
                state_hashes.insert(store_index_key(&folder.file_name().to_string_lossy()));
            }
        }
        if let Some(loaded) = trust {
            for rel in loaded.roster.revoked_pins.keys() {
                let Some((_, folder_hash, _)) = split_pinned_rel_path(rel) else {
                    return Err(incomplete_history_error(rel, "unsupported pin path"));
                };
                state_hashes.insert(store_index_key(folder_hash));
            }
        }
        let mut legacy_files = std::collections::HashSet::new();
        for entry in entries(root)? {
            let key = store_index_key(&entry.file_name().to_string_lossy());
            if let Some((stem, rest)) = key.split_once(".sync-conflict-")
                && rest.ends_with(".json")
            {
                legacy_files.insert(format!("{stem}.json"));
            }
            if key.ends_with(".json") {
                legacy_files.insert(key);
            }
        }
        let has_preview = super::relay_preview::get(root)?.is_some();
        Ok(Self {
            state_hashes,
            legacy_files,
            has_preview,
        })
    }

    pub(super) fn may_exist(&self, store: &str) -> bool {
        !supported(store)
            || (self.has_preview && super::relay_preview::shared::domain(store).is_some())
            || self.legacy_files.contains(&store_index_key(store))
            || self
                .state_hashes
                .contains(&store_index_key(&hash(store.as_bytes())))
    }
}

pub(super) fn load<T: Serialize + DeserializeOwned + Default>(
    root: &Path,
    store: &str,
) -> io::Result<T> {
    load_report(root, store).map(|(value, _)| value)
}
pub(super) fn load_report<T: Serialize + DeserializeOwned + Default>(
    root: &Path,
    store: &str,
) -> io::Result<(T, bool)> {
    Session::open_mode(root, store, true)?.into_load_report::<T>()
}
pub(super) fn load_report_detail<T: Serialize + DeserializeOwned + Default>(
    root: &Path,
    store: &str,
) -> io::Result<(T, bool, bool)> {
    Session::open_mode(root, store, true)?.into_load_report_detail::<T>()
}
pub(super) fn prepare(root: &Path, store: &str) -> io::Result<()> {
    Session::open(root, store).map(|_| ())
}
fn store_from_legacy_relative(rel: &str) -> Option<String> {
    if rel == "memory/company.md" || rel.starts_with("memory/company.sync-conflict-") {
        return Some("memory/legacy.json".into());
    }
    let candidate = if let Some((stem, rest)) = rel.split_once(".sync-conflict-") {
        let (_, ext) = rest.rsplit_once('.')?;
        format!("{stem}.{ext}")
    } else {
        rel.to_owned()
    };
    supported(&candidate).then_some(candidate)
}
fn migration_identity(relative: &Path, bytes: &[u8]) -> io::Result<String> {
    hash_json(&(relative.to_string_lossy().replace('\\', "/"), bytes))
}

type MigrationSources = BTreeMap<String, BTreeMap<String, Option<PathBuf>>>;

fn collect_migration_sources(root: &Path, own: &str) -> io::Result<MigrationSources> {
    let mut stores = MigrationSources::new();
    let mut orphaned = BTreeMap::new();
    let base = root.join("backups/sync-migration").join(own);
    if !base.try_exists()? {
        return Ok(stores);
    }
    for source_entry in entries(&base)? {
        let source_dir = source_entry.path();
        if !super::file_reads::directory(&source_dir) {
            continue;
        }
        let source = source_entry.file_name().to_string_lossy().into_owned();
        let mut found = false;
        let mut stack = vec![source_dir.clone()];
        while let Some(dir) = stack.pop() {
            for entry in entries(&dir)? {
                let path = entry.path();
                if super::file_reads::directory(&path) {
                    stack.push(path);
                    continue;
                }
                if entry.file_name() == "import-at" {
                    continue;
                }
                let relative = path
                    .strip_prefix(&source_dir)
                    .map_err(|_| invalid("Invalid migration backup path"))?;
                let rel = relative.to_string_lossy().replace('\\', "/");
                if let Some(store) = store_from_legacy_relative(&rel) {
                    found = true;
                    stores
                        .entry(store)
                        .or_default()
                        .insert(source.clone(), Some(relative.to_owned()));
                }
            }
        }
        if !found && source_dir.join("import-at").try_exists()? {
            if let Some(label) = read_optional(&source_dir.join("store"))? {
                let store =
                    std::str::from_utf8(&label).map_err(|_| invalid("Invalid migration store"))?;
                if !supported(store) {
                    return Err(invalid("Invalid migration store"));
                }
                stores.entry(store.into()).or_default().insert(source, None);
            } else {
                let first = hash_json(&(&source, 0usize))?[..32].to_owned();
                orphaned.insert(first, source);
            }
        }
    }
    if !orphaned.is_empty() {
        visit_journals(
            root,
            None,
            None,
            Some(own),
            None,
            |_, _, journal| {
                if journal.device == own
                    && let Some(source) = orphaned.remove(&journal.id)
                {
                    stores
                        .entry(journal.store)
                        .or_default()
                        .insert(source, None);
                }
                Ok(())
            },
            |_, _, _| Ok(()),
        )?;
    }
    Ok(stores)
}
/// Run before taking the exclusive trust lock. Publication takes the store lock first,
/// then a shared trust lock. The locked enrollment check still catches concurrent imports.
pub(super) fn recover_legacy_imports(root: &Path, own: &str) -> io::Result<()> {
    if super::workspace_trust::is_enrolled(root)? {
        return Ok(());
    }
    let _uncached = super::file_reads::Uncached::begin();
    for (store, sources) in collect_migration_sources(root, own)? {
        let view = read_view(root, &store, own)?;
        for (source, relative) in sources {
            if view.sources.contains(&format!("{own}:{source}")) {
                continue;
            }
            let Some(relative) = relative else {
                return Ok(());
            };
            let dir = root.join("backups/sync-migration").join(own).join(&source);
            let Ok(Some(bytes)) = read_optional(&dir.join(&relative)) else {
                return Ok(());
            };
            if migration_identity(&relative, &bytes)? != source
                || !dir.join("import-at").try_exists()?
            {
                return Ok(());
            }
            match read_optional(&root.join(&relative)) {
                Ok(Some(live)) if migration_identity(&relative, &live)? == source => return Ok(()),
                Err(_) => return Ok(()),
                _ => {}
            }
            let mut session = Session::open_before_import(root, &store, false, true)?;
            if session.own != own || session.preview.is_some() {
                return Ok(());
            }
            session.import_source(&relative, bytes, source, true)?;
        }
    }
    Ok(())
}
/// Returns an actionable error naming the store and backup path if any started legacy migration
/// for `own` still lacks its final source marker.
pub(super) fn pending_legacy_import_error(root: &Path, own: &str) -> io::Result<Option<String>> {
    for (store, sources) in collect_migration_sources(root, own)? {
        let view = read_view(root, &store, own)?;
        for source in sources.keys() {
            if !view.sources.contains(&format!("{own}:{source}")) {
                let backup = format!("backups/sync-migration/{own}/{source}");
                return Ok(Some(format!(
                    "Pending legacy import for store {store} (backup {backup}); resolve before enrolling or pairing"
                )));
            }
        }
    }
    Ok(None)
}
pub(super) fn folder_shared(root: &Path, store: &str) -> io::Result<Value> {
    fn read<T: Serialize + DeserializeOwned + Default>(
        root: &Path,
        store: &str,
    ) -> io::Result<Value> {
        let s = Session::open_mode_preview(root, store, true, false)?;
        let (v, skipped) = s.value_report::<T>()?;
        if s.view.own_bad || !s.view.warnings.is_empty() || skipped > 0 {
            return Err(invalid(
                "Repair unreadable shared journals before enabling relay sync",
            ));
        }
        serde_json::from_value::<T>(v.clone())?;
        Ok(super::relay_preview::shared::selected(store, v))
    }
    match store {
        "projects.json" => read::<super::Projects>(root, store),
        "task-overrides.json" => read::<super::Overrides>(root, store),
        "memory/records.json" => read::<super::memory::MemoryFile>(root, store),
        s if flat_store(s) => read::<BTreeMap<String, Value>>(root, store),
        _ => read::<super::Saved>(root, store),
    }
}
/// Streams every physical shared backup source without retaining the workspace in memory.
pub(super) fn stream_shared_files(
    root: &Path,
    mut on_file: impl FnMut(&str, &[u8]) -> io::Result<()>,
) -> io::Result<()> {
    let trust = super::workspace_trust::load_if_enrolled(root)?;
    let mut total = 0u64;
    let mut emit = |relative: &str, bytes: &[u8]| -> io::Result<()> {
        total = total
            .checked_add(bytes.len() as u64)
            .filter(|n| *n <= super::file_reads::STORE_MAX)
            .ok_or_else(|| invalid("Shared backup exceeds store limit"))?;
        on_file(relative, bytes)
    };
    for store in stores(root)?
        .into_iter()
        .filter(|s| super::relay_preview::shared::domain(s).is_some())
    {
        for path in legacy_sources(root, &store)? {
            let bytes = store_io::read_bounded(&path, super::file_reads::STORE_MAX)?;
            let relative = path
                .strip_prefix(root)
                .map_err(|_| invalid("backup path"))?
                .to_string_lossy()
                .replace('\\', "/");
            emit(&relative, &bytes)?;
        }
        visit_journals(
            root,
            Some(&store),
            None,
            None,
            trust.as_ref(),
            |rel_path, bytes, journal| {
                if store != "task-overrides.json"
                    && super::relay_preview::shared::domain(&store)
                        .is_some_and(|d| d.starts_with("meeting:"))
                    && journal
                        .changes
                        .iter()
                        .all(|c| c.key.first().is_none_or(|k| k != "checked"))
                {
                    return Ok(());
                }
                emit(rel_path, bytes)
            },
            |_, _, error| Err(error),
        )?;
    }
    if root.join("teams.json").try_exists()? {
        let bytes =
            store_io::read_bounded(&root.join("teams.json"), super::file_reads::JOURNAL_MAX)?;
        emit("teams.json", &bytes)?;
    }
    Ok(())
}

pub(super) fn folder_manual(root: &Path) -> io::Result<(Vec<super::ManualTask>, Vec<String>)> {
    let session = Session::open_mode_preview(root, "task-overrides.json", true, false)?;
    let (value, skipped) = session.value_report::<super::Overrides>()?;
    if session.view.own_bad || !session.view.warnings.is_empty() || skipped != 0 {
        return Err(invalid(
            "Repair unreadable task journals before enabling relay sync",
        ));
    }
    let deleted = session
        .view
        .items
        .iter()
        .filter_map(|(key, value)| match key.as_slice() {
            [kind, id] if kind == "manual" && value.value.is_none() => Some(id.clone()),
            _ => None,
        })
        .collect();
    Ok((
        serde_json::from_value::<super::Overrides>(value)?.manual,
        deleted,
    ))
}

/// Streams verified manual-task journals and legacy inputs one file at a time.
pub(super) fn stream_manual_journal_files(
    root: &Path,
    mut on_file: impl FnMut(&str, &[u8]) -> io::Result<()>,
) -> io::Result<()> {
    let store = "task-overrides.json";
    let mut total = 0u64;
    let mut emit = |relative: &str, bytes: &[u8]| -> io::Result<()> {
        total = total
            .checked_add(bytes.len() as u64)
            .filter(|n| *n <= super::file_reads::STORE_MAX)
            .ok_or_else(|| invalid("Task backup exceeds the store limit"))?;
        on_file(relative, bytes)
    };
    let trust = super::workspace_trust::load_if_enrolled(root)?;
    visit_journals(
        root,
        Some(store),
        None,
        None,
        trust.as_ref(),
        |rel_path, bytes, journal| {
            if journal
                .changes
                .iter()
                .any(|c| c.key.first().is_some_and(|k| k == "manual"))
            {
                emit(rel_path, bytes)?;
            }
            Ok(())
        },
        |_, _, error| Err(error),
    )?;
    for path in legacy_sources(root, store)? {
        if let Some(bytes) = read_optional(&path)?
            && parse(&bytes)?.get("manual").is_some()
        {
            let relative = path
                .strip_prefix(root)
                .map_err(|_| invalid("Invalid task backup path"))?
                .to_string_lossy()
                .replace('\\', "/");
            emit(&relative, bytes.as_ref())?;
        }
    }
    Ok(())
}

#[cfg(all(test, windows, feature = "dev"))]
pub(super) fn manual_journal_files(root: &Path) -> io::Result<BTreeMap<String, Vec<u8>>> {
    let mut files = BTreeMap::new();
    stream_manual_journal_files(root, |relative, bytes| {
        files.insert(relative.to_owned(), bytes.to_vec());
        Ok(())
    })?;
    Ok(files)
}
pub(super) fn writer(root: &Path, store: &str, key: Vec<String>) -> io::Result<Option<String>> {
    let session = Session::open_mode(root, store, true)?;
    if let Some(preview) = &session.preview {
        return preview.shared_writer(store, key.into_iter().map(|k| format!("o:{k}")).collect());
    }
    Ok(session.view.items.get(&key).map(|r| r.device.clone()))
}
pub(super) fn diagnostics<T: Serialize + DeserializeOwned + Default>(
    root: &Path,
    store: &str,
) -> io::Result<usize> {
    let session = Session::open_mode(root, store, true)?;
    let (_, skipped) = session.value_report::<T>()?;
    Ok(skipped + session.view.warnings.len())
}
/// Match Session::open_mode_preview directly because teams bypass the folder journal.
pub(super) fn relay_supplies(root: &Path, store: &str) -> io::Result<bool> {
    Ok(super::relay_preview::shared::domain(store).is_some()
        && super::relay_preview::get(root)?.is_some())
}

/// When each present item of a store was last written, in nanoseconds since 1970, read the same
/// way as `load`. Values imported from a legacy file carry no time and read as 0.
pub(super) fn stamps(root: &Path, store: &str) -> io::Result<BTreeMap<Key, u64>> {
    Ok(stamps_and_removals(root, store)?.0)
}

/// Present stamps and the latest untick. Relay tombstones retain only a hashed task identity.
pub(super) fn stamps_and_removals(
    root: &Path,
    store: &str,
) -> io::Result<(BTreeMap<Key, u64>, Option<u64>)> {
    let session = Session::open_mode(root, store, true)?;
    let mut removed = session
        .view
        .items
        .iter()
        .filter(|(k, r)| {
            r.value.is_none() && matches!(k.as_slice(), [field, _] if field == "checked")
        })
        .map(|(_, r)| r.at & !(1 << 63))
        .max();
    let mut out: BTreeMap<_, _> = session
        .view
        .items
        .iter()
        .filter(|(_, r)| r.value.is_some())
        .map(|(k, r)| (k.clone(), r.at & !(1 << 63)))
        .collect();
    if let Some(preview) = &session.preview
        && super::relay_preview::shared::domain(store).is_some_and(|d| d.starts_with("meeting:"))
    {
        let prior = out.clone();
        out.retain(|k, _| k.first().is_none_or(|k| k != "checked"));
        let relay = preview.check_stamps(store)?;
        removed = removed.max(relay.last_removal);
        for (key, at) in relay.present {
            out.insert(
                key.clone(),
                at.unwrap_or_else(|| prior.get(&key).copied().unwrap_or(0)),
            );
        }
    }
    Ok((out, removed))
}
/// Includes tombstones so deleting and recreating the same value still invalidates Undo.
pub(super) fn settle_fence() {
    fence_local_mutation();
}

pub(super) fn settle_versions(root: &Path, store: &str) -> io::Result<BTreeMap<Key, String>> {
    let session = Session::open_mode(root, store, true)?;
    if let Some(preview) = &session.preview
        && matches!(
            store,
            "people/graph.json" | "people/meeting-links.json" | "organizations.json"
        )
    {
        return preview.shared_versions(store);
    }
    session
        .view
        .items
        .iter()
        .map(|(key, value)| {
            let value_hash = hash_json(&value.value)?;
            Ok((
                key.clone(),
                serde_json::to_string(&(value.at, &value.device, value_hash))?,
            ))
        })
        .collect()
}

/// Versions saved before compaction existed end in a journal id, which compaction replaces. A device
/// never reuses a time within a store, so the time and device still identify the same edit.
pub(super) fn same_settle_version(saved: &str, current: &str) -> bool {
    let parse = |version| serde_json::from_str::<(u64, String, String)>(version).ok();
    saved == current
        || parse(saved)
            .zip(parse(current))
            .is_some_and(|(old, new)| device::valid_id(&old.2) && (old.0, old.1) == (new.0, new.1))
}

pub(super) fn settle_locks(
    root: &Path,
    stores: &BTreeSet<String>,
) -> io::Result<Vec<store_io::LockGuard>> {
    stores
        .iter()
        .map(|store| {
            store_io::lock(
                &root
                    .join("local/locks")
                    .join(format!("{}.lock", hash(store.as_bytes()))),
            )
        })
        .collect()
}

pub(super) fn update<T: Serialize + DeserializeOwned + Default>(
    root: &Path,
    store: &str,
    change: impl FnOnce(&mut T),
) -> io::Result<T> {
    let mut session = Session::open(root, store)?;
    let before_value = session.value::<T>()?;
    let mut value: T = serde_json::from_value(before_value)?;
    let before = flatten(store, serde_json::to_value(&value)?)?;
    change(&mut value);
    session.diff(before, flatten(store, serde_json::to_value(&value)?)?)?;
    // Include independent edits that arrived during the local operation.
    session.view = read_view(root, store, &session.own)?;
    let value = serde_json::from_value(session.value::<T>()?)?;
    fence_local_mutation();
    Ok(value)
}
/// Saves only a real change: a no-op write publishes nothing and must not fence,
/// or startup housekeeping that re-saves unchanged state invalidates in-flight snapshots.
pub(super) fn save_changes<T: Serialize>(
    root: &Path,
    store: &str,
    before: &T,
    after: &T,
) -> io::Result<()> {
    if serde_json::to_value(before)? == serde_json::to_value(after)? {
        return Ok(());
    }
    let mut session = Session::open(root, store)?;
    session.diff(
        flatten(store, serde_json::to_value(before)?)?,
        flatten(store, serde_json::to_value(after)?)?,
    )?;
    fence_local_mutation();
    Ok(())
}
/// Run a guarded edit under the existing store lock, then publish one immutable journal.
pub(super) fn update_checked<T: Serialize + DeserializeOwned + Default>(
    root: &Path,
    store: &str,
    change: impl FnOnce(&mut T) -> io::Result<()>,
) -> io::Result<T> {
    update_checked_validated(root, store, change, |_| Ok(()))
}
pub(super) fn update_checked_validated<T: Serialize + DeserializeOwned + Default>(
    root: &Path,
    store: &str,
    change: impl FnOnce(&mut T) -> io::Result<()>,
    validate: impl FnOnce(&T) -> io::Result<()>,
) -> io::Result<T> {
    update_checked_inner(root, store, false, change, validate)
}
pub(super) fn update_checked_complete<T: Serialize + DeserializeOwned + Default>(
    root: &Path,
    store: &str,
    change: impl FnOnce(&mut T) -> io::Result<()>,
    validate: impl FnOnce(&T) -> io::Result<()>,
) -> io::Result<T> {
    update_checked_inner(root, store, true, change, validate)
}
fn update_checked_inner<T: Serialize + DeserializeOwned + Default>(
    root: &Path,
    store: &str,
    require_complete: bool,
    change: impl FnOnce(&mut T) -> io::Result<()>,
    validate: impl FnOnce(&T) -> io::Result<()>,
) -> io::Result<T> {
    let mut session = Session::open(root, store)?;
    if require_complete && (session.view.own_bad || !session.view.warnings.is_empty()) {
        return Err(invalid("Unreadable synced state; repair journals first"));
    }
    let before = session.value::<T>()?;
    let registers = session.view.items.clone();
    let mut value: T = serde_json::from_value(before.clone())?;
    change(&mut value)?;
    session.view = read_view(root, store, &session.own)?;
    session.import_legacy()?;
    if session.view.own_bad
        || (require_complete && !session.view.warnings.is_empty())
        || session.view.items != registers
    {
        return Err(invalid("Project state changed; review a fresh preview"));
    }
    super::project_merge::proof_pause(root, "publication")?;
    let latest = read_view(root, store, &session.own)?;
    if latest.own_bad
        || (require_complete && !latest.warnings.is_empty())
        || latest.items != registers
    {
        return Err(invalid("Project state changed; review a fresh preview"));
    }
    // Compare versions and choose the timestamp from this exact view. Never refresh past it.
    let at = latest.next_time()?;
    validate(&serde_json::from_value(before.clone())?)?;
    let final_view = read_view(root, store, &session.own)?;
    if final_view.own_bad
        || (require_complete && !final_view.warnings.is_empty())
        || final_view.items != registers
    {
        return Err(invalid("Project state changed; review a fresh preview"));
    }
    session.publish_diff(
        flatten(store, before)?,
        flatten(store, serde_json::to_value(&value)?)?,
        at,
        &final_view,
    )?;
    fence_local_mutation();
    Ok(value)
}
pub struct EditView<T> {
    pub value: T,
    pub generation: u64,
}
/// Save-time merge only. A busy incoming store returns a retryable error after three attempts.
pub(super) fn update_merged<T: Serialize + DeserializeOwned + Default>(
    root: &Path,
    store: &str,
    change: impl FnMut(&mut T) -> io::Result<()>,
) -> io::Result<EditView<T>> {
    update_merged_validated(root, store, change, || Ok(()))
}
pub(super) fn update_merged_validated<T: Serialize + DeserializeOwned + Default>(
    root: &Path,
    store: &str,
    mut change: impl FnMut(&mut T) -> io::Result<()>,
    validate: impl Fn() -> io::Result<()>,
) -> io::Result<EditView<T>> {
    for _ in 0..3 {
        let mut s = Session::open(root, store)?;
        let before = s.value::<T>()?;
        let mut value: T = serde_json::from_value(before.clone())?;
        change(&mut value)?;
        let latest = read_view(root, store, &s.own)?;
        if latest.own_bad {
            return Err(invalid("Own journal is unreadable"));
        }
        if latest.items != s.view.items || latest.summary_history != s.view.summary_history {
            continue;
        }
        validate()?;
        s.publish_diff(
            flatten(store, before)?,
            flatten(store, serde_json::to_value(&value)?)?,
            latest.next_time()?,
            &latest,
        )?;
        let generation = fence_local_mutation();
        return Ok(EditView { value, generation });
    }
    Err(io::Error::new(
        io::ErrorKind::WouldBlock,
        "Changes are still arriving. Your changes are kept. Try Save again.",
    ))
}
pub(super) fn new_id(root: &Path) -> io::Result<String> {
    Ok(format!(
        "{}-{}",
        DeviceSettings::load_in(root)?.id,
        device::random_id()?
    ))
}
fn legacy_sources(root: &Path, store: &str) -> io::Result<Vec<PathBuf>> {
    let main = if store == "memory/legacy.json" {
        root.join("memory/company.md")
    } else {
        root.join(store)
    };
    let parent = main
        .parent()
        .ok_or_else(|| invalid("Missing legacy parent"))?;
    let prefix = format!(
        "{}.sync-conflict-",
        main.file_stem().unwrap_or_default().to_string_lossy()
    );
    let mut paths = Vec::new();
    let parent_entries = entries(parent)?;
    if super::file_reads::refreshing() {
        let main_name = main.file_name();
        if main_name.is_some_and(|expected| {
            parent_entries
                .iter()
                .any(|entry| entry.file_name() == expected)
        }) && main.try_exists()?
        {
            paths.push(main.clone());
        }
    } else if main.try_exists()? {
        paths.push(main.clone());
    }
    for entry in parent_entries {
        let name = entry.file_name();
        if name.to_string_lossy().starts_with(&prefix)
            && entry.path().extension() == main.extension()
            && super::file_reads::checked_metadata(&entry.path()).is_ok()
        {
            paths.push(entry.path());
        }
    }
    paths.sort();
    Ok(paths)
}
fn validate_legacy(store: &str, value: &Value) -> io::Result<()> {
    if !value.is_object() {
        return Err(invalid("Legacy state must be an object"));
    }
    match store {
        "companies.json" => {
            serde_json::from_value::<super::companies::Companies>(value.clone())?;
        }
        "projects.json" => {
            serde_json::from_value::<super::Projects>(value.clone())?;
        }
        "task-overrides.json" => {
            serde_json::from_value::<super::Overrides>(value.clone())?;
        }
        super::summary_edits::FILE => {
            serde_json::from_value::<super::summary_edits::Records>(value.clone())?;
        }
        "tasks-settings.json" => {
            serde_json::from_value::<super::TasksSettings>(value.clone())?;
        }
        "agent-instructions.json" => {
            super::agent_instructions::validate_store(value)?;
        }
        "memory/records.json" => {
            let v: super::memory::MemoryFile = serde_json::from_value(value.clone())?;
            if v.schema_version != 1 {
                return Err(invalid("Unsupported memory schema"));
            }
        }
        "checks/triage.json" => {
            serde_json::from_value::<super::check_state::TriageFile>(value.clone())?;
        }
        "checks/state.json" => {}
        _ if flat_store(store) => {
            return Err(invalid("No legacy state exists for this store"));
        }
        _ if report_store(store) => {
            serde_json::from_value::<super::daily_check::DailyCheck>(value.clone())?;
        }
        _ => {
            serde_json::from_value::<super::Saved>(value.clone())?;
        }
    }
    Ok(())
}
fn legacy_time(value: &Value) -> u64 {
    ["updated_at", "at", "decided_at", "accepted_at"]
        .iter()
        .filter_map(|k| {
            value
                .get(k)?
                .as_str()
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .and_then(|d| d.timestamp_nanos_opt())
                .and_then(|n| u64::try_from(n).ok())
        })
        .max()
        .unwrap_or(0)
}
fn stable_id(value: &Value, counts: &mut BTreeMap<String, usize>) -> io::Result<String> {
    let digest = hash_json(value)?;
    let n = counts.entry(digest.clone()).or_default();
    let id = format!("legacy-{digest}-{n}");
    *n += 1;
    Ok(id)
}
// Missing legacy identities are namespaced by installation and source, conservatively
// retaining independent identical tasks/questions rather than guessing they were one item.
fn legacy_items(store: &str, mut value: Value, namespace: &str) -> io::Result<Items> {
    for field in ["manual", "messages"] {
        if let Some(items) = value.get_mut(field).and_then(Value::as_array_mut) {
            let mut counts = BTreeMap::new();
            for (index, item) in items.iter_mut().enumerate() {
                if item
                    .get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| !id.is_empty())
                {
                    continue;
                }
                let id = format!(
                    "{}-{}",
                    hash(namespace.as_bytes()),
                    stable_id(item, &mut counts)?
                );
                let object = item
                    .as_object_mut()
                    .ok_or_else(|| invalid("Invalid legacy identity"))?;
                object.insert("id".into(), json!(id));
                if field == "messages" {
                    object.insert("legacy_order".into(), json!(index));
                }
            }
        }
    }
    flatten(store, value)
}
fn valid_register_name(name: &str) -> bool {
    let segments: Vec<_> = name.split(':').collect();
    matches!(segments.len(), 2 | 3) && segments.iter().all(|part| !part.is_empty())
}
fn flatten_flat(value: Value) -> io::Result<Items> {
    let object = value
        .as_object()
        .ok_or_else(|| invalid("Flat state must be an object"))?;
    let mut out = Items::new();
    for (name, record) in object {
        if !valid_register_name(name) || !record.is_object() {
            return Err(invalid("Invalid flat register"));
        }
        out.insert(vec![name.clone()], record.clone());
    }
    Ok(out)
}
fn inflate_flat(items: Items) -> io::Result<Value> {
    let mut root = serde_json::Map::new();
    for (key, record) in items {
        let [name] = key.as_slice() else {
            return Err(invalid("Invalid flat register depth"));
        };
        if !valid_register_name(name) || !record.is_object() {
            return Err(invalid("Invalid flat register"));
        }
        root.insert(name.clone(), record);
    }
    Ok(Value::Object(root))
}
fn flatten(store: &str, value: Value) -> io::Result<Items> {
    if flat_store(store) {
        return flatten_flat(value);
    }
    if value.is_null() {
        return Ok(Items::new());
    }
    if report_store(store) {
        return Ok(BTreeMap::from([(vec!["report".into()], value)]));
    }
    let object = value
        .as_object()
        .ok_or_else(|| invalid("State must be an object"))?;
    let mut out = Items::new();
    for (field, value) in object {
        match (store, field.as_str()) {
            (_, "checked" | "projects") if value.is_array() => {
                for item in value.as_array().unwrap() {
                    let text = item
                        .as_str()
                        .ok_or_else(|| invalid("Invalid state set item"))?;
                    out.insert(vec![field.clone(), text.into()], item.clone());
                }
            }
            (_, "messages" | "manual" | "records" | "proposals" | "events") if value.is_array() => {
                let mut counts = BTreeMap::new();
                for (index, item) in value.as_array().unwrap().iter().enumerate() {
                    let mut item = item.clone();
                    let id = item
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .map(Ok)
                        .unwrap_or_else(|| stable_id(&item, &mut counts))?;
                    if matches!(field.as_str(), "messages" | "manual") {
                        let obj = item
                            .as_object_mut()
                            .ok_or_else(|| invalid("Invalid identified state item"))?;
                        if obj
                            .get("id")
                            .and_then(Value::as_str)
                            .is_none_or(str::is_empty)
                        {
                            obj.insert("id".into(), json!(id));
                            if field == "messages" {
                                obj.insert("legacy_order".into(), json!(index));
                            }
                        }
                    }
                    if out.insert(vec![field.clone(), id], item).is_some() {
                        return Err(invalid(
                            "Duplicate state identity; refusing to drop either item",
                        ));
                    }
                }
            }
            ("task-overrides.json", "tasks") => {
                for (meeting, tasks) in value
                    .as_object()
                    .ok_or_else(|| invalid("Invalid overrides"))?
                {
                    for (index, item) in tasks
                        .as_object()
                        .ok_or_else(|| invalid("Invalid meeting overrides"))?
                    {
                        out.insert(
                            vec![field.clone(), meeting.clone(), index.clone()],
                            item.clone(),
                        );
                    }
                }
            }
            ("companies.json", "links" | "companies" | "merges")
            | ("projects.json", "aliases" | "merges" | "meeting_projects")
            | (super::summary_edits::FILE, "edits")
            | ("checks/triage.json", "findings")
            | ("memory/legacy.json", "documents") => {
                for (key, item) in value
                    .as_object()
                    .ok_or_else(|| invalid("Invalid state map"))?
                {
                    out.insert(vec![field.clone(), key.clone()], item.clone());
                }
            }
            ("checks/state.json", _) => {
                for (key, item) in value
                    .as_object()
                    .ok_or_else(|| invalid("Invalid legacy triage map"))?
                {
                    out.insert(vec![field.clone(), key.clone()], item.clone());
                }
            }
            _ => {
                out.insert(vec![field.clone()], value.clone());
            }
        }
    }
    Ok(out)
}
fn can_fast_path_inflate(store: &str, items: &Items) -> bool {
    if report_store(store) {
        return items.is_empty()
            || (items.len() == 1
                && items
                    .keys()
                    .next()
                    .is_some_and(|k| k.len() == 1 && k[0] == "report"));
    }
    !items
        .keys()
        .zip(items.keys().skip(1))
        .any(|(a, b)| a.len() < b.len() && b.starts_with(a))
}
fn can_fast_path_items(store: &str, items: &BTreeMap<Key, Register>) -> bool {
    if report_store(store) {
        let mut live = items.iter().filter(|(_, r)| r.value.is_some());
        return match (live.next(), live.next()) {
            (None, _) => true,
            (Some((k, _)), None) => k.len() == 1 && k[0] == "report",
            (Some(_), Some(_)) => false,
        };
    }
    let mut prev: Option<&Key> = None;
    for (key, reg) in items {
        if reg.value.is_none() {
            continue;
        }
        if let Some(p) = prev
            && p.len() < key.len()
            && key.starts_with(p)
        {
            return false;
        }
        prev = Some(key);
    }
    true
}
fn inflate_isolating<T: DeserializeOwned>(
    store: &str,
    items: Items,
    default: Value,
) -> io::Result<(Value, usize)> {
    let mut skipped = 0;
    let mut valid = Items::new();
    for (key, value) in items {
        let single = inflate(
            store,
            BTreeMap::from([(key.clone(), value.clone())]),
            default.clone(),
        );
        if single.as_ref().is_ok_and(|v| T::deserialize(v).is_ok()) {
            valid.insert(key, value);
        } else {
            skipped += 1;
        }
    }
    Ok((inflate(store, valid, default)?, skipped))
}
fn inflate(store: &str, items: Items, mut default: Value) -> io::Result<Value> {
    if flat_store(store) {
        return inflate_flat(items);
    }
    if report_store(store) {
        return Ok(items
            .get(&vec!["report".into()])
            .cloned()
            .unwrap_or(Value::Null));
    }
    if default.is_null() {
        default = json!({});
    }
    let root = default
        .as_object_mut()
        .ok_or_else(|| invalid("Invalid default state"))?;
    for (key, value) in items {
        match key.as_slice() {
            [field] => {
                root.insert(field.clone(), value);
            }
            [field, _id]
                if matches!(
                    field.as_str(),
                    "checked"
                        | "projects"
                        | "messages"
                        | "manual"
                        | "records"
                        | "proposals"
                        | "events"
                ) =>
            {
                root.entry(field.clone())
                    .or_insert_with(|| json!([]))
                    .as_array_mut()
                    .ok_or_else(|| invalid("Invalid state collection"))?
                    .push(value);
            }
            [field, id] => {
                root.entry(field.clone())
                    .or_insert_with(|| json!({}))
                    .as_object_mut()
                    .ok_or_else(|| invalid("Invalid state map"))?
                    .insert(id.clone(), value);
            }
            [field, meeting, index] if field == "tasks" => {
                root.entry(field.clone())
                    .or_insert_with(|| json!({}))
                    .as_object_mut()
                    .ok_or_else(|| invalid("Invalid task map"))?
                    .entry(meeting.clone())
                    .or_insert_with(|| json!({}))
                    .as_object_mut()
                    .ok_or_else(|| invalid("Invalid meeting task map"))?
                    .insert(index.clone(), value);
            }
            _ => return Err(invalid("Invalid state item shape")),
        }
    }
    if let Some(messages) = root.get_mut("messages").and_then(Value::as_array_mut) {
        messages.sort_by_key(|m| {
            (
                legacy_time(m),
                m.get("legacy_order").and_then(Value::as_u64).unwrap_or(0),
                m.get("id").and_then(Value::as_str).unwrap_or("").to_owned(),
            )
        });
    }
    Ok(default)
}
/// List logical stores, including read-only legacy input and immutable device journals.
pub(super) fn stores(root: &Path) -> io::Result<Vec<String>> {
    let mut stores = BTreeSet::new();
    for folder in [
        root.to_owned(),
        root.join("memory"),
        root.join("checks"),
        root.join("people"),
    ] {
        for entry in entries(&folder)? {
            if !super::file_reads::checked_metadata(&entry.path()).is_ok() {
                continue;
            }
            let path = entry.path();
            let mut name = path
                .strip_prefix(root)
                .map_err(|_| invalid("Invalid legacy path"))?
                .to_string_lossy()
                .replace('\\', "/");
            if let Some((prefix, suffix)) = name.split_once(".sync-conflict-") {
                name = format!(
                    "{prefix}.{}",
                    suffix.rsplit_once('.').map_or("", |(_, ext)| ext)
                );
            }
            if name == "memory/company.md" {
                stores.insert("memory/legacy.json".into());
            } else if supported(&name) {
                stores.insert(name);
            }
        }
    }
    let trust = super::workspace_trust::load_if_enrolled(root)?;
    visit_journals(
        root,
        None,
        None,
        None,
        trust.as_ref(),
        |_, _, journal| {
            stores.insert(journal.store);
            Ok(())
        },
        |_, _, _| Ok(()),
    )?;
    Ok(stores.into_iter().collect())
}
#[cfg(any(target_os = "linux", debug_assertions, feature = "relay-qualification"))]
pub(super) fn ingestion_revision(root: &Path) -> io::Result<String> {
    let trust = super::workspace_trust::load_if_enrolled(root)?;
    let mut journals = BTreeSet::new();
    visit_journals(
        root,
        None,
        None,
        None,
        trust.as_ref(),
        |_, _, journal| {
            journals.insert((journal.device, journal.id, journal.store, journal.checksum));
            Ok(())
        },
        |_, _, _| Ok(()),
    )?;
    hash_json(&journals)
}
pub(super) fn reconcile(root: &Path) -> Vec<String> {
    let mut errors = Vec::new();
    let inspect = || -> io::Result<Vec<String>> {
        let mut warnings = Vec::new();
        let trust = super::workspace_trust::load_if_enrolled(root)?;
        for owner in entries(&root.join("state"))? {
            let name = owner.file_name().to_string_lossy().into_owned();
            if !device::valid_id(&name) || !super::file_reads::directory(&owner.path()) {
                continue;
            }
            for folder in entries(&owner.path())? {
                if !super::file_reads::directory(&folder.path()) {
                    continue;
                }
                for file in entries(&folder.path())? {
                    if file.path().extension().is_some_and(|e| e == "json")
                        && read_journal_checked(root, &file.path(), &name, None, trust.as_ref())
                            .is_err_and(|e| e.kind() != io::ErrorKind::NotFound)
                    {
                        warnings.push(
                            "Unreadable or incomplete device journal; file retained for retry"
                                .into(),
                        );
                    }
                }
            }
        }
        Ok(warnings)
    };
    match inspect() {
        Ok(warnings) => errors.extend(warnings),
        Err(_) => errors.push("Could not inspect all device journals".into()),
    }
    let stores = match stores(root) {
        Ok(s) => s,
        Err(_) => return vec!["Could not inspect device state".into()],
    };
    for store in stores {
        match Session::open_mode(root, &store, super::paths::read_only()) {
            Ok(s) => errors.extend(s.view.warnings),
            Err(_) => errors.push(format!(
                "Could not read or migrate {store}; original files were retained"
            )),
        }
    }
    errors.sort();
    errors.dedup();
    errors
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn registers_converge_in_either_order_and_tombstones_win() {
        let mut a = Journal {
            version: 2,
            workspace_id: None,
            device: "a".repeat(32),
            id: "1".repeat(32),
            store: "all.json".into(),
            sources: BTreeSet::new(),
            checksum: String::new(),
            signature: None,
            changes: vec![Change {
                key: vec!["checked".into(), "task".into()],
                at: 10,
                value: Some(json!("task")),
            }],
        };
        let mut b = a.clone();
        b.device = "b".repeat(32);
        b.changes[0].value = None;
        let mut first = View::default();
        first.merge(&a);
        first.merge(&b);
        let mut second = View::default();
        second.merge(&b);
        second.merge(&a);
        assert_eq!(first.values(), second.values());
        assert!(first.values().is_empty());
        a.changes[0].at = 9;
        first.merge(&a);
        assert!(first.values().is_empty());
        b.checksum = b.checksum().unwrap();
        assert_eq!(b.checksum, b.checksum().unwrap());
    }
    #[test]
    fn distinct_legacy_manual_tasks_do_not_share_an_identity() {
        let items = flatten(
            "task-overrides.json",
            json!({"manual": [
            {"n":1,"task":"first"}, {"n":1,"task":"second"}, {"n":1,"task":"first"}]}),
        )
        .unwrap();
        assert_eq!(items.len(), 3);
    }

    type Flat = serde_json::Map<String, Value>;

    fn write_journal(
        root: &Path,
        device: &str,
        journal_id: &str,
        store: &str,
        changes: Vec<Change>,
    ) {
        let mut journal = Journal {
            version: 2,
            workspace_id: None,
            device: device.into(),
            id: journal_id.into(),
            store: store.into(),
            changes,
            sources: BTreeSet::new(),
            checksum: String::new(),
            signature: None,
        };
        journal.checksum = journal.checksum().unwrap();
        let path = root
            .join("state")
            .join(device)
            .join(hash(store.as_bytes()))
            .join(format!("{journal_id}.json"));
        store_io::publish(&path, &journal.bytes().unwrap()).unwrap();
    }

    fn write_graph_marker(root: &Path, device: &str, graph_format: u32) {
        let directory = root.join("state").join(device);
        fs::create_dir_all(&directory).unwrap();
        fs::write(
            directory.join("graph-format.json"),
            serde_json::to_vec(&json!({
                "device": device,
                "name": "peer",
                "app_version": env!("CARGO_PKG_VERSION"),
                "graph_format": graph_format,
                "chat_format": 0,
                "seen_at": chrono::Utc::now().timestamp(),
            }))
            .unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn companies_item_maps_are_independent_registers_and_fast_path_safe() {
        let value = json!({
            "catalog": {"records": {}, "people": {}, "migrated": true},
            "undo": Value::Null,
            "links": {
                "aster vale": {"company_id": "c1", "email": "aster@example.test"}
            },
            "companies": {
                "c1": {"id": "c1", "name": "Northwind", "aliases": []}
            }
        });
        let flat = flatten("companies.json", value.clone()).unwrap();
        assert!(flat.contains_key(&vec!["links".into(), "aster vale".into()]));
        assert!(flat.contains_key(&vec!["companies".into(), "c1".into()]));
        assert!(!flat.contains_key(&vec!["links".into()]));
        assert!(!flat.contains_key(&vec!["companies".into()]));
        assert!(can_fast_path_inflate("companies.json", &flat));
        assert_eq!(
            inflate("companies.json", flat.clone(), Value::Null).unwrap(),
            value
        );

        let mut registers = BTreeMap::new();
        for (key, value) in flat {
            registers.insert(
                key,
                Register {
                    at: 1,
                    device: "a".repeat(32),
                    id: "1".repeat(32),
                    value: Some(value),
                },
            );
        }
        registers.insert(
            vec!["links".into(), "removed person".into()],
            Register {
                at: 2,
                device: "a".repeat(32),
                id: "1".repeat(32),
                value: None,
            },
        );
        assert!(can_fast_path_items("companies.json", &registers));
    }

    #[test]
    fn flat_codec_round_trips_and_refuses_hostile_shapes() {
        let value = json!({
            "projects:project-1": {
                "schema_version": 1,
                "workspace_id": "workspace",
                "messages": [{"not": "a collection"}],
                "future": {"kept": true},
            },
            "messages:message-1": {
                "schema_version": 1,
                "workspace_id": "workspace",
                "projects": ["not flattened"],
            },
            "unknown-prefix:id:subkey": {"unknown": Value::Null},
        });
        let flat = flatten("people/graph.json", value.clone()).unwrap();
        assert!(flat.keys().all(|key| key.len() == 1));
        assert_eq!(
            inflate("people/graph.json", flat, Value::Null).unwrap(),
            value
        );

        for name in [
            "projects",
            "messages",
            "person_core",
            "person_core:",
            ":person",
            "person:id:",
            "person:id:subkey:extra",
        ] {
            assert!(
                flatten("people/graph.json", json!({name: {}})).is_err(),
                "{name:?}"
            );
        }
        let mut seed = 0x5eed_u64;
        for _ in 0..128 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let len = (seed >> 59) as usize + 1;
            let mut name = String::new();
            for index in 0..len {
                seed = seed
                    .wrapping_mul(2862933555777941757)
                    .wrapping_add(3037000493);
                name.push(match (seed >> 60) % 4 {
                    0 => ':',
                    1 => char::from(b'a' + (index % 26) as u8),
                    2 => char::from(b'0' + (index % 10) as u8),
                    _ => '-',
                });
            }
            if !valid_register_name(&name) {
                assert!(
                    flatten("people/graph.json", json!({name.clone(): {}})).is_err(),
                    "{name:?}"
                );
            }
        }
        assert!(flatten("people/graph.json", json!({"person_core:p": []})).is_err());
        for depth in [2, 3] {
            let key = vec!["person_core:p".into(); depth];
            assert!(
                inflate(
                    "people/graph.json",
                    BTreeMap::from([(key, json!({}))]),
                    Value::Null
                )
                .is_err(),
                "depth {depth}"
            );
        }
    }

    #[test]
    fn flat_update_preserves_other_registers_unknown_prefixes_and_fields() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        update::<Flat>(root.path(), "people/graph.json", |value| {
            value.insert(
                "person_core:p1".into(),
                json!({
                    "schema_version": 1,
                    "workspace_id": "personal",
                    "name": "before",
                    "future": {"kept": [1, 2]},
                }),
            );
            value.insert(
                "unknown-prefix:id:subkey".into(),
                json!({"schema_version": 1, "unknown": "kept"}),
            );
            value.insert(
                "projects:p1".into(),
                json!({"schema_version": 1, "messages": [{"not": "collection"}]}),
            );
        })?;
        let before = load::<Flat>(root.path(), "people/graph.json")?;
        let after = update::<Flat>(root.path(), "people/graph.json", |value| {
            value.get_mut("person_core:p1").unwrap()["name"] = json!("after");
        })?;
        assert_eq!(after["person_core:p1"]["name"], json!("after"));
        assert_eq!(
            after["person_core:p1"]["future"],
            before["person_core:p1"]["future"]
        );
        for key in ["unknown-prefix:id:subkey", "projects:p1"] {
            assert_eq!(after[key], before[key], "{key}");
        }
        let own = DeviceSettings::read_in(root.path())?.id;
        assert!(
            root.path()
                .join("state")
                .join(own)
                .join("graph-format.json")
                .exists()
        );
        Ok(())
    }

    #[test]
    fn shuffled_flat_journals_merge_to_the_same_view_with_tombstones() {
        let change = |at, value| Change {
            key: vec!["person_core:p".into()],
            at,
            value,
        };
        let mut journals = Vec::new();
        for (index, (device, at, value)) in [
            (
                "a".repeat(32),
                10,
                Some(json!({"schema_version": 1, "name": "a"})),
            ),
            (
                "b".repeat(32),
                20,
                Some(json!({"schema_version": 1, "name": "b"})),
            ),
            ("c".repeat(32), 30, None),
        ]
        .into_iter()
        .enumerate()
        {
            journals.push(Journal {
                version: 2,
                workspace_id: None,
                device,
                id: format!("{:x}", index + 1).repeat(32),
                store: "people/graph.json".into(),
                changes: vec![change(at, value)],
                sources: BTreeSet::new(),
                checksum: String::new(),
                signature: None,
            });
        }
        let merge = |order: &[usize]| {
            let mut view = View::default();
            for index in order {
                view.merge(&journals[*index]);
            }
            view
        };
        let expected = merge(&[0, 1, 2]);
        assert!(
            expected.items[&vec!["person_core:p".into()]]
                .value
                .is_none()
        );
        let mut order = vec![0, 1, 2];
        let mut seed = 42_u64;
        for _ in 0..24 {
            for index in (1..order.len()).rev() {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                let swap = (seed >> 32) as usize % (index + 1);
                order.swap(index, swap);
            }
            assert!(merge(&order).items == expected.items, "{order:?}");
        }
    }

    #[test]
    fn mixed_versions_guard_flat_writes_but_not_reads_noops_or_other_stores() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let peer = "d".repeat(32);
        write_journal(
            root.path(),
            &peer,
            &"e".repeat(32),
            "people/graph.json",
            vec![Change {
                key: vec!["person_core:peer".into()],
                at: 1,
                value: Some(json!({"schema_version": 1})),
            }],
        );
        update::<Flat>(root.path(), "people/graph.json", |_| {})?;
        let error = update::<Flat>(root.path(), "people/graph.json", |value| {
            value.insert("person_core:new".into(), json!({"schema_version": 1}));
        })
        .unwrap_err();
        assert!(error.to_string().contains("Update Sidenote on"));
        load::<Flat>(root.path(), "people/graph.json")?;

        write_graph_marker(root.path(), &peer, 0);
        assert!(
            update::<Flat>(root.path(), "people/graph.json", |value| {
                value.insert("person_core:new".into(), json!({"schema_version": 1}));
            })
            .is_err()
        );
        write_graph_marker(root.path(), &peer, 1);
        update::<Flat>(root.path(), "people/graph.json", |value| {
            value.insert("person_core:new".into(), json!({"schema_version": 1}));
        })?;

        let missing_peer = "f".repeat(32);
        write_journal(
            root.path(),
            &missing_peer,
            &"1".repeat(32),
            "organizations.json",
            vec![Change {
                key: vec!["org:o".into()],
                at: 1,
                value: Some(json!({"schema_version": 1})),
            }],
        );
        update::<super::super::Saved>(root.path(), "all.json", |saved| {
            saved.checked.insert("non-flat write".into());
        })?;
        Ok(())
    }

    #[test]
    fn newer_live_register_refuses_a_write_and_stays_intact() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let own = DeviceSettings::load_in(root.path())?.id;
        let newer = json!({"schema_version": 2, "workspace_id": "w", "name": "future"});
        write_journal(
            root.path(),
            &own,
            &"2".repeat(32),
            "people/graph.json",
            vec![Change {
                key: vec!["person_core:future".into()],
                at: 1,
                value: Some(newer.clone()),
            }],
        );
        let error = update::<Flat>(root.path(), "people/graph.json", |value| {
            value.insert("person_core:other".into(), json!({"schema_version": 1}));
        })
        .unwrap_err();
        assert_eq!(error.to_string(), "Update Sidenote on this device");
        let after = load::<Flat>(root.path(), "people/graph.json")?;
        assert_eq!(after["person_core:future"], newer);
        assert!(!after.contains_key("person_core:other"));
        Ok(())
    }

    #[test]
    fn legacy_input_for_a_flat_store_is_refused_not_read_as_saved() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        fs::create_dir_all(root.path().join("people"))?;
        fs::write(
            root.path().join("people/graph.json"),
            serde_json::to_vec(&json!({"checked": ["task"], "messages": []}))?,
        )?;
        assert!(validate_legacy("people/graph.json", &json!({})).is_err());
        assert!(stores(root.path())?.contains(&"people/graph.json".into()));
        let session = Session::open(root.path(), "people/graph.json")?;
        assert!(session.view.items.is_empty());
        assert!(!session.view.warnings.is_empty());
        Ok(())
    }

    fn write_journal_sources(
        root: &Path,
        device: &str,
        journal_id: &str,
        store: &str,
        changes: Vec<Change>,
        sources: BTreeSet<String>,
    ) {
        let mut journal = Journal {
            version: 2,
            workspace_id: None,
            device: device.into(),
            id: journal_id.into(),
            store: store.into(),
            changes,
            sources,
            checksum: String::new(),
            signature: None,
        };
        journal.checksum = journal.checksum().unwrap();
        let path = root
            .join("state")
            .join(device)
            .join(hash(store.as_bytes()))
            .join(format!("{journal_id}.json"));
        store_io::publish(&path, &journal.bytes().unwrap()).unwrap();
    }

    fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
        fs::create_dir_all(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            let target = to.join(entry.file_name());
            if entry.file_type()?.is_dir() {
                copy_tree(&entry.path(), &target)?;
            } else if entry.file_type()?.is_file() {
                fs::copy(entry.path(), target)?;
            }
        }
        Ok(())
    }

    fn projection(view: &View) -> BTreeMap<Key, (u64, String, Option<Value>)> {
        view.items
            .iter()
            .map(|(key, register)| {
                (
                    key.clone(),
                    (register.at, register.device.clone(), register.value.clone()),
                )
            })
            .collect()
    }

    fn assert_same_view(actual: &View, expected: &View) {
        assert_eq!(projection(actual), projection(expected));
        assert_eq!(actual.sources, expected.sources);
        assert_eq!(actual.summary_history, expected.summary_history);
    }

    fn own_journal_paths(root: &Path, own: &str, store: &str) -> Vec<PathBuf> {
        let folder = root.join("state").join(own).join(hash(store.as_bytes()));
        let mut paths: Vec<_> = fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
            .collect();
        paths.sort();
        paths
    }

    fn compact_for_test(root: &Path, store: &str, own: &str, force: bool) -> io::Result<()> {
        compact_store_for_test(root, store, own, force)
    }

    #[test]
    fn compaction_of_a_thousand_transactions_matches_uncompacted_replay() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let own = DeviceSettings::load_in(root.path())?.id;
        for index in 0..1000_u64 {
            let key = format!("task-{}", index % 100);
            let mut sources = BTreeSet::new();
            if index % 100 == 0 {
                sources.insert(format!("source-{}", index / 100));
            }
            write_journal_sources(
                root.path(),
                &own,
                &format!("{index:032x}"),
                "all.json",
                vec![Change {
                    key: vec!["checked".into(), key.clone()],
                    at: index + 1,
                    value: (index % 3 != 2).then(|| json!(key)),
                }],
                sources,
            );
        }
        let copy = tempfile::tempdir()?;
        copy_tree(root.path(), copy.path())?;
        let expected = read_view(copy.path(), "all.json", &own)?;
        compact_for_test(root.path(), "all.json", &own, false)?;
        let compacted = read_view(root.path(), "all.json", &own)?;
        assert_same_view(&compacted, &expected);
        assert!(
            projection(&compacted)
                .values()
                .any(|(_, _, value)| value.is_none())
        );
        assert!(compacted.sources.len() >= 10);
        assert!(own_journal_paths(root.path(), &own, "all.json").len() < 512);
        Ok(())
    }

    #[test]
    fn live_data_over_four_mebibytes_compacts_into_valid_chunks() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let own = DeviceSettings::load_in(root.path())?.id;
        for index in 0..5_u64 {
            write_journal(
                root.path(),
                &own,
                &format!("{index:032x}"),
                "all.json",
                vec![Change {
                    key: vec!["checked".into(), format!("large-{index}")],
                    at: index + 1,
                    value: Some(json!("x".repeat(1_000_000))),
                }],
            );
        }
        let expected = read_view(root.path(), "all.json", &own)?;
        compact_for_test(root.path(), "all.json", &own, true)?;
        let paths = own_journal_paths(root.path(), &own, "all.json");
        assert!(paths.len() > 1);
        for path in &paths {
            assert!(fs::metadata(path)?.len() <= super::super::file_reads::JOURNAL_MAX);
            read_journal_checked(root.path(), path, &own, Some("all.json"), None)?;
        }
        assert_same_view(&read_view(root.path(), "all.json", &own)?, &expected);
        Ok(())
    }

    fn interruption_fixture(payload: usize) -> io::Result<(tempfile::TempDir, String, View)> {
        let root = tempfile::tempdir()?;
        let own = DeviceSettings::load_in(root.path())?.id;
        let big_a = "a".repeat(payload);
        let big_b = "b".repeat(payload);
        let journals = [
            (
                1_u64,
                vec![
                    Change {
                        key: vec!["checked".into(), "big-a".into()],
                        at: 1,
                        value: Some(json!(big_a)),
                    },
                    Change {
                        key: vec!["checked".into(), "tie".into()],
                        at: 10,
                        value: Some(json!("loser")),
                    },
                ],
            ),
            (
                2,
                vec![Change {
                    key: vec!["checked".into(), "tie".into()],
                    at: 10,
                    value: Some(json!("winner")),
                }],
            ),
            (
                3,
                vec![Change {
                    key: vec!["checked".into(), "big-b".into()],
                    at: 2,
                    value: Some(json!(big_b)),
                }],
            ),
        ];
        for (id, changes) in journals {
            write_journal(
                root.path(),
                &own,
                &format!("{id:032x}"),
                "all.json",
                changes,
            );
        }
        let baseline = read_view(root.path(), "all.json", &own)?;
        assert_eq!(
            baseline.items[&vec!["checked".into(), "tie".into()]].value,
            Some(json!("winner"))
        );
        Ok((root, own, baseline))
    }

    #[test]
    fn interruption_after_the_first_chunk_preserves_the_view() -> io::Result<()> {
        let (root, own, baseline) = interruption_fixture(2_050_000)?;
        let mut chunks = 0;
        let result = compact_store(root.path(), "all.json", &own, 0, true, |stage| {
            if matches!(stage, CompactStage::Chunk) {
                chunks += 1;
                if chunks == 1 {
                    return Err(io::Error::other("stop after first chunk"));
                }
            }
            Ok(())
        });
        assert!(result.is_err());
        assert_same_view(&read_view(root.path(), "all.json", &own)?, &baseline);
        compact_for_test(root.path(), "all.json", &own, true)?;
        assert_same_view(&read_view(root.path(), "all.json", &own)?, &baseline);
        Ok(())
    }

    #[test]
    fn interruption_after_all_chunks_preserves_the_view() -> io::Result<()> {
        let (root, own, baseline) = interruption_fixture(2_050_000)?;
        let result = compact_store(root.path(), "all.json", &own, 0, true, |stage| {
            if matches!(stage, CompactStage::Published) {
                return Err(io::Error::other("stop after publish"));
            }
            Ok(())
        });
        assert!(result.is_err());
        assert!(own_journal_paths(root.path(), &own, "all.json").len() > 3);
        assert_same_view(&read_view(root.path(), "all.json", &own)?, &baseline);
        compact_for_test(root.path(), "all.json", &own, true)?;
        assert_same_view(&read_view(root.path(), "all.json", &own)?, &baseline);
        Ok(())
    }

    #[test]
    fn interruption_after_each_unlink_preserves_the_view_and_recovers() -> io::Result<()> {
        for target in 0..3 {
            let (root, own, baseline) = interruption_fixture(16)?;
            let mut unlinked = 0;
            let result = compact_store(root.path(), "all.json", &own, 0, true, |stage| {
                if matches!(stage, CompactStage::Unlinked) {
                    if unlinked == target {
                        unlinked += 1;
                        return Err(io::Error::other("stop during unlink"));
                    }
                    unlinked += 1;
                }
                Ok(())
            });
            assert!(result.is_err(), "target {target}");
            assert_same_view(&read_view(root.path(), "all.json", &own)?, &baseline);
            compact_for_test(root.path(), "all.json", &own, true)?;
            assert_same_view(&read_view(root.path(), "all.json", &own)?, &baseline);
        }
        Ok(())
    }

    fn snapshot(text: &str) -> Value {
        json!({
            "text": text,
            "by": "you",
            "request": Value::Null,
            "at": "2024-01-01T00:00:00Z",
        })
    }

    fn summary_edit(text: &str, history: Vec<Value>) -> Value {
        json!({
            "meeting": "m",
            "field": "title",
            "base": "base",
            "text": text,
            "history": history,
        })
    }

    #[test]
    fn the_next_write_completes_an_interrupted_compaction() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let own = DeviceSettings::load_in(root.path())?.id;
        for index in 0..512_u64 {
            let value = if index < 2 {
                json!("x".repeat(2_050_000))
            } else {
                json!("small")
            };
            write_journal(
                root.path(),
                &own,
                &format!("{index:032x}"),
                "all.json",
                vec![Change {
                    key: vec!["checked".into(), format!("task-{index}")],
                    at: index + 1,
                    value: Some(value),
                }],
            );
        }
        let baseline = read_view(root.path(), "all.json", &own)?;
        let baseline_projection = projection(&baseline);
        let mut chunks = 0;
        let result = compact_store(root.path(), "all.json", &own, 0, true, |stage| {
            if matches!(stage, CompactStage::Chunk) {
                chunks += 1;
                return Err(io::Error::other("stop after first chunk"));
            }
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(chunks, 1);

        let new_key = vec!["checked".into(), "next-write".into()];
        let mut session = Session::open(root.path(), "all.json")?;
        let at = session.view.next_time()?;
        session.publish(
            vec![Change {
                key: new_key.clone(),
                at,
                value: Some(json!("done")),
            }],
            BTreeSet::new(),
        )?;

        let compacted = read_view(root.path(), "all.json", &own)?;
        let mut compacted_projection = projection(&compacted);
        assert_eq!(
            compacted_projection.remove(&new_key),
            Some((at, own.clone(), Some(json!("done"))))
        );
        assert_eq!(compacted_projection, baseline_projection);
        assert_eq!(compacted.sources, baseline.sources);
        assert!(own_journal_paths(root.path(), &own, "all.json").len() < 512);
        for index in 0..512_u64 {
            assert!(
                !root
                    .path()
                    .join("state")
                    .join(&own)
                    .join(hash(b"all.json"))
                    .join(format!("{index:032x}.json"))
                    .try_exists()?
            );
        }
        Ok(())
    }

    #[test]
    fn summary_edit_snapshots_survive_compaction_and_a_tombstone() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let own = DeviceSettings::load_in(root.path())?.id;
        let first = snapshot("first");
        let second = snapshot("second");
        let third = snapshot("third");
        let key_one = vec!["edits".into(), "m:title".into()];
        let key_two = vec!["edits".into(), "m:other".into()];
        for (id, at, key, value) in [
            (
                1_u64,
                1,
                key_one.clone(),
                Some(summary_edit("loser", vec![first.clone()])),
            ),
            (
                2,
                2,
                key_one.clone(),
                Some(summary_edit("winner", vec![second.clone()])),
            ),
            (
                3,
                1,
                key_two.clone(),
                Some(summary_edit("kept", vec![third.clone()])),
            ),
            (4, 2, key_two.clone(), None),
        ] {
            write_journal(
                root.path(),
                &own,
                &format!("{id:032x}"),
                super::super::summary_edits::FILE,
                vec![Change { key, at, value }],
            );
        }
        let expected = read_view(root.path(), super::super::summary_edits::FILE, &own)?;
        compact_for_test(root.path(), super::super::summary_edits::FILE, &own, true)?;
        let compacted = read_view(root.path(), super::super::summary_edits::FILE, &own)?;
        assert_same_view(&compacted, &expected);
        for (key, snapshot) in [(&key_one, &first), (&key_one, &second), (&key_two, &third)] {
            assert!(
                compacted.summary_history[key]
                    .contains_key(&super::super::summary_edits::snapshot_id(snapshot))
            );
        }
        assert!(compacted.items[&key_two].value.is_none());
        Ok(())
    }

    #[test]
    fn compaction_never_touches_peer_files_and_bad_own_input_blocks_deletion() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let own = DeviceSettings::load_in(root.path())?.id;
        let peer = "b".repeat(32);
        write_journal(
            root.path(),
            &peer,
            &"c".repeat(32),
            "all.json",
            vec![Change {
                key: vec!["checked".into(), "peer".into()],
                at: 1,
                value: Some(json!("peer")),
            }],
        );
        write_journal(
            root.path(),
            &own,
            &format!("{:032x}", 1),
            "all.json",
            vec![Change {
                key: vec!["checked".into(), "own".into()],
                at: 2,
                value: Some(json!("own")),
            }],
        );
        let peer_path = root
            .path()
            .join("state")
            .join(&peer)
            .join(hash(b"all.json"))
            .join(format!("{}.json", "c".repeat(32)));
        let peer_before = fs::read(&peer_path)?;
        compact_for_test(root.path(), "all.json", &own, true)?;
        assert_eq!(fs::read(&peer_path)?, peer_before);

        let bad_root = tempfile::tempdir()?;
        let bad_own = DeviceSettings::load_in(bad_root.path())?.id;
        write_journal(
            bad_root.path(),
            &bad_own,
            &format!("{:032x}", 1),
            "all.json",
            vec![Change {
                key: vec!["checked".into(), "own".into()],
                at: 1,
                value: Some(json!("own")),
            }],
        );
        let folder = bad_root
            .path()
            .join("state")
            .join(&bad_own)
            .join(hash(b"all.json"));
        fs::write(folder.join(format!("{}.json", "f".repeat(32))), b"not json")?;
        let before: BTreeMap<_, _> = fs::read_dir(&folder)?
            .map(|entry| {
                let path = entry?.path();
                Ok((
                    path.file_name().unwrap().to_string_lossy().into_owned(),
                    fs::read(path)?,
                ))
            })
            .collect::<io::Result<_>>()?;
        assert!(compact_for_test(bad_root.path(), "all.json", &bad_own, true).is_err());
        let after: BTreeMap<_, _> = fs::read_dir(&folder)?
            .map(|entry| {
                let path = entry?.path();
                Ok((
                    path.file_name().unwrap().to_string_lossy().into_owned(),
                    fs::read(path)?,
                ))
            })
            .collect::<io::Result<_>>()?;
        assert_eq!(after, before);
        Ok(())
    }

    #[test]
    fn byte_trigger_with_mostly_live_data_does_not_rewrite() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let own = DeviceSettings::load_in(root.path())?.id;
        for index in 0..9_u64 {
            write_journal(
                root.path(),
                &own,
                &format!("{index:032x}"),
                "all.json",
                vec![Change {
                    key: vec!["checked".into(), format!("live-{index}")],
                    at: index + 1,
                    value: Some(json!("x".repeat(3_800_000))),
                }],
            );
        }
        let before: BTreeMap<_, _> = own_journal_paths(root.path(), &own, "all.json")
            .into_iter()
            .map(|path| {
                let name = path.file_name().unwrap().to_owned();
                fs::read(path).map(|bytes| (name, hash(&bytes)))
            })
            .collect::<io::Result<_>>()?;
        compact_for_test(root.path(), "all.json", &own, false)?;
        let after: BTreeMap<_, _> = own_journal_paths(root.path(), &own, "all.json")
            .into_iter()
            .map(|path| {
                let name = path.file_name().unwrap().to_owned();
                fs::read(path).map(|bytes| (name, hash(&bytes)))
            })
            .collect::<io::Result<_>>()?;
        assert_eq!(after, before);
        Ok(())
    }

    #[test]
    fn many_small_files_compact_even_when_most_bytes_are_live() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let own = DeviceSettings::load_in(root.path())?.id;
        for index in 0..COMPACT_FILES {
            let size = if index < 9 { 3_800_000 } else { 1 };
            write_journal(
                root.path(),
                &own,
                &format!("{index:032x}"),
                "all.json",
                vec![Change {
                    key: vec!["checked".into(), format!("live-{index}")],
                    at: index as u64 + 1,
                    value: Some(json!("x".repeat(size))),
                }],
            );
        }
        let expected = read_view(root.path(), "all.json", &own)?;
        compact_for_test(root.path(), "all.json", &own, false)?;
        assert!(own_journal_paths(root.path(), &own, "all.json").len() < 20);
        assert_same_view(&read_view(root.path(), "all.json", &own)?, &expected);
        Ok(())
    }

    #[test]
    fn compaction_waits_when_both_copies_would_exceed_the_store_limit() -> io::Result<()> {
        let (root, own, baseline) = interruption_fixture(16)?;
        let before = own_journal_paths(root.path(), &own, "all.json");
        let full = super::super::file_reads::STORE_MAX - 1;
        compact_store(root.path(), "all.json", &own, full, true, |_| Ok(()))?;
        assert_eq!(own_journal_paths(root.path(), &own, "all.json"), before);
        assert_same_view(&read_view(root.path(), "all.json", &own)?, &baseline);

        let peer = "b".repeat(32);
        write_journal(root.path(), &peer, &"c".repeat(32), "all.json", Vec::new());
        let folder = root
            .path()
            .join("state")
            .join(&peer)
            .join(hash(b"all.json"));
        let peer_bytes = fs::metadata(folder.join(format!("{}.json", "c".repeat(32))))?.len();
        let view = read_view(root.path(), "all.json", &own)?;
        assert_eq!(view.other_bytes, peer_bytes);
        Ok(())
    }

    #[cfg(all(windows, feature = "dev"))]
    #[test]
    fn compaction_waits_while_the_relay_preview_may_be_turned_off() -> anyhow::Result<()> {
        use super::super::relay_preview::{Settings, disconnect};
        let root = tempfile::tempdir()?;
        let own = DeviceSettings::load_in(root.path())?.id;
        let store = "123-1.json";
        for index in 0..COMPACT_FILES {
            let task = format!("task-{index}");
            write_journal(
                root.path(),
                &own,
                &format!("{index:032x}"),
                store,
                vec![Change {
                    key: vec!["checked".into(), task.clone()],
                    at: index as u64 + 1,
                    value: Some(json!(task)),
                }],
            );
        }
        let mut settings = Settings::load(root.path())?;
        settings.enabled = true;
        settings.save(root.path())?;
        let mut session = Session::open(root.path(), store)?;
        let at = session.view.next_time()?;
        session.publish(
            vec![Change {
                key: vec!["messages".into(), "m1".into()],
                at,
                value: Some(json!({"id": "m1", "text": "hello"})),
            }],
            BTreeSet::new(),
        )?;
        drop(session);
        assert_eq!(
            own_journal_paths(root.path(), &own, store).len(),
            COMPACT_FILES + 1
        );
        let mut settings = Settings::load(root.path())?;
        settings.enabled = false;
        settings.save(root.path())?;
        disconnect(root.path())?;
        Ok(())
    }

    #[test]
    fn settle_versions_are_stable_across_compaction() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let own = DeviceSettings::load_in(root.path())?.id;
        for index in 0..2_u64 {
            write_journal(
                root.path(),
                &own,
                &format!("{index:032x}"),
                "all.json",
                vec![Change {
                    key: vec!["checked".into(), format!("task-{index}")],
                    at: index + 1,
                    value: (index == 0).then(|| json!("task")),
                }],
            );
        }
        let before = settle_versions(root.path(), "all.json")?;
        compact_for_test(root.path(), "all.json", &own, true)?;
        assert_eq!(settle_versions(root.path(), "all.json")?, before);
        Ok(())
    }

    #[test]
    fn a_refresh_with_a_listing_from_before_compaction_reads_the_new_files() -> io::Result<()> {
        let (root, own, baseline) = interruption_fixture(16)?;
        let folder = root.path().join("state").join(&own).join(hash(b"all.json"));
        let scope = super::super::file_reads::Scope::begin();
        assert_eq!(entries(&folder)?.len(), 3);
        let compact_root = root.path().to_owned();
        let compact_own = own.clone();
        std::thread::spawn(move || compact_for_test(&compact_root, "all.json", &compact_own, true))
            .join()
            .map_err(|_| io::Error::other("compaction worker panicked"))??;
        let view = read_view(root.path(), "all.json", &own)?;
        assert!(!view.own_bad && view.warnings.is_empty());
        assert_same_view(&view, &baseline);
        assert!(scope.failed().is_empty());
        Ok(())
    }

    #[test]
    fn readers_racing_compaction_do_not_report_the_store_unreadable() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let own = DeviceSettings::load_in(root.path())?.id;
        for index in 0..100_u64 {
            write_journal(
                root.path(),
                &own,
                &format!("{index:032x}"),
                "all.json",
                vec![Change {
                    key: vec!["checked".into(), format!("task-{index}")],
                    at: index + 1,
                    value: Some(json!("task")),
                }],
            );
        }
        let baseline = read_view(root.path(), "all.json", &own)?;
        let compact_root = root.path().to_owned();
        let compact_own = own.clone();
        let (ready, wait) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let lock_path = compact_root
                .join("local/locks")
                .join(format!("{}.lock", hash(b"all.json")));
            let _lock = store_io::lock(&lock_path)?;
            let mut signaled = false;
            compact_store(&compact_root, "all.json", &compact_own, 0, true, |stage| {
                if matches!(stage, CompactStage::Unlinked) {
                    if !signaled {
                        signaled = true;
                        ready
                            .send(())
                            .map_err(|_| io::Error::other("reader stopped"))?;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                Ok(())
            })?;
            Ok::<(), io::Error>(())
        });
        wait.recv_timeout(std::time::Duration::from_secs(10))
            .map_err(|error| io::Error::other(error.to_string()))?;
        let mut reads = 0;
        while reads < 50 || !worker.is_finished() {
            let view = read_view(root.path(), "all.json", &own)?;
            assert!(!view.own_bad && view.warnings.is_empty());
            assert_same_view(&view, &baseline);
            reads += 1;
        }
        worker
            .join()
            .map_err(|_| io::Error::other("compaction worker panicked"))??;
        Ok(())
    }

    #[test]
    fn publish_refuses_journal_exceeding_store_byte_limit() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut session = Session::open(root.path(), "organizations.json")?;
        session.view.other_bytes = super::super::file_reads::STORE_MAX - 10;
        let err = session
            .publish(
                vec![Change {
                    at: 1,
                    key: vec!["org:a".into()],
                    value: Some(json!({"name": "Alpha"})),
                }],
                BTreeSet::new(),
            )
            .unwrap_err();
        assert!(err.to_string().contains("Store byte limit exceeded"));
        let dir = root
            .path()
            .join("state")
            .join(&session.own)
            .join(hash("organizations.json".as_bytes()));
        assert!(
            !dir.exists()
                || own_journal_paths(root.path(), &session.own, "organizations.json").is_empty()
        );
        Ok(())
    }

    #[test]
    fn streaming_checksum_matches_buffered_hash_and_merge_owned_matches_merge() {
        let first = snapshot("first");
        let second = snapshot("second");
        let mut j1 = Journal {
            version: 2,
            workspace_id: None,
            device: "a".repeat(32),
            id: "1".repeat(32),
            store: super::super::summary_edits::FILE.into(),
            sources: BTreeSet::from(["src1".into()]),
            checksum: String::new(),
            signature: None,
            changes: vec![
                Change {
                    key: vec!["edits".into(), "m1:title".into()],
                    at: 10,
                    value: Some(summary_edit("old", vec![first])),
                },
                Change {
                    key: vec!["edits".into(), "m2:title".into()],
                    at: 20,
                    value: Some(summary_edit("keep", vec![])),
                },
            ],
        };
        let expected = hash(
            &serde_json::to_vec(&(
                j1.version,
                &j1.device,
                &j1.id,
                &j1.store,
                &j1.changes,
                &j1.sources,
            ))
            .unwrap(),
        );
        assert_eq!(j1.checksum().unwrap(), expected);
        j1.checksum = expected;

        let j2 = Journal {
            version: 2,
            workspace_id: None,
            device: "b".repeat(32),
            id: "2".repeat(32),
            store: super::super::summary_edits::FILE.into(),
            sources: BTreeSet::from(["src2".into()]),
            checksum: String::new(),
            signature: None,
            changes: vec![
                Change {
                    key: vec!["edits".into(), "m1:title".into()],
                    at: 15,
                    value: Some(summary_edit("new", vec![second])),
                },
                Change {
                    key: vec!["edits".into(), "m2:title".into()],
                    at: 5,
                    value: Some(summary_edit("stale", vec![])),
                },
            ],
        };

        let mut borrowed = View::default();
        borrowed.merge(&j1);
        borrowed.merge(&j2);
        let mut owned = View::default();
        owned.merge_owned(j1);
        owned.merge_owned(j2);
        assert_eq!(borrowed.values(), owned.values());
    }

    #[test]
    fn fast_path_value_report_matches_fallback_on_valid_corrupt_and_report_stores() -> io::Result<()>
    {
        let root = tempfile::tempdir()?;
        let own = DeviceSettings::load_in(root.path())?.id;
        write_journal(
            root.path(),
            &own,
            &format!("{:032x}", 1),
            "all.json",
            vec![
                Change {
                    key: vec!["checked".into(), "good-task".into()],
                    at: 10,
                    value: Some(json!("good-task")),
                },
                Change {
                    key: vec!["checked".into(), "bad-task".into()],
                    at: 11,
                    value: Some(json!(12345)),
                },
            ],
        );
        let (loaded, degraded) = load_report::<super::super::Saved>(root.path(), "all.json")?;
        assert!(degraded);
        assert!(loaded.checked.contains("good-task"));
        assert_eq!(loaded.checked.len(), 1);

        #[derive(Default, Serialize, Deserialize)]
        struct DummyReport {
            ok: bool,
        }
        write_journal(
            root.path(),
            &own,
            &format!("{:032x}", 2),
            "checks/2026-12-19.json",
            vec![
                Change {
                    key: vec!["report".into()],
                    at: 10,
                    value: Some(json!({"ok": true})),
                },
                Change {
                    key: vec!["unexpected".into()],
                    at: 11,
                    value: Some(json!({"bogus": true})),
                },
            ],
        );
        let skipped = diagnostics::<DummyReport>(root.path(), "checks/2026-12-19.json")?;
        assert_eq!(skipped, 1);
        Ok(())
    }

    #[test]
    fn journal_replay_scale_500_entries_across_50_journals() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let own = DeviceSettings::load_in(root.path())?.id;
        for batch in 0..50_u64 {
            let mut changes = Vec::with_capacity(20);
            for slot in 0..20_u64 {
                let task_idx = (batch * 10 + slot) % 500;
                changes.push(Change {
                    key: vec!["checked".into(), format!("task-{task_idx:04}")],
                    at: batch * 100 + slot + 1,
                    value: Some(json!(format!("task-{task_idx:04}"))),
                });
            }
            write_journal(
                root.path(),
                &own,
                &format!("{:032x}", batch + 1),
                "all.json",
                changes,
            );
        }
        let start = std::time::Instant::now();
        let (saved, degraded) = load_report::<super::super::Saved>(root.path(), "all.json")?;
        let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
        assert!(!degraded);
        assert_eq!(saved.checked.len(), 500);
        eprintln!("journal-replay n=500 journals=50 elapsed={elapsed_ms:.2}ms");
        Ok(())
    }

    fn journal_path(root: &Path, dev: &str, name: &str) -> PathBuf {
        root.join("state")
            .join(dev)
            .join(hash(b"all.json"))
            .join(name)
    }

    #[test]
    fn enrolled_workspace_persists_unique_uuids_and_legacy_mode_stays_v2() -> io::Result<()> {
        let (legacy, a, b) = (
            tempfile::tempdir()?,
            tempfile::tempdir()?,
            tempfile::tempdir()?,
        );
        let legacy_own = DeviceSettings::load_in(legacy.path())?.id;
        assert!(!super::super::workspace_trust::is_enrolled(legacy.path())?);
        update::<super::super::Saved>(legacy.path(), "all.json", |s| {
            s.checked.insert("legacy-task".into());
        })?;
        let legacy_json: Value = serde_json::from_slice(&fs::read(
            &own_journal_paths(legacy.path(), &legacy_own, "all.json")[0],
        )?)?;
        assert_eq!(legacy_json["version"], 2);
        assert!(
            legacy_json.get("workspace_id").is_none() && legacy_json.get("signature").is_none()
        );

        let ws_a = super::super::workspace_trust::enroll(a.path())?;
        let ws_b = super::super::workspace_trust::enroll(b.path())?;
        assert!(
            ws_a != ws_b
                && ws_a != meetings_domain::PERSONAL_WORKSPACE_ID
                && ws_b != meetings_domain::PERSONAL_WORKSPACE_ID
        );
        assert!(super::super::workspace_trust::enroll(a.path()).is_err());

        let loaded_a = super::super::workspace_trust::load_required(a.path())?;
        assert_eq!(loaded_a.workspace_id(), ws_a);
        assert!(
            a.path()
                .join("local/sync-trust/device-identity.bin")
                .exists()
        );
        assert!(
            !a.path()
                .join("state")
                .join(loaded_a.local_device_id())
                .join("device-identity.bin")
                .exists()
        );

        update::<super::super::Saved>(a.path(), "all.json", |s| {
            s.checked.insert("enrolled-task".into());
        })?;
        let a_json: Value = serde_json::from_slice(&fs::read(
            &own_journal_paths(a.path(), loaded_a.local_device_id(), "all.json")[0],
        )?)?;
        assert_eq!(a_json["version"], 3);
        assert_eq!(a_json["workspace_id"], ws_a.to_string());
        assert!(a_json["signature"].is_string());

        let (reopened, degraded) = load_report::<super::super::Saved>(a.path(), "all.json")?;
        assert!(!degraded && reopened.checked == BTreeSet::from(["enrolled-task".into()]));
        Ok(())
    }

    #[test]
    fn enrolled_v3_compaction_reopens_and_rejects_tamper_foreign_unknown_and_unseen_v2()
    -> io::Result<()> {
        let (a, b) = (tempfile::tempdir()?, tempfile::tempdir()?);
        let a_id = DeviceSettings::load_in(a.path())?.id;
        write_journal(
            a.path(),
            &a_id,
            &format!("{:032x}", 1),
            "all.json",
            vec![Change {
                key: vec!["checked".into(), "pre-enroll".into()],
                at: 1,
                value: Some(json!("pre-enroll")),
            }],
        );
        let ws_a = super::super::workspace_trust::enroll(a.path())?;
        let _ws_b = super::super::workspace_trust::enroll(b.path())?;
        let b_id = DeviceSettings::load_in(b.path())?.id;
        update::<super::super::Saved>(a.path(), "all.json", |s| {
            s.checked.insert("signed-task".into());
        })?;
        update::<super::super::Saved>(b.path(), "all.json", |s| {
            s.checked.insert("foreign-task".into());
        })?;
        let (ok_view, degraded) = load_report::<super::super::Saved>(a.path(), "all.json")?;
        assert!(
            !degraded
                && ok_view.checked.contains("pre-enroll")
                && ok_view.checked.contains("signed-task")
        );

        write_journal(
            a.path(),
            &a_id,
            &format!("{:032x}", 999),
            "all.json",
            vec![Change {
                key: vec!["checked".into(), "unseen-v2".into()],
                at: 2,
                value: Some(json!("unseen-v2")),
            }],
        );
        let (v, deg) = load_report::<super::super::Saved>(a.path(), "all.json")?;
        assert!(deg && !v.checked.contains("unseen-v2"));
        fs::remove_file(journal_path(a.path(), &a_id, &format!("{:032x}.json", 999)))?;

        let b_file = own_journal_paths(b.path(), &b_id, "all.json").remove(0);
        let foreign_dst = journal_path(
            a.path(),
            &b_id,
            &b_file.file_name().unwrap().to_string_lossy(),
        );
        store_io::publish(&foreign_dst, &fs::read(&b_file)?)?;
        let (v, deg) = load_report::<super::super::Saved>(a.path(), "all.json")?;
        assert!(deg && !v.checked.contains("foreign-task"));
        fs::remove_file(&foreign_dst)?;

        let unknown_id = "c".repeat(32);
        write_journal(
            a.path(),
            &unknown_id,
            &format!("{:032x}", 77),
            "all.json",
            vec![Change {
                key: vec!["checked".into(), "unknown-dev".into()],
                at: 3,
                value: Some(json!("unknown-dev")),
            }],
        );
        let (v, deg) = load_report::<super::super::Saved>(a.path(), "all.json")?;
        assert!(deg && !v.checked.contains("unknown-dev"));
        fs::remove_file(journal_path(
            a.path(),
            &unknown_id,
            &format!("{:032x}.json", 77),
        ))?;

        let before_compact = own_journal_paths(a.path(), &a_id, "all.json");
        assert_eq!(before_compact.len(), 2);
        let pre_v2_path = before_compact[0].clone();
        let pre_v2_bytes = fs::read(&pre_v2_path)?;
        compact_for_test(a.path(), "all.json", &a_id, true)?;
        let while_v2 = own_journal_paths(a.path(), &a_id, "all.json");
        assert_eq!(while_v2, before_compact);
        assert_eq!(fs::read(&pre_v2_path)?, pre_v2_bytes);
        let (v, deg) = load_report::<super::super::Saved>(a.path(), "all.json")?;
        assert!(!deg && v.checked.contains("pre-enroll") && v.checked.contains("signed-task"));

        fs::remove_file(&pre_v2_path)?;
        let second_v3 = journal_path(a.path(), &a_id, &format!("{:032x}.json", 78));
        write_signed_v3(a.path(), Some(a.path()), ws_a, &a_id, 78, "signed-second")?;
        compact_for_test(a.path(), "all.json", &a_id, true)?;
        let compacted = own_journal_paths(a.path(), &a_id, "all.json");
        assert_eq!(compacted.len(), 1);
        assert!(!second_v3.exists());
        let compacted_raw = fs::read(&compacted[0])?;
        let mut compacted_json: Value = serde_json::from_slice(&compacted_raw)?;
        assert_eq!(
            (
                compacted.len(),
                compacted_json["version"].as_u64(),
                compacted_json["workspace_id"].as_str()
            ),
            (1, Some(3), Some(ws_a.to_string().as_str()))
        );
        let (v, deg) = load_report::<super::super::Saved>(a.path(), "all.json")?;
        assert!(!deg && v.checked.contains("signed-task") && v.checked.contains("signed-second"));

        compacted_json["changes"][0]["value"] = json!("tampered");
        fs::write(&compacted[0], serde_json::to_vec(&compacted_json)?)?;
        let (v, deg) = load_report::<super::super::Saved>(a.path(), "all.json")?;
        assert!(deg && !v.checked.contains("tampered"));

        fs::write(&compacted[0], &compacted_raw)?;
        fs::write(a.path().join("local/sync-trust/trust.json"), b"{corrupt")?;
        assert!(load_report::<super::super::Saved>(a.path(), "all.json").is_err());
        Ok(())
    }

    fn pair_peer(
        sponsor: &Path,
        joiner: &Path,
    ) -> io::Result<(
        meetings_domain::Id<meetings_domain::entity::Workspace>,
        super::super::workspace_trust::PairingInvite,
        super::super::workspace_trust::JoinRequest,
    )> {
        use super::super::workspace_trust as wt;
        let inv = wt::create_pairing_invite(sponsor)?;
        let req = wt::prepare_join_request(joiner, &inv)?;
        let grant = wt::approve_join_request(sponsor, &inv, &req)?;
        let ws = wt::accept_pairing_grant(joiner, &inv, &grant)?;
        Ok((ws, inv, req))
    }
    fn write_signed_v3_changes(
        dst_root: &Path,
        signer_root: Option<&Path>,
        ws: meetings_domain::Id<meetings_domain::entity::Workspace>,
        device: &str,
        id: u128,
        changes: Vec<Change>,
    ) -> io::Result<PathBuf> {
        let mut j = Journal {
            version: 3,
            workspace_id: Some(ws),
            device: device.into(),
            id: format!("{id:032x}"),
            store: "all.json".into(),
            changes,
            sources: BTreeSet::new(),
            checksum: String::new(),
            signature: Some("0".repeat(128)),
        };
        j.checksum = j.checksum()?;
        if let Some(signer) = signer_root {
            j.signature = Some(
                super::super::workspace_trust::load_required(signer)?
                    .sign_journal_v3(&j.signing_bytes()?)?,
            );
        }
        let path = journal_path(dst_root, device, &format!("{id:032x}.json"));
        store_io::publish(&path, &j.bytes()?)?;
        Ok(path)
    }

    fn write_signed_v3(
        dst_root: &Path,
        signer_root: Option<&Path>,
        ws: meetings_domain::Id<meetings_domain::entity::Workspace>,
        device: &str,
        id: u128,
        item: &str,
    ) -> io::Result<()> {
        write_signed_v3_changes(
            dst_root,
            signer_root,
            ws,
            device,
            id,
            vec![Change {
                key: vec!["checked".into(), item.into()],
                at: 1,
                value: Some(json!(item)),
            }],
        )
        .map(drop)
    }

    #[test]
    fn pairing_adopts_workspace_uuid_and_revocation_preserves_accepted_history_only()
    -> io::Result<()> {
        use super::super::workspace_trust as wt;
        let (a, b, c, d) = (
            tempfile::tempdir()?,
            tempfile::tempdir()?,
            tempfile::tempdir()?,
            tempfile::tempdir()?,
        );
        let ws = wt::enroll(a.path())?;
        let inv = wt::create_pairing_invite(a.path())?;
        let req = wt::prepare_join_request(b.path(), &inv)?;
        let mut forged = req.clone();
        forged.nonce = hex::encode([0xabu8; 32]);
        assert!(wt::approve_join_request(a.path(), &inv, &forged).is_err());
        let grant = wt::approve_join_request(a.path(), &inv, &req)?;
        assert_eq!(wt::accept_pairing_grant(b.path(), &inv, &grant)?, ws);

        let b_id = DeviceSettings::load_in(b.path())?.id;
        update::<super::super::Saved>(b.path(), "all.json", |s| {
            s.checked.insert("before-revoke".into());
        })?;
        let b_file = own_journal_paths(b.path(), &b_id, "all.json").remove(0);
        let synced = a
            .path()
            .join("state")
            .join(&b_id)
            .join(hash(b"all.json"))
            .join(b_file.file_name().unwrap());
        store_io::publish(&synced, &fs::read(&b_file)?)?;
        let (before, degraded) = load_report::<super::super::Saved>(a.path(), "all.json")?;
        assert!(!degraded && before.checked.contains("before-revoke"));

        let pre_revoke = wt::load_required(a.path())?.events();
        let _ = wt::revoke_device(a.path(), &b_id)?;
        assert!(wt::apply_roster_update(a.path(), &pre_revoke).is_err());
        assert!(wt::approve_join_request(a.path(), &inv, &req).is_err());

        write_signed_v3(
            a.path(),
            Some(b.path()),
            ws,
            &b_id,
            888,
            "after-revoke-backdated",
        )?;
        let (after, degraded) = load_report::<super::super::Saved>(a.path(), "all.json")?;
        assert!(
            degraded
                && after.checked.contains("before-revoke")
                && !after.checked.contains("after-revoke-backdated")
        );

        let (c_ws, c_inv, c_req) = pair_peer(a.path(), c.path())?;
        assert_eq!(c_ws, ws);
        assert!(wt::approve_join_request(a.path(), &c_inv, &c_req).is_err());
        let fname = b_file.file_name().unwrap().to_string_lossy();
        store_io::publish(&journal_path(c.path(), &b_id, &fname), &fs::read(&b_file)?)?;
        write_signed_v3(
            c.path(),
            Some(b.path()),
            ws,
            &b_id,
            888,
            "after-revoke-backdated",
        )?;
        let (c_b, c_b_deg) = load_report::<super::super::Saved>(c.path(), "all.json")?;
        assert!(
            c_b_deg
                && c_b.checked.contains("before-revoke")
                && !c_b.checked.contains("after-revoke-backdated")
        );
        let (d_ws, _, _) = pair_peer(a.path(), d.path())?;
        assert_eq!(d_ws, ws);
        let d_id = DeviceSettings::load_in(d.path())?.id;
        let roster_d = wt::revoke_device(a.path(), &d_id)?;
        write_signed_v3(
            c.path(),
            Some(d.path()),
            ws,
            &d_id,
            901,
            "d-slip-before-update",
        )?;
        wt::apply_roster_update(c.path(), &roster_d)?;
        let (c_view, c_deg) = load_report::<super::super::Saved>(c.path(), "all.json")?;
        assert!(c_deg && !c_view.checked.contains("d-slip-before-update"));

        wt::apply_roster_update(b.path(), &roster_d)?;
        assert!(
            update::<super::super::Saved>(b.path(), "all.json", |s| {
                s.checked.insert("revoked-write".into());
            })
            .is_err()
        );
        Ok(())
    }

    /// Ensures pinned pre-revoke history survives when a revoked device compacts before learning
    /// of its revocation, while post-pin unpinned writes remain ignored.
    #[test]
    fn revoked_device_compacting_before_learning_revocation_keeps_pre_revoke_history()
    -> io::Result<()> {
        use super::super::workspace_trust as wt;
        let (a, b) = (tempfile::tempdir()?, tempfile::tempdir()?);
        let ws = wt::enroll(a.path())?;
        let _ = pair_peer(a.path(), b.path())?;
        let (a_id, b_id) = (
            DeviceSettings::load_in(a.path())?.id,
            DeviceSettings::load_in(b.path())?.id,
        );
        let key = vec!["checked".into(), "pre-revoke".into()];
        let original = write_signed_v3_changes(
            b.path(),
            Some(b.path()),
            ws,
            &b_id,
            42,
            vec![Change {
                key: key.clone(),
                at: 10,
                value: Some(json!("pre-revoke")),
            }],
        )?;
        let original_name = original.file_name().unwrap().to_string_lossy().into_owned();
        store_io::publish(
            &journal_path(a.path(), &b_id, &original_name),
            &fs::read(&original)?,
        )?;
        assert!(
            read_view(a.path(), "all.json", &a_id)?
                .items
                .contains_key(&key)
        );

        let _ = wt::revoke_device(a.path(), &b_id)?;
        write_signed_v3(
            b.path(),
            Some(b.path()),
            ws,
            &b_id,
            77,
            "post-pin-compacted",
        )?;
        compact_for_test(b.path(), "all.json", &b_id, true)?;
        assert!(!original.exists());
        let a_device_state = a.path().join("state").join(&b_id);
        fs::remove_dir_all(&a_device_state)?;
        copy_tree(&b.path().join("state").join(&b_id), &a_device_state)?;

        let after = read_view(a.path(), "all.json", &a_id)?;
        assert_eq!(
            after.items.get(&key).and_then(|r| r.value.as_ref()),
            Some(&json!("pre-revoke"))
        );
        assert!(
            !after
                .items
                .contains_key(&vec!["checked".into(), "post-pin-compacted".into()])
        );
        Ok(())
    }

    fn write_signed_v3_store(
        dst_root: &Path,
        signer_root: &Path,
        ws: meetings_domain::Id<meetings_domain::entity::Workspace>,
        device: &str,
        store: &str,
        id: u128,
        changes: Vec<Change>,
    ) -> io::Result<PathBuf> {
        let mut j = Journal {
            version: 3,
            workspace_id: Some(ws),
            device: device.into(),
            id: format!("{id:032x}"),
            store: store.into(),
            changes,
            sources: BTreeSet::new(),
            checksum: String::new(),
            signature: Some("0".repeat(128)),
        };
        j.checksum = j.checksum()?;
        j.signature = Some(
            super::super::workspace_trust::load_required(signer_root)?
                .sign_journal_v3(&j.signing_bytes()?)?,
        );
        let path = dst_root
            .join("state")
            .join(device)
            .join(hash(store.as_bytes()))
            .join(format!("{id:032x}.json"));
        store_io::publish(&path, &j.bytes()?)?;
        Ok(path)
    }

    #[test]
    fn discovery_streams_one_journal_at_a_time_across_large_stores() -> io::Result<()> {
        use super::super::workspace_trust as wt;
        let root = tempfile::tempdir()?;
        let ws = wt::enroll(root.path())?;
        let dev = DeviceSettings::load_in(root.path())?.id;
        let payload = json!("x".repeat(512_000));
        let stores_used = [
            "checks/2024-01-01.json",
            "checks/2024-01-02.json",
            "checks/2024-01-03.json",
            "checks/2024-01-04.json",
        ];
        let mut max_journal = 0usize;
        let mut total_bytes = 0usize;
        for (s_idx, store) in stores_used.iter().enumerate() {
            for j_idx in 0..2_u128 {
                let id = (s_idx as u128) * 100 + j_idx + 1;
                let path = write_signed_v3_store(
                    root.path(),
                    root.path(),
                    ws,
                    &dev,
                    store,
                    id,
                    vec![Change {
                        key: vec!["report".into()],
                        at: 10 + j_idx as u64,
                        value: Some(json!({
                            "schema_version": 1,
                            "date": "2024-01-01",
                            "pad": payload,
                        })),
                    }],
                )?;
                let len = fs::metadata(&path)?.len() as usize;
                max_journal = max_journal.max(len);
                total_bytes += len;
            }
        }
        assert!(total_bytes > max_journal * 4);

        reset_peak_journal_bytes();
        let discovered = stores(root.path())?;
        for store in stores_used {
            assert!(discovered.contains(&store.to_string()));
        }
        assert!(peak_journal_bytes() > 0);
        assert!(peak_journal_bytes() <= max_journal);

        reset_peak_journal_bytes();
        assert!(!ingestion_revision(root.path())?.is_empty());
        assert!(peak_journal_bytes() > 0);
        assert!(peak_journal_bytes() <= max_journal);
        Ok(())
    }

    #[test]
    fn store_byte_limit_still_fails_for_genuinely_over_limit_unique_data() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let dev = "a".repeat(32);
        let folder = root.path().join("state").join(&dev).join(hash(b"all.json"));
        fs::create_dir_all(&folder)?;
        let first = folder.join(format!("{:032x}.json", 1));
        fs::write(&first, vec![b'x'; 4_000_000])?;
        for index in 2..=68_u32 {
            fs::hard_link(&first, folder.join(format!("{index:032x}.json")))?;
        }
        let error = read_view(root.path(), "all.json", &dev).err().unwrap();
        assert!(error.to_string().contains("Store byte limit exceeded"));
        Ok(())
    }

    #[test]
    fn discovery_enforces_store_hash() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let dev = "a".repeat(32);
        write_journal(
            root.path(),
            &dev,
            &format!("{:032x}", 1),
            "all.json",
            vec![Change {
                key: vec!["checked".into(), "correct-folder".into()],
                at: 1,
                value: Some(json!("correct-folder")),
            }],
        );
        let mut misplaced = Journal {
            version: 2,
            workspace_id: None,
            device: dev.clone(),
            id: format!("{:032x}", 2),
            store: "projects.json".into(),
            changes: vec![Change {
                key: vec!["checked".into(), "wrong-folder".into()],
                at: 1,
                value: Some(json!("wrong-folder")),
            }],
            sources: BTreeSet::new(),
            checksum: String::new(),
            signature: None,
        };
        misplaced.checksum = misplaced.checksum()?;
        let wrong_path = root
            .path()
            .join("state")
            .join(&dev)
            .join(hash(b"all.json"))
            .join(format!("{:032x}.json", 2));
        store_io::publish(&wrong_path, &misplaced.bytes()?)?;

        let discovered = stores(root.path())?;
        assert!(discovered.iter().any(|store| store == "all.json"));
        assert!(!discovered.iter().any(|store| store == "projects.json"));
        let pins = super::super::workspace_trust::scan_v2_pins(root.path())?;
        let correct = format!("state/{dev}/{}/{:032x}.json", hash(b"all.json"), 1);
        assert_eq!(pins.keys().cloned().collect::<Vec<_>>(), vec![correct]);
        Ok(())
    }

    #[test]
    fn multi_owner_store_budget() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let owners = ["a".repeat(32), "b".repeat(32)];
        for (owner, count) in owners.iter().zip([32usize, 33usize]) {
            let mut journal = Journal {
                version: 2,
                workspace_id: None,
                device: owner.clone(),
                id: format!("{:032x}", 1),
                store: "all.json".into(),
                changes: vec![Change {
                    key: vec!["checked".into(), format!("{owner}-fit")],
                    at: 1,
                    value: Some(json!("fit")),
                }],
                sources: BTreeSet::new(),
                checksum: String::new(),
                signature: None,
            };
            let folder = root
                .path()
                .join("state")
                .join(owner)
                .join(hash(b"all.json"));
            fs::create_dir_all(&folder)?;
            for index in 1..=count {
                journal.id = format!("{index:032x}");
                journal.checksum = journal.checksum()?;
                let mut bytes = journal.bytes()?;
                bytes.resize(super::super::file_reads::JOURNAL_MAX as usize, b' ');
                assert!(parse_journal(&bytes, owner, Some("all.json")).is_ok());
                fs::write(folder.join(format!("{index:032x}.json")), bytes)?;
            }
        }

        let error = read_view(root.path(), "all.json", &owners[0])
            .err()
            .unwrap();
        assert!(error.to_string().contains("Store byte limit exceeded"));
        fs::remove_dir_all(root.path().join("state").join(&owners[1]))?;
        let view = read_view(root.path(), "all.json", &owners[0])?;
        assert!(
            view.items
                .contains_key(&vec!["checked".into(), format!("{}-fit", owners[0])]),
            "keys: {:?}; warnings: {:?}",
            view.items.keys().collect::<Vec<_>>(),
            view.warnings
        );
        Ok(())
    }

    #[test]
    fn invalid_candidate_never_pinned() -> io::Result<()> {
        use super::super::workspace_trust as wt;
        let (a, b, staging) = (
            tempfile::tempdir()?,
            tempfile::tempdir()?,
            tempfile::tempdir()?,
        );
        let a_id = DeviceSettings::load_in(a.path())?.id;
        write_journal(
            a.path(),
            &a_id,
            &format!("{:032x}", 1),
            "all.json",
            vec![Change {
                key: vec!["checked".into(), "genesis-v2".into()],
                at: 1,
                value: Some(json!("genesis-v2")),
            }],
        );
        let genesis_bytes = fs::read(journal_path(a.path(), &a_id, &format!("{:032x}.json", 1)))?;
        let ws = wt::enroll(a.path())?;
        let _ = pair_peer(a.path(), b.path())?;
        store_io::publish(
            &journal_path(b.path(), &a_id, &format!("{:032x}.json", 1)),
            &genesis_bytes,
        )?;
        write_signed_v3(b.path(), Some(a.path()), ws, &a_id, 2, "valid-v3-history")?;
        let staged = write_signed_v3_changes(
            staging.path(),
            Some(a.path()),
            ws,
            &a_id,
            3,
            vec![Change {
                key: vec!["checked".into(), "misplaced-v3-history".into()],
                at: 1,
                value: Some(json!("misplaced-v3-history")),
            }],
        )?;
        let wrong_hash = "0".repeat(64);
        let wrong_dir = b.path().join("state").join(&a_id).join(&wrong_hash);
        fs::create_dir_all(&wrong_dir)?;
        fs::write(
            wrong_dir.join(format!("{:032x}.json", 3)),
            fs::read(staged)?,
        )?;

        let roster = wt::revoke_device(b.path(), &a_id)?;
        let pins = &roster.last().unwrap().pinned_history;
        let store_hash = hash(b"all.json");
        let genesis_rel = format!("state/{a_id}/{store_hash}/{:032x}.json", 1);
        let v3_rel = format!("state/{a_id}/{store_hash}/{:032x}.json", 2);
        let wrong_rel = format!("state/{a_id}/{wrong_hash}/{:032x}.json", 3);
        assert!(pins.contains_key(&genesis_rel));
        assert!(pins.contains_key(&v3_rel));
        assert!(!pins.contains_key(&wrong_rel));
        assert_eq!(pins.len(), 2);
        Ok(())
    }

    #[test]
    fn two_revocations_of_4500_journals_keep_workspace_discovery_working() -> io::Result<()> {
        use super::super::workspace_trust as wt;
        let (a, b, c) = (
            tempfile::tempdir()?,
            tempfile::tempdir()?,
            tempfile::tempdir()?,
        );
        let ws = wt::enroll(a.path())?;
        let _ = pair_peer(a.path(), b.path())?;
        let _ = pair_peer(a.path(), c.path())?;
        let (a_id, b_id, c_id) = (
            DeviceSettings::load_in(a.path())?.id,
            DeviceSettings::load_in(b.path())?.id,
            DeviceSettings::load_in(c.path())?.id,
        );
        let stores_used = ["checks/2024-01-01.json", "checks/2024-01-02.json"];
        for (peer_root, peer_id) in [(b.path(), &b_id), (c.path(), &c_id)] {
            for (store_idx, store) in stores_used.iter().enumerate() {
                for index in 0..2_250_u128 {
                    let id = (store_idx as u128) * 10_000 + index + 1;
                    write_signed_v3_store(
                        a.path(),
                        peer_root,
                        ws,
                        peer_id,
                        store,
                        id,
                        vec![Change {
                            key: vec!["report".into()],
                            at: 10 + index as u64,
                            value: Some(json!({"schema_version": 1, "date": "2024-01-01"})),
                        }],
                    )?;
                }
            }
            let _ = wt::revoke_device(a.path(), peer_id)?;
        }
        let discovered = stores(a.path())?;
        for store in stores_used {
            assert!(discovered.contains(&store.to_string()));
        }
        assert!(!ingestion_revision(a.path())?.is_empty());
        for store in stores_used {
            let view = read_view(a.path(), store, &a_id)?;
            assert!(view.items.contains_key(&vec!["report".into()]));
        }
        Ok(())
    }

    #[test]
    fn legacy_import_chunks_oversized_migration_and_retries_without_duplicates() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let _ = super::super::workspace_trust::enroll(root.path())?;
        let own = DeviceSettings::load_in(root.path())?.id;
        let padding = "x".repeat(400);
        let checked: Vec<String> = (0..10_001)
            .map(|index| format!("legacy-task-{index}-{padding}"))
            .collect();
        fs::write(
            root.path().join("all.json"),
            serde_json::to_vec(&json!({ "checked": checked }))?,
        )?;
        update::<super::super::Saved>(root.path(), "all.json", |s| {
            s.checked.insert("post-migration-task".into());
        })?;

        let paths = own_journal_paths(root.path(), &own, "all.json");
        assert!(paths.len() >= 2);
        let mut marker_bearing = 0;
        for path in &paths {
            let bytes = fs::read(path)?;
            assert!(bytes.len() <= 4 * 1024 * 1024);
            let journal: Value = serde_json::from_slice(&bytes)?;
            assert!(
                journal["changes"].as_array().unwrap().len() <= V3_MAX_CHANGES,
                "chunk exceeds the v3 change limit"
            );
            if !journal["sources"].as_array().unwrap().is_empty() {
                marker_bearing += 1;
            }
        }
        assert_eq!(marker_bearing, 1);

        let (reopened, degraded) = load_report::<super::super::Saved>(root.path(), "all.json")?;
        assert!(!degraded);
        for index in 0..10_001 {
            assert!(
                reopened
                    .checked
                    .contains(&format!("legacy-task-{index}-{padding}"))
            );
        }
        assert!(reopened.checked.contains("post-migration-task"));

        let committed: BTreeMap<_, _> = paths
            .iter()
            .map(|path| {
                let name = path.file_name().unwrap().to_owned();
                fs::read(path).map(|bytes| (name, hash(&bytes)))
            })
            .collect::<io::Result<_>>()?;
        let marker_path = paths
            .iter()
            .find(|path| {
                let journal: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
                !journal["sources"].as_array().unwrap().is_empty()
            })
            .unwrap()
            .clone();
        fs::remove_file(&marker_path)?;

        update::<super::super::Saved>(root.path(), "all.json", |s| {
            s.checked.insert("retry-task".into());
        })?;
        let retried: BTreeMap<_, _> = own_journal_paths(root.path(), &own, "all.json")
            .into_iter()
            .filter(|path| committed.contains_key(&path.file_name().unwrap().to_owned()))
            .map(|path| {
                let name = path.file_name().unwrap().to_owned();
                fs::read(path).map(|bytes| (name, hash(&bytes)))
            })
            .collect::<io::Result<_>>()?;
        assert_eq!(retried, committed);
        let (after_retry, degraded) = load_report::<super::super::Saved>(root.path(), "all.json")?;
        assert!(!degraded);
        for index in 0..10_001 {
            assert!(
                after_retry
                    .checked
                    .contains(&format!("legacy-task-{index}-{padding}"))
            );
        }
        assert!(after_retry.checked.contains("retry-task"));
        Ok(())
    }

    #[test]
    fn legacy_import_normalizes_far_future_seed_so_enrolled_edits_still_work() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let _ = super::super::workspace_trust::enroll(root.path())?;
        let own = DeviceSettings::load_in(root.path())?.id;
        let far_text = (chrono::Utc::now() + chrono::Duration::days(1100)).to_rfc3339();
        fs::write(
            root.path().join("all.json"),
            serde_json::to_vec(&json!({
                "messages": [{ "role": "user", "text": "future seed", "at": far_text }]
            }))?,
        )?;
        update::<super::super::Saved>(root.path(), "all.json", |s| {
            s.checked.insert("post-migration-task".into());
        })?;

        let mut seeds = 0;
        for path in own_journal_paths(root.path(), &own, "all.json") {
            let journal: Value = serde_json::from_slice(&fs::read(path)?)?;
            for change in journal["changes"].as_array().unwrap() {
                if change["value"]["text"] == "future seed" {
                    assert_eq!(change["value"]["at"], far_text.as_str());
                    seeds += 1;
                }
            }
        }
        assert_eq!(seeds, 1);

        let (reopened, degraded) = load_report::<super::super::Saved>(root.path(), "all.json")?;
        assert!(!degraded && reopened.checked.contains("post-migration-task"));
        assert!(reopened.messages.iter().any(|m| m.text == "future seed"));

        let mut session = Session::open(root.path(), "all.json")?;
        let beyond = clock_nanos()? + V3_MAX_FUTURE_NANOS + 60 * 1_000_000_000;
        let err = session
            .publish(
                vec![Change {
                    key: vec!["checked".into(), "far-future".into()],
                    at: beyond,
                    value: Some(json!("far-future")),
                }],
                BTreeSet::new(),
            )
            .expect_err("an ordinary far-future v3 change must still be rejected");
        assert!(err.to_string().contains("too far in the future"));
        drop(session);

        let (after, degraded) = load_report::<super::super::Saved>(root.path(), "all.json")?;
        assert!(!degraded && after.checked.contains("post-migration-task"));
        assert!(!after.checked.contains("far-future"));
        Ok(())
    }

    #[test]
    fn enrollment_compaction_normalizes_pre_fix_far_future_v2_seed() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let own = DeviceSettings::load_in(root.path())?.id;
        let mut journal = Journal {
            version: 2,
            workspace_id: None,
            device: own.clone(),
            id: format!("{:031}1", 0),
            store: "all.json".into(),
            changes: vec![Change {
                key: vec!["checked".into(), "pre-fix-seed".into()],
                at: clock_nanos()? + 1100 * 86_400 * 1_000_000_000,
                value: Some(json!("pre-fix-seed")),
            }],
            sources: BTreeSet::new(),
            checksum: String::new(),
            signature: None,
        };
        journal.checksum = journal.checksum()?;
        let folder = root.path().join("state").join(&own).join(hash(b"all.json"));
        fs::create_dir_all(&folder)?;
        fs::write(
            folder.join(format!("{}.json", journal.id)),
            journal.bytes()?,
        )?;

        let _ = super::super::workspace_trust::enroll(root.path())?;
        let compacted = compact_store(root.path(), "all.json", &own, 0, true, |_| Ok(()))?;
        assert!(!compacted.is_empty());
        let (reopened, degraded) = load_report::<super::super::Saved>(root.path(), "all.json")?;
        assert!(!degraded && reopened.checked.contains("pre-fix-seed"));
        Ok(())
    }

    #[test]
    fn compaction_preserves_winner_with_competing_far_future_v2_seeds() -> io::Result<()> {
        let (a, b) = (tempfile::tempdir()?, tempfile::tempdir()?);
        let a_id = DeviceSettings::load_in(a.path())?.id;
        let b_id = DeviceSettings::load_in(b.path())?.id;
        let future_winner = clock_nanos()? + 1200 * 86_400 * 1_000_000_000;
        let future_loser = future_winner - 86_400 * 1_000_000_000;
        let key = vec!["checked".into(), "competing".into()];
        let write_v2 =
            |root: &Path, device: &str, id: u128, at: u64, val: &str| -> io::Result<PathBuf> {
                let mut j = Journal {
                    version: 2,
                    workspace_id: None,
                    device: device.into(),
                    id: format!("{id:032x}"),
                    store: "all.json".into(),
                    changes: vec![Change {
                        key: key.clone(),
                        at,
                        value: Some(json!(val)),
                    }],
                    sources: BTreeSet::new(),
                    checksum: String::new(),
                    signature: None,
                };
                j.checksum = j.checksum()?;
                let path = root
                    .join("state")
                    .join(device)
                    .join(hash(b"all.json"))
                    .join(format!("{id:032x}.json"));
                store_io::publish(&path, &j.bytes()?)?;
                Ok(path)
            };
        let a_v2 = write_v2(a.path(), &a_id, 1, future_winner, "winner-a")?;
        let _b_v2 = write_v2(a.path(), &b_id, 1, future_loser, "loser-b")?;

        let _ = super::super::workspace_trust::enroll(a.path())?;
        let before = read_view(a.path(), "all.json", &a_id)?;
        assert_eq!(
            before.items.get(&key).and_then(|r| r.value.as_ref()),
            Some(&json!("winner-a"))
        );

        let _ = compact_store(a.path(), "all.json", &a_id, 0, true, |_| Ok(()))?;
        assert!(a_v2.exists());

        let after = read_view(a.path(), "all.json", &a_id)?;
        assert_eq!(
            after.items.get(&key).and_then(|r| r.value.as_ref()),
            Some(&json!("winner-a"))
        );
        let (reopened, degraded) = load_report::<super::super::Saved>(a.path(), "all.json")?;
        assert!(!degraded);
        assert!(reopened.checked.contains("winner-a"));
        assert!(!reopened.checked.contains("loser-b"));
        Ok(())
    }

    #[test]
    fn compaction_keeps_pinned_v2_journals_untouched_and_compacts_v3_journals() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let own = DeviceSettings::load_in(root.path())?.id;
        let folder = root.path().join("state").join(&own).join(hash(b"all.json"));
        fs::create_dir_all(&folder)?;
        let future_at = clock_nanos()? + 1200 * 86_400 * 1_000_000_000;
        let mut far_v2 = Journal {
            version: 2,
            workspace_id: None,
            device: own.clone(),
            id: format!("{:032x}", 1),
            store: "all.json".into(),
            changes: vec![
                Change {
                    key: vec!["checked".into(), "deferred-future".into()],
                    at: future_at,
                    value: Some(json!("deferred-future")),
                },
                Change {
                    key: vec!["checked".into(), "v2-normal".into()],
                    at: 10,
                    value: Some(json!("v2-normal")),
                },
            ],
            sources: BTreeSet::new(),
            checksum: String::new(),
            signature: None,
        };
        far_v2.checksum = far_v2.checksum()?;
        let far_bytes = far_v2.bytes()?;
        let far_path = folder.join(format!("{}.json", far_v2.id));
        store_io::publish(&far_path, &far_bytes)?;

        let ws = super::super::workspace_trust::enroll(root.path())?;
        let trust = super::super::workspace_trust::load_required(root.path())?;
        let mut v3_paths = Vec::new();
        for id in 2..=3_u128 {
            let mut j = Journal {
                version: 3,
                workspace_id: Some(ws),
                device: own.clone(),
                id: format!("{id:032x}"),
                store: "all.json".into(),
                changes: vec![Change {
                    key: vec!["checked".into(), format!("normal-{id}")],
                    at: 10 + id as u64,
                    value: Some(json!(format!("normal-{id}"))),
                }],
                sources: BTreeSet::new(),
                checksum: String::new(),
                signature: None,
            };
            j.checksum = j.checksum()?;
            j.signature = Some(trust.sign_journal_v3(&j.signing_bytes()?)?);
            let path = folder.join(format!("{}.json", j.id));
            store_io::publish(&path, &j.bytes()?)?;
            v3_paths.push(path);
        }

        let compacted = compact_store(root.path(), "all.json", &own, 0, true, |_| Ok(()))?;
        assert_eq!(fs::read(&far_path)?, far_bytes);
        for path in &v3_paths {
            assert!(path.exists());
        }
        assert_eq!(compacted.len(), 3);

        let (reopened, degraded) = load_report::<super::super::Saved>(root.path(), "all.json")?;
        assert!(!degraded);
        assert!(reopened.checked.contains("deferred-future"));
        assert!(reopened.checked.contains("v2-normal"));
        assert!(reopened.checked.contains("normal-2"));
        assert!(reopened.checked.contains("normal-3"));
        Ok(())
    }

    #[test]
    fn compaction_preserves_equal_time_winner_in_non_input_v2_journal() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let own = DeviceSettings::load_in(root.path())?.id;
        let folder = root.path().join("state").join(&own).join(hash(b"all.json"));
        fs::create_dir_all(&folder)?;
        let future_at = clock_nanos()? + 1200 * 86_400 * 1_000_000_000;
        let key = vec!["checked".into(), "overlap".into()];
        let mut winner_v2 = Journal {
            version: 2,
            workspace_id: None,
            device: own.clone(),
            id: format!("{:032x}", 2),
            store: "all.json".into(),
            changes: vec![
                Change {
                    key: key.clone(),
                    at: 10,
                    value: Some(json!("winner-v2")),
                },
                Change {
                    key: vec!["checked".into(), "unrelated-future".into()],
                    at: future_at,
                    value: Some(json!("unrelated-future")),
                },
            ],
            sources: BTreeSet::new(),
            checksum: String::new(),
            signature: None,
        };
        winner_v2.checksum = winner_v2.checksum()?;
        let winner_bytes = winner_v2.bytes()?;
        let winner_path = folder.join(format!("{}.json", winner_v2.id));
        store_io::publish(&winner_path, &winner_bytes)?;

        let ws = super::super::workspace_trust::enroll(root.path())?;
        let trust = super::super::workspace_trust::load_required(root.path())?;
        let mut loser_v3 = Journal {
            version: 3,
            workspace_id: Some(ws),
            device: own.clone(),
            id: format!("{:032x}", 1),
            store: "all.json".into(),
            changes: vec![
                Change {
                    key: key.clone(),
                    at: 10,
                    value: Some(json!("loser-v3")),
                },
                Change {
                    key: vec!["checked".into(), "surviving-v3".into()],
                    at: 11,
                    value: Some(json!("surviving-v3")),
                },
            ],
            sources: BTreeSet::new(),
            checksum: String::new(),
            signature: None,
        };
        loser_v3.checksum = loser_v3.checksum()?;
        loser_v3.signature = Some(trust.sign_journal_v3(&loser_v3.signing_bytes()?)?);
        store_io::publish(
            &folder.join(format!("{}.json", loser_v3.id)),
            &loser_v3.bytes()?,
        )?;

        let _ = compact_store(root.path(), "all.json", &own, 0, true, |_| Ok(()))?;
        assert_eq!(fs::read(&winner_path)?, winner_bytes);
        let after = read_view(root.path(), "all.json", &own)?;
        assert_eq!(
            after.items.get(&key).and_then(|r| r.value.as_ref()),
            Some(&json!("winner-v2"))
        );
        let (reopened, degraded) = load_report::<super::super::Saved>(root.path(), "all.json")?;
        assert!(!degraded);
        assert!(reopened.checked.contains("winner-v2"));
        assert!(!reopened.checked.contains("loser-v3"));
        assert!(reopened.checked.contains("surviving-v3"));
        Ok(())
    }

    #[test]
    fn legacy_import_retry_after_publish_fault_commits_each_chunk_once() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let _ = super::super::workspace_trust::enroll(root.path())?;
        let own = DeviceSettings::load_in(root.path())?.id;
        let checked: Vec<String> = (0..10_001)
            .map(|index| format!("legacy-fault-task-{index}"))
            .collect();
        fs::write(
            root.path().join("all.json"),
            serde_json::to_vec(&json!({ "checked": checked }))?,
        )?;
        super::super::store_io::publish_fault::arm_before_link();
        assert!(
            update::<super::super::Saved>(root.path(), "all.json", |s| {
                s.checked.insert("never-committed".into());
            })
            .is_err()
        );
        update::<super::super::Saved>(root.path(), "all.json", |s| {
            s.checked.insert("committed-after-retry".into());
        })?;
        let (reopened, degraded) = load_report::<super::super::Saved>(root.path(), "all.json")?;
        assert!(!degraded);
        assert!(reopened.checked.contains("committed-after-retry"));
        for index in 0..10_001 {
            assert!(
                reopened
                    .checked
                    .contains(&format!("legacy-fault-task-{index}"))
            );
        }
        let journals: Vec<Value> = own_journal_paths(root.path(), &own, "all.json")
            .iter()
            .map(|path| serde_json::from_slice(&fs::read(path).unwrap()).unwrap())
            .collect();
        assert!(journals.len() >= 2);
        assert_eq!(
            journals
                .iter()
                .filter(|j| !j["sources"].as_array().unwrap().is_empty())
                .count(),
            1
        );
        Ok(())
    }

    #[test]
    fn missing_trust_fails_closed_for_enrolled_data_and_v3_without_trust() -> io::Result<()> {
        let a = tempfile::tempdir()?;
        let ws = super::super::workspace_trust::enroll(a.path())?;
        update::<super::super::Saved>(a.path(), "all.json", |s| {
            s.checked.insert("secret".into());
        })?;
        fs::remove_file(a.path().join("local/sync-trust/device-identity.bin"))?;
        assert!(load_report::<super::super::Saved>(a.path(), "all.json").is_err());

        let bare = tempfile::tempdir()?;
        let bare_id = DeviceSettings::load_in(bare.path())?.id;
        let bad_v2 = journal_path(bare.path(), &bare_id, &format!("{:032x}.json", 1));
        store_io::publish(&bad_v2, b"{not-valid-v2")?;
        assert!(super::super::workspace_trust::scan_v2_pins(bare.path())?.is_empty());
        fs::remove_file(&bad_v2)?;
        write_signed_v3(bare.path(), None, ws, &bare_id, 123, "untrusted-v3")?;
        let (loaded, degraded) = load_report::<super::super::Saved>(bare.path(), "all.json")?;
        assert!(degraded && loaded.checked.is_empty());
        Ok(())
    }

    #[test]
    fn pairing_transfers_signed_genesis_v2_pins_across_hops_and_refuses_dirty_joiner()
    -> io::Result<()> {
        use super::super::workspace_trust as wt;
        let (a, dirty, b, c, late) = (
            tempfile::tempdir()?,
            tempfile::tempdir()?,
            tempfile::tempdir()?,
            tempfile::tempdir()?,
            tempfile::tempdir()?,
        );
        let (a_id, dirty_id) = (
            DeviceSettings::load_in(a.path())?.id,
            DeviceSettings::load_in(dirty.path())?.id,
        );
        let pre_name = format!("{:032x}.json", 1);
        write_journal(
            a.path(),
            &a_id,
            &format!("{:032x}", 1),
            "all.json",
            vec![Change {
                key: vec!["checked".into(), "pre-enroll-a".into()],
                at: 1,
                value: Some(json!("pre-enroll-a")),
            }],
        );
        let _ws = wt::enroll(a.path())?;
        write_journal(
            dirty.path(),
            &dirty_id,
            &format!("{:032x}", 2),
            "all.json",
            vec![Change {
                key: vec!["checked".into(), "joiner-untrusted".into()],
                at: 1,
                value: Some(json!("joiner-untrusted")),
            }],
        );
        let dirty_inv = wt::create_pairing_invite(a.path())?;
        let err = wt::prepare_join_request(dirty.path(), &dirty_inv).unwrap_err();
        assert!(err.to_string().contains("clean data directory"), "{err}");
        assert!(!wt::is_enrolled(dirty.path())?);
        assert!(
            !dirty
                .path()
                .join("local/sync-trust-pending/device-identity.bin")
                .exists()
        );
        update::<super::super::Saved>(dirty.path(), "all.json", |s| {
            s.checked.insert("legacy-still-writable".into());
        })?;
        let (dirty_view, dirty_deg) = load_report::<super::super::Saved>(dirty.path(), "all.json")?;
        assert!(!dirty_deg);
        assert!(dirty_view.checked.contains("joiner-untrusted"));
        assert!(dirty_view.checked.contains("legacy-still-writable"));

        let late_id = DeviceSettings::load_in(late.path())?.id;
        let late_inv = wt::create_pairing_invite(a.path())?;
        let late_req = wt::prepare_join_request(late.path(), &late_inv)?;
        let late_grant = wt::approve_join_request(a.path(), &late_inv, &late_req)?;
        store_io::publish(
            &journal_path(late.path(), &late_id, &format!("{:032x}.json", 3)),
            b"{malformed",
        )?;
        let late_err = wt::accept_pairing_grant(late.path(), &late_inv, &late_grant).unwrap_err();
        assert!(
            late_err.to_string().contains("clean data directory"),
            "{late_err}"
        );
        assert!(!wt::is_enrolled(late.path())?);
        fs::remove_file(journal_path(
            late.path(),
            &late_id,
            &format!("{:032x}.json", 3),
        ))?;
        update::<super::super::Saved>(late.path(), "all.json", |s| {
            s.checked.insert("late-still-writable".into());
        })?;
        let (late_view, late_deg) = load_report::<super::super::Saved>(late.path(), "all.json")?;
        assert!(!late_deg && late_view.checked.contains("late-still-writable"));

        let _ = pair_peer(a.path(), b.path())?;
        let pre_bytes = fs::read(journal_path(a.path(), &a_id, &pre_name))?;
        store_io::publish(&journal_path(b.path(), &a_id, &pre_name), &pre_bytes)?;
        let (b_view, b_deg) = load_report::<super::super::Saved>(b.path(), "all.json")?;
        assert!(!b_deg && b_view.checked.contains("pre-enroll-a"));

        let _ = pair_peer(b.path(), c.path())?;
        store_io::publish(&journal_path(c.path(), &a_id, &pre_name), &pre_bytes)?;
        let (c_view, c_deg) = load_report::<super::super::Saved>(c.path(), "all.json")?;
        assert!(!c_deg && c_view.checked.contains("pre-enroll-a"));

        let mut c_trust: Value =
            serde_json::from_slice(&fs::read(c.path().join("local/sync-trust/trust.json"))?)?;
        c_trust["roster"][0]["pinned_history"]["state/tampered.json"] = json!("0".repeat(64));
        fs::write(
            c.path().join("local/sync-trust/trust.json"),
            serde_json::to_vec(&c_trust)?,
        )?;
        assert!(load_report::<super::super::Saved>(c.path(), "all.json").is_err());
        Ok(())
    }

    #[test]
    fn enrolled_compaction_splits_over_v3_max_changes_and_reopens_equally() -> io::Result<()> {
        let a = tempfile::tempdir()?;
        let ws = super::super::workspace_trust::enroll(a.path())?;
        let a_id = DeviceSettings::load_in(a.path())?.id;
        let trust = super::super::workspace_trust::load_required(a.path())?;
        let total = V3_MAX_CHANGES + 25;
        let split = total / 2;
        for (idx, range) in [(1u128, 0..split), (2u128, split..total)] {
            let changes = range
                .map(|i| {
                    let name = format!("t{i}");
                    Change {
                        key: vec!["checked".into(), name.clone()],
                        at: i as u64 + 1,
                        value: Some(json!(name)),
                    }
                })
                .collect();
            let mut j = Journal {
                version: 3,
                workspace_id: Some(ws),
                device: a_id.clone(),
                id: format!("{idx:032x}"),
                store: "all.json".into(),
                changes,
                sources: BTreeSet::new(),
                checksum: String::new(),
                signature: None,
            };
            j.checksum = j.checksum()?;
            j.signature = Some(trust.sign_journal_v3(&j.signing_bytes()?)?);
            store_io::publish(
                &journal_path(a.path(), &a_id, &format!("{idx:032x}.json")),
                &j.bytes()?,
            )?;
        }
        compact_for_test(a.path(), "all.json", &a_id, true)?;
        let paths = own_journal_paths(a.path(), &a_id, "all.json");
        assert!(paths.len() > 1);
        for p in &paths {
            let j: Value = serde_json::from_slice(&fs::read(p)?)?;
            assert_eq!(j["version"], 3);
            assert!(j["changes"].as_array().unwrap().len() <= V3_MAX_CHANGES);
        }
        let (reopened, degraded) = load_report::<super::super::Saved>(a.path(), "all.json")?;
        assert!(!degraded && reopened.checked.len() == total);
        Ok(())
    }

    fn isolate() -> io::Result<tempfile::TempDir> {
        tempfile::tempdir_in(crate::test_home())
    }

    fn interrupted_import(root: &Path, count: usize) -> io::Result<(String, PathBuf)> {
        let own = DeviceSettings::load_in(root)?.id;
        let checked: Vec<_> = (0..count).map(|n| format!("Northwind-{n}")).collect();
        let bytes = serde_json::to_vec(&json!({"checked":checked}))?;
        let source = hash(&serde_json::to_vec(&("all.json", &bytes))?);
        let backup = root
            .join("backups/sync-migration")
            .join(&own)
            .join(source)
            .join("all.json");
        fs::write(root.join("all.json"), &bytes)?;
        arm_publish_fail_at_chunk(0);
        assert!(prepare(root, "all.json").is_err());
        assert_eq!(fs::read(&backup)?, bytes);
        fs::remove_file(root.join("all.json"))?;
        Ok((own, backup))
    }

    /// Guards recovery before enrollment scans and pins v2 journals.
    #[test]
    fn missing_source_recovers_every_record_before_enrollment() -> io::Result<()> {
        let root = isolate()?;
        let (own, backup) = interrupted_import(root.path(), 10_001)?;
        let label = backup.with_file_name("store");
        if label.try_exists()? {
            fs::remove_file(label)?;
        }
        super::super::workspace_trust::enroll(root.path())?;
        let saved = load::<super::super::Saved>(root.path(), "all.json")?;
        assert_eq!(saved.checked.len(), 10_001);
        assert!((0..10_001).all(|n| saved.checked.contains(&format!("Northwind-{n}"))));
        assert!(pending_legacy_import_error(root.path(), &own)?.is_none());
        assert!(!root.path().join("all.json").exists());
        Ok(())
    }

    /// Guards replay of the old identity and normal subsequent import of the new identity.
    #[test]
    fn changed_source_stays_in_place_and_is_imported_separately() -> io::Result<()> {
        let root = isolate()?;
        let (own, backup) = interrupted_import(root.path(), 1)?;
        let old = fs::read(&backup)?;
        let live = root.path().join("all.json");
        let newer = br#"{"checked":["Contoso"]}"#;
        fs::write(&live, newer)?;
        super::super::workspace_trust::enroll(root.path())?;
        prepare(root.path(), "all.json")?;
        let saved = load::<super::super::Saved>(root.path(), "all.json")?;
        assert!(saved.checked.contains("Northwind-0"));
        assert!(saved.checked.contains("Contoso"));
        assert_eq!(fs::read(live)?, newer);
        assert_eq!(fs::read(backup)?, old);
        assert_eq!(own_journal_paths(root.path(), &own, "all.json").len(), 2);
        Ok(())
    }

    /// Guards the identity check and store lookup when the saved file is absent.
    #[test]
    fn unusable_backup_refuses_without_publishing() -> io::Result<()> {
        for missing in [false, true] {
            let root = isolate()?;
            let (own, backup) = interrupted_import(root.path(), 1)?;
            if missing {
                fs::remove_file(&backup)?;
            } else {
                fs::write(&backup, br#"{"checked":["Fabrikam"]}"#)?;
            }
            let before = fs::read(&backup).ok();
            let err = super::super::workspace_trust::enroll(root.path())
                .unwrap_err()
                .to_string();
            assert!(
                err.contains("all.json") && err.contains("backups/sync-migration/"),
                "{err}"
            );
            assert_eq!(fs::read(backup).ok(), before);
            assert!(
                !root
                    .path()
                    .join("state")
                    .join(own)
                    .join(hash(b"all.json"))
                    .exists()
            );
            assert!(!super::super::workspace_trust::is_enrolled(root.path())?);
        }
        Ok(())
    }

    /// Guards discovery by first chunk for backups predating the store label.
    #[test]
    fn old_partial_import_without_backup_still_blocks_enrollment() -> io::Result<()> {
        let root = isolate()?;
        let (own, backup) = interrupted_import(root.path(), 10_001)?;
        arm_publish_fail_at_chunk(1);
        assert!(recover_legacy_imports(root.path(), &own).is_err());
        fs::remove_file(backup.with_file_name("store"))?;
        fs::remove_file(backup)?;
        let before = own_journal_paths(root.path(), &own, "all.json");
        assert_eq!(before.len(), 1);
        let err = super::super::workspace_trust::enroll(root.path())
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("all.json") && err.contains("backups/sync-migration/"),
            "{err}"
        );
        assert_eq!(own_journal_paths(root.path(), &own, "all.json"), before);
        Ok(())
    }

    /// Guards deterministic chunk IDs and the final marker at each publication boundary.
    #[test]
    fn recovery_retries_each_chunk_once() -> io::Result<()> {
        for stop in 0..=2 {
            let root = isolate()?;
            let (own, _) = interrupted_import(root.path(), 10_001)?;
            if stop < 2 {
                arm_publish_fail_at_chunk(stop);
                assert!(recover_legacy_imports(root.path(), &own).is_err());
                assert!(pending_legacy_import_error(root.path(), &own)?.is_some());
            }
            recover_legacy_imports(root.path(), &own)?;
            let paths = own_journal_paths(root.path(), &own, "all.json");
            assert_eq!(paths.len(), 2);
            let mut keys = BTreeSet::new();
            let mut markers = 0;
            for path in &paths {
                let journal: Journal = serde_json::from_slice(&fs::read(path)?)?;
                markers += journal.sources.len();
                for change in journal.changes {
                    assert!(keys.insert(change.key));
                }
            }
            assert_eq!(keys.len(), 10_001);
            assert_eq!(markers, 1);
            recover_legacy_imports(root.path(), &own)?;
            assert_eq!(own_journal_paths(root.path(), &own, "all.json"), paths);
            assert!(pending_legacy_import_error(root.path(), &own)?.is_none());
        }
        Ok(())
    }

    #[test]
    fn enroll_refuses_pending_legacy_import_naming_store_and_backup() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let own = DeviceSettings::load_in(root.path())?.id;
        let checked: Vec<String> = (0..10_001)
            .map(|index| format!("pre-enroll-legacy-{index}"))
            .collect();
        fs::write(
            root.path().join("all.json"),
            serde_json::to_vec(&json!({ "checked": checked }))?,
        )?;
        super::super::store_io::publish_fault::arm();
        assert!(prepare(root.path(), "all.json").is_err());
        let pre_paths = own_journal_paths(root.path(), &own, "all.json");
        assert_eq!(pre_paths.len(), 1);
        let pre_chunk: Value = serde_json::from_slice(&fs::read(&pre_paths[0])?)?;
        assert_eq!(pre_chunk["version"], 2);
        assert!(pre_chunk["sources"].as_array().unwrap().is_empty());

        let err = super::super::workspace_trust::enroll(root.path()).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("all.json"), "{msg}");
        assert!(msg.contains("backups/sync-migration/"), "{msg}");
        assert!(!super::super::workspace_trust::is_enrolled(root.path())?);
        Ok(())
    }

    #[test]
    fn pairing_refuses_pending_legacy_import_without_published_chunks() -> io::Result<()> {
        use super::super::workspace_trust as wt;
        let (sponsor, joiner) = (tempfile::tempdir()?, tempfile::tempdir()?);
        let _ws = wt::enroll(sponsor.path())?;
        let invite = wt::create_pairing_invite(sponsor.path())?;
        let request = wt::prepare_join_request(joiner.path(), &invite)?;
        let grant = wt::approve_join_request(sponsor.path(), &invite, &request)?;
        let joiner_id = DeviceSettings::load_in(joiner.path())?.id;
        let source = "a".repeat(64);
        let backup = joiner
            .path()
            .join("backups/sync-migration")
            .join(&joiner_id)
            .join(&source)
            .join("all.json");
        store_io::publish(&backup, b"{\"checked\":[\"pending\"]}")?;
        let err = wt::accept_pairing_grant(joiner.path(), &invite, &grant).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("all.json"), "{msg}");
        assert!(msg.contains("backups/sync-migration/"), "{msg}");
        assert!(!wt::is_enrolled(joiner.path())?);
        assert!(
            !joiner
                .path()
                .join("state")
                .join(&joiner_id)
                .join(hash(b"all.json"))
                .exists()
        );
        Ok(())
    }

    #[test]
    fn enroll_completes_with_concurrent_store_writer_without_lock_inversion() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let own = DeviceSettings::load_in(root.path())?.id;
        let checked: Vec<String> = (0..10_001)
            .map(|index| format!("concurrent-enroll-{index}"))
            .collect();
        fs::write(
            root.path().join("all.json"),
            serde_json::to_vec(&json!({ "checked": checked }))?,
        )?;
        super::super::store_io::publish_fault::arm();
        assert!(prepare(root.path(), "all.json").is_err());

        let lock_path = root
            .path()
            .join("local/locks")
            .join(format!("{}.lock", hash(b"all.json")));
        let store_lock = store_io::lock(&lock_path)?;
        let enroll_res = super::super::workspace_trust::enroll(root.path());
        drop(store_lock);
        let trust_lock = super::super::workspace_trust::trust_lock(root.path())?;
        drop(trust_lock);
        let err = enroll_res.unwrap_err();
        assert!(err.to_string().contains("backups/sync-migration/"), "{err}");
        assert!(!super::super::workspace_trust::is_enrolled(root.path())?);
        assert!(
            !own_journal_paths(root.path(), &own, "all.json").is_empty(),
            "pending chunk preserved"
        );
        Ok(())
    }

    #[test]
    fn save_to_other_store_succeeds_while_compaction_holds_trust_lock() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let own = DeviceSettings::load_in(root.path())?.id;
        let mut store_b = Session::open(root.path(), "all.json")?;
        let at = store_b.view.next_time()?;
        store_b.publish(
            vec![Change {
                key: vec!["checked".into(), "seed".into()],
                at,
                value: Some(json!("done")),
            }],
            BTreeSet::new(),
        )?;
        drop(store_b);

        let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let (release_tx, release_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let compact_root = root.path().to_path_buf();
        let compact_own = own.clone();
        let compactor = std::thread::spawn(move || -> io::Result<()> {
            let _store_lock = store_io::lock(
                &compact_root
                    .join("local/locks")
                    .join(format!("{}.lock", hash(b"all.json"))),
            )?;
            let mut paused = false;
            compact_store(&compact_root, "all.json", &compact_own, 0, true, |stage| {
                if !paused && matches!(stage, CompactStage::Chunk) {
                    paused = true;
                    let _ = entered_tx.send(());
                    let _ = release_rx.recv();
                }
                Ok(())
            })?;
            Ok(())
        });

        entered_rx
            .recv()
            .map_err(|_| io::Error::other("compaction did not reach chunk stage"))?;

        let mut store_a = Session::open(root.path(), "projects.json")?;
        let at_a = store_a.view.next_time()?;
        let save_res = store_a.publish(
            vec![Change {
                key: vec!["items".into(), "p1".into()],
                at: at_a,
                value: Some(json!({ "name": "Alpha" })),
            }],
            BTreeSet::new(),
        );
        let trust_err = super::super::workspace_trust::trust_lock(root.path())
            .expect_err("exclusive trust lock must fail while compaction holds shared trust lock");

        let _ = release_tx.send(());
        compactor
            .join()
            .map_err(|_| io::Error::other("compactor panicked"))??;

        let is_busy = |e: &io::Error| {
            e.kind() == io::ErrorKind::WouldBlock
                || (cfg!(windows) && matches!(e.raw_os_error(), Some(32 | 33)))
        };
        assert!(
            is_busy(&trust_err),
            "expected WouldBlock for exclusive trust lock, got {trust_err:?}"
        );
        save_res.expect("save to another store must succeed while compaction holds trust lock");
        Ok(())
    }

    #[test]
    fn publish_and_compaction_fail_busy_while_exclusive_trust_lock_is_held() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let own = DeviceSettings::load_in(root.path())?.id;
        let mut store_b = Session::open(root.path(), "all.json")?;
        let at = store_b.view.next_time()?;
        store_b.publish(
            vec![Change {
                key: vec!["checked".into(), "seed".into()],
                at,
                value: Some(json!("done")),
            }],
            BTreeSet::new(),
        )?;
        drop(store_b);

        let trust_guard = super::super::workspace_trust::trust_lock(root.path())?;
        let mut store_a = Session::open(root.path(), "projects.json")?;
        let at_a = store_a.view.next_time()?;
        let publish_err = store_a
            .publish(
                vec![Change {
                    key: vec!["items".into(), "p1".into()],
                    at: at_a,
                    value: Some(json!({ "name": "Alpha" })),
                }],
                BTreeSet::new(),
            )
            .expect_err("publish must fail while exclusive trust lock is held");
        let compact_err = compact_store(root.path(), "all.json", &own, 0, true, |_| Ok(()))
            .map(|_| ())
            .expect_err("compaction must fail while exclusive trust lock is held");
        drop(trust_guard);

        let is_busy = |e: &io::Error| {
            e.kind() == io::ErrorKind::WouldBlock
                || (cfg!(windows) && matches!(e.raw_os_error(), Some(32 | 33)))
        };
        assert!(
            is_busy(&publish_err),
            "expected busy publish, got {publish_err:?}"
        );
        assert!(
            is_busy(&compact_err),
            "expected busy compaction, got {compact_err:?}"
        );

        store_a.publish(
            vec![Change {
                key: vec!["items".into(), "p1".into()],
                at: at_a,
                value: Some(json!({ "name": "Alpha" })),
            }],
            BTreeSet::new(),
        )?;
        Ok(())
    }

    #[test]
    fn enroll_allows_multiple_100mib_stores_and_rejects_single_over_limit_store() -> io::Result<()>
    {
        let root = tempfile::tempdir()?;
        let own = DeviceSettings::load_in(root.path())?.id;
        let payload = "x".repeat(3_900_000);
        let stores = ["all.json", "projects.json", "companies.json"];
        for store in stores {
            for idx in 1u128..=26 {
                write_journal(
                    root.path(),
                    &own,
                    &format!("{idx:032x}"),
                    store,
                    vec![Change {
                        key: vec!["checked".into(), format!("big-{idx}")],
                        at: idx as u64,
                        value: Some(json!(payload)),
                    }],
                );
            }
        }
        let pins = super::super::workspace_trust::scan_v2_pins(root.path())?;
        assert_eq!(pins.len(), 26 * 3);
        let _ws = super::super::workspace_trust::enroll(root.path())?;
        assert!(super::super::workspace_trust::is_enrolled(root.path())?);

        let over = tempfile::tempdir()?;
        let over_id = DeviceSettings::load_in(over.path())?.id;
        let over_dir = over
            .path()
            .join("state")
            .join(&over_id)
            .join(hash(b"all.json"));
        fs::create_dir_all(&over_dir)?;
        for idx in 0..65 {
            fs::File::create(over_dir.join(format!("large-{idx}.json")))?
                .set_len(super::super::file_reads::JOURNAL_MAX)?;
        }
        let err = super::super::workspace_trust::enroll(over.path()).unwrap_err();
        assert!(err.to_string().contains("Store byte limit"), "{err}");
        assert!(!super::super::workspace_trust::is_enrolled(over.path())?);
        Ok(())
    }

    #[test]
    fn multi_device_store_below_per_dir_entry_limit_stays_readable_and_over_dir_fails_before_read()
    -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let _own = DeviceSettings::load_in(root.path())?.id;
        let devices = ["a".repeat(32), "b".repeat(32), "c".repeat(32)];
        let per_dir = 2800usize;
        for (d_idx, dev) in devices.iter().enumerate() {
            let dir = root.path().join("state").join(dev).join(hash(b"all.json"));
            fs::create_dir_all(&dir)?;
            for idx in 1..=per_dir {
                let id = format!("{idx:032x}");
                let mut j = Journal {
                    version: 2,
                    workspace_id: None,
                    device: dev.clone(),
                    id: id.clone(),
                    store: "all.json".into(),
                    changes: if idx == 1 {
                        vec![Change {
                            key: vec!["checked".into(), format!("seen-{d_idx}")],
                            at: 1,
                            value: Some(json!(format!("seen-{d_idx}"))),
                        }]
                    } else {
                        Vec::new()
                    },
                    sources: BTreeSet::new(),
                    checksum: String::new(),
                    signature: None,
                };
                j.checksum = j.checksum()?;
                fs::write(dir.join(format!("{id}.json")), j.bytes()?)?;
            }
        }
        let (loaded, degraded) = load_report::<super::super::Saved>(root.path(), "all.json")?;
        assert!(!degraded);
        for d_idx in 0..devices.len() {
            assert!(loaded.checked.contains(&format!("seen-{d_idx}")));
        }

        let over = tempfile::tempdir()?;
        let over_id = DeviceSettings::load_in(over.path())?.id;
        let over_dir = over
            .path()
            .join("state")
            .join(&over_id)
            .join(hash(b"all.json"));
        fs::create_dir_all(&over_dir)?;
        for idx in 0..=super::super::file_reads::ENTRIES_MAX {
            fs::write(over_dir.join(format!("{idx:032x}.json")), b"{}")?;
        }
        let scope = super::super::file_reads::Scope::begin();
        let err = read_view(over.path(), "all.json", &over_id).err().unwrap();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData, "{err}");
        assert_eq!(scope.stats().bytes, 0);
        Ok(())
    }

    #[test]
    fn clear_history_over_v3_max_changes_succeeds_and_retries_after_mid_chunk_fault()
    -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let _ = super::super::workspace_trust::enroll(root.path())?;
        let own = DeviceSettings::load_in(root.path())?.id;
        let total = V3_MAX_CHANGES + 1;
        update::<super::super::Saved>(root.path(), "all.json", |s| {
            for index in 0..total {
                s.messages.push(super::super::persistence::Message {
                    role: "user".into(),
                    text: format!("m-{index}"),
                    id: Some(format!("id-{index}")),
                    ..Default::default()
                });
            }
        })?;
        super::super::store_io::publish_fault::arm();
        assert!(
            update::<super::super::Saved>(root.path(), "all.json", |s| {
                s.messages.clear();
            })
            .is_err()
        );
        update::<super::super::Saved>(root.path(), "all.json", |s| {
            s.messages.clear();
        })?;
        let (reopened, degraded) = load_report::<super::super::Saved>(root.path(), "all.json")?;
        assert!(!degraded);
        assert!(reopened.messages.is_empty());
        let paths = own_journal_paths(root.path(), &own, "all.json");
        assert!(paths.len() >= 2);
        for path in paths {
            let j: Value = serde_json::from_slice(&fs::read(path)?)?;
            assert_eq!(j["version"], 3);
            assert!(j["changes"].as_array().unwrap().len() <= V3_MAX_CHANGES);
        }
        Ok(())
    }

    #[test]
    fn enroll_allows_over_entries_max_pins_across_directories() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let own = DeviceSettings::load_in(root.path())?.id;
        let stores = ["all.json", "projects.json"];
        let per_dir = 4_100usize;
        assert!(per_dir < super::super::file_reads::ENTRIES_MAX);
        assert!(per_dir * stores.len() > super::super::file_reads::ENTRIES_MAX);
        for store in stores {
            let dir = root
                .path()
                .join("state")
                .join(&own)
                .join(hash(store.as_bytes()));
            fs::create_dir_all(&dir)?;
            for idx in 1..=per_dir {
                let id = format!("{idx:032x}");
                let mut j = Journal {
                    version: 2,
                    workspace_id: None,
                    device: own.clone(),
                    id: id.clone(),
                    store: store.into(),
                    changes: Vec::new(),
                    sources: BTreeSet::new(),
                    checksum: String::new(),
                    signature: None,
                };
                j.checksum = j.checksum()?;
                fs::write(dir.join(format!("{id}.json")), j.bytes()?)?;
            }
        }
        let _ws = super::super::workspace_trust::enroll(root.path())?;
        let loaded = super::super::workspace_trust::load_required(root.path())?;
        assert_eq!(loaded.roster.pinned_v2.len(), per_dir * stores.len());
        Ok(())
    }

    #[test]
    fn plan_journal_chunks_accepts_exact_journal_max_and_rejects_plus_one() -> io::Result<()> {
        let own = "a".repeat(32);
        let id = "b".repeat(32);
        let store = "all.json";
        let sources = BTreeSet::new();
        let make_change = |len: usize| Change {
            key: vec!["checked".into(), "exact".into()],
            at: 1,
            value: Some(json!("x".repeat(len))),
        };
        let mut probe = Journal {
            version: 2,
            workspace_id: None,
            device: own.clone(),
            id: id.clone(),
            store: store.into(),
            changes: vec![make_change(0)],
            sources: sources.clone(),
            checksum: String::new(),
            signature: None,
        };
        probe.checksum = probe.checksum()?;
        let base_len = probe.bytes()?.len();
        let fit_payload = super::super::file_reads::JOURNAL_MAX as usize - base_len;
        let fit = plan_journal_chunks(
            &own,
            store,
            &id,
            vec![make_change(fit_payload)],
            sources.clone(),
            false,
        )?;
        assert_eq!(fit.len(), 1);
        let (fid, fchanges, fsources) = fit.into_iter().next().unwrap();
        let mut exact = Journal {
            version: 2,
            workspace_id: None,
            device: own.clone(),
            id: fid,
            store: store.into(),
            changes: fchanges,
            sources: fsources,
            checksum: String::new(),
            signature: None,
        };
        exact.checksum = exact.checksum()?;
        assert_eq!(
            exact.bytes()?.len(),
            super::super::file_reads::JOURNAL_MAX as usize
        );
        let too_big = plan_journal_chunks(
            &own,
            store,
            &id,
            vec![make_change(fit_payload + 1)],
            sources,
            false,
        );
        assert!(too_big.is_err());
        Ok(())
    }

    #[test]
    fn journal_entry_budget_reserves_compaction_and_allows_retries() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let own = DeviceSettings::load_in(root.path())?.id;
        let folder = root.path().join("state").join(&own).join(hash(b"all.json"));
        fs::create_dir_all(&folder)?;
        for index in 0..super::super::file_reads::ENTRIES_MAX - 4 {
            fs::write(folder.join(format!("{index}.tmp")), [])?;
        }
        let change = |name: &str| Change {
            key: vec!["checked".into(), name.into()],
            at: 1,
            value: Some(json!(name)),
        };
        write_journal(
            root.path(),
            &own,
            &"1".repeat(32),
            "all.json",
            vec![change("first")],
        );
        let mut session = Session::open(root.path(), "all.json")?;
        let split = (0..=V3_MAX_CHANGES).map(|_| change("split")).collect();
        let err = session.publish(split, BTreeSet::new()).unwrap_err();
        assert!(err.to_string().contains("Store entry limit exceeded"));
        assert_eq!(own_journal_paths(root.path(), &own, "all.json").len(), 1);
        session.publish(vec![change("second")], BTreeSet::new())?;
        drop(session);
        let before = read_view(root.path(), "all.json", &own)?;
        assert_eq!(before.items.len(), 2);
        compact_for_test(root.path(), "all.json", &own, true)?;
        let after = read_view(root.path(), "all.json", &own)?;
        assert_same_view(&after, &before);
        assert_eq!(after.own_files.len(), 1);
        super::super::workspace_trust::enroll(root.path())?;
        let mut session = Session::open(root.path(), "all.json")?;
        session.publish(vec![change("third")], BTreeSet::new())?;
        drop(session);
        let mut session = Session::open(root.path(), "all.json")?;
        assert_eq!(session.view.items.len(), 3);
        session.publish(vec![change("third")], BTreeSet::new())?;
        let err = session
            .publish(vec![change("fourth")], BTreeSet::new())
            .unwrap_err();
        assert!(err.to_string().contains("Store entry limit exceeded"));
        let expected = projection(&session.view);
        drop(session);
        fs::write(folder.join("extra.tmp"), [])?;
        fs::write(folder.join("last.tmp"), [])?;
        let mut reopened = Session::open(root.path(), "all.json")?;
        reopened.publish(vec![change("third")], BTreeSet::new())?;
        assert_eq!(projection(&reopened.view), expected);
        assert_eq!(reopened.view.items.len(), 3);
        assert_eq!(reopened.view.own_files.len(), 2);
        for index in 0..4 {
            fs::remove_file(folder.join(format!("{index}.tmp")))?;
        }
        let split = (0..=V3_MAX_CHANGES)
            .map(|i| change(&i.to_string()))
            .collect();
        let err = reopened.publish(split, BTreeSet::new()).unwrap_err();
        assert!(err.to_string().contains("Store entry limit exceeded"));
        assert_eq!(own_journal_paths(root.path(), &own, "all.json").len(), 2);
        Ok(())
    }

    /// Adds empty files until the folder is two entries short of the limit, which refuses an edit.
    fn fill_folder(folder: &Path) -> io::Result<()> {
        for index in fs::read_dir(folder)?.count()..super::super::file_reads::ENTRIES_MAX - 2 {
            fs::write(folder.join(format!("{index}.tmp")), [])?;
        }
        Ok(())
    }

    fn folder_names(folder: &Path) -> io::Result<BTreeSet<String>> {
        fs::read_dir(folder)?
            .map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
            .collect()
    }

    fn checked_change(name: &str, at: u64, value: &str) -> Change {
        Change {
            key: vec!["checked".into(), name.into()],
            at,
            value: Some(json!(value)),
        }
    }

    #[test]
    fn a_full_folder_finishes_an_interrupted_compaction_before_an_edit() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let own = DeviceSettings::load_in(root.path())?.id;
        let folder = root.path().join("state").join(&own).join(hash(b"all.json"));
        for index in 0..COMPACT_FILES as u64 {
            write_journal_sources(
                root.path(),
                &own,
                &format!("{index:032x}"),
                "all.json",
                vec![checked_change(&format!("task-{index}"), index + 1, "small")],
                BTreeSet::from([format!("source-{}", index % 7)]),
            );
        }
        fill_folder(&folder)?;
        let entries_max = super::super::file_reads::ENTRIES_MAX;
        assert_eq!(folder_names(&folder)?.len(), entries_max - 2);
        let baseline = read_view(root.path(), "all.json", &own)?;
        assert_eq!(baseline.sources.len(), 7);
        let result = compact_store(root.path(), "all.json", &own, 0, false, |stage| {
            if matches!(stage, CompactStage::Published) {
                return Err(io::Error::other("stop after publish"));
            }
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(folder_names(&folder)?.len(), entries_max - 1);

        let mut session = Session::open(root.path(), "all.json")?;
        let edit = checked_change("next-write", session.view.next_time()?, "done");
        session.publish(vec![edit.clone()], BTreeSet::new())?;
        assert_eq!(session.view.own_files.len(), 2);
        assert_eq!(
            session.view.own_non_journals,
            entries_max - 2 - COMPACT_FILES
        );
        drop(session);

        let after = read_view(root.path(), "all.json", &own)?;
        let mut expected = projection(&baseline);
        expected.insert(edit.key, (edit.at, own.clone(), edit.value));
        assert_eq!(projection(&after), expected);
        assert_eq!(after.sources, baseline.sources);
        assert_eq!(after.summary_history, baseline.summary_history);
        let names = folder_names(&folder)?;
        for index in COMPACT_FILES..entries_max - 2 {
            assert!(names.contains(&format!("{index}.tmp")));
        }
        assert_eq!(names.len(), entries_max - 2 - COMPACT_FILES + 2);
        Ok(())
    }

    #[test]
    fn cleanup_keeps_a_journal_with_unique_content() -> io::Result<()> {
        let summaries = super::super::summary_edits::FILE;
        let edit = |name: &str, at: u64, history: Vec<Value>| Change {
            key: vec!["edits".into(), name.into()],
            at,
            value: Some(summary_edit("text", history)),
        };
        let shared = || checked_change("shared", 1, "old");
        let (first, second) = (snapshot("first"), snapshot("second"));
        let cases = [
            (
                "all.json",
                vec![shared(), checked_change("only", 1, "only")],
                BTreeSet::new(),
                vec![checked_change("shared", 2, "new")],
            ),
            (
                "all.json",
                vec![shared()],
                BTreeSet::from(["only".to_owned()]),
                vec![checked_change("shared", 2, "new")],
            ),
            (
                summaries,
                vec![edit("m:title", 1, vec![first.clone()])],
                BTreeSet::new(),
                vec![
                    edit("m:title", 2, vec![second]),
                    edit("m:other", 2, vec![first]),
                ],
            ),
        ];
        for (store, unique, unique_sources, held) in cases {
            let root = tempfile::tempdir()?;
            let own = DeviceSettings::load_in(root.path())?.id;
            let folder = root
                .path()
                .join("state")
                .join(&own)
                .join(hash(store.as_bytes()));
            let id = |index: u64| format!("{index:032x}");
            write_journal_sources(root.path(), &own, &id(1), store, unique, unique_sources);
            write_journal(root.path(), &own, &id(2), store, held.clone());
            write_journal(root.path(), &own, &id(3), store, held);
            let baseline = read_view(root.path(), store, &own)?;
            assert!(Session::open(root.path(), store)?.remove_held_journals(None)?);
            assert_eq!(
                folder_names(&folder)?,
                BTreeSet::from([1, 3].map(|index| format!("{}.json", id(index))))
            );
            assert_same_view(&read_view(root.path(), store, &own)?, &baseline);
        }
        Ok(())
    }

    #[test]
    fn cleanup_keeps_the_winner_of_equal_times() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let own = DeviceSettings::load_in(root.path())?.id;
        let folder = root.path().join("state").join(&own).join(hash(b"all.json"));
        for (id, at, value) in [(1_u64, 10, "loser"), (2, 10, "winner"), (3, 9, "older")] {
            write_journal(
                root.path(),
                &own,
                &format!("{id:032x}"),
                "all.json",
                vec![checked_change("tie", at, value)],
            );
        }
        let key = vec!["checked".to_owned(), "tie".to_owned()];
        let before = read_view(root.path(), "all.json", &own)?;
        assert_eq!(before.items[&key].value, Some(json!("winner")));
        assert!(Session::open(root.path(), "all.json")?.remove_held_journals(None)?);
        let after = read_view(root.path(), "all.json", &own)?;
        assert!(after.items[&key] == before.items[&key]);
        assert_eq!(
            folder_names(&folder)?,
            BTreeSet::from([format!("{:032x}.json", 2)])
        );
        Ok(())
    }

    #[test]
    fn a_full_folder_removes_nothing_when_no_journal_is_held_or_one_is_unreadable() -> io::Result<()>
    {
        for unreadable in [false, true] {
            let root = tempfile::tempdir()?;
            let own = DeviceSettings::load_in(root.path())?.id;
            let folder = root.path().join("state").join(&own).join(hash(b"all.json"));
            for id in 1..=2_u64 {
                let name = if unreadable {
                    "same".to_owned()
                } else {
                    format!("task-{id}")
                };
                write_journal(
                    root.path(),
                    &own,
                    &format!("{id:032x}"),
                    "all.json",
                    vec![checked_change(&name, 1, "saved")],
                );
            }
            fill_folder(&folder)?;
            let mut session = Session::open(root.path(), "all.json")?;
            if unreadable {
                fs::remove_file(folder.join("2.tmp"))?;
                fs::write(folder.join(format!("{}.json", "f".repeat(32))), b"not json")?;
            }
            let before = folder_names(&folder)?;
            let at = session.view.next_time()?;
            let err = session
                .publish(vec![checked_change("next", at, "next")], BTreeSet::new())
                .unwrap_err();
            assert!(err.to_string().contains("Store entry limit exceeded"));
            assert_eq!(folder_names(&folder)?, before);
        }
        Ok(())
    }

    #[test]
    fn enrolled_cleanup_removes_held_journals_only_without_version_2() -> io::Result<()> {
        for with_v2 in [true, false] {
            let root = tempfile::tempdir()?;
            let own = DeviceSettings::load_in(root.path())?.id;
            let folder = root.path().join("state").join(&own).join(hash(b"all.json"));
            if with_v2 {
                write_journal(
                    root.path(),
                    &own,
                    &format!("{:032x}", 1),
                    "all.json",
                    vec![checked_change("same", 10, "saved")],
                );
            }
            let ws = super::super::workspace_trust::enroll(root.path())?;
            for id in 2..=3 {
                write_signed_v3_changes(
                    root.path(),
                    Some(root.path()),
                    ws,
                    &own,
                    id,
                    vec![checked_change("same", 10, "saved")],
                )?;
            }
            let before = folder_names(&folder)?;
            let baseline = read_view(root.path(), "all.json", &own)?;
            let trust = super::super::workspace_trust::load_if_enrolled(root.path())?;
            let mut session = Session::open(root.path(), "all.json")?;
            assert_eq!(session.remove_held_journals(trust.as_ref())?, !with_v2);
            if with_v2 {
                assert_eq!(folder_names(&folder)?, before);
            } else {
                assert_eq!(
                    folder_names(&folder)?,
                    BTreeSet::from([format!("{:032x}.json", 3)])
                );
            }
            assert_same_view(&read_view(root.path(), "all.json", &own)?, &baseline);
        }
        Ok(())
    }

    #[test]
    fn a_revoked_device_keeps_its_held_journals() -> io::Result<()> {
        use super::super::workspace_trust as wt;
        let (a, b) = (tempfile::tempdir()?, tempfile::tempdir()?);
        let ws = wt::enroll(a.path())?;
        let _ = pair_peer(a.path(), b.path())?;
        let b_id = DeviceSettings::load_in(b.path())?.id;
        let mut originals = Vec::new();
        for id in 1..=2 {
            let path = write_signed_v3_changes(
                b.path(),
                Some(b.path()),
                ws,
                &b_id,
                id,
                vec![checked_change("same", 10, "saved")],
            )?;
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            store_io::publish(&journal_path(a.path(), &b_id, &name), &fs::read(&path)?)?;
            originals.push(path);
        }
        let mut session = Session::open(b.path(), "all.json")?;
        let roster = wt::revoke_device(a.path(), &b_id)?;
        wt::apply_roster_update(b.path(), &roster)?;
        let trust = wt::load_if_enrolled(b.path())?;
        assert!(!session.remove_held_journals(trust.as_ref())?);
        assert!(originals.iter().all(|path| path.exists()));
        Ok(())
    }

    #[test]
    fn publish_as_fences_local_mutation_when_later_chunk_fails() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let _ = super::super::workspace_trust::enroll(root.path())?;
        let mut session = Session::open(root.path(), "all.json")?;
        let changes: Vec<Change> = (0..=V3_MAX_CHANGES)
            .map(|i| Change {
                key: vec!["checked".into(), format!("c-{i}")],
                at: 1,
                value: Some(json!(format!("c-{i}"))),
            })
            .collect();
        let before = mutation_generation();
        arm_publish_fail_at_chunk(1);
        let err = session
            .publish_as("f".repeat(32), changes, BTreeSet::new())
            .unwrap_err();
        assert!(err.to_string().contains("mid-chunk"), "{err}");
        assert!(mutation_generation() > before);
        Ok(())
    }

    #[test]
    fn publish_as_fences_first_chunk_installed_despite_publish_error() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let own = DeviceSettings::load_in(root.path())?.id;
        let mut session = Session::open(root.path(), "all.json")?;
        let changes: Vec<Change> = (0..=V3_MAX_CHANGES)
            .map(|i| Change {
                key: vec!["checked".into(), format!("installed-{i}")],
                at: 1,
                value: Some(json!(format!("installed-{i}"))),
            })
            .collect();
        let first_key = changes[0].key.clone();
        let first_value = changes[0].value.clone();
        let fences = thread_mutation_fences();
        store_io::publish_fault::arm();
        let err = session
            .publish_as("f".repeat(32), changes, BTreeSet::new())
            .unwrap_err();
        assert!(err.to_string().contains("post-link"), "{err}");
        assert_eq!(thread_mutation_fences(), fences + 1);

        let paths = own_journal_paths(root.path(), &own, "all.json");
        assert_eq!(paths.len(), 1);
        let journal: Journal = serde_json::from_slice(&fs::read(&paths[0])?)?;
        assert_eq!(journal.version, 2);
        assert_eq!(journal.changes.len(), V3_MAX_CHANGES);
        assert_eq!(session.view.own_files.len(), 1);
        assert_eq!(session.view.own_files[0].path, paths[0]);
        assert_eq!(
            session
                .view
                .items
                .get(&first_key)
                .and_then(|register| register.value.as_ref()),
            first_value.as_ref()
        );
        Ok(())
    }

    #[test]
    fn publish_as_pre_install_error_does_not_fence() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let own = DeviceSettings::load_in(root.path())?.id;
        let mut session = Session::open(root.path(), "all.json")?;
        let journal_id = "e".repeat(32);
        let key = vec!["checked".into(), "not-installed".into()];
        let changes = vec![Change {
            key: key.clone(),
            at: 1,
            value: Some(json!("not-installed")),
        }];
        let fences = thread_mutation_fences();
        store_io::publish_fault::arm_before_link();
        let err = session
            .publish_as(journal_id.clone(), changes, BTreeSet::new())
            .unwrap_err();
        assert!(err.to_string().contains("pre-link"), "{err}");
        assert_eq!(thread_mutation_fences(), fences);
        assert!(!journal_path(root.path(), &own, &format!("{journal_id}.json")).exists());
        assert!(session.view.own_files.is_empty());
        assert!(!session.view.items.contains_key(&key));
        Ok(())
    }

    #[test]
    fn revoked_device_reads_unmigrated_legacy_snapshot_and_refuses_publish() -> io::Result<()> {
        use super::super::workspace_trust as wt;
        let (a, b) = (tempfile::tempdir()?, tempfile::tempdir()?);
        let _ws = wt::enroll(a.path())?;
        let a_id = DeviceSettings::load_in(a.path())?.id;
        let _ = pair_peer(a.path(), b.path())?;
        let roster = wt::revoke_device(b.path(), &a_id)?;
        wt::apply_roster_update(a.path(), &roster)?;

        fs::write(
            a.path().join("all.json"),
            serde_json::to_vec(&json!({ "checked": ["legacy-seed-after-revoke"] }))?,
        )?;
        let (loaded, degraded) = load_report::<super::super::Saved>(a.path(), "all.json")?;
        assert!(!degraded);
        assert!(loaded.checked.contains("legacy-seed-after-revoke"));

        let err = update::<super::super::Saved>(a.path(), "all.json", |s| {
            s.checked.insert("should-be-refused".into());
        })
        .unwrap_err();
        assert!(
            err.to_string()
                .contains("Local device is not active in workspace roster"),
            "{err}"
        );
        Ok(())
    }

    #[test]
    fn revoke_publishes_exact_v2_v3_bytes() -> io::Result<()> {
        use super::super::workspace_trust as wt;
        let (a, b) = (tempfile::tempdir()?, tempfile::tempdir()?);
        let b_id = DeviceSettings::load_in(b.path())?.id;
        let v2_name = format!("{:032x}.json", 1);
        write_journal(
            b.path(),
            &b_id,
            &format!("{:032x}", 1),
            "all.json",
            vec![Change {
                key: vec!["checked".into(), "genesis-v2".into()],
                at: 1,
                value: Some(json!("genesis-v2")),
            }],
        );
        let v2_bytes = fs::read(journal_path(b.path(), &b_id, &v2_name))?;
        let ws = wt::enroll(b.path())?;
        let _ = pair_peer(b.path(), a.path())?;
        let v3_path = write_signed_v3_changes(
            b.path(),
            Some(b.path()),
            ws,
            &b_id,
            2,
            vec![Change {
                key: vec!["checked".into(), "post-enroll-v3".into()],
                at: 2,
                value: Some(json!("post-enroll-v3")),
            }],
        )?;
        let v3_name = v3_path.file_name().unwrap().to_string_lossy().into_owned();
        let v3_bytes = fs::read(&v3_path)?;
        store_io::publish(&journal_path(a.path(), &b_id, &v2_name), &v2_bytes)?;
        store_io::publish(&journal_path(a.path(), &b_id, &v3_name), &v3_bytes)?;

        let roster = wt::revoke_device(a.path(), &b_id)?;
        let revoke = roster.last().unwrap();
        assert_eq!(revoke.action, wt::RosterAction::Revoke);
        let store_hash = hash(b"all.json");
        let v2_rel = format!("state/{b_id}/{store_hash}/{v2_name}");
        let v3_rel = format!("state/{b_id}/{store_hash}/{v3_name}");
        let v2_digest = hash(&v2_bytes);
        let v3_digest = hash(&v3_bytes);
        assert_eq!(revoke.pinned_history.get(&v2_rel), Some(&v2_digest));
        assert_eq!(revoke.pinned_history.get(&v3_rel), Some(&v3_digest));
        assert_eq!(
            fs::read(wt::retained_blob_path(a.path(), &v2_digest)?)?,
            v2_bytes
        );
        assert_eq!(
            fs::read(wt::retained_blob_path(a.path(), &v3_digest)?)?,
            v3_bytes
        );
        Ok(())
    }

    #[test]
    fn publish_failure_preserves_roster() -> io::Result<()> {
        use super::super::workspace_trust as wt;
        let (a, b) = (tempfile::tempdir()?, tempfile::tempdir()?);
        let ws = wt::enroll(a.path())?;
        let _ = pair_peer(a.path(), b.path())?;
        let b_id = DeviceSettings::load_in(b.path())?.id;
        let v3_path = write_signed_v3_changes(
            b.path(),
            Some(b.path()),
            ws,
            &b_id,
            10,
            vec![Change {
                key: vec!["checked".into(), "before-fault".into()],
                at: 1,
                value: Some(json!("before-fault")),
            }],
        )?;
        let v3_bytes = fs::read(&v3_path)?;
        let v3_name = v3_path.file_name().unwrap().to_string_lossy().into_owned();
        store_io::publish(&journal_path(a.path(), &b_id, &v3_name), &v3_bytes)?;
        let before = wt::load_required(a.path())?.events();
        let blob_path = wt::retained_blob_path(a.path(), &hash(&v3_bytes))?;

        store_io::publish_fault::arm_before_link();
        let err = wt::revoke_device(a.path(), &b_id).unwrap_err();
        assert!(err.to_string().contains("pre-link"), "{err}");
        let loaded = wt::load_required(a.path())?;
        assert_eq!(loaded.events(), before);
        assert!(loaded.roster.active.contains_key(&b_id));
        assert!(!blob_path.exists());
        Ok(())
    }

    #[test]
    fn retry_reuses_verified_blob() -> io::Result<()> {
        use super::super::workspace_trust as wt;
        let (a, b) = (tempfile::tempdir()?, tempfile::tempdir()?);
        let ws = wt::enroll(a.path())?;
        let _ = pair_peer(a.path(), b.path())?;
        let b_id = DeviceSettings::load_in(b.path())?.id;
        let v3_path = write_signed_v3_changes(
            b.path(),
            Some(b.path()),
            ws,
            &b_id,
            11,
            vec![Change {
                key: vec!["checked".into(), "retry-item".into()],
                at: 1,
                value: Some(json!("retry-item")),
            }],
        )?;
        let v3_bytes = fs::read(&v3_path)?;
        let v3_name = v3_path.file_name().unwrap().to_string_lossy().into_owned();
        store_io::publish(&journal_path(a.path(), &b_id, &v3_name), &v3_bytes)?;
        let digest = hash(&v3_bytes);
        let blob_path = wt::retained_blob_path(a.path(), &digest)?;

        store_io::publish_fault::arm();
        let err = wt::revoke_device(a.path(), &b_id).unwrap_err();
        assert!(err.to_string().contains("post-link"), "{err}");
        assert_eq!(fs::read(&blob_path)?, v3_bytes);
        assert!(
            wt::load_required(a.path())?
                .roster
                .active
                .contains_key(&b_id)
        );

        let roster = wt::revoke_device(a.path(), &b_id)?;
        let revoke = roster.last().unwrap();
        let rel = format!("state/{b_id}/{}/{v3_name}", hash(b"all.json"));
        assert_eq!(revoke.pinned_history.get(&rel), Some(&digest));
        assert_eq!(fs::read(&blob_path)?, v3_bytes);
        Ok(())
    }

    #[test]
    fn retry_reuses_blob_without_staging() -> io::Result<()> {
        use super::super::workspace_trust as wt;
        let (a, b) = (tempfile::tempdir()?, tempfile::tempdir()?);
        let ws = wt::enroll(a.path())?;
        let _ = pair_peer(a.path(), b.path())?;
        let b_id = DeviceSettings::load_in(b.path())?.id;
        let v3_path = write_signed_v3_changes(
            b.path(),
            Some(b.path()),
            ws,
            &b_id,
            13,
            vec![Change {
                key: vec!["checked".into(), "reuse-no-stage".into()],
                at: 1,
                value: Some(json!("reuse-no-stage")),
            }],
        )?;
        let v3_bytes = fs::read(&v3_path)?;
        let v3_name = v3_path.file_name().unwrap().to_string_lossy().into_owned();
        store_io::publish(&journal_path(a.path(), &b_id, &v3_name), &v3_bytes)?;
        let digest = hash(&v3_bytes);
        let blob_path = wt::retained_blob_path(a.path(), &digest)?;
        store_io::publish(&blob_path, &v3_bytes)?;

        store_io::publish_fault::arm_before_link();
        let roster = wt::revoke_device(a.path(), &b_id)?;
        let revoke = roster.last().unwrap();
        let rel = format!("state/{b_id}/{}/{v3_name}", hash(b"all.json"));
        assert_eq!(revoke.pinned_history.get(&rel), Some(&digest));
        assert_eq!(fs::read(&blob_path)?, v3_bytes);
        assert!(
            store_io::publish_fault::fail_before_link(&blob_path).is_err(),
            "publish fault must remain unconsumed when reusing an existing blob"
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn retained_fifo_is_refused_without_blocking() -> io::Result<()> {
        use super::super::workspace_trust as wt;
        use std::os::unix::ffi::OsStrExt;
        let (a, b) = (tempfile::tempdir()?, tempfile::tempdir()?);
        let ws = wt::enroll(a.path())?;
        let _ = pair_peer(a.path(), b.path())?;
        let b_id = DeviceSettings::load_in(b.path())?.id;
        let v3_path = write_signed_v3_changes(
            b.path(),
            Some(b.path()),
            ws,
            &b_id,
            14,
            vec![Change {
                key: vec!["checked".into(), "fifo-target".into()],
                at: 1,
                value: Some(json!("fifo-target")),
            }],
        )?;
        let v3_bytes = fs::read(&v3_path)?;
        let v3_name = v3_path.file_name().unwrap().to_string_lossy().into_owned();
        store_io::publish(&journal_path(a.path(), &b_id, &v3_name), &v3_bytes)?;
        let digest = hash(&v3_bytes);
        let blob_path = wt::retained_blob_path(a.path(), &digest)?;
        fs::create_dir_all(blob_path.parent().unwrap())?;
        let name = std::ffi::CString::new(blob_path.as_os_str().as_bytes())
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err))?;
        // SAFETY: `name` is a valid NUL-terminated path created from `blob_path`.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let before = wt::load_required(a.path())?.events();

        let err = wt::revoke_device(a.path(), &b_id).unwrap_err();
        assert!(
            err.to_string()
                .contains("Local journal entry is not a regular file"),
            "{err}"
        );
        let loaded = wt::load_required(a.path())?;
        assert_eq!(loaded.events(), before);
        assert!(loaded.roster.active.contains_key(&b_id));
        Ok(())
    }

    #[test]
    fn corrupt_existing_blob_refused() -> io::Result<()> {
        use super::super::workspace_trust as wt;
        let (a, b) = (tempfile::tempdir()?, tempfile::tempdir()?);
        let ws = wt::enroll(a.path())?;
        let _ = pair_peer(a.path(), b.path())?;
        let b_id = DeviceSettings::load_in(b.path())?.id;
        let v3_path = write_signed_v3_changes(
            b.path(),
            Some(b.path()),
            ws,
            &b_id,
            12,
            vec![Change {
                key: vec!["checked".into(), "corrupt-target".into()],
                at: 1,
                value: Some(json!("corrupt-target")),
            }],
        )?;
        let v3_bytes = fs::read(&v3_path)?;
        let v3_name = v3_path.file_name().unwrap().to_string_lossy().into_owned();
        store_io::publish(&journal_path(a.path(), &b_id, &v3_name), &v3_bytes)?;
        let digest = hash(&v3_bytes);
        let blob_path = wt::retained_blob_path(a.path(), &digest)?;
        store_io::publish(&blob_path, b"corrupt-retained-blob")?;
        let before = wt::load_required(a.path())?.events();

        let err = wt::revoke_device(a.path(), &b_id).unwrap_err();
        assert!(
            err.to_string()
                .contains("Retained journal blob verification failed"),
            "{err}"
        );
        let loaded = wt::load_required(a.path())?;
        assert_eq!(loaded.events(), before);
        assert!(loaded.roster.active.contains_key(&b_id));
        Ok(())
    }

    #[test]
    fn retained_dir_is_not_a_journal_owner() -> io::Result<()> {
        use super::super::workspace_trust as wt;
        assert!(!device::valid_id("retained-v1"));
        let root = tempfile::tempdir()?;
        let dev = "a".repeat(32);
        write_journal(
            root.path(),
            &dev,
            &format!("{:032x}", 1),
            "all.json",
            vec![Change {
                key: vec!["checked".into(), "retained-copy".into()],
                at: 1,
                value: Some(json!("retained-copy")),
            }],
        );
        let src = journal_path(root.path(), &dev, &format!("{:032x}.json", 1));
        let bytes = fs::read(&src)?;
        let digest = hash(&bytes);
        fs::remove_dir_all(root.path().join("state").join(&dev))?;

        store_io::publish(&wt::retained_blob_path(root.path(), &digest)?, &bytes)?;
        store_io::publish(
            &root
                .path()
                .join(wt::RETAINED_DIR)
                .join(hash(b"all.json"))
                .join(format!("{:032x}.json", 1)),
            &bytes,
        )?;
        store_io::publish(
            &root
                .path()
                .join(wt::RETAINED_DIR)
                .join(&digest[..2])
                .join(format!("{digest}.json")),
            &bytes,
        )?;

        assert!(collect_v2_pins(root.path())?.is_empty());
        let (folders, own_files) = preflight_state_folders(root.path(), None, None, None, false)?;
        assert!(folders.is_empty());
        assert!(own_files.is_empty());
        let seen = std::cell::Cell::new(0usize);
        visit_journals(
            root.path(),
            None,
            None,
            None,
            None,
            |_, _, _| {
                seen.set(seen.get() + 1);
                Ok(())
            },
            |_, _, _| {
                seen.set(seen.get() + 1);
                Ok(())
            },
        )?;
        assert_eq!(seen.get(), 0);
        Ok(())
    }

    #[test]
    fn retained_blob_replays_after_original_deleted() -> io::Result<()> {
        use super::super::workspace_trust as wt;
        let (a, b) = (tempfile::tempdir()?, tempfile::tempdir()?);
        let ws = wt::enroll(a.path())?;
        let _ = pair_peer(a.path(), b.path())?;
        let a_id = DeviceSettings::load_in(a.path())?.id;
        let b_id = DeviceSettings::load_in(b.path())?.id;
        let key = vec!["checked".into(), "retained-after-delete".into()];
        let v3_path = write_signed_v3_changes(
            b.path(),
            Some(b.path()),
            ws,
            &b_id,
            20,
            vec![Change {
                key: key.clone(),
                at: 10,
                value: Some(json!("retained-after-delete")),
            }],
        )?;
        let v3_name = v3_path.file_name().unwrap().to_string_lossy().into_owned();
        let v3_bytes = fs::read(&v3_path)?;
        let a_copy = journal_path(a.path(), &b_id, &v3_name);
        store_io::publish(&a_copy, &v3_bytes)?;

        let _ = wt::revoke_device(a.path(), &b_id)?;
        fs::remove_dir_all(a.path().join("state").join(&b_id))?;
        assert!(!a_copy.exists());

        let view = read_view(a.path(), "all.json", &a_id)?;
        assert!(view.items.contains_key(&key));
        assert!(view.warnings.is_empty());
        assert!(stores(a.path())?.contains(&"all.json".to_owned()));
        let (saved, degraded) = load_report::<super::super::Saved>(a.path(), "all.json")?;
        assert!(!degraded);
        assert!(saved.checked.contains("retained-after-delete"));
        Ok(())
    }

    #[test]
    fn third_peer_replays_from_synced_blob() -> io::Result<()> {
        use super::super::workspace_trust as wt;
        let (a, b, c) = (
            tempfile::tempdir()?,
            tempfile::tempdir()?,
            tempfile::tempdir()?,
        );
        let ws = wt::enroll(a.path())?;
        let _ = pair_peer(a.path(), b.path())?;
        let _ = pair_peer(a.path(), c.path())?;
        let b_id = DeviceSettings::load_in(b.path())?.id;
        let c_id = DeviceSettings::load_in(c.path())?.id;
        let key = vec!["checked".into(), "third-peer-retained".into()];
        let v3_path = write_signed_v3_changes(
            b.path(),
            Some(b.path()),
            ws,
            &b_id,
            21,
            vec![Change {
                key: key.clone(),
                at: 10,
                value: Some(json!("third-peer-retained")),
            }],
        )?;
        let v3_name = v3_path.file_name().unwrap().to_string_lossy().into_owned();
        let v3_bytes = fs::read(&v3_path)?;
        let digest = hash(&v3_bytes);
        store_io::publish(&journal_path(a.path(), &b_id, &v3_name), &v3_bytes)?;

        let roster = wt::revoke_device(a.path(), &b_id)?;
        let a_blob = wt::retained_blob_path(a.path(), &digest)?;
        let c_blob = wt::retained_blob_path(c.path(), &digest)?;
        store_io::publish(&c_blob, &fs::read(&a_blob)?)?;
        wt::apply_roster_update(c.path(), &roster)?;
        assert!(!journal_path(c.path(), &b_id, &v3_name).exists());

        let view = read_view(c.path(), "all.json", &c_id)?;
        assert!(view.items.contains_key(&key));
        assert!(view.warnings.is_empty());
        let (saved, degraded) = load_report::<super::super::Saved>(c.path(), "all.json")?;
        assert!(!degraded);
        assert!(saved.checked.contains("third-peer-retained"));
        Ok(())
    }

    #[test]
    fn tampered_blob_reports_incomplete_history() -> io::Result<()> {
        use super::super::workspace_trust as wt;
        let (a, b) = (tempfile::tempdir()?, tempfile::tempdir()?);
        let ws = wt::enroll(a.path())?;
        let _ = pair_peer(a.path(), b.path())?;
        let a_id = DeviceSettings::load_in(a.path())?.id;
        let b_id = DeviceSettings::load_in(b.path())?.id;
        let v3_path = write_signed_v3_changes(
            b.path(),
            Some(b.path()),
            ws,
            &b_id,
            22,
            vec![Change {
                key: vec!["checked".into(), "tampered-target".into()],
                at: 10,
                value: Some(json!("tampered-target")),
            }],
        )?;
        let v3_name = v3_path.file_name().unwrap().to_string_lossy().into_owned();
        let v3_bytes = fs::read(&v3_path)?;
        let digest = hash(&v3_bytes);
        let a_copy = journal_path(a.path(), &b_id, &v3_name);
        store_io::publish(&a_copy, &v3_bytes)?;

        let _ = wt::revoke_device(a.path(), &b_id)?;
        fs::remove_file(&a_copy)?;
        let blob_path = wt::retained_blob_path(a.path(), &digest)?;
        fs::write(&blob_path, b"tampered-blob-bytes")?;

        let err = read_view(a.path(), "all.json", &a_id)
            .err()
            .expect("expected incomplete-history error");
        assert!(
            err.to_string()
                .contains("revoked device history incomplete"),
            "{err}"
        );
        assert!(
            wt::load_required(a.path())?
                .roster
                .revoked
                .contains_key(&b_id)
        );
        Ok(())
    }

    #[test]
    fn missing_original_and_blob_reports_incomplete_history() -> io::Result<()> {
        use super::super::workspace_trust as wt;
        let (a, b) = (tempfile::tempdir()?, tempfile::tempdir()?);
        let ws = wt::enroll(a.path())?;
        let _ = pair_peer(a.path(), b.path())?;
        let a_id = DeviceSettings::load_in(a.path())?.id;
        let b_id = DeviceSettings::load_in(b.path())?.id;
        let v3_path = write_signed_v3_changes(
            b.path(),
            Some(b.path()),
            ws,
            &b_id,
            23,
            vec![Change {
                key: vec!["checked".into(), "missing-target".into()],
                at: 10,
                value: Some(json!("missing-target")),
            }],
        )?;
        let v3_name = v3_path.file_name().unwrap().to_string_lossy().into_owned();
        let v3_bytes = fs::read(&v3_path)?;
        let digest = hash(&v3_bytes);
        let a_copy = journal_path(a.path(), &b_id, &v3_name);
        store_io::publish(&a_copy, &v3_bytes)?;

        let _ = wt::revoke_device(a.path(), &b_id)?;
        fs::remove_file(&a_copy)?;
        fs::remove_file(wt::retained_blob_path(a.path(), &digest)?)?;

        let err = read_view(a.path(), "all.json", &a_id)
            .err()
            .expect("expected incomplete-history error");
        assert!(
            err.to_string()
                .contains("revoked device history incomplete"),
            "{err}"
        );
        assert!(
            wt::load_required(a.path())?
                .roster
                .revoked
                .contains_key(&b_id)
        );
        Ok(())
    }

    #[test]
    fn original_and_blob_replay_once() -> io::Result<()> {
        use super::super::workspace_trust as wt;
        let (a, b) = (tempfile::tempdir()?, tempfile::tempdir()?);
        let ws = wt::enroll(a.path())?;
        let _ = pair_peer(a.path(), b.path())?;
        let a_id = DeviceSettings::load_in(a.path())?.id;
        let b_id = DeviceSettings::load_in(b.path())?.id;
        let v3_path = write_signed_v3_changes(
            b.path(),
            Some(b.path()),
            ws,
            &b_id,
            24,
            vec![Change {
                key: vec!["checked".into(), "replay-once".into()],
                at: 10,
                value: Some(json!("replay-once")),
            }],
        )?;
        let v3_name = v3_path.file_name().unwrap().to_string_lossy().into_owned();
        let v3_bytes = fs::read(&v3_path)?;
        let digest = hash(&v3_bytes);
        let a_copy = journal_path(a.path(), &b_id, &v3_name);
        store_io::publish(&a_copy, &v3_bytes)?;

        let _ = wt::revoke_device(a.path(), &b_id)?;
        assert!(a_copy.exists());
        assert!(wt::retained_blob_path(a.path(), &digest)?.exists());

        let trust = wt::load_required(a.path())?;
        let mut seen = Vec::new();
        let summary = visit_journals(
            a.path(),
            Some("all.json"),
            Some(&a_id),
            None,
            Some(&trust),
            |rel_path, raw, _| {
                seen.push((rel_path.to_owned(), raw.len()));
                Ok(())
            },
            |_, _, err| Err(err),
        )?;
        let expected_rel = format!("state/{b_id}/{}/{v3_name}", hash(b"all.json"));
        assert_eq!(seen, vec![(expected_rel, v3_bytes.len())]);
        assert_eq!(summary.accepted_logical_bytes, v3_bytes.len() as u64);
        assert_eq!(summary.accepted_other_bytes, v3_bytes.len() as u64);
        Ok(())
    }

    #[test]
    fn unpinned_revoked_journal_still_ignored() -> io::Result<()> {
        use super::super::workspace_trust as wt;
        let (a, b) = (tempfile::tempdir()?, tempfile::tempdir()?);
        let ws = wt::enroll(a.path())?;
        let _ = pair_peer(a.path(), b.path())?;
        let b_id = DeviceSettings::load_in(b.path())?.id;
        let v3_path = write_signed_v3_changes(
            b.path(),
            Some(b.path()),
            ws,
            &b_id,
            25,
            vec![Change {
                key: vec!["checked".into(), "pinned-retained".into()],
                at: 10,
                value: Some(json!("pinned-retained")),
            }],
        )?;
        let v3_name = v3_path.file_name().unwrap().to_string_lossy().into_owned();
        let v3_bytes = fs::read(&v3_path)?;
        let a_copy = journal_path(a.path(), &b_id, &v3_name);
        store_io::publish(&a_copy, &v3_bytes)?;

        let _ = wt::revoke_device(a.path(), &b_id)?;
        fs::remove_file(&a_copy)?;
        write_signed_v3(
            a.path(),
            Some(b.path()),
            ws,
            &b_id,
            26,
            "unpinned-after-revoke",
        )?;

        let (saved, degraded) = load_report::<super::super::Saved>(a.path(), "all.json")?;
        assert!(degraded);
        assert!(saved.checked.contains("pinned-retained"));
        assert!(!saved.checked.contains("unpinned-after-revoke"));
        Ok(())
    }

    #[test]
    fn unsupported_pin_shape_reports_incomplete_history() -> io::Result<()> {
        use super::super::workspace_trust as wt;
        let (a, b) = (tempfile::tempdir()?, tempfile::tempdir()?);
        let _ = wt::enroll(a.path())?;
        let _ = pair_peer(a.path(), b.path())?;
        let a_id = DeviceSettings::load_in(a.path())?.id;
        let b_id = DeviceSettings::load_in(b.path())?.id;
        let _ = wt::revoke_device(a.path(), &b_id)?;

        let mut trust = wt::load_required(a.path())?;
        let bad_pin = format!("state/{b_id}/x.json");
        trust.roster.revoked_pins.insert(bad_pin, "0".repeat(64));

        let err = visit_journals(
            a.path(),
            Some("all.json"),
            Some(&a_id),
            Some(&a_id),
            Some(&trust),
            |_, _, _| Ok(()),
            |_, _, _| Ok(()),
        )
        .err()
        .expect("expected incomplete-history error for unsupported pin shape");
        assert!(
            err.to_string()
                .contains("revoked device history incomplete"),
            "{err}"
        );
        assert!(err.to_string().contains("unsupported pin path"), "{err}");
        Ok(())
    }
}
