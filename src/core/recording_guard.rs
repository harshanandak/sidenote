//! Device-local recording decisions. Hex recordings are always read-only here.
use super::{recording_source::revision, store_io};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, BufRead, Read},
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex},
};

struct CacheState {
    entries: BTreeMap<PathBuf, (String, String, Eligibility)>,
    generations: BTreeMap<PathBuf, u64>,
    global_epoch: u64,
    next_generation: u64,
}
impl CacheState {
    const fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
            generations: BTreeMap::new(),
            global_epoch: 0,
            next_generation: 0,
        }
    }
    fn generation(&self, path: &Path) -> (u64, u64) {
        (
            self.global_epoch,
            self.generations.get(path).copied().unwrap_or(0),
        )
    }
    fn invalidate(&mut self, path: &Path) {
        self.entries.remove(path);
        if self.generations.len() >= super::file_reads::ENTRIES_MAX
            && !self.generations.contains_key(path)
        {
            self.generations.clear();
            self.global_epoch = self.global_epoch.wrapping_add(1);
        }
        self.next_generation = self.next_generation.wrapping_add(1);
        if self.next_generation == 0 {
            self.next_generation = 1;
            self.global_epoch = self.global_epoch.wrapping_add(1);
        }
        self.generations
            .insert(path.to_owned(), self.next_generation);
    }
}

static CACHE: Mutex<CacheState> = Mutex::new(CacheState::new());

pub const EXPLANATION: &str =
    "Short recordings (under 30 seconds or 25 words) are hidden and not processed.";
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Eligibility {
    Eligible,
    Short,
    Unknown,
}
#[derive(Default, PartialEq, Serialize, Deserialize)]
struct State {
    short: bool,
    detected_at: Option<i64>,
    kept: bool,
    #[serde(default)]
    work_queued: bool,
    #[serde(default)]
    input_revision: Option<String>,
}
#[cfg(test)]
thread_local! {
    pub(in crate::core) static BEFORE_GUARD_LOCK: std::cell::Cell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::Cell::new(None) };
    static BEFORE_CLASSIFY: std::cell::Cell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::Cell::new(None) };
    static AFTER_CLASSIFY: std::cell::Cell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::Cell::new(None) };
}
fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 100
        && id.bytes().any(|b| b.is_ascii_digit())
        && id.bytes().all(|b| b.is_ascii_digit() || b == b'-')
}
fn state_path(root: &Path, id: &str) -> PathBuf {
    root.join("local/recording-guard")
        .join(format!("{id}.json"))
}
fn generation_for(path: &Path) -> (u64, u64) {
    CACHE.lock().unwrap().generation(path)
}
fn invalidate(path: &Path) {
    CACHE.lock().unwrap().invalidate(path);
}
#[cfg(test)]
fn classify(folder: &Path) -> Eligibility {
    classify_input(folder).unwrap_or(Eligibility::Unknown)
}
fn classify_input(folder: &Path) -> io::Result<Eligibility> {
    classify_input_stamped(folder).map(|(result, _)| result)
}
fn classify_input_stamped(
    folder: &Path,
) -> io::Result<(Eligibility, super::meeting_router::inputs::EligibilityStamp)> {
    let _stage = super::idle_pass::Span::begin("eligibility");
    let super::meeting_router::inputs::StampedEligibility { captured, stamp } =
        super::meeting_router::inputs::Snapshot::capture_eligibility_stamped(folder)?;
    let Some((manifest, transcript)) = captured else {
        return Ok((Eligibility::Unknown, stamp));
    };
    Ok((
        classify_reader(&manifest, &mut io::Cursor::new(&transcript))
            .unwrap_or(Eligibility::Unknown),
        stamp,
    ))
}
/// A capture that changed since admission is `WouldBlock`, so the job waits for the gate again.
pub(crate) fn eligible_capture(folder: &Path) -> io::Result<Vec<u8>> {
    let captured =
        super::meeting_router::inputs::Snapshot::capture_eligibility(folder).map_err(|error| {
            match error.kind() {
                io::ErrorKind::InvalidData => io::ErrorKind::WouldBlock.into(),
                _ => error,
            }
        })?;
    let Some((manifest, transcript)) = captured else {
        return Err(io::ErrorKind::WouldBlock.into());
    };
    if matches!(
        classify_reader(&manifest, &mut io::Cursor::new(&transcript)),
        Some(Eligibility::Eligible | Eligibility::Short)
    ) {
        Ok(transcript)
    } else {
        Err(io::ErrorKind::WouldBlock.into())
    }
}
pub(crate) fn manifest_needs_transcript(raw: &[u8]) -> bool {
    let Ok(manifest) = serde_json::from_slice::<serde_json::Value>(
        raw.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(raw),
    ) else {
        return false;
    };
    manifest["status"] == "complete"
        && manifest["duration_ms"]
            .as_f64()
            .is_some_and(|d| d.is_finite() && d >= 0.0)
}
fn cache_classification(path: PathBuf, key: (String, String), result: Eligibility) {
    let mut cache = CACHE.lock().unwrap();
    if cache.entries.len() >= super::file_reads::ENTRIES_MAX {
        cache.entries.clear();
    }
    cache.entries.insert(path, (key.0, key.1, result));
}
fn cached_classification(path: &Path, key: &Option<(String, String)>) -> Option<Eligibility> {
    let (input, state) = key.as_ref()?;
    let cache = CACHE.lock().unwrap();
    let (cached_input, cached_state, result) = cache.entries.get(path)?;
    (cached_input == input && cached_state == state).then_some(*result)
}
fn is_cached_unknown(path: &Path, key: &Option<(String, String)>) -> bool {
    cached_classification(path, key) == Some(Eligibility::Unknown)
}
pub const MIN_DURATION_MS: u32 = 30_000;
pub const MIN_WORDS: usize = 25;

fn classify_reader(raw: &[u8], reader: &mut impl BufRead) -> Option<Eligibility> {
    let manifest: serde_json::Value =
        serde_json::from_slice(raw.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(raw)).ok()?;
    if manifest["status"] != "complete" {
        return None;
    }
    let duration = manifest["duration_ms"]
        .as_f64()
        .filter(|d| d.is_finite() && *d >= 0.0)?;
    let mut count = 0;
    let mut line = String::new();
    #[derive(Deserialize)]
    struct Segment {
        text: String,
    }
    // Unicode \w keeps Indic vowel marks and conjuncts within a word; punctuation separates words.
    static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\w+").unwrap());
    loop {
        line.clear();
        let n = reader
            .by_ref()
            .take(1024 * 1024 + 1)
            .read_line(&mut line)
            .ok()?;
        if n == 0 {
            break;
        }
        if n > 1024 * 1024 {
            return None;
        }
        if line.trim().is_empty() {
            continue;
        }
        let segment: Segment = serde_json::from_str(line.trim_start_matches('\u{feff}')).ok()?;
        if count < MIN_WORDS {
            count += WORD
                .find_iter(&segment.text)
                .filter(|m| m.as_str().chars().any(char::is_alphanumeric))
                .take(MIN_WORDS - count)
                .count();
        }
        // Continue validating after 25 words: a later partial JSON line is still UNKNOWN.
    }
    Some(
        if duration < f64::from(MIN_DURATION_MS) || count < MIN_WORDS {
            Eligibility::Short
        } else {
            Eligibility::Eligible
        },
    )
}
/// The shared enqueue and worker-claim gate. UNKNOWN is retried without starting work.
/// A receipt recorded at the folder's current input revision already carries
/// the classification for exactly these inputs, so it answers without
/// rereading the transcript; any other receipt falls through to classifying.
pub fn eligibility(root: &Path, meetings: &Path, id: &str) -> io::Result<Eligibility> {
    if !valid_id(id) {
        return Err(store_io::invalid("Invalid meeting id"));
    }
    let Some(_recycle) = super::meeting_delete::claim_write(root, id)? else {
        return Ok(Eligibility::Unknown);
    };
    let folder = meetings.join(id);
    let revision = super::recording_source::revision::input(&folder).ok();
    let path = state_path(root, id);
    let initial_state_rev = revision::file(&path).ok();
    let initial_key = revision.clone().zip(initial_state_rev.clone());
    if let Some(cached) = cached_classification(&path, &initial_key) {
        return Ok(cached);
    }
    let gen_before_read = generation_for(&path);
    let state: State = store_io::read(&path)?;
    if revision.is_some() && state.input_revision == revision {
        let result = if state.kept || !state.short {
            Eligibility::Eligible
        } else {
            Eligibility::Short
        };
        if let Some(key) = initial_key
            && generation_for(&path) == gen_before_read
            && revision::file(&path).ok().as_deref() == Some(key.1.as_str())
            && revision::input(&folder).ok().as_deref() == Some(key.0.as_str())
        {
            cache_classification(path, key, result);
        }
        return Ok(result);
    }
    if super::paths::read_only() && state.input_revision != revision {
        let classified = classify_input(&folder).unwrap_or(Eligibility::Unknown);
        return Ok(if state.kept && classified != Eligibility::Unknown {
            Eligibility::Eligible
        } else {
            classified
        });
    }
    let mut cache_state_rev = initial_state_rev;
    let stale_short = state.short && state.input_revision != revision;
    let gen_before = generation_for(&path);
    let pre_rev = revision::input(&folder).ok();
    let pre_dir = super::meeting_router::inputs::Snapshot::dir_identity(&folder).ok();
    #[cfg(test)]
    if let Some(hook) = BEFORE_CLASSIFY.take() {
        hook();
    }
    let classification = classify_input_stamped(&folder);
    #[cfg(test)]
    if let Some(hook) = AFTER_CLASSIFY.take() {
        hook();
    }
    let post_rev = revision::input(&folder).ok();
    let post_gen = generation_for(&path);
    let stable = classification.as_ref().ok().is_some_and(|(_, stamp)| {
        post_gen == gen_before
            && pre_rev.is_some()
            && pre_rev == post_rev
            && pre_dir.as_deref() == Some(stamp.dir.as_str())
            && super::meeting_router::inputs::Snapshot::eligibility_stamp_matches(&folder, stamp)
                .unwrap_or(false)
    });
    let classified = classification
        .map(|(result, _)| result)
        .unwrap_or(Eligibility::Unknown);
    let (result, wrote_guard) = if stale_short && classified == Eligibility::Unknown {
        (Eligibility::Unknown, false)
    } else {
        let cleared = stale_short && clear_stale_short(&path, &state)?;
        let (result, wrote) = apply_eligibility(root, id, classified, None, true)?;
        (result, cleared || wrote)
    };
    if wrote_guard {
        cache_state_rev = revision::file(&path).ok();
    }
    if result != Eligibility::Unknown
        && stable
        && state.input_revision != pre_rev
        && !super::paths::read_only()
    {
        let _lock = store_io::lock(&path.with_extension("lock"))?;
        let mut current: State = store_io::read(&path)?;
        if !current.kept || result != Eligibility::Short {
            current.input_revision = pre_rev.clone();
            store_io::write(&path, &current)?;
            invalidate(&path);
            cache_state_rev = revision::file(&path).ok();
        }
    }
    let gen_after_writes = generation_for(&path);
    if stable
        && let Some(input_rev) = pre_rev
        && let Some(expected_state_rev) = cache_state_rev
        && let Ok(_lock) = store_io::lock(&path.with_extension("lock"))
        && generation_for(&path) == gen_after_writes
        && let (Ok(now_state_rev), Ok(now_state), Ok(now_input_rev)) = (
            revision::file(&path),
            store_io::read::<State>(&path),
            revision::input(&folder),
        )
        && now_state_rev == expected_state_rev
        && now_input_rev == input_rev
    {
        let consistent = if now_state.kept {
            result != Eligibility::Short
        } else if now_state.short && now_state.input_revision.as_deref() == Some(input_rev.as_str())
        {
            result == Eligibility::Short
        } else {
            result == classified
        };
        if consistent {
            cache_classification(path, (input_rev, now_state_rev), result);
        }
    }
    Ok(result)
}
/// Clears a Short decision made for an earlier input, unless the receipt has
/// changed since `seen` was read: a newer decision is never cleared here.
fn clear_stale_short(path: &Path, seen: &State) -> io::Result<bool> {
    let _lock = store_io::lock(&path.with_extension("lock"))?;
    let mut current: State = store_io::read(path)?;
    if current != *seen {
        return Ok(false);
    }
    current.short = false;
    current.input_revision = None;
    store_io::write(path, &current)?;
    invalidate(path);
    Ok(true)
}
pub(crate) fn eligibility_captured(
    root: &Path,
    id: &str,
    manifest: &[u8],
    transcript: &[u8],
    revision: Option<&str>,
) -> io::Result<Eligibility> {
    let Some(_recycle) = super::meeting_delete::claim_write(root, id)? else {
        return Ok(Eligibility::Unknown);
    };
    apply_eligibility(
        root,
        id,
        classify_reader(manifest, &mut io::Cursor::new(transcript)).unwrap_or(Eligibility::Unknown),
        revision,
        true,
    )
    .map(|(result, _)| result)
}
pub(crate) fn captured_ready(
    root: &Path,
    id: &str,
    manifest: &[u8],
    transcript: &[u8],
    revision: &str,
) -> io::Result<bool> {
    let (result, needs_update) = apply_eligibility(
        root,
        id,
        classify_reader(manifest, &mut io::Cursor::new(transcript)).unwrap_or(Eligibility::Unknown),
        Some(revision),
        false,
    )?;
    // A new Short decision is work for the claimed check, without running a helper.
    Ok(result == Eligibility::Eligible || needs_update)
}
fn apply_eligibility(
    root: &Path,
    id: &str,
    result: Eligibility,
    revision: Option<&str>,
    publish: bool,
) -> io::Result<(Eligibility, bool)> {
    if !valid_id(id) {
        return Err(store_io::invalid("Invalid meeting id"));
    }
    let path = state_path(root, id);
    let stale = |state: &State| {
        state.short && revision.is_some_and(|key| state.input_revision.as_deref() != Some(key))
    };
    let state: State = store_io::read(&path)?;
    if state.kept {
        let kept = match result {
            Eligibility::Unknown => Eligibility::Unknown,
            _ => Eligibility::Eligible,
        };
        return Ok((kept, false));
    }
    if state.short && !stale(&state) {
        return Ok((Eligibility::Short, false));
    }
    let needs_update = result != Eligibility::Unknown
        && (result == Eligibility::Short || stale(&state))
        && !super::paths::read_only();
    if !publish {
        return Ok((result, needs_update));
    }
    if needs_update {
        #[cfg(test)]
        if let Some(hook) = BEFORE_GUARD_LOCK.take() {
            hook();
        }
        let _lock = store_io::lock(&path.with_extension("lock"))?;
        let current: State = store_io::read(&path)?;
        if revision.is_some() && current != state {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let mut state = current;
        if state.kept {
            return Ok((Eligibility::Eligible, false));
        }
        if result == Eligibility::Short || stale(&state) {
            state.short = result == Eligibility::Short;
            if state.short {
                state
                    .detected_at
                    .get_or_insert_with(|| chrono::Utc::now().timestamp_millis());
            }
            if let Some(revision) = revision {
                state.input_revision = Some(revision.into());
            }
            store_io::write(&path, &state)?;
            invalidate(&path);
            return Ok((result, true));
        }
    }
    Ok((result, false))
}
pub(super) fn receipt_unreadable(root: &Path, id: &str) -> bool {
    valid_id(id)
        && store_io::read::<State>(&state_path(root, id))
            .is_err_and(|error| !super::meeting_delete::busy(&error))
}

/// Whether this meeting's own receipt holds malformed JSON, logged once per run.
/// Failures to reach the file are not damage, so callers still propagate them.
pub(super) fn receipt_damaged(root: &Path, id: &str) -> bool {
    static LOGGED: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());
    if !valid_id(id) {
        return false;
    }
    let path = state_path(root, id);
    let damaged = store_io::read::<State>(&path)
        .is_err_and(|error| error.get_ref().is_some_and(|e| e.is::<serde_json::Error>()));
    if damaged && LOGGED.lock().unwrap().insert(path) {
        crate::listener::log("recording guard receipt is damaged; skipped that meeting");
    }
    damaged
}

/// UI status reads only the listener's receipt; missing or unreadable means unclassified.
pub fn receipt(root: &Path, id: &str) -> Eligibility {
    if !valid_id(id) {
        return Eligibility::Unknown;
    }
    match store_io::read::<State>(&state_path(root, id)) {
        Ok(s) if s.kept => Eligibility::Eligible,
        Ok(s) if s.short => Eligibility::Short,
        _ => Eligibility::Unknown,
    }
}
/// The receipt's decision when it was recorded at exactly this revision;
/// any other receipt answers nothing, so callers fall back to classifying.
pub(crate) fn receipt_at(root: &Path, id: &str, revision: &str) -> Option<Eligibility> {
    if !valid_id(id) {
        return None;
    }
    let state: State = store_io::read(&state_path(root, id)).ok()?;
    (state.input_revision.as_deref() == Some(revision)).then_some(if state.kept || !state.short {
        Eligibility::Eligible
    } else {
        Eligibility::Short
    })
}
/// Read-only visibility also detects older short recordings before a listener has caught up.
pub fn hidden(root: &Path, folder: &Path, id: &str) -> bool {
    if !valid_id(id) {
        return false;
    }
    let path = state_path(root, id);
    let Ok(state) = store_io::read::<State>(&path) else {
        return true;
    };
    if state.kept {
        return false;
    }
    if state.short {
        return true;
    }
    if let Some(cached) = super::file_reads::cached_eligibility(folder) {
        return cached == Eligibility::Short;
    }
    let rev = revision::input(folder).ok();
    if rev.is_some() && state.input_revision == rev {
        super::file_reads::cache_eligibility(folder, Eligibility::Eligible);
        return false;
    }
    let unknown_key = rev.zip(revision::file(&path).ok());
    if is_cached_unknown(&path, &unknown_key) {
        super::file_reads::cache_eligibility(folder, Eligibility::Unknown);
        return false;
    }
    match classify_input(folder) {
        Ok(Eligibility::Short) => {
            super::file_reads::cache_eligibility(folder, Eligibility::Short);
            true
        }
        Ok(Eligibility::Unknown) => {
            if let Some(key) = unknown_key {
                cache_classification(path, key, Eligibility::Unknown);
            }
            super::file_reads::cache_eligibility(folder, Eligibility::Unknown);
            false
        }
        Ok(Eligibility::Eligible) => {
            super::file_reads::cache_eligibility(folder, Eligibility::Eligible);
            false
        }
        Err(_) => false,
    }
}
static CITATION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[\[([0-9-]+)(?:@|\]\])").unwrap());

pub fn source_suppressed(source: &str, suppressed: &std::collections::BTreeSet<String>) -> bool {
    CITATION
        .captures_iter(source)
        .any(|citation| suppressed.contains(&citation[1]))
}

/// Decides each cited meeting once, so a pass over many rows reads its files once.
/// Keep one only for a single pass: it does not see later deletions.
pub struct SourceVisibility<'a> {
    root: &'a Path,
    meetings: PathBuf,
    suppressed: std::cell::OnceCell<Option<std::collections::BTreeSet<String>>>,
    visible: std::cell::RefCell<BTreeMap<String, bool>>,
}
impl<'a> SourceVisibility<'a> {
    pub fn new(root: &'a Path, meetings: PathBuf) -> Self {
        Self {
            root,
            meetings,
            suppressed: Default::default(),
            visible: Default::default(),
        }
    }
    pub fn all<'s>(&self, sources: impl IntoIterator<Item = &'s str>) -> bool {
        sources.into_iter().all(|source| {
            CITATION
                .captures_iter(source)
                .all(|citation| self.meeting(&citation[1]))
        })
    }
    fn meeting(&self, id: &str) -> bool {
        if let Some(&visible) = self.visible.borrow().get(id) {
            return visible;
        }
        let visible = self
            .suppressed
            .get_or_init(|| super::meeting_delete::suppressed_ids(self.root).ok())
            .as_ref()
            .is_some_and(|ids| !ids.contains(id))
            && !hidden(self.root, &self.meetings.join(id), id);
        self.visible.borrow_mut().insert(id.into(), visible);
        visible
    }
}
pub fn sources_visible<'a>(
    root: &Path,
    meetings: &Path,
    sources: impl IntoIterator<Item = &'a str>,
) -> bool {
    SourceVisibility::new(root, meetings.into()).all(sources)
}
#[derive(Clone)]
pub struct ShortRecording {
    pub id: String,
    pub date: String,
    pub length: String,
}
fn format_short_recording(id: String, raw: &[u8]) -> io::Result<ShortRecording> {
    let m: serde_json::Value =
        serde_json::from_slice(raw.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(raw))?;
    let date = m["created_at_ms"]
        .as_i64()
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(|d| {
            d.with_timezone(&chrono::Local)
                .format("%d %b %Y, %H:%M")
                .to_string()
        })
        .unwrap_or_else(|| "Date unknown".into());
    let length = m["duration_ms"]
        .as_f64()
        .filter(|d| d.is_finite() && *d >= 0.0)
        .map(|d| format!("{} seconds", (d / 1000.0).floor() as u64))
        .unwrap_or_else(|| "Length unknown".into());
    Ok(ShortRecording { id, date, length })
}
pub fn short_recordings(root: &Path, meetings: &Path) -> io::Result<Vec<ShortRecording>> {
    let read_only = super::paths::read_only();
    let suppressed = if read_only {
        Some(super::meeting_delete::suppressed_ids(root)?)
    } else {
        None
    };
    let mut recordings = Vec::new();
    for entry in ({
        #[cfg(tenwh_r2)]
        crate::core::file_reads::r2::count(4, 1);
        fs::read_dir
    })(meetings)?
    {
        let entry = entry?;
        let id = entry.file_name().to_string_lossy().into_owned();
        if !valid_id(&id) {
            continue;
        }
        if suppressed.as_ref().is_some_and(|ids| ids.contains(&id)) {
            continue;
        }
        let folder = entry.path();
        let path = state_path(root, &id);
        let state: State = match store_io::read(&path) {
            Err(_) if receipt_damaged(root, &id) => continue,
            state => state?,
        };
        if state.kept {
            continue;
        }
        if read_only && let Some(cached) = super::file_reads::cached_eligibility(&folder) {
            if cached != Eligibility::Short {
                continue;
            }
            let Ok(bytes) = super::file_reads::read(&folder.join("manifest.json"), 1024 * 1024)
            else {
                continue;
            };
            recordings.push(format_short_recording(id, &bytes)?);
            continue;
        }
        let rev = revision::input(&folder).ok();
        let unknown_key = rev.clone().zip(revision::file(&path).ok());
        let raw = if rev.is_some() && state.input_revision == rev {
            if !state.short {
                continue;
            }
            if !read_only && super::meeting_delete::claim_write(root, &id)?.is_none() {
                continue;
            }
            let Ok(bytes) = super::file_reads::read(&folder.join("manifest.json"), 1024 * 1024)
            else {
                continue;
            };
            bytes.to_vec()
        } else {
            if !state.short && is_cached_unknown(&path, &unknown_key) {
                continue;
            }
            let Ok(captured) =
                super::meeting_router::inputs::Snapshot::capture_eligibility(&folder)
            else {
                continue;
            };
            let Some((manifest, transcript)) = captured else {
                if !state.short
                    && let Some(key) = unknown_key
                {
                    cache_classification(path, key, Eligibility::Unknown);
                }
                continue;
            };
            let result = if read_only {
                if state.short {
                    Eligibility::Short
                } else {
                    classify_reader(&manifest, &mut io::Cursor::new(&transcript))
                        .unwrap_or(Eligibility::Unknown)
                }
            } else {
                eligibility_captured(root, &id, &manifest, &transcript, None)?
            };
            if result == Eligibility::Unknown
                && !state.short
                && let Some(key) = unknown_key
            {
                cache_classification(path, key, Eligibility::Unknown);
            }
            if result != Eligibility::Short {
                continue;
            }
            manifest
        };
        recordings.push(format_short_recording(id, &raw)?);
    }
    recordings.sort_by(|a, b| b.id.cmp(&a.id));
    Ok(recordings)
}
/// Persist first, then idempotent queues can safely be retried after a crash.
pub fn keep_in(root: &Path, id: &str) -> io::Result<()> {
    if !valid_id(id) {
        return Err(store_io::invalid("Invalid meeting id"));
    }
    let _recycle = super::meeting_delete::claim_write(root, id)?.ok_or(io::ErrorKind::NotFound)?;
    let path = state_path(root, id);
    let _lock = store_io::lock(&path.with_extension("lock"))?;
    let mut state: State = store_io::read(&path)?;
    if state.kept {
        invalidate(&path);
        return Ok(());
    }
    state.short = false;
    state.kept = true;
    store_io::write(&path, &state)?;
    invalidate(&path);
    Ok(())
}
pub fn is_kept(root: &Path, id: &str) -> bool {
    valid_id(id) && store_io::read::<State>(&state_path(root, id)).is_ok_and(|s| s.kept)
}
fn keep_queued(root: &Path, id: &str, enqueue: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
    let _recycle = super::meeting_delete::claim_write(root, id)?.ok_or(io::ErrorKind::NotFound)?;
    keep_in(root, id)?;
    let path = state_path(root, id);
    let _lock = store_io::lock(&path.with_extension("queue.lock"))?;
    let mut state: State = store_io::read(&path)?;
    if !state.work_queued {
        enqueue()?;
        state.work_queued = true;
        store_io::write(&path, &state)?;
    }
    Ok(())
}
pub fn keep(id: &str) -> io::Result<()> {
    let root = super::state_dir();
    keep_queued(&root, id, || {
        if eligibility(&root, &super::meetings_dir(), id)? != Eligibility::Eligible {
            return Err(io::Error::other("Recording is not ready yet"));
        }
        match super::notes::settings()?.engine() {
            super::notes::Engine::App => super::notes::queue::enqueue(id)?,
            super::notes::Engine::Scripts(_) => crate::listener::pipeline(Some(id))?,
            super::notes::Engine::Off => {}
        }
        if super::meeting_router::jobs::configured() {
            super::meeting_router::jobs::enqueue(id)
                .map_err(|_| io::Error::other("Could not queue routing"))?;
        }
        Ok(())
    })?;
    super::notes::queue::start_worker()?;
    super::meeting_router::jobs::start_worker()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    const ID: &str = "1793946600000-123";
    fn fixture() -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "rec-guard-{}-{}",
            std::process::id(),
            super::super::device::random_id().unwrap()
        ));
        fs::create_dir_all(root.join("meetings").join(ID)).unwrap();
        root
    }
    #[test]
    fn short_decision_applies_only_to_the_same_captured_revision() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let short = br#"{"status":"complete","duration_ms":20000}"#;
        let resumed = br#"{"status":"complete","duration_ms":60000}"#;
        let speech = serde_json::json!({"text": "synthetic ".repeat(25)}).to_string();
        let classify = |manifest: &[u8], transcript: &[u8], key| {
            eligibility_captured(root, ID, manifest, transcript, Some(key)).unwrap()
        };
        for _ in 0..2 {
            assert_eq!(
                classify(short, speech.as_bytes(), "first"),
                Eligibility::Short
            );
        }
        assert_eq!(receipt(root, ID), Eligibility::Short);
        assert_eq!(
            classify(resumed, b"invalid row", "second"),
            Eligibility::Unknown
        );
        assert_eq!(receipt(root, ID), Eligibility::Short);
        assert_eq!(
            classify(resumed, speech.as_bytes(), "second"),
            Eligibility::Eligible
        );
        assert_eq!(receipt(root, ID), Eligibility::Unknown);
    }

    #[test]
    fn delayed_capture_keeps_a_later_short_decision() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let short = br#"{"status":"complete","duration_ms":20000}"#;
        let resumed = br#"{"status":"complete","duration_ms":60000}"#;
        let speech = serde_json::json!({"text": "synthetic ".repeat(25)}).to_string();
        let classify = |manifest: &[u8], key| {
            eligibility_captured(root, ID, manifest, speech.as_bytes(), Some(key))
        };
        assert_eq!(classify(short, "a").unwrap(), Eligibility::Short);
        BEFORE_GUARD_LOCK.set(Some(Box::new({
            let root = root.to_owned();
            let speech = speech.clone();
            move || {
                eligibility_captured(&root, ID, short, speech.as_bytes(), Some("c")).unwrap();
            }
        })));
        let result = classify(resumed, "b");
        let state: State = store_io::read(&state_path(root, ID)).unwrap();
        assert!(state.short);
        assert_eq!(state.input_revision.as_deref(), Some("c"));
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::WouldBlock);
        assert_eq!(classify(short, "c").unwrap(), Eligibility::Short);
    }

    #[test]
    fn unchanged_unknown_guard_does_not_reread_inputs() {
        let root = fixture();
        let meetings = root.join("meetings");
        let text = "Synthetic ".repeat(25);
        write(&root, serde_json::Value::Null, &text);
        assert_eq!(
            eligibility(&root, &meetings, ID).unwrap(),
            Eligibility::Unknown
        );
        let reads = super::super::meeting_router::inputs::body_reads();
        assert_eq!(
            eligibility(&root, &meetings, ID).unwrap(),
            Eligibility::Unknown
        );
        assert_eq!(super::super::meeting_router::inputs::body_reads(), reads);
        let receipt = state_path(&root, ID);
        fs::create_dir_all(receipt.parent().unwrap()).unwrap();
        fs::write(&receipt, b"invalid synthetic receipt").unwrap();
        assert!(eligibility(&root, &meetings, ID).is_err());
        fs::remove_file(receipt).unwrap();
        write(&root, serde_json::json!(30000), &text);
        assert_eq!(
            eligibility(&root, &meetings, ID).unwrap(),
            Eligibility::Eligible
        );
        fs::write(
            meetings.join(ID).join("transcript.ndjson"),
            b"invalid synthetic JSON",
        )
        .unwrap();
        assert_eq!(
            eligibility(&root, &meetings, ID).unwrap(),
            Eligibility::Unknown
        );
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            write(&root, serde_json::json!(30000), &text);
            let lock = fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(meetings.join(ID).join("transcript.ndjson"))
                .unwrap();
            assert_eq!(
                eligibility(&root, &meetings, ID).unwrap(),
                Eligibility::Unknown
            );
            drop(lock);
            assert_eq!(
                eligibility(&root, &meetings, ID).unwrap(),
                Eligibility::Eligible
            );
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn classified_decisions_are_reused_at_the_same_revision() {
        let root = fixture();
        let meetings = root.join("meetings");
        write(&root, serde_json::json!(60000), &"Synthetic ".repeat(25));
        assert_eq!(
            eligibility(&root, &meetings, ID).unwrap(),
            Eligibility::Eligible
        );
        let reads = super::super::meeting_router::inputs::body_reads();
        assert_eq!(
            eligibility(&root, &meetings, ID).unwrap(),
            Eligibility::Eligible
        );
        assert_eq!(crate::core::meeting_router::inputs::body_reads(), reads);
        write(&root, serde_json::json!(60000), &"Different ".repeat(31));
        assert_eq!(
            eligibility(&root, &meetings, ID).unwrap(),
            Eligibility::Eligible
        );
        assert!(crate::core::meeting_router::inputs::body_reads() > reads);
        write(&root, serde_json::json!(2000), &"Synthetic ".repeat(25));
        assert_eq!(
            eligibility(&root, &meetings, ID).unwrap(),
            Eligibility::Short
        );
        let reads = super::super::meeting_router::inputs::body_reads();
        assert_eq!(
            eligibility(&root, &meetings, ID).unwrap(),
            Eligibility::Short
        );
        assert_eq!(crate::core::meeting_router::inputs::body_reads(), reads);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn stale_short_clear_does_not_create_an_eligible_receipt() {
        let root = fixture();
        let meetings = root.join("meetings");
        write(&root, serde_json::json!(2000), &"Synthetic ".repeat(25));
        assert_eq!(
            eligibility(&root, &meetings, ID).unwrap(),
            Eligibility::Short
        );
        write(&root, serde_json::Value::Null, &"Unfinished ".repeat(31));
        assert_eq!(
            eligibility(&root, &meetings, ID).unwrap(),
            Eligibility::Unknown
        );
        let revision = crate::core::recording_source::revision::input(&meetings.join(ID)).unwrap();
        assert_eq!(receipt_at(&root, ID, &revision), None);
        assert_eq!(
            eligibility(&root, &meetings, ID).unwrap(),
            Eligibility::Unknown
        );
        write(&root, serde_json::json!(60000), &"Different ".repeat(31));
        assert_eq!(
            eligibility(&root, &meetings, ID).unwrap(),
            Eligibility::Eligible
        );
        let reads = super::super::meeting_router::inputs::body_reads();
        assert_eq!(
            eligibility(&root, &meetings, ID).unwrap(),
            Eligibility::Eligible
        );
        assert_eq!(crate::core::meeting_router::inputs::body_reads(), reads);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn malformed_input_keeps_the_saved_short_receipt() {
        let root = fixture();
        let meetings = root.join("meetings");
        write(&root, serde_json::json!(2000), &"Synthetic ".repeat(25));
        assert_eq!(
            eligibility(&root, &meetings, ID).unwrap(),
            Eligibility::Short
        );
        let guard = state_path(&root, ID);
        let saved = fs::read(&guard).unwrap();
        fs::write(
            meetings.join(ID).join("transcript.ndjson"),
            b"{\"text\":\"unfinished synthetic row",
        )
        .unwrap();
        for _ in 0..2 {
            assert_eq!(
                eligibility(&root, &meetings, ID).unwrap(),
                Eligibility::Unknown
            );
            assert_eq!(fs::read(&guard).unwrap(), saved);
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn eligible_input_clears_the_saved_short_receipt() {
        let root = fixture();
        let meetings = root.join("meetings");
        write(&root, serde_json::json!(2000), &"Synthetic ".repeat(25));
        assert_eq!(
            eligibility(&root, &meetings, ID).unwrap(),
            Eligibility::Short
        );
        write(&root, serde_json::json!(60000), &"Different ".repeat(31));
        assert_eq!(
            eligibility(&root, &meetings, ID).unwrap(),
            Eligibility::Eligible
        );
        let state: State = store_io::read(&state_path(&root, ID)).unwrap();
        assert!(!state.short);
        assert_eq!(
            state.input_revision,
            revision::input(&meetings.join(ID)).ok()
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn stale_short_clear_keeps_a_decision_saved_during_classification() {
        let root = fixture();
        let meetings = root.join("meetings");
        write(&root, serde_json::json!(2000), &"Synthetic ".repeat(25));
        assert_eq!(
            eligibility(&root, &meetings, ID).unwrap(),
            Eligibility::Short
        );
        write(&root, serde_json::json!(60000), &"Different ".repeat(31));
        AFTER_CLASSIFY.set(Some(Box::new({
            let root = root.clone();
            move || {
                eligibility_captured(
                    &root,
                    ID,
                    br#"{"status":"complete","duration_ms":20000}"#,
                    br#"{"text":"synthetic"}"#,
                    Some("later"),
                )
                .unwrap();
            }
        })));
        assert_eq!(
            eligibility(&root, &meetings, ID).unwrap(),
            Eligibility::Short
        );
        let state: State = store_io::read(&state_path(&root, ID)).unwrap();
        assert!(state.short);
        assert_eq!(state.input_revision.as_deref(), Some("later"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn short_list_skips_only_the_meeting_with_a_damaged_receipt() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let meetings = root.join("meetings");
        let ids = ["1793946600001-1", "1793946600002-1", "1793946600003-1"];
        for id in ids {
            let folder = meetings.join(id);
            fs::create_dir_all(&folder).unwrap();
            fs::write(
                folder.join("manifest.json"),
                r#"{"status":"complete","duration_ms":2000}"#,
            )
            .unwrap();
            fs::write(folder.join("transcript.ndjson"), r#"{"text":"synthetic"}"#).unwrap();
        }
        let guard = state_path(root, ids[1]);
        fs::create_dir_all(guard.parent().unwrap()).unwrap();
        for damage in [&b"{broken"[..], b"", b"[]x"] {
            fs::write(&guard, damage).unwrap();
            let listed: Vec<_> = short_recordings(root, &meetings)
                .unwrap()
                .into_iter()
                .map(|r| r.id)
                .collect();
            assert_eq!(listed, [ids[2], ids[0]]);
            assert_eq!(fs::read(&guard).unwrap(), damage);
        }
        assert!(eligibility(root, &meetings, ids[1]).is_err());
    }

    #[test]
    fn short_list_still_reports_store_wide_failures() {
        let root = fixture();
        let meetings = root.join("meetings");
        write(&root, serde_json::json!(2000), "synthetic");
        assert!(short_recordings(&root, &root.join("absent")).is_err());
        let suppression = root.join("local/deleted-meeting-ids.json");
        fs::create_dir_all(suppression.parent().unwrap()).unwrap();
        fs::write(&suppression, b"{broken").unwrap();
        assert!(short_recordings(&root, &meetings).is_err());
        fs::remove_file(suppression).unwrap();
        fs::create_dir_all(state_path(&root, ID).with_extension("lock")).unwrap();
        assert!(short_recordings(&root, &meetings).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn unknown_idle_retry_is_shared_between_workers() {
        let root = fixture();
        write(&root, serde_json::Value::Null, &"Synthetic ".repeat(25));
        assert_eq!(
            eligibility(&root, &root.join("meetings"), ID).unwrap(),
            Eligibility::Unknown
        );
        let worker_root = root.clone();
        let reads = std::thread::spawn(move || {
            let before = super::super::meeting_router::inputs::body_reads();
            assert_eq!(
                eligibility(&worker_root, &worker_root.join("meetings"), ID).unwrap(),
                Eligibility::Unknown
            );
            super::super::meeting_router::inputs::body_reads() - before
        })
        .join()
        .unwrap();
        assert_eq!(reads, 0);
        fs::remove_dir_all(root).unwrap();
    }

    fn write(root: &Path, duration: serde_json::Value, text: &str) {
        let folder = root.join("meetings").join(ID);
        fs::write(folder.join("manifest.json"), serde_json::json!({"status":"complete", "duration_ms":duration,"created_at_ms":1793946600000_i64}).to_string()).unwrap();
        fs::write(
            folder.join("transcript.ndjson"),
            serde_json::json!({"text":text}).to_string(),
        )
        .unwrap();
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn invalid_id_is_rejected_before_opening_inputs() {
        use std::os::{
            fd::{AsRawFd, FromRawFd, OwnedFd},
            unix::ffi::OsStrExt,
        };
        let root = tempfile::tempdir().unwrap();
        let outside = root.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(
            outside.join("manifest.json"),
            br#"{"status":"complete","duration_ms":30000}"#,
        )
        .unwrap();
        fs::write(
            outside.join("transcript.ndjson"),
            br#"{"text":"synthetic fixture"}"#,
        )
        .unwrap();
        let raw = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        assert!(raw >= 0);
        let watch = unsafe { OwnedFd::from_raw_fd(raw) };
        let name = std::ffi::CString::new(outside.as_os_str().as_bytes()).unwrap();
        assert!(
            unsafe { libc::inotify_add_watch(watch.as_raw_fd(), name.as_ptr(), libc::IN_OPEN) }
                >= 0
        );
        // An absolute ID would replace the configured root in Path::join.
        assert!(
            eligibility(
                root.path(),
                &root.path().join("meetings"),
                outside.to_str().unwrap()
            )
            .is_err()
        );
        let mut events = [0u8; 4096];
        assert_eq!(
            unsafe { libc::read(watch.as_raw_fd(), events.as_mut_ptr().cast(), events.len()) },
            -1,
            "invalid ID unexpectedly opened filesystem inputs"
        );
        assert_eq!(io::Error::last_os_error().kind(), io::ErrorKind::WouldBlock);
    }
    #[test]
    fn strict_boundaries_and_indic_words() {
        let root = fixture();
        let folder = root.join("meetings").join(ID);
        for word in ["word", "తెలుగు", "हिन्दी"] {
            for (duration, words, expected) in [
                (29999, 25, Eligibility::Short),
                (30000, 24, Eligibility::Short),
                (30000, 25, Eligibility::Eligible),
            ] {
                write(&root, duration.into(), &vec![word; words].join(" "));
                assert_eq!(classify(&folder), expected, "{word} {duration} {words}");
            }
        }
    }
    #[test]
    fn unknown_is_not_zero_and_original_wins() {
        let root = fixture();
        let folder = root.join("meetings").join(ID);
        write(&root, serde_json::Value::Null, "");
        assert_eq!(classify(&folder), Eligibility::Unknown);
        write(&root, 30000.into(), "");
        assert_eq!(classify(&folder), Eligibility::Short);
        fs::write(folder.join("transcript.ndjson"), "").unwrap();
        assert_eq!(classify(&folder), Eligibility::Short);
        fs::write(folder.join("transcript.ndjson"), "{\"text\":").unwrap();
        assert_eq!(classify(&folder), Eligibility::Unknown);
        fs::write(
            folder.join("transcript.ndjson"),
            "{\"speaker\":\"twenty five words do not belong here\"}",
        )
        .unwrap();
        assert_eq!(classify(&folder), Eligibility::Unknown);
        fs::write(
            folder.join("transcript.ndjson"),
            format!(
                "{}\n{{",
                serde_json::json!({"text":vec!["word";25].join(" ")})
            ),
        )
        .unwrap();
        assert_eq!(classify(&folder), Eligibility::Unknown);
        fs::rename(folder.join("transcript.ndjson"), folder.join("unfinished")).unwrap();
        assert_eq!(classify(&folder), Eligibility::Unknown);
        write(&root, 29999.into(), "");
        fs::write(
            folder.join("manifest.json"),
            r#"{"status":"transcribing","duration_ms":29999}"#,
        )
        .unwrap();
        assert_eq!(classify(&folder), Eligibility::Unknown);
        write(&root, 30000.into(), &vec!["word"; 25].join(" "));
        fs::create_dir_all(folder.join("hex-original")).unwrap();
        fs::write(
            folder.join("hex-original/transcript.ndjson"),
            r#"{"text":""}"#,
        )
        .unwrap();
        assert_eq!(classify(&folder), Eligibility::Short);
    }
    #[test]
    fn normal_catalog_excludes_short_from_list_ask_tasks_and_memory_sources() {
        let root = fixture();
        let meetings = root.join("meetings");
        write(&root, 29999.into(), "private synthetic source");
        fs::write(meetings.join(ID).join("english-summary.json"), serde_json::json!({"title":"Hidden synthetic title","todo":[{"task":"Hidden synthetic task"}]}).to_string()).unwrap();
        let (catalog, errors) = super::super::scan_in(&meetings);
        assert!(errors.is_empty(), "{errors:?}");
        assert!(catalog.is_empty());
        let pipeline = super::super::load_pipeline_in(&root, &catalog);
        let projects = super::super::Projects::default();
        let tasks = super::super::build_tasks(
            &catalog,
            &pipeline,
            &projects,
            &Default::default(),
            &Default::default(),
        );
        assert!(tasks.is_empty());
        let context = super::super::ask_all::all_context(
            &catalog,
            &tasks,
            &pipeline,
            &projects,
            chrono::NaiveDate::from_ymd_opt(2026, 11, 11).unwrap(),
            10000,
        );
        assert_eq!(context.included, 0);
        assert!(!context.text.contains("Hidden synthetic"));
        let citation = format!("[[{ID}@00:01]]");
        assert!(!sources_visible(&root, &meetings, [citation.as_str()]));
        assert_eq!(short_recordings(&root, &meetings).unwrap().len(), 1);
        assert_eq!(
            eligibility(&root, &meetings, ID).unwrap(),
            Eligibility::Short
        );
        let pass = SourceVisibility::new(&root, meetings.clone());
        assert!(!pass.all([citation.as_str()]));
        keep_in(&root, ID).unwrap();
        assert!(
            !pass.all([citation.as_str()]),
            "one pass reads a meeting once"
        );
        assert!(sources_visible(&root, &meetings, [citation.as_str()]));
    }
    #[test]
    fn keep_receipt_queues_once_and_retries_failed_enqueue() {
        let root = fixture();
        write(&root, 29999.into(), "synthetic");
        let mut calls = 0;
        assert!(
            keep_queued(&root, ID, || {
                calls += 1;
                Err(io::Error::other("synthetic queue failure"))
            })
            .is_err()
        );
        keep_queued(&root, ID, || {
            calls += 1;
            Ok(())
        })
        .unwrap();
        keep_queued(&root, ID, || {
            calls += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(calls, 2);
    }
    #[test]
    fn keep_is_durable_and_idempotent_without_hex_writes() {
        let root = fixture();
        let meetings = root.join("meetings");
        write(&root, 29999.into(), "synthetic");
        let before = fs::read(meetings.join(ID).join("transcript.ndjson")).unwrap();
        assert_eq!(
            eligibility(&root, &meetings, ID).unwrap(),
            Eligibility::Short
        );
        assert!(hidden(&root, &meetings.join(ID), ID));
        keep_in(&root, ID).unwrap();
        let saved = fs::read(state_path(&root, ID)).unwrap();
        keep_in(&root, ID).unwrap();
        assert_eq!(fs::read(state_path(&root, ID)).unwrap(), saved);
        assert_eq!(
            eligibility(&root, &meetings, ID).unwrap(),
            Eligibility::Eligible
        );
        assert!(!hidden(&root, &meetings.join(ID), ID));
        assert!(short_recordings(&root, &meetings).unwrap().is_empty());
        assert_eq!(
            fs::read(meetings.join(ID).join("transcript.ndjson")).unwrap(),
            before
        );
    }
    #[test]
    fn hidden_and_short_recordings_reuse_receipt_revision_and_refresh_scope() {
        let root = fixture();
        let meetings = root.join("meetings");
        write(&root, 60_000.into(), &"word ".repeat(30));
        let folder = meetings.join(ID);
        fs::write(folder.join("audio-evidence.json"), "not valid json").unwrap();
        assert_eq!(
            eligibility(&root, &meetings, ID).unwrap(),
            Eligibility::Eligible
        );
        let before = super::super::meeting_router::inputs::body_reads();
        assert!(!hidden(&root, &folder, ID));
        assert!(short_recordings(&root, &meetings).unwrap().is_empty());
        assert_eq!(super::super::meeting_router::inputs::body_reads(), before);

        let missing_duration = meetings.join("1700000000000-2");
        fs::create_dir_all(&missing_duration).unwrap();
        fs::write(
            missing_duration.join("manifest.json"),
            r#"{"status":"complete","duration_ms":null}"#,
        )
        .unwrap();
        let scope = super::super::file_reads::Scope::begin();
        assert!(!hidden(&root, &missing_duration, "1700000000000-2"));
        let after_hidden = super::super::meeting_router::inputs::body_reads();
        assert!(short_recordings(&root, &meetings).unwrap().is_empty());
        assert_eq!(
            super::super::meeting_router::inputs::body_reads(),
            after_hidden
        );
        drop(scope);
    }

    #[test]
    fn unchanged_eligible_guard_caches_in_memory_without_rereading_inputs() {
        let root = fixture();
        let meetings = root.join("meetings");
        write(&root, serde_json::json!(30000), &"Synthetic ".repeat(25));
        assert_eq!(
            eligibility(&root, &meetings, ID).unwrap(),
            Eligibility::Eligible
        );
        assert!(
            CACHE
                .lock()
                .unwrap()
                .entries
                .contains_key(&state_path(&root, ID))
        );
        let reads = super::super::meeting_router::inputs::body_reads();
        assert_eq!(
            eligibility(&root, &meetings, ID).unwrap(),
            Eligibility::Eligible
        );
        assert_eq!(super::super::meeting_router::inputs::body_reads(), reads);
        fs::write(
            meetings.join(ID).join("transcript.ndjson"),
            b"invalid synthetic JSON",
        )
        .unwrap();
        assert_eq!(
            eligibility(&root, &meetings, ID).unwrap(),
            Eligibility::Unknown
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn aba_folder_swap_during_classification_is_not_cached_under_original_revision() {
        let root = fixture();
        let meetings = root.join("meetings");
        let target = meetings.join(ID);
        let backup = root.join("folder-a-backup");
        let swapped = root.join("folder-b");
        write(&root, serde_json::json!(60000), &"Eligible ".repeat(30));
        fs::create_dir_all(&swapped).unwrap();
        fs::write(
            swapped.join("manifest.json"),
            serde_json::json!({"status":"complete","duration_ms":10000,"created_at_ms":1793946600000_i64}).to_string(),
        )
        .unwrap();
        fs::write(
            swapped.join("transcript.ndjson"),
            serde_json::json!({"text": "Short ".repeat(30)}).to_string(),
        )
        .unwrap();
        let rev_a = revision::input(&target).unwrap();

        BEFORE_CLASSIFY.set(Some(Box::new({
            let target = target.clone();
            let backup = backup.clone();
            let swapped = swapped.clone();
            move || {
                fs::rename(&target, &backup).unwrap();
                fs::rename(&swapped, &target).unwrap();
            }
        })));
        AFTER_CLASSIFY.set(Some(Box::new({
            let target = target.clone();
            let backup = backup.clone();
            let swapped = swapped.clone();
            move || {
                fs::rename(&target, &swapped).unwrap();
                fs::rename(&backup, &target).unwrap();
            }
        })));

        let first = eligibility(&root, &meetings, ID).unwrap();
        assert_eq!(first, Eligibility::Short);
        assert!(
            !CACHE
                .lock()
                .unwrap()
                .entries
                .contains_key(&state_path(&root, ID)),
            "ABA swapped classification must not be cached under folder A's revision"
        );
        assert_eq!(
            receipt_at(&root, ID, &rev_a),
            None,
            "ABA swapped classification must not persist folder A's input revision"
        );
        assert_eq!(
            eligibility(&root, &meetings, ID).unwrap(),
            Eligibility::Eligible
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn stale_short_clear_to_unknown_caches_immediately_without_extra_reread() {
        let root = fixture();
        let meetings = root.join("meetings");
        write(&root, serde_json::json!(2000), &"Synthetic ".repeat(25));
        assert_eq!(
            eligibility(&root, &meetings, ID).unwrap(),
            Eligibility::Short
        );
        write(&root, serde_json::Value::Null, &"Unfinished ".repeat(31));
        assert_eq!(
            eligibility(&root, &meetings, ID).unwrap(),
            Eligibility::Unknown
        );
        let reads = super::super::meeting_router::inputs::body_reads();
        assert_eq!(
            eligibility(&root, &meetings, ID).unwrap(),
            Eligibility::Unknown
        );
        assert_eq!(
            super::super::meeting_router::inputs::body_reads(),
            reads,
            "Unknown after stale-short clear must reuse post-write state revision on the next tick"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn keep_in_and_captured_write_invalidate_the_eligibility_cache() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let meetings = root.join("meetings");
        fs::create_dir_all(meetings.join(ID)).unwrap();
        write(root, serde_json::json!(30000), &"Synthetic ".repeat(25));
        assert_eq!(
            eligibility(root, &meetings, ID).unwrap(),
            Eligibility::Eligible
        );
        assert!(
            CACHE
                .lock()
                .unwrap()
                .entries
                .contains_key(&state_path(root, ID))
        );
        keep_in(root, ID).unwrap();
        assert!(
            !CACHE
                .lock()
                .unwrap()
                .entries
                .contains_key(&state_path(root, ID)),
            "keep_in must invalidate cached eligibility"
        );
        assert_eq!(
            eligibility(root, &meetings, ID).unwrap(),
            Eligibility::Eligible
        );
        assert!(
            CACHE
                .lock()
                .unwrap()
                .entries
                .contains_key(&state_path(root, ID))
        );
        keep_in(root, ID).unwrap();
        assert!(
            !CACHE
                .lock()
                .unwrap()
                .entries
                .contains_key(&state_path(root, ID)),
            "already-kept keep_in must still invalidate cached eligibility"
        );

        let other = "1793946600000-456";
        fs::create_dir_all(meetings.join(other)).unwrap();
        fs::write(
            meetings.join(other).join("manifest.json"),
            serde_json::json!({"status":"complete","duration_ms":30000,"created_at_ms":1793946600000_i64}).to_string(),
        )
        .unwrap();
        fs::write(
            meetings.join(other).join("transcript.ndjson"),
            serde_json::json!({"text": "Synthetic ".repeat(25)}).to_string(),
        )
        .unwrap();
        assert_eq!(
            eligibility(root, &meetings, other).unwrap(),
            Eligibility::Eligible
        );
        assert!(
            CACHE
                .lock()
                .unwrap()
                .entries
                .contains_key(&state_path(root, other))
        );
        let short = br#"{"status":"complete","duration_ms":20000}"#;
        let speech = serde_json::json!({"text": "Synthetic ".repeat(25)}).to_string();
        assert_eq!(
            eligibility_captured(root, other, short, speech.as_bytes(), Some("captured")).unwrap(),
            Eligibility::Short
        );
        assert!(
            !CACHE
                .lock()
                .unwrap()
                .entries
                .contains_key(&state_path(root, other)),
            "captured guard write must invalidate cached eligibility"
        );
    }

    #[test]
    fn corpus_idle_tick_does_not_reread_unchanged_inputs() {
        let root = tempfile::tempdir().unwrap();
        let meetings = root.path().join("meetings");
        let ids: Vec<String> = (0..12)
            .map(|i| format!("1793946600{:03}-1", i + 1))
            .collect();
        for (i, id) in ids.iter().enumerate() {
            let folder = meetings.join(id);
            fs::create_dir_all(&folder).unwrap();
            let duration = match i % 3 {
                0 => serde_json::json!(60000),
                1 => serde_json::json!(10000),
                _ => serde_json::Value::Null,
            };
            fs::write(
                folder.join("manifest.json"),
                serde_json::json!({"status":"complete","duration_ms":duration,"created_at_ms":1793946600000_i64}).to_string(),
            )
            .unwrap();
            fs::write(
                folder.join("transcript.ndjson"),
                serde_json::json!({"text": "Synthetic ".repeat(30)}).to_string(),
            )
            .unwrap();
        }
        for (i, id) in ids.iter().enumerate() {
            let expected = match i % 3 {
                0 => Eligibility::Eligible,
                1 => Eligibility::Short,
                _ => Eligibility::Unknown,
            };
            assert_eq!(eligibility(root.path(), &meetings, id).unwrap(), expected);
        }
        let reads_before = super::super::meeting_router::inputs::body_reads();
        for (i, id) in ids.iter().enumerate() {
            let expected = match i % 3 {
                0 => Eligibility::Eligible,
                1 => Eligibility::Short,
                _ => Eligibility::Unknown,
            };
            assert_eq!(eligibility(root.path(), &meetings, id).unwrap(), expected);
        }
        assert_eq!(
            super::super::meeting_router::inputs::body_reads(),
            reads_before
        );
    }

    #[test]
    fn read_only_stale_short_does_not_cache_before_writable_clear() {
        let root = fixture();
        let meetings = root.join("meetings");
        write(&root, serde_json::json!(2000), &"Synthetic ".repeat(25));
        assert_eq!(
            eligibility(&root, &meetings, ID).unwrap(),
            Eligibility::Short
        );
        assert_eq!(receipt(&root, ID), Eligibility::Short);

        write(&root, serde_json::json!(60000), &"Eligible ".repeat(30));
        {
            let _readonly = crate::core::ReadOnlyScope::begin(true);
            assert_eq!(
                eligibility(&root, &meetings, ID).unwrap(),
                Eligibility::Eligible
            );
            assert_eq!(receipt(&root, ID), Eligibility::Short);
        }
        assert_eq!(
            eligibility(&root, &meetings, ID).unwrap(),
            Eligibility::Eligible
        );
        assert_eq!(
            receipt(&root, ID),
            Eligibility::Unknown,
            "writable eligibility must still clear the stale short receipt after a read-only check"
        );
        fs::remove_dir_all(root).unwrap();
    }
}
