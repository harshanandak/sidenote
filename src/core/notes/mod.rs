//! Device-local meeting notes. Commands and consent are independent of editable runners.
use serde::{Deserialize, Serialize};
use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};
pub(super) mod archive;
pub mod attempt;
pub mod draft;
pub(crate) mod external_baselines;
pub mod freshness;
pub(super) mod helper;
mod joined;
#[cfg(test)]
mod knowledge_fixture_tests;
mod language;
#[cfg(test)]
mod long_meetings;
pub mod partial;
mod prompt;
pub(super) use prompt::TYPED_CAP;
pub mod queue;
mod schema;
pub(crate) mod source;
mod status_detail;
mod transcript;
pub(crate) use transcript::{capture_transcript_override, valid_external_row};

#[cfg(all(test, windows, feature = "asr-runtime"))]
pub(crate) fn render_routed_fixture(root: &std::path::Path, revision: &str) -> String {
    transcript::chosen_part(root, "123-4", root, Some(revision), 0, 1)
        .unwrap()
        .unwrap()
        .render()
}
mod translation;
pub use attempt::Generation;
pub use language::Language;
pub use status_detail::{StatusDetail, status_record, status_records};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Helper {
    Claude,
    Codex,
    OpenCode,
}

pub const LINUX_HELPER_UNAVAILABLE: &str =
    "Meeting summary agents are not available on Linux yet. Your transcript is saved.";

pub const HELPER_NOT_OFFERED: &str = "helper_not_offered";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Engine {
    App,
    Scripts(PathBuf),
    Off,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum JobState {
    Queued,
    Running,
    Done {
        fallback: bool,
        tasks_failed: bool,
    },
    NoHelper,
    NeedsClick,
    HelperMissing,
    HelperUnavailableOnLinux,
    InputBlocked,
    BackendError {
        next_try_ms: Option<i64>,
        exit: Option<i32>,
    },
    #[serde(rename = "HELPER_LIMIT")]
    HelperLimit {
        exit: Option<i32>,
    },
    #[serde(rename = "HELPER_AUTH")]
    HelperAuth {
        exit: Option<i32>,
    },
    TimedOut,
    BadOutput,
    TooLong {
        minutes: u64,
    },
    ContextTooLong {
        typed_notes: bool,
        glossary: bool,
    },
    Empty,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SummarySkip {
    Short,
    Off,
    Empty,
}
impl SummarySkip {
    pub fn heading(self) -> &'static str {
        "Summary skipped"
    }
    pub fn notice(self) -> String {
        format!("{}: {}", self.heading(), self.detail())
    }
    pub fn detail(self) -> &'static str {
        match self {
            Self::Short => "Too short to summarize.",
            Self::Off => "Summaries are off.",
            Self::Empty => "No speech heard.",
        }
    }
}
/// A terminal summary outcome, shared by the live page, Today card and floating indicator.
pub fn summary_skip(
    eligibility: super::recording_guard::Eligibility,
    notes_off: bool,
    job: Option<&JobState>,
) -> Option<SummarySkip> {
    if notes_off {
        match job {
            Some(JobState::Queued | JobState::Running | JobState::Done { .. }) => return None,
            Some(JobState::BackendError {
                next_try_ms: Some(_),
                ..
            }) => return None,
            _ => {}
        }
    }
    if matches!(job, Some(JobState::Empty)) {
        Some(SummarySkip::Empty)
    } else if notes_off {
        Some(SummarySkip::Off)
    } else if eligibility == super::recording_guard::Eligibility::Short {
        Some(SummarySkip::Short)
    } else {
        None
    }
}
impl JobState {
    pub fn failure_cause(&self) -> Option<super::meeting_job::Cause> {
        use super::meeting_job::Cause;
        match self {
            Self::HelperLimit { .. } => Some(Cause::Limit),
            Self::HelperAuth { .. } => Some(Cause::Auth),
            Self::TimedOut => Some(Cause::TimedOut),
            Self::Queued
            | Self::Running
            | Self::Done { .. }
            | Self::NoHelper
            | Self::NeedsClick => None,
            _ => Some(Cause::Other),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Request {
    MakeNotes,
    TryAgain,
    UseCodex,
    FirstPart,
    SortAgain,
    RedoTasks,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Admission {
    /// A new queue row was written with this generation.
    Queued(Generation),
    /// An existing job or saved summary was kept. Legacy jobs can lack a generation.
    Existing(Option<Generation>),
    /// The queue declined work without accepting a job.
    Skipped,
}

#[derive(Debug)]
pub struct Submission {
    pub admission: Admission,
    /// The outcome of requesting a worker wake after admission.
    pub wake: io::Result<()>,
}

/// `engine` is app/scripts/off on disk; `script` is retained when switching engines.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct NotesSettings {
    pub engine: String,
    pub helper: Option<Helper>,
    pub model: String,
    pub auto: bool,
    pub enabled_at_ms: Option<i64>,
    pub script: Option<PathBuf>,
    pub your_name: String,
    #[serde(skip)]
    pub relay_name_base: Option<String>,
}
impl Default for NotesSettings {
    fn default() -> Self {
        Self {
            engine: "app".into(),
            helper: None,
            model: String::new(),
            auto: true,
            enabled_at_ms: None,
            script: None,
            your_name: String::new(),
            relay_name_base: None,
        }
    }
}
impl NotesSettings {
    pub fn effective_helper(&self) -> Option<Helper> {
        self.helper.filter(|helper| helper.offered())
    }
    /// Fixed code for UI-owned wording; stored choices remain available for migration.
    pub fn helper_reason(&self) -> Option<&'static str> {
        self.helper
            .filter(|helper| !helper.offered())
            .map(|_| HELPER_NOT_OFFERED)
    }
    pub fn engine(&self) -> Engine {
        match self.engine.as_str() {
            "app" => Engine::App,
            "scripts" => self
                .script
                .clone()
                .map(Engine::Scripts)
                .unwrap_or(Engine::Off),
            _ => Engine::Off,
        }
    }
}

pub(crate) fn migrated_settings(legacy: &std::path::Path) -> NotesSettings {
    if legacy.is_file() {
        NotesSettings {
            engine: "scripts".into(),
            script: Some(legacy.to_owned()),
            ..NotesSettings::default()
        }
    } else {
        NotesSettings::default()
    }
}
pub fn settings() -> io::Result<NotesSettings> {
    super::Config::load()?
        .notes
        .ok_or_else(|| io::Error::other("Missing notes settings"))
}
pub fn save_settings(baseline: &NotesSettings, s: &NotesSettings) -> io::Result<()> {
    if !["app", "scripts", "off"].contains(&s.engine.as_str()) {
        return Err(super::store_io::invalid("Unknown notes engine"));
    }
    if s.engine == "scripts"
        && s.script
            .as_ref()
            .is_none_or(|p| !p.is_absolute() || !p.is_file())
    {
        return Err(super::store_io::invalid(
            "Choose an existing script with an absolute path",
        ));
    }
    if s.model.chars().count() > 200
        || s.model.chars().any(char::is_control)
        || s.your_name.chars().count() > 200
        || s.your_name.contains('\0')
    {
        return Err(super::store_io::invalid("Invalid notes model or name"));
    }
    super::Config::save_notes(&super::state_dir(), baseline, s)
}
pub fn detect() -> Vec<(Helper, bool)> {
    [Helper::Claude, Helper::Codex, Helper::OpenCode]
        .into_iter()
        .map(|h| (h, super::runners::installed(&helper::runner(h, ""))))
        .collect()
}
pub fn status(meeting_id: &str) -> Option<JobState> {
    let root = super::state_dir();
    queue::read(&root, meeting_id).ok().flatten().map(|job| {
        let transcript_wait = job.waiting_for_transcript();
        queue::visible_state(
            &root,
            meeting_id,
            job.input_revision.as_deref(),
            job.state,
            transcript_wait,
        )
    })
}
/// Explain the correction and review behavior before calling regenerate.
pub const REGENERATE_CONFIRM: &str = "Regenerate notes? Your edits will be sent as corrections. Edits that no longer match will be kept for review.";

pub fn regenerate(meeting_id: &str) -> io::Result<()> {
    submit_request(meeting_id, Request::TryAgain, true, None)?.wake
}

pub fn pending_edit_consent(meeting_id: &str, mode: Request) -> io::Result<Option<String>> {
    let settings = settings()?;
    if settings.engine() != Engine::App {
        return Ok(None);
    }
    let root = super::state_dir();
    let hex = super::meetings_dir();
    let source = super::meeting_parts::source(&root, &hex, meeting_id);
    queue::pending_edit_consent(&root, &source, meeting_id, mode, &settings)
}

pub fn request(meeting_id: &str, mode: Request) -> io::Result<Admission> {
    let submission = submit(meeting_id, mode)?;
    if submission.admission != Admission::Skipped {
        submission.wake?;
    }
    Ok(submission.admission)
}

/// Submit to the durable queue and report whether requesting a worker wake succeeded.
pub fn submit(meeting_id: &str, mode: Request) -> io::Result<Submission> {
    submit_request(meeting_id, mode, false, None)
}

pub fn submit_with_consent(
    meeting_id: &str,
    mode: Request,
    edit_consent: Option<String>,
) -> io::Result<Submission> {
    submit_request(meeting_id, mode, false, edit_consent)
}

fn submit_request(
    meeting_id: &str,
    mode: Request,
    confirmed_regeneration: bool,
    edit_consent: Option<String>,
) -> io::Result<Submission> {
    let settings = settings()?;
    if settings.engine() != Engine::App {
        return Err(super::store_io::invalid(
            "Choose the app notes engine first",
        ));
    }
    let root = super::state_dir();
    let hex = super::meetings_dir();
    if matches!(
        mode,
        Request::MakeNotes | Request::TryAgain | Request::FirstPart
    ) && let Some(mut session) = super::meeting_parts::read(&root, meeting_id)?
        && !session.ended_in_hex()
        && session.phase == super::meeting_parts::Phase::Ended
        && session.pending_start_ms.is_none()
        && (session.requested_parts == 0 || session.requested_parts == session.parts.len())
    {
        let folder = super::meeting_parts::inputs(&root).join(meeting_id);
        if !folder.join("manifest.json").is_file() || !folder.join("transcript.ndjson").is_file() {
            session.prepare_notes_leaving_out(&root, &hex, true)?;
        }
    }
    let source = super::meeting_parts::source(&root, &hex, meeting_id);
    let admission = queue::enqueue_with_consent(
        &root,
        &source,
        meeting_id,
        Some(mode),
        &settings,
        confirmed_regeneration,
        edit_consent,
    )?;
    Ok(Submission {
        admission,
        wake: queue::start_worker(),
    })
}

#[cfg(test)]
fn submit_in(
    root: &Path,
    meetings: &Path,
    id: &str,
    mode: Request,
    confirmed_regeneration: bool,
    settings: &NotesSettings,
    wake: impl FnOnce() -> io::Result<()>,
) -> io::Result<Submission> {
    let admission = queue::enqueue_request(
        root,
        meetings,
        id,
        Some(mode),
        settings,
        confirmed_regeneration,
    )?;
    Ok(Submission {
        admission,
        wake: wake(),
    })
}
pub fn test_helper(h: Helper, model: &str) -> Result<Duration, String> {
    use helper::Run;
    // Public-domain words, fixed in code; never reads a meeting or the glossary.
    let transcript = "[00:00] Speaker: Four score and seven years ago our fathers brought forth on this continent, a new nation, conceived in Liberty, and dedicated to the proposition that all men are created equal.";
    let date = chrono::NaiveDate::from_ymd_opt(1863, 11, 19).unwrap();
    let sample = format!(
        "{}\n{}\n{}\n<meeting>\nTitle: Public-domain sample\nDate: 1863-11-19\nTranscript: {transcript}\n</meeting>",
        super::agent_instructions::core_head(super::agent_instructions::Agent::Notes),
        super::agent_instructions::default_base(super::agent_instructions::Agent::Notes),
        super::agent_instructions::core_tail(super::agent_instructions::Agent::Notes)
    );
    let start = std::time::Instant::now();
    let raw = helper::Cli::new(None)
        .run(h, model, sample, helper::NOTES_TIMEOUT)
        .map_err(|e| {
            match e {
                helper::Failure::LinuxUnavailable => LINUX_HELPER_UNAVAILABLE,
                helper::Failure::Missing => "The agent was not found on this PC",
                helper::Failure::TimedOut => "The agent test timed out",
                _ => "The agent test failed; check its sign-in",
            }
            .to_string()
        })?;
    schema::parse(&raw, "1-1", date, transcript, &[])
        .map_err(|_| "The agent test returned invalid JSON".to_string())?;
    Ok(start.elapsed())
}

#[cfg(test)]
mod long_meetings_tests;
#[cfg(test)]
pub(crate) mod tests;

/// Fixed policy result for the independent scripts entry points; never migrate missing settings.
pub fn scripts_policy() -> &'static str {
    match super::Config::load_existing(&super::state_dir()) {
        Ok(config) => match config.notes.map(|s| s.engine()) {
            Some(Engine::App) => "app",
            Some(Engine::Scripts(_)) => "scripts",
            _ => "off",
        },
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::InvalidData
                    | io::ErrorKind::InvalidInput
                    | io::ErrorKind::UnexpectedEof
            ) =>
        {
            "settings_invalid"
        }
        Err(_) => "settings_unavailable",
    }
}

pub(crate) fn render_joined_transcript(raw: &str) -> String {
    transcript::render(raw)
}

fn resolve_for_prompt(
    root: &Path,
    hex: &Path,
    id: &str,
    folder: &Path,
    selection: Option<&transcript::Selection>,
    raw: String,
) -> String {
    super::speaker_labels::Labels::load(folder).render(resolve_recorded_for_prompt(
        root, hex, id, folder, selection, raw,
    ))
}

fn resolve_recorded_for_prompt(
    root: &Path,
    hex: &Path,
    id: &str,
    folder: &Path,
    selection: Option<&transcript::Selection>,
    raw: String,
) -> String {
    if !raw.contains("] s") {
        return raw;
    }
    let Ok(Some(session)) = super::meeting_parts::read(root, id) else {
        return super::speakers::resolve_recorded(folder, raw);
    };
    let resolved = match selection {
        Some(selection) => joined::resolve_part_speakers(hex, &selection.part_spans, &raw),
        None => (|| {
            let job = queue::read(root, id).ok()??;
            let (_, saved, _, _, spans) =
                joined::pinned(root, id, job.transcript_revision.as_deref()?).ok()??;
            let parts = spans.iter().map(|(part, _)| part);
            if saved != raw || !parts.eq(session.parts.iter().map(|part| &part.id)) {
                return None;
            }
            joined::resolve_part_speakers(hex, &spans, &raw)
        })(),
    };
    resolved.unwrap_or_else(|| session.prepared_text(hex, raw))
}

pub(crate) fn shift_transcript(text: &str, offset: u64) -> io::Result<String> {
    let mut out = String::new();
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        if let Some((stamp, words)) = line.strip_prefix('[').and_then(|line| line.split_once(']')) {
            let ms = super::meetings::milliseconds(stamp)
                .ok_or_else(|| super::store_io::invalid("Invalid part time"))?
                .saturating_add(offset);
            out.push_str(&format!(
                "[{:02}:{:02}:{:02}.{:03}]{words}\n",
                ms / 3_600_000,
                ms / 60_000 % 60,
                ms / 1000 % 60,
                ms % 1000
            ));
        } else if !line.starts_with("# Full English transcript") {
            out.push_str(line);
            out.push('\n');
        }
    }
    Ok(out)
}
