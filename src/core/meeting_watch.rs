//! Opt-in listener checks. The file probe measures whether growing WAVs are readable for a future
//! process-during-the-meeting design; it never reads audio samples.
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
#[cfg(windows)]
use std::{fs::OpenOptions, os::windows::fs::OpenOptionsExt};
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
};

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Labs {
    pub language_detection: bool,
    pub after_stop_language_routing: bool,
    pub language_detection_settings: super::lid::Settings,
    pub stop_forgotten_recordings: bool,
    pub silence_minutes: SilenceMinutes,
    pub measure_recording_files: bool,
    pub process_meeting_windows: bool,
}
impl Default for Labs {
    fn default() -> Self {
        Self {
            language_detection: false,
            after_stop_language_routing: super::meeting_router::DEFAULT_CPU_PASSES,
            language_detection_settings: Default::default(),
            stop_forgotten_recordings: false,
            silence_minutes: Default::default(),
            measure_recording_files: false,
            process_meeting_windows: false,
        }
    }
}
#[derive(Clone, Copy, Default, Serialize, Deserialize)]
#[serde(try_from = "u64", into = "u64")]
pub enum SilenceMinutes {
    Ten,
    #[default]
    Twenty,
    Thirty,
    Sixty,
}
impl TryFrom<u64> for SilenceMinutes {
    type Error = &'static str;
    fn try_from(value: u64) -> Result<Self, Self::Error> {
        match value {
            10 => Ok(Self::Ten),
            20 => Ok(Self::Twenty),
            30 => Ok(Self::Thirty),
            60 => Ok(Self::Sixty),
            _ => Err("Choose 10, 20, 30 or 60 minutes"),
        }
    }
}
impl From<SilenceMinutes> for u64 {
    fn from(value: SilenceMinutes) -> Self {
        value.minutes()
    }
}
impl SilenceMinutes {
    pub fn minutes(self) -> u64 {
        match self {
            Self::Ten => 10,
            Self::Twenty => 20,
            Self::Thirty => 30,
            Self::Sixty => 60,
        }
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.bytes().any(|b| b.is_ascii_digit())
        && id.bytes().all(|b| b.is_ascii_digit() || b == b'-')
}
pub(crate) fn shared_read(path: &Path) -> io::Result<File> {
    #[cfg(windows)]
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    #[cfg(not(windows))]
    let file = super::file_reads::nofollow(path)?;
    if !super::file_reads::regular(&file.metadata()?) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(file)
}

#[derive(Clone, Copy, Default, Serialize)]
struct Counts {
    words: u64,
    lines: u64,
}
fn rolling_counts(folder: &Path, words: bool) -> io::Result<Counts> {
    let file = match shared_read(&folder.join("transcript.rolling.ndjson")) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Counts::default()),
        Err(e) => return Err(e),
    };
    let size = file.metadata()?.len();
    if size > super::live::ROLLING_MAX_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    if !words {
        let mut reader = file.take(size);
        let mut buffer = [0; 8192];
        let mut lines = 0;
        loop {
            let count = reader.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            lines += buffer[..count].iter().filter(|b| **b == b'\n').count() as u64;
        }
        return Ok(Counts { words: 0, lines });
    }
    let mut reader = BufReader::new(file.take(size));
    let mut line = Vec::new();
    let mut counts = Counts::default();
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 {
            break;
        }
        counts.lines += u64::from(line.ends_with(b"\n"));
        #[derive(Deserialize)]
        struct Text {
            text: Option<String>,
        }
        // An unfinished write makes the count unknown and resets the silence timer.
        let value: Text = serde_json::from_slice(&line)?;
        counts.words += value
            .text
            .as_deref()
            .map_or(0, |t| t.split_whitespace().count() as u64);
    }
    Ok(counts)
}

#[derive(Default)]
struct SilenceTimer {
    baseline: Option<(String, u64, Duration)>,
}
impl SilenceTimer {
    fn check(&mut self, recording: Option<(&str, u64)>, now: Duration, minutes: u64) -> bool {
        let Some((id, words)) = recording else {
            self.baseline = None;
            return false;
        };
        let Some((old_id, old_words, since)) = &self.baseline else {
            self.baseline = Some((id.into(), words, now));
            return false;
        };
        if old_id != id || *old_words != words {
            self.baseline = Some((id.into(), words, now));
            return false;
        }
        now.saturating_sub(*since) >= Duration::from_secs(minutes * 60)
    }
}

#[derive(Clone, Serialize)]
pub(crate) struct WavHeader {
    pub(crate) riff_bytes: u32,
    pub(crate) format_tag: u16,
    pub(crate) encoding_tag: u16,
    pub(crate) channels: u16,
    pub(crate) sample_rate: u32,
    pub(crate) byte_rate: u32,
    pub(crate) block_align: u16,
    pub(crate) bits_per_sample: u16,
    pub(crate) declared_data_bytes: u32,
    pub(crate) data_offset: u64,
    pub(crate) visible_data_bytes: u64,
    /// Complete sample frames per channel, ignoring an incomplete final frame.
    pub(crate) sample_count: u64,
    pub(crate) trailing_bytes: u64,
}
pub(crate) fn wav_header(reader: &mut (impl Read + Seek), length: u64) -> io::Result<WavHeader> {
    let mut riff = [0; 12];
    reader.read_exact(&mut riff)?;
    if &riff[..4] != b"RIFF" || &riff[8..] != b"WAVE" {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut fmt = None;
    let mut encoding_tag = 0;
    let mut offset = 12u64;
    // Read format metadata, including the extensible subtype. Unknown chunks are skipped.
    while offset <= 64 * 1024 && offset.saturating_add(8) <= length {
        reader.seek(SeekFrom::Start(offset))?;
        let mut chunk = [0; 8];
        reader.read_exact(&mut chunk)?;
        let size = u32::from_le_bytes(chunk[4..8].try_into().unwrap());
        offset += 8;
        if &chunk[..4] == b"data" {
            let f: [u8; 16] = fmt.ok_or(io::ErrorKind::InvalidData)?;
            let u16_at = |i| u16::from_le_bytes([f[i], f[i + 1]]);
            let u32_at = |i| u32::from_le_bytes(f[i..i + 4].try_into().unwrap());
            let block_align = u16_at(12);
            if block_align == 0 || u16_at(2) == 0 || u16_at(14) == 0 || u32_at(4) == 0 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let visible = length.saturating_sub(offset);
            return Ok(WavHeader {
                riff_bytes: u32::from_le_bytes(riff[4..8].try_into().unwrap()),
                format_tag: u16_at(0),
                encoding_tag,
                channels: u16_at(2),
                sample_rate: u32_at(4),
                byte_rate: u32_at(8),
                block_align,
                bits_per_sample: u16_at(14),
                declared_data_bytes: size,
                data_offset: offset,
                visible_data_bytes: visible,
                sample_count: visible / u64::from(block_align),
                trailing_bytes: visible % u64::from(block_align),
            });
        }
        if &chunk[..4] == b"fmt " {
            if size < 16 || offset + 16 > length {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            let mut bytes = [0; 16];
            reader.read_exact(&mut bytes)?;
            encoding_tag = u16::from_le_bytes(bytes[..2].try_into().unwrap());
            if encoding_tag == 0xfffe {
                if size < 40 || offset + 40 > length {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                let mut extension = [0; 24];
                reader.read_exact(&mut extension)?;
                let guid_tail = [0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71];
                if u16::from_le_bytes(extension[..2].try_into().unwrap()) < 22
                    || extension[10..] != guid_tail
                {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                encoding_tag = u16::from_le_bytes(extension[8..10].try_into().unwrap());
            }
            fmt = Some(bytes);
        }
        offset += u64::from(size) + u64::from(size % 2);
    }
    Err(io::ErrorKind::InvalidData.into())
}

#[derive(Clone, Serialize)]
struct Track {
    file_length: Option<u64>,
    open_succeeded: bool,
    open_error_kind: Option<String>,
    header_error_kind: Option<String>,
    header: Option<WavHeader>,
}
fn inspect_track(path: &Path, open: &mut impl FnMut(&Path) -> io::Result<File>) -> Track {
    let mut track = Track {
        file_length: None,
        open_succeeded: false,
        open_error_kind: None,
        header_error_kind: None,
        header: None,
    };
    match open(path) {
        Ok(mut file) => {
            track.open_succeeded = true;
            let result = file.metadata().and_then(|meta| {
                track.file_length = Some(meta.len());
                wav_header(&mut file, meta.len())
            });
            match result {
                Ok(header) => track.header = Some(header),
                Err(e) => track.header_error_kind = Some(format!("{:?}", e.kind())),
            }
        }
        Err(e) => {
            track.file_length = fs::metadata(path).ok().map(|m| m.len());
            track.open_error_kind = Some(format!("{:?}", e.kind()));
        }
    }
    track
}
#[derive(Clone, Serialize)]
struct Sample {
    at_ms: i64,
    rolling_line_count: Option<u64>,
    rolling_error_kind: Option<String>,
    directory_error_kind: Option<String>,
    tracks: BTreeMap<String, Track>,
}
fn sample(folder: &Path, open: &mut impl FnMut(&Path) -> io::Result<File>) -> Sample {
    let counts = rolling_counts(folder, false);
    let mut names: BTreeSet<String> = ["microphone.wav".into(), "system.wav".into()].into();
    let mut directory_error_kind = None;
    match fs::read_dir(folder) {
        Ok(entries) => {
            for entry in entries {
                match entry {
                    Ok(entry)
                        if entry
                            .path()
                            .extension()
                            .is_some_and(|e| e.eq_ignore_ascii_case("wav")) =>
                    {
                        names.insert(entry.file_name().to_string_lossy().into_owned());
                    }
                    Err(e) => directory_error_kind = Some(format!("{:?}", e.kind())),
                    _ => (),
                }
            }
        }
        Err(e) => directory_error_kind = Some(format!("{:?}", e.kind())),
    }
    Sample {
        at_ms: chrono::Utc::now().timestamp_millis(),
        rolling_line_count: counts.as_ref().ok().map(|c| c.lines),
        rolling_error_kind: counts.err().map(|e| format!("{:?}", e.kind())),
        directory_error_kind,
        tracks: names
            .into_iter()
            .map(|name| {
                let track = inspect_track(&folder.join(&name), open);
                (name, track)
            })
            .collect(),
    }
}
#[derive(Serialize)]
struct Comparison {
    last_file_length: Option<u64>,
    final_file_length: Option<u64>,
    file_length_delta: Option<i128>,
    last_sample_count: Option<u64>,
    final_sample_count: Option<u64>,
    sample_count_delta: Option<i128>,
}
#[derive(Serialize)]
struct Probe {
    schema: u32,
    meeting_id: String,
    samples: Vec<Sample>,
    final_sample: Option<Sample>,
    comparison: BTreeMap<String, Comparison>,
}
impl Probe {
    fn new(id: &str) -> Self {
        Self {
            schema: 1,
            meeting_id: id.into(),
            samples: Vec::new(),
            final_sample: None,
            comparison: BTreeMap::new(),
        }
    }
    fn finish(&mut self, final_sample: Sample) {
        for (name, track) in &final_sample.tracks {
            let last = self.samples.last().and_then(|s| s.tracks.get(name));
            let last_length = last.and_then(|t| t.file_length);
            let last_count = last.and_then(|t| t.header.as_ref()).map(|h| h.sample_count);
            let final_count = track.header.as_ref().map(|h| h.sample_count);
            self.comparison.insert(
                name.clone(),
                Comparison {
                    last_file_length: last_length,
                    final_file_length: track.file_length,
                    file_length_delta: last_length
                        .zip(track.file_length)
                        .map(|(a, b)| i128::from(b) - i128::from(a)),
                    last_sample_count: last_count,
                    final_sample_count: final_count,
                    sample_count_delta: last_count
                        .zip(final_count)
                        .map(|(a, b)| i128::from(b) - i128::from(a)),
                },
            );
        }
        self.final_sample = Some(final_sample);
    }
    fn save(&self, state: &Path) -> io::Result<()> {
        let Some(_claim) = super::meeting_delete::claim_write(state, &self.meeting_id)? else {
            return Ok(());
        };
        super::store_io::write(
            &state
                .join("local/probe")
                .join(format!("{}.json", self.meeting_id)),
            self,
        )
    }
}

pub(crate) fn recording_id(
    status: &crate::hex_engine::EngineState,
    meetings: &Path,
    explicit_only: bool,
) -> Option<String> {
    if status.meeting_state != "recording" || status.dictating != Some(false) {
        return None;
    }
    let recording = status.recording.as_ref()?;
    let id = match &recording.id {
        Some(id) => id.clone(),
        None => {
            // Capable pins never infer a folder from the clock alone.
            if explicit_only {
                return None;
            }
            let start_ms = recording
                .since?
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?
                .as_millis()
                .try_into()
                .ok()?;
            super::live::find_folder(meetings, None, Some(start_ms))?
                .file_name()?
                .to_str()?
                .to_owned()
        }
    };
    valid_id(&id).then_some(id)
}
#[derive(Default)]
struct Watch {
    timer: SilenceTimer,
    next_silence: Duration,
    probe: Option<(PathBuf, Probe)>,
    attempted: BTreeSet<String>,
    /// Capable pins never infer the recording folder from the clock.
    explicit_only: bool,
}
impl Watch {
    fn finished(&mut self, id: &str, state: &Path) {
        if self.probe.as_ref().is_some_and(|(_, p)| p.meeting_id == id) {
            let (folder, mut probe) = self.probe.take().unwrap();
            let mut final_sample = sample(&folder, &mut shared_read);
            if let Some(last) = probe.samples.last() {
                for name in last.tracks.keys() {
                    final_sample
                        .tracks
                        .entry(name.clone())
                        .or_insert_with(|| inspect_track(&folder.join(name), &mut shared_read));
                }
            }
            probe.finish(final_sample);
            let _ = probe.save(state);
        }
    }
    fn tick(
        &mut self,
        labs: &Labs,
        status: Option<&crate::hex_engine::EngineState>,
        (state, meetings): (&Path, &Path),
        now: Duration,
        mut stop: impl FnMut(&str) -> bool,
        mut log: impl FnMut(&str),
    ) {
        if !labs.measure_recording_files {
            self.probe = None;
        }
        let id = status.and_then(|status| recording_id(status, meetings, self.explicit_only));
        let id = id.as_deref();
        if let Some(status) = status
            && matches!(
                status.meeting_state.as_str(),
                "idle" | "stopped" | "complete" | "finished"
            )
            && let Some((_, probe)) = &self.probe
        {
            self.finished(&probe.meeting_id.clone(), state);
        }
        if labs.measure_recording_files
            && let Some(id) = id
        {
            let folder = meetings.join(id);
            if self.probe.as_ref().is_some_and(|(_, p)| p.meeting_id != id) {
                let previous = self.probe.as_ref().unwrap().1.meeting_id.clone();
                self.finished(&previous, state);
            }
            let (folder, probe) = self.probe.get_or_insert_with(|| (folder, Probe::new(id)));
            probe.samples.push(sample(folder, &mut shared_read));
            let _ = probe.save(state);
        }
        if !labs.stop_forgotten_recordings || id.is_none() {
            self.timer.baseline = None;
            self.next_silence = now;
            return;
        }
        if now < self.next_silence {
            return;
        }
        self.next_silence = now + Duration::from_secs(60);
        let id = id.unwrap();
        let counts = rolling_counts(&meetings.join(id), true);
        let minutes = labs.silence_minutes.minutes();
        if !self
            .timer
            .check(counts.ok().map(|c| (id, c.words)), now, minutes)
        {
            return;
        }
        if self.attempted.contains(id) {
            return;
        }
        let Ok(Some(claim)) = super::meeting_delete::claim_write(state, id) else {
            return;
        };
        self.attempted.insert(id.into());
        let marker = state.join("local/auto-stop").join(format!("{id}.json"));
        // Persist the attempt before invoking Hex, including across listener restarts.
        let published = !marker.exists() && super::store_io::write(&marker, &true).is_ok();
        drop(claim);
        if published && stop(id) {
            log(&format!(
                "auto-stopped meeting {id} after {minutes} min without new words"
            ));
        }
    }
}

#[cfg(any(windows, test))]
const DEFERRED_RETRY_DELAY: Duration = Duration::from_secs(5);
#[cfg(any(windows, test))]
const DEFERRED_BUSY_MAX_DELAY: Duration = Duration::from_secs(30);

#[cfg(any(windows, test))]
#[derive(Default)]
struct DeferredOutcome {
    deferred: BTreeMap<String, String>,
    busy: BTreeSet<String>,
    delivered: BTreeSet<String>,
    retry: BTreeSet<String>,
    failed: bool,
}

#[cfg(any(windows, test))]
fn handoff_for_drain(
    id: &str,
    handoff: impl FnOnce(&str) -> io::Result<crate::listener::completion::Acceptance>,
    busy: &mut BTreeSet<String>,
    delivered: &mut BTreeSet<String>,
    log: fn(&str),
) -> io::Result<()> {
    let outcome = match handoff(id) {
        Ok(outcome) => outcome,
        Err(error) => {
            log(&format!("completion handoff {id}: {error:?}"));
            busy.insert(id.to_owned());
            return Err(io::ErrorKind::WouldBlock.into());
        }
    };
    if outcome == crate::listener::completion::Acceptance::DeferredBusy {
        busy.insert(id.to_owned());
    }
    let result = outcome.acknowledge();
    if result.is_ok() {
        delivered.insert(id.to_owned());
    }
    result
}

/// Tracks completion-handoff retries without starving targeted IDs behind a failing full pass
/// or dropping unresolved capture retries across full passes.
#[cfg(any(windows, test))]
struct CompletionRetries {
    pending: BTreeMap<String, String>,
    parked: BTreeMap<String, String>,
    capture_retries: BTreeSet<String>,
    full_retry: bool,
    delay: Duration,
    due: Option<Instant>,
}

#[cfg(any(windows, test))]
impl CompletionRetries {
    fn new() -> Self {
        Self {
            pending: BTreeMap::new(),
            parked: BTreeMap::new(),
            capture_retries: BTreeSet::new(),
            full_retry: false,
            delay: DEFERRED_RETRY_DELAY,
            due: None,
        }
    }

    fn next_due(&self) -> Option<Instant> {
        self.due
    }

    fn apply_full(&mut self, outcome: DeferredOutcome, now: Instant) {
        if !outcome.failed {
            self.parked.clear();
            self.full_retry = false;
            for id in &outcome.delivered {
                self.capture_retries.remove(id);
            }
            for id in outcome.deferred.keys() {
                self.capture_retries.remove(id);
            }
            self.pending = outcome.deferred;
            for id in &self.capture_retries {
                self.pending.entry(id.clone()).or_default();
            }
            self.delay = DEFERRED_RETRY_DELAY;
            if self.pending.is_empty() {
                self.due = None;
            } else {
                let next = now + self.delay;
                self.due = Some(
                    self.due
                        .filter(|&existing| existing > now)
                        .map_or(next, |existing| existing.min(next)),
                );
            }
        } else {
            self.full_retry = true;
            let next = now + DEFERRED_RETRY_DELAY;
            if self
                .due
                .filter(|&existing| existing > now)
                .is_none_or(|existing| next < existing)
            {
                self.delay = DEFERRED_RETRY_DELAY;
                self.due = Some(next);
            }
        }
    }

    fn apply_targeted(&mut self, ids: &BTreeSet<String>, outcome: DeferredOutcome, now: Instant) {
        for id in ids {
            self.parked.remove(id);
            self.pending.remove(id);
            if !outcome.retry.contains(id) {
                self.capture_retries.remove(id);
            }
        }
        for id in outcome.retry {
            self.capture_retries.insert(id);
        }
        let had_new_deferred = !outcome.deferred.is_empty();
        for (id, rev) in outcome.deferred {
            self.pending.insert(id, rev);
        }
        if self.full_retry {
            if self.due.is_none() {
                self.delay = DEFERRED_RETRY_DELAY;
                self.due = Some(now + self.delay);
            }
        } else if self.pending.is_empty() {
            self.delay = DEFERRED_RETRY_DELAY;
            self.due = None;
        } else if self.due.is_none() {
            self.delay = DEFERRED_RETRY_DELAY;
            self.due = Some(now + self.delay);
        } else if had_new_deferred {
            let next = now + DEFERRED_RETRY_DELAY;
            if self.due.is_some_and(|existing| next < existing) {
                self.delay = DEFERRED_RETRY_DELAY;
                self.due = Some(next);
            }
        }
    }

    fn on_timer_due(
        &mut self,
        now: Instant,
        mut drain: impl FnMut(Option<&BTreeSet<String>>) -> DeferredOutcome,
    ) {
        if !self.due.is_some_and(|due| now >= due) {
            return;
        }
        self.due = None;
        if self.full_retry {
            let outcome = drain(None);
            if !outcome.failed {
                self.apply_full(outcome, now);
                return;
            }
            if !self.pending.is_empty() {
                self.retry_pending_ids(|ids| drain(Some(ids)));
            }
            self.delay = self.delay.saturating_mul(2).min(DEFERRED_BUSY_MAX_DELAY);
            self.due = Some(now + self.delay);
            return;
        }
        if !self.pending.is_empty() {
            self.retry_pending_ids(|ids| drain(Some(ids)));
        }
        if self.pending.is_empty() {
            self.delay = DEFERRED_RETRY_DELAY;
            self.due = None;
        } else {
            self.delay = self.delay.saturating_mul(2).min(DEFERRED_BUSY_MAX_DELAY);
            self.due = Some(now + self.delay);
        }
    }

    fn retry_pending_ids(&mut self, by_ids: impl FnOnce(&BTreeSet<String>) -> DeferredOutcome) {
        let previous = std::mem::take(&mut self.pending);
        let ids: BTreeSet<String> = previous.keys().cloned().collect();
        let outcome = by_ids(&ids);
        for id in &ids {
            if !outcome.retry.contains(id) {
                self.capture_retries.remove(id);
            }
        }
        for id in outcome.retry {
            self.capture_retries.insert(id);
        }
        for (id, rev) in outcome.deferred {
            if outcome.busy.contains(&id) {
                self.pending.insert(id, rev);
            } else if previous.get(&id) == Some(&rev) || self.parked.get(&id) == Some(&rev) {
                self.parked.insert(id, rev);
            } else {
                self.pending.insert(id, rev);
            }
        }
    }
}

#[cfg(windows)]
fn dispatch_completions_full(
    source: &mut Result<
        super::recording_source::Session<super::recording_source::folders::Discovery>,
        super::recording_source::Error,
    >,
    log: fn(&str),
) -> DeferredOutcome {
    let mut busy = BTreeSet::new();
    let mut delivered = BTreeSet::new();
    let mut failed = false;
    let deferred = match source {
        Ok(source) => match source.drain_tracking_deferred(|meeting| {
            handoff_for_drain(
                meeting.id(),
                crate::listener::completion::handoff,
                &mut busy,
                &mut delivered,
                log,
            )
        }) {
            Ok(deferred) => deferred,
            Err(error) => {
                log(&format!("recording source: {error:?}"));
                failed = true;
                BTreeMap::new()
            }
        },
        Err(error) => {
            log(&format!("recording source: {error:?}"));
            failed = true;
            BTreeMap::new()
        }
    };
    DeferredOutcome {
        deferred,
        busy,
        delivered,
        retry: BTreeSet::new(),
        failed,
    }
}

#[cfg(windows)]
fn dispatch_completions_ids(
    source: &mut Result<
        super::recording_source::Session<super::recording_source::folders::Discovery>,
        super::recording_source::Error,
    >,
    ids: &BTreeSet<String>,
    log: fn(&str),
) -> DeferredOutcome {
    let mut busy = BTreeSet::new();
    let mut delivered = BTreeSet::new();
    let (mut deferred, retry) = match source {
        Ok(source) => match source.drain_ids(ids, |meeting| {
            handoff_for_drain(
                meeting.id(),
                crate::listener::completion::handoff,
                &mut busy,
                &mut delivered,
                log,
            )
        }) {
            Ok((deferred, retry)) => (deferred, retry),
            Err(error) => {
                log(&format!("recording source: {error:?}"));
                (BTreeMap::new(), ids.clone())
            }
        },
        Err(error) => {
            log(&format!("recording source: {error:?}"));
            (BTreeMap::new(), ids.clone())
        }
    };
    for id in &retry {
        busy.insert(id.clone());
        deferred.entry(id.clone()).or_default();
    }
    DeferredOutcome {
        deferred,
        busy,
        delivered,
        retry,
        failed: false,
    }
}

fn watch_tick_once(
    watch: &mut Watch,
    engine: &crate::hex_engine::HexEngine,
    state: &Path,
    meetings: &Path,
    elapsed: Duration,
    log: fn(&str),
) -> bool {
    let labs = super::store_io::defer_busy(super::config::Config::load_in(state));
    if let Ok(Some(config)) = &labs {
        let labs = &config.labs;
        let active = labs.stop_forgotten_recordings || labs.measure_recording_files;
        let status = active.then(|| engine.status().ok()).flatten();
        watch.explicit_only = status.is_some() && engine.confirmed_start();
        watch.tick(
            labs,
            status.as_ref(),
            (state, meetings),
            elapsed,
            |id| engine.stop_forgotten(id).is_ok(),
            log,
        );
        active
    } else {
        if labs.is_err() {
            watch.timer.baseline = None;
        }
        false
    }
}

pub(crate) fn start_with_watch(
    log: fn(&str),
    corpus: Arc<super::corpus_watch::CorpusWatch>,
) -> std::thread::JoinHandle<()> {
    let subscription = corpus.subscribe();
    std::thread::spawn(move || {
        use super::corpus_watch::{DEBOUNCE_MAX, DEBOUNCE_QUIET, FALLBACK_POLL, WaitResult};
        let mut watch = Watch::default();
        let engine = crate::hex_engine::HexEngine::new();
        let start = Instant::now();
        let state = super::state_dir();
        let meetings = super::meetings_dir();
        #[cfg(windows)]
        let mut source = super::recording_source::Session::open(
            super::recording_source::folders::Discovery::configured(meetings.clone())
                .suppress_in(state.clone()),
            state.join("local/recording-source.json"),
        );
        #[cfg(windows)]
        let mut retries = CompletionRetries::new();

        let pass = super::idle_pass::Span::begin("watch_pass");
        let mut labs_active =
            watch_tick_once(&mut watch, &engine, &state, &meetings, start.elapsed(), log);
        #[cfg(windows)]
        retries.apply_full(dispatch_completions_full(&mut source, log), Instant::now());
        drop(pass);
        let mut next_labs_tick = labs_active.then(|| Instant::now() + Duration::from_secs(30));

        loop {
            #[cfg(windows)]
            let next_due = [next_labs_tick, retries.next_due()]
                .into_iter()
                .flatten()
                .min();
            #[cfg(not(windows))]
            let next_due = next_labs_tick;
            match subscription.wait_next(
                DEBOUNCE_QUIET,
                DEBOUNCE_MAX,
                next_due,
                FALLBACK_POLL,
                crate::updates::listener_stopping,
            ) {
                WaitResult::Stopped => return,
                WaitResult::Finished(ids) => {
                    let pass = super::idle_pass::Span::begin("watch_pass");
                    for id in &ids {
                        watch.finished(id, &state);
                    }
                    #[cfg(windows)]
                    {
                        let dirty: BTreeSet<String> = ids.into_iter().collect();
                        let outcome = dispatch_completions_ids(&mut source, &dirty, log);
                        retries.apply_targeted(&dirty, outcome, Instant::now());
                    }
                    drop(pass);
                }
                WaitResult::Change(pending) => {
                    let pass = super::idle_pass::Span::begin("watch_pass");
                    if pending.full {
                        labs_active = watch_tick_once(
                            &mut watch,
                            &engine,
                            &state,
                            &meetings,
                            start.elapsed(),
                            log,
                        );
                        next_labs_tick =
                            labs_active.then(|| Instant::now() + Duration::from_secs(30));
                        #[cfg(windows)]
                        retries.apply_full(
                            dispatch_completions_full(&mut source, log),
                            Instant::now(),
                        );
                    }
                    #[cfg(windows)]
                    if !pending.full && !pending.meetings.is_empty() {
                        let outcome = dispatch_completions_ids(&mut source, &pending.meetings, log);
                        retries.apply_targeted(&pending.meetings, outcome, Instant::now());
                    }
                    drop(pass);
                }
                WaitResult::TimerDue => {
                    let now = Instant::now();
                    let pass = super::idle_pass::Span::begin("watch_pass");
                    if next_labs_tick.is_some_and(|due| now >= due) {
                        labs_active = watch_tick_once(
                            &mut watch,
                            &engine,
                            &state,
                            &meetings,
                            start.elapsed(),
                            log,
                        );
                        next_labs_tick =
                            labs_active.then(|| Instant::now() + Duration::from_secs(30));
                    }
                    #[cfg(windows)]
                    retries.on_timer_due(now, |ids| match ids {
                        None => dispatch_completions_full(&mut source, log),
                        Some(ids) => dispatch_completions_ids(&mut source, ids, log),
                    });
                    drop(pass);
                }
                WaitResult::FallbackPoll => {
                    let pass = super::idle_pass::Span::begin("watch_pass");
                    labs_active = watch_tick_once(
                        &mut watch,
                        &engine,
                        &state,
                        &meetings,
                        start.elapsed(),
                        log,
                    );
                    next_labs_tick = labs_active.then(|| Instant::now() + Duration::from_secs(30));
                    #[cfg(windows)]
                    retries.apply_full(dispatch_completions_full(&mut source, log), Instant::now());
                    drop(pass);
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};

    fn fixture() -> PathBuf {
        let root = tempfile::tempdir().unwrap().keep();
        fs::create_dir_all(root.join("meetings/100-1")).unwrap();
        root
    }
    fn status(meeting: &str, dictating: Option<bool>) -> crate::hex_engine::EngineState {
        crate::hex_engine::EngineState {
            running: true,
            version: "synthetic".into(),
            protocol: crate::hex_engine::PROTOCOL,
            recording: Some(crate::hex_engine::Recording {
                id: Some("100-1".into()),
                title: None,
                since: None,
                elapsed_seconds: Some(1),
                started_at_ms: None,
            }),
            meeting_state: meeting.into(),
            dictating,
            capture_state: "idle".into(),
            model: serde_json::from_value(serde_json::json!({})).unwrap(),
            labs: Box::default(),
        }
    }
    fn wav(data: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend(b"RIFF");
        bytes.extend(36u32.to_le_bytes());
        bytes.extend(b"WAVEfmt ");
        bytes.extend(16u32.to_le_bytes());
        bytes.extend(1u16.to_le_bytes());
        bytes.extend(2u16.to_le_bytes());
        bytes.extend(16000u32.to_le_bytes());
        bytes.extend(64000u32.to_le_bytes());
        bytes.extend(4u16.to_le_bytes());
        bytes.extend(16u16.to_le_bytes());
        bytes.extend(b"data");
        bytes.extend(0u32.to_le_bytes());
        bytes.extend(data);
        bytes
    }
    fn tick(
        watch: &mut Watch,
        labs: &Labs,
        status: Option<&crate::hex_engine::EngineState>,
        root: &Path,
        seconds: u64,
        calls: &mut usize,
    ) {
        watch.tick(
            labs,
            status,
            (root, &root.join("meetings")),
            Duration::from_secs(seconds),
            |_| {
                *calls += 1;
                true
            },
            |_| (),
        );
    }
    #[test]
    fn defaults_and_only_four_durations_round_trip() {
        let defaults: Labs = serde_json::from_str("{}").unwrap();
        assert!(!defaults.stop_forgotten_recordings && !defaults.measure_recording_files);
        assert_eq!(defaults.silence_minutes.minutes(), 20);
        let config: super::super::config::Config =
            serde_json::from_str(r#"{"version":1,"features":{}}"#).unwrap();
        assert!(!config.labs.stop_forgotten_recordings && !config.labs.measure_recording_files);
        for n in [10, 20, 30, 60] {
            let labs: Labs =
                serde_json::from_value(serde_json::json!({"silence_minutes": n})).unwrap();
            assert_eq!(labs.silence_minutes.minutes(), n);
            assert_eq!(serde_json::to_value(labs).unwrap()["silence_minutes"], n);
            let mut timer = SilenceTimer::default();
            assert!(!timer.check(Some(("100-1", 0)), Duration::ZERO, n));
            assert!(!timer.check(Some(("100-1", 0)), Duration::from_secs(n * 60 - 1), n));
            assert!(timer.check(Some(("100-1", 0)), Duration::from_secs(n * 60), n));
        }
        assert!(serde_json::from_value::<Labs>(serde_json::json!({"silence_minutes":15})).is_err());
    }
    #[test]
    fn new_words_and_truncation_restart_the_timer() {
        let mut timer = SilenceTimer::default();
        for minute in 0..40 {
            assert!(!timer.check(
                Some(("100-1", minute)),
                Duration::from_secs(minute * 60),
                20
            ));
        }
        assert!(!timer.check(Some(("100-1", 1)), Duration::from_secs(3600), 20));
        assert!(!timer.check(Some(("100-2", 1)), Duration::from_secs(4800), 20));
        assert!(timer.check(Some(("100-2", 1)), Duration::from_secs(6000), 20));
    }
    #[test]
    fn stall_stops_once_across_disable_and_restart_and_only_logs_counts() {
        let root = fixture();
        let labs = Labs {
            stop_forgotten_recordings: true,
            ..Labs::default()
        };
        let recording = status("recording", Some(false));
        let mut watch = Watch::default();
        let mut calls = 0;
        tick(&mut watch, &labs, Some(&recording), &root, 0, &mut calls);
        tick(&mut watch, &labs, Some(&recording), &root, 1199, &mut calls);
        let mut logs = Vec::new();
        watch.tick(
            &labs,
            Some(&recording),
            (&root, &root.join("meetings")),
            Duration::from_secs(1260),
            |_| {
                calls += 1;
                true
            },
            |s| logs.push(s.to_owned()),
        );
        tick(
            &mut watch,
            &Labs::default(),
            Some(&recording),
            &root,
            1300,
            &mut calls,
        );
        for seconds in [1400, 2700, 4000] {
            tick(
                &mut watch,
                &labs,
                Some(&recording),
                &root,
                seconds,
                &mut calls,
            );
        }
        let mut restarted = Watch::default();
        for seconds in [0, 1200, 2400] {
            tick(
                &mut restarted,
                &labs,
                Some(&recording),
                &root,
                seconds,
                &mut calls,
            );
        }
        assert_eq!(calls, 1);
        assert_eq!(
            logs,
            ["auto-stopped meeting 100-1 after 20 min without new words"]
        );
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn unknown_dictation_starting_errors_and_disabled_never_stop() {
        let root = fixture();
        let labs = Labs {
            stop_forgotten_recordings: true,
            ..Labs::default()
        };
        let recording = status("recording", Some(false));
        let mut calls = 0;
        for invalid in [
            None,
            Some(status("unknown", Some(false))),
            Some(status("recording", Some(true))),
            Some(status("recording", None)),
            Some(status("starting", Some(false))),
        ] {
            let mut watch = Watch::default();
            tick(&mut watch, &labs, Some(&recording), &root, 0, &mut calls);
            tick(&mut watch, &labs, invalid.as_ref(), &root, 1200, &mut calls);
            tick(&mut watch, &labs, Some(&recording), &root, 1260, &mut calls);
            tick(&mut watch, &labs, Some(&recording), &root, 2400, &mut calls);
        }
        let mut watch = Watch::default();
        for seconds in [0, 1200, 2400] {
            tick(
                &mut watch,
                &Labs::default(),
                Some(&recording),
                &root,
                seconds,
                &mut calls,
            );
        }
        fs::write(
            root.join("meetings/100-1/transcript.rolling.ndjson"),
            b"invalid json\n",
        )
        .unwrap();
        let mut watch = Watch::default();
        for seconds in [0, 1200, 2400] {
            tick(
                &mut watch,
                &labs,
                Some(&recording),
                &root,
                seconds,
                &mut calls,
            );
        }
        assert_eq!(calls, 0);
        assert!(!root.join("local/probe").exists());
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn counts_ignore_header_and_treat_unfinished_writes_as_unknown() {
        let root = fixture();
        let folder = root.join("meetings/100-1");
        fs::write(
            folder.join("transcript.rolling.ndjson"),
            b"{\"covered_ms\":0}\n{\"text\":\"invented two words\"}\n{\"text\":\"unfinished",
        )
        .unwrap();
        assert!(rolling_counts(&folder, true).is_err());
        assert_eq!(rolling_counts(&folder, false).unwrap().lines, 2);
        fs::write(
            folder.join("transcript.rolling.ndjson"),
            b"{\"covered_ms\":0}\n{\"text\":\"invented two words\"}",
        )
        .unwrap();
        let counts = rolling_counts(&folder, true).unwrap();
        assert_eq!((counts.words, counts.lines), (3, 1));
        assert_eq!(
            serde_json::to_string(&counts).unwrap(),
            r#"{"words":3,"lines":1}"#
        );
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn missing_status_id_uses_the_existing_unique_active_folder_lookup() {
        let root = fixture();
        let meetings = root.join("meetings");
        let mut recording = status("recording", Some(false));
        let info = recording.recording.as_mut().unwrap();
        info.id = None;
        info.since = Some(std::time::UNIX_EPOCH + Duration::from_millis(1000));
        fs::write(
            meetings.join("100-1/manifest.json"),
            br#"{"status":"recording","created_at_ms":1000}"#,
        )
        .unwrap();
        assert_eq!(
            recording_id(&recording, &meetings, false).as_deref(),
            Some("100-1")
        );
        fs::create_dir_all(meetings.join("100-2")).unwrap();
        fs::write(
            meetings.join("100-2/manifest.json"),
            br#"{"status":"recording","created_at_ms":1000}"#,
        )
        .unwrap();
        assert!(recording_id(&recording, &meetings, false).is_none());
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn explicit_only_status_id_missing_never_falls_back_to_time() {
        let root = fixture();
        let meetings = root.join("meetings");
        let mut recording = status("recording", Some(false));
        let info = recording.recording.as_mut().unwrap();
        info.id = None;
        info.since = Some(std::time::UNIX_EPOCH + Duration::from_millis(1000));
        fs::write(
            meetings.join("100-1/manifest.json"),
            br#"{"status":"recording","created_at_ms":1000}"#,
        )
        .unwrap();
        // Legacy time inference finds the unique folder; explicit pins refuse.
        assert_eq!(
            recording_id(&recording, &meetings, false).as_deref(),
            Some("100-1")
        );
        assert!(recording_id(&recording, &meetings, true).is_none());
        // A validated status id still resolves between two simultaneous folders.
        recording.recording.as_mut().unwrap().id = Some("100-1".into());
        fs::create_dir_all(meetings.join("100-2")).unwrap();
        fs::write(
            meetings.join("100-2/manifest.json"),
            br#"{"status":"recording","created_at_ms":1000}"#,
        )
        .unwrap();
        assert_eq!(
            recording_id(&recording, &meetings, true).as_deref(),
            Some("100-1")
        );
        assert_eq!(
            recording_id(&recording, &meetings, false).as_deref(),
            Some("100-1")
        );
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn stale_wav_header_growth_and_partial_frame_never_read_samples() {
        for (data_len, count, tail) in [(0, 0, 0), (8, 2, 0), (11, 2, 3)] {
            let bytes = wav(&vec![0xaa; data_len]);
            let mut cursor = Cursor::new(&bytes);
            let h = wav_header(&mut cursor, bytes.len() as u64).unwrap();
            assert_eq!((h.riff_bytes, h.declared_data_bytes), (36, 0));
            assert_eq!(
                (h.channels, h.sample_rate, h.bits_per_sample, h.block_align),
                (2, 16000, 16, 4)
            );
            assert_eq!((h.sample_count, h.trailing_bytes), (count, tail));
            assert_eq!(cursor.position(), 44);
        }
        let bytes = wav(&[]);
        for n in [0, 10, 20, 35, 42] {
            assert!(wav_header(&mut Cursor::new(&bytes[..n]), n as u64).is_err());
        }
    }
    #[test]
    fn shared_open_while_writer_is_alive_and_failure_does_not_stop_other_tracks() {
        let root = fixture();
        let folder = root.join("meetings/100-1");
        let path = folder.join("system.wav");
        let mut options = std::fs::OpenOptions::new();
        options.create(true).truncate(true).write(true);
        #[cfg(windows)]
        options.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE);
        let mut writer = options.open(&path).unwrap();
        writer.write_all(&wav(&[0; 8])).unwrap();
        writer.flush().unwrap();
        let mut first = sample(&folder, &mut shared_read);
        assert!(first.tracks["system.wav"].open_succeeded);
        assert_eq!(
            first.tracks["system.wav"]
                .header
                .as_ref()
                .unwrap()
                .sample_count,
            2
        );
        assert_eq!(
            first.tracks["microphone.wav"].open_error_kind.as_deref(),
            Some("NotFound")
        );
        writer.write_all(&[0; 4]).unwrap();
        writer.flush().unwrap();
        let next = sample(&folder, &mut |p| {
            if p.file_name().unwrap() == "microphone.wav" {
                Err(io::ErrorKind::PermissionDenied.into())
            } else {
                shared_read(p)
            }
        });
        assert_eq!(
            next.tracks["microphone.wav"].open_error_kind.as_deref(),
            Some("PermissionDenied")
        );
        assert_eq!(
            next.tracks["system.wav"]
                .header
                .as_ref()
                .unwrap()
                .sample_count,
            3
        );
        first.at_ms = 1;
        let mut probe = Probe::new("100-1");
        probe.samples.push(first);
        probe.finish(next);
        probe.save(&root).unwrap();
        let value: serde_json::Value =
            serde_json::from_slice(&fs::read(root.join("local/probe/100-1.json")).unwrap())
                .unwrap();
        assert_eq!(value["schema"], 1);
        assert_eq!(value["meeting_id"], "100-1");
        assert_eq!(value["samples"].as_array().unwrap().len(), 1);
        assert_eq!(value["comparison"]["system.wav"]["file_length_delta"], 4);
        assert_eq!(value["comparison"]["system.wav"]["sample_count_delta"], 1);
        assert_eq!(
            value["final_sample"]["tracks"]["microphone.wav"]["open_succeeded"],
            false
        );
        drop(writer);
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn finished_event_and_known_idle_save_final_sample_once() {
        for event in [true, false] {
            let root = fixture();
            let labs = Labs {
                measure_recording_files: true,
                ..Labs::default()
            };
            let mut watch = Watch::default();
            let mut calls = 0;
            tick(
                &mut watch,
                &labs,
                Some(&status("recording", Some(false))),
                &root,
                0,
                &mut calls,
            );
            tick(&mut watch, &labs, None, &root, 30, &mut calls);
            assert!(watch.probe.is_some());
            if event {
                watch.finished("100-1", &root);
                watch.finished("100-1", &root);
            } else {
                tick(
                    &mut watch,
                    &labs,
                    Some(&status("idle", Some(false))),
                    &root,
                    60,
                    &mut calls,
                );
            }
            assert!(watch.probe.is_none());
            assert_eq!(calls, 0);
            let value: serde_json::Value =
                serde_json::from_slice(&fs::read(root.join("local/probe/100-1.json")).unwrap())
                    .unwrap();
            assert!(value["final_sample"].is_object());
            assert_eq!(value["samples"].as_array().unwrap().len(), 1);
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn deleted_meeting_ignores_late_watcher_writes_and_restores_original_state() {
        use crate::core::meeting_delete::{Eligibility, Storage};

        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        let meetings = root.path().join("meetings");
        fs::create_dir(&state).unwrap();
        fs::create_dir_all(meetings.join("100-1")).unwrap();
        fs::write(meetings.join("100-1/manifest.json"), b"{}").unwrap();
        let labs = Labs {
            measure_recording_files: true,
            stop_forgotten_recordings: true,
            ..Labs::default()
        };
        let recording = status("recording", Some(false));
        let tick = |watch: &mut Watch, seconds, calls: &mut usize| {
            watch.tick(
                &labs,
                Some(&recording),
                (&state, &meetings),
                Duration::from_secs(seconds),
                |_| {
                    *calls += 1;
                    true
                },
                |_| (),
            );
        };
        let mut watch = Watch::default();
        let mut calls = 0;
        tick(&mut watch, 0, &mut calls);
        tick(&mut watch, 1200, &mut calls);
        assert_eq!(calls, 1);
        let probe = state.join("local/probe/100-1.json");
        let marker = state.join("local/auto-stop/100-1.json");
        let original_probe = fs::read(&probe).unwrap();
        let original_marker = fs::read(&marker).unwrap();

        let storage = Storage::new(&meetings, &state).unwrap();
        let deleted = storage
            .delete(
                "100-1",
                String::new(),
                0,
                |_| Ok(Eligibility::Ready),
                |_| Ok(()),
            )
            .unwrap();
        watch.finished("100-1", &state);
        assert!(!probe.exists(), "a late finish must not recreate the probe");

        let mut restarted = Watch::default();
        tick(&mut restarted, 0, &mut calls);
        tick(&mut restarted, 1200, &mut calls);
        assert!(!probe.exists());
        assert!(!marker.exists());
        assert_eq!(calls, 1);
        storage.restore(&deleted).unwrap();
        assert_eq!(fs::read(&probe).unwrap(), original_probe);
        assert_eq!(fs::read(&marker).unwrap(), original_marker);
    }

    #[test]
    fn pending_ids_retry_even_when_full_drain_keeps_failing() {
        let t0 = Instant::now();
        let mut retries = CompletionRetries::new();
        retries.parked.insert("300-1".into(), "parked-rev".into());
        retries.apply_full(
            DeferredOutcome {
                failed: true,
                ..DeferredOutcome::default()
            },
            t0,
        );
        let dirty = BTreeSet::from(["200-1".to_owned()]);
        retries.apply_targeted(
            &dirty,
            DeferredOutcome {
                deferred: BTreeMap::from([("200-1".into(), "r1".into())]),
                busy: BTreeSet::from(["200-1".into()]),
                ..DeferredOutcome::default()
            },
            t0 + Duration::from_secs(1),
        );
        let mut retried_ids = Vec::new();
        retries.on_timer_due(t0 + Duration::from_secs(5), |ids| match ids {
            None => DeferredOutcome {
                failed: true,
                ..DeferredOutcome::default()
            },
            Some(ids) => {
                retried_ids.extend(ids.iter().cloned());
                DeferredOutcome {
                    delivered: ids.clone(),
                    ..DeferredOutcome::default()
                }
            }
        });
        assert_eq!(retried_ids, ["200-1"]);
        assert!(retries.pending.is_empty());
        assert!(retries.full_retry);
        assert_eq!(
            retries.parked.get("300-1").map(String::as_str),
            Some("parked-rev")
        );
        assert_eq!(retries.next_due(), Some(t0 + Duration::from_secs(15)));
    }

    #[test]
    fn failing_handoff_skips_bad_meeting_and_delivers_next() {
        use crate::core::recording_source::{CompletedMeeting, Error, Session, Source};
        use crate::listener::completion::Acceptance;

        let root = tempfile::tempdir().unwrap();
        let meetings = root.path().join("meetings");
        for id in ["100-1", "200-1"] {
            let folder = meetings.join(id);
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("manifest.json"), br#"{"status":"complete"}"#).unwrap();
            fs::write(folder.join("transcript.ndjson"), br#"{"text":"synthetic"}"#).unwrap();
        }
        struct Two(PathBuf);
        impl Source for Two {
            fn poll(&mut self) -> Result<Vec<CompletedMeeting>, Error> {
                Ok(vec![
                    CompletedMeeting::capture(&self.0, "100-1")?,
                    CompletedMeeting::capture(&self.0, "200-1")?,
                ])
            }
        }
        let cursor = root.path().join("cursor.json");
        let mut session = Session::open(Two(meetings), cursor).unwrap();
        let mut busy = BTreeSet::new();
        let mut delivered = BTreeSet::new();
        let deferred = session
            .drain_tracking_deferred(|meeting| {
                handoff_for_drain(
                    meeting.id(),
                    |id| {
                        if id == "100-1" {
                            Err(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "summary too large",
                            ))
                        } else {
                            Ok(Acceptance::Accepted)
                        }
                    },
                    &mut busy,
                    &mut delivered,
                    |_| (),
                )
            })
            .unwrap();
        assert_eq!(delivered, BTreeSet::from(["200-1".to_owned()]));
        assert!(deferred.contains_key("100-1"));
        assert!(!deferred.contains_key("200-1"));
        assert!(busy.contains("100-1"));
    }

    #[test]
    fn targeted_changes_preserve_full_retry_deadline_and_backoff() {
        let t0 = Instant::now();
        let mut retries = CompletionRetries::new();
        retries.apply_full(
            DeferredOutcome {
                failed: true,
                ..DeferredOutcome::default()
            },
            t0,
        );
        assert_eq!(retries.next_due(), Some(t0 + Duration::from_secs(5)));
        retries.on_timer_due(t0 + Duration::from_secs(5), |ids| match ids {
            None => DeferredOutcome {
                failed: true,
                ..DeferredOutcome::default()
            },
            Some(_) => DeferredOutcome::default(),
        });
        let backed_off_due = t0 + Duration::from_secs(15);
        assert_eq!(retries.next_due(), Some(backed_off_due));
        let dirty = BTreeSet::from(["200-1".to_owned()]);
        for offset in [9, 13] {
            retries.apply_targeted(
                &dirty,
                DeferredOutcome::default(),
                t0 + Duration::from_secs(offset),
            );
            assert_eq!(retries.next_due(), Some(backed_off_due));
            assert_eq!(retries.delay, Duration::from_secs(10));
        }
    }

    #[test]
    fn full_pass_preserves_unresolved_transient_capture_retries() {
        let t0 = Instant::now();
        let mut retries = CompletionRetries::new();
        let dirty = BTreeSet::from(["100-1".to_owned()]);
        retries.apply_targeted(
            &dirty,
            DeferredOutcome {
                deferred: BTreeMap::from([("100-1".into(), String::new())]),
                busy: BTreeSet::from(["100-1".into()]),
                retry: BTreeSet::from(["100-1".into()]),
                ..DeferredOutcome::default()
            },
            t0,
        );
        assert_eq!(retries.next_due(), Some(t0 + Duration::from_secs(5)));
        retries.apply_full(DeferredOutcome::default(), t0 + Duration::from_secs(2));
        assert!(retries.pending.contains_key("100-1"));
        assert_eq!(retries.next_due(), Some(t0 + Duration::from_secs(5)));
        let mut retried_ids = Vec::new();
        retries.on_timer_due(t0 + Duration::from_secs(5), |ids| match ids {
            None => DeferredOutcome::default(),
            Some(ids) => {
                retried_ids.extend(ids.iter().cloned());
                DeferredOutcome {
                    delivered: ids.clone(),
                    ..DeferredOutcome::default()
                }
            }
        });
        assert_eq!(retried_ids, ["100-1"]);
        assert!(retries.pending.is_empty());
        assert_eq!(retries.next_due(), None);
    }
}
