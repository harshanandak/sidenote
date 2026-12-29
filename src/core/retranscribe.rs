//! Transcribes a finished meeting's saved audio again in another language. The meeting keeps its
//! transcript until the whole new one is ready, and keeps the old one afterwards so it can come
//! back. The user's notes and the recordings are never touched.
use super::{
    Meeting, file_reads, live, meeting_delete, meeting_parts, meeting_router,
    model_catalog::{self, ModelStore, Role, Runtime},
    notes, recording_guard, speaker_labels,
    speakers::{self, SpeakerNames},
    store_io,
};
use crate::recorder;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sidenote_recorder::{
    LanguageHint,
    folder::{FinalRow, NumberedTranscript, TranscriptEntry},
    languages,
    session::{
        TranscriberFactory,
        retranscribe::{RetranscribeError, retranscribe},
    },
};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
};

/// The transcript a run replaced, in the meeting's own folder.
const PREVIOUS: &str = "previous-transcript.json";
/// Everything a swap changes, as it was before. It is written first and removed last, so it
/// outlives only a swap that stopped halfway, which [`Target::settle`] then undoes.
const SWAPPING: &str = "previous-transcript.swap.json";
const PREVIOUS_MAX: u64 = 4 * live::ROLLING_MAX_BYTES;
#[cfg(test)]
thread_local! {
    static TEST_MAX: std::cell::Cell<u64> = const { std::cell::Cell::new(PREVIOUS_MAX) };
    /// How many more writes work, to stop a swap at each of them.
    static TEST_WRITES: std::cell::Cell<usize> = const { std::cell::Cell::new(usize::MAX) };
}
pub const LIVE_ONLY: &str = "sidenote_live_only";
const WARNINGS: &str = "transcription_warnings";
const LIVE: &str = "transcript.ndjson";
const ORIGINAL: &str = "hex-original/transcript.ndjson";
const READABLE: &str = "english-transcript.md";

const SAVE_FAILED: &str =
    "Could not save the new transcript. The meeting still has the one it had.";
pub(super) const RESTORE_FIRST: &str =
    "A change of transcript did not finish. Choose Restore previous transcript first.";
const TOO_LONG: &str = "This transcript is too long to keep a copy of, so it was not replaced.";
const BUSY: &str = "Sidenote is still working on this meeting. Try again when it finishes.";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Language {
    pub code: &'static str,
    pub name: &'static str,
}

/// What the window and the run share.
#[derive(Clone, Debug, Default)]
pub struct Handle {
    cancel: Arc<AtomicBool>,
    percent: Arc<AtomicU8>,
    saving: Arc<Mutex<bool>>,
}

impl Handle {
    /// Does nothing once the new transcript is being saved.
    pub fn cancel(&self) {
        let saving = self.saving.lock().unwrap_or_else(PoisonError::into_inner);
        if !*saving {
            self.cancel.store(true, Ordering::Release);
        }
    }
    pub fn saving(&self) -> bool {
        *self.saving.lock().unwrap_or_else(PoisonError::into_inner)
    }
    /// False when the run was cancelled first.
    fn start_saving(&self) -> bool {
        let mut saving = self.saving.lock().unwrap_or_else(PoisonError::into_inner);
        *saving = !self.cancelled();
        if *saving {
            self.percent.store(100, Ordering::Release);
        }
        *saving
    }
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }
    pub fn percent(&self) -> u8 {
        self.percent.load(Ordering::Acquire)
    }
}

#[derive(Debug, PartialEq)]
pub enum Failure {
    Cancelled,
    /// Words for the user.
    Failed(String),
}

impl From<&str> for Failure {
    fn from(words: &str) -> Self {
        Self::Failed(words.into())
    }
}

#[derive(Clone, Debug, PartialEq)]
struct SpeechModel {
    id: &'static str,
    languages: &'static [&'static str],
    path: PathBuf,
}

impl SpeechModel {
    /// Whisper calls Filipino "tl", which has its own row.
    fn knows(&self, code: &str) -> bool {
        self.languages.contains(&code) || (self.languages.contains(&"*") && code != "fil")
    }
}

/// The downloaded models the speech worker runs, in catalogue order, and whether one of them
/// could not be checked.
fn installed_models() -> (Vec<SpeechModel>, bool) {
    let store = ModelStore::default();
    let shared = recorder::hex_gguf_models();
    let mut unchecked = false;
    let models = model_catalog::catalog()
        .iter()
        .filter(|model| model.runtime == Runtime::TranscribeCpp && model.role == Role::Asr)
        .filter_map(|model| {
            let own = store.installed_paths(model.id).unwrap_or_else(|_| {
                unchecked = true;
                None
            });
            let path = own
                .into_iter()
                .flatten()
                .find(|path| {
                    path.extension()
                        .is_some_and(|kind| kind == "gguf" || kind == "bin")
                })
                .or_else(|| {
                    let (_, path) = shared.iter().find(|(id, _)| *id == model.id)?;
                    Some(path.clone())
                })?;
            Some(SpeechModel {
                id: model.id,
                languages: model.languages,
                path,
            })
        })
        .collect();
    (models, unchecked)
}

/// A model that knows every language is told which one to write, so it goes first for anything
/// but English. The others only recognise the languages they were made for.
fn model_for<'a>(models: &'a [SpeechModel], code: &str) -> Option<&'a SpeechModel> {
    let mut known = models.iter().filter(|model| model.knows(code));
    let first = known.clone().next();
    if code == "en" {
        return first;
    }
    known.find(|model| model.languages.contains(&"*")).or(first)
}

fn offered(models: &[SpeechModel]) -> Vec<Language> {
    languages::named()
        .filter(|(code, _)| model_for(models, code).is_some())
        .map(|(code, name)| Language { code, name })
        .collect()
}

/// Why there is no language to pick.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NoLanguages {
    NoModel,
    NoWorker,
    /// The models could not be looked up.
    Unknown,
}

/// The languages the downloaded models can transcribe, at least one. Reads the disk.
pub fn available_languages() -> Result<Vec<Language>, NoLanguages> {
    if recorder::worker_exe().is_none() {
        return Err(NoLanguages::NoWorker);
    }
    let (models, unchecked) = installed_models();
    languages_of(&models, unchecked)
}

fn languages_of(models: &[SpeechModel], unchecked: bool) -> Result<Vec<Language>, NoLanguages> {
    let languages = offered(models);
    match languages.is_empty() {
        false => Ok(languages),
        true if unchecked => Err(NoLanguages::Unknown),
        true => Err(NoLanguages::NoModel),
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
struct PartFiles {
    id: String,
    #[serde(default)]
    live_only: bool,
    /// Older snapshots omit warnings. An empty list explicitly clears them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    warnings: Option<Vec<String>>,
    live: Option<String>,
    original: Option<String>,
    readable: Option<String>,
    routed: Option<String>,
    /// Which transcript the router last saw, and whether it was edited.
    source: Option<String>,
    /// The router still had to read this transcript.
    #[serde(default)]
    waiting: bool,
    /// The manifest's table of numbered voices, empty when it had none. `None` leaves the
    /// manifest alone: the table came from somewhere else, no numbers were involved, or an
    /// older Sidenote saved this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    speakers: Option<Vec<Value>>,
}

impl PartFiles {
    fn numbered(&self) -> bool {
        self.speakers.as_ref().is_some_and(|rows| !rows.is_empty())
    }
}

/// Everything a run replaces.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
struct Saved {
    parts: Vec<PartFiles>,
    /// The text a meeting of several parts shows, which can be another reading than the parts'.
    joined: Option<String>,
    labels: Option<String>,
    /// The notes job, which is off the disk during a swap so that no retry can run in it.
    #[serde(default)]
    notes_job: Option<String>,
}

impl Saved {
    fn numbered(&self) -> bool {
        self.parts.iter().any(PartFiles::numbered)
    }
}

/// Where a test can stop a swap: just before a write.
fn before_write() -> io::Result<()> {
    #[cfg(test)]
    {
        let left = TEST_WRITES.get();
        if left == 0 {
            return Err(io::Error::other("synthetic stop"));
        }
        TEST_WRITES.set(left - 1);
    }
    Ok(())
}

/// The table of numbered voices in `manifest`, empty without any table. `None` when the table
/// has a row from anywhere else, so it is not Sidenote's to change.
fn generated(manifest: &Value) -> Option<Vec<Value>> {
    match &manifest["speakers"] {
        Value::Null => Some(Vec::new()),
        Value::Array(rows)
            if !rows.is_empty() && rows.iter().all(|row| row["from"] == "diarization") =>
        {
            Some(rows.clone())
        }
        _ => None,
    }
}

fn read_manifest(folder: &Path) -> io::Result<Value> {
    let raw = file_reads::read(&folder.join("manifest.json"), file_reads::SUMMARY_MAX)?;
    Ok(serde_json::from_slice(&raw)?)
}

fn set_speakers(manifest: &mut Value, rows: &[Value]) {
    if let Some(fields) = manifest.as_object_mut() {
        if rows.is_empty() {
            fields.remove("speakers");
        } else {
            fields.insert("speakers".into(), rows.into());
        }
    }
}

fn put_metadata(folder: &Path, part: &PartFiles) -> io::Result<()> {
    let mut manifest = read_manifest(folder)?;
    let mut changed = false;
    if let Some(rows) = part.speakers.as_deref() {
        match generated(&manifest) {
            Some(saved) if saved == rows => {}
            Some(_) => {
                set_speakers(&mut manifest, rows);
                changed = true;
            }
            None if rows.is_empty() => {}
            None => return Err(store_io::invalid("The speaker table is not Sidenote's")),
        }
    }
    if let Some(warnings) = &part.warnings {
        let desired = (!warnings.is_empty()).then(|| serde_json::json!(warnings));
        if manifest.get(WARNINGS) != desired.as_ref() {
            if let Some(value) = desired {
                manifest[WARNINGS] = value;
            } else if let Some(fields) = manifest.as_object_mut() {
                fields.remove(WARNINGS);
            }
            changed = true;
        }
    }
    if (manifest[LIVE_ONLY] == true) != part.live_only {
        manifest[LIVE_ONLY] = part.live_only.into();
    } else if !changed {
        return Ok(());
    }
    let mut bytes = serde_json::to_vec_pretty(&manifest)?;
    bytes.push(b'\n');
    before_write()?;
    store_io::atomic_write(&folder.join("manifest.json"), &bytes)
}

pub(super) fn read_text(path: &Path) -> io::Result<Option<String>> {
    match file_reads::text(path, live::ROLLING_MAX_BYTES) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub(super) fn put_text(path: &Path, text: Option<&str>) -> io::Result<()> {
    before_write()?;
    match text {
        Some(text) => store_io::atomic_write(path, text.as_bytes()),
        None => match std::fs::remove_file(path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        },
    }
}

/// `saved` as kept for [`restore`], or `None` when it is too long to read back.
fn snapshot(saved: &Saved) -> Option<Vec<u8>> {
    let texts = saved.parts.iter().flat_map(|part| {
        [&part.live, &part.original, &part.readable, &part.routed]
            .into_iter()
            .flatten()
    });
    if texts
        .chain(&saved.joined)
        .any(|text| text.len() as u64 > live::ROLLING_MAX_BYTES)
    {
        return None;
    }
    let bytes = serde_json::to_vec(saved).ok()?;
    #[cfg(not(test))]
    let max = PREVIOUS_MAX;
    #[cfg(test)]
    let max = TEST_MAX.get();
    (bytes.len() as u64 <= max).then_some(bytes)
}

/// An error after the file has moved still counts as moved.
fn promote(swapping: &Path, previous: &Path) -> io::Result<()> {
    before_write()?;
    crate::platform::replace_file(swapping, previous).or_else(|error| {
        if swapping.try_exists().unwrap_or(true) {
            Err(error)
        } else {
            Ok(())
        }
    })
}

/// One meeting and where its parts live, with every part held against deletion.
struct Target<'a> {
    state: &'a Path,
    recordings: &'a Path,
    folder: PathBuf,
    id: String,
    session: Option<meeting_parts::Meeting>,
    parts: Vec<String>,
    _claims: Vec<meeting_delete::MeetingClaim>,
}

impl<'a> Target<'a> {
    fn open(state: &'a Path, recordings: &'a Path, meeting: &Meeting) -> Result<Self, Failure> {
        const UNREADABLE: &str = "Could not read this meeting's recording. Try again.";
        if meeting.device.is_some() {
            return Err(
                "This meeting is from another device. Transcribe it again on that device.".into(),
            );
        }
        let id = meeting.id.clone();
        let session = meeting_parts::read(state, &id).map_err(|_| UNREADABLE)?;
        let parts = match &session {
            None => vec![id.clone()],
            Some(session) if session.ended_in_hex() => {
                return Err(
                    "This recording was ended outside Sidenote, so its transcript can't be replaced."
                        .into(),
                );
            }
            Some(session) if session.phase != meeting_parts::Phase::Ended => {
                return Err("Finish this meeting first, then transcribe it again.".into());
            }
            Some(session) => session.parts.iter().map(|part| part.id.clone()).collect(),
        };
        let mut claims = Vec::new();
        for id in parts.iter().chain(session.is_some().then_some(&id)) {
            let claim = meeting_delete::claim_write(state, id).map_err(|_| BUSY)?;
            claims.push(claim.ok_or("This meeting was deleted.")?);
        }
        let target = Self {
            state,
            recordings,
            folder: meeting.folder.clone(),
            id,
            session,
            parts,
            _claims: claims,
        };
        for part in &target.parts {
            let manifest = read_manifest(&recordings.join(part)).map_err(|_| UNREADABLE)?;
            if !matches!(
                manifest["status"].as_str(),
                Some("complete" | "interrupted")
            ) {
                return Err("Wait for this meeting's transcript to finish first.".into());
            }
        }
        target.check_idle()?;
        Ok(target)
    }

    fn check_idle(&self) -> Result<(), Failure> {
        match notes::queue::active(self.state, &self.id) {
            Ok(false) => Ok(()),
            _ => Err(BUSY.into()),
        }
    }

    fn read(&self) -> io::Result<Saved> {
        let parts = self
            .parts
            .iter()
            .map(|id| {
                let folder = self.recordings.join(id);
                let (routed, waiting) = meeting_router::jobs::reading(self.state, id)?;
                let manifest = read_manifest(&folder)?;
                Ok(PartFiles {
                    id: id.clone(),
                    live: read_text(&folder.join(LIVE))?,
                    original: read_text(&folder.join(ORIGINAL))?,
                    readable: read_text(&folder.join(READABLE))?,
                    routed,
                    source: read_text(&notes::source::path(self.state, id))?,
                    waiting,
                    speakers: generated(&manifest),
                    warnings: Some(
                        manifest
                            .get(WARNINGS)
                            .cloned()
                            .map(serde_json::from_value)
                            .transpose()?
                            .unwrap_or_default(),
                    ),
                    live_only: manifest[LIVE_ONLY] == true,
                })
            })
            .collect::<io::Result<_>>()?;
        let joined = match self.session {
            Some(_) => read_text(&self.folder.join(READABLE))?,
            None => None,
        };
        Ok(Saved {
            parts,
            joined,
            labels: read_text(&self.folder.join(speaker_labels::FILE))?,
            notes_job: None,
        })
    }

    fn kept(&self, path: &Path) -> Option<Saved> {
        let bytes = file_reads::read(path, PREVIOUS_MAX).ok()?;
        let saved: Saved = serde_json::from_slice(&bytes).ok()?;
        let parts = saved.parts.iter().map(|part| &part.id);
        parts.eq(self.parts.iter()).then_some(saved)
    }

    /// With numbered voices on either side, the user's names are off the disk until everything
    /// else is in place, so a stop in between shows no name on another voice.
    fn put(&self, saved: &Saved) -> io::Result<()> {
        let labels = self.folder.join(speaker_labels::FILE);
        let on_disk = |part: &PartFiles| {
            read_manifest(&self.recordings.join(&part.id))
                .is_ok_and(|manifest| generated(&manifest).is_some_and(|rows| !rows.is_empty()))
        };
        if saved.numbered() || saved.parts.iter().any(on_disk) {
            put_text(&labels, None)?;
        }
        for part in &saved.parts {
            let folder = self.recordings.join(&part.id);
            put_text(&folder.join(LIVE), part.live.as_deref())?;
            put_text(&folder.join(ORIGINAL), part.original.as_deref())?;
            put_text(&folder.join(READABLE), part.readable.as_deref())?;
            put_metadata(&folder, part)?;
            put_text(
                &notes::source::path(self.state, &part.id),
                part.source.as_deref(),
            )?;
            meeting_router::jobs::swap_reading(
                self.state,
                self.recordings,
                &part.id,
                part.routed.as_deref(),
                part.waiting,
            )?;
        }
        if let Some(mut session) = self.session.clone() {
            session.prepare_retranscribed(self.state, self.recordings)?;
        }
        if let Some(text) = &saved.joined {
            put_text(&self.folder.join(READABLE), Some(text))?;
        }
        put_text(&labels, saved.labels.as_deref())
    }

    fn put_back_notes(&self, before: &Saved, replaced: bool) -> io::Result<()> {
        let job = before.notes_job.as_deref();
        notes::queue::put_back(self.state, &self.folder, &self.id, job, replaced)
    }

    /// Whether [`restore`] can keep a copy of what is now on disk, which for a meeting of several
    /// parts includes joined text that was not there before the swap.
    fn check_restorable(&self) -> io::Result<()> {
        let saved = Saved {
            notes_job: read_text(&notes::queue::job_path(self.state, &self.id))?,
            ..self.read()?
        };
        match snapshot(&saved) {
            Some(_) => Ok(()),
            None => Err(io::ErrorKind::FileTooLarge.into()),
        }
    }

    /// Doing this twice, or after a stop partway through, ends the same.
    fn undo(&self, before: &Saved) -> io::Result<()> {
        self.put(before)?;
        self.put_back_notes(before, false)?;
        put_text(&self.folder.join(SWAPPING), None)
    }

    /// Undoes a swap that stopped halfway. The previous transcript stays the one from before it.
    /// False when there is none. The caller holds the speaker names.
    fn settle(&self, failed: &str) -> Result<bool, Failure> {
        let swapping = self.folder.join(SWAPPING);
        if !swapping.is_file() {
            return Ok(false);
        }
        let _notes =
            notes::queue::try_job_claim(self.state, &self.id).map_err(|_| Failure::from(BUSY))?;
        let before = self.kept(&swapping).ok_or(failed)?;
        self.undo(&before).map_err(|_| failed)?;
        Ok(true)
    }

    /// Puts `next` in place of `current` and keeps `current` as the previous transcript. On
    /// failure everything is as it was, and the user is told `failed`. The meeting stays in the
    /// list and its notes are not remade, either way.
    fn replace(&self, current: &Saved, next: &Saved, failed: &str) -> Result<(), Failure> {
        let _notes =
            notes::queue::try_job_claim(self.state, &self.id).map_err(|_| Failure::from(BUSY))?;
        self.check_idle()?;
        let (swapping, previous) = (self.folder.join(SWAPPING), self.folder.join(PREVIOUS));
        let job = notes::queue::job_path(self.state, &self.id);
        let mut before = Saved {
            notes_job: read_text(&job).map_err(|_| failed)?,
            ..current.clone()
        };
        if !current.numbered() && !next.numbered() {
            before
                .parts
                .iter_mut()
                .for_each(|part| part.speakers = None);
        }
        let (Some(saved), Some(_)) = (snapshot(&before), snapshot(next)) else {
            return Err(TOO_LONG.into());
        };
        if !recording_guard::hidden(self.state, &self.folder, &self.id) {
            recording_guard::keep_in(self.state, &self.id).map_err(|_| failed)?;
        }
        before_write()
            .and_then(|()| store_io::atomic_write(&swapping, &saved))
            .map_err(|_| {
                let _ = std::fs::remove_file(&swapping);
                failed
            })?;
        let swapped = put_text(&job, None)
            .and_then(|()| self.put(next))
            .and_then(|()| self.put_back_notes(&before, true))
            .and_then(|()| self.check_restorable())
            .and_then(|()| promote(&swapping, &previous));
        swapped.map_err(|error| {
            let undone = self.undo(&before);
            crate::listener::log(&format!(
                "retranscribe publish failed kind={:?} restored={}",
                error.kind(),
                undone.is_ok()
            ));
            if undone.is_ok() && error.kind() == io::ErrorKind::FileTooLarge {
                TOO_LONG.into()
            } else if undone.is_ok() {
                failed.into()
            } else {
                "Could not save the new transcript. Choose Restore previous transcript to get the old one back."
                    .into()
            }
        })
    }
}
/// The next text as saved and with its recorded names, which come from the table that will be
/// saved with it and not from the one on disk.
fn next_readable(t: &Target<'_>, rec_dir: &Path, parts: &[PartFiles]) -> Option<(String, String)> {
    let named = |folder: &Path, raw: String| {
        let mut manifest = read_manifest(folder).unwrap_or_default();
        if let Some(rows) = parts.first().and_then(|part| part.speakers.as_ref()) {
            set_speakers(&mut manifest, rows);
        }
        SpeakerNames::from_manifest(&manifest, false).render_saved(raw)
    };
    let Some(s) = &t.session else {
        let r = parts.first()?.readable.clone()?;
        return Some((r.clone(), named(&t.folder, r)));
    };
    let (mut raw, mut off) = (String::new(), 0u64);
    for (p, m) in parts.iter().zip(&s.parts) {
        if let Some(txt) = p.live.as_deref().map(notes::render_joined_transcript) {
            raw.push_str(&notes::shift_transcript(&txt, off).ok()?);
        }
        off = off.saturating_add(m.duration_ms);
    }
    let recorded = match parts {
        [only] => named(&rec_dir.join(&only.id), raw.clone()),
        _ => s.prepared_text(rec_dir, raw.clone()),
    };
    Some((raw, recorded))
}

/// The lines of a run, without voice numbers. A speaker pass over a re-transcription would
/// return its own [`NumberedTranscript`] here; everything after this already takes one.
fn unnumbered(entries: &[TranscriptEntry]) -> NumberedTranscript {
    let row = |entry: &TranscriptEntry| FinalRow {
        entry: entry.clone(),
        speaker: None,
    };
    NumberedTranscript {
        rows: entries.iter().map(row).collect(),
        speakers: Vec::new(),
    }
}

/// `part` with a new transcript. Voice numbers are saved only with their table, so they are
/// left out where the manifest has a table from somewhere else.
fn remade(
    target: &Target<'_>,
    part: &PartFiles,
    made: NumberedTranscript,
) -> io::Result<PartFiles> {
    let ours = part.speakers.is_some();
    let mut raw = String::new();
    for mut row in made.rows {
        row.speaker = row.speaker.filter(|_| ours);
        raw.push_str(&serde_json::to_string(&row)?);
        raw.push('\n');
    }
    let table = made
        .speakers
        .iter()
        .map(serde_json::to_value)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(PartFiles {
        id: part.id.clone(),
        original: part.original.is_some().then(|| raw.clone()),
        readable: (target.session.is_none() || part.readable.is_some())
            .then(|| notes::render_joined_transcript(&raw)),
        live: Some(raw),
        speakers: ours.then_some(table),
        warnings: Some(Vec::new()),
        ..PartFiles::default()
    })
}

/// When each remote voice speaks, by its ID, or "Them" for lines without one.
fn voices(parts: &[PartFiles]) -> BTreeMap<String, Vec<(usize, f64, f64)>> {
    #[derive(Deserialize)]
    struct Row {
        source: String,
        start_ms: f64,
        end_ms: f64,
        speaker: Option<String>,
    }
    let mut voices = BTreeMap::<String, Vec<_>>::new();
    for (index, part) in parts.iter().enumerate() {
        let lines = part.live.iter().flat_map(|text| text.lines());
        for row in lines.filter_map(|line| serde_json::from_str::<Row>(line).ok()) {
            if row.source != "microphone" {
                let voice = row.speaker.unwrap_or_else(|| "Them".into());
                let turns = voices.entry(voice).or_default();
                turns.push((index, row.start_ms, row.end_ms));
            }
        }
    }
    voices
}

/// The user's names for `parts`. With numbered voices on either side, a name stays only on a
/// voice whose lines all keep their times. The replaced version keeps the others.
fn next_labels(
    target: &Target<'_>,
    current: &Saved,
    parts: &[PartFiles],
) -> Result<Option<String>, Failure> {
    const NEWER: &str = "Update Sidenote on this device to transcribe this meeting again.";
    let numbered = current.numbered() || parts.iter().any(PartFiles::numbered);
    let (old, new) = (voices(&current.parts), voices(parts));
    let kept = |key: &str| {
        let voice = if speakers::is_number_label(key) {
            format!("s{}", key.replace(|c: char| !c.is_numeric(), ""))
        } else if key == "Them" || speakers::hex_id(key) {
            key.to_owned()
        } else {
            return true;
        };
        let turns = old.get(&voice);
        !numbered || (turns.is_some() && turns == new.get(&voice))
    };
    let pair = next_readable(target, target.recordings, parts);
    match speaker_labels::Labels::without_lines(&target.folder, pair.as_ref(), kept) {
        Ok(bytes) => Ok(bytes.and_then(|b| String::from_utf8(b).ok())),
        Err(e) if e.kind() == io::ErrorKind::Unsupported => Err(NEWER.into()),
        Err(_) => Err(SAVE_FAILED.into()),
    }
}
/// Only one run or restore at a time, in this process or another.
fn exclusive(state: &Path) -> Result<meeting_delete::MeetingClaim, Failure> {
    meeting_delete::MeetingClaim::try_lock(&state.join("local/retranscribe.lock")).map_err(|_| {
        "Another meeting is being transcribed again. Try this one when it finishes.".into()
    })
}

/// Transcribes `meeting` again in the language `code` and replaces its transcript. Blocks for as
/// long as that takes, so call it from a worker thread. False when some audio was skipped.
pub fn run(meeting: &Meeting, code: &str, handle: &Handle) -> Result<bool, Failure> {
    let worker = recorder::worker_exe()
        .ok_or("Sidenote's speech worker is missing. Reinstall Sidenote, then try again.")?;
    let (models, _) = installed_models();
    let model = model_for(&models, code)
        .ok_or("No downloaded speech model can transcribe this language.")?;
    let _activity = crate::updates::activity(crate::updates::ActivityKind::HelperCommand)
        .map_err(|_| "Sidenote is installing an update. Try again when it finishes.")?;
    let complete = run_in(
        &super::state_dir(),
        &super::meetings_dir(),
        meeting,
        code,
        handle,
        &|| {
            let (worker, path) = (worker.clone(), model.path.clone());
            recorder::saved_audio_transcriber(worker, path, model.id, handle.cancel.clone())
        },
    )?;
    let _ = meeting_router::jobs::enqueue(&meeting.id);
    Ok(complete)
}

fn run_in(
    state: &Path,
    recordings: &Path,
    meeting: &Meeting,
    code: &str,
    handle: &Handle,
    transcriber: &dyn Fn() -> TranscriberFactory,
) -> Result<bool, Failure> {
    let _run = exclusive(state)?;
    let target = Target::open(state, recordings, meeting)?;
    {
        let _labels = speaker_labels::lock(state, &target.id).map_err(|_| SAVE_FAILED)?;
        target.settle(SAVE_FAILED)?;
    }
    let count = target.parts.len();
    let mut lines = Vec::with_capacity(count);
    let mut complete = true;
    for (index, part) in target.parts.iter().enumerate() {
        let scratch = tempfile::Builder::new()
            .prefix("sidenote-retranscribe-")
            .tempdir()
            .map_err(|_| SAVE_FAILED)?;
        let hint = LanguageHint {
            declared: vec![code.to_owned()],
            forced: Some(code.to_owned()),
        };
        let made = retranscribe(
            &recordings.join(part),
            scratch.path(),
            hint,
            transcriber(),
            &handle.cancel,
            |done, total| {
                let part = (done * 100).checked_div(total).unwrap_or(0) as usize;
                let percent = (index * 100 + part) / count;
                handle
                    .percent
                    .store(percent.min(99) as u8, Ordering::Release);
            },
        )
        .map_err(|error| match error {
            RetranscribeError::Cancelled => Failure::Cancelled,
            RetranscribeError::NoAudio => {
                "This meeting has no saved audio, so it can't be transcribed again.".into()
            }
            RetranscribeError::Audio(error) | RetranscribeError::Engine(error) => {
                crate::listener::log(&format!("retranscribe failed: {error}"));
                "Could not transcribe this meeting again. Its transcript has not changed.".into()
            }
        })?;
        for warning in &made.warnings {
            crate::listener::log(&format!("retranscribe incomplete: {warning}"));
            complete = false;
        }
        lines.push(made);
    }
    if lines.iter().all(|pass| pass.entries.is_empty()) {
        return Err("No speech was found in this language. The transcript has not changed.".into());
    }

    target.check_idle()?;
    let _labels = speaker_labels::lock(state, &target.id).map_err(|_| SAVE_FAILED)?;
    let current = target.read().map_err(|_| SAVE_FAILED)?;
    let parts: Vec<PartFiles> = current
        .parts
        .iter()
        .zip(&lines)
        .map(|(part, pass)| {
            let entries = &pass.entries;
            let mut old = [&part.live, &part.original].into_iter().flatten();
            if entries.is_empty() && old.any(|text| !text.trim().is_empty()) {
                complete = false;
                return Ok(part.clone());
            }
            let mut next = remade(&target, part, unnumbered(entries))?;
            if !pass.warnings.is_empty() {
                next.warnings = Some(pass.warnings.clone());
            }
            Ok(next)
        })
        .collect::<io::Result<_>>()
        .map_err(|_| SAVE_FAILED)?;
    let next = Saved {
        labels: next_labels(&target, &current, &parts)?,
        parts,
        ..Saved::default()
    };
    if !handle.start_saving() {
        return Err(Failure::Cancelled);
    }
    target.replace(&current, &next, SAVE_FAILED)?;
    Ok(complete)
}

fn local_parts(id: &str) -> Vec<String> {
    part_ids(
        id,
        meeting_parts::read(&super::state_dir(), id).ok().flatten(),
    )
}

fn part_ids(id: &str, session: Option<meeting_parts::Meeting>) -> Vec<String> {
    session.map_or_else(
        || vec![id.to_owned()],
        |session| match session.ended_in_hex() {
            true => Vec::new(),
            false => session.parts.into_iter().map(|part| part.id).collect(),
        },
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MissingAudio {
    Microphone,
    System,
    Unspecified,
}

impl MissingAudio {
    fn from_warning(warning: &str) -> Self {
        let side = if let Some(rest) = warning.strip_prefix("skipped ") {
            rest.split_whitespace().nth(1)
        } else if let Some(file) = warning.strip_prefix("Skipped damaged track ") {
            file.strip_suffix(".wav.")
        } else {
            warning
                .strip_prefix("could not transcribe a ")
                .or_else(|| warning.strip_prefix("salvaged a truncated "))
                .and_then(|rest| rest.split_whitespace().next())
        };
        match side {
            Some("microphone") => Self::Microphone,
            Some("system") => Self::System,
            _ => Self::Unspecified,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TranscriptStatus {
    pub phase: Option<meeting_parts::Phase>,
    pub live_only: Option<bool>,
    pub missing: Option<MissingAudio>,
    pub interruption: Option<&'static str>,
    /// An interrupted recording's saved words were read and can be summarised.
    pub saved_words: bool,
}

impl TranscriptStatus {
    fn add_warnings(&mut self, manifest: &Value) {
        if let Some(warnings) = manifest[WARNINGS].as_array() {
            for warning in warnings.iter().filter_map(Value::as_str) {
                let side = MissingAudio::from_warning(warning);
                self.missing = Some(match self.missing {
                    Some(previous) if previous != side => MissingAudio::Unspecified,
                    _ => side,
                });
            }
        }
    }
}

pub fn transcript_status(id: &str) -> TranscriptStatus {
    read_status(id, false)
}

pub fn recording_status(id: &str) -> TranscriptStatus {
    read_status(id, true)
}

fn read_status(id: &str, check_input: bool) -> TranscriptStatus {
    let recordings = super::meetings_dir();
    let mut status = TranscriptStatus::default();
    let session =
        meeting_parts::read_for_transcript(&super::state_dir(), id).map(|(meeting, phase)| {
            status.phase = phase;
            meeting
        });
    let parts = part_ids(id, session);
    let single = parts.len() == 1;
    for part in parts {
        let folder = recordings.join(part);
        let Ok(manifest) = read_manifest(&folder) else {
            continue;
        };
        if manifest[LIVE_ONLY] == true {
            status.live_only = Some(status.live_only.unwrap_or(true) && track_exists(&folder));
        }
        if check_input && single && manifest["status"] == "interrupted" {
            match notes::queue::notes_input(&folder, &manifest, true) {
                Ok(input) => status.saved_words = input.is_some(),
                Err(error) => {
                    status.interruption = notes::queue::interruption_error(&error)
                        .or(Some(notes::queue::INPUT_UNREADABLE));
                }
            }
        }
        status.add_warnings(&manifest);
    }
    status
}

pub fn live_only_audio(id: &str) -> Option<bool> {
    transcript_status(id).live_only
}

fn track_exists(folder: &Path) -> bool {
    ["microphone.wav", "system.wav"]
        .iter()
        .any(|track| std::fs::metadata(folder.join(track)).is_ok_and(|file| file.len() > 0))
}

/// Whether [`run`] can read the meeting: it ended here, and this device still has a recording of
/// every part. A few metadata reads.
pub fn has_audio(meeting: &Meeting) -> bool {
    if meeting.device.is_some() {
        return false;
    }
    let parts = local_parts(&meeting.id);
    let recordings = super::meetings_dir();
    !parts.is_empty()
        && parts
            .iter()
            .all(|part| track_exists(&recordings.join(part)))
}

/// Whether a swap stopped halfway. The meeting's notes and names wait until it is settled.
pub(super) fn swap_pending(folder: &Path) -> bool {
    folder.join(SWAPPING).is_file()
}

/// Whether [`restore`] has a transcript to bring back. Two metadata reads.
pub fn has_previous(meeting: &Meeting) -> bool {
    meeting.device.is_none()
        && (swap_pending(&meeting.folder) || meeting.folder.join(PREVIOUS).is_file())
}

/// Swaps the transcript with the one the last run replaced, so restoring twice changes nothing.
/// After a swap that stopped halfway it only undoes that one.
/// The routed text comes back too, so this does not ask for routing.
pub fn restore(meeting: &Meeting) -> Result<(), Failure> {
    restore_in(&super::state_dir(), &super::meetings_dir(), meeting)
}

/// A saved list of other parts is not this meeting's, as an ended meeting gets no
/// more parts.
fn restore_in(state: &Path, recordings: &Path, meeting: &Meeting) -> Result<(), Failure> {
    const FAILED: &str = "Could not restore the previous transcript. Try again.";
    let _run = exclusive(state)?;
    let target = Target::open(state, recordings, meeting)?;
    let _labels = speaker_labels::lock(state, &target.id).map_err(|_| FAILED)?;
    if target.settle(FAILED)? {
        return Ok(());
    }
    let previous = target.kept(&target.folder.join(PREVIOUS)).ok_or(FAILED)?;
    let current = target.read().map_err(|_| FAILED)?;
    target.replace(&current, &previous, FAILED)
}

#[cfg(test)]
#[path = "retranscribe_tests.rs"]
mod tests;
