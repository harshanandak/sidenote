//! Hooks for reconciling a Sidenote recording that ends in Hex, or with its app killed.

use super::{Event, State};
use sidenote::{
    core::{self, file_reads, meeting_parts},
    hex_engine::PROTOCOL,
};
use sidenote_recorder::{
    ASR_SAMPLE_RATE,
    folder::{MeetingFolder, MeetingManifest, MeetingStatus, TranscriptEntry, coalesce_transcript},
};
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Seek, Write},
    path::Path,
    time::{Instant, UNIX_EPOCH},
};

const MANIFEST_MAX: u64 = 1024 * 1024;
const ATTEMPTS: &str = "sidenote_recovery_attempts";
const SAVE_ERROR: &str = "Could not save that the recording ended.";

fn confirmed_part(state: &State) -> Option<(&str, &str)> {
    let live = state.live.as_ref()?;
    let meeting = live.session.as_ref()?;
    let part = meeting.parts.last().filter(|part| !part.id.is_empty())?;
    (live.phase == super::live::Phase::Recording
        && !live.start_failed
        && meeting.phase == meeting_parts::Phase::Recording
        && meeting.pending_start_ms.is_none())
    .then_some((meeting.id.as_str(), part.id.as_str()))
}

/// Scans have no terminal authority for an established recording. The built-in recorder
/// does: once it reports idle, the recording it held is over.
pub(super) fn owns_recording(state: &State) -> bool {
    confirmed_part(state).is_some() && !state.native_positive_idle()
}

/// The status pipeline checks ordering and records freshness using the request time.
/// Hex says nothing about a recording the built-in recorder holds, including when that
/// recorder's own status cannot be read.
pub(super) fn reconcile_accepted_status(state: &mut State, sent: Instant) {
    if state.hex.native_recorder.is_some() && !state.native_positive_idle() {
        return;
    }
    if state.hex_status_unknown() || state.hex_record_busy() || state.hex_start_unresolved(None) {
        return;
    }
    let Some(live) = state.live.as_ref() else {
        return;
    };
    if sent < live.began + super::live::START_WAIT {
        return;
    }
    let (Some((id, part)), Some(Ok(status))) = (confirmed_part(state), &state.hex.status) else {
        return;
    };
    if state.hex_stop_pending() || state.hex_has_finishing(id) {
        return;
    }
    let ended = match status.meeting_state.as_str() {
        "stopping" | "finishing" | "transcribing" | "idle" | "stopped" | "complete"
        | "finished" => true,
        "recording" => status
            .recording
            .as_ref()
            .and_then(|recording| recording.id.as_deref())
            .is_some_and(|observed| !observed.is_empty() && observed != part),
        _ => false,
    };
    if !ended || status.protocol != PROTOCOL {
        return;
    }
    let (id, part) = (id.to_owned(), part.to_owned());
    state.finish_progress();
    match meeting_parts::end_in_hex(&core::state_dir(), &id, &part) {
        Ok(Some(saved)) => {
            state.apply_hex_recording_end(saved);
            state.hex.error.take_if(|error| *error == SAVE_ERROR);
        }
        Ok(None) => {}
        Err(_) => state.hex.error = Some(SAVE_ERROR),
    }
}

/// Finishes the parts a killed app left open, so a restored meeting can make notes.
/// Runs before the restore, which reads each part's duration from its manifest.
pub(super) fn close_lost_parts(state: &mut State) {
    let restoring = !state.hex.parts_restore_checked
        && state
            .live
            .as_ref()
            .is_none_or(|live| live.session.is_none());
    if !restoring && !state.hex.repair_deferred {
        return;
    }
    let (events, waker) = (state.events_tx.clone(), state.waker.clone());
    let recovering = sidenote::recorder::wake_after_recovery(move || {
        let _ = events.send(Event::RecordingsRecovered);
        if let Some(waker) = waker {
            waker();
        }
    });
    let blocked = recovering || state.native_recording_active();
    let deferred = std::mem::replace(&mut state.hex.repair_deferred, blocked);
    if state.hex.repair_deferred {
        return;
    }
    let Ok((meetings, _)) = meeting_parts::list_undamaged(&core::state_dir()) else {
        return;
    };
    for meeting in &meetings {
        close_open_parts(meeting);
    }
    if deferred
        && let Some(live) = state.live.as_mut()
        && live.phase == super::live::Phase::Paused
        && let Some(meeting) = live.session.as_mut()
    {
        let _ = meeting.refresh(&core::meetings_dir());
    }
}

/// Tries the repair again for one meeting, when its Generate notes is pressed. A repair that
/// failed on a file error at startup would otherwise wait for the next restart.
pub(super) fn close_lost_meeting_parts(state: &State, meeting: &meeting_parts::Meeting) {
    if !state.native_recording_active() && !sidenote::recorder::recovering() {
        close_open_parts(meeting);
    }
}

fn close_open_parts(meeting: &meeting_parts::Meeting) {
    if meeting.phase == meeting_parts::Phase::Ended && meeting.terminal_reason.is_none() {
        return;
    }
    let hex = core::meetings_dir();
    for part in &meeting.parts {
        if let Err(error) = close_lost_part(&hex, &part.id) {
            sidenote::listener::log(&format!("could not close a lost recording: {error}"));
        }
    }
}

/// The manifest of a part this repair may finish, or whose saved words recovery left behind.
fn lost_manifest(folder: &Path, id: &str) -> Option<MeetingManifest> {
    let raw = file_reads::read(&folder.join("manifest.json"), MANIFEST_MAX).ok()?;
    let manifest: MeetingManifest = serde_json::from_slice(&raw).ok()?;
    let lost = if manifest.status == MeetingStatus::Interrupted {
        manifest.extra.contains_key("sidenote_recorder") || manifest.extra.contains_key(ATTEMPTS)
    } else {
        manifest.status.is_active() && !recorder_running(id, manifest.status)
    };
    (manifest.id == id && lost).then_some(manifest)
}

/// Leaves a part alone when its manifest or either track was not written by this recorder.
/// A part that recovery already tried stays interrupted, and a track it could not read is skipped.
/// An interrupted part gets its live words only when it has no saved transcript: an empty one is
/// a finished result, such as a new transcript in which nobody spoke.
/// Both tracks are checked before either is changed, and the manifest is written last.
/// The kill may have cut the last transcript line short, even inside a character.
/// Leftover temporary files go first, because the writer would follow a link there.
fn close_lost_part(hex: &Path, id: &str) -> io::Result<()> {
    let folder = hex.join(id);
    let linked = |path: &Path| path.symlink_metadata().is_ok_and(|m| !m.is_file());
    if lost_manifest(&folder, id).is_none() || linked(&folder.join("active.lock")) {
        return Ok(());
    }
    let out = match MeetingFolder::claim(folder.clone()) {
        Ok(out) => out,
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
        Err(e) => return Err(e),
    };
    let Some(mut manifest) = lost_manifest(&folder, id) else {
        return Ok(());
    };
    if manifest.status == MeetingStatus::Interrupted {
        if !folder.join("transcript.ndjson").try_exists()? {
            save_live(&folder, &out)?;
        }
        return Ok(());
    }
    let tried = manifest.extra.contains_key(ATTEMPTS);
    let mut duration_ms = 0;
    let mut ended_at_ms = manifest.created_at_ms;
    let mut tracks = Vec::new();
    for (name, track) in [
        ("system.wav", &mut manifest.system),
        ("microphone.wav", &mut manifest.microphone),
    ] {
        match Wav::open(&folder.join(name), track.sample_rate) {
            Ok(Some(wav)) => tracks.push((wav, track)),
            Ok(None) if tried => {}
            Ok(None) => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    for name in ["manifest.json.tmp", "transcript.ndjson.tmp"] {
        match std::fs::remove_file(folder.join(name)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
    }
    for (wav, track) in tracks {
        track.sample_rate = Some(wav.rate);
        track.samples = wav.samples;
        duration_ms = duration_ms.max(wav.samples * 1_000 / u64::from(wav.rate));
        ended_at_ms = ended_at_ms.max(wav.written_ms);
        wav.finish()?;
    }
    let live_only = save_live(&folder, &out)?;
    manifest.ended_at_ms = Some(ended_at_ms);
    manifest.duration_ms = Some(duration_ms);
    if duration_ms > 0 && tried {
        manifest.status = MeetingStatus::Interrupted;
        manifest.error = Some("Automatic transcription failed. Try transcribing again.".into());
    } else if duration_ms > 0 {
        manifest.status = MeetingStatus::Complete;
        if live_only {
            manifest
                .extra
                .insert(core::retranscribe::LIVE_ONLY.into(), true.into());
        }
    } else {
        manifest.status = MeetingStatus::Failed;
        manifest.error = Some("no meeting audio was captured".into());
    }
    out.write_manifest(&manifest)
}

fn save_live(folder: &Path, out: &MeetingFolder) -> io::Result<bool> {
    match file_reads::read(&folder.join("transcript.ndjson"), file_reads::STORE_MAX) {
        Ok(raw)
            if raw.split(|b| *b == b'\n').any(|line| {
                serde_json::from_slice::<serde_json::Value>(line)
                    .is_ok_and(|v| v["text"].as_str().is_some_and(|t| !t.trim().is_empty()))
            }) =>
        {
            return Ok(false);
        }
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    match std::fs::remove_file(folder.join("transcript.ndjson.tmp")) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let path = folder.join("transcript.rolling.ndjson");
    let live = match file_reads::read(&path, file_reads::STORE_MAX) {
        Ok(live) => live,
        Err(error) if error.kind() == io::ErrorKind::NotFound => [].into(),
        Err(error) => return Err(error),
    };
    let mut entries: Vec<TranscriptEntry> = live
        .split(|byte| *byte == b'\n')
        .filter_map(|line| serde_json::from_slice(line).ok())
        .collect();
    if entries.is_empty() && folder.join("transcript.ndjson").exists() {
        return Ok(false);
    }
    entries.sort_by_key(|entry| entry.start_ms);
    out.finalize_transcript(&coalesce_transcript(entries))?;
    Ok(true)
}

/// Recording ids end in the recorder's process id. Windows reuses those quickly, so
/// there `Wav::open` decides instead, by refusing a track another process is writing.
/// The tracks are already closed while the transcript is finished, so that state always
/// checks the id; a reused one only delays the repair to a later start.
fn recorder_running(id: &str, status: MeetingStatus) -> bool {
    (!cfg!(windows) || status == MeetingStatus::Transcribing)
        && id
            .rsplit_once('-')
            .and_then(|(_, pid)| pid.parse().ok())
            .is_some_and(|pid| {
                pid != std::process::id() && sidenote::platform::process_running(pid)
            })
}

/// A mono 16-bit track whose header sizes were never filled in.
struct Wav {
    file: File,
    rate: u32,
    samples: u64,
    written_ms: u64,
}

impl Wav {
    const HEADER: u64 = 44;

    /// `None` for a link, or a file that does not start with the header the recorder writes
    /// first. An empty file is accepted.
    fn open(path: &Path, rate: Option<u32>) -> io::Result<Option<Self>> {
        let mut options = OpenOptions::new();
        options.read(true).write(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
            options
                .share_mode(1)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        }
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NOFOLLOW);
        file_reads::checked_metadata(path)?;
        let file = options.open(path)?;
        let info = file.metadata()?;
        if !file_reads::regular(&info) || Self::links(&file)? != 1 {
            return Ok(None);
        }
        let mut head = Vec::new();
        (&file).take(Self::HEADER).read_to_end(&mut head)?;
        let mut rate = rate.unwrap_or(ASR_SAMPLE_RATE);
        if !head.is_empty() {
            let Some(found) = head.get(24..28) else {
                return Ok(None);
            };
            rate = u32::from_le_bytes([found[0], found[1], found[2], found[3]]);
            let expected = Self::header(rate, 0);
            if head.len() != expected.len()
                || head[..4] != expected[..4]
                || head[8..40] != expected[8..40]
            {
                return Ok(None);
            }
        }
        if rate == 0 {
            return Ok(None);
        }
        let written_ms = info
            .modified()?
            .duration_since(UNIX_EPOCH)
            .map_or(0, |at| at.as_millis() as u64);
        Ok(Some(Self {
            file,
            rate,
            samples: info.len().saturating_sub(Self::HEADER) / 2,
            written_ms,
        }))
    }

    #[cfg(unix)]
    fn links(file: &File) -> io::Result<u64> {
        Ok(std::os::unix::fs::MetadataExt::nlink(&file.metadata()?))
    }

    #[cfg(windows)]
    fn links(file: &File) -> io::Result<u64> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::GetFileInformationByHandle;
        // SAFETY: the struct is plain integers, and the handle stays open for the call.
        let (ok, info) = unsafe {
            let mut info = std::mem::zeroed();
            let ok = GetFileInformationByHandle(file.as_raw_handle(), &mut info);
            (ok, info)
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(info.nNumberOfLinks.into())
    }

    fn header(rate: u32, data: u32) -> [u8; 44] {
        let mut head =
            *b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\0\0\0\0\0\0\0\0\x02\0\x10\0data\0\0\0\0";
        head[4..8].copy_from_slice(&data.saturating_add(36).to_le_bytes());
        head[24..28].copy_from_slice(&rate.to_le_bytes());
        head[28..32].copy_from_slice(&rate.wrapping_mul(2).to_le_bytes());
        head[40..].copy_from_slice(&data.to_le_bytes());
        head
    }

    fn finish(mut self) -> io::Result<()> {
        let data = self.samples * 2;
        self.file.set_len(Self::HEADER + data)?;
        self.file.rewind()?;
        let data = u32::try_from(data).unwrap_or(u32::MAX);
        self.file.write_all(&Self::header(self.rate, data))?;
        self.file.sync_all()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_recorders_own_tracks_are_repaired() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("system.wav");
        let mut stereo = Wav::header(16_000, 0).to_vec();
        stereo[22] = 2;
        stereo.extend([0; 64]);
        for (bytes, samples) in [
            (Vec::new(), Some(0)),
            ([&Wav::header(48_000, 0)[..], &[0; 64]].concat(), Some(32)),
            (stereo, None),
            (vec![b'x'; 108], None),
            (b"RIFF".to_vec(), None),
        ] {
            std::fs::write(&path, &bytes).unwrap();
            let found = Wav::open(&path, None).unwrap().map(|wav| wav.samples);
            assert_eq!(found, samples);
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
        }
    }

    #[test]
    fn a_repair_never_writes_through_a_link() {
        let root = tempfile::tempdir().unwrap();
        let outside = root.path().join("outside.wav");
        let id = format!("100-{}", std::process::id());
        let part = root.path().join(&id);
        std::fs::create_dir(&part).unwrap();
        let track = |file| serde_json::json!({"file":file,"samples":0,"dropped_packets":0});
        let manifest = serde_json::json!({
            "schema_version": 1, "id": id, "title": "", "status": "recording",
            "created_at_ms": 100, "system": track("system.wav"),
            "microphone": track("microphone.wav"),
        })
        .to_string();
        std::fs::write(part.join("manifest.json"), &manifest).unwrap();
        std::fs::write(part.join("system.wav"), Wav::header(16_000, 0)).unwrap();
        std::fs::write(&outside, b"").unwrap();
        let track = part.join("microphone.wav");
        let check = || {
            let _ = close_lost_part(root.path(), &id);
            assert_eq!(std::fs::read(&outside).unwrap(), b"");
            assert_eq!(
                std::fs::read(part.join("manifest.json")).unwrap(),
                manifest.as_bytes()
            );
        };
        std::fs::hard_link(&outside, &track).unwrap();
        check();
        #[cfg(unix)]
        {
            std::fs::remove_file(&track).unwrap();
            std::os::unix::fs::symlink(&outside, &track).unwrap();
            check();
        }
        std::fs::remove_file(&track).unwrap();
        for name in ["manifest.json.tmp", "transcript.ndjson.tmp"] {
            std::fs::hard_link(&outside, part.join(name)).unwrap();
        }
        close_lost_part(root.path(), &id).unwrap();
        assert_eq!(std::fs::read(&outside).unwrap(), b"");
        assert_ne!(
            std::fs::read(part.join("manifest.json")).unwrap(),
            manifest.as_bytes()
        );
    }

    #[test]
    fn a_part_another_process_is_still_transcribing_is_left_alone() {
        let mut command = std::process::Command::new("sort");
        command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null());
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000);
        let mut recorder = command.spawn().unwrap();
        let id = format!("100-{}", recorder.id());
        let running = recorder_running(&id, MeetingStatus::Transcribing);
        recorder.kill().unwrap();
        recorder.wait().unwrap();
        assert!(running);
        assert!(!recorder_running(&id, MeetingStatus::Transcribing));
    }
}
