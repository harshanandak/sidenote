use super::summary_edits::ScanEdits;
use chrono::{DateTime, Local, NaiveDate};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, LazyLock};
use std::{
    collections::BTreeSet,
    fmt, fs, io,
    path::{Path, PathBuf},
};

/// Older interrupted recordings stored wall time even after both tracks stopped.
pub(super) fn interrupted_audio_ms(manifest: &serde_json::Value) -> Option<u64> {
    if manifest["status"] != "interrupted" {
        return None;
    }
    ["microphone", "system"]
        .into_iter()
        .filter_map(|name| {
            let track = &manifest[name];
            track["samples"]
                .as_u64()?
                .saturating_mul(1_000)
                .checked_div(track["sample_rate"].as_u64()?)
        })
        .max()
}

pub fn peers_dir() -> PathBuf {
    if let Some(dir) = super::paths::peers() {
        return dir;
    }
    super::paths::appdata_dir("sidenote-peers", "hex-meetings-peers")
}

pub fn meetings_dir() -> PathBuf {
    if let Some(dir) = super::paths::meetings() {
        return dir;
    }
    crate::platform::data_home().join("hex/meetings")
}
/// Where reports, ticks and task edits live. `SIDENOTE_STATE_DIR` moves it, so renders and
/// checks that apply actions never touch the real files.
pub fn state_dir() -> PathBuf {
    if let Some(dir) = super::paths::data() {
        return dir;
    }
    #[cfg(not(windows))]
    return crate::platform::data_home().join("sidenote");
    #[cfg(windows)]
    {
        let root = crate::platform::data_home();
        let current = root.join("sidenote");
        // An empty new folder would change which corpus an existing install opens.
        if current.exists() {
            current
        } else {
            root.join("hex-meetings")
        }
    }
}

/// Both background entry points use the same log without relocating an existing file.
pub fn log_path() -> PathBuf {
    let current = state_dir().join("sidenote.log");
    // An explicit data override must also isolate logs from the owner's installation.
    if super::paths::data().is_some() {
        return current;
    }
    let old = crate::platform::local_home().join("hex-meeting-watch.log");
    super::paths::prefer_legacy_path(current, old)
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Summary {
    /// Full JSON including generator metadata, present only when an edit applied.
    #[serde(skip)]
    pub edited_raw: Option<Arc<str>>,
    #[serde(skip)]
    pub edit_changed: Option<chrono::DateTime<chrono::Utc>>,
    pub schema: u32,
    pub title: String,
    pub kind: String,
    /// A loaded [`Meeting`] leaves out number labels such as "Speaker 1"; the saved file keeps them.
    pub people: Vec<String>,
    pub context: Vec<String>,
    pub topics: Vec<Topic>,
    pub todo: Vec<Todo>,
    pub to_settle: Vec<Unsettled>,
    pub verify: Vec<String>,
}
impl Summary {
    /// Whether any notes section besides the to-do list has an entry.
    pub fn has_sections(&self) -> bool {
        !self.context.is_empty()
            || !self.topics.is_empty()
            || !self.verify.is_empty()
            || !self.to_settle.is_empty()
    }
    pub(super) fn texts(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.title.as_str())
            .chain(std::iter::once(self.kind.as_str()))
            .chain(self.people.iter().map(String::as_str))
            .chain(self.context.iter().map(String::as_str))
            .chain(self.topics.iter().flat_map(|t| {
                std::iter::once(t.title.as_str()).chain(
                    t.points
                        .iter()
                        .flat_map(|p| std::iter::once(p.text.as_str()).chain(p.who.as_deref())),
                )
            }))
            .chain(self.todo.iter().flat_map(|t| {
                std::iter::once(t.text())
                    .chain(std::iter::once(t.title()))
                    .chain(std::iter::once(t.description()))
                    .chain(t.subtasks.iter().map(|s| s.title.as_str()))
                    .chain(t.waiting_on.iter().filter_map(|w| w.text.as_deref()))
                    .chain(t.team.as_deref())
                    .chain(t.owner.as_deref())
                    .chain(t.due.as_deref())
            }))
            .chain(
                self.to_settle.iter().flat_map(|q| {
                    std::iter::once(q.question.as_str()).chain(q.waits_on.as_deref())
                }),
            )
            .chain(self.verify.iter().map(String::as_str))
    }
}
#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Topic {
    pub title: String,
    pub points: Vec<Point>,
}
#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Point {
    #[serde(rename = "type")]
    pub kind: String,
    pub text: String,
    pub who: Option<String>,
    pub at: Vec<String>,
}
#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Todo {
    pub span: Vec<String>,
    pub task: String,
    pub id: String,
    pub title: String,
    pub description: String,
    pub status: String,
    pub waiting_on: Option<WaitingOn>,
    pub subtasks: Vec<Subtask>,
    pub team: Option<String>,
    pub owner: Option<String>,
    pub due: Option<String>,
    pub due_default: bool,
    pub at: Vec<String>,
}
impl Todo {
    pub fn full_title(&self) -> &str {
        if self.title.trim().is_empty() {
            &self.task
        } else {
            &self.title
        }
    }
    pub fn title(&self) -> &str {
        if !self.title.trim().is_empty()
            && self.title.split_whitespace().count() <= 6
            && self.title.chars().count() <= 45
        {
            &self.title
        } else {
            super::task_titles::split_title(self.full_title()).0
        }
    }
    pub fn description(&self) -> &str {
        if !self.description.trim().is_empty() {
            &self.description
        } else if self.title() != self.full_title() {
            self.full_title()
        } else {
            super::task_titles::split_title(&self.task).1
        }
    }
    pub fn text(&self) -> &str {
        if self.task.trim().is_empty() && !self.title.trim().is_empty() {
            &self.title
        } else {
            &self.task
        }
    }
}
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct WaitingOn {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct Subtask {
    pub id: String,
    pub title: String,
    pub done: bool,
}
#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Unsettled {
    pub question: String,
    pub waits_on: Option<String>,
}
#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Manifest {
    pub status: Option<String>,
    pub title: Option<String>,
    pub title_source: Option<String>,
    pub created_at_ms: Option<i64>,
    pub duration_ms: Option<f64>,
    pub export_path: Option<String>,
    /// The user's tags on the recording (Hex meeting tags); absent on
    /// recordings written before tags existed.
    pub tags: Vec<String>,
    speakers: serde_json::Value,
}
/// quick-title.json, written seconds after Stop by hex-meeting-quick-title.ps1 while the notes are
/// still being made. The notes' own title replaces it once english-summary.json lands.
#[derive(Default, Deserialize)]
#[serde(default)]
struct QuickTitle {
    title: String,
}
/// The file is a few dozen bytes; a larger one is not ours.
const QUICK_TITLE_MAX_BYTES: u64 = 4096;
const QUICK_TITLE_MAX_CHARS: usize = 100;

/// The quick title in a meeting folder, if there is a usable one. A missing, oversized,
/// half-written or malformed file is just no title. Peer folders are only ever read.
pub fn read_quick_title(folder: &Path) -> Option<String> {
    quick_title_in(folder).ok().flatten()
}

/// Like [`read_quick_title`], but an existing file that cannot be read is an error.
fn quick_title_in(folder: &Path) -> io::Result<Option<String>> {
    let path = folder.join("quick-title.json");
    let len = match fs::metadata(&path) {
        Ok(metadata) => metadata.len(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if len > QUICK_TITLE_MAX_BYTES {
        return Ok(None);
    }
    let raw = match super::file_reads::text(&path, QUICK_TITLE_MAX_BYTES) {
        Ok(raw) => raw,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let Ok(parsed) = serde_json::from_str::<QuickTitle>(&raw) else {
        return Ok(None);
    };
    let one_line = parsed
        .title
        .chars()
        .filter(|c| !c.is_control() || c.is_whitespace())
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let title: String = one_line.chars().take(QUICK_TITLE_MAX_CHARS).collect();
    let title = title.trim();
    Ok((!title.is_empty()).then(|| title.to_string()))
}

/// The quick title of the meeting that was just recorded: a folder in `local` made at or after
/// `since_ms` (Unix milliseconds; folder ids start with the creation time) that is not yet a
/// known summarised meeting. When several match, the newest wins.
pub fn pending_quick_title(
    local: &Path,
    since_ms: i64,
    known: &std::collections::HashSet<String>,
) -> Option<String> {
    let suppressed = super::meeting_delete::suppressed_ids(&state_dir()).ok()?;
    let mut best: Option<(i64, String)> = None;
    for entry in super::file_reads::dir_iter(local).ok()?.flatten() {
        let id = entry.file_name().to_string_lossy().into_owned();
        if suppressed.contains(&id) {
            continue;
        }
        let Some(made) = id.split('-').next().and_then(|n| n.parse::<i64>().ok()) else {
            continue;
        };
        if made < since_ms || known.contains(&id) || best.as_ref().is_some_and(|(b, _)| *b >= made)
        {
            continue;
        }
        if let Some(title) = read_quick_title(&entry.path()) {
            best = Some((made, title));
        }
    }
    best.map(|(_, title)| title)
}

/// One transcript line. Imported transcripts carry no times: `at` is empty and `seconds` is
/// `None`, and `who` is empty when the source names no speaker.
#[derive(Clone)]
pub struct Line {
    pub at: String,
    pub seconds: Option<u64>,
    pub who: String,
    pub language: String,
    pub text: String,
}
#[derive(Clone)]
pub struct Meeting {
    /// Actual text source. Peer folders are only ever opened for reading.
    pub folder: PathBuf,
    pub device: Option<String>,
    pub source_device_id: Option<String>,
    pub id: String,
    pub title: String,
    /// Diary title resolved before automatic date/time fallbacks.
    pub diary_title: String,
    pub summary: Summary,
    pub summary_raw: String,
    /// Display-only English preview. Task and Memory consumers use the final summary above.
    pub draft_raw: String,
    pub transcript_raw: String,
    pub routed: Option<super::meeting_router::Transcript>,
    pub routed_revision: String,
    /// The language word stamped in the summary on screen (`made_by.language_passes`), if any.
    pub summary_language: Option<super::notes::Language>,
    pub interrupted: bool,
    pub notes_freshness: super::notes::freshness::NotesFreshness,
    /// The user's own notes from `notes.md`, typed during the meeting (or imported). Empty when none.
    pub notes: String,
    pub lines: Arc<[Line]>,
    pub started: Option<DateTime<Local>>,
    pub minutes: Option<u64>,
    pub export_path: Option<String>,
    /// The user's tags on this recording, from its manifest, normalized.
    /// Empty for recordings written before tags existed.
    pub tags: Vec<String>,
    pub search: super::SearchText,
}
fn diary_title(manifest: Option<&str>, source: Option<&str>, summary: &str) -> String {
    static TIME_TITLE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:Meeting(?: at)?[ :]+)?\d{1,2}:\d{2}(?: ?[APap][Mm])?$").unwrap()
    });
    let meaningful = |value: &str| {
        let value = value.trim();
        !value.is_empty() && !value.starts_with("Meeting on ") && !TIME_TITLE.is_match(value)
    };
    let explicit = manifest.filter(|v| !v.trim().is_empty()).filter(|v| {
        matches!(source, Some("user" | "calendar" | "call")) || (source.is_none() && meaningful(v))
    });
    explicit
        .or_else(|| (!summary.trim().is_empty()).then_some(summary))
        .unwrap_or("Untitled meeting")
        .trim()
        .to_string()
}

static LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\[(\d+):(\d+):(\d+)(?:\.(\d+))?\] (\S+) \(([^)]*)\): ?(.*)$").unwrap()
});
pub fn seconds(stamp: &str) -> Option<u64> {
    let stamp = if let Some((whole, fraction)) = stamp.split_once('.') {
        if fraction.is_empty() || !fraction.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        whole
    } else {
        stamp
    };
    let parts: Vec<u64> = stamp
        .split(':')
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    match parts.as_slice() {
        [m, s] if *s < 60 => m.checked_mul(60)?.checked_add(*s),
        [h, m, s] if *m < 60 && *s < 60 => {
            h.checked_mul(3600)?.checked_add(m * 60)?.checked_add(*s)
        }
        _ => None,
    }
}
pub(super) fn milliseconds(stamp: &str) -> Option<u64> {
    let whole = seconds(stamp)?.checked_mul(1000)?;
    let fraction = stamp.split_once('.').map_or("", |(_, fraction)| fraction);
    let mut millis = 0;
    for i in 0..3 {
        millis = millis * 10
            + fraction
                .as_bytes()
                .get(i)
                .map_or(0, |b| u64::from(b - b'0'));
    }
    whole.checked_add(millis)
}
pub fn short(stamp: &str) -> &str {
    stamp.strip_prefix("00:").unwrap_or(stamp)
}
static DIGIT_RUN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d+$").unwrap());
fn digits(text: &str) -> Option<u64> {
    if text.is_empty() {
        return None;
    }
    if text.bytes().all(|b| b.is_ascii_digit()) {
        return Some(text.parse().unwrap_or(0));
    }
    DIGIT_RUN.is_match(text).then_some(0)
}

fn parse_timed_line_with_ms(raw: &str) -> Option<(Line, Option<u16>)> {
    let rest = raw.trim().strip_prefix('[')?;
    let close = rest.find("] ")?;
    let stamp = &rest[..close];
    let rest = &rest[close + 2..];
    let mut parts = stamp.split(':');
    let hours = parts.next()?;
    let minutes = parts.next()?;
    let seconds_part = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let (seconds_part, fraction) = seconds_part
        .split_once('.')
        .map_or((seconds_part, None), |(whole, fraction)| {
            (whole, Some(fraction))
        });
    if let Some(fraction) = fraction
        && digits(fraction).is_none()
    {
        return None;
    }
    let subsec_ms = fraction.and_then(|fraction| {
        if !fraction.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let mut millis = 0u16;
        for i in 0..3 {
            millis = millis * 10
                + fraction
                    .as_bytes()
                    .get(i)
                    .map_or(0, |b| u16::from(b - b'0'));
        }
        Some(millis)
    });
    let hours = digits(hours)?;
    let minutes = digits(minutes)?;
    let seconds_value = digits(seconds_part)?;
    let (who, rest) = rest.split_once(' ')?;
    if who.is_empty() || who.chars().any(char::is_whitespace) {
        return None;
    }
    let rest = rest.strip_prefix('(')?;
    let language_end = rest.find(')')?;
    let language = &rest[..language_end];
    let text = rest[language_end + 1..].strip_prefix(':')?.trim();
    let at = format!("{hours:02}:{minutes:02}:{seconds_value:02}");
    let timed_seconds = if minutes < 60 && seconds_value < 60 {
        hours
            .checked_mul(3600)
            .and_then(|hours| hours.checked_add(minutes * 60))
            .and_then(|total| total.checked_add(seconds_value))
            .unwrap_or(0)
    } else {
        0
    };
    Some((
        Line {
            seconds: Some(timed_seconds),
            at,
            who: super::speakers::read_timed_label(who),
            language: language.into(),
            text: text.into(),
        },
        subsec_ms,
    ))
}

pub(super) fn parse_transcript_with_ms(raw: &str) -> Vec<(Line, Option<u16>)> {
    let mut lines: Vec<(Line, Option<u16>)> = Vec::new();
    for raw in raw.lines() {
        if let Some(line) = parse_timed_line_with_ms(raw) {
            lines.push(line);
        } else if !raw.trim().is_empty()
            && !raw.starts_with('#')
            && let Some((last, _)) = lines.last_mut()
        {
            last.text.push(' ');
            last.text.push_str(raw.trim());
        }
    }
    if lines.is_empty() {
        return parse_untimed(raw)
            .into_iter()
            .map(|line| (line, None))
            .collect();
    }
    lines
}

pub fn parse_transcript(raw: &str) -> Vec<Line> {
    parse_transcript_with_ms(raw)
        .into_iter()
        .map(|(line, _)| line)
        .collect()
}

fn untimed_label(line: &str) -> Option<(String, String, String)> {
    let (who, language, rest) = if let Some(rest) = line.strip_prefix("Speaker ") {
        let colon = rest.find(':')?;
        let tag = &rest[..colon];
        if tag.is_empty() || !tag.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return None;
        }
        let text = &rest[colon + 1..];
        let text = if text.is_empty() {
            text
        } else {
            text.strip_prefix(' ')?
        };
        (&line[.."Speaker ".len() + colon], "", text)
    } else {
        let rest = line.strip_prefix('(')?;
        let close = rest.find(')')?;
        let language = &rest[..close];
        if !(1..=30).contains(&language.chars().count()) {
            return None;
        }
        let rest = rest[close + 1..].strip_prefix(':')?;
        let rest = if rest.is_empty() {
            rest
        } else {
            rest.strip_prefix(' ')?
        };
        ("", language, rest)
    };
    Some((who.into(), language.into(), rest.trim().into()))
}

fn language_tail(text: &str) -> Option<(&str, &str)> {
    if !text.ends_with(')') {
        return None;
    }
    let open = text[..text.len() - 1].rfind('(')?;
    let tag = &text[open + 1..text.len() - 1];
    if tag.is_empty()
        || tag
            .split('+')
            .any(|part| part.is_empty() || !part.bytes().all(|b| b.is_ascii_alphabetic()))
    {
        return None;
    }
    Some((text[..open].trim_end(), tag))
}

/// A transcript with no times. When any line names a speaker, an unlabelled line continues the
/// one before it; when none does, every non-empty line is its own.
fn parse_untimed(raw: &str) -> Vec<Line> {
    let body: Vec<&str> = raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect();
    let labelled = body.iter().any(|l| untimed_label(l).is_some());
    let mut lines: Vec<Line> = Vec::new();
    for l in body {
        let (who, mut language, text) = match untimed_label(l) {
            Some(parsed) => parsed,
            None if labelled => {
                if let Some(last) = lines.last_mut() {
                    last.text.push(' ');
                    last.text.push_str(l);
                    continue;
                }
                (String::new(), String::new(), l.to_string())
            }
            None => (String::new(), String::new(), l.to_string()),
        };
        let mut text = text;
        if let Some((before, tail)) = language_tail(&text) {
            language = tail.to_string();
            text.truncate(before.len());
        }
        if text.is_empty() {
            continue;
        }
        lines.push(Line {
            at: String::new(),
            seconds: None,
            who,
            language,
            text,
        });
    }
    lines
}
#[derive(Debug)]
struct InvalidSummary(Box<dyn std::error::Error + Send + Sync>);

impl fmt::Display for InvalidSummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

impl std::error::Error for InvalidSummary {}

type ReadMeetingFile = fn(&Path, u64) -> io::Result<Arc<[u8]>>;

impl Meeting {
    pub fn load(folder: &Path) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        Self::load_inner(
            super::file_reads::read,
            folder,
            false,
            None,
            None,
            &ScanEdits::read(&state_dir()).0,
        )
    }
    pub fn load_generated(folder: &Path) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        Self::load_inner(
            super::file_reads::read,
            folder,
            false,
            None,
            None,
            &ScanEdits::default(),
        )
    }
    pub fn load_pending(folder: &Path) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        if !Self::pending_complete(super::file_reads::read, folder)? {
            return Err("Meeting is not complete".into());
        }
        Self::load_inner(
            super::file_reads::read,
            folder,
            true,
            None,
            None,
            &ScanEdits::read(&state_dir()).0,
        )
    }
    pub fn load_pending_generated(
        folder: &Path,
    ) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        if !Self::pending_complete(super::file_reads::read, folder)? {
            return Err("Meeting is not complete".into());
        }
        Self::load_inner(
            super::file_reads::read,
            folder,
            true,
            None,
            None,
            &ScanEdits::default(),
        )
    }
    fn pending_complete(
        read: ReadMeetingFile,
        folder: &Path,
    ) -> Result<bool, Box<dyn std::error::Error + Send + Sync>> {
        let raw = read(&folder.join("manifest.json"), 1024 * 1024)?;
        let manifest: Manifest = serde_json::from_str(std::str::from_utf8(&raw)?)?;
        Ok(matches!(
            manifest.status.as_deref(),
            Some("complete" | "interrupted")
        ))
    }
    pub fn summary_version(&self) -> super::summary_edits::SummaryVersion {
        use super::summary_edits::SummaryVersion;
        if self.summary.edited_raw.is_some() {
            SummaryVersion::UserEdited
        } else {
            SummaryVersion::AiOriginal
        }
    }

    pub(super) fn summary_out_of_date(&self) -> bool {
        self.notes_freshness.summary != super::notes::freshness::Freshness::NotKnownStale
    }

    pub(super) fn transcript_out_of_date(&self) -> bool {
        self.notes_freshness.english_transcript != super::notes::freshness::Freshness::NotKnownStale
    }

    pub(super) fn freshness_prompt_label(&self) -> &'static str {
        match (self.summary_out_of_date(), self.transcript_out_of_date()) {
            (true, false) => {
                "This summary was made from an earlier transcript. Trust the transcript where they differ and say if you rely on the summary.\n"
            }
            (true, true) => {
                "This summary was made from an earlier transcript. The English transcript is also out of date. Say if you rely on either.\n"
            }
            (false, true) => "The English transcript is out of date. Say if you rely on it.\n",
            (false, false) => "",
        }
    }

    pub(super) fn summary_prompt_label(&self) -> &'static str {
        if self.summary.edited_raw.is_some() {
            "Summary version: user_edited\n"
        } else {
            ""
        }
    }

    pub fn selected_summary_raw(&self) -> &str {
        self.summary
            .edited_raw
            .as_deref()
            .unwrap_or(&self.summary_raw)
    }
    pub fn has_summary(&self) -> bool {
        !self.summary_raw.is_empty()
    }
    fn load_inner(
        read: ReadMeetingFile,
        folder: &Path,
        pending: bool,
        joined: Option<(&super::meeting_parts::Meeting, &Path, &Path)>,
        notes_state: Option<&Path>,
        edits: &ScanEdits,
    ) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        let id = folder
            .file_name()
            .ok_or("Missing meeting id")?
            .to_string_lossy()
            .into_owned();
        let summary_bytes = match read(
            &folder.join("english-summary.json"),
            super::file_reads::SUMMARY_MAX,
        ) {
            Ok(raw) => Some(raw),
            Err(e)
                if e.kind() == io::ErrorKind::NotFound
                    && (pending || folder.join(super::live::NOTES_FILE).is_file()) =>
            {
                match super::file_reads::read(
                    &folder.join("previous-summary.json"),
                    super::file_reads::SUMMARY_MAX,
                ) {
                    Ok(raw) => Some(raw),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => None,
                    Err(e) => return Err(e.into()),
                }
            }
            Err(e) => return Err(e.into()),
        };
        let (summary, summary_raw) = match summary_bytes.as_deref() {
            Some(bytes) => {
                let raw = std::str::from_utf8(bytes).map_err(|e| InvalidSummary(e.into()))?;
                let edited = edits.selected(&id, raw);
                let mut summary: Summary = serde_json::from_str(edited.as_deref().unwrap_or(raw))
                    .map_err(|e| InvalidSummary(e.into()))?;
                summary.edited_raw = edited;
                summary.edit_changed = edits.last_change(&id);
                summary
                    .people
                    .retain(|name| !super::speakers::is_number_label(name));
                (summary, raw.to_owned())
            }
            None => (Summary::default(), String::new()),
        };
        let summary_language = super::notes::Language::recorded(&summary_raw);
        let draft_raw = if folder.parent().is_some_and(|p| p == meetings_dir()) {
            super::notes::draft::read(&state_dir(), folder, &id)?
        } else {
            String::new()
        };
        let manifest: Manifest = match read(&folder.join("manifest.json"), 1024 * 1024) {
            Ok(raw) => {
                let raw = std::str::from_utf8(&raw)?;
                let mut manifest: Manifest = serde_json::from_str(raw)?;
                if manifest.status.as_deref() == Some("interrupted")
                    && let Some(duration) = interrupted_audio_ms(&serde_json::from_str(raw)?)
                {
                    manifest.duration_ms = Some(duration as f64);
                }
                manifest
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Manifest::default(),
            Err(e) => return Err(e.into()),
        };
        let summary_title = if summary.title.trim().is_empty() {
            serde_json::from_str::<Summary>(&draft_raw)
                .ok()
                .map(|draft| draft.title)
                .unwrap_or_default()
        } else {
            summary.title.clone()
        };
        let chosen = if matches!(
            manifest.title_source.as_deref(),
            Some("call" | "calendar" | "user")
        ) {
            manifest.title.clone().filter(|s| !s.is_empty())
        } else {
            None
        };
        let quick_title = if chosen.is_none() && summary_title.trim().is_empty() {
            quick_title_in(folder)?
        } else {
            None
        };
        let title = chosen.unwrap_or_else(|| {
            if summary_title.trim().is_empty() {
                quick_title
                    .or_else(|| manifest.title.clone().filter(|t| !t.trim().is_empty()))
                    .unwrap_or_else(|| {
                        manifest
                            .created_at_ms
                            .and_then(DateTime::from_timestamp_millis)
                            .map(|t| {
                                t.with_timezone(&Local)
                                    .format("Meeting on %-d %b at %H:%M")
                                    .to_string()
                            })
                            .unwrap_or_else(|| id.clone())
                    })
            } else {
                summary_title.clone()
            }
        });
        let diary_title = diary_title(
            manifest.title.as_deref(),
            manifest.title_source.as_deref(),
            &summary_title,
        );
        let transcript_raw = match super::file_reads::text(
            &folder.join("english-transcript.md"),
            super::live::ROLLING_MAX_BYTES,
        ) {
            Ok(raw) => raw,
            Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e.into()),
        };
        let local_state =
            (notes_state.is_none() && folder.parent() == Some(&meetings_dir())).then(state_dir);
        let notes_freshness = super::notes::freshness::observe(
            notes_state.or(local_state.as_deref()),
            folder,
            &id,
            &transcript_raw,
        );
        let names = super::speakers::SpeakerNames::from_rows(
            manifest.speakers.as_array().map(Vec::as_slice),
            manifest.status.as_deref() == Some("complete"),
        );
        let (transcript_raw, joined_rows) = if let Some((session, state, hex)) = joined {
            super::speaker_labels::joined_view(session, state, hex, &transcript_raw)
        } else {
            (names.render_saved(transcript_raw), None)
        };
        let labels = super::speaker_labels::Labels::load(folder);
        let transcript_raw = if joined.is_some() && joined_rows.is_none() {
            transcript_raw
        } else {
            labels.render(transcript_raw)
        };
        let lines = parse_transcript(&transcript_raw);
        let routed: Option<super::meeting_router::Transcript> =
            if folder.parent().is_some_and(|p| p == meetings_dir()) {
                let transcripts_root = state_dir().join("local/transcripts");
                let maybe_present = if super::file_reads::refreshing() {
                    match super::file_reads::entries(&transcripts_root) {
                        Ok(entries) => entries.iter().any(|e| {
                            #[cfg(windows)]
                            {
                                e.file_name().to_string_lossy().eq_ignore_ascii_case(&id)
                            }
                            #[cfg(not(windows))]
                            {
                                e.file_name() == id.as_str()
                            }
                        }),
                        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
                        Err(_) => true,
                    }
                } else {
                    true
                };
                if maybe_present {
                    let path = transcripts_root
                        .join(&id)
                        .join("transcript.segments.v1.json");
                    fs::metadata(&path)
                        .ok()
                        .filter(|m| m.len() <= 24 * 1024 * 1024)
                        .and_then(|_| {
                            super::file_reads::read(&path, super::live::ROLLING_MAX_BYTES).ok()
                        })
                        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                } else {
                    None
                }
            } else {
                None
            };
        let routed = routed.map(|mut transcript| {
            transcript.resolve_original_speakers(&names);
            labels.apply_routed(&mut transcript);
            transcript
        });
        let routed_revision = routed.as_ref().map(|r| r.revision()).unwrap_or_default();
        let mut minutes = manifest
            .duration_ms
            .filter(|n| *n > 0.0)
            .map(|n| (n / 60000.0).round_ties_even() as u64);
        if let Some(secs) = lines.iter().rev().find_map(|l| l.seconds) {
            let spoken = (secs as f64 / 60.0).round_ties_even() as u64 + 1;
            if minutes.is_none_or(|m| m > spoken + 30) {
                minutes = Some(spoken);
            }
        }
        let started = manifest
            .created_at_ms
            .filter(|n| *n != 0)
            .and_then(DateTime::from_timestamp_millis)
            .map(|t| t.with_timezone(&Local));
        let notes = super::live::read_notes(folder);
        let mut meeting = Self {
            folder: folder.to_owned(),
            device: None,
            source_device_id: None,
            id,
            title,
            diary_title,
            summary,
            summary_raw,
            draft_raw,
            transcript_raw,
            routed,
            routed_revision,
            summary_language,
            interrupted: manifest.status.as_deref() == Some("interrupted"),
            notes_freshness,
            notes,
            lines: lines.into(),
            started,
            minutes,
            export_path: manifest.export_path,
            tags: sidenote_recorder::tags::normalize(manifest.tags),
            search: Default::default(),
        };
        if let Some(table) = joined_rows {
            super::speaker_labels::remember_rows(&meeting, table);
        }
        meeting.rebuild_search();
        Ok(meeting)
    }
    pub fn rebuild_search(&mut self) {
        let mut text = String::new();
        super::search::push_normalized_field(&mut text, &self.title);
        let title_end = text.len();
        for item in self.summary.texts() {
            super::search::push_normalized_field(&mut text, item);
        }
        let summary_end = text.len();
        super::search::push_normalized_field(&mut text, &self.notes);
        let visible_end = text.len();
        super::search::push_normalized_field(&mut text, &self.transcript_raw);
        let mut seen = BTreeSet::new();
        for line in self.lines.iter() {
            if !line.who.is_empty() && seen.insert(line.who.as_str()) {
                super::search::push_normalized_field(&mut text, &line.who);
            }
        }
        self.search =
            super::SearchText::from_normalized(text, [title_end, summary_end, visible_end]);
    }
    pub(super) fn replace_linked_transcript(&mut self, text: String) {
        self.lines = parse_transcript(&text).into();
        self.transcript_raw = text;
        self.rebuild_search();
    }
    pub fn points(&self) -> impl Iterator<Item = &Point> {
        self.summary.topics.iter().flat_map(|t| &t.points)
    }
    /// Preserve fractional starts without changing the notes engine's canonical times.
    pub(super) fn line_starts_ms(&self) -> impl Iterator<Item = Option<u64>> + '_ {
        let mut starts = self.transcript_raw.lines().filter_map(|raw| {
            LINE.captures(raw.trim())?;
            Some(milliseconds(
                raw.trim().strip_prefix('[')?.split_once(']')?.0,
            ))
        });
        self.lines.iter().map(move |line| {
            starts.next().unwrap_or_else(|| {
                milliseconds(&line.at).or_else(|| line.seconds?.checked_mul(1000))
            })
        })
    }
    pub fn target(&self, stamp: &str) -> Option<usize> {
        let target = milliseconds(stamp)?;
        self.line_starts_ms()
            .enumerate()
            .filter_map(|(i, start)| {
                let start = start?;
                (start <= target).then_some((i, start))
            })
            .max_by_key(|(_, start)| *start)
            .map(|(i, _)| i)
    }
    /// Whether the transcript lines carry times. Imported meetings have text only.
    pub fn timed(&self) -> bool {
        self.lines.iter().any(|l| l.seconds.is_some())
    }
    pub fn day_label(&self) -> String {
        super::day_label(
            self.started.map(|s| s.date_naive()),
            Local::now().date_naive(),
        )
    }
    pub fn snippet(&self, query: &str) -> String {
        self.search_hit(query)
            .map(|hit| hit.snippet.text)
            .unwrap_or_default()
    }
}

type DeleteRefusal = (
    super::meeting_delete::Eligibility,
    &'static str,
    &'static str,
);

pub fn log_delete_refusal(
    eligibility: super::meeting_delete::Eligibility,
    cause: &'static str,
    scope: &'static str,
    origin: &'static str,
) {
    use super::meeting_delete::Eligibility::*;
    let eligibility = match eligibility {
        Ready => "ready",
        Recording | StatusUnknown => "recording",
        Paused => "paused",
        Processing => "processing",
        UnsavedNotes => "unsaved_notes",
        Peer => "peer",
    };
    crate::listener::log(&format!(
        "meeting_delete failed stage=eligibility kind=none os=none partial=false origin={origin} eligibility={eligibility} cause={cause} target_scope={scope}"
    ));
}

pub fn recycle_meeting(
    meeting: &Meeting,
    unsaved_notes: bool,
) -> Result<String, super::meeting_delete::DeleteError> {
    recycle_meeting_diagnosed(meeting, unsaved_notes).0
}

pub fn recycle_meeting_diagnosed(
    meeting: &Meeting,
    unsaved_notes: bool,
) -> (
    Result<String, super::meeting_delete::DeleteError>,
    Option<&'static str>,
) {
    use super::meeting_delete::{DeleteError, DeleteStage, Eligibility};
    if meeting.device.is_some() {
        log_delete_refusal(Eligibility::Peer, "remote_meeting", "peer", "core");
        return (
            Err(DeleteError::Refused(Eligibility::Peer)),
            Some("remote_meeting"),
        );
    }
    let state = state_dir();
    let meetings = meetings_dir();
    if meeting.folder != meetings.join(&meeting.id)
        && meeting.folder != super::meeting_parts::inputs(&state).join(&meeting.id)
    {
        let source = super::store_io::invalid("Unknown meeting source");
        return (Err(DeleteStage::Selection.error(source).into()), None);
    }
    let mut refusal = None;
    let result = recycle_meeting_in(
        &state,
        &meetings,
        (&meeting.id, meeting.title.clone()),
        unsaved_notes,
        &super::live::NOTES_WRITE_LOCK,
        || reachable_status(crate::hex_engine::listener_status()),
        &mut refusal,
    );
    let cause = if let Some((eligibility, cause, scope)) = refusal {
        log_delete_refusal(eligibility, cause, scope, "core");
        Some(cause)
    } else {
        None
    };
    (result, cause)
}

/// Hex's status, or `None` when Hex is not running or never answers. After any other
/// failure Hex may still be recording, so the status stays unknown and refuses the delete.
fn reachable_status(
    status: Result<serde_json::Value, crate::hex_engine::HexError>,
) -> Option<serde_json::Value> {
    use crate::hex_engine::HexError::{HexNotRunning, Timeout};
    match status {
        Ok(status) => Some(status),
        Err(HexNotRunning | Timeout) => None,
        Err(_) => Some(serde_json::Value::Null),
    }
}

const DELETE_CANCEL_WAIT: std::time::Duration = std::time::Duration::from_secs(12);
const DELETE_NOTES_LOCK_WAIT: std::time::Duration = std::time::Duration::from_millis(500);

fn target_delete_ids(
    state: &Path,
    id: &str,
) -> Result<std::collections::BTreeSet<String>, super::meeting_delete::DeleteError> {
    use super::failure::AtStage;
    use super::meeting_delete::DeleteStage::EligibilityCheck;
    let mut ids = std::collections::BTreeSet::from([id.to_owned()]);
    if let Some(session) = super::meeting_parts::read(state, id).staged(EligibilityCheck)? {
        for part in session.parts {
            ids.insert(part.id);
        }
    }
    Ok(ids)
}

fn hex_delete_refusal(
    status: &serde_json::Value,
    ids: &std::collections::BTreeSet<String>,
) -> Option<DeleteRefusal> {
    use super::meeting_delete::Eligibility;
    let owner = status["id"].as_str();
    let selected = owner.is_none_or(|o| ids.contains(o));
    let scope = owner.map_or("unknown", |_| if selected { "target" } else { "other" });
    if !crate::hex_engine::supports_protocol(&status["protocol"]) {
        let cause = if status["protocol"].is_null() {
            "status_unknown"
        } else {
            "protocol_mismatch"
        };
        return Some((Eligibility::StatusUnknown, cause, "unknown"));
    }
    match status["meeting_state"].as_str() {
        Some("starting") if selected => Some((Eligibility::Recording, "starting", scope)),
        Some("recording") if selected => Some((Eligibility::Recording, "recording", scope)),
        Some("finishing" | "stopping" | "transcribing") if selected => {
            Some((Eligibility::Processing, "status_processing", scope))
        }
        Some(
            "starting" | "recording" | "paused" | "finishing" | "stopping" | "transcribing"
            | "idle" | "stopped" | "finished" | "complete",
        ) => None,
        _ => Some((Eligibility::StatusUnknown, "status_unknown", "unknown")),
    }
}

fn state_hard_refusal(
    state: &Path,
    meetings: &Path,
    id: &str,
    ids: &std::collections::BTreeSet<String>,
    has_hex: bool,
) -> Result<Option<DeleteRefusal>, super::meeting_delete::DeleteError> {
    use super::failure::AtStage;
    use super::meeting_delete::{DeleteStage::*, Eligibility};
    let mut grouped = false;
    for session in super::meeting_parts::list(state).staged(EligibilityCheck)? {
        grouped |= ids.contains(&session.id);
        if ids.contains(&session.id) && session.pending_start_ms.is_some() {
            return Ok(Some((Eligibility::Recording, "pending_start", "target")));
        }
        if ids.contains(&session.id) && session.phase == super::meeting_parts::Phase::Recording {
            return Ok(Some((Eligibility::Recording, "saved_recording", "target")));
        }
    }
    if !has_hex && !grouped {
        let manifest = meetings.join(id).join("manifest.json");
        let raw = super::store_io::read_bounded(&manifest, super::file_reads::SUMMARY_MAX)
            .staged(EligibilityCheck)?;
        let manifest: serde_json::Value = serde_json::from_slice(&raw)
            .map_err(io::Error::from)
            .staged(EligibilityCheck)?;
        match manifest["status"].as_str() {
            Some("starting" | "recording") => {
                return Ok(Some((
                    Eligibility::Recording,
                    "manifest_recording",
                    "target",
                )));
            }
            Some("transcribing") => {
                return Ok(Some((
                    Eligibility::Processing,
                    "manifest_processing",
                    "target",
                )));
            }
            _ => {}
        }
    }
    for part_id in ids {
        for root in [meetings.to_owned(), super::meeting_parts::inputs(state)] {
            if root
                .join(part_id)
                .join("final.pending")
                .try_exists()
                .staged(JobState)?
            {
                return Ok(Some((Eligibility::Processing, "final_pending", "target")));
            }
        }
    }
    Ok(None)
}

fn check_engine_locks_free(
    state: &Path,
    meetings: &Path,
    ids: &std::collections::BTreeSet<String>,
) -> Result<(), super::meeting_delete::DeleteError> {
    use super::meeting_delete::{DeleteStage::JobState, check_recycle_busy};
    for part_id in ids {
        for root in [meetings.to_owned(), super::meeting_parts::inputs(state)] {
            let folder = root.join(part_id);
            let _ = check_recycle_busy(Ok(false), &folder.join(".notes-engine.lock"), JobState)?;
        }
    }
    Ok(())
}

fn try_cancel_active_notes(
    state: &Path,
    ids: &std::collections::BTreeSet<String>,
    observed_any: &mut bool,
    completed_any: &mut bool,
) -> Result<bool, super::meeting_delete::DeleteError> {
    use super::failure::AtStage;
    use super::meeting_delete::DeleteStage::JobState;
    let mut transient = false;
    for part_id in ids {
        let probe = super::notes::attempt::active(state, part_id).and_then(|active| {
            if let Some(active) = active {
                *observed_any = true;
                super::notes::attempt::request_cancel(state, &active)?;
                *completed_any = true;
            }
            Ok(())
        });
        match probe.staged(JobState) {
            Ok(()) => {}
            Err(e) if e.source.kind() == io::ErrorKind::WouldBlock => transient = true,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(transient)
}

#[cfg(test)]
pub(crate) fn recycle_meeting_in_for_test(
    state: &Path,
    meetings: &Path,
    target: (&str, String),
    unsaved_notes: bool,
    notes_write_lock: &std::sync::Mutex<()>,
    status: impl FnMut() -> Option<serde_json::Value>,
    refusal: &mut Option<DeleteRefusal>,
) -> Result<String, super::meeting_delete::DeleteError> {
    recycle_meeting_in(
        state,
        meetings,
        target,
        unsaved_notes,
        notes_write_lock,
        status,
        refusal,
    )
}

/// Without a Hex `status`, the meeting's saved state decides. Only Hex knows about a
/// recording Sidenote has no record for, so then the manifest Hex writes decides.
fn recycle_meeting_in(
    state: &Path,
    meetings: &Path,
    (id, title): (&str, String),
    unsaved_notes: bool,
    notes_write_lock: &std::sync::Mutex<()>,
    status: impl FnMut() -> Option<serde_json::Value>,
    refusal: &mut Option<DeleteRefusal>,
) -> Result<String, super::meeting_delete::DeleteError> {
    recycle_meeting_with_wait(
        state,
        meetings,
        (id, title),
        unsaved_notes,
        notes_write_lock,
        status,
        refusal,
        DELETE_CANCEL_WAIT,
        DELETE_NOTES_LOCK_WAIT,
    )
}

#[allow(clippy::too_many_arguments)]
fn recycle_meeting_with_wait(
    state: &Path,
    meetings: &Path,
    (id, title): (&str, String),
    unsaved_notes: bool,
    notes_write_lock: &std::sync::Mutex<()>,
    mut status: impl FnMut() -> Option<serde_json::Value>,
    refusal: &mut Option<DeleteRefusal>,
    cancel_wait: std::time::Duration,
    notes_lock_wait: std::time::Duration,
) -> Result<String, super::meeting_delete::DeleteError> {
    use super::failure::AtStage;
    use super::meeting_delete::{DeleteError, DeleteStage::*, Eligibility, MeetingClaim, Storage};
    if unsaved_notes {
        *refusal = Some((Eligibility::UnsavedNotes, "unsaved_notes", "target"));
        return Err(DeleteError::Refused(Eligibility::UnsavedNotes));
    }
    let storage = Storage::new(meetings, state).staged(Setup)?;
    let settle = super::settle::Store::new(state.to_owned(), meetings.to_owned());
    let cancel_deadline = std::time::Instant::now() + cancel_wait;
    let lock_deadline = std::time::Instant::now() + notes_lock_wait;
    let mut observed_any = false;
    let mut completed_any = false;
    loop {
        let mut claims = (None, None, None);
        *refusal = None;
        let mut refuse = |eligibility, cause, scope| {
            *refusal = Some((eligibility, cause, scope));
            Ok(eligibility)
        };
        let result = storage.delete(
            id,
            title.clone(),
            chrono::Utc::now().timestamp_millis(),
            |ids| {
                let hex = status();
                if let Some(hex_refusal) = hex.as_ref().and_then(|s| hex_delete_refusal(s, ids)) {
                    return refuse(hex_refusal.0, hex_refusal.1, hex_refusal.2);
                }
                if let Some(state_refusal) =
                    state_hard_refusal(state, meetings, id, ids, hex.is_some())?
                {
                    return refuse(state_refusal.0, state_refusal.1, state_refusal.2);
                }
                check_engine_locks_free(state, meetings, ids)?;
                for id in ids {
                    if super::notes::queue::recycle_busy(state, id)?
                        || super::meeting_router::jobs::recycle_busy(state, id)?
                    {
                        return refuse(Eligibility::Processing, "job_active", "target");
                    }
                }
                let live = notes_write_lock.try_lock().ok();
                let (cause, scope) = if live.is_none() {
                    ("notes_lock_unavailable", "global")
                } else {
                    ("settle_pending", "target")
                };
                if let (Some(live), Some(settle)) = (live, settle.recycle_claim(ids)?) {
                    let scripts = MeetingClaim::try_lock(&state.join("local/notes-script.lock"))
                        .map_err(|e| ScriptLock.lock_error(e))?;
                    let _ = claims.0.insert(live);
                    let _ = claims.1.insert(settle);
                    let _ = claims.2.insert(scripts);
                    Ok(Eligibility::Ready)
                } else {
                    refuse(Eligibility::Processing, cause, scope)
                }
            },
            |_| Ok(()),
        );
        if matches!(
            &result,
            Err(DeleteError::RefusedBusy(failure))
                if matches!(failure.stage, WriterClaims | JobState)
        ) {
            let ids = target_delete_ids(state, id)?;
            let hex = status();
            if let Some(hex_refusal) = hex.as_ref().and_then(|s| hex_delete_refusal(s, &ids)) {
                *refusal = Some(hex_refusal);
                return Err(DeleteError::Refused(hex_refusal.0));
            }
            if let Some(state_refusal) =
                state_hard_refusal(state, meetings, id, &ids, hex.is_some())?
            {
                *refusal = Some(state_refusal);
                return Err(DeleteError::Refused(state_refusal.0));
            }
            let transient =
                try_cancel_active_notes(state, &ids, &mut observed_any, &mut completed_any)?;
            if observed_any || transient {
                if std::time::Instant::now() >= cancel_deadline {
                    if completed_any {
                        *refusal =
                            Some((Eligibility::Processing, "notes_stopping_timeout", "target"));
                    }
                    return result;
                }
                std::thread::park_timeout(std::time::Duration::from_millis(20));
                continue;
            }
        }
        if matches!(
            (&result, *refusal),
            (
                Err(DeleteError::Refused(Eligibility::Processing)),
                Some((Eligibility::Processing, "notes_lock_unavailable", "global"))
            )
        ) && std::time::Instant::now() < lock_deadline
        {
            std::thread::park_timeout(std::time::Duration::from_millis(10));
            continue;
        }
        return result;
    }
}

pub fn scan() -> (Vec<Meeting>, Vec<String>) {
    let state = state_dir();
    let (meetings, mut errors) = scan_catalog(&state, &meetings_dir(), &peers_dir());
    if !super::file_reads::refreshing() {
        errors.extend(super::sync_state::reconcile(&state));
    }
    super::ask_all::prune_expired(&state);
    (meetings, errors)
}

pub(super) fn scan_migration(state: &Path, local: &Path, peers: &Path) -> io::Result<Vec<Meeting>> {
    let mut skipped = 0;
    let (meetings, mut errors) = scan_catalog_with(state, local, peers, Some(&mut skipped));
    if skipped > 0 {
        let message = format!("config migration skipped {skipped} malformed meeting summaries");
        if state == state_dir() {
            crate::listener::log(&message);
        } else {
            crate::listener::log_at(&state.join("sidenote.log"), &message);
        }
    }
    if !super::file_reads::refreshing() {
        errors.extend(super::sync_state::reconcile(state));
    }
    if !errors.is_empty() {
        return Err(super::store_io::invalid(
            "Could not inspect meetings for feature migration",
        ));
    }
    Ok(meetings)
}

const SUPPRESSION_ERROR: &str = "Could not read deleted meeting IDs";

fn own_source_device(state: &Path) -> Option<String> {
    super::DeviceSettings::read_in(state)
        .ok()
        .and_then(|settings| (!settings.id.is_empty()).then_some(settings.id))
}

fn peer_source_device(
    folder: &str,
    own: Option<&str>,
    markers: &[(String, String)],
) -> Option<String> {
    if super::device::valid_id(folder) {
        return (own != Some(folder)).then(|| folder.into());
    }
    let folder = folder.to_lowercase();
    let mut matches = markers
        .iter()
        .filter(|(id, name)| own != Some(id.as_str()) && name.to_lowercase() == folder)
        .map(|(id, _)| id);
    let first = matches.next()?;
    matches.next().is_none().then(|| first.clone())
}

impl Meeting {
    /// Orders meetings newest first, breaking timestamp ties deterministically by id.
    pub fn cmp_newest_first(a: &Self, b: &Self) -> std::cmp::Ordering {
        b.started.cmp(&a.started).then_with(|| b.id.cmp(&a.id))
    }
}

pub fn scan_catalog(state: &Path, local: &Path, peers: &Path) -> (Vec<Meeting>, Vec<String>) {
    scan_catalog_with(state, local, peers, None)
}

fn scan_catalog_with(
    state: &Path,
    local: &Path,
    peers: &Path,
    mut skipped: Option<&mut usize>,
) -> (Vec<Meeting>, Vec<String>) {
    let Ok(suppressed) = super::meeting_delete::suppressed_ids(state) else {
        return (vec![], vec![SUPPRESSION_ERROR.into()]);
    };
    let own_source = own_source_device(state);
    let (edits, warning) = ScanEdits::read(state);
    let (mut meetings, mut errors) = scan_sources_filtered(
        state,
        local,
        peers,
        &suppressed,
        skipped.as_deref_mut(),
        &edits,
    );
    errors.extend(warning);
    match super::meeting_parts::list_undamaged(state) {
        Ok((parts, damaged)) => {
            if damaged {
                errors.push("Could not read meeting parts".into());
            }
            meetings.retain(|m| {
                m.device.is_some() || !parts.iter().any(|s| s.parts.iter().any(|p| p.id == m.id))
            });
            for session in parts {
                if suppressed.contains(&session.id) {
                    continue;
                }
                let folder = super::meeting_parts::inputs(state).join(&session.id);
                let show_linked_text = session.shows_linked_text();
                let joined = (!show_linked_text).then_some((&session, state, local));
                let loaded = scan_pending(&folder, joined, None, &edits).inspect_err(|error| {
                    if let Some(count) = skipped.as_deref_mut()
                        && error.is::<InvalidSummary>()
                    {
                        *count += 1;
                    } else {
                        errors.push("Could not read split meeting input".into());
                    }
                });
                if let Ok(Some(mut m)) = loaded {
                    m.minutes = Some(session.elapsed_ms().div_ceil(60_000));
                    if let [part] = &session.parts[..]
                        && !session.ended_in_hex()
                    {
                        m.interrupted |= super::notes::queue::interrupted(&local.join(&part.id));
                    }
                    if show_linked_text
                        && let Ok(text) = session.view_text(local).inspect_err(|e| {
                            if e.kind() != io::ErrorKind::NotFound {
                                errors.push("Could not read linked meeting text".into());
                            }
                        })
                    {
                        let text = super::speaker_labels::Labels::load(&folder).render(text);
                        m.replace_linked_transcript(text);
                    }
                    m.source_device_id = own_source.clone();
                    meetings.push(m);
                }
            }
            meetings.sort_by(Meeting::cmp_newest_first);
        }
        Err(_) => errors.push("Could not read meeting parts".into()),
    }
    (meetings, errors)
}

/// Local ids reserve their place even while a summary is arriving or cannot be read.
pub fn scan_sources(local: &Path, peers: &Path) -> (Vec<Meeting>, Vec<String>) {
    let state = state_dir();
    let Ok(suppressed) = super::meeting_delete::suppressed_ids(&state) else {
        return (vec![], vec![SUPPRESSION_ERROR.into()]);
    };
    let (edits, warning) = ScanEdits::read(&state);
    let (meetings, mut errors) =
        scan_sources_filtered(&state, local, peers, &suppressed, None, &edits);
    errors.extend(warning);
    (meetings, errors)
}

fn scan_sources_filtered(
    state: &Path,
    local: &Path,
    peers: &Path,
    suppressed: &BTreeSet<String>,
    mut skipped: Option<&mut usize>,
    edits: &ScanEdits,
) -> (Vec<Meeting>, Vec<String>) {
    let (mut meetings, mut errors) = scan_in_filtered(
        state,
        local,
        true,
        suppressed,
        skipped.as_deref_mut(),
        edits,
    );
    let own_source = own_source_device(state);
    for meeting in &mut meetings {
        meeting.source_device_id = own_source.clone();
    }
    let mut ids: BTreeSet<String> = meetings.iter().map(|m| m.id.clone()).collect();
    match super::file_reads::dir_iter(local) {
        Ok(entries) => {
            for entry in entries.take(super::file_reads::ENTRIES_MAX) {
                match entry.and_then(|entry| listed_folder(entry.path())) {
                    Ok(Some(folder)) => {
                        ids.insert(
                            folder
                                .file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .into_owned(),
                        );
                    }
                    Ok(None) => {}
                    Err(_) => errors.push("Could not read a local meeting entry".into()),
                }
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(_) => errors.push("Could not list local meeting ids".into()),
    }
    let markers = match super::graph_version::marker_names(state) {
        Ok(markers) => markers,
        Err(_) => {
            errors.push("Could not read device format markers".into());
            Vec::new()
        }
    };
    match super::file_reads::dir_iter(peers) {
        Ok(entries) => {
            let mut devices = Vec::new();
            for entry in entries.take(super::file_reads::ENTRIES_MAX) {
                match entry.and_then(|entry| listed_folder(entry.path())) {
                    Ok(Some(folder)) => devices.push(folder),
                    Ok(None) => {}
                    Err(_) => errors.push("Could not read a peer device folder".into()),
                }
            }
            devices.sort();
            for folder in devices {
                let device = folder
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                let (peer_meetings, peer_errors) = scan_in_filtered(
                    state,
                    &folder,
                    false,
                    suppressed,
                    skipped.as_deref_mut(),
                    edits,
                );
                errors.extend(
                    peer_errors
                        .into_iter()
                        .map(|e| format!("from {device}: {e}")),
                );
                let source_device = peer_source_device(&device, own_source.as_deref(), &markers);
                for mut meeting in peer_meetings {
                    if ids.insert(meeting.id.clone()) {
                        meeting.device = Some(device.clone());
                        meeting.source_device_id = source_device.clone();
                        meetings.push(meeting);
                    }
                }
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(_) => errors.push("Could not read peer meetings".into()),
    }
    meetings.sort_by(Meeting::cmp_newest_first);
    (meetings, errors)
}
/// Returns saved and complete pending local meetings, newest first, plus read errors.
pub fn scan_in(root: &Path) -> (Vec<Meeting>, Vec<String>) {
    scan_in_mode(root, true)
}
pub(super) fn scan_in_mode(root: &Path, pending: bool) -> (Vec<Meeting>, Vec<String>) {
    let state = state_dir();
    let Ok(suppressed) = super::meeting_delete::suppressed_ids(&state) else {
        return (vec![], vec![SUPPRESSION_ERROR.into()]);
    };
    let own_source = own_source_device(&state);
    let (edits, warning) = ScanEdits::read(&state);
    let (mut meetings, mut errors) =
        scan_in_filtered(&state, root, pending, &suppressed, None, &edits);
    errors.extend(warning);
    for meeting in &mut meetings {
        meeting.source_device_id = own_source.clone();
    }
    (meetings, errors)
}

fn load_scan_folder(
    state: &Path,
    folder: &Path,
    pending: bool,
    track_skipped: bool,
    edits: &ScanEdits,
) -> (Option<Meeting>, Option<String>, usize) {
    let id = folder.file_name().unwrap_or_default().to_string_lossy();
    if super::recording_guard::hidden(state, folder, &id) {
        return (None, None, 0);
    }
    let saved = match saved_meeting(folder) {
        Ok(saved) => saved,
        Err(_) => {
            super::file_reads::not_refreshed(folder);
            return (None, Some(format!("Could not read meeting {id}")), 0);
        }
    };
    let loaded = if saved {
        Meeting::load_inner(
            super::file_reads::read_published,
            folder,
            false,
            None,
            pending.then_some(state),
            edits,
        )
        .map(Some)
    } else if pending {
        scan_pending(folder, None, Some(state), edits)
    } else {
        return (None, None, 0);
    };
    match loaded {
        Ok(m) => (m, None, 0),
        Err(error) => {
            super::file_reads::not_refreshed(folder);
            if track_skipped && error.is::<InvalidSummary>() {
                (None, None, 1)
            } else {
                (None, Some(format!("Could not read meeting {id}")), 0)
            }
        }
    }
}

fn scan_in_filtered(
    state: &Path,
    root: &Path,
    pending: bool,
    suppressed: &BTreeSet<String>,
    mut skipped: Option<&mut usize>,
    edits: &ScanEdits,
) -> (Vec<Meeting>, Vec<String>) {
    let mut meetings = Vec::new();
    let mut errors = Vec::new();
    let mut folders = Vec::new();
    match super::file_reads::dir_iter(root) {
        Ok(entries) => {
            for entry in entries.take(super::file_reads::ENTRIES_MAX) {
                let folder = match entry.and_then(|entry| listed_folder(entry.path())) {
                    Ok(Some(folder)) => folder,
                    Ok(None) => continue,
                    Err(_) => {
                        errors.push("Could not read a meeting folder entry".into());
                        continue;
                    }
                };
                let id = folder.file_name().unwrap_or_default().to_string_lossy();
                if !suppressed.contains(id.as_ref()) {
                    folders.push(folder);
                }
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(_) => errors.push("Could not read the meetings folder".into()),
    }
    let track_skipped = skipped.is_some();
    if super::file_reads::refreshing() && folders.len() > 8 {
        let workers = std::thread::available_parallelism()
            .map_or(4, |n| n.get().clamp(2, 6))
            .min(folders.len());
        let chunk_size = folders.len().div_ceil(workers);
        let chunks: Vec<_> = std::thread::scope(|s| {
            let handles: Vec<_> = folders
                .chunks(chunk_size)
                .map(|chunk| {
                    s.spawn(move || {
                        let scope = super::file_reads::Scope::begin();
                        let mut part_meetings = Vec::with_capacity(chunk.len());
                        let mut part_errors = Vec::new();
                        let mut part_skipped = 0usize;
                        for folder in chunk {
                            let (meeting, error, skip) =
                                load_scan_folder(state, folder, pending, track_skipped, edits);
                            if let Some(meeting) = meeting {
                                part_meetings.push(meeting);
                            }
                            if let Some(error) = error {
                                part_errors.push(error);
                            }
                            part_skipped += skip;
                        }
                        (part_meetings, part_errors, part_skipped, scope.take_cache())
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().unwrap())
                .collect()
        });
        for (part_meetings, part_errors, part_skipped, cache) in chunks {
            meetings.extend(part_meetings);
            errors.extend(part_errors);
            if let Some(count) = skipped.as_deref_mut() {
                *count += part_skipped;
            }
            super::file_reads::merge_cache(cache);
        }
    } else {
        for folder in &folders {
            let (meeting, error, skip) =
                load_scan_folder(state, folder, pending, track_skipped, edits);
            if let Some(meeting) = meeting {
                meetings.push(meeting);
            }
            if let Some(error) = error {
                errors.push(error);
            }
            if let Some(count) = skipped.as_deref_mut() {
                *count += skip;
            }
        }
    }
    meetings.sort_by(Meeting::cmp_newest_first);
    (meetings, errors)
}

/// Loads one located folder with the scan's saved/pending rules and source-device labels.
pub(super) fn load_scanned(
    state: &Path,
    folder: &Path,
    pending: bool,
    device: Option<&str>,
) -> Option<Meeting> {
    let (meeting, _, _) =
        load_scan_folder(state, folder, pending, false, &ScanEdits::read(state).0);
    let mut meeting = meeting?;
    let own = own_source_device(state);
    if let Some(device) = device {
        let markers = super::graph_version::marker_names(state).unwrap_or_default();
        meeting.device = Some(device.into());
        meeting.source_device_id = peer_source_device(device, own.as_deref(), &markers);
    } else {
        meeting.source_device_id = own;
    }
    Some(meeting)
}

fn scan_pending(
    folder: &Path,
    joined: Option<(&super::meeting_parts::Meeting, &Path, &Path)>,
    notes_state: Option<&Path>,
    edits: &ScanEdits,
) -> Result<Option<Meeting>, Box<dyn std::error::Error + Send + Sync>> {
    match Meeting::pending_complete(super::file_reads::read_published, folder) {
        Ok(true) => Meeting::load_inner(
            super::file_reads::read_published,
            folder,
            true,
            joined,
            notes_state,
            edits,
        )
        .map(Some),
        Ok(false) => Ok(None),
        Err(error)
            if error
                .downcast_ref::<io::Error>()
                .is_some_and(|e| e.kind() == io::ErrorKind::NotFound) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

pub(super) fn saved_meeting(folder: &Path) -> io::Result<bool> {
    if folder.join("english-summary.json").try_exists()? {
        return Ok(true);
    }
    match fs::metadata(folder.join(super::live::NOTES_FILE)) {
        Ok(metadata) => Ok(metadata.is_file()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

pub(super) fn listed_folder(path: PathBuf) -> io::Result<Option<PathBuf>> {
    match fs::symlink_metadata(&path) {
        Ok(metadata) => {
            Ok((metadata.is_dir() && !crate::platform::linked(&metadata)).then_some(path))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub fn nice_date(date: &str) -> String {
    NaiveDate::parse_from_str(date, "%Y-%m-%d")
        .map(|d| d.format("%-d %b").to_string())
        .unwrap_or_else(|_| date.into())
}

#[cfg(test)]
#[test]
fn original_speaker_rename_changes_catalog_revision_without_english_transcript() {
    use super::meeting_router::{english_fallback, jobs};

    let id = "1800000000000-949";
    let folder = meetings_dir().join(id);
    let routed_dir = state_dir().join("local/transcripts").join(id);
    fs::create_dir_all(&folder).unwrap();
    fs::create_dir_all(&routed_dir).unwrap();
    let baseline =
        jobs::read_baseline(br#"{"source":"system","speaker":"s1","text":"Original words"}"#)
            .unwrap();
    let routed = english_fallback(&baseline, &Default::default(), "fixture".into(), "fixture");
    fs::write(
        routed_dir.join("transcript.segments.v1.json"),
        serde_json::to_vec(&routed).unwrap(),
    )
    .unwrap();
    let load = |name: &str| {
        let manifest = serde_json::json!({
            "status": "complete",
            "speakers": [{"id": "s1", "name": name, "from": "user"}],
        });
        fs::write(folder.join("manifest.json"), manifest.to_string()).unwrap();
        let meeting = Meeting::load_pending(&folder).unwrap();
        assert_eq!(
            meeting.routed.as_ref().unwrap().original_lines()[0].who,
            name
        );
        meeting
    };
    let before = load("Alice");
    let after = load("Bob");
    assert!(before.transcript_raw.is_empty() && after.transcript_raw.is_empty());
    assert_ne!(before.routed_revision, after.routed_revision);
}

#[cfg(test)]
mod transcript_parse_tests {
    use super::*;

    fn tuples(lines: Vec<Line>) -> Vec<(String, Option<u64>, String, String, String)> {
        lines
            .into_iter()
            .map(|line| (line.at, line.seconds, line.who, line.language, line.text))
            .collect()
    }

    fn regex_reference(raw: &str) -> Vec<Line> {
        let timed =
            Regex::new(r"^\[(\d+):(\d+):(\d+)(?:\.(\d+))?\] (\S+) \(([^)]*)\): ?(.*)$").unwrap();
        let untimed_label =
            Regex::new(r"^(?:(Speaker [A-Za-z0-9]+)|\(([^)]{1,30})\)):(?: (.*))?$").unwrap();
        let language_tail = Regex::new(r"\s*\(([A-Za-z]+(?:\+[A-Za-z]+)*)\)$").unwrap();
        let mut lines = Vec::new();
        for raw in raw.lines() {
            if let Some(c) = timed.captures(raw.trim()) {
                let at = format!(
                    "{:02}:{:02}:{:02}",
                    c[1].parse::<u64>().unwrap_or(0),
                    c[2].parse::<u64>().unwrap_or(0),
                    c[3].parse::<u64>().unwrap_or(0)
                );
                lines.push(Line {
                    seconds: Some(seconds(&at).unwrap_or(0)),
                    at,
                    who: c[5].replace('_', " "),
                    language: c[6].into(),
                    text: c[7].trim().into(),
                });
            } else if !raw.trim().is_empty()
                && !raw.starts_with('#')
                && let Some(last) = lines.last_mut()
            {
                last.text.push(' ');
                last.text.push_str(raw.trim());
            }
        }
        if !lines.is_empty() {
            return lines;
        }
        let body: Vec<&str> = raw
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .collect();
        let labelled = body.iter().any(|l| untimed_label.is_match(l));
        for l in body {
            let (who, mut language, text) = match untimed_label.captures(l) {
                Some(c) => (
                    c.get(1).map_or("", |m| m.as_str()).to_string(),
                    c.get(2).map_or("", |m| m.as_str()).to_string(),
                    c.get(3).map_or("", |m| m.as_str()).trim().to_string(),
                ),
                None if labelled => {
                    if let Some(last) = lines.last_mut() {
                        last.text.push(' ');
                        last.text.push_str(l);
                        continue;
                    }
                    (String::new(), String::new(), l.to_string())
                }
                None => (String::new(), String::new(), l.to_string()),
            };
            let mut text = text;
            if let Some(c) = language_tail.captures(&text) {
                language = c[1].to_string();
                text.truncate(c.get(0).map_or(text.len(), |m| m.start()));
            }
            if !text.is_empty() {
                lines.push(Line {
                    at: String::new(),
                    seconds: None,
                    who,
                    language,
                    text,
                });
            }
        }
        lines
    }

    #[test]
    fn manual_parser_matches_the_former_regex_edges() {
        for raw in [
            "[00:00:01.250] Mira_Fennick (English): Hello\ncontinued here\n# a comment\n[01:02:03] You ():  spaced text  \n",
            "[1:2:3] You (English): unpadded\n[00:61:99] Them (English): invalid clock\n",
            "[00:00:01] Asha Rao (English): not a timed speaker label\nplain continuation\n",
            "Speaker A: First\ncontinued\n(English): Second line   (Hindi+English)\nplain\n",
            "First line\nSecond line (English)\nThird line noise (not-a-language?)\n",
            "(Hindi): मूल पाठ\nSpeaker 9: Speaker text\nmore\n",
            "  # heading\n\nSpeaker A:\nnext\n",
            "[00:00:01x] You (English): malformed\n[00:00:02.] You (English): malformed fraction\nplain\n",
            "Speaker A:no space\n(English):no space either\nSpeaker A: spaced\ncontinued\n",
            "[٩:٠٠:٠١] You (English): unicode digits\nplain\n",
            "[00:00:02.٥٥] You (English): unicode fraction\nplain\n",
        ] {
            assert_eq!(
                tuples(parse_transcript(raw)),
                tuples(regex_reference(raw)),
                "{raw:?}"
            );
        }
    }
}

#[cfg(test)]
mod quick_title_tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn invalid_timestamp_preserves_line_slot() {
        let dir = folder("invalid-slot");
        fs::write(dir.join("english-summary.json"), r#"{"title":"Test"}"#).unwrap();
        fs::write(
            dir.join("english-transcript.md"),
            "[00:60:00.000] You (English): First\n[00:00:01.500] Maya (English): Second\n",
        )
        .unwrap();
        let meeting = Meeting::load(&dir).unwrap();
        assert_eq!(
            meeting.line_starts_ms().collect::<Vec<_>>(),
            [None, Some(1500)]
        );
    }

    #[test]
    fn fractional_citation_targets_the_containing_line_and_never_the_next_one() {
        let dir = folder("fractional-citation");
        fs::write(
            dir.join("english-summary.json"),
            r#"{"title":"Workshop plan"}"#,
        )
        .unwrap();
        fs::write(dir.join("english-transcript.md"), "[00:01:00.000] You (English): First paragraph\n[00:01:03.000] Maya (English): Next paragraph\n").unwrap();
        let meeting = Meeting::load(&dir).unwrap();
        assert_eq!(meeting.target("01:02.520"), Some(0));
        assert_eq!(meeting.target("00:01:02.520"), Some(0));
        assert_eq!(meeting.target("1:03"), Some(1));
        fs::write(
            dir.join("english-transcript.md"),
            "[00:01:02.800] You (English): Later\n[00:01:02.100] Maya (English): Earlier\n",
        )
        .unwrap();
        let overlap = Meeting::load(&dir).unwrap();
        assert_eq!(overlap.target("1:02.520"), Some(1));
        assert_eq!(overlap.target("1:02.900"), Some(0));
        assert_eq!(seconds("1:62.520"), None);
        assert_eq!(seconds("1:02.bad"), None);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn default_manifest_keeps_the_summary_title_and_explicit_titles_win() {
        let dir = folder("default-title");
        fs::write(
            dir.join("english-summary.json"),
            r#"{"title":"Workshop launch plan"}"#,
        )
        .unwrap();
        for source in ["default", "user", "calendar", "call"] {
            fs::write(
                dir.join("manifest.json"),
                format!(r#"{{"title":"Meeting at 15:14","title_source":"{source}"}}"#),
            )
            .unwrap();
            let m = Meeting::load(&dir).unwrap();
            assert_eq!(
                m.title,
                if source == "default" {
                    "Workshop launch plan"
                } else {
                    "Meeting at 15:14"
                }
            );
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn summary_titles_are_bounded_without_changing_the_stored_task() {
        let mut todo = Todo {
            task: "Original task identity from the meeting".into(),
            title: "Prepare the revised workshop materials and check every printed sample before the next planning meeting".into(),
            ..Todo::default()
        };
        assert_eq!(todo.title(), "Prepare the revised workshop materials");
        assert_eq!(todo.description(), todo.full_title());
        assert_eq!(todo.text(), "Original task identity from the meeting");
        todo.description = "Keep the written description.".into();
        assert_eq!(todo.description(), "Keep the written description.");
        todo.title = "Review the field guide".into();
        assert_eq!(todo.title(), todo.full_title());
        todo.title = "Review extraordinarily detailed documentation before Friday".into();
        assert!(todo.title().chars().count() <= 45);
        assert!(todo.title().split_whitespace().count() <= 6);
    }

    #[test]
    fn old_and_v2_task_fields_remain_readable() {
        let old: Todo = serde_json::from_str(r#"{"task":"Send the plan"}"#).unwrap();
        assert_eq!(old.task, "Send the plan");
        assert!(old.id.is_empty());
        assert!(old.subtasks.is_empty());
        let raw = r#"{"task":"Send the plan","id":"stable-id","title":"Send the plan","description":"Include the agreed date.","status":"waiting","waiting_on":{"task_id":"blocker"},"team":"Design","subtasks":[{"id":"child","title":"Check date","done":true}],"span":["00:00:01","00:00:10"]}"#;
        let task: Todo = serde_json::from_str(raw).unwrap();
        assert_eq!(task.id, "stable-id");
        assert_eq!(
            task.waiting_on.as_ref().unwrap().task_id.as_deref(),
            Some("blocker")
        );
        assert!(task.subtasks[0].done);
        let roundtrip: Todo = serde_json::from_str(&serde_json::to_string(&task).unwrap()).unwrap();
        assert_eq!(roundtrip.description, task.description);
        assert_eq!(roundtrip.team.as_deref(), Some("Design"));
        assert_eq!(roundtrip.span, task.span);
    }

    #[test]
    fn personal_notes_without_a_summary_appear_in_saved_meetings() {
        let root = std::env::temp_dir().join(format!("notes-only-{}", std::process::id()));
        let folder = root.join("123456789-1");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("notes.md"), "Keep this thought").unwrap();
        let (meetings, errors) = scan_in(&root);
        assert!(errors.is_empty());
        assert_eq!(meetings.len(), 1);
        assert_eq!(meetings[0].notes, "Keep this thought");
        assert!(meetings[0].summary.title.is_empty());
        fs::write(folder.join("english-summary.json"), "invalid").unwrap();
        let (meetings, errors) = scan_in(&root);
        assert!(meetings.is_empty());
        assert_eq!(errors.len(), 1);
        fs::write(folder.join("english-summary.json"), "").unwrap();
        let (meetings, errors) = scan_in(&root);
        assert!(meetings.is_empty());
        assert_eq!(errors.len(), 1);
        fs::remove_dir_all(root).unwrap();
    }

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("quick-title-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn complete_local_meetings_without_notes_are_listed_but_peers_are_not() {
        let root = folder("pending-list");
        let local = root.join("local");
        let peers = root.join("peers/device");
        for (base, id, status) in [
            (&local, "1000-1", "complete"),
            (&local, "2000-2", "recording"),
            (&peers, "3000-3", "complete"),
        ] {
            let d = base.join(id);
            fs::create_dir_all(&d).unwrap();
            fs::write(
                d.join("manifest.json"),
                format!(r#"{{"status":"{status}","created_at_ms":1000,"title":"Planning"}}"#),
            )
            .unwrap();
            fs::write(
                d.join("english-transcript.md"),
                "[00:00:01] You (English): Plan the launch.",
            )
            .unwrap();
            fs::write(d.join("quick-title.json"), r#"{"title":"Launch plan"}"#).unwrap();
        }
        let (meetings, errors) = scan_sources(&local, &root.join("peers"));
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(meetings.len(), 1);
        let m = &meetings[0];
        assert_eq!(m.id, "1000-1");
        assert_eq!(m.title, "Launch plan");
        assert!(!m.has_summary());
        assert_eq!(m.lines.len(), 1);
        let known = meetings
            .iter()
            .filter(|m| m.has_summary())
            .map(|m| m.id.clone())
            .collect();
        assert_eq!(
            pending_quick_title(&local, 0, &known).as_deref(),
            Some("Launch plan")
        );
        assert!(Meeting::load_pending(&local.join("2000-2")).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn reads_and_cleans_a_title() {
        let dir = folder("clean");
        let file = dir.join("quick-title.json");
        fs::write(
            &file,
            r#"{"title":"  Website  launch\nand pre-orders ","model":"m","created":"c"}"#,
        )
        .unwrap();
        assert_eq!(
            read_quick_title(&dir).as_deref(),
            Some("Website launch and pre-orders")
        );
        fs::write(&file, r#"{"title":"   "}"#).unwrap();
        assert_eq!(read_quick_title(&dir), None);
        fs::write(&file, "{not json").unwrap();
        assert_eq!(read_quick_title(&dir), None);
        fs::write(&file, format!(r#"{{"title":"{}"}}"#, "x".repeat(9000))).unwrap();
        assert_eq!(read_quick_title(&dir), None);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn finds_the_newest_new_meeting() {
        let root = folder("pending");
        for (id, title) in [("1000-1", "Old"), ("2000-2", "Newer"), ("3000-3", "Known")] {
            let d = root.join(id);
            fs::create_dir_all(&d).unwrap();
            fs::write(
                d.join("quick-title.json"),
                format!(r#"{{"title":"{title}"}}"#),
            )
            .unwrap();
        }
        let known: HashSet<String> = ["3000-3".to_string()].into();
        assert_eq!(
            pending_quick_title(&root, 1500, &known).as_deref(),
            Some("Newer")
        );
        assert_eq!(pending_quick_title(&root, 2500, &known), None);
        let _ = fs::remove_dir_all(root);
    }
}

#[cfg(test)]
mod diary_title_tests {
    use super::diary_title;
    #[test]
    fn provenance_and_empty_titles() {
        assert_eq!(diary_title(Some("11:00"), None, " "), "Untitled meeting");
        assert_eq!(
            diary_title(Some("Meeting on 11 Nov at 11:00"), None, "Paper workshop"),
            "Paper workshop"
        );
        assert_eq!(
            diary_title(Some("11:00"), Some("user"), "Paper workshop"),
            "11:00"
        );
        assert_eq!(diary_title(Some(" "), Some("user"), " Summary "), "Summary");
    }
}

#[cfg(test)]
#[path = "meetings/paused_delete_tests.rs"]
pub(super) mod paused_delete_tests;

#[cfg(test)]
mod external_end_catalog_tests;

#[cfg(test)]
pub(crate) fn assert_delete_refusal_log_with_idle_fixture() {
    use super::meeting_delete::{DeleteError, Eligibility};
    let (root, meetings) = (state_dir(), meetings_dir());
    let id = "100-1";
    let folder = meetings.join(id);
    let manifest = br#"{"status":"complete"}"#;
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("manifest.json"), manifest).unwrap();
    let summary =
        serde_json::json!({"title":"Synthetic", "todo":[{"task":"Agenda","owner":"Fixture"}]});
    super::settle::Store::new(root.clone(), meetings)
        .publish_summary(id, &summary, true)
        .unwrap();
    for entry in fs::read_dir(root.join("memory/settle-log")).unwrap() {
        let path = entry.unwrap().path();
        if path.to_string_lossy().ends_with(".done.json") {
            fs::remove_file(path).unwrap();
        }
    }
    let meeting = Meeting::load(&folder).unwrap();
    for lock in [false, true] {
        let _held = lock.then(|| super::live::NOTES_WRITE_LOCK.lock().unwrap());
        assert!(matches!(
            recycle_meeting(&meeting, false),
            Err(DeleteError::Refused(Eligibility::Processing))
        ));
    }
    let log = fs::read_to_string(log_path()).unwrap();
    let lines: Vec<_> = log
        .lines()
        .filter_map(|line| line.split_once("meeting_delete failed "))
        .map(|(_, diagnostic)| diagnostic)
        .collect();
    assert_eq!(
        lines,
        [
            "stage=eligibility kind=none os=none partial=false origin=core eligibility=processing cause=settle_pending target_scope=target",
            "stage=eligibility kind=none os=none partial=false origin=core eligibility=processing cause=notes_lock_unavailable target_scope=global",
        ]
    );
    assert_eq!(fs::read(folder.join("manifest.json")).unwrap(), manifest);
    assert!(folder.join("english-summary.json").is_file());
}

#[cfg(test)]
mod recycle_tests {
    use super::*;
    use crate::core::meeting_delete::{
        DeleteError, DeleteStage, Eligibility, MeetingClaim, busy, writer_claim,
    };

    #[test]
    fn recycling_requires_a_reviewed_hex_protocol() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let meetings = temp.path().join("meetings");
        let id = "100-1";
        let source = meetings.join(id);
        fs::create_dir_all(&source).unwrap();
        fs::create_dir(&state).unwrap();
        fs::write(source.join("manifest.json"), br#"{"status":"complete"}"#).unwrap();
        fs::write(source.join("transcript.ndjson"), b"synthetic").unwrap();
        let notes_write_lock = std::sync::Mutex::new(());
        let recycle = |protocol| {
            recycle_meeting_in(
                &state,
                &meetings,
                (id, "Synthetic".into()),
                false,
                &notes_write_lock,
                || Some(serde_json::json!({"protocol":protocol,"meeting_state":"idle"})),
                &mut None,
            )
        };
        assert!(matches!(
            recycle(7),
            Err(DeleteError::Refused(Eligibility::StatusUnknown))
        ));
        assert_eq!(
            fs::read(source.join("transcript.ndjson")).unwrap(),
            b"synthetic"
        );
        recycle(6).expect("confirmed idle with protocol 6 allows recycling");
    }

    #[test]
    fn busy_and_late_writers_cannot_recreate_recycled_state() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let meetings = temp.path().join("meetings");
        let notes_write_lock = std::sync::Mutex::new(());
        let id = "100-1";
        let source = meetings.join(id);
        fs::create_dir_all(&source).unwrap();
        fs::create_dir(&state).unwrap();
        fs::write(source.join("manifest.json"), b"{\"status\":\"complete\"}").unwrap();
        fs::write(source.join("transcript.ndjson"), b"synthetic").unwrap();
        fs::write(source.join("notes.md"), b"synthetic sidecar").unwrap();
        let diagnostic = std::cell::Cell::new(None);
        let recycle = |status: Option<serde_json::Value>| {
            let mut refusal = None;
            let result = recycle_meeting_in(
                &state,
                &meetings,
                (id, "Synthetic".into()),
                false,
                &notes_write_lock,
                || status.clone(),
                &mut refusal,
            );
            diagnostic.set(refusal);
            result
        };
        let attempt = || {
            recycle(Some(
                serde_json::json!({"protocol":6,"meeting_state":"idle"}),
            ))
        };
        let assert_contention =
            |result: Result<String, DeleteError>, stage: DeleteStage, source: io::Error| {
                let Err(DeleteError::RefusedBusy(failure)) = result else {
                    panic!("expected a contention refusal");
                };
                assert_eq!(failure.stage.details().0, stage.details().0);
                assert!(busy(&failure.source));
                assert_eq!(failure.source.kind(), source.kind());
                assert_eq!(failure.source.raw_os_error(), source.raw_os_error());
            };
        let shared = crate::core::meeting_delete::claim_write(&state, id)
            .unwrap()
            .unwrap();
        assert_contention(
            attempt(),
            DeleteStage::WriterClaims,
            writer_claim(&state, id).err().unwrap(),
        );
        drop(shared);
        for (path, stage) in [
            (
                state.join("local/notes-jobs/100-1.lock"),
                DeleteStage::JobState,
            ),
            (
                state.join("local/router-queue/100-1.lock"),
                DeleteStage::Queue,
            ),
            (state.join("local/settle-log.lock"), DeleteStage::Settle),
            (
                state.join("local/notes-script.lock"),
                DeleteStage::ScriptLock,
            ),
            (source.join(".notes-engine.lock"), DeleteStage::JobState),
        ] {
            let held = MeetingClaim::lock(&path).unwrap();
            assert_contention(
                attempt(),
                stage,
                MeetingClaim::try_lock(&path).err().unwrap(),
            );
            drop(held);
        }
        let pending = state.join("local/router-queue/100-1.json");
        fs::create_dir_all(pending.parent().unwrap()).unwrap();
        let request = br#"{"id":"100-1","generation":1}"#;
        fs::write(&pending, request).unwrap();
        fs::write(source.join("final.pending"), b"").unwrap();
        assert!(matches!(
            attempt(),
            Err(DeleteError::Refused(Eligibility::Processing))
        ));
        assert_eq!(
            diagnostic.get(),
            Some((Eligibility::Processing, "final_pending", "target"))
        );
        fs::remove_file(source.join("final.pending")).unwrap();
        assert!(matches!(
            recycle(Some(serde_json::json!({}))),
            Err(DeleteError::Refused(Eligibility::StatusUnknown))
        ));
        let held = notes_write_lock.lock().unwrap();
        assert!(matches!(
            attempt(),
            Err(DeleteError::Refused(Eligibility::Processing))
        ));
        assert_eq!(
            diagnostic.get(),
            Some((Eligibility::Processing, "notes_lock_unavailable", "global"))
        );
        drop(held);
        let txn = attempt().unwrap();
        assert_eq!(
            fs::read(source.join("notes.md")).unwrap(),
            b"synthetic sidecar"
        );
        let settings = crate::core::notes::NotesSettings::default();
        super::super::notes::queue::enqueue_in(
            &state,
            &meetings,
            id,
            Some(super::super::notes::Request::MakeNotes),
            &settings,
        )
        .unwrap();
        super::super::meeting_router::jobs::enqueue_in(&state, &meetings, id).unwrap();
        let settle = super::super::settle::Store::new(state.clone(), meetings.clone());
        assert!(
            settle
                .publish_summary(id, &serde_json::json!({}), false)
                .is_err()
        );
        assert!(super::super::recording_guard::keep_in(&state, id).is_err());
        assert_eq!(
            fs::read(source.join("notes.md")).unwrap(),
            b"synthetic sidecar"
        );
        assert!(!state.join("local/notes-jobs/100-1.json").exists());
        assert!(!state.join("local/router-queue/100-1.json").exists());
        assert!(!state.join("local/recording-guard/100-1.json").exists());
        super::super::meeting_delete::Storage::new(&meetings, &state)
            .unwrap()
            .restore(&txn)
            .unwrap();
        assert_eq!(fs::read(pending).unwrap(), request);
        assert_eq!(
            fs::read(source.join("transcript.ndjson")).unwrap(),
            b"synthetic"
        );
    }

    #[test]
    fn delete_cancels_running_job_holding_engine_lock() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let meetings = temp.path().join("meetings");
        let id = "100-1";
        let source = meetings.join(id);
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(state.join("local/notes-jobs")).unwrap();
        fs::write(source.join("manifest.json"), br#"{"status":"complete"}"#).unwrap();
        let identity = super::super::notes::queue::test_active_attempt(&state, id).unwrap();
        let job_lock =
            MeetingClaim::lock(&state.join(format!("local/notes-jobs/{id}.lock"))).unwrap();
        let engine_lock = super::super::meeting_job::claim(&source).unwrap();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let (state_c, meetings_c) = (state.clone(), meetings.clone());
        let handle = std::thread::spawn(move || {
            let notes_write_lock = std::sync::Mutex::new(());
            let mut refusal = None;
            let res = recycle_meeting_with_wait(
                &state_c,
                &meetings_c,
                (id, "Engine lock".into()),
                false,
                &notes_write_lock,
                || Some(serde_json::json!({"protocol":6,"meeting_state":"idle"})),
                &mut refusal,
                std::time::Duration::from_secs(5),
                std::time::Duration::from_millis(200),
            );
            let _ = done_tx.send((res, refusal));
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while !identity.cancelled(&state).unwrap() {
            assert!(
                std::time::Instant::now() < deadline,
                "cancel signal was not sent while .notes-engine.lock was held"
            );
            std::thread::yield_now();
        }
        drop(job_lock);
        drop(engine_lock);
        let (res, refusal) = done_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        handle.join().unwrap();
        assert_eq!(refusal, None);
        assert!(res.is_ok());
    }

    #[test]
    fn delete_refuses_engine_lock_held_with_no_active_attempt() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let meetings = temp.path().join("meetings");
        let id = "100-1";
        let source = meetings.join(id);
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(&state).unwrap();
        fs::write(source.join("manifest.json"), br#"{"status":"complete"}"#).unwrap();
        let _engine_lock = super::super::meeting_job::claim(&source).unwrap();
        let notes_write_lock = std::sync::Mutex::new(());
        let res = recycle_meeting_with_wait(
            &state,
            &meetings,
            (id, "Orphan lock".into()),
            false,
            &notes_write_lock,
            || Some(serde_json::json!({"protocol":6,"meeting_state":"idle"})),
            &mut None,
            std::time::Duration::from_secs(1),
            std::time::Duration::from_millis(100),
        );
        assert!(matches!(
            res,
            Err(DeleteError::RefusedBusy(failure)) if matches!(failure.stage, DeleteStage::JobState)
        ));
    }

    #[test]
    fn delete_refuses_engine_lock_plus_live_recording_without_cancel() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let meetings = temp.path().join("meetings");
        let id = "100-1";
        let source = meetings.join(id);
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(state.join("local/notes-jobs")).unwrap();
        fs::write(source.join("manifest.json"), br#"{"status":"complete"}"#).unwrap();
        let identity = super::super::notes::queue::test_active_attempt(&state, id).unwrap();
        let _job_lock =
            MeetingClaim::lock(&state.join(format!("local/notes-jobs/{id}.lock"))).unwrap();
        let _engine_lock = super::super::meeting_job::claim(&source).unwrap();
        let notes_write_lock = std::sync::Mutex::new(());
        let mut refusal = None;
        let res = recycle_meeting_with_wait(
            &state,
            &meetings,
            (id, "Recording + lock".into()),
            false,
            &notes_write_lock,
            || Some(serde_json::json!({"protocol":6,"meeting_state":"recording","id":id})),
            &mut refusal,
            std::time::Duration::from_secs(1),
            std::time::Duration::from_millis(100),
        );
        assert!(matches!(
            res,
            Err(DeleteError::Refused(Eligibility::Recording))
        ));
        assert!(!identity.cancelled(&state).unwrap());
    }

    #[test]
    fn delete_rereads_hex_status_after_cancel_wait_and_refuses_new_recording() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let meetings = temp.path().join("meetings");
        let id = "100-1";
        let source = meetings.join(id);
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(state.join("local/notes-jobs")).unwrap();
        fs::write(source.join("manifest.json"), br#"{"status":"complete"}"#).unwrap();
        fs::write(source.join("transcript.ndjson"), b"keep").unwrap();
        let identity = super::super::notes::queue::test_active_attempt(&state, id).unwrap();
        let claim = crate::core::meeting_delete::claim_write(&state, id)
            .unwrap()
            .unwrap();
        let job_lock =
            MeetingClaim::lock(&state.join(format!("local/notes-jobs/{id}.lock"))).unwrap();
        let turn_recording = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let turn_recording_status = turn_recording.clone();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let (state_c, meetings_c) = (state.clone(), meetings.clone());
        let handle = std::thread::spawn(move || {
            let notes_write_lock = std::sync::Mutex::new(());
            let mut refusal = None;
            let res = recycle_meeting_with_wait(
                &state_c,
                &meetings_c,
                (id, "Turns recording".into()),
                false,
                &notes_write_lock,
                move || {
                    let state = if turn_recording_status.load(std::sync::atomic::Ordering::SeqCst) {
                        "recording"
                    } else {
                        "idle"
                    };
                    Some(serde_json::json!({"protocol":6,"meeting_state":state,"id":id}))
                },
                &mut refusal,
                std::time::Duration::from_secs(5),
                std::time::Duration::from_millis(200),
            );
            let _ = done_tx.send((res, refusal));
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while !identity.cancelled(&state).unwrap() {
            assert!(
                std::time::Instant::now() < deadline,
                "cancel signal was not sent"
            );
            std::thread::yield_now();
        }
        turn_recording.store(true, std::sync::atomic::Ordering::SeqCst);
        drop(job_lock);
        drop(claim);
        let (res, refusal) = done_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        handle.join().unwrap();
        assert!(matches!(
            res,
            Err(DeleteError::Refused(Eligibility::Recording))
        ));
        assert_eq!(
            refusal,
            Some((Eligibility::Recording, "recording", "target"))
        );
        assert_eq!(fs::read(source.join("transcript.ndjson")).unwrap(), b"keep");
    }

    #[test]
    fn delete_refused_by_pending_start_does_not_cancel_running_job() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let meetings = temp.path().join("meetings");
        let id = "100-1";
        let source = meetings.join(id);
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(state.join("local/notes-jobs")).unwrap();
        fs::write(source.join("manifest.json"), br#"{"status":"complete"}"#).unwrap();
        let mut session = super::super::meeting_parts::Meeting::begin(&state, id, 100).unwrap();
        session.pending_start_ms = Some(101);
        session.save(&state).unwrap();
        let identity = super::super::notes::queue::test_active_attempt(&state, id).unwrap();
        let _claim = crate::core::meeting_delete::claim_write(&state, id)
            .unwrap()
            .unwrap();
        let _job_lock =
            MeetingClaim::lock(&state.join(format!("local/notes-jobs/{id}.lock"))).unwrap();
        let notes_write_lock = std::sync::Mutex::new(());
        let mut refusal = None;
        let res = recycle_meeting_with_wait(
            &state,
            &meetings,
            (id, "Pending start".into()),
            false,
            &notes_write_lock,
            || Some(serde_json::json!({"protocol":6,"meeting_state":"idle"})),
            &mut refusal,
            std::time::Duration::from_secs(1),
            std::time::Duration::from_millis(100),
        );
        assert!(matches!(
            res,
            Err(DeleteError::Refused(Eligibility::Recording))
        ));
        assert_eq!(
            refusal,
            Some((Eligibility::Recording, "pending_start", "target"))
        );
        assert!(!identity.cancelled(&state).unwrap());
    }

    #[test]
    fn notes_request_after_delete_cannot_create_job_or_revive_meeting() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let meetings = temp.path().join("meetings");
        let id = "100-1";
        let source = meetings.join(id);
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(&state).unwrap();
        fs::write(source.join("manifest.json"), br#"{"status":"complete"}"#).unwrap();
        let notes_write_lock = std::sync::Mutex::new(());
        recycle_meeting_in(
            &state,
            &meetings,
            (id, "Deleted".into()),
            false,
            &notes_write_lock,
            || Some(serde_json::json!({"protocol":6,"meeting_state":"idle"})),
            &mut None,
        )
        .unwrap();
        let settings = crate::core::notes::NotesSettings::default();
        let _ = super::super::notes::queue::enqueue_in(
            &state,
            &meetings,
            id,
            Some(super::super::notes::Request::MakeNotes),
            &settings,
        );
        assert!(
            super::super::meeting_delete::claim_write(&state, id)
                .unwrap()
                .is_none()
        );
        assert!(!state.join(format!("local/notes-jobs/{id}.json")).exists());
        assert!(source.exists());
        assert!(
            super::super::meeting_delete::suppressed_ids(&state)
                .unwrap()
                .contains(id)
        );
    }

    #[test]
    fn delete_with_queued_job_abandons_and_restart_does_not_revive() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let meetings = temp.path().join("meetings");
        let id = "100-1";
        let source = meetings.join(id);
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(state.join("local/notes-jobs")).unwrap();
        fs::create_dir_all(state.join("local/router-queue")).unwrap();
        fs::write(source.join("manifest.json"), br#"{"status":"complete"}"#).unwrap();
        let notes_job = state.join(format!("local/notes-jobs/{id}.json"));
        let router_job = state.join(format!("local/router-queue/{id}.json"));
        fs::write(
            &notes_job,
            serde_json::json!({
                "state": "queued", "attempts": 0, "model": "", "instructions": "",
                "updated_at": 1, "message": "queued"
            })
            .to_string(),
        )
        .unwrap();
        fs::write(&router_job, br#"{"id":"100-1","generation":1}"#).unwrap();
        let notes_write_lock = std::sync::Mutex::new(());
        let txn = recycle_meeting_in(
            &state,
            &meetings,
            (id, "Queued meeting".into()),
            false,
            &notes_write_lock,
            || Some(serde_json::json!({"protocol":6,"meeting_state":"idle"})),
            &mut None,
        )
        .unwrap();
        assert!(!notes_job.exists());
        assert!(!router_job.exists());
        assert!(
            super::super::meeting_delete::suppressed_ids(&state)
                .unwrap()
                .contains(id)
        );
        assert!(
            super::super::meeting_delete::claim_write(&state, id)
                .unwrap()
                .is_none()
        );
        let _restarted = super::super::meeting_delete::Storage::new(&meetings, &state).unwrap();
        assert!(
            super::super::meeting_delete::suppressed_ids(&state)
                .unwrap()
                .contains(id)
        );
        assert!(!notes_job.exists());
        assert!(!router_job.exists());
        assert!(!txn.is_empty());
    }

    #[test]
    fn delete_cancels_running_notes_job_and_blocks_late_write() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let meetings = temp.path().join("meetings");
        let id = "100-1";
        let source = meetings.join(id);
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(state.join("local/notes-jobs")).unwrap();
        fs::write(source.join("manifest.json"), br#"{"status":"complete"}"#).unwrap();
        fs::write(source.join("transcript.ndjson"), b"hello").unwrap();
        let identity = super::super::notes::queue::test_active_attempt(&state, id).unwrap();
        let claim = crate::core::meeting_delete::claim_write(&state, id)
            .unwrap()
            .unwrap();
        let job_lock =
            MeetingClaim::lock(&state.join(format!("local/notes-jobs/{id}.lock"))).unwrap();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let (state_c, meetings_c) = (state.clone(), meetings.clone());
        let handle = std::thread::spawn(move || {
            let notes_write_lock = std::sync::Mutex::new(());
            let mut refusal = None;
            let res = recycle_meeting_with_wait(
                &state_c,
                &meetings_c,
                (id, "Running notes".into()),
                false,
                &notes_write_lock,
                || Some(serde_json::json!({"protocol":6,"meeting_state":"idle"})),
                &mut refusal,
                std::time::Duration::from_secs(5),
                std::time::Duration::from_millis(200),
            );
            let _ = done_tx.send((res, refusal));
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while !identity.cancelled(&state).unwrap() {
            assert!(
                std::time::Instant::now() < deadline,
                "cancel signal was not sent"
            );
            std::thread::yield_now();
        }
        drop(job_lock);
        drop(claim);
        let (res, refusal) = done_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        handle.join().unwrap();
        assert_eq!(refusal, None);
        let txn = res.expect("delete should succeed after job stops");
        assert!(
            super::super::meeting_delete::claim_write(&state, id)
                .unwrap()
                .is_none()
        );
        super::super::meeting_delete::Storage::new(&meetings, &state)
            .unwrap()
            .restore(&txn)
            .unwrap();
        assert_eq!(
            fs::read(source.join("transcript.ndjson")).unwrap(),
            b"hello"
        );
    }

    #[cfg(target_os = "linux")]
    mod cancel_read_races {
        use super::*;
        use crate::core::{
            meeting_delete::claim_write, meeting_router::inputs::AFTER_FILE_READ, notes::queue,
        };
        use std::{cell::RefCell, time::Duration};

        const ID: &str = "100-1";

        struct JobRead {
            path: PathBuf,
            selected: Option<usize>,
            reads: usize,
            touches: usize,
        }

        thread_local! {
            static JOB: RefCell<Option<JobRead>> = const { RefCell::new(None) };
        }

        struct Hook;

        impl Hook {
            fn install(path: PathBuf, selected: Option<usize>) -> Self {
                JOB.replace(Some(JobRead {
                    path,
                    selected,
                    reads: 0,
                    touches: 0,
                }));
                AFTER_FILE_READ.set(Some(Self::after_read));
                Self
            }

            fn after_read(path: &Path) {
                JOB.with_borrow_mut(|job| {
                    let job = job.as_mut().unwrap();
                    if path == job.path {
                        job.reads += 1;
                        if job.selected.is_none_or(|hit| hit == job.reads) {
                            let file = fs::OpenOptions::new().write(true).open(path).unwrap();
                            let modified = file.metadata().unwrap().modified().unwrap();
                            file.set_modified(modified + Duration::from_secs(2))
                                .unwrap();
                            job.touches += 1;
                        }
                    }
                });
                AFTER_FILE_READ.set(Some(Self::after_read));
            }

            fn touches(&self) -> usize {
                JOB.with_borrow(|job| job.as_ref().unwrap().touches)
            }
        }

        impl Drop for Hook {
            fn drop(&mut self) {
                AFTER_FILE_READ.set(None);
                JOB.take();
            }
        }

        struct Fixture {
            _temp: tempfile::TempDir,
            state: PathBuf,
            meetings: PathBuf,
            job: PathBuf,
            claim: Option<MeetingClaim>,
        }

        impl Fixture {
            fn new() -> Self {
                let temp = tempfile::tempdir().unwrap();
                let state = temp.path().join("state");
                let meetings = temp.path().join("meetings");
                let source = meetings.join(ID);
                fs::create_dir_all(&source).unwrap();
                fs::create_dir_all(state.join("local/notes-jobs")).unwrap();
                fs::write(source.join("manifest.json"), br#"{"status":"complete"}"#).unwrap();
                fs::write(source.join("transcript.ndjson"), b"keep").unwrap();
                let job = queue::job_path(&state, ID);
                let claim = Some(claim_write(&state, ID).unwrap().unwrap());
                Self {
                    _temp: temp,
                    state,
                    meetings,
                    job,
                    claim,
                }
            }

            fn recycle(
                &mut self,
                wait: Duration,
                mut on_pass: impl FnMut(usize, &mut Option<MeetingClaim>),
            ) -> Result<String, DeleteError> {
                let mut passes = 0;
                let mut refusal = None;
                let result = recycle_meeting_with_wait(
                    &self.state,
                    &self.meetings,
                    (ID, "Notes".into()),
                    false,
                    &std::sync::Mutex::new(()),
                    || {
                        passes += 1;
                        on_pass(passes, &mut self.claim);
                        Some(serde_json::json!({"protocol":6,"meeting_state":"idle"}))
                    },
                    &mut refusal,
                    wait,
                    Duration::ZERO,
                );
                assert_eq!(refusal, None);
                if result.is_err() {
                    let transcript = self.meetings.join(ID).join("transcript.ndjson");
                    assert_eq!(fs::metadata(transcript).unwrap().len(), 4);
                    assert!(
                        !crate::core::meeting_delete::suppressed_ids(&self.state)
                            .unwrap()
                            .contains(ID)
                    );
                }
                result
            }
        }

        fn recover(hit: usize) {
            let mut fixture = Fixture::new();
            let state = fixture.state.clone();
            let identity = queue::test_active_attempt(&state, ID).unwrap();
            let mut lock = Some(MeetingClaim::lock(&fixture.job.with_extension("lock")).unwrap());
            let hook = Hook::install(fixture.job.clone(), Some(hit));
            fixture
                .recycle(Duration::from_secs(5), |pass, claim| {
                    if pass == 2 {
                        assert_eq!(hook.touches(), 1);
                        assert_eq!(identity.cancelled(&state).unwrap(), hit == 3);
                        if hit == 3 {
                            drop(lock.take());
                        }
                    }
                    if pass == 3 {
                        assert!(identity.cancelled(&state).unwrap());
                        drop(lock.take());
                        drop(claim.take());
                    }
                })
                .unwrap();
            assert_eq!(hook.touches(), 1);
            assert!(fixture.claim.is_none());
        }

        #[test]
        fn retries_discovery_and_signals_the_attempt() {
            recover(1);
        }

        #[test]
        fn waits_for_writer_after_post_signal_race_and_inactive_probe() {
            recover(3);
        }

        #[test]
        fn persistent_discovery_race_returns_busy_without_stopping_refusal() {
            let mut fixture = Fixture::new();
            let identity = queue::test_active_attempt(&fixture.state, ID).unwrap();
            let _lock = MeetingClaim::lock(&fixture.job.with_extension("lock")).unwrap();
            let before = fs::metadata(&fixture.job).unwrap();
            let hook = Hook::install(fixture.job.clone(), None);
            let wait = Duration::from_millis(150);
            let started = std::time::Instant::now();
            let result = fixture.recycle(wait, |_, _| {});
            assert!(started.elapsed() >= wait);
            assert!(
                matches!(result, Err(DeleteError::RefusedBusy(e)) if matches!(e.stage, DeleteStage::WriterClaims))
            );
            assert!(hook.touches() >= 2);
            assert!(!identity.cancelled(&fixture.state).unwrap());
            drop(hook);
            let after = fs::metadata(&fixture.job).unwrap();
            use std::os::unix::fs::MetadataExt;
            assert_eq!((before.ino(), before.len()), (after.ino(), after.len()));
            assert_eq!(
                crate::core::notes::attempt::active(&fixture.state, ID).unwrap(),
                Some(identity)
            );
        }

        #[test]
        fn absent_after_uncertain_discovery_does_not_wait_on_unrelated_writer() {
            let mut fixture = Fixture::new();
            queue::test_active_attempt(&fixture.state, ID).unwrap();
            let job = fixture.job.clone();
            let hook = Hook::install(job.clone(), Some(1));
            let mut passes = 0;
            let result = fixture.recycle(Duration::from_secs(5), |pass, _| {
                passes = pass;
                assert!(pass <= 2);
                if pass == 2 {
                    fs::remove_file(&job).unwrap();
                }
            });
            assert!(
                matches!(result, Err(DeleteError::RefusedBusy(e)) if matches!(e.stage, DeleteStage::WriterClaims))
            );
            assert_eq!(passes, 2);
            assert_eq!(hook.touches(), 1);
        }

        #[test]
        fn malformed_job_is_a_hard_job_state_failure() {
            let mut fixture = Fixture::new();
            fs::write(&fixture.job, b"!").unwrap();
            let result = fixture.recycle(Duration::from_secs(5), |pass, _| assert_eq!(pass, 1));
            assert!(
                matches!(result, Err(DeleteError::Failed(e)) if matches!(e.stage, DeleteStage::JobState) && e.source.kind() == io::ErrorKind::InvalidData)
            );
        }
    }

    #[test]
    fn delete_refuses_when_running_notes_job_does_not_stop() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let meetings = temp.path().join("meetings");
        let id = "100-1";
        let source = meetings.join(id);
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(state.join("local/notes-jobs")).unwrap();
        fs::write(source.join("manifest.json"), br#"{"status":"complete"}"#).unwrap();
        fs::write(source.join("transcript.ndjson"), b"keep").unwrap();
        let identity = super::super::notes::queue::test_active_attempt(&state, id).unwrap();
        let _claim = crate::core::meeting_delete::claim_write(&state, id)
            .unwrap()
            .unwrap();
        let _job_lock =
            MeetingClaim::lock(&state.join(format!("local/notes-jobs/{id}.lock"))).unwrap();
        let notes_write_lock = std::sync::Mutex::new(());
        let mut refusal = None;
        let res = recycle_meeting_with_wait(
            &state,
            &meetings,
            (id, "Stuck notes".into()),
            false,
            &notes_write_lock,
            || Some(serde_json::json!({"protocol":6,"meeting_state":"idle"})),
            &mut refusal,
            std::time::Duration::from_millis(60),
            std::time::Duration::from_millis(50),
        );
        assert!(identity.cancelled(&state).unwrap());
        assert!(matches!(
            res,
            Err(DeleteError::RefusedBusy(failure))
                if matches!(failure.stage, DeleteStage::WriterClaims | DeleteStage::JobState)
        ));
        assert_eq!(
            refusal,
            Some((Eligibility::Processing, "notes_stopping_timeout", "target"))
        );
        assert_eq!(fs::read(source.join("transcript.ndjson")).unwrap(), b"keep");
    }

    #[test]
    fn delete_ignores_other_meetings_starting_and_pending_start() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let meetings = temp.path().join("meetings");
        let id = "100-1";
        let source = meetings.join(id);
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(&state).unwrap();
        fs::write(source.join("manifest.json"), br#"{"status":"complete"}"#).unwrap();
        super::super::meeting_parts::Meeting::pending(&state, 999).unwrap();
        let notes_write_lock = std::sync::Mutex::new(());
        let mut refusal = None;
        let txn = recycle_meeting_with_wait(
            &state,
            &meetings,
            (id, "Target".into()),
            false,
            &notes_write_lock,
            || Some(serde_json::json!({"protocol":6,"meeting_state":"starting","id":"999-1"})),
            &mut refusal,
            std::time::Duration::from_secs(1),
            std::time::Duration::from_millis(100),
        )
        .expect("other meeting starting/pending_start must not block delete");
        assert_eq!(refusal, None);
        assert!(!txn.is_empty());
    }

    #[test]
    fn delete_still_refuses_live_recording_of_same_meeting() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let meetings = temp.path().join("meetings");
        let id = "100-1";
        let source = meetings.join(id);
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(&state).unwrap();
        fs::write(source.join("manifest.json"), br#"{"status":"complete"}"#).unwrap();
        let notes_write_lock = std::sync::Mutex::new(());
        let mut refusal = None;
        let res = recycle_meeting_with_wait(
            &state,
            &meetings,
            (id, "Live".into()),
            false,
            &notes_write_lock,
            || Some(serde_json::json!({"protocol":6,"meeting_state":"recording","id":id})),
            &mut refusal,
            std::time::Duration::from_secs(1),
            std::time::Duration::from_millis(100),
        );
        assert!(matches!(
            res,
            Err(DeleteError::Refused(Eligibility::Recording))
        ));
        assert_eq!(
            refusal,
            Some((Eligibility::Recording, "recording", "target"))
        );
    }

    #[test]
    fn delete_waits_for_notes_write_lock_without_deadlock() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let meetings = temp.path().join("meetings");
        let id = "100-1";
        let source = meetings.join(id);
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(&state).unwrap();
        fs::write(source.join("manifest.json"), br#"{"status":"complete"}"#).unwrap();
        let notes_write_lock = std::sync::Arc::new(std::sync::Mutex::new(()));
        let (locked_tx, locked_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let lock_holder = notes_write_lock.clone();
        let holder = std::thread::spawn(move || {
            let guard = lock_holder.lock().unwrap();
            let _ = locked_tx.send(());
            let _ = release_rx.recv();
            drop(guard);
        });
        locked_rx.recv().unwrap();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let (state_c, meetings_c) = (state.clone(), meetings.clone());
        let lock_delete = notes_write_lock.clone();
        let deleter = std::thread::spawn(move || {
            let res = recycle_meeting_with_wait(
                &state_c,
                &meetings_c,
                (id, "Wait lock".into()),
                false,
                &lock_delete,
                || Some(serde_json::json!({"protocol":6,"meeting_state":"idle"})),
                &mut None,
                std::time::Duration::from_secs(1),
                std::time::Duration::from_secs(3),
            );
            let _ = done_tx.send(res);
        });
        let _ = release_tx.send(());
        let res = done_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        holder.join().unwrap();
        deleter.join().unwrap();
        assert!(res.is_ok());
    }

    #[test]
    fn parallel_scan_inside_refresh_scope_matches_sequential_and_merges_file_reads() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        let meetings_dir = dir.path().join("meetings");
        fs::create_dir_all(&state).unwrap();
        fs::create_dir_all(&meetings_dir).unwrap();
        for i in 0..12 {
            let id = format!("1700000000000-{i}");
            let folder = meetings_dir.join(&id);
            fs::create_dir_all(&folder).unwrap();
            fs::write(
                folder.join("manifest.json"),
                serde_json::json!({
                    "created_at_ms": 1_700_000_000_000i64 + i * 60_000,
                    "status": "complete",
                    "duration_ms": null
                })
                .to_string(),
            )
            .unwrap();
            fs::write(
                folder.join("english-summary.json"),
                serde_json::json!({"title": format!("Meeting {i}")}).to_string(),
            )
            .unwrap();
            fs::write(
                folder.join("tasks.json"),
                serde_json::json!({"tasks": [{"i": 0, "project": format!("Project {i}")}]})
                    .to_string(),
            )
            .unwrap();
        }
        let suppressed = std::collections::BTreeSet::new();
        let (seq, seq_err) = super::scan_in_filtered(
            &state,
            &meetings_dir,
            true,
            &suppressed,
            None,
            &Default::default(),
        );
        assert!(seq_err.is_empty(), "{seq_err:?}");
        let scope = super::super::file_reads::Scope::begin();
        let (par, par_err) = super::scan_in_filtered(
            &state,
            &meetings_dir,
            true,
            &suppressed,
            None,
            &Default::default(),
        );
        assert!(par_err.is_empty(), "{par_err:?}");
        let pipe = super::super::load_pipeline(&par);
        assert_eq!(seq.len(), 12);
        assert_eq!(par.len(), 12);
        assert_eq!(pipe.len(), 12);
        let seq_ids: Vec<_> = seq.iter().map(|m| m.id.as_str()).collect();
        let par_ids: Vec<_> = par.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(seq_ids, par_ids);
        assert!(scope.stats().reads >= 24);
    }
}
