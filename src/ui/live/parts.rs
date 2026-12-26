use super::*;
use crate::ui::Event;
use rune::Tx;
use sidenote::core::{
    self,
    meeting_completion::{self, NotesIntent, Record},
    meeting_parts::{self, Draft, Meeting, PendingStartRecovery, Phase as SavedPhase},
};

#[cfg(test)]
type RetireRoot = Box<dyn FnOnce() -> PathBuf + Send>;

#[cfg(test)]
thread_local! {
    pub(super) static RETIRE_ROOT: std::cell::Cell<Option<RetireRoot>> =
        const { std::cell::Cell::new(None) };
}

#[derive(Default)]
pub(super) struct ProgressWriter {
    worker: Option<(mpsc::Sender<Work>, thread::JoinHandle<()>)>,
}

impl ProgressWriter {
    fn duration(&mut self, root: &Path, meeting: &Meeting, id: &str, elapsed: u64) {
        let mut meeting = meeting.clone();
        let root = root.to_owned();
        let part = id.to_owned();
        self.submit(Box::new(move || {
            let _ = meeting.save_progress(&root, false, Some((&part, elapsed)));
        }));
    }

    fn submit(&mut self, save: Work) {
        if self.worker.is_none() {
            let (tx, rx) = mpsc::channel::<Work>();
            if let Ok(handle) = thread::Builder::new()
                .name("meeting-progress".into())
                .spawn(move || {
                    for write in rx {
                        write();
                    }
                })
            {
                self.worker = Some((tx, handle));
            }
        }
        if let Some((tx, _)) = &self.worker {
            if let Err(err) = tx.send(save) {
                self.finish();
                (err.0)();
            }
        } else {
            save();
        }
    }

    fn finish(&mut self) {
        if let Some((tx, handle)) = self.worker.take() {
            drop(tx);
            let _ = handle.join();
        }
    }
}

impl Drop for ProgressWriter {
    fn drop(&mut self) {
        self.finish();
    }
}

impl State {
    pub(in crate::ui) fn finish_progress(&mut self) {
        if let Some(live) = &mut self.live {
            live.progress.finish();
        }
    }
}

const NOTES_FAILURE_RECHECK: Duration = Duration::from_millis(250);
const RECOVERY_SAVE_ERROR: &str = "Could not restore the recording.";
pub(in crate::ui) const PART_FINISHING_WAIT: &str =
    "Wait for the recorder to finish the stopped part.";
const WAIT_FOR_PARTS: &str =
    "Wait for the recorder to finish all parts, then Generate notes again.";

fn cleanup_empty(
    root: &Path,
    id: &str,
    cleanup_failed: &mut bool,
    retry: &mut bool,
) -> Option<Meeting> {
    match meeting_parts::restore_empty(root, id) {
        Ok(fresh) => fresh,
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
            *retry = true;
            None
        }
        Err(_) => {
            *cleanup_failed = true;
            None
        }
    }
}

struct RestoreCandidates {
    meetings: Vec<Meeting>,
    cleanup_failed: bool,
    retry: bool,
    damaged: bool,
}

fn restore_candidates(root: &Path) -> std::io::Result<RestoreCandidates> {
    let skipped = meeting_parts::restore_skips(root);
    let mut candidates = Vec::new();
    let mut cleanup_failed = false;
    let mut retry = false;
    let (saved, damaged) = meeting_parts::list_undamaged(root)?;
    for m in saved
        .into_iter()
        .filter(|m| m.phase != SavedPhase::Ended || m.pending_start_ms.is_some())
    {
        if skipped.contains(&m.id) {
            continue;
        }
        if !m.is_empty() {
            candidates.push(m);
            continue;
        }
        if let Some(fresh) = cleanup_empty(root, &m.id, &mut cleanup_failed, &mut retry) {
            candidates.push(fresh);
        }
    }
    Ok(RestoreCandidates {
        meetings: candidates,
        cleanup_failed,
        retry,
        damaged,
    })
}

fn set_wall_start(live: &mut Live, m: &Meeting) {
    if let Some(at) = m.start_ms().and_then(DateTime::from_timestamp_millis) {
        live.wall_start = at.with_timezone(&Local);
        live.exact = m
            .parts
            .first()
            .is_some_and(|p| DateTime::from_timestamp_millis(p.started_ms).is_some());
    }
}

fn first_part_start(m: &Meeting) -> Option<DateTime<Local>> {
    m.parts
        .first()
        .and_then(|p| DateTime::from_timestamp_millis(p.started_ms))
        .map(|at| at.with_timezone(&Local))
}

fn load_joined_notes(live: &mut Live, editor: &mut TextEdit, saved: String) {
    if editor.text.is_empty() {
        *editor = TextEdit::new(&saved);
    } else if !saved.is_empty() && editor.text != saved {
        *editor = TextEdit::new(format!("{saved}\n\n{}", editor.text));
    }
    live.saved = saved;
    live.seen.clone_from(&editor.text);
    live.notes_loaded = true;
}

fn recovery_sample_step(
    prev_id: &str,
    prev_audio: [Option<feed_io::RecoveryAudioSample>; 2],
    cooling: bool,
    part: &str,
    audio: [Option<feed_io::RecoveryAudioSample>; 2],
) -> (bool, bool) {
    if prev_id != part {
        return (false, false);
    }
    let mut reset = false;
    let mut growing = false;
    for (before, after) in prev_audio.into_iter().zip(audio) {
        match (before, after) {
            (Some(before), Some(after)) if before.id != after.id || after.len < before.len => {
                reset = true;
            }
            (Some(before), Some(after)) if after.len > before.len => {
                growing = true;
            }
            (Some(_), None) => {
                reset = true;
            }
            _ => {}
        }
    }
    if reset {
        return (false, true);
    }
    (!cooling && growing, false)
}

#[derive(Default)]
pub(super) struct TranscriptWork {
    running: Option<mpsc::Receiver<TranscriptResult>>,
    pending: Option<TranscriptRequest>,
    previous: Option<(u64, Arc<Vec<LiveLine>>)>,
    #[cfg(test)]
    before_read: Option<Work>,
}

struct TranscriptRequest {
    recording: u64,
    phase: Phase,
    recovering: bool,
    meeting: Meeting,
    hex: PathBuf,
    manifests: Vec<serde_json::Value>,
}

impl TranscriptRequest {
    fn current(&self, live: &Live) -> bool {
        live.recording_id == self.recording
            && live.phase == self.phase
            && live.recovering_part == self.recovering
            && !live.pause_save_pending
            && !live.start_failed
            && live.session.as_ref().is_some_and(|m| {
                m.id == self.meeting.id
                    && m.phase == self.meeting.phase
                    && m.pending_start_ms == self.meeting.pending_start_ms
                    && m.pending_start_id == self.meeting.pending_start_id
                    && same_layout(&m.parts, &self.meeting.parts)
            })
    }
}

/// The last part's length grows while it records and moves no line, so it is not compared.
fn same_layout(now: &[meeting_parts::Part], then: &[meeting_parts::Part]) -> bool {
    let earlier = now.len().saturating_sub(1);
    now.len() == then.len()
        && now[..earlier] == then[..earlier]
        && now.last().map(|p| (&p.id, p.started_ms)) == then.last().map(|p| (&p.id, p.started_ms))
}

struct TranscriptResult {
    request: TranscriptRequest,
    version: u64,
    baseline: Option<Arc<[core::Line]>>,
    lines: Option<(Vec<LiveLine>, Arc<Vec<LiveLine>>)>,
    saved: Option<(String, Arc<[core::Line]>)>,
}

impl State {
    fn start_transcript(&mut self) {
        let Some(live) = &mut self.live else {
            return;
        };
        if live.transcript_work.running.is_some() {
            return;
        }
        let Some(request) = live.transcript_work.pending.take() else {
            return;
        };
        if !request.current(live) {
            return;
        }
        let baseline = self
            .meetings
            .iter()
            .find(|m| m.id == request.meeting.id)
            .map(|m| m.lines.clone());
        let (version, empty) = {
            let feed = live.feed.lock().unwrap_or_else(|e| e.into_inner());
            (feed.version, feed.lines.is_empty())
        };
        let work = &mut live.transcript_work;
        let previous = work.previous.clone().filter(|(v, _)| *v == version);
        let wake = self.waker.clone();
        let (tx, rx) = mpsc::channel();
        #[cfg(test)]
        let before_read = work.before_read.take();
        let started = thread::Builder::new()
            .name("meeting-transcript".into())
            .spawn(move || {
                #[cfg(test)]
                if let Some(block) = before_read {
                    block();
                }
                let (lines, raw) = request
                    .meeting
                    .live_transcript(&request.hex, &request.manifests);
                let same = previous
                    .as_ref()
                    .map_or(empty && lines.is_empty(), |(_, old)| **old == lines);
                let lines = (!same).then(|| (lines.clone(), Arc::new(lines)));
                let saved = raw.ok().map(|text| {
                    let parsed = core::parse_transcript(&text);
                    (text, parsed.into())
                });
                let _ = tx.send(TranscriptResult {
                    request,
                    version,
                    baseline,
                    lines,
                    saved,
                });
                if let Some(wake) = wake {
                    wake();
                }
            });
        if started.is_ok() {
            work.running = Some(rx);
        }
    }

    pub(super) fn poll_transcript(&mut self, wait: bool) -> bool {
        let stopping = self.hex_stop_pending();
        let Some(live) = &mut self.live else {
            return false;
        };
        let Some(rx) = &live.transcript_work.running else {
            return false;
        };
        let result = if wait {
            rx.recv().ok()
        } else {
            match rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => return false,
                result => result.ok(),
            }
        };
        live.transcript_work.running = None;
        let mut changed = false;
        if let Some(result) = result
            && !stopping
            && result.request.current(live)
        {
            let saved = self
                .meetings
                .iter_mut()
                .find(|m| m.id == result.request.meeting.id);
            let current = match (&result.baseline, &saved) {
                (Some(old), Some(m)) => Arc::ptr_eq(old, &m.lines),
                (None, None) => true,
                _ => false,
            };
            let mut feed = live.feed.lock().unwrap_or_else(|e| e.into_inner());
            if current && feed.version == result.version {
                let retired = result.lines.map(|(lines, previous)| {
                    feed.version += 1;
                    let version = feed.version;
                    changed = true;
                    (std::mem::replace(&mut feed.lines, lines), version, previous)
                });
                drop(feed);
                if let Some((_, version, previous)) = retired {
                    live.transcript_work.previous = Some((version, previous));
                }
                if let (Some(saved), Some((text, lines))) = (saved, result.saved)
                    && saved.transcript_raw != text
                {
                    saved.transcript_raw = text;
                    saved.lines = lines;
                    self.list_rev += 1;
                    changed = true;
                }
            }
        }
        self.start_transcript();
        changed
    }
}

impl State {
    pub(super) fn hex_starts_next_live(&self, meeting: Option<&Meeting>) -> bool {
        if !self.hex_fresh_recording()
            || !self.hex_can_adopt_live()
            || meeting.is_some_and(|m| m.pending_start_ms.is_some())
        {
            return false;
        }
        let Some(part) = meeting.and_then(|m| m.parts.last()) else {
            return true;
        };
        match hex::recording_id(self) {
            Some(id) => id != part.id,
            None => hex::recording_start_ms(self).is_some_and(|start| {
                start > part.started_ms
                    && start.abs_diff(part.started_ms) >= feed_io::RECOVERY_START_TOLERANCE_MS
            }),
        }
    }

    fn growing_recovery_part(&mut self, hex: &Path) -> Option<String> {
        let sent = self.hex.last_status_request?;
        if self
            .hex
            .part_recovery_sample
            .as_ref()
            .is_some_and(|(last, _, _, _)| *last >= sent)
        {
            return None;
        }
        let previous = self.hex.part_recovery_sample.take();
        let (part, audio) = feed_io::recovery_part(hex, hex::recording_start_ms(self)?)?;
        let (growing, cooling) = match previous {
            Some((_, prev_id, prev_audio, cooling)) => {
                recovery_sample_step(&prev_id, prev_audio, cooling, &part, audio)
            }
            None => (false, false),
        };
        self.hex.part_recovery_sample = Some((sent, part.clone(), audio, cooling));
        growing.then_some(part)
    }

    pub(in crate::ui) fn parts_sync(&mut self) {
        self.sync_parts_state();
        self.start_transcript();
        #[cfg(test)]
        while self
            .live
            .as_ref()
            .is_some_and(|l| l.transcript_work.running.is_some())
        {
            self.poll_transcript(true);
        }
    }

    fn sync_parts_state(&mut self) {
        if self.hex_stop_pending() || self.live.as_ref().is_some_and(|l| l.scene) {
            return;
        }
        if !self.hex.parts_restore_checked || self.hex.stops_restore_failed {
            self.hex_restore_finishing_stops();
        }
        self.hex_finish_stops();
        if let Some(pending) = self
            .live
            .as_ref()
            .filter(|live| !live.start_failed)
            .and_then(|live| live.session.as_ref())
            && pending.pending_start_ms.is_some()
            && let Ok(saved) = meeting_parts::read(&core::state_dir(), &pending.id)
        {
            match saved {
                Some(m) if m.pending_start_ms.is_none() && !m.parts.is_empty() => {
                    if let Some(live) = self.live.as_mut() {
                        live.session = Some(m);
                    }
                    self.parts_paused();
                }
                saved
                    if pending.parts.is_empty() && saved.as_ref().is_none_or(Meeting::is_empty) =>
                {
                    self.parts_start_failed();
                }
                _ => {}
            }
        }
        let root = core::state_dir();
        let hex = core::meetings_dir();
        let hint = hex::recording_id(self);
        let restoring = self.live.as_ref().is_none_or(|l| l.session.is_none())
            && !self.hex.parts_restore_checked;
        let observing = (restoring || self.live.as_ref().is_some_and(|l| l.recovering_part))
            && self.hex_fresh_recording()
            && hint.is_none();
        if !observing {
            self.hex.part_recovery_sample = None;
        }
        let (recovery, unowned) = if observing && let Some(part) = self.growing_recovery_part(&hex)
        {
            match meeting_parts::owner(&root, &part) {
                Ok(Some(owner))
                    if owner.can_recover_recording(&part)
                        && !self.hex_starts_next_live(Some(&owner)) =>
                {
                    (Some((part, owner)), None)
                }
                Ok(None) => (None, Some(part)),
                _ => (None, None),
            }
        } else {
            (None, None)
        };
        let recovered_owner = recovery.as_ref().map(|(_, owner)| owner);
        let switching = recovered_owner.filter(|owner| {
            self.live.as_ref().is_some_and(|live| match &live.session {
                Some(shown) => shown.id != owner.id && shown.pending_start_ms.is_none(),
                None => live.recovering_part,
            })
        });
        if restoring || switching.is_some() {
            self.hex.parts_restore_checked = true;
            let candidates = match switching {
                Some(owner) => Ok(RestoreCandidates {
                    meetings: vec![owner.clone()],
                    cleanup_failed: false,
                    retry: false,
                    damaged: false,
                }),
                None => restore_candidates(&root),
            };
            match candidates {
                Ok(RestoreCandidates {
                    meetings: mut all,
                    mut cleanup_failed,
                    mut retry,
                    damaged,
                }) => {
                    if damaged && self.hex.error.is_none() {
                        self.hex.error = Some("Could not read meeting parts.");
                    }
                    if restoring {
                        self.hex.restored_pending_starts = all
                            .iter()
                            .filter_map(|m| Some((m.id.clone(), m.pending_start_ms?)))
                            .collect();
                    }
                    all.sort_by_key(|m| {
                        (
                            recovered_owner.is_some_and(|owner| owner.id == m.id),
                            m.pending_start_ms.is_some() && !m.parts.is_empty(),
                            m.parts.first().map(|p| p.started_ms),
                        )
                    });
                    all.reverse();
                    let mut restored = None;
                    for candidate in all {
                        if meeting_parts::restore_skips(&root).contains(&candidate.id) {
                            continue;
                        }
                        let id = candidate.id.clone();
                        let m = match candidate.restore_view(&root, &hex) {
                            Ok(m) => m,
                            // Only unreadable saved data is remembered. A busy claim (NotFound),
                            // lock or file is retried quietly on a later check.
                            Err(error)
                                if matches!(
                                    error.kind(),
                                    std::io::ErrorKind::InvalidData
                                        | std::io::ErrorKind::UnexpectedEof
                                ) =>
                            {
                                let newly =
                                    meeting_parts::mark_restore_skipped(&root, &id).unwrap_or(true);
                                if newly && self.hex.error.is_none() {
                                    self.hex.error = Some("Could not restore the paused meeting.");
                                }
                                continue;
                            }
                            Err(_) => {
                                retry = true;
                                continue;
                            }
                        };
                        if m.is_empty() {
                            if let Some(fresh) =
                                cleanup_empty(&root, &m.id, &mut cleanup_failed, &mut retry)
                            {
                                restored = Some(fresh);
                                break;
                            }
                        } else {
                            restored = Some(m);
                            break;
                        }
                    }
                    if retry && restored.is_none() {
                        self.hex.parts_restore_checked = false;
                    }
                    if cleanup_failed && self.hex.error.is_none() {
                        self.hex.error = Some("Could not clean up an empty meeting.");
                    }
                    if let Some(m) = restored {
                        let folder = meeting_parts::inputs(&root).join(&m.id);
                        let keep_draft = switching.is_some()
                            && self.live.as_ref().is_some_and(|l| l.session.is_none());
                        let Ok(notes) = feed_io::read_notes_for_adoption(&folder) else {
                            self.hex.parts_restore_checked = false;
                            self.hex.error = Some("Could not read the saved meeting notes.");
                            return;
                        };
                        if !self.live_close() {
                            self.hex.parts_restore_checked = false;
                            return;
                        }
                        let mut live = Live::new(Phase::Paused, self.known_ids());
                        live.folder = Some(folder);
                        if !keep_draft {
                            self.live_notes = TextEdit::new("");
                        }
                        load_joined_notes(&mut live, &mut self.live_notes, notes);
                        set_wall_start(&mut live, &m);
                        live.recovering_part = !self.hex_starts_next_live(Some(&m));
                        live.session = Some(m);
                        self.live = Some(live);
                        self.go_home();
                        self.live_open = true;
                        self.probe_annotation_recording();
                    }
                }
                Err(_) => {
                    self.hex.parts_restore_checked = false;
                    self.hex.error = Some(
                        if self.live.is_some()
                            && (self.hex_confirmed_recording() || self.native_confirmed_recording())
                        {
                            "Could not save meeting parts. Pause is unavailable."
                        } else {
                            "Could not read meeting parts."
                        },
                    );
                    return;
                }
            }
        }
        let elapsed = hex::part_elapsed_ms(self);
        let active_id = hint.clone();
        let confirmed = self.hex_confirmed_recording() || self.native_confirmed_recording();
        let attach_pending = self.hex_can_attach_pending();
        let start = hex::recording_start(self).map(|(at, _)| at.timestamp_millis());
        let adopting = confirmed
            && self.live.as_ref().is_some_and(|live| {
                live.session.is_none() && matches!(live.phase, Phase::Starting | Phase::Recording)
            })
            && hint
                .as_ref()
                .is_some_and(|id| hex.join(id).join("manifest.json").is_file());
        if adopting && !self.live_close() {
            self.hex.error = Some("Save these notes before pausing the meeting.");
            return;
        }
        let idless_part = if (confirmed || self.hex_fresh_recording())
            && active_id.as_deref().is_none_or(str::is_empty)
            && let Some(live) = self.live.as_ref()
            && live.phase == Phase::Recording
            && let Some(m) = live.session.as_ref()
            && m.pending_start_ms.is_none()
            && let Some(part) = m.parts.last()
            && live.owns_observation(self)
        {
            Some(part.id.clone())
        } else {
            None
        };
        let Some(live) = self.live.as_mut() else {
            return;
        };
        if live.scene {
            return;
        }
        if live.recovering_part
            && live.session.is_none()
            && let Some(part) = unowned
            && matches!(
                meeting_parts::unclaimed_for_recovery(&root, &hex, &part),
                Ok(true)
            )
        {
            live.recovering_part = false;
        }
        if let Some(m) = &mut live.session
            && m.pending_start_ms.is_some()
            && !self.hex.pending_recovery_in_flight
            && let Ok(Some(saved)) = meeting_parts::read(&root, &m.id)
            && saved.parts.len() > m.parts.len()
        {
            *m = saved;
            live.generate_after_pause = false;
            live.pause_save_pending = false;
            if active_id.is_none() {
                live.progress.finish();
                if m.pause(&root).is_err() {
                    live.pause_save_pending = true;
                    self.hex.error = Some("Could not save paused meeting.");
                    return;
                }
                live.phase = Phase::Paused;
                live.stopped = Some(Instant::now());
            }
        }
        let recording_start = start;
        let start = start.or_else(|| live.session.as_ref().and_then(|m| m.pending_start_ms));
        {
            if confirmed
                && let (Some(id), Some(start)) = (hint, start)
                && live.session.is_none()
                && hex.join(&id).join("manifest.json").is_file()
                && matches!(live.phase, Phase::Starting | Phase::Recording)
            {
                match Meeting::begin_from_hex(&root, &hex, &id, start) {
                    Ok(Some(m)) => {
                        let folder = meeting_parts::inputs(&root).join(&m.id);
                        let Ok(notes) = feed_io::read_notes_for_adoption(&folder) else {
                            self.hex.error = Some("Could not read the saved meeting notes.");
                            return;
                        };
                        load_joined_notes(live, &mut self.live_notes, notes);
                        live.folder = Some(folder);
                        live.session = Some(m);
                        live.recovering_part = false;
                    }
                    Ok(None) => {}
                    Err(_) => {
                        self.hex.error =
                            Some("Could not save meeting parts. Pause is unavailable.");
                    }
                }
            }
        }
        if attach_pending
            && !live.start_failed
            && let Some(m) = &mut live.session
            && matches!(
                m.adopt_part_with_start(&root, &hex, active_id.as_deref(), true, recording_start),
                Ok(true)
            )
        {
            live.generate_after_pause = false;
            live.pause_save_pending = false;
            live.recovering_part = false;
            live.phase = Phase::Recording;
        }
        live.parts_checked = Some(Instant::now());
        let adopted_at = live.parts_checked;
        let adopted_wall_ms = live.wall_now().timestamp_millis();
        let mut adopted: Option<(String, u64)> = None;
        if let Some(m) = &mut live.session {
            if !m.parts.is_empty() {
                live.start_failed = false;
            }
            let notes_ready =
                m.requested_parts > m.notes_parts && m.notes_ready(&root).unwrap_or(false);
            let manifests: Vec<_> = m
                .refresh_manifests(&hex)
                .map(Result::unwrap_or_default)
                .collect();
            if let Some(at) = first_part_start(m) {
                live.wall_start = at;
                live.exact = true;
            }
            let duration = if let Some(part) = m.parts.last_mut()
                && let Some(id) = active_id
                    .as_deref()
                    .filter(|id| !id.is_empty())
                    .or(idless_part.as_deref())
                && id == part.id
                && let Some(elapsed) = elapsed
            {
                part.duration_ms = part.duration_ms.max(elapsed);
                Some((id, part.duration_ms))
            } else {
                None
            };
            if let Some((id, _)) = duration {
                adopted = Some((id.to_owned(), m.elapsed_ms()));
            }
            if let Some((id, elapsed)) = duration
                && m.requested_parts <= m.notes_parts
                && m.pending_start_ms.is_none()
                && live.phase == Phase::Recording
                && !live.recovering_part
            {
                live.progress.duration(&root, m, id, elapsed);
            } else if notes_ready || duration.is_some() {
                live.progress.finish();
                let _ = m.save_progress(&root, notes_ready, duration);
            }
            if let Some(saved) = self.meetings.iter_mut().find(|saved| saved.id == m.id) {
                let minutes = Some(m.elapsed_ms().div_ceil(60_000));
                if saved.minutes != minutes {
                    saved.minutes = minutes;
                    self.list_rev += 1;
                }
            }
            live.transcript_work.pending = Some(TranscriptRequest {
                recording: live.recording_id,
                phase: live.phase,
                recovering: live.recovering_part,
                meeting: m.clone(),
                hex: hex.clone(),
                manifests,
            });
        }
        if let (Some((part_id, total_ms)), Some(at)) = (adopted, adopted_at) {
            live.adopt_duration(&part_id, total_ms, adopted_wall_ms, at);
        }
        if live.recovering_part
            && !live.recovery_in_flight
            && let Some((part, owner)) = recovery
            && let Some(m) = live.session.as_ref()
            && m.id == owner.id
            && m.can_recover_recording(&part)
        {
            live.progress.finish();
            let mut meeting = m.clone();
            let session = live.recording_id;
            let queued = self.hex_spawn(move |_| {
                let worker = std::thread::current().id();
                let id = meeting.id.clone();
                let result = meeting
                    .recover_recording(&root, &hex, &part)
                    .map(|recovered| recovered.then_some(meeting));
                hex::Msg::RecordingRecovered {
                    worker,
                    session,
                    id,
                    part,
                    result,
                }
            });
            self.live.as_mut().unwrap().recovery_in_flight = queued;
            if !queued {
                self.hex.error = Some(RECOVERY_SAVE_ERROR);
            }
            return;
        }
        if live.recovering_part && confirmed && live.session.is_some() && !live.recovery_in_flight {
            live.recovering_part = false;
            if active_id.is_some()
                && live
                    .session
                    .as_ref()
                    .and_then(|m| m.parts.last())
                    .is_some_and(|part| Some(&part.id) == active_id.as_ref())
            {
                if let Some(part) = active_id.as_ref()
                    && self.hex.native_recorder.is_some()
                {
                    self.hex_scoped_stop_from(part.clone(), false, hex::StopSource::Automatic);
                } else {
                    self.hex_record_stop(active_id);
                }
            }
        }
    }
    pub(in crate::ui) fn parts_recording_recovered(
        &mut self,
        session: u64,
        id: &str,
        part: &str,
        result: std::io::Result<Option<Meeting>>,
    ) {
        let Some(live) = self
            .live
            .as_mut()
            .filter(|live| live.recording_id == session)
        else {
            return;
        };
        live.recovery_in_flight = false;
        if !live.recovering_part
            || !live
                .session
                .as_ref()
                .is_some_and(|m| m.id == id && m.can_recover_recording(part))
        {
            return;
        }
        match result {
            Ok(Some(meeting)) => {
                live.session = Some(meeting);
                live.recovering_part = false;
                live.audio_recovered_part = Some(part.to_owned());
                live.phase = Phase::Recording;
                self.hex
                    .error
                    .take_if(|error| *error == RECOVERY_SAVE_ERROR);
                if let Some(sent) = self.hex.last_status_request {
                    crate::ui::recording_end::reconcile_accepted_status(self, sent);
                }
            }
            Ok(None) => {}
            Err(_) => self.hex.error = Some(RECOVERY_SAVE_ERROR),
        }
    }

    pub(in crate::ui) fn parts_notes_requested(
        &mut self,
        id: &str,
        request: &Arc<()>,
        result: Result<Option<core::notes::Submission>, sidenote::hex_engine::HexError>,
    ) {
        let Some((pending, requested_parts)) = self.pending_notes_submissions.get(id) else {
            return;
        };
        if !Arc::ptr_eq(pending, request) {
            return;
        }
        let requested_parts = *requested_parts;
        self.pending_notes_submissions.remove(id);
        self.deferred_notes_failures.remove(id);
        self.hex
            .summary_refusal
            .take_if(|(meeting, _)| meeting == id);
        match result {
            Ok(None) => {}
            Ok(Some(submission)) if submission.admission != core::notes::Admission::Skipped => {
                self.apply_notes_admission(id, submission);
            }
            Ok(Some(_))
                if core::recording_guard::receipt(&self.store.root, id)
                    == core::recording_guard::Eligibility::Short =>
            {
                self.hex.notes_error.remove(id);
                self.request_refresh();
            }
            _ => {
                self.parts_notes_failed(
                    id,
                    requested_parts,
                    "Notes could not start. Check the notes engine and try Generate notes again.",
                );
            }
        }
    }

    pub(in crate::ui) fn reconcile_failed_notes(&mut self, now: Instant, tx: &mut Tx) -> bool {
        let mut changed = false;
        for (id, failure @ (parts, message, when)) in
            std::mem::take(&mut self.deferred_notes_failures)
        {
            if now < when || self.pending_notes_submissions.contains_key(&id) {
                self.deferred_notes_failures.insert(id, failure);
            } else {
                changed |= self.parts_notes_failed(&id, parts, message);
            }
        }
        if !self.deferred_notes_failures.is_empty() {
            tx.wake_after(NOTES_FAILURE_RECHECK);
        }
        changed
    }

    fn parts_notes_failed(
        &mut self,
        id: &str,
        requested_parts: usize,
        message: &'static str,
    ) -> bool {
        self.deferred_notes_failures.remove(id);
        self.finish_progress();
        let saved = meeting_parts::pause_failed_submission(&core::state_dir(), id, requested_parts);
        match &saved {
            Ok(None) => return false,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return false,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                self.deferred_notes_failures.insert(
                    id.into(),
                    (
                        requested_parts,
                        message,
                        Instant::now() + NOTES_FAILURE_RECHECK,
                    ),
                );
                return false;
            }
            _ => {}
        }
        let live = self.live.as_mut().filter(|live| {
            matches!(live.phase, Phase::Paused | Phase::Making)
                && live.session.as_ref().is_some_and(|m| {
                    m.id == id
                        && m.phase == SavedPhase::Ended
                        && m.pending_start_ms.is_none()
                        && m.requested_parts == requested_parts
                })
        });
        let paused = saved.is_ok();
        if let Some(live) = live {
            live.phase = Phase::Paused;
            live.stopped = Some(Instant::now());
            if let Ok(Some(saved)) = saved {
                live.session = Some(saved);
            } else if let Some(m) = &mut live.session {
                m.phase = SavedPhase::Paused;
            }
        }
        if paused {
            self.request_refresh();
        }
        self.hex.notes_error.insert(id.into(), message);
        true
    }
    pub(super) fn parts_drop_unstarted(&mut self, closing: bool) -> bool {
        let Some(live) = &self.live else {
            return false;
        };
        if closing || live.phase != Phase::Starting {
            return self.parts_retire_unstarted(closing);
        }
        live.start_failed && live.retirement_error.is_some() && self.parts_retire_start(None, false)
    }

    fn parts_retire_unstarted(&mut self, closing: bool) -> bool {
        if self.hex_stop_pending() {
            return false;
        }
        let Some(live) = &self.live else {
            return false;
        };
        let text = self.live_notes.text.as_str();
        if !live.start_failed || !live.can_close(text) || (!closing && live.saved != text) {
            return false;
        }
        let draft = if live.saved != text {
            Draft::Recovery
        } else if text.is_empty() {
            Draft::Empty
        } else {
            Draft::Primary
        };
        self.parts_retire_start(Some(draft), closing)
    }

    fn parts_retire_start(&mut self, draft: Option<Draft>, closing: bool) -> bool {
        let refresh = closing.then(|| {
            (
                self.scan_tx.clone(),
                self.refresh_options(),
                self.waker.clone(),
            )
        });
        let confirmed = self
            .hex_confirmed_recording()
            .then(|| hex::recording_id(self))
            .flatten();
        let stopped = self.hex_stop_confirmed() || self.hex.stopped();
        let can_close = self
            .live
            .as_ref()
            .is_some_and(|live| live.can_close(&self.live_notes.text));
        let Some(live) = &mut self.live else {
            return false;
        };
        let Some(m) = &live.session else {
            return false;
        };
        let pending_ms = m.pending_start_ms;
        let empty_parts = m.parts.is_empty();
        if pending_ms.is_none() && (draft.is_none() || !empty_parts) {
            return false;
        }
        let has_draft = draft.is_some();
        let id = m.id.clone();
        #[cfg(test)]
        let get_root = RETIRE_ROOT.take();
        let retire = move || {
            #[cfg(test)]
            let root = get_root.map_or_else(core::state_dir, |get| get());
            #[cfg(not(test))]
            let root = core::state_dir();
            if let Some(pending_ms) = pending_ms {
                meeting_parts::retire_start(&root, &id, pending_ms, draft)
            } else if let Some(draft) = draft {
                meeting_parts::discard_empty(&root, &id, draft)
            } else {
                Ok(None)
            }
        };
        let outcome = if let Some((scan, options, wake)) = refresh {
            let (done, result) = mpsc::sync_channel(0);
            let spawned = thread::Builder::new()
                .name("live-close-retire".into())
                .spawn(move || {
                    if done.send(retire()).is_err() {
                        if let Some(handle) = scan {
                            handle.invalidate();
                            handle.request(options);
                        }
                        if let Some(wake) = wake {
                            wake();
                        }
                    }
                });
            if spawned.is_err() {
                return false;
            }
            let received = match close_recovery_wait() {
                Some(limit) => result.recv_timeout(limit).ok(),
                None => result.recv().ok(),
            };
            let Some(outcome) = received else {
                return false;
            };
            outcome
        } else {
            retire()
        };
        match outcome {
            Ok(Some(saved)) if !has_draft || !saved.is_empty() => {
                let has_parts = !saved.parts.is_empty();
                if saved.pending_start_ms.is_none() && has_parts {
                    if confirmed
                        .as_deref()
                        .is_some_and(|id| saved.parts.last().is_some_and(|p| p.id == id))
                    {
                        live.phase = Phase::Recording;
                    } else if stopped {
                        live.phase = Phase::Paused;
                        live.stopped = Some(Instant::now());
                    }
                }
                live.session = Some(saved);
                if has_draft || has_parts {
                    live.start_failed = false;
                }
                live.retirement_error = None;
                true
            }
            Ok(_) => {
                if !has_draft && !can_close {
                    return false;
                }
                self.live = None;
                self.live_open = false;
                self.request_refresh();
                true
            }
            Err(_) => {
                if let Some(pending_ms) = pending_ms {
                    live.retirement_error = Some(pending_ms);
                }
                if has_draft || empty_parts {
                    live.saved.clear();
                    live.edited_at = Some(Instant::now());
                    live.saving = Saving::Failed("Could not finish saving this meeting.".into());
                }
                false
            }
        }
    }

    pub(in crate::ui) fn parts_has_failed_retirement(&self) -> bool {
        self.live.as_ref().is_some_and(|live| {
            live.retirement_error.is_some()
                && live.session.as_ref().is_some_and(|m| {
                    m.pending_start_ms == live.retirement_error
                        && self.selected.as_ref().is_none_or(|id| id == &m.id)
                })
        })
    }

    pub(in crate::ui) fn parts_retry_start_retirement(&mut self) {
        if self.parts_has_failed_retirement() {
            self.parts_start_failed();
        }
    }

    /// Claims the physical part a confirmed Start reply names for the pending
    /// Start, the same adoption the status poll used to perform for old pins.
    /// The id is remembered on the pending Start so a later status poll can
    /// adopt the part once its manifest lands.
    pub(in crate::ui) fn parts_confirm_start(&mut self, id: &str) {
        let root = core::state_dir();
        let hex = core::meetings_dir();
        let Some(live) = &mut self.live else {
            return;
        };
        let Some(m) = &mut live.session else {
            return;
        };
        if m.pending_start_ms.is_none() {
            return;
        }
        let _ = m.remember_confirmed_start(&root, id);
        if matches!(m.adopt_part(&root, &hex, Some(id), true), Ok(true)) {
            live.generate_after_pause = false;
            live.pause_save_pending = false;
            live.recovering_part = false;
            live.phase = Phase::Recording;
        }
    }

    pub(in crate::ui) fn parts_start_failed(&mut self) {
        self.hex_detach_start_command();
        let Some(live) = &mut self.live else {
            return;
        };
        let Some(m) = &mut live.session else {
            if self.live_close() {
                self.live = None;
                self.live_open = false;
            }
            return;
        };
        if m.pending_start_ms.is_none() {
            return;
        }
        if m.parts.is_empty() {
            live.start_failed = true;
            let keep_open = live.phase == Phase::Starting;
            self.live_flush();
            if keep_open {
                self.parts_retire_start(None, false);
            } else {
                self.parts_retire_unstarted(false);
            }
        } else {
            live.phase = Phase::Paused;
            live.stopped = Some(Instant::now());
            self.parts_retire_start(None, false);
        }
    }

    pub(in crate::ui) fn parts_recover_interrupted_starts(&mut self, observed: Instant) {
        if self.hex.pending_recovery_in_flight {
            return;
        }
        let session = self.live.as_ref().map(|live| live.recording_id);
        let shown = self.live.as_ref().and_then(|live| live.session.as_ref());
        let age = observed.elapsed().as_millis().min(i64::MAX as u128) as i64;
        let observed_ms = chrono::Utc::now().timestamp_millis().saturating_sub(age);
        let mut hidden: Vec<_> = self
            .hex
            .restored_pending_starts
            .iter()
            .filter(|(id, since)| {
                shown.is_none_or(|m| m.id != *id || m.pending_start_ms != Some(*since))
                    && observed_ms > since.saturating_add(START_WAIT.as_millis() as i64)
            })
            .cloned()
            .collect();
        let pending = shown
            .filter(|_| {
                self.pending_recording_start()
                    && self.start_confirmation_left_at(observed) == Some(Duration::ZERO)
            })
            .and_then(|m| Some((m.pending_start_ms?, m.clone())));
        if hidden.is_empty() && pending.is_none() {
            return;
        }
        let root = core::state_dir();
        let hex = core::meetings_dir();
        self.hex.pending_recovery_in_flight = self.hex_spawn(move |_| {
            let worker = std::thread::current().id();
            hidden.retain(|(id, since)| {
                let mut meeting = match meeting_parts::read(&root, id) {
                    Ok(Some(m)) if m.pending_start_ms == Some(*since) => m,
                    Ok(_) => return true,
                    Err(_) => return false,
                };
                match meeting.recover_pending_start(&root, &hex) {
                    Ok(PendingStartRecovery::Adopted) => meeting.restore_view(&root, &hex).is_ok(),
                    Ok(PendingStartRecovery::Unmatched) => {
                        let draft = meeting.parts.is_empty().then_some(Draft::Empty);
                        meeting_parts::retire_start(&root, id, *since, draft).is_ok()
                    }
                    _ => false,
                }
            });
            let shown = pending.and_then(|(since, mut meeting)| {
                let outcome = meeting.recover_pending_start(&root, &hex).ok()?;
                Some((since, meeting, outcome))
            });
            hex::Msg::PendingStartsRecovered {
                worker,
                session,
                hidden,
                shown,
            }
        });
    }

    pub(in crate::ui) fn parts_pending_starts_recovered(
        &mut self,
        session: Option<u64>,
        hidden: &[(String, i64)],
        shown: Option<(i64, Meeting, PendingStartRecovery)>,
    ) {
        self.hex.pending_recovery_in_flight = false;
        if self.live.as_ref().map(|live| live.recording_id) != session {
            return;
        }
        self.hex
            .restored_pending_starts
            .retain(|key| !hidden.contains(key));
        let Some((since, meeting, outcome)) = shown else {
            return;
        };
        let can_retire = self.interrupted_start_recorder_idle()
            && !self.hex_record_busy()
            && self.start_confirmation_left() == Some(Duration::ZERO);
        let Some(live) = self.live.as_mut().filter(|live| {
            !live.start_failed
                && live
                    .session
                    .as_ref()
                    .is_some_and(|m| m.id == meeting.id && m.pending_start_ms == Some(since))
        }) else {
            return;
        };
        if matches!(&outcome, PendingStartRecovery::Adopted)
            || matches!(&outcome, PendingStartRecovery::Unmatched) && can_retire
        {
            let key = (meeting.id.clone(), since);
            self.hex.restored_pending_starts.retain(|k| k != &key);
        }
        match outcome {
            PendingStartRecovery::Adopted if meeting.pending_start_ms.is_none() => {
                live.session = Some(meeting);
                self.parts_paused();
            }
            PendingStartRecovery::Unmatched if can_retire => self.parts_start_failed(),
            _ => {}
        }
    }

    pub(in crate::ui) fn parts_paused(&mut self) {
        self.finish_progress();
        let Some(live) = &mut self.live else {
            return;
        };
        let Some(m) = &mut live.session else {
            return;
        };
        if m.pending_start_ms.is_some() {
            return;
        }
        let _ = m.refresh(&core::meetings_dir());
        live.pause_save_pending = m.pause(&core::state_dir()).is_err();
        if live.pause_save_pending {
            self.hex.error = Some("Could not save paused meeting.");
            return;
        }
        live.phase = Phase::Paused;
        live.stopped = Some(Instant::now());
        self.request_refresh();
    }
    pub(super) fn retry_paused_notes(&mut self) {
        if self.live.as_ref().is_some_and(|l| l.pause_save_pending) {
            self.parts_paused();
        }
        if self.live.as_ref().is_some_and(|l| {
            l.phase == Phase::Paused
                && !l.pause_save_pending
                && l.session
                    .as_ref()
                    .is_none_or(|m| m.pending_start_ms.is_none() && !self.hex_has_finishing(&m.id))
        }) {
            self.generate_live_notes();
        }
    }

    pub(in crate::ui) fn parts_finish_stored_stop(
        &mut self,
        record: &Record,
        restored: bool,
    ) -> bool {
        self.finish_progress();
        let root = core::state_dir();
        let id = &record.stop.aggregate_id;
        let part = &record.stop.part_id;
        let saved = match meeting_completion::reopen(&root, id, part) {
            Ok(Some(saved))
                if saved.stop == record.stop
                    && saved.notes == record.notes
                    && saved.deadline_unix_ms == record.deadline_unix_ms =>
            {
                saved
            }
            Ok(_) => return true,
            Err(_) => return false,
        };
        if saved.wait == meeting_completion::Wait::Cancelled
            || (restored && (!saved.summary_pending || saved.notes != NotesIntent::Generate))
        {
            let _ = meeting_completion::clear_summary(&root, &saved.stop);
            return true;
        }
        if restored && (self.hex.repair_deferred || sidenote::recorder::recovering()) {
            return false;
        }
        let mut meeting = match meeting_parts::read(&root, id) {
            Ok(Some(meeting)) => meeting,
            Ok(None) => return true,
            Err(_) => return false,
        };
        if meeting.parts.last().is_none_or(|last| last.id != *part) || meeting.ended_in_hex() {
            let _ = meeting_completion::clear_summary(&root, &saved.stop);
            return true;
        }
        if meeting.pending_start_ms.is_some() {
            return false;
        }
        let hex = core::meetings_dir();
        if restored {
            let Ok(settled) = meeting.notes_settled(&root, &hex) else {
                return false;
            };
            if settled
                || core::notes::settings()
                    .is_ok_and(|settings| settings.engine() == core::notes::Engine::Off)
            {
                let _ = meeting_completion::clear_summary(&root, &saved.stop);
                return true;
            }
        }
        if meeting.phase == SavedPhase::Ended
            && (!restored
                || (meeting.requested_parts != 0 && meeting.requested_parts != meeting.parts.len()))
        {
            let _ = meeting_completion::clear_summary(&root, &saved.stop);
            return true;
        }
        let input = hex.join(part);
        let requested = saved.notes == NotesIntent::Generate
            && meeting.parts.len() == 1
            && meeting.terminal_reason.is_none();
        let manifest =
            core::file_reads::read(&input.join("manifest.json"), 1024 * 1024).and_then(|raw| {
                serde_json::from_slice::<serde_json::Value>(&raw).map_err(std::io::Error::from)
            });
        let failed_or_gone = match &manifest {
            Ok(m) => m["status"].as_str() == Some("failed"),
            Err(error) => error.kind() == std::io::ErrorKind::NotFound,
        };
        if restored && failed_or_gone {
            let _ = meeting_completion::clear_summary(&root, &saved.stop);
            return true;
        }
        let ready = manifest
            .and_then(|manifest| core::notes::queue::notes_input(&input, &manifest, requested));
        let missing = ready
            .as_ref()
            .err()
            .and_then(core::notes::queue::interruption_error);
        let complete = ready.is_ok()
            && core::file_reads::checked_metadata(&input.join("transcript.ndjson"))
                .is_ok_and(|metadata| metadata.is_file());
        if !complete && missing.is_none() {
            self.hex.notes_error.insert(id.clone(), PART_FINISHING_WAIT);
            return false;
        }
        if saved.notes == NotesIntent::Generate && missing.is_none() {
            let retry = restored && meeting.phase == SavedPhase::Ended;
            return !self.pending_notes_submissions.contains_key(id)
                && self.submit_parts_notes(meeting, retry, false, Some(saved.stop));
        }
        let _ = meeting_completion::clear_summary(&root, &saved.stop);
        if meeting.phase == SavedPhase::Ended {
            return true;
        }
        if meeting
            .refresh(&hex)
            .and_then(|()| meeting.pause(&root))
            .is_err()
        {
            self.hex
                .notes_error
                .insert(id.clone(), "Could not save paused meeting.");
            return false;
        }
        if let Some(live) = &mut self.live
            && live.session.as_ref().is_some_and(|m| m.id == *id)
        {
            live.session = Some(meeting);
            live.phase = Phase::Paused;
            live.pause_save_pending = false;
            live.stopped = Some(Instant::now());
        }
        self.hex.notes_error.remove(id);
        if let Some(message) = missing {
            self.hex.notes_error.insert(id.clone(), message);
        }
        self.request_refresh();
        true
    }

    /// The recording id a meeting session owns: while a Start is pending, the
    /// part its confirmed id named (a resumed meeting still lists its earlier
    /// part last), else its last part or the pending id.
    fn session_recording_id(meeting: &Meeting) -> Option<String> {
        if meeting.pending_start_ms.is_some()
            && let Some(id) = &meeting.pending_start_id
        {
            return Some(id.clone());
        }
        meeting
            .parts
            .last()
            .map(|part| part.id.clone())
            .or_else(|| meeting.pending_start_id.clone())
    }

    /// Whether the active built-in recording is the live session's recording.
    /// A live page with no session yet owns the active recording, as it did
    /// before sessions were scoped.
    fn native_matches_live_session(&self) -> bool {
        let Some(session) = self.live.as_ref().and_then(|live| live.session.as_ref()) else {
            return true;
        };
        let Some(session_id) = Self::session_recording_id(session) else {
            return false;
        };
        self.native_active_recording_id().as_deref() == Some(session_id.as_str())
    }

    /// Whether the active built-in recording is the recording Resume would
    /// target: the selected meeting when it differs from the live session,
    /// else the live session, else the live page that owns the recording.
    fn native_matches_resume_target(&self) -> bool {
        let live_session = self.live.as_ref().and_then(|live| live.session.as_ref());
        if self
            .selected
            .as_ref()
            .is_some_and(|selected| live_session.is_none_or(|m| &m.id != selected))
        {
            let saved = self
                .selected
                .as_ref()
                .and_then(|selected| meeting_parts::read(&core::state_dir(), selected).ok())
                .flatten()
                .and_then(|m| Self::session_recording_id(&m));
            return saved.is_some() && self.native_active_recording_id() == saved;
        }
        if let Some(m) = live_session {
            return Self::session_recording_id(m).is_some()
                && self.native_active_recording_id() == Self::session_recording_id(m);
        }
        true
    }

    #[cfg(test)]
    pub(in crate::ui) fn meeting_pause(&mut self) {
        self.pause_meeting(false, |s| s.hex_submit_stop(hex::recording_id(s), false));
    }
    pub(in crate::ui) fn meeting_pause_for(
        &mut self,
        rendered_id: Option<&str>,
        wire_id: Option<String>,
        start_ms: Option<i64>,
    ) {
        if self.live.is_none()
            || (rendered_id.is_none() && (!self.on_live() || wire_id != hex::recording_id(self)))
            || rendered_id
                != self
                    .live
                    .as_ref()
                    .and_then(|live| live.session.as_ref())
                    .map(|m| m.id.as_str())
        {
            self.hex.error = Some("This meeting is not the live recording.");
            return;
        }
        self.pause_meeting(false, |s| {
            s.hex_pause_observed(wire_id, start_ms);
        });
    }
    fn pause_meeting(&mut self, generate_notes: bool, fallback: impl FnOnce(&mut Self)) {
        if self.hex_stop_pending() {
            return;
        }
        if !generate_notes
            && self.native_backend_owns()
            && self.native_recording_active()
            && self.native_matches_live_session()
        {
            self.native_pause_recording();
            return;
        }
        // Try to persist ownership before Stop can produce a completion event.
        self.parts_sync();
        if let Some(part) = self
            .live
            .as_ref()
            .and_then(|live| live.session.as_ref())
            .and_then(|meeting| meeting.parts.last())
        {
            self.hex_submit_scoped_stop(part.id.clone(), generate_notes);
            return;
        }
        // A confirmed Start names the part to stop even before its manifest
        // lands and the pending Start adopts it.
        if let Some(confirmed) = self
            .live
            .as_ref()
            .and_then(|live| live.session.as_ref())
            .filter(|meeting| meeting.pending_start_ms.is_some() && meeting.parts.is_empty())
            .and_then(|meeting| meeting.pending_start_id.clone())
            .filter(|_| self.hex_scoped_stop_supported())
        {
            self.hex_submit_scoped_stop(confirmed, generate_notes);
            return;
        }
        if !self.hex_recording()
            && self
                .live
                .as_ref()
                .and_then(|l| l.session.as_ref())
                .is_none()
        {
            return;
        }
        fallback(self);
    }
    pub(in crate::ui) fn parts_select(&mut self) -> bool {
        if let Some(live) = &self.live {
            if self
                .selected
                .as_ref()
                .is_none_or(|id| live.session.as_ref().is_some_and(|m| &m.id == id))
            {
                return true;
            }
            if self.hex_recording() || self.native_recording_active() || !self.live_close() {
                return false;
            }
        }
        let Some(id) = self.selected.clone() else {
            return false;
        };
        let root = core::state_dir();
        let Ok(Some(m)) = meeting_parts::read(&root, &id) else {
            return false;
        };
        let mut live = Live::new(Phase::Paused, self.known_ids());
        set_wall_start(&mut live, &m);
        if let Some(saved) = self.meetings.iter().find(|saved| saved.id == id) {
            *live.quick_title.lock().unwrap_or_else(|e| e.into_inner()) = Some(saved.title.clone());
        }
        live.folder = Some(meeting_parts::inputs(&root).join(&id));
        self.live_notes = TextEdit::new(feed_io::read_notes(live.folder.as_ref().unwrap()));
        live.saved = self.live_notes.text.clone();
        live.seen = live.saved.clone();
        live.notes_loaded = true;
        let mut m = m;
        if m.phase == SavedPhase::Ended && m.notes_ready(&root).unwrap_or(false) {
            m.notes_parts = m.requested_parts;
        }
        live.session = Some(m);
        self.live = Some(live);
        true
    }
    pub(in crate::ui) fn meeting_resume_for(&mut self, rendered_id: Option<&str>) {
        if self.updates.applying || self.hex_stop_pending() {
            return;
        }
        let Some(rendered_id) = rendered_id else {
            self.meeting_resume();
            return;
        };
        if self
            .selected
            .as_deref()
            .is_some_and(|selected| selected != rendered_id)
        {
            self.hex.error = Some("This meeting is not the live recording.");
            return;
        }
        if super::meeting_state::elsewhere(self, Some(rendered_id)).is_some_and(|other| {
            matches!(
                other.state,
                super::meeting_state::MeetingState::Recording
                    | super::meeting_state::MeetingState::Starting
            )
        }) {
            self.hex.error = Some("Another meeting is recording.");
            return;
        }
        let live_id = self
            .live
            .as_ref()
            .and_then(|live| live.session.as_ref())
            .map(|meeting| meeting.id.as_str());
        if self.selected.is_none() && live_id.is_some_and(|id| id != rendered_id) {
            self.hex.error = Some("This meeting is not the live recording.");
            return;
        }
        let target = self
            .live
            .as_ref()
            .and_then(|live| live.session.as_ref())
            .filter(|meeting| meeting.id == rendered_id)
            .cloned()
            .or_else(|| {
                meeting_parts::read(&core::state_dir(), rendered_id)
                    .ok()
                    .flatten()
            });
        if target.is_none() {
            self.hex.error = Some("This meeting is not the live recording.");
            return;
        }
        self.meeting_resume();
    }
    /// Resumes the live meeting `id` while another meeting's page is open, and leaves it open.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(in crate::ui) fn live_meeting_resume(&mut self, id: &str) {
        let page = self.selected.take_if(|open| open.as_str() != id);
        self.meeting_resume_for(Some(id));
        if page.is_some() {
            self.selected = page;
        }
    }
    pub(in crate::ui) fn meeting_resume(&mut self) {
        if self.updates.applying || self.hex_stop_pending() {
            return;
        }
        if self
            .live
            .as_ref()
            .is_some_and(|live| live.pause_save_pending)
        {
            self.hex.error = Some("Could not save paused meeting.");
            return;
        }
        self.finish_progress();
        if self.native_backend_owns() && self.native_paused() && self.native_matches_resume_target()
        {
            self.native_resume_recording();
            return;
        }
        if self.hex_start_refused() {
            return;
        }
        if let Some(reason) = hex::start_blocked(self) {
            self.hex.error = Some(reason);
            return;
        }
        let root = core::state_dir();
        let show_live = self.current().is_some_and(|meeting| !meeting.has_summary());
        if !self.parts_select() {
            return;
        }
        let Some(live) = &mut self.live else {
            return;
        };
        let Some(m) = &mut live.session else {
            return;
        };
        if m.pending_start_ms.is_some() {
            return;
        }
        m.pending_start_ms = Some(chrono::Utc::now().timestamp_millis());
        if m.save(&root).is_err() {
            m.pending_start_ms = None;
            self.hex.error = Some("Could not save meeting before Resume.");
            return;
        }
        live.began = Instant::now();
        live.adopted_duration = None;
        if show_live {
            self.go_home();
            self.live_open = true;
            self.probe_annotation_recording();
        }
        // Keep the page and its notes; the next status supplies the new Hex part id.
        self.hex_record_start();
    }
    pub(in crate::ui) fn meeting_generate(&mut self) {
        if self.hex_stop_pending() {
            return;
        }
        if !self.parts_select() {
            return;
        }
        if self.hex_recording()
            || (self.native_recording_active() && self.native_matches_live_session())
        {
            self.pause_meeting(true, |s| s.hex_submit_stop(hex::recording_id(s), true));
            return;
        }
        self.generate_live_notes();
    }

    /// Generate notes for the meeting whose control was rendered. Unlike
    /// `meeting_generate`, this never re-targets the live session or pauses the
    /// active recorder: a paused or ended meeting's already finished parts are
    /// enough for the notes input, and notes jobs are keyed by meeting id.
    pub(in crate::ui) fn meeting_generate_for(&mut self, rendered_id: &str) {
        self.meeting_generate_from(rendered_id, hex::StopSource::Page);
    }

    /// The part of `meeting` the recorder is recording now.
    fn recorded_part(&self, meeting: &Meeting) -> Option<String> {
        hex::recording_id(self)
            .filter(|id| !id.is_empty())
            .filter(|_| self.hex_recording() || self.native_recording_active())
            .filter(|active| {
                meeting.pending_start_id.as_ref() == Some(active)
                    || meeting.parts.iter().any(|part| part.id == *active)
            })
    }

    /// Serves both Stop and Generate notes. Only a meeting that is being recorded has
    /// something to stop, so only then is a refusal worded as a Stop. A refused press of
    /// the pill or shortcut is always logged, in case the app wrongly thinks it is paused.
    pub(in crate::ui) fn meeting_generate_from(
        &mut self,
        rendered_id: &str,
        source: hex::StopSource,
    ) {
        let root = core::state_dir();
        let live_session = self
            .live
            .as_ref()
            .and_then(|live| live.session.as_ref())
            .filter(|session| session.id == rendered_id)
            .cloned();
        let found = match live_session {
            Some(meeting) => Ok(Some(meeting)),
            None => meeting_parts::read(&root, rendered_id),
        };
        let recording = matches!(&found, Ok(Some(meeting))
            if meeting.phase == SavedPhase::Recording || self.recorded_part(meeting).is_some());
        let stop_pressed = recording || !matches!(source, hex::StopSource::Page);
        let pending = self.hex_stop_pending();
        if pending || self.updates.applying {
            if stop_pressed {
                source.reject(if pending {
                    "refused reason=pending"
                } else {
                    "refused reason=updating"
                });
            }
            let notice = match (pending, recording) {
                (true, true) => "Stopping recording…",
                (false, true) => "Wait for the update to finish before stopping.",
                (true, false) if !self.updates.applying => {
                    "Another recording is still stopping. Try again when it finishes."
                }
                (_, false) => "Wait for the update to finish, then try again.",
            };
            self.notice = Some(notice.into());
            return;
        }
        let Ok(meeting) = found else {
            self.hex.error = Some("This meeting is no longer available.");
            return;
        };
        let Some(meeting) = meeting else {
            if let Some(saved) = self.meetings.iter().find(|m| m.id == rendered_id) {
                if saved.device.is_none() {
                    self.request_notes(rendered_id.into(), core::notes::Request::MakeNotes);
                }
            } else {
                self.hex.error = Some("This meeting is no longer available.");
            }
            return;
        };
        if meeting.pending_start_ms.is_some() || meeting.parts.is_empty() {
            if stop_pressed {
                source.reject("refused reason=parts-pending");
            }
            self.hex
                .notes_error
                .insert(rendered_id.into(), WAIT_FOR_PARTS);
            return;
        }
        if let Some(active) = self.recorded_part(&meeting) {
            self.hex_scoped_stop_from(active, true, source);
            return;
        }
        if meeting.phase == SavedPhase::Recording {
            source.reject("refused reason=changed");
            self.hex.notes_error.insert(
                rendered_id.into(),
                "Pause the meeting before generating notes.",
            );
            return;
        }
        self.generate_meeting_notes(meeting, true);
    }

    fn track_notes_request(&mut self, pending: &std::sync::Weak<()>) {
        self.live_notes_requests
            .retain(|request| request.strong_count() > 0);
        self.live_notes_requests.push(pending.clone());
    }

    fn generate_live_notes(&mut self) {
        let Some(live) = &self.live else {
            return;
        };
        let Some(m) = &live.session else {
            return;
        };
        if live.notes_request.strong_count() > 0 {
            return;
        }
        self.generate_meeting_notes(m.clone(), live.generate_after_pause);
    }

    pub(in crate::ui) fn generate_short_notes(&mut self, id: &str) {
        if !crate::ui::notes_status::short_override(self, id) {
            return;
        }
        if self.hex_stop_pending() || self.pending_notes_submissions.contains_key(id) {
            return;
        }
        if let Ok(Some(meeting)) = meeting_parts::read(&core::state_dir(), id)
            && meeting.phase == SavedPhase::Ended
            && meeting.parts.len() > 1
            && core::recording_guard::receipt(&core::state_dir(), id)
                == core::recording_guard::Eligibility::Short
        {
            self.submit_parts_notes(meeting, true, true, None);
        }
    }

    fn generate_meeting_notes(&mut self, prepared: Meeting, retry: bool) -> bool {
        self.submit_parts_notes(prepared, retry, false, None)
    }

    fn submit_parts_notes(
        &mut self,
        mut prepared: Meeting,
        retry: bool,
        anyway: bool,
        stop: Option<meeting_completion::Stop>,
    ) -> bool {
        if self.updates.applying {
            return false;
        }
        let root = core::state_dir();
        self.finish_progress();
        let id = prepared.id.clone();
        let unprepared = prepared.requested_parts != prepared.parts.len();
        let preparation = if anyway || prepared.phase != SavedPhase::Ended || unprepared {
            self.hex.parts_notice.take_if(|(meeting, _)| meeting == &id);
            super::super::recording_end::close_lost_meeting_parts(self, &prepared);
            prepared.prepare_notes_leaving_out(&root, &core::meetings_dir(), true)
        } else if retry {
            // Retry submitting input that this request already prepared.
            Ok(meeting_parts::PreparedNotes {
                folder: meeting_parts::inputs(&root).join(&id),
                left_out: Vec::new(),
            })
        } else {
            return false;
        };
        let owns_live = self
            .live
            .as_ref()
            .and_then(|live| live.session.as_ref())
            .is_some_and(|meeting| meeting.id == id);
        match preparation {
            Ok(meeting_parts::PreparedNotes { folder, left_out }) => {
                if !left_out.is_empty() {
                    self.hex.parts_unusable = false;
                    self.hex.parts_notice = Some((id.clone(), left_out_notice(&left_out)));
                }
                let requested_parts = prepared.requested_parts;
                if let Some(live) = self.live.as_mut().filter(|_| owns_live) {
                    live.session = Some(prepared);
                    live.folder = Some(folder);
                    self.live_flush();
                }
                let events = self.events_tx.clone();
                let wake = self.waker.clone();
                let request = Arc::new(());
                self.pending_notes_submissions
                    .insert(id.clone(), (request.clone(), requested_parts));
                let meeting = id.clone();
                // Install can proceed once the work ends, even if its reply is still queued.
                let submission = Arc::new(());
                let pending = Arc::downgrade(&submission);
                if !self.live_work(move || {
                    let result = (if anyway {
                        sidenote::listener::generate_short_meeting(&meeting)
                    } else {
                        sidenote::listener::generate_meeting(&meeting)
                    })
                    .map_err(|_| {
                        use sidenote::hex_engine::{CompatibilityReason, HexError};
                        HexError::unsupported(CompatibilityReason::NotesRequestUnavailable)
                    });
                    if let Some(stop) = &stop
                        && (matches!(
                            &result,
                            Ok(None)
                                | Ok(Some(core::notes::Submission {
                                    admission: core::notes::Admission::Queued(_)
                                        | core::notes::Admission::Existing(_),
                                    ..
                                }))
                        ) || (matches!(
                            &result,
                            Ok(Some(core::notes::Submission {
                                admission: core::notes::Admission::Skipped,
                                ..
                            }))
                        ) && core::recording_guard::receipt(&root, &meeting)
                            == core::recording_guard::Eligibility::Short))
                    {
                        let _ = meeting_completion::clear_summary(&root, stop);
                    }
                    drop(submission);
                    let _ = events.send(Event::Hex(hex::Msg::NotesRequested {
                        id: meeting,
                        request,
                        result,
                    }));
                    if let Some(wake) = wake {
                        wake();
                    }
                }) {
                    self.pending_notes_submissions.remove(&id);
                    self.parts_notes_failed(
                        &id,
                        requested_parts,
                        "Could not start notes. Try Generate notes again.",
                    );
                    return false;
                }
                self.track_notes_request(&pending);
                if let Some(live) = self.live.as_mut().filter(|_| owns_live) {
                    live.phase = Phase::Making;
                    live.stopped = Some(Instant::now());
                    live.notes_request = pending;
                    live.generate_after_pause = false;
                    self.hex.error = None;
                }
                self.hex.notes_error.remove(&id);
                self.request_refresh();
                true
            }
            Err(error) => {
                if let Some(message) = core::notes::queue::interruption_error(&error) {
                    self.hex.notes_error.insert(id, message);
                    if owns_live {
                        self.hex.error = Some(message);
                    }
                    return false;
                }
                if let Some(meeting_parts::NotesBlocked::Unusable(parts)) =
                    meeting_parts::NotesBlocked::of(&error)
                {
                    if owns_live {
                        self.hex.error.take_if(|error| *error == WAIT_FOR_PARTS);
                    }
                    self.hex.notes_error.remove(&id);
                    self.hex.parts_unusable = true;
                    self.hex.parts_notice = Some((id, unusable_notice(parts, &prepared)));
                    return false;
                }
                let message = if error.kind() == std::io::ErrorKind::WouldBlock {
                    "Notes are still being written. Update them when they finish."
                } else {
                    WAIT_FOR_PARTS
                };
                if owns_live {
                    self.hex.error = Some(message);
                } else {
                    self.hex.notes_error.insert(id, message);
                }
                false
            }
        }
    }
}

impl State {
    pub(in crate::ui) fn notes_blocked_by_parts(&self, id: &str) -> bool {
        self.hex.parts_unusable
            && self
                .hex
                .parts_notice
                .as_ref()
                .is_some_and(|(meeting, _)| meeting == id)
    }
}

const AUDIO_FORMAT: &str = "SideNote couldn't read the audio to generate notes.";

const NO_SAVED_REASON: &str = "the recorder saved no reason";

fn first_reason(parts: &[meeting_parts::LeftOut]) -> &str {
    let reason = parts
        .iter()
        .find_map(|part| part.reason.as_deref())
        .unwrap_or(NO_SAVED_REASON);
    if reason == hound::Error::InvalidSampleFormat.to_string() {
        sidenote::listener::log(reason);
        AUDIO_FORMAT
    } else {
        reason.trim_end_matches('.')
    }
}

/// Said when notes go ahead without some parts.
fn left_out_notice(parts: &[meeting_parts::LeftOut]) -> String {
    let which = match parts.len() {
        1 => "a part".to_string(),
        n => format!("{n} parts"),
    };
    format!(
        "Notes leave out {which} that could not be used: {}.",
        first_reason(parts).trim_end_matches('.')
    )
}

/// Said when every part is final and none can be used.
fn unusable_notice(parts: &[meeting_parts::LeftOut], meeting: &Meeting) -> String {
    let reason = first_reason(parts);
    if reason != AUDIO_FORMAT {
        return format!("Notes can't be made: {reason}.");
    }
    if meeting.view_text(&core::meetings_dir()).is_ok_and(|text| {
        core::parse_transcript(&text)
            .iter()
            .any(|line| !line.text.trim().is_empty())
    }) {
        format!("{reason} Open Transcript to see the saved text.")
    } else {
        reason.into()
    }
}

#[cfg(test)]
#[test]
fn switching_meetings_keeps_the_pending_summary_install_blocker() {
    let _scoped = crate::test_paths::scoped();
    let mut s = State::new();
    s.live = Some(Live::scene(Phase::Making, None).scene_pending("100-1"));
    let submission = Arc::new(());
    let pending = Arc::downgrade(&submission);
    s.track_notes_request(&pending);
    s.live.as_mut().unwrap().notes_request = pending;

    let root = core::state_dir();
    let mut other = Meeting::pending(&root, chrono::Utc::now().timestamp_millis()).unwrap();
    other.pending_start_ms = None;
    other.pause(&root).unwrap();
    s.selected = Some(other.id.clone());
    assert!(s.parts_select());
    let live = s.live.as_ref().unwrap();
    assert_eq!(live.session.as_ref().unwrap().id, other.id);
    let reason = Some("Waiting to queue the meeting summary.");
    assert_eq!(s.install_blocker(), reason);
    drop(submission);
    s.hex_installation_checked(sidenote::hex_install::Installation::Incomplete, None);
    assert_eq!(s.install_blocker(), None);
}

#[test]
fn entering_making_restamps_stopped_so_the_summary_is_not_immediately_slow() {
    let _scoped = crate::test_paths::scoped();
    let root = core::state_dir();
    let hex = core::meetings_dir();
    for id in ["100-1", "101-1"] {
        let part = hex.join(id);
        std::fs::create_dir_all(&part).unwrap();
        std::fs::write(
            part.join("manifest.json"),
            r#"{"status":"complete","duration_ms":1000}"#,
        )
        .unwrap();
        std::fs::write(
            part.join("transcript.ndjson"),
            r#"{"start_ms":0,"end_ms":1000,"text":"Synthetic part","source":"microphone"}"#,
        )
        .unwrap();
    }
    let mut meeting = Meeting::begin(&root, "100-1", 100).unwrap();
    meeting.resume(&root, "101-1", 101).unwrap();
    meeting.pause(&root).unwrap();
    let mut state = State::new();
    state.selected = Some("100-1".into());
    assert!(state.parts_select());
    let work = state.capture_live_work();
    state.live.as_mut().unwrap().stopped =
        Some(Instant::now() - MAKING_SLOW - Duration::from_secs(60));
    state.meeting_generate();
    let live = state.live.as_ref().unwrap();
    assert_eq!(
        live.phase,
        Phase::Making,
        "generate failed with {:?}",
        state.hex.error
    );
    let slow = live.stopped.is_some_and(|t| t.elapsed() > MAKING_SLOW);
    assert!(
        !slow,
        "entering Making restamps stopped, even after an old pause stamp"
    );
    let _submission = work.try_recv().expect("summary submission");
}

#[cfg(test)]
mod left_out_tests {
    use super::*;

    const FIRST: &str = "1765262401000-8";
    const SECOND: &str = "1765262402000-9";

    fn write_part(id: &str, status: &str, error: Option<&str>) {
        let folder = core::meetings_dir().join(id);
        std::fs::create_dir_all(&folder).unwrap();
        let mut manifest = serde_json::json!({"status": status, "duration_ms": 4000});
        if let Some(error) = error {
            manifest["error"] = error.into();
        }
        std::fs::write(folder.join("manifest.json"), manifest.to_string()).unwrap();
        let row = r#"{"start_ms":0,"end_ms":1000,"text":"Synthetic words","source":"microphone"}"#;
        std::fs::write(folder.join("transcript.ndjson"), format!("{row}\n")).unwrap();
    }

    fn state_with_paused_meeting() -> (State, Meeting) {
        let root = core::state_dir();
        let mut meeting = Meeting::begin(&root, FIRST, 1_765_262_401_000).unwrap();
        meeting.pause(&root).unwrap();
        meeting.resume(&root, SECOND, 1_765_262_402_000).unwrap();
        meeting.pause(&root).unwrap();
        let mut state = State::new();
        let mut live = Live::scene(Phase::Paused, None);
        live.session = Some(meeting.clone());
        state.live = Some(live);
        state.selected = Some(meeting.id.clone());
        (state, meeting)
    }

    #[test]
    fn close_drains_waiting_progress_in_order() {
        let _scope = crate::test_paths::scoped();
        let (mut state, meeting) = state_with_paused_meeting();
        let writer = &mut state.live.as_mut().unwrap().progress;
        let (release, wait) = mpsc::channel();
        let (sent, received) = mpsc::channel();
        writer.submit(Box::new(move || wait.recv().unwrap()));
        for elapsed in [1000, 2000] {
            let root = core::state_dir();
            writer.duration(&root, &meeting, SECOND, elapsed);
            let sent = sent.clone();
            writer.submit(Box::new(move || {
                let saved = meeting_parts::read(&root, FIRST).unwrap().unwrap();
                sent.send(saved.parts.last().unwrap().duration_ms).unwrap();
            }));
        }
        release.send(()).unwrap();
        assert!(state.live_close());
        assert_eq!(received.try_iter().collect::<Vec<_>>(), [1000, 2000]);
        let saved = meeting_parts::read(&core::state_dir(), FIRST)
            .unwrap()
            .unwrap();
        assert_eq!(saved.parts.last().unwrap().duration_ms, 2000);
    }

    #[test]
    fn failed_pause_blocks_resume_until_pause_is_durable() {
        let _scope = crate::test_paths::scoped();
        let (mut state, mut meeting) = state_with_paused_meeting();
        let root = core::state_dir();
        meeting.phase = SavedPhase::Recording;
        meeting.save(&root).unwrap();
        let live = state.live.as_mut().unwrap();
        live.session = Some(meeting);
        live.phase = Phase::Recording;
        let record = root
            .join("local/meeting-parts")
            .join(format!("{FIRST}.json"));
        let backup = record.with_extension("bak");
        std::fs::rename(&record, &backup).unwrap();
        std::fs::create_dir(&record).unwrap();
        state.parts_paused();
        assert_eq!(state.hex.error, Some("Could not save paused meeting."));
        assert_eq!(state.live.as_ref().unwrap().phase, Phase::Recording);
        std::fs::remove_dir(&record).unwrap();
        std::fs::rename(backup, record).unwrap();
        state.hex.error = None;
        state.meeting_resume();
        assert_eq!(state.hex.error, Some("Could not save paused meeting."));
        let before = meeting_parts::read(&root, FIRST).unwrap().unwrap();
        assert_eq!(before.phase, SavedPhase::Recording);
        assert!(before.pending_start_ms.is_none());
        state.parts_paused();
        let saved = meeting_parts::read(&root, FIRST).unwrap().unwrap();
        assert_eq!(saved.phase, SavedPhase::Paused);
        assert!(!state.live.as_ref().unwrap().pause_save_pending);
    }

    fn transcript_state() -> State {
        let (mut state, meeting) = state_with_paused_meeting();
        write_part(FIRST, "complete", None);
        write_part(SECOND, "complete", None);
        let mut saved = CatalogMeeting::load_pending(&core::meetings_dir().join(FIRST)).unwrap();
        saved.id = meeting.id;
        state.meetings.push(saved);
        state.live.as_mut().unwrap().scene = false;
        state.hex.parts_restore_checked = true;
        state
    }

    fn revisions(state: &State) -> (u64, u64) {
        let live = state.live.as_ref().unwrap();
        (live.feed.lock().unwrap().version, state.list_rev)
    }

    #[test]
    fn paused_duration_change_redraws_without_new_words() {
        let _scope = crate::test_paths::scoped();
        let mut state = transcript_state();
        state.live_tick();
        let before = revisions(&state);
        assert_eq!(state.meetings[0].minutes, Some(1));
        std::fs::write(
            core::meetings_dir().join(SECOND).join("manifest.json"),
            r#"{"status":"complete","duration_ms":65000}"#,
        )
        .unwrap();
        state.live.as_mut().unwrap().parts_checked = None;
        assert!(state.live_tick());
        assert_eq!(state.meetings[0].minutes, Some(2));
        assert_eq!(revisions(&state), (before.0, before.1 + 1));
    }

    #[test]
    fn failed_notes_stay_with_the_meeting_after_selection_changes() {
        let _scope = crate::test_paths::scoped();
        let (mut state, meeting) = state_with_paused_meeting();
        write_part(FIRST, "complete", None);
        write_part(SECOND, "complete", None);
        let work = state.capture_live_work();
        let id = meeting.id.clone();
        assert!(state.generate_meeting_notes(meeting, true));
        drop(work.try_recv().unwrap());
        let parts = state.pending_notes_submissions[&id].1;
        state.selected = Some("300-3".into());
        state.live = None;
        assert!(state.parts_notes_failed(&id, parts, "Submission failed."));
        assert_eq!(
            state.hex.notes_error.get(&id).copied(),
            Some("Submission failed.")
        );
        assert!(!state.hex.notes_error.contains_key("300-3"));
    }

    #[test]
    fn unchanged_transcript_keeps_revisions_and_saved_lines() {
        let _scope = crate::test_paths::scoped();
        let mut state = transcript_state();
        state.parts_sync();
        let before = revisions(&state);
        let feed_ptr = state
            .live
            .as_ref()
            .unwrap()
            .feed
            .lock()
            .unwrap()
            .lines
            .as_ptr();
        let lines = state.meetings[0].lines.clone();
        assert_eq!(lines.len(), 2);
        state.parts_sync();
        assert_eq!(before, revisions(&state));
        assert_eq!(
            feed_ptr,
            state
                .live
                .as_ref()
                .unwrap()
                .feed
                .lock()
                .unwrap()
                .lines
                .as_ptr()
        );
        assert!(Arc::ptr_eq(&lines, &state.meetings[0].lines));
        let folder = core::meetings_dir().join(SECOND);
        std::fs::write(
            folder.join("english-transcript.md"),
            "[00:00:01] You (en): More words",
        )
        .unwrap();
        state.parts_sync();
        let live = state.live.as_ref().unwrap();
        let feed = live.feed.lock().unwrap();
        assert_eq!(feed.lines[1].text, "Recording resumed");
        assert_eq!(feed.lines[2].text, "More words");
        assert!(feed.version > before.0);
        assert!(state.list_rev > before.1);
        assert!(state.meetings[0].transcript_raw.contains("More words"));
    }

    fn blocked_pass(state: &mut State) -> mpsc::Sender<()> {
        let (entered, ready) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        let work = &mut state.live.as_mut().unwrap().transcript_work;
        work.before_read = Some(Box::new(move || {
            entered.send(()).unwrap();
            resume.recv().unwrap();
        }));
        state.sync_parts_state();
        state.start_transcript();
        ready.recv().unwrap();
        release
    }

    #[test]
    fn blocked_read_leaves_feed_free_and_rejects_old_recording_or_parts() {
        for replace in [true, false] {
            let _scope = crate::test_paths::scoped();
            let mut state = transcript_state();
            let release = blocked_pass(&mut state);
            let live = state.live.as_ref().unwrap();
            assert!(live.feed.try_lock().is_ok());
            let before = revisions(&state);
            let live = state.live.as_mut().unwrap();
            if replace {
                live.recording_id += 1;
            } else {
                live.session.as_mut().unwrap().parts.pop();
            }
            release.send(()).unwrap();
            assert!(!state.poll_transcript(true));
            assert_eq!(before, revisions(&state));
        }
    }

    #[test]
    fn a_part_that_grows_during_the_read_still_publishes() {
        for (part, published) in [(1, true), (0, false)] {
            let _scope = crate::test_paths::scoped();
            let mut state = transcript_state();
            let release = blocked_pass(&mut state);
            let live = state.live.as_mut().unwrap();
            live.session.as_mut().unwrap().parts[part].duration_ms += 2_000;
            release.send(()).unwrap();
            assert_eq!(state.poll_transcript(true), published);
        }
    }

    #[test]
    fn stop_during_read_keeps_final_words_from_both_parts() {
        let _scope = crate::test_paths::scoped();
        let mut state = transcript_state();
        let live = state.live.as_mut().unwrap();
        live.phase = Phase::Recording;
        live.session.as_mut().unwrap().phase = SavedPhase::Recording;
        let release = blocked_pass(&mut state);
        state.live_stopped();
        let folder = core::meetings_dir().join(SECOND);
        std::fs::write(
            folder.join("english-transcript.md"),
            "[00:00:02] You (en): Last words",
        )
        .unwrap();
        state.sync_parts_state();
        state.start_transcript();
        release.send(()).unwrap();
        assert!(!state.poll_transcript(true));
        assert!(state.poll_transcript(true));
        assert_eq!(state.live.as_ref().unwrap().phase, Phase::Paused);
        let raw = &state.meetings[0].transcript_raw;
        assert!(raw.contains("Synthetic words"));
        assert!(raw.contains("Last words"));
    }

    fn skipped_short_state() -> (
        State,
        String,
        std::sync::mpsc::Receiver<crate::ui::live::Work>,
    ) {
        let (mut state, meeting) = state_with_paused_meeting();
        write_part(FIRST, "complete", None);
        write_part(SECOND, "complete", None);
        let work = state.capture_live_work();
        let id = meeting.id.clone();
        assert!(state.generate_meeting_notes(meeting, true));
        drop(work.try_recv().unwrap());
        let root = core::state_dir();
        assert_eq!(
            core::recording_guard::eligibility(&root, &meeting_parts::inputs(&root), &id).unwrap(),
            core::recording_guard::Eligibility::Short
        );
        let request = state.pending_notes_submissions[&id].0.clone();
        state.parts_notes_requested(
            &id,
            &request,
            Ok(Some(core::notes::Submission {
                admission: core::notes::Admission::Skipped,
                wake: Ok(()),
            })),
        );
        assert!(!state.pending_notes_submissions.contains_key(&id));
        assert!(state.hex.notes_error.is_empty());
        assert_eq!(state.live.as_ref().unwrap().phase, Phase::Making);
        (state, id, work)
    }

    #[test]
    fn short_banner_offers_generation_only_on_the_queue_engine() {
        let _scope = crate::test_paths::scoped();
        let (mut state, _, _work) = skipped_short_state();
        state.ai_notes.settings = Some(core::notes::NotesSettings {
            engine: "scripts".into(),
            script: Some("hex-meeting-watch.ps1".into()),
            ..Default::default()
        });
        let view = |s: &State, _: &mut rune::Cx<State>| {
            crate::ui::notes_status::multipart_banner(
                s,
                s.live.as_ref().unwrap().session.as_ref().unwrap(),
                crate::ui::theme::palette(false),
            )
            .unwrap()
            .element
        };
        let mut rt = rune::Runtime::new(state, view, (360.0, 480.0), rune::Env::default());
        for (time, offered) in [(0.0, false), (1.0, true)] {
            if offered {
                rt.update(|s, _| s.ai_notes.settings.as_mut().unwrap().engine = "app".into());
            }
            rt.frame(time);
            assert!(
                rt.elements()
                    .iter()
                    .any(|e| e.text.as_deref() == Some("Too short for notes"))
            );
            assert_eq!(
                rt.elements()
                    .iter()
                    .any(|e| e.label.as_deref() == Some("Generate notes anyway")),
                offered
            );
        }
    }

    #[test]
    fn skipped_short_meeting_shows_the_override_instead_of_an_engine_failure() {
        let _scope = crate::test_paths::scoped();
        let (mut state, id, work) = skipped_short_state();
        let root = core::state_dir();
        state.ai_notes.settings = Some(core::notes::NotesSettings {
            engine: "off".into(),
            ..Default::default()
        });
        assert!(!crate::ui::notes_status::short_override(&state, &id));
        state.generate_short_notes(&id);
        assert!(work.try_recv().is_err());
        assert!(!core::recording_guard::is_kept(&root, &id));
        state.ai_notes.settings = Some(core::notes::NotesSettings {
            engine: "app".into(),
            ..Default::default()
        });
        let view = |s: &State, _: &mut rune::Cx<State>| {
            let banner = crate::ui::notes_status::multipart_banner(
                s,
                s.live.as_ref().unwrap().session.as_ref().unwrap(),
                crate::ui::theme::palette(false),
            )
            .unwrap();
            assert!(banner.generates);
            banner.element
        };
        let mut rt = rune::Runtime::new(state, view, (360.0, 480.0), rune::Env::default());
        rt.frame(0.0);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("Too short for notes"))
        );
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.label.as_deref() == Some("Generate notes anyway"))
        );
        rt.update(|s, _| s.generate_short_notes(&id));
        assert!(work.try_recv().is_ok());
    }

    #[test]
    fn format_failure_only_points_to_saved_words() {
        for words in [true, false] {
            let _scope = crate::test_paths::scoped();
            let (mut state, meeting) = state_with_paused_meeting();
            for id in [FIRST, SECOND] {
                write_part(
                    id,
                    "failed",
                    Some(&hound::Error::InvalidSampleFormat.to_string()),
                );
                if !words {
                    std::fs::remove_file(core::meetings_dir().join(id).join("transcript.ndjson"))
                        .unwrap();
                }
            }
            assert!(!state.generate_meeting_notes(meeting.clone(), true));
            assert!(state.notes_blocked_by_parts(&meeting.id));
            let expected = if words {
                "SideNote couldn't read the audio to generate notes. Open Transcript to see the saved text."
            } else {
                AUDIO_FORMAT
            };
            assert_eq!(state.hex.parts_notice.unwrap().1, expected);
        }
    }

    #[test]
    fn a_failed_part_is_left_out_and_the_user_is_told_why() {
        let _scope = crate::test_paths::scoped();
        let (mut state, meeting) = state_with_paused_meeting();
        write_part(FIRST, "failed", Some("no meeting audio was captured"));
        write_part(SECOND, "complete", None);
        state.generate_meeting_notes(meeting.clone(), true);
        let notice = state.hex.parts_notice.clone().expect("a notice");
        assert_eq!(notice.0, meeting.id);
        assert_eq!(
            notice.1,
            "Notes leave out a part that could not be used: no meeting audio was captured."
        );
        assert_eq!(state.hex.error, None);
        let saved = meeting_parts::read(&core::state_dir(), &meeting.id)
            .unwrap()
            .unwrap();
        assert_eq!(saved.parts.len(), 2);
    }

    #[test]
    fn an_interrupted_part_without_a_reason_gets_a_plain_fallback() {
        let _scope = crate::test_paths::scoped();
        let (mut state, meeting) = state_with_paused_meeting();
        write_part(FIRST, "complete", None);
        write_part(SECOND, "interrupted", None);
        state.generate_meeting_notes(meeting, true);
        assert_eq!(
            state.hex.parts_notice.map(|(_, text)| text).as_deref(),
            Some("Notes leave out a part that could not be used: the recorder saved no reason.")
        );
    }

    #[test]
    fn notes_are_refused_with_the_saved_reason_when_no_part_can_be_used() {
        let _scope = crate::test_paths::scoped();
        let (mut state, meeting) = state_with_paused_meeting();
        write_part(FIRST, "failed", Some("no meeting audio was captured"));
        write_part(SECOND, "transcribing", None);
        assert!(!state.generate_meeting_notes(meeting.clone(), true));
        assert_eq!(state.hex.error, Some(WAIT_FOR_PARTS));
        write_part(SECOND, "interrupted", None);
        assert!(!state.generate_meeting_notes(meeting.clone(), true));
        assert_eq!(
            state.hex.parts_notice,
            Some((
                meeting.id,
                "Notes can't be made: no meeting audio was captured.".to_string()
            ))
        );
        assert_eq!(state.hex.error, None);
    }

    #[test]
    fn a_part_still_recording_keeps_the_wait_message_even_with_a_failed_part() {
        let _scope = crate::test_paths::scoped();
        let (mut state, meeting) = state_with_paused_meeting();
        write_part(FIRST, "failed", Some("no meeting audio was captured"));
        write_part(SECOND, "transcribing", None);
        assert!(!state.generate_meeting_notes(meeting, true));
        assert_eq!(
            state.hex.error,
            Some("Wait for the recorder to finish all parts, then Generate notes again.")
        );
        assert_eq!(state.hex.parts_notice, None);
    }

    #[test]
    fn a_repair_that_failed_is_tried_again_when_generate_notes_is_pressed() {
        let _scope = crate::test_paths::scoped();
        const LOST: &str = "1765262402000-4000000";
        let root = core::state_dir();
        let mut meeting = Meeting::begin(&root, FIRST, 1_765_262_401_000).unwrap();
        meeting.pause(&root).unwrap();
        meeting.resume(&root, LOST, 1_765_262_402_000).unwrap();
        meeting.pause(&root).unwrap();
        let mut state = State::new();
        let mut live = Live::scene(Phase::Paused, None);
        live.session = Some(meeting.clone());
        state.live = Some(live);
        state.selected = Some(meeting.id.clone());
        write_part(FIRST, "complete", None);
        let folder = core::meetings_dir().join(LOST);
        std::fs::create_dir_all(&folder).unwrap();
        let track = |file| serde_json::json!({"file":file,"samples":0,"dropped_packets":0});
        let manifest = serde_json::json!({
            "schema_version": 1, "id": LOST, "title": "", "status": "recording",
            "created_at_ms": 1_765_262_402_000_i64, "system": track("system.wav"),
            "microphone": track("microphone.wav"),
        });
        std::fs::write(folder.join("manifest.json"), manifest.to_string()).unwrap();
        let mut wav =
            b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\0\0\0\0\0\0\0\0\x02\0\x10\0data\0\0\0\0"
                .to_vec();
        wav[24..28].copy_from_slice(&16_000u32.to_le_bytes());
        wav[28..32].copy_from_slice(&32_000u32.to_le_bytes());
        wav.extend([0u8; 32_000]);
        std::fs::write(folder.join("system.wav"), wav).unwrap();
        let blocker = folder.join("transcript.ndjson.tmp");
        std::fs::create_dir(&blocker).unwrap();

        assert!(!state.generate_meeting_notes(meeting.clone(), true));
        assert_eq!(
            state.hex.error,
            Some("Wait for the recorder to finish all parts, then Generate notes again.")
        );
        let status = || {
            let raw = std::fs::read(folder.join("manifest.json")).unwrap();
            serde_json::from_slice::<serde_json::Value>(&raw).unwrap()["status"].clone()
        };
        assert_eq!(status(), "recording");

        std::fs::remove_dir(&blocker).unwrap();
        state.hex.error = None;
        state.generate_meeting_notes(meeting, true);
        assert_eq!(status(), "complete");
        assert_eq!(state.hex.error, None);
        assert_eq!(state.hex.parts_notice, None);
    }

    fn empty_meeting_record(root: &Path) -> (String, PathBuf) {
        let mut meeting = Meeting::pending(root, 1_765_262_401_000).unwrap();
        meeting.pending_start_ms = None;
        meeting.save(root).unwrap();
        let _ = std::fs::remove_dir_all(meeting_parts::inputs(root).join(&meeting.id));
        let lock = root
            .join("local/meeting-parts")
            .join(format!("{}.lock", meeting.id));
        (meeting.id, lock)
    }

    #[test]
    fn empty_restore_busy_lock_reschedules_and_cleans_up_once_free() {
        let _scope = crate::test_paths::scoped();
        let root = core::state_dir();
        let (id, lock) = empty_meeting_record(&root);
        let held = std::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock)
            .unwrap();
        held.lock().unwrap();

        let mut state = State::new();
        state.hex.parts_restore_checked = false;
        state.parts_sync();
        assert_eq!(state.hex.error, None);
        assert!(!state.hex.parts_restore_checked);
        assert!(meeting_parts::read(&root, &id).unwrap().is_some());

        drop(held);
        state.parts_sync();
        assert_eq!(state.hex.error, None);
        assert!(state.hex.parts_restore_checked);
        assert!(meeting_parts::read(&root, &id).unwrap().is_none());
    }

    #[test]
    fn empty_restore_non_busy_error_marks_cleanup_failed() {
        let _scope = crate::test_paths::scoped();
        let root = core::state_dir();
        let (id, lock) = empty_meeting_record(&root);
        let _ = std::fs::remove_file(&lock);
        std::fs::create_dir_all(&lock).unwrap();

        let mut state = State::new();
        state.hex.parts_restore_checked = false;
        state.parts_sync();
        assert_eq!(
            state.hex.error,
            Some("Could not clean up an empty meeting.")
        );
        assert!(state.hex.parts_restore_checked);
        assert!(meeting_parts::read(&root, &id).unwrap().is_some());
    }

    #[test]
    fn engine_stop_leaves_paused_meeting_with_generate_and_resume_and_keeps_notes() {
        let _scope = crate::test_paths::scoped();
        let root = core::state_dir();
        let meeting = Meeting::begin(&root, FIRST, 1_765_262_401_000).unwrap();
        let id = meeting.id.clone();
        let mut state = State::new();
        let mut live = Live::scene(Phase::Recording, None);
        live.session = Some(meeting);
        state.live = Some(live);
        state.selected = Some(id.clone());
        state.live_notes = TextEdit::new("Synthetic typed note");

        state.live_stopped();

        assert_eq!(state.live.as_ref().unwrap().phase, Phase::Paused);
        assert_eq!(
            meeting_parts::read(&root, &id).unwrap().unwrap().phase,
            SavedPhase::Paused
        );
        assert_eq!(state.live_notes.text, "Synthetic typed note");
        assert_eq!(
            meeting_state::controls(&meeting_state::derive(&state, Some(&id)), None),
            vec![
                meeting_state::Control::Resume(id.clone()),
                meeting_state::Control::Generate(id),
            ]
        );
    }

    #[test]
    fn new_meeting_while_paused_queues_notes_for_old_meeting_once() {
        let _scope = crate::test_paths::scoped();
        let (mut state, meeting) = state_with_paused_meeting();
        let id = meeting.id.clone();
        write_part(FIRST, "complete", None);
        write_part(SECOND, "complete", None);
        state.live_notes = TextEdit::new("Synthetic typed note");
        let work = state.capture_live_work();
        assert!(hex::start_blocked(&state).is_some());

        state.new_meeting_continue();

        assert!(state.pending_notes_submissions.contains_key(&id));
        assert_eq!(state.pending_notes_submissions.len(), 1);
        assert!(work.try_recv().is_ok());
        assert!(matches!(
            work.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Empty)
        ));
        assert_eq!(state.live_notes.text, "Synthetic typed note");
        assert_eq!(state.live.as_ref().unwrap().phase, Phase::Making);
        assert_eq!(
            meeting_state::derive(&state, Some(&id)).state,
            meeting_state::MeetingState::Generating
        );
    }

    #[test]
    fn leave_live_keeps_typed_text_and_leaves_paused_meeting_resumable() {
        let _scope = crate::test_paths::scoped();
        let root = core::state_dir();
        let (mut state, meeting) = state_with_paused_meeting();
        let id = meeting.id.clone();
        state.store.root = root.clone();
        state.live_open = true;
        if let Some(live) = state.live.as_mut() {
            live.folder = Some(meeting_parts::inputs(&root).join(&id));
            live.notes_loaded = true;
        }
        state.live_notes = TextEdit::new("Synthetic typed note");

        state.leave_live();

        assert!(!state.live_open);
        assert_eq!(state.live_notes.text, "Synthetic typed note");
        assert_eq!(state.live.as_ref().unwrap().phase, Phase::Paused);
        assert_eq!(
            meeting_parts::read(&root, &id).unwrap().unwrap().phase,
            SavedPhase::Paused
        );
        assert_eq!(
            meeting_state::controls(&meeting_state::derive(&state, Some(&id)), None),
            vec![
                meeting_state::Control::Resume(id.clone()),
                meeting_state::Control::Generate(id),
            ]
        );
    }

    fn recovery_fixture() -> (tempfile::TempDir, PathBuf, String, State, Instant) {
        let temp = tempfile::tempdir().unwrap();
        let start_ms: i64 = 1_765_262_401_000;
        let id = format!("{start_ms}-1");
        let folder = temp.path().join(&id);
        std::fs::create_dir_all(&folder).unwrap();
        let manifest = serde_json::json!({
            "id": id,
            "status": "recording",
            "created_at_ms": start_ms,
        });
        std::fs::write(folder.join("manifest.json"), manifest.to_string()).unwrap();
        let mut status = crate::ui::ask_switch_tests::hex_engine_recording();
        let recording = status.recording.as_mut().unwrap();
        recording.id = None;
        recording.since = Some(std::time::UNIX_EPOCH + Duration::from_millis(start_ms as u64));
        let mut state = State::new();
        state.hex.status = Some(Ok(status));
        (temp, folder, id, state, Instant::now())
    }

    fn sample_recovery(state: &mut State, hex: &Path, base: Instant, tick: u64) -> Option<String> {
        state.hex.last_status_request = Some(base + Duration::from_secs(tick));
        state.growing_recovery_part(hex)
    }

    fn replace_with_new_file(target: &Path, bytes: &[u8]) {
        let replacement = target.with_extension("replacement");
        std::fs::write(&replacement, bytes).unwrap();
        std::fs::rename(&replacement, target).unwrap();
    }

    #[test]
    fn recovery_normal_growth_still_recovers() {
        let (temp, folder, id, mut state, base) = recovery_fixture();
        let mic = folder.join("microphone.wav");
        std::fs::write(&mic, [0; 44]).unwrap();

        assert_eq!(sample_recovery(&mut state, temp.path(), base, 1), None);
        std::fs::write(&mic, [0; 48]).unwrap();
        assert_eq!(
            sample_recovery(&mut state, temp.path(), base, 2).as_deref(),
            Some(id.as_str())
        );
    }

    #[test]
    fn recovery_swap_for_larger_file_does_not_count_as_growth() {
        let (temp, folder, id, mut state, base) = recovery_fixture();
        let mic = folder.join("microphone.wav");
        std::fs::write(&mic, [0; 44]).unwrap();

        assert_eq!(sample_recovery(&mut state, temp.path(), base, 1), None);
        replace_with_new_file(&mic, &[0; 128]);
        assert_eq!(sample_recovery(&mut state, temp.path(), base, 2), None);
        std::fs::write(&mic, [0; 132]).unwrap();
        assert_eq!(sample_recovery(&mut state, temp.path(), base, 3), None);
        std::fs::write(&mic, [0; 136]).unwrap();
        assert_eq!(
            sample_recovery(&mut state, temp.path(), base, 4).as_deref(),
            Some(id.as_str())
        );
    }

    #[test]
    fn recovery_shrink_then_first_regrowth_does_not_count() {
        let (temp, folder, id, mut state, base) = recovery_fixture();
        let sys = folder.join("system.wav");
        std::fs::write(&sys, [0; 100]).unwrap();

        assert_eq!(sample_recovery(&mut state, temp.path(), base, 1), None);
        std::fs::write(&sys, [0; 40]).unwrap();
        assert_eq!(sample_recovery(&mut state, temp.path(), base, 2), None);
        std::fs::write(&sys, [0; 60]).unwrap();
        assert_eq!(sample_recovery(&mut state, temp.path(), base, 3), None);
        std::fs::write(&sys, [0; 64]).unwrap();
        assert_eq!(
            sample_recovery(&mut state, temp.path(), base, 4).as_deref(),
            Some(id.as_str())
        );
    }

    #[test]
    fn recovery_growth_on_one_track_while_other_is_swapped_does_not_count() {
        let (temp, folder, id, mut state, base) = recovery_fixture();
        let mic = folder.join("microphone.wav");
        let sys = folder.join("system.wav");
        std::fs::write(&mic, [0; 44]).unwrap();
        std::fs::write(&sys, [0; 44]).unwrap();

        assert_eq!(sample_recovery(&mut state, temp.path(), base, 1), None);
        std::fs::write(&mic, [0; 48]).unwrap();
        replace_with_new_file(&sys, &[0; 96]);
        assert_eq!(sample_recovery(&mut state, temp.path(), base, 2), None);
        std::fs::write(&mic, [0; 52]).unwrap();
        assert_eq!(sample_recovery(&mut state, temp.path(), base, 3), None);
        std::fs::write(&mic, [0; 56]).unwrap();
        assert_eq!(
            sample_recovery(&mut state, temp.path(), base, 4).as_deref(),
            Some(id.as_str())
        );
    }

    #[test]
    fn timeout_restore_runs_scan_for_unmatched_pending_start() {
        let _scope = crate::test_paths::scoped();
        let root = core::state_dir();
        let hex = core::meetings_dir();
        let now = chrono::Utc::now().timestamp_millis();
        let started = now - 60_000;
        let saved = Meeting::pending(&root, started).unwrap();
        let unrelated_folder = hex.join("900-9");
        std::fs::create_dir_all(&unrelated_folder).unwrap();
        let manifest = serde_json::json!({
            "id": "900-9",
            "status": "complete",
            "created_at_ms": started + 26_000,
            "duration_ms": 1_000,
        });
        std::fs::write(unrelated_folder.join("manifest.json"), manifest.to_string()).unwrap();

        let mut state = State::new();
        state.config.features.annotations = false;
        state.live = None;
        state.live_open = false;
        state.hex.parts_restore_checked = false;
        state.hex.status = Some(Err(sidenote::hex_engine::HexError::Timeout));
        state.parts_sync();

        assert!(state.hex.parts_restore_checked);
        assert!(
            state
                .hex
                .restored_pending_starts
                .contains(&(saved.id.clone(), started))
        );
        let restored = state
            .live
            .as_ref()
            .and_then(|live| live.session.as_ref())
            .expect("pending start restored after clearing prior live session");
        assert_eq!(restored.id, saved.id);
        assert!(restored.parts.is_empty());
        assert_eq!(restored.pending_start_ms, Some(started));
        assert!(!meeting_parts::held_in(&root, &hex, "900-9").unwrap());
    }

    fn broken_lock_empty_record(root: &Path, started_ms: i64) -> String {
        let mut meeting = Meeting::pending(root, started_ms).unwrap();
        meeting.pending_start_ms = None;
        meeting.save(root).unwrap();
        let _ = std::fs::remove_dir_all(meeting_parts::inputs(root).join(&meeting.id));
        let lock = root
            .join("local/meeting-parts")
            .join(format!("{}.lock", meeting.id));
        let _ = std::fs::remove_file(&lock);
        std::fs::create_dir_all(&lock).unwrap();
        meeting.id
    }

    #[test]
    fn empty_restore_cleanup_failure_reports_fresh_error_alongside_recorded_session() {
        let _scope = crate::test_paths::scoped();
        let root = core::state_dir();
        let now = chrono::Utc::now().timestamp_millis();
        let first = broken_lock_empty_record(&root, now - 121_000);
        let mut state = State::new();
        state.config.features.annotations = false;
        state.hex.parts_restore_checked = false;
        state.parts_sync();
        assert!(state.live.is_none());
        assert_eq!(
            state.hex.error,
            Some("Could not clean up an empty meeting.")
        );
        assert!(meeting_parts::read(&root, &first).unwrap().is_some());

        write_part(FIRST, "complete", None);
        let mut valid = Meeting::begin(&root, FIRST, now - 120_000).unwrap();
        valid.pause(&root).unwrap();
        let second = broken_lock_empty_record(&root, now - 60_000);
        state.hex.error = None;
        state.hex.parts_restore_checked = false;
        state.parts_sync();

        assert_eq!(
            state
                .live
                .as_ref()
                .and_then(|live| live.session.as_ref())
                .map(|m| m.id.as_str()),
            Some(valid.id.as_str())
        );
        assert_eq!(
            state.hex.error,
            Some("Could not clean up an empty meeting.")
        );
        for id in [&first, &second] {
            assert!(meeting_parts::read(&root, id).unwrap().is_some());
            let lock = root.join("local/meeting-parts").join(format!("{id}.lock"));
            std::fs::remove_dir(lock).unwrap();
        }

        state.live = None;
        state.live_open = false;
        state.hex.error = None;
        state.hex.parts_restore_checked = false;
        state.parts_sync();
        assert_eq!(state.hex.error, None);
        for id in [&first, &second] {
            assert!(meeting_parts::read(&root, id).unwrap().is_none());
        }
    }

    #[test]
    fn restore_ranks_by_first_part_start_without_empty_candidates() {
        let _scope = crate::test_paths::scoped();
        let root = core::state_dir();
        let base: i64 = 1_765_262_400_000;
        let earlier_id = "1765262499000-1";
        let earlier_second = "1765262520000-1";
        let later_id = "1765262400000-2";
        for id in [earlier_id, earlier_second, later_id] {
            write_part(id, "complete", None);
        }
        let mut earlier = Meeting::begin(&root, earlier_id, base).unwrap();
        earlier.pause(&root).unwrap();
        earlier
            .resume(&root, earlier_second, base + 120_000)
            .unwrap();
        earlier.pause(&root).unwrap();
        let mut later = Meeting::begin(&root, later_id, base + 60_000).unwrap();
        later.pause(&root).unwrap();

        let mut state = State::new();
        state.config.features.annotations = false;
        state.hex.parts_restore_checked = false;
        state.parts_sync();
        assert_eq!(
            state
                .live
                .as_ref()
                .and_then(|live| live.session.as_ref())
                .map(|m| m.id.as_str()),
            Some(later.id.as_str())
        );

        let _newer_pending = Meeting::pending(&root, base + 240_000).unwrap();
        state.live = None;
        state.live_open = false;
        state.hex.parts_restore_checked = false;
        state.parts_sync();
        assert_eq!(
            state
                .live
                .as_ref()
                .and_then(|live| live.session.as_ref())
                .map(|m| m.id.as_str()),
            Some(later.id.as_str())
        );
    }

    #[test]
    fn set_wall_start_handles_pending_invalid_out_of_range_and_very_old_ids() {
        let before = DateTime::from_timestamp_millis(1_765_262_400_000)
            .unwrap()
            .with_timezone(&Local);
        let pending_ms = 1_765_262_460_000;
        let pending = Meeting {
            id: "1765262400000-1".into(),
            pending_start_ms: Some(pending_ms),
            ..Default::default()
        };
        let mut live = Live::new(Phase::Paused, HashSet::new());
        live.wall_start = before;
        set_wall_start(&mut live, &pending);
        assert_eq!(
            live.wall_start,
            DateTime::from_timestamp_millis(pending_ms)
                .unwrap()
                .with_timezone(&Local)
        );
        assert!(!live.is_exact());

        for id in [
            "invalid-1".to_string(),
            "99999999999999999999-1".to_string(),
            "-1000-1".to_string(),
            format!("{}-1", i64::MAX),
        ] {
            let meeting = Meeting {
                id,
                ..Default::default()
            };
            let mut live = Live::new(Phase::Paused, HashSet::new());
            live.wall_start = before;
            set_wall_start(&mut live, &meeting);
            assert_eq!(live.wall_start, before);
            assert!(!live.is_exact());
        }

        let very_old = Meeting {
            id: "100-1".into(),
            ..Default::default()
        };
        let mut live = Live::new(Phase::Paused, HashSet::new());
        live.wall_start = before;
        set_wall_start(&mut live, &very_old);
        assert_eq!(
            live.wall_start,
            DateTime::from_timestamp_millis(100)
                .unwrap()
                .with_timezone(&Local)
        );
        assert!(!live.is_exact());
    }

    #[test]
    fn status_cannot_downgrade_exact_start_and_saved_user_title_is_kept() {
        let _scope = crate::test_paths::scoped();
        let exact_ms = 1_765_262_400_000;
        let exact_at = DateTime::from_timestamp_millis(exact_ms)
            .unwrap()
            .with_timezone(&Local);
        let root = core::state_dir();
        let mut meeting = Meeting::begin(&root, FIRST, exact_ms).unwrap();
        meeting.pause(&root).unwrap();
        write_part(FIRST, "complete", None);

        let mut state = State::new();
        state.config.features.annotations = false;
        let folder = meeting_parts::inputs(&root).join(&meeting.id);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("manifest.json"),
            r#"{"title":"Quarterly roadmap review","title_source":"user"}"#,
        )
        .unwrap();
        std::fs::write(
            folder.join("english-summary.json"),
            r#"{"title":"Generated fallback title"}"#,
        )
        .unwrap();
        let mut saved = CatalogMeeting::load(&folder).unwrap();
        saved.id = meeting.id.clone();
        assert_eq!(saved.title, "Quarterly roadmap review");
        state.meetings.push(saved);
        state.selected = Some(meeting.id.clone());
        assert!(state.parts_select());
        {
            let live = state.live.as_ref().unwrap();
            assert!(live.is_exact());
            assert_eq!(live.wall_start, exact_at);
            assert_eq!(
                live.quick_title().as_deref(),
                Some("Quarterly roadmap review")
            );
        }

        let approx = crate::ui::ask_switch_tests::hex_engine_recording();
        assert!(approx.recording.as_ref().unwrap().since.is_none());
        assert!(approx.recording.as_ref().unwrap().elapsed_seconds.is_some());
        state.hex.status = Some(Ok(approx));
        assert!(matches!(hex::recording_start(&state), Some((_, false))));
        state.live_sync_start();
        {
            let live = state.live.as_ref().unwrap();
            assert!(live.is_exact());
            assert_eq!(live.wall_start, exact_at);
            assert_eq!(
                live.quick_title().as_deref(),
                Some("Quarterly roadmap review")
            );
        }

        let mut later_exact = crate::ui::ask_switch_tests::hex_engine_recording();
        later_exact.recording.as_mut().unwrap().since =
            Some(SystemTime::UNIX_EPOCH + Duration::from_millis((exact_ms + 3_600_000) as u64));
        state.hex.status = Some(Ok(later_exact));
        assert!(matches!(hex::recording_start(&state), Some((_, true))));
        state.live_sync_start();
        {
            let live = state.live.as_ref().unwrap();
            assert!(live.is_exact());
            assert_eq!(live.wall_start, exact_at);
            assert_eq!(
                live.quick_title().as_deref(),
                Some("Quarterly roadmap review")
            );
        }
    }
}
