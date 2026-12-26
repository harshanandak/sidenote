use super::super::meeting_router::inputs::Snapshot;
use super::super::notes::external_baselines;
use super::*;
use crate::core::speakers::{self, SpeakerNames};
use serde_json::Value;

const TRANSCRIPT_MAX: u64 = super::super::live::ROLLING_MAX_BYTES;
pub(super) use external_baselines::FILE as PART_BASELINES;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotesIntent {
    Automatic,
    Manual,
}
#[derive(Debug)]
pub enum EndedNotes<A> {
    Refused,
    Waiting(io::Error),
    Prepared(Option<io::Error>),
    Admitted(A),
}
/// A final part that notes were made without.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeftOut {
    pub id: String,
    /// The reason the recorder saved, or None when it saved none.
    pub reason: Option<String>,
}
#[derive(Debug)]
pub struct PreparedNotes {
    pub folder: PathBuf,
    pub left_out: Vec<LeftOut>,
}
/// Why notes cannot be made yet or at all. Carried inside an `io::Error`; read it with [`NotesBlocked::of`].
#[derive(Debug)]
pub enum NotesBlocked {
    /// A part is still being recorded or transcribed.
    Waiting,
    /// Every part is final and none can be used.
    Unusable(Vec<LeftOut>),
}
impl NotesBlocked {
    pub fn of(error: &io::Error) -> Option<&Self> {
        error.get_ref()?.downcast_ref()
    }
}
impl std::fmt::Display for NotesBlocked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Waiting => "Wait for the recorder to finish the transcript",
            Self::Unusable(_) => "No part of the recording can be used",
        })
    }
}
impl std::error::Error for NotesBlocked {}
const REASON_MAX: usize = 200;
fn saved_reason(manifest: &Value) -> Option<String> {
    let reason = manifest["error"]
        .as_str()?
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    (!reason.is_empty()).then(|| reason.chars().take(REASON_MAX).collect())
}
#[cfg(test)]
type LegacyClassificationHook = Box<dyn FnOnce(&Path, &Path)>;

#[cfg(test)]
thread_local! {
    pub(super) static BEFORE_PREPARE_LOCK: std::cell::Cell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::Cell::new(None) };
    pub(super) static FAIL_PREPARE_COMMIT: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
    pub(super) static FAIL_BACKFILL_AFTER_PUBLISH: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
    pub(super) static AFTER_LEGACY_CLASSIFICATION: std::cell::Cell<Option<LegacyClassificationHook>> =
        const { std::cell::Cell::new(None) };
}

fn remove_new_sidecar(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn backfill_baselines(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let result = store_io::atomic_write_checked(path, bytes, |_stage| {
        #[cfg(test)]
        if _stage == store_io::WriteStage::Published && FAIL_BACKFILL_AFTER_PUBLISH.replace(false) {
            assert!(path.is_file());
            return Err(io::Error::other("Synthetic backfill publication failure"));
        }
        Ok(())
    });
    if result.is_err() {
        remove_new_sidecar(path)?;
    }
    result
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PartPolicy {
    Complete,
    LeaveOut,
    QueuedReprepare,
    Retranscribed,
}

impl Meeting {
    fn same_parts(&self, other: &Self) -> bool {
        self.parts
            .iter()
            .map(|p| &p.id)
            .eq(other.parts.iter().map(|p| &p.id))
    }
    /// The callback may admit work durably. Wake the worker after this method returns.
    pub fn admit_ended_notes<A>(
        &self,
        root: &Path,
        hex: &Path,
        intent: NotesIntent,
        admit: impl FnOnce(NotesIntent, &Path, &str) -> io::Result<Option<A>>,
    ) -> io::Result<EndedNotes<A>> {
        if !self.ended_in_hex() {
            return Ok(EndedNotes::Refused);
        }
        let _claim = match self.claim(root) {
            Ok(claim) => claim,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(EndedNotes::Refused);
            }
            Err(error) => return Err(record_busy(error)),
        };
        let record = path(root, &self.id)?;
        #[cfg(test)]
        if let Some(hook) = BEFORE_PREPARE_LOCK.take() {
            hook();
        }
        let _lock =
            crate::core::meeting_delete::MeetingClaim::try_lock(&record.with_extension("lock"))
                .map_err(record_busy)?;
        let Some(mut saved) = read_locked(&record, &self.id)?
            .filter(|saved| saved.ended_in_hex() && saved.same_parts(self))
        else {
            return Ok(EndedNotes::Refused);
        };
        if let Err(error) = saved.prepare_locked(root, hex, &record, PartPolicy::Complete) {
            return Ok(EndedNotes::Waiting(error));
        }
        Ok(match admit(intent, &inputs(root), &saved.id) {
            Ok(Some(admission)) => EndedNotes::Admitted(admission),
            Ok(None) => EndedNotes::Prepared(None),
            Err(error) => EndedNotes::Prepared(Some(error)),
        })
    }
    /// Snapshot all finished parts, retaining the previous notes until replacement succeeds.
    pub fn prepare_notes(&mut self, root: &Path, hex: &Path) -> io::Result<PathBuf> {
        self.prepare_notes_leaving_out(root, hex, false)
            .map(|prepared| prepared.folder)
    }
    /// As `prepare_notes`, but notes skip parts that failed or were interrupted, and say which.
    pub fn prepare_notes_leaving_out(
        &mut self,
        root: &Path,
        hex: &Path,
        leave_out: bool,
    ) -> io::Result<PreparedNotes> {
        self.prepare_with_policy(
            root,
            hex,
            if leave_out {
                PartPolicy::LeaveOut
            } else {
                PartPolicy::Complete
            },
            None,
        )
    }
    pub(crate) fn prepare_retranscribed(&mut self, root: &Path, hex: &Path) -> io::Result<()> {
        self.prepare_with_policy(root, hex, PartPolicy::Retranscribed, None)
            .map(drop)
    }
    pub(crate) fn prepare_retranscribed_locked(
        &mut self,
        root: &Path,
        hex: &Path,
        labels_lock: &store_io::LockGuard,
    ) -> io::Result<()> {
        self.prepare_with_policy(root, hex, PartPolicy::Retranscribed, Some(labels_lock))
            .map(drop)
    }
    /// Rebuild missing or mismatched prepared inputs for a queued job owned by the notes worker.
    pub(crate) fn reprepare_for_queued_job(
        &mut self,
        root: &Path,
        hex: &Path,
        allow: impl FnOnce() -> io::Result<bool>,
        commit: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<bool> {
        let _claim = self.claim(root).map_err(record_busy)?;
        let record = path(root, &self.id)?;
        let _lock = crate::core::meeting_delete::MeetingClaim::lock(&record.with_extension("lock"))
            .map_err(record_busy)?;
        let mut saved = read_locked(&record, &self.id)?.ok_or(io::ErrorKind::NotFound)?;
        if !saved.same_parts(self)
            || saved.ended_in_hex()
            || saved.phase != Phase::Ended
            || saved.pending_start_ms.is_some()
            || (saved.requested_parts != 0 && saved.requested_parts != saved.parts.len())
        {
            return Err(store_io::invalid("The saved recording changed"));
        }
        let _job =
            super::super::notes::queue::try_job_claim(root, &self.id).map_err(record_busy)?;
        if !allow()? {
            return Ok(false);
        }
        let folder = saved.prepare_inner(
            root,
            hex,
            &record,
            PartPolicy::QueuedReprepare,
            &mut Vec::new(),
            None,
        )?;
        commit(&folder)?;
        *self = saved;
        Ok(true)
    }
    fn prepare_with_policy(
        &mut self,
        root: &Path,
        hex: &Path,
        policy: PartPolicy,
        labels_lock: Option<&store_io::LockGuard>,
    ) -> io::Result<PreparedNotes> {
        let _claim = self.claim(root)?;
        let record = path(root, &self.id)?;
        let _lock =
            crate::core::meeting_delete::MeetingClaim::lock(&record.with_extension("lock"))?;
        let mut saved = read_locked(&record, &self.id)?.ok_or(io::ErrorKind::NotFound)?;
        if !saved.same_parts(self) {
            return Err(store_io::invalid("The saved recording changed"));
        }
        if saved.terminal_reason.is_none() && self.terminal_reason.is_none() {
            return self.prepare_locked(root, hex, &record, policy, labels_lock);
        }
        if !saved.ended_in_hex() || !self.ended_in_hex() {
            return Err(store_io::invalid("The saved recording changed"));
        }
        let prepared = saved.prepare_locked(root, hex, &record, policy, labels_lock)?;
        *self = saved;
        Ok(prepared)
    }
    fn prepare_locked(
        &mut self,
        root: &Path,
        hex: &Path,
        record: &Path,
        policy: PartPolicy,
        labels_lock: Option<&store_io::LockGuard>,
    ) -> io::Result<PreparedNotes> {
        let mut left_out = Vec::new();
        let folder = self.prepare_inner(root, hex, record, policy, &mut left_out, labels_lock)?;
        Ok(PreparedNotes { folder, left_out })
    }
    fn prepare_inner(
        &mut self,
        root: &Path,
        hex: &Path,
        record: &Path,
        policy: PartPolicy,
        left_out: &mut Vec<LeftOut>,
        labels_lock: Option<&store_io::LockGuard>,
    ) -> io::Result<PathBuf> {
        if self.parts.is_empty() {
            return Err(store_io::invalid("No recording part yet"));
        }
        let external = self.ended_in_hex();
        let reuse = external && self.requested_parts == self.parts.len();
        let claimed_queued = policy == PartPolicy::QueuedReprepare;
        let _job = (!claimed_queued && external && !reuse)
            .then(|| super::super::notes::queue::try_job_claim(root, &self.id).map_err(record_busy))
            .transpose()?;
        if !claimed_queued && !reuse && super::super::notes::queue::active(root, &self.id)? {
            return Err(io::Error::new(io::ErrorKind::WouldBlock, "notes_busy"));
        }
        let folder = inputs(root).join(&self.id);
        if external {
            match std::fs::symlink_metadata(folder.join("hex-original/transcript.ndjson")) {
                Ok(_) => return Err(store_io::invalid("Unexpected transcript override")),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        let verified = if reuse {
            super::super::notes::queue::verified_ended_capture(root, &folder, self)
        } else {
            Ok(None)
        };
        #[cfg(test)]
        if matches!(verified, Ok(None))
            && let Some(hook) = AFTER_LEGACY_CLASSIFICATION.take()
        {
            hook(&folder, hex);
        }
        let mut manifests = Vec::with_capacity(self.parts.len());
        for part in &self.parts {
            let mut manifest = serde_json::from_slice::<Value>(&Snapshot::read_file(
                &hex.join(&part.id).join("manifest.json"),
                1024 * 1024,
            )?)?;
            if let Some(duration) = super::super::meetings::interrupted_audio_ms(&manifest) {
                manifest["duration_ms"] = duration.into();
            }
            manifests.push(manifest);
        }
        let leave_out = matches!(policy, PartPolicy::LeaveOut | PartPolicy::QueuedReprepare);
        let interrupted = !external
            && manifests.len() == 1
            && manifests[0]["status"] == "interrupted"
            && (leave_out || policy == PartPolicy::Retranscribed);
        let mut saved_text = if interrupted && leave_out {
            super::super::notes::queue::notes_input(
                &hex.join(&self.parts[0].id),
                &manifests[0],
                true,
            )?
        } else {
            None
        };
        let mut usable = Vec::with_capacity(manifests.len());
        for (part, manifest) in self.parts.iter().zip(&manifests) {
            let ok = match manifest["status"].as_str() {
                Some("complete") => true,
                Some("interrupted") if interrupted || policy == PartPolicy::Retranscribed => true,
                Some("failed" | "interrupted") if leave_out => false,
                _ => {
                    return Err(if leave_out {
                        io::Error::new(io::ErrorKind::InvalidData, NotesBlocked::Waiting)
                    } else {
                        store_io::invalid("Wait for the recorder to finish the transcript")
                    });
                }
            };
            if !ok {
                left_out.push(LeftOut {
                    id: part.id.clone(),
                    reason: saved_reason(manifest),
                });
            }
            usable.push(ok);
        }
        if left_out.len() == self.parts.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                NotesBlocked::Unusable(std::mem::take(left_out)),
            ));
        }
        let mut transcript = String::new();
        let mut baselines = Vec::new();
        let mut offset = 0u64;
        for ((part, manifest), usable) in self.parts.iter_mut().zip(&manifests).zip(usable) {
            let input = hex.join(&part.id);
            if !usable {
                if external {
                    baselines.extend_from_slice(&0u64.to_le_bytes());
                }
                if let Some(duration) = manifest["duration_ms"].as_f64().filter(|d| *d >= 0.0) {
                    part.duration_ms = duration as u64;
                }
                offset = offset.saturating_add(part.duration_ms);
                continue;
            }
            if let Some(duration) = manifest["duration_ms"].as_f64().filter(|d| *d >= 0.0) {
                part.duration_ms = duration as u64;
            } else if external {
                return Err(store_io::invalid("Invalid final recording duration"));
            }
            let raw = match saved_text.take() {
                Some(bytes) => bytes,
                None => match Snapshot::read_file(&input.join("transcript.ndjson"), TRANSCRIPT_MAX)
                {
                    Err(e) if interrupted && e.kind() == io::ErrorKind::NotFound => Vec::new(),
                    read => read?,
                },
            };
            if external {
                let preferred =
                    super::super::notes::capture_transcript_override(&input, TRANSCRIPT_MAX)?;
                let baseline = preferred.as_deref().unwrap_or(&raw);
                let len = (baseline.len() as u64).to_le_bytes();
                if (baselines.len() + len.len() + baseline.len()) as u64
                    > external_baselines::MAX_BYTES
                {
                    return Err(store_io::invalid("Meeting part baselines are too large"));
                }
                baselines.extend_from_slice(&len);
                baselines.extend_from_slice(baseline);
            }
            let raw = std::str::from_utf8(&raw).map_err(|_| store_io::invalid("Invalid text"))?;
            for line in raw.lines().filter(|l| !l.trim().is_empty()) {
                if external && !super::super::notes::valid_external_row(line) {
                    return Err(store_io::invalid("Invalid final transcript row"));
                }
                let mut row: Value = serde_json::from_str(line)?;
                for field in ["start_ms", "end_ms"] {
                    if let Some(ms) = row[field].as_f64() {
                        row[field] = (ms + offset as f64).into();
                    }
                }
                transcript.push_str(&serde_json::to_string(&row)?);
                transcript.push('\n');
                if transcript.len() as u64 > TRANSCRIPT_MAX {
                    return Err(store_io::invalid("Meeting transcript is too large"));
                }
            }
            offset = offset.saturating_add(part.duration_ms);
        }
        if external {
            external_baselines::frames(&baselines, self.parts.len())?;
        }
        use super::super::notes::queue;
        let verified = match verified {
            Err(error) if queue::binding_mismatch(&error) => {
                let _job = queue::try_job_claim(root, &self.id).map_err(record_busy)?;
                queue::verified_ended_capture(root, &folder, self)?
            }
            result => result?,
        };
        let mut manifest = serde_json::json!({"schema_version":1,"status":"complete",
            "created_at_ms":self.parts[0].started_ms,"duration_ms":self.elapsed_ms(),
            "ended_at_ms": self.parts.last().map(|p| p.started_ms.saturating_add(p.duration_ms as i64))});
        if interrupted {
            manifest["status"] = "interrupted".into();
        }
        if !left_out.is_empty() {
            manifest["left_out_parts"] = left_out.iter().map(|part| part.id.as_str()).collect();
        }
        let snapshot = external_baselines::PreparedSnapshot::new(&folder);
        if reuse {
            let saved: Value = match &verified {
                Some(capture) => serde_json::from_slice(&capture.manifest)?,
                None => serde_json::from_slice(&snapshot.manifest()?)?,
            };
            manifest["notes_requested_at_ms"] = saved["notes_requested_at_ms"].clone();
            let parts: Vec<Part> = serde_json::from_slice(&snapshot.parts()?)?;
            let raw = snapshot.transcript()?;
            if !manifest["notes_requested_at_ms"].is_i64()
                || saved != manifest
                || parts != self.parts
                || raw != transcript.as_bytes()
            {
                return Err(store_io::invalid("Prepared recording input changed"));
            }
            let english = folder.join("english-transcript.md");
            let english = Snapshot::read_file(&english, file_reads::STORE_MAX)?;
            std::str::from_utf8(&english)
                .map_err(|_| store_io::invalid("Invalid prepared transcript"))?;
            if let Some(capture) = &verified
                && snapshot.manifest()? != capture.manifest
            {
                return Err(store_io::invalid("Admitted recording input changed"));
            }
            let path = folder.join(PART_BASELINES);
            let saved_baselines = match verified {
                Some(capture) => Some(capture.baselines),
                None => snapshot.baselines()?,
            };
            match saved_baselines {
                Some(saved) if saved == baselines => {}
                Some(saved) => {
                    external_baselines::frames(&saved, self.parts.len())?;
                    return Err(store_io::invalid("Prepared recording input changed"));
                }
                // Backfill a missing legacy capture only after the prepared inputs match.
                None => {
                    let _job = queue::try_job_claim(root, &self.id).map_err(record_busy)?;
                    if queue::verified_ended_capture(root, &folder, self)?.is_some() {
                        return Err(store_io::invalid("Input was admitted during preparation"));
                    }
                    backfill_baselines(&path, &baselines)?;
                }
            }
            return Ok(folder);
        }
        manifest["notes_requested_at_ms"] = chrono::Utc::now().timestamp_millis().into();
        if !external {
            self.publish_prepared_with_lock(
                root,
                hex,
                &folder,
                &manifest,
                &transcript,
                record,
                labels_lock,
            )?;
            return Ok(folder);
        }
        let sidecar = folder.join(PART_BASELINES);
        let previous = snapshot.baselines()?;
        let result = store_io::atomic_write(&sidecar, &baselines).and_then(|()| {
            self.publish_prepared_with_lock(
                root,
                hex,
                &folder,
                &manifest,
                &transcript,
                record,
                labels_lock,
            )
        });
        if result.is_err() {
            if let Some(previous) = previous {
                store_io::atomic_write(&sidecar, &previous)?;
            } else {
                remove_new_sidecar(&sidecar)?;
            }
        }
        result?;
        Ok(folder)
    }

    #[cfg(test)]
    fn publish_prepared(
        &mut self,
        root: &Path,
        folder: &Path,
        manifest: &Value,
        transcript: &str,
        record: &Path,
    ) -> io::Result<()> {
        self.publish_prepared_with_lock(root, root, folder, manifest, transcript, record, None)
    }

    #[allow(clippy::too_many_arguments)]
    fn publish_prepared_with_lock(
        &mut self,
        root: &Path,
        hex: &Path,
        folder: &Path,
        manifest: &Value,
        transcript: &str,
        record: &Path,
        labels_lock: Option<&store_io::LockGuard>,
    ) -> io::Result<()> {
        let id = self.id.clone();
        let part_count = self.parts.len();
        let rendered = super::super::notes::render_joined_transcript(transcript);
        let write_files = || {
            store_io::atomic_write(&folder.join("transcript.ndjson"), transcript.as_bytes())?;
            store_io::write(&folder.join("manifest.json"), manifest)?;
            store_io::write(&folder.join("sidenote-parts.json"), &self.parts)?;
            store_io::atomic_write(&folder.join("english-transcript.md"), rendered.as_bytes())?;
            #[cfg(test)]
            if FAIL_PREPARE_COMMIT.replace(false) {
                return Err(io::Error::other("Synthetic preparation commit failure"));
            }
            self.phase = Phase::Ended;
            self.requested_parts = self.parts.len();
            self.save_record_locked(record, None)?;
            Ok(())
        };
        match labels_lock {
            Some(guard) => {
                crate::core::speaker_labels::guard_first_join_locked(guard, folder, part_count)?;
                write_files()
            }
            None => crate::core::speaker_labels::write_joined(
                (root, hex),
                &id,
                folder,
                part_count,
                rendered.as_bytes(),
                write_files,
            ),
        }
    }
    pub fn prepared_text(&self, hex: &Path, raw: String) -> String {
        if !raw.contains("] s") {
            return raw;
        }
        let mut end = 0u64;
        let tables: Vec<_> = self
            .parts
            .iter()
            .map(|part| {
                end = end.saturating_add(part.duration_ms);
                let manifest = speakers::manifest(&hex.join(&part.id)).unwrap_or_default();
                let only = self.parts.len() == 1;
                (end, SpeakerNames::from_part(&manifest, false, only))
            })
            .collect();
        speakers::render_saved(raw, |time, id| {
            let start = super::super::meetings::milliseconds(time)?;
            tables
                .get(tables.partition_point(|(end, _)| *end <= start))?
                .1
                .lookup(id)
        })
    }
    pub fn view_text(&self, hex: &Path) -> io::Result<String> {
        let manifests: Vec<_> = self
            .parts
            .iter()
            .map(|part| speakers::manifest(&hex.join(&part.id)).unwrap_or_default())
            .collect();
        self.view_text_with_manifests(hex, &manifests)
    }
    pub fn view_text_with_manifests(&self, hex: &Path, manifests: &[Value]) -> io::Result<String> {
        let mut out = String::new();
        let mut offset = 0u64;
        for (i, part) in self.parts.iter().enumerate() {
            let text = part_text(
                &hex.join(&part.id),
                self.phase == Phase::Recording && i + 1 == self.parts.len(),
                manifests.get(i).unwrap_or(&Value::Null),
                self.parts.len() == 1,
            )?;
            out.push_str(&super::super::notes::shift_transcript(&text, offset)?);
            offset = offset.saturating_add(part.duration_ms);
            if out.len() as u64 > super::super::live::ROLLING_MAX_BYTES {
                return Err(store_io::invalid("Meeting transcript is too large"));
            }
        }
        Ok(out)
    }
    pub fn live_lines(&self, hex: &Path, manifests: &[Value]) -> Vec<super::super::live::LiveLine> {
        self.live_transcript(hex, manifests).0
    }

    pub fn live_transcript(
        &self,
        hex: &Path,
        manifests: &[Value],
    ) -> (Vec<super::super::live::LiveLine>, io::Result<String>) {
        let mut saved = Ok(String::new());
        let mut out = Vec::new();
        let mut offset = 0u64;
        for (i, part) in self.parts.iter().enumerate() {
            if i > 0 {
                out.push(super::super::live::LiveLine {
                    seconds: offset / 1000,
                    subsec_ms: None,
                    you: false,
                    speaker: None,
                    text: "Recording resumed".into(),
                });
            }
            let text = part_text(
                &hex.join(&part.id),
                self.phase == Phase::Recording && i + 1 == self.parts.len(),
                manifests.get(i).unwrap_or(&Value::Null),
                self.parts.len() == 1,
            );
            if let Ok(text) = text.as_ref() {
                out.extend(
                    super::super::meetings::parse_transcript_with_ms(text)
                        .into_iter()
                        .map(|(line, subsec_ms)| super::super::live::LiveLine {
                            seconds: line.seconds.unwrap_or(0).saturating_add(offset / 1000),
                            subsec_ms,
                            you: line.who.eq_ignore_ascii_case("You"),
                            speaker: (!matches!(line.who.as_str(), "You" | "Them"))
                                .then_some(line.who),
                            text: line.text,
                        }),
                );
            }
            saved = saved.and_then(|mut raw| {
                raw.push_str(&super::super::notes::shift_transcript(&text?, offset)?);
                if raw.len() as u64 > super::super::live::ROLLING_MAX_BYTES {
                    return Err(store_io::invalid("Meeting transcript is too large"));
                }
                Ok(raw)
            });
            offset = offset.saturating_add(part.duration_ms);
        }
        (out, saved)
    }
}
fn part_text(folder: &Path, active: bool, manifest: &Value, only: bool) -> io::Result<String> {
    const ROLLING: &str = "transcript.rolling.ndjson";
    let read = |name: &str| {
        let (path, cap) = (folder.join(name), super::super::live::ROLLING_MAX_BYTES);
        let text = if name == ROLLING {
            file_reads::text_live(&path, cap)
        } else {
            file_reads::text(&path, cap)
        };
        match text {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
            text => text,
        }
    };
    if !active {
        let english = read("english-transcript.md")?;
        if !english.trim().is_empty() {
            return Ok(SpeakerNames::from_part(manifest, false, only).render_saved(english));
        }
    }
    let files = ["transcript.ndjson", ROLLING];
    let mut rolling = active;
    let mut raw = read(files[usize::from(rolling)])?;
    if raw.trim().is_empty() {
        rolling = !rolling;
        raw = read(files[usize::from(rolling)])?;
    }
    let raw = super::super::notes::render_joined_transcript(&raw);
    Ok(SpeakerNames::from_part(manifest, rolling, only).render_saved(raw))
}

#[test]
fn paused_part_keeps_transcribing_names_only_for_rolling_rows() {
    let folder = tempfile::tempdir().unwrap();
    let manifest = serde_json::json!({
        "status": "transcribing",
        "speakers": [{"id": "s1", "name": "Alice", "from": "call_app"}]
    });
    let row = r#"{"source":"system","speaker":"s1","start_ms":0,"end_ms":800,"text":"Hello"}"#;
    let speaker = || {
        let text = part_text(folder.path(), false, &manifest, true).unwrap();
        crate::core::parse_transcript(&text).remove(0).who
    };
    std::fs::write(folder.path().join("transcript.rolling.ndjson"), row).unwrap();
    assert_eq!(speaker(), "Alice");
    std::fs::write(folder.path().join("transcript.ndjson"), row).unwrap();
    assert_eq!(speaker(), "Them");
}

#[test]
fn live_transcript_keeps_subsec_ms_from_ndjson_only() {
    let hex = tempfile::tempdir().unwrap();
    let part_id = "1800000000000-1";
    let folder = hex.path().join(part_id);
    std::fs::create_dir_all(&folder).unwrap();
    let meeting = Meeting {
        id: part_id.into(),
        phase: Phase::Paused,
        parts: vec![Part {
            id: part_id.into(),
            started_ms: 1_800_000_000_000,
            duration_ms: 5_000,
        }],
        ..Default::default()
    };
    std::fs::write(
        folder.join("transcript.rolling.ndjson"),
        "{\"source\":\"microphone\",\"start_ms\":3100,\"text\":\"First\"}\n\
         {\"source\":\"microphone\",\"start_ms\":3800,\"text\":\"Second\"}\n",
    )
    .unwrap();
    let times = |m: &Meeting| -> Vec<(u64, Option<u16>)> {
        m.live_lines(hex.path(), &[])
            .into_iter()
            .map(|line| (line.seconds, line.subsec_ms))
            .collect()
    };
    assert_eq!(times(&meeting), [(3, Some(100)), (3, Some(800))]);
    std::fs::write(
        folder.join("english-transcript.md"),
        "[00:00:03] You (en): First\n[00:00:03] You (en): Second\n",
    )
    .unwrap();
    assert_eq!(times(&meeting), [(3, None), (3, None)]);
}

#[test]
fn publish_prepared_stops_when_first_join_guard_fails() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let id = "100-1";
    let folder = inputs(root).join(id);
    std::fs::create_dir_all(&folder).unwrap();
    let record = path(root, id).unwrap();
    std::fs::create_dir_all(record.parent().unwrap()).unwrap();
    let mut meeting = Meeting {
        id: id.into(),
        phase: Phase::Paused,
        parts: vec![
            Part {
                id: id.into(),
                started_ms: 100,
                duration_ms: 2_000,
            },
            Part {
                id: "200-2".into(),
                started_ms: 2_100,
                duration_ms: 2_000,
            },
        ],
        ..Default::default()
    };
    store_io::write(&record, &meeting).unwrap();
    let before_record = std::fs::read(&record).unwrap();
    let old_labels = br#"{"schema":99,"names":{},"lines":{}}"#;
    let old_files = [
        ("transcript.ndjson", &b"old-ndjson\n"[..]),
        ("manifest.json", &b"{\"old\":true}"[..]),
        ("sidenote-parts.json", &b"[]"[..]),
        ("english-transcript.md", &b"old-english\n"[..]),
        (crate::core::speaker_labels::FILE, &old_labels[..]),
    ];
    for (name, bytes) in old_files {
        std::fs::write(folder.join(name), bytes).unwrap();
    }
    let manifest = serde_json::json!({"schema_version": 1, "status": "complete"});
    let err = meeting
        .publish_prepared(
            root,
            &folder,
            &manifest,
            "{\"start_ms\":0,\"end_ms\":1000,\"text\":\"New\",\"source\":\"system\"}\n",
            &record,
        )
        .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::Unsupported);
    for (name, bytes) in old_files {
        assert_eq!(std::fs::read(folder.join(name)).unwrap(), bytes, "{name}");
    }
    assert_eq!(std::fs::read(&record).unwrap(), before_record);
    assert_eq!(meeting.phase, Phase::Paused);
    assert_eq!(meeting.requested_parts, 0);
}
