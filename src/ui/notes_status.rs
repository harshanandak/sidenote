//! Plain, bounded status copy shared by the list, meeting page and live page.
use super::{
    State,
    area::button,
    roles,
    theme::Palette,
    widgets::{self, BannerKind, ButtonRole},
};
use rune::{El, col, row};
use sidenote::core::{
    self, Meeting,
    notes::{Helper, JobState, Request},
};
use std::{collections::BTreeMap, path::Path};

#[path = "notes_projection.rs"]
mod projection;
use projection::{Evidence, Phase};

pub use sidenote::core::notes::StatusDetail as Job;
pub fn read(root: &Path, meetings: &[Meeting]) -> BTreeMap<String, Job> {
    core::notes::status_records(
        root,
        meetings
            .iter()
            .filter(|m| m.device.is_none())
            .map(|m| m.id.as_str()),
    )
}
/// A catalog scan can start before admission reads a newer receipt for the same meeting.
pub(super) fn reconcile_progress(
    root: &Path,
    current: &BTreeMap<String, Job>,
    scanned: &mut BTreeMap<String, Job>,
) {
    for (id, job) in scanned {
        if job.state == JobState::Queued
            && current
                .get(id)
                .is_some_and(|old| old.state == JobState::Running)
            && let Some(latest) = core::notes::status_record(root, id)
        {
            *job = latest;
        }
    }
}

pub fn is_failure(state: &JobState) -> bool {
    matches!(
        state,
        JobState::HelperUnavailableOnLinux
            | JobState::HelperMissing
            | JobState::InputBlocked
            | JobState::BackendError { .. }
            | JobState::HelperLimit { .. }
            | JobState::HelperAuth { .. }
            | JobState::TimedOut
            | JobState::BadOutput
            | JobState::TooLong { .. }
            | JobState::ContextTooLong { .. }
    )
}
/// What the summary card says while the summary is being written. It names no engine and no
/// timer: only whether this is taking longer than most meetings do.
pub fn running_message(started_at: i64) -> String {
    running_message_at(started_at, chrono::Utc::now().timestamp_millis())
}
fn running_message_at(started_at: i64, now: i64) -> String {
    if now.saturating_sub(started_at) < 5 * 60_000 {
        "Writing the summary. It will appear here when it is ready.".into()
    } else {
        "Still writing the summary. Your transcript is saved.".into()
    }
}
pub(in crate::ui) fn edits_need_confirm(job: &Job) -> bool {
    job.state == JobState::NeedsClick && job.message == core::notes::queue::EDITS_NEED_CONFIRM
}

fn summary_message(job: &Job, selected: Option<Helper>, saved: bool) -> String {
    let suffix = if saved {
        format!(" {TRANSCRIPT_SAVED}")
    } else {
        String::new()
    };
    let helper = job.helper.or(selected);
    let name = helper.map(Helper::name).unwrap_or("The summary tool");
    match &job.state {
        JobState::NoHelper => format!("Choose Claude Code in Settings, then press Write summary.{suffix}"),
        JobState::NeedsClick if edits_need_confirm(job) => "You edited this summary. Write the notes again if you want to replace it.".into(),
        JobState::NeedsClick => format!("Generate notes when you are ready.{suffix}"),
        JobState::Queued if job.waiting_for_transcript() => "Waiting for the transcript before writing the summary.".into(),
        JobState::Queued => "Summary queued.".into(),
        JobState::Running => running_message(job.updated_at),
        JobState::HelperUnavailableOnLinux if saved => core::notes::LINUX_HELPER_UNAVAILABLE.into(),
        JobState::HelperUnavailableOnLinux => "Meeting summary agents are not available on Linux yet.".into(),
        JobState::HelperMissing => format!("{name} was not found on this PC. Install {name}, then choose it in Settings.{suffix}"),
        JobState::InputBlocked => "Restore the original notes receipt, prepared transcript, or recording state files and give Sidenote read access. Your saved notes are kept.".into(),
        JobState::BackendError { .. } if job.transcript_unavailable() => job.recording_reason().unwrap_or_default().into(),
        JobState::BackendError { next_try_ms, .. } => {
            let guidance = if let Some(helper) = helper {
                let command = match helper {
                    Helper::Claude => "claude",
                    Helper::Codex => "codex",
                    Helper::OpenCode => "opencode",
                };
                format!("{name} did not finish. This often means you need to sign in again. Open a terminal, type {command}, and sign in.")
            } else {
                "The summary tool did not finish. In Settings, choose a summary tool and sign in to it.".into()
            };
            let retry = next_try_ms.and_then(chrono::DateTime::from_timestamp_millis).map(|t| format!(" Sidenote tries again at {}.", t.with_timezone(&chrono::Local).format("%H:%M"))).unwrap_or_else(|| " Press Try again when you are ready.".into());
            format!("{guidance}{retry}{suffix}")
        }
        JobState::HelperLimit { .. } => format!("{name} has hit its usage limit.{suffix}"),
        JobState::HelperAuth { .. } => format!("{name} needs you to sign in again.{suffix}"),
        JobState::TimedOut => format!("{name} took more than 15 minutes and was stopped. Try again in a few minutes.{suffix}"),
        JobState::BadOutput => format!("{name} replied, but Sidenote could not turn the reply into a summary. Try again. If it keeps happening, press Open instructions to review or reset them.{suffix}"),
        JobState::Done { fallback: true, .. } => "This summary used the default instructions because your own instructions did not work. Edit your instructions before trying again.".into(),
        JobState::Done { .. } => String::new(),
        JobState::TooLong { minutes } => {
            let length = if minutes % 60 == 0 { format!("{} hours", minutes / 60) } else { format!("{} hours {} minutes", minutes / 60, minutes % 60) };
            format!("This meeting ran {length}. Summaries can cover the first 4 hours. Use the button below to summarise the first 4 hours.{suffix}")
        },
        JobState::ContextTooLong { typed_notes, glossary } => {
            let input = match (typed_notes, glossary) {
                (true, true) => "Typed notes and glossary are each",
                (true, false) => "Typed notes are",
                _ => "The glossary is",
            };
            format!("{input} over the 16,000 character limit. Shorten the input, then press Try again.{suffix}")
        }
        JobState::Empty => "Sidenote heard no speech in this meeting, so there is nothing to summarise.".into(),
    }
}

fn engine_message(job: &Job) -> String {
    [job.routing_message(), job.translation_message().into()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn message(job: &Job, selected: Option<Helper>, saved: bool) -> String {
    let standard = summary_message(job, selected, saved);
    let routing = engine_message(job);
    if routing.is_empty() {
        standard
    } else if standard.is_empty() {
        routing
    } else {
        format!("{routing} {standard}")
    }
}

pub fn visible_copy(
    job: &Job,
    selected: Option<Helper>,
    dismissed: bool,
    saved: bool,
) -> Option<(&'static str, String)> {
    if let JobState::Done {
        fallback,
        tasks_failed,
    } = job.state
    {
        if dismissed {
            return None;
        }
        if tasks_failed {
            return Some((label(&job.state), TASKS_RETRY_SUBJECT.into()));
        }
        if !fallback {
            let routing = job.routing_message();
            if !routing.is_empty() {
                return Some(("Summary used the recorder's transcript", routing));
            }
            let translation = job.translation_message();
            return (!translation.is_empty())
                .then(|| ("Summary used original text", translation.into()));
        }
    }
    Some((job_label(job), summary_message(job, selected, saved)))
}

fn task_error_label(retry: bool) -> &'static str {
    if retry {
        "Task retry scheduled"
    } else {
        "Task sorting failed"
    }
}

pub(in crate::ui) fn job_label(job: &Job) -> &'static str {
    if job.waiting_for_transcript() {
        "Waiting for the transcript"
    } else if edits_need_confirm(job) {
        "Your edits were kept"
    } else if let (Some(Request::SortAgain), JobState::BackendError { next_try_ms, .. }) =
        (job.request, &job.state)
    {
        task_error_label(next_try_ms.is_some())
    } else {
        label(&job.state)
    }
}

pub fn label(state: &JobState) -> &'static str {
    match state {
        JobState::NoHelper => "No summary tool selected",
        JobState::NeedsClick => "Ready to generate notes",
        JobState::Queued => "Summary queued",
        JobState::Running => "Writing notes",
        JobState::HelperUnavailableOnLinux => "Summaries not available on Linux yet",
        JobState::HelperMissing => "Summary tool not found",
        JobState::InputBlocked => "Notes files need attention",
        JobState::BackendError {
            next_try_ms: Some(_),
            ..
        } => "Summary retry scheduled",
        JobState::BackendError { .. } => "Summary failed",
        JobState::HelperLimit { .. } => "Agent usage limit reached",
        JobState::HelperAuth { .. } => "Agent sign-in needed",
        JobState::TimedOut => "Agent took too long",
        JobState::BadOutput => "Agent reply could not be read",
        JobState::TooLong { .. } => "Meeting too long for a summary",
        JobState::ContextTooLong { .. } => "Shorten the summary input",
        JobState::Empty => "No speech heard",
        JobState::Done {
            tasks_failed: true, ..
        } => "Tasks not added to a project",
        JobState::Done { fallback: true, .. } => "Summary used default instructions",
        JobState::Done { .. } => "Summary ready",
    }
}
fn after_setup(state: JobState, configured: bool) -> JobState {
    if configured && state == JobState::NoHelper {
        JobState::NeedsClick
    } else {
        state
    }
}
fn session(s: &State, id: &str) -> Option<core::meeting_parts::Meeting> {
    core::meeting_parts::read(&s.store.root, id).ok().flatten()
}

fn before_notes(session: &core::meeting_parts::Meeting) -> bool {
    session.phase != core::meeting_parts::Phase::Ended || session.parts.is_empty()
}

pub(super) fn pending_sessions(root: &Path) -> Option<std::collections::HashSet<String>> {
    let (sessions, _) = core::meeting_parts::list_undamaged(root).ok()?;
    Some(
        sessions
            .into_iter()
            .filter(before_notes)
            .map(|session| session.id)
            .collect(),
    )
}

pub fn job(s: &State, m: &Meeting) -> Option<Job> {
    if session(s, &m.id).as_ref().is_some_and(before_notes) {
        return None;
    }
    saved_job(s, m)
}

pub(super) fn list_job(s: &State, m: &Meeting) -> Option<Job> {
    if s.pending_sessions.contains(&m.id) {
        return None;
    }
    saved_job(s, m)
}

fn saved_job(s: &State, m: &Meeting) -> Option<Job> {
    if m.device.is_some() || (!m.has_summary() && !m.draft_raw.is_empty()) {
        return None;
    }
    local_job(s, m)
}

fn local_job(s: &State, m: &Meeting) -> Option<Job> {
    let configured = s
        .ai_notes
        .settings
        .as_ref()
        .is_some_and(|n| n.engine == "app" && n.effective_helper().is_some());
    s.ai_notes
        .jobs
        .get(&m.id)
        .cloned()
        .or_else(|| {
            (!m.has_summary()).then_some(Job {
                state: if configured {
                    JobState::NeedsClick
                } else {
                    JobState::NoHelper
                },
                ..Job::queued()
            })
        })
        .map(|mut job| {
            job.state = after_setup(job.state, configured && !m.has_summary());
            job
        })
}

fn phase_for(
    s: &State,
    id: &str,
    session: Option<&core::meeting_parts::Meeting>,
    meeting: Option<&Meeting>,
) -> Phase {
    use core::recording_guard::Eligibility::{Short, Unknown};
    let job = s.ai_notes.jobs.get(id).map(|j| &j.state);
    let summary = meeting.is_some_and(Meeting::has_summary);
    let receipt = |id: &str| core::recording_guard::receipt(&s.store.root, id);
    Phase::from_evidence(Evidence {
        job,
        submitting: s.pending_notes_submissions.contains_key(id),
        short: !summary
            && matches!(job, None | Some(JobState::NoHelper | JobState::NeedsClick))
            && match receipt(id) {
                Short => true,
                Unknown => session
                    .is_some_and(|m| matches!(m.parts.as_slice(), [p] if receipt(&p.id) == Short)),
                _ => false,
            },
        off: summary_off(s),
        draft: meeting.is_some_and(|m| super::meeting::draft_summary(m).is_some()),
        requested: session.is_some_and(|m| m.requested_parts > 0),
        summary,
    })
}

fn meeting_phase(s: &State, m: &Meeting) -> Phase {
    let session = session(s, &m.id);
    if m.device.is_some() || session.as_ref().is_some_and(before_notes) {
        Phase::Ready
    } else {
        phase_for(s, &m.id, session.as_ref(), Some(m))
    }
}

pub fn list_label(job: &Job) -> Option<&'static str> {
    match job.state {
        JobState::Done { .. } => visible_copy(job, None, false, false).map(|(title, _)| title),
        JobState::BackendError { next_try_ms, .. } if job.request == Some(Request::RedoTasks) => {
            Some(task_error_label(next_try_ms.is_some()))
        }
        _ => Some(job_label(job)),
    }
}

fn request_button(title: &str, id: &str, mode: Request, key: &str, s: &State, p: Palette) -> El {
    let id = id.to_string();
    let role = if key == "notes-state-retry" {
        ButtonRole::Primary
    } else {
        ButtonRole::Secondary
    };
    let b = widgets::button(title, key, role, p).self_start();
    if s.ai_notes.pending.is_some() {
        b.dim(0.5)
    } else {
        b.on_press(move |s: &mut State| s.request_notes(id.clone(), mode))
    }
}
fn summary_off(s: &State) -> bool {
    s.ai_notes
        .settings
        .as_ref()
        .or(s.config.notes.as_ref())
        .is_some_and(|n| n.engine() == core::notes::Engine::Off)
}

pub(super) fn short_override(s: &State, id: &str) -> bool {
    s.ai_notes
        .settings
        .as_ref()
        .or(s.config.notes.as_ref())
        .is_some_and(|n| n.engine() != core::notes::Engine::Off)
        && session(s, id).is_some_and(|m| m.parts.len() > 1)
}

fn phase_banner(s: &State, id: &str, phase: Phase, p: Palette) -> Option<MeetingBanner> {
    let label = phase.label()?;
    if phase == Phase::Preparing {
        return Some(MeetingBanner {
            element: progress(label, p),
            above_summary: false,
            generates: false,
            progress: true,
        });
    }
    let can_request =
        matches!(phase, Phase::Requested | Phase::Idle) && s.notes_request_problem().is_none();
    let failed = can_request && s.ai_notes.error.is_some();
    let title = if failed {
        "Notes could not start"
    } else {
        label
    };
    let override_short = phase == Phase::Short && short_override(s, id);
    let action = match phase {
        Phase::Short if override_short => {
            let id = id.to_owned();
            Some(
                button("Generate notes anyway", "notes-state-anyway", p)
                    .on_press(move |s: &mut State| s.generate_short_notes(&id)),
            )
        }
        Phase::Off => Some(
            button("Meeting summary settings", "notes-state-settings", p)
                .on_press(State::open_ai_notes_from_page),
        ),
        _ if failed => Some(request_button(
            "Try again",
            id,
            Request::TryAgain,
            "notes-state-retry",
            s,
            p,
        )),
        _ => None,
    };
    Some(MeetingBanner {
        element: col()
            .key("notes-state-banner")
            .items_start()
            .gap(8.0)
            .child(roles::SMALL.wrap(title, p.soft).role("status"))
            .children(action)
            .children(
                s.ai_notes
                    .error
                    .as_ref()
                    .filter(|_| failed)
                    .map(|error| roles::SMALL.wrap(error, p.warn).role("alert")),
            ),
        generates: override_short || failed,
        above_summary: false,
        progress: false,
    })
}

pub(super) fn multipart_banner(
    s: &State,
    session: &core::meeting_parts::Meeting,
    p: Palette,
) -> Option<MeetingBanner> {
    let id = &session.id;
    if s.notes_blocked_by_parts(id) {
        return None;
    }
    let meeting = s.meetings.iter().find(|m| m.id == *id);
    let phase = phase_for(s, id, Some(session), meeting);
    if phase == Phase::Job {
        let job = s.ai_notes.jobs.get(id)?;
        let above_summary = is_failure(&job.state) || edits_need_confirm(job);
        let progress = matches!(job.state, JobState::Queued | JobState::Running);
        return banner_with(s, id, job, p, None).map(|element| MeetingBanner {
            element,
            above_summary,
            generates: job_banner_generates(job),
            progress,
        });
    }
    phase_banner(s, id, phase, p)
}

pub(in crate::ui) fn job_in_progress(s: &State, m: &Meeting) -> bool {
    job(s, m).is_some_and(|job| matches!(job.state, JobState::Queued | JobState::Running))
}

/// Whether the banner says this meeting is ready for notes, even without a saved transcript export.
pub(in crate::ui) fn ready_to_generate(s: &State, m: &Meeting) -> bool {
    matches!(meeting_phase(s, m), Phase::Job | Phase::Idle)
        && job(s, m).is_some_and(|job| job.state == JobState::NeedsClick)
}

pub(in crate::ui) fn job_running(s: &State, m: &Meeting) -> bool {
    !s.pending_notes_submissions.contains_key(&m.id)
        && job(s, m).is_some_and(|job| job.state == JobState::Running)
}

pub(in crate::ui) struct MeetingBanner {
    pub element: El,
    /// Whether the banner belongs above the summary: a failure, or edits waiting for a confirmation.
    pub above_summary: bool,
    /// Whether the banner has a button that writes this meeting's summary.
    pub generates: bool,
    /// Whether the banner is the one-line progress row.
    pub progress: bool,
}

fn job_banner_generates(job: &Job) -> bool {
    match job.state {
        JobState::NeedsClick if edits_need_confirm(job) => true,
        JobState::TooLong { .. } => true,
        JobState::HelperMissing
        | JobState::BackendError { .. }
        | JobState::HelperAuth { .. }
        | JobState::HelperLimit { .. }
        | JobState::TimedOut
        | JobState::BadOutput
        | JobState::ContextTooLong { .. } => {
            !matches!(job.retry_request(), Request::SortAgain | Request::RedoTasks)
        }
        _ => false,
    }
}

pub(in crate::ui) fn meeting_banner(s: &State, m: &Meeting, p: Palette) -> Option<MeetingBanner> {
    let id = &m.id;
    if s.notes_blocked_by_parts(id) || super::meeting::transcribe_again::notes_blocked(s, m) {
        return None;
    }
    match meeting_phase(s, m) {
        Phase::Job | Phase::Idle => {
            let job = local_job(s, m)?;
            let above_summary = is_failure(&job.state) || edits_need_confirm(&job);
            banner_with(s, &m.id, &job, p, Some(m)).map(|element| MeetingBanner {
                element,
                above_summary,
                generates: job_banner_generates(&job),
                progress: matches!(job.state, JobState::Queued | JobState::Running),
            })
        }
        Phase::Draft => None,
        phase => phase_banner(s, id, phase, p),
    }
}

pub fn meeting_engine_message(s: &State, m: &Meeting) -> Option<String> {
    let job = job(s, m)?;
    if matches!(job.state, JobState::Done { .. }) && s.ai_notes.dismissed.contains(&m.id) {
        return None;
    }
    let message = engine_message(&job);
    (!message.is_empty()).then_some(message)
}
pub(super) fn can_use_codex(job: &Job, found: &[(Helper, bool)]) -> bool {
    matches!(job.state, JobState::HelperLimit { .. })
        && job.helper == Some(Helper::Claude)
        && found.contains(&(Helper::Codex, true))
}
pub(super) fn use_codex_button(
    s: &State,
    id: &str,
    job: &Job,
    key: &str,
    p: Palette,
) -> Option<El> {
    if !can_use_codex(job, &s.ai_notes.found) {
        return None;
    }
    let id = id.to_string();
    Some(
        button("Use Codex for summaries", key, p)
            .disabled(s.ai_notes.pending.is_some())
            .on_press(move |s: &mut State| s.use_codex_for_summary(id.clone())),
    )
}
pub(super) fn progress(title: &str, p: Palette) -> El {
    row()
        .key("notes-state-banner")
        .gap(8.0)
        .items_center()
        .py(8.0)
        .child(widgets::dot(6.0, p.ink))
        .child(roles::SMALL.wrap(title, p.soft).role("status"))
}

pub fn banner_for(s: &State, id: &str, job: &Job, p: Palette) -> Option<El> {
    banner_with(s, id, job, p, None)
}

pub(super) fn saved_words(s: &State, id: &str, meeting: Option<&Meeting>) -> bool {
    let has_lines = |m: &Meeting| m.id == id && m.device.is_none() && !m.lines.is_empty();
    meeting.map_or_else(|| s.meetings.iter().any(has_lines), has_lines)
        || matches!(&s.transcribe.status, Some((checked, status)) if checked == id && status.saved_words)
}

fn banner_with(
    s: &State,
    id: &str,
    job: &Job,
    p: Palette,
    meeting: Option<&Meeting>,
) -> Option<El> {
    let selected = s
        .ai_notes
        .settings
        .as_ref()
        .and_then(|n| n.effective_helper());
    let dismissed = s.ai_notes.dismissed.contains(id);
    let saved = saved_words(s, id, meeting);
    let (title, copy) = if meeting.is_some() {
        if matches!(job.state, JobState::Done { .. })
            && (dismissed
                || matches!(
                    job.state,
                    JobState::Done {
                        fallback: false,
                        ..
                    }
                ))
        {
            return None;
        }
        let title = if matches!(job.state, JobState::Done { fallback: true, .. }) {
            "Summary used default instructions"
        } else {
            job_label(job)
        };
        (title, summary_message(job, selected, saved))
    } else {
        visible_copy(job, selected, dismissed, saved)?
    };
    let show_engine = meeting.is_none();
    if show_engine
        && matches!(
            job.state,
            JobState::Done {
                tasks_failed: true,
                ..
            }
        )
    {
        let engine = engine_message(job);
        let mut items = col()
            .key("notes-state-banner")
            .gap(8.0)
            .child(tasks_retry_notice(s, id, &copy, p));
        if !engine.is_empty() {
            items = items.child(roles::SMALL.wrap(engine, p.faint).role("status"));
        }
        if matches!(job.state, JobState::Done { fallback: true, .. }) {
            items = items
                .child(roles::SMALL.wrap(summary_message(job, selected, saved), p.soft))
                .child(edit_button(p).self_start());
        }
        return Some(items);
    }
    let kind = if is_failure(&job.state) {
        BannerKind::Problem
    } else if matches!(job.state, JobState::Running | JobState::Queued) {
        BannerKind::Working
    } else {
        BannerKind::Info
    };
    if matches!(job.state, JobState::Running | JobState::Queued) {
        return Some(progress(title, p));
    }
    let retry = can_retry(&job.state);
    let open = s.ai_notes.details.contains(id);
    let mut c = if retry {
        failed_strip(s, id, job, title, p).children(open.then(|| roles::SMALL.wrap(copy, p.ink)))
    } else {
        widgets::banner(title, copy, kind, p).key("notes-state-banner")
    };
    if show_engine && matches!(job.state, JobState::Done { fallback: true, .. }) {
        let engine = engine_message(job);
        if !engine.is_empty() {
            c = c.child(roles::SMALL.wrap(engine, p.faint).role("status"));
        }
    }
    let mut buttons = row().w_full().flex_wrap().gaps(8.0, 8.0);
    let mut has_action = false;
    match job.state {
        JobState::NoHelper => {
            has_action = true;
            buttons = buttons.child(
                widgets::button(
                    "Choose an AI tool",
                    "notes-state-setup",
                    ButtonRole::Secondary,
                    p,
                )
                .on_press(State::open_ai_notes_from_page),
            )
        }
        JobState::BackendError { .. } if job.transcript_unavailable() => {}
        JobState::HelperMissing
        | JobState::BackendError { .. }
        | JobState::HelperAuth { .. }
        | JobState::HelperLimit { .. } => {
            has_action = true;
            buttons = buttons.child(
                widgets::button(
                    "Choose an AI tool",
                    "notes-state-settings",
                    ButtonRole::Secondary,
                    p,
                )
                .on_press(State::open_ai_notes_from_page),
            )
        }
        JobState::NeedsClick if edits_need_confirm(job) => {
            has_action = true;
            buttons = buttons.child(request_button(
                "Write again",
                id,
                job.retry_request(),
                "notes-state-retry",
                s,
                p,
            ));
        }
        JobState::BadOutput => {
            has_action = true;
            buttons = buttons.child(edit_button(p));
        }
        JobState::TooLong { .. } => {
            has_action = true;
            buttons = buttons.child(request_button(
                "Write summary from the first 4 hours",
                id,
                Request::FirstPart,
                "notes-state-first-part",
                s,
                p,
            ))
        }
        JobState::Done { fallback: true, .. } => {
            has_action = true;
            let id = id.to_string();
            buttons = buttons.child(edit_button(p)).child(
                button("Dismiss", "notes-state-dismiss", p).on_press(move |s: &mut State| {
                    s.ai_notes.dismissed.insert(id.clone());
                }),
            );
        }
        _ => {}
    }
    let codex = use_codex_button(s, id, job, "notes-use-codex", p);
    if (has_action || codex.is_some()) && (open || !retry) {
        c = c.child(buttons.children(codex));
    }
    if let JobState::BackendError {
        exit: Some(code), ..
    } = job.state
        && open
    {
        c = c.child(roles::META.wrap(
            format!("The summary tool ended with exit code {code}."),
            p.soft,
        ));
    }
    if let Some(pending) = s.ai_notes.pending {
        c = c.child(roles::META.wrap(pending, p.soft).role("status"));
    }
    if let Some(error) = &s.ai_notes.error {
        c = c.child(roles::SMALL.wrap(error, p.warn).role("alert"));
    }
    Some(c)
}

/// Failures the same request can recover from.
fn can_retry(state: &JobState) -> bool {
    is_failure(state)
        && !matches!(
            state,
            JobState::HelperUnavailableOnLinux | JobState::InputBlocked | JobState::TooLong { .. }
        )
}

/// A failed summary as one calm row with one retry. Details opens the cause and
/// the other ways forward.
fn failed_strip(s: &State, id: &str, job: &Job, title: &str, p: Palette) -> El {
    use crate::ui::kit::notice::{NoticeVariant, notice_surface};
    let key = id.to_string();
    let details = button("Details", "notes-error-details", p)
        .expanded(s.ai_notes.details.contains(id))
        .on_press(move |s: &mut State| {
            if !s.ai_notes.details.remove(&key) {
                s.ai_notes.details.insert(key.clone());
            }
        });
    let retry = job.retry_request();
    notice_surface(NoticeVariant::Info, p)
        .key("notes-state-banner")
        .gap(super::kit::tokens::Space::X12)
        .child(
            row()
                .w_full()
                .flex_wrap()
                .gaps(8.0, 8.0)
                .items_center()
                .child(super::icons::draw(&super::icons::WARNING, 16.0, p.warn))
                .child(roles::NAME.wrap(title, p.ink).grow(1.0).role("alert"))
                .child(details)
                .child(request_button(
                    "Try again",
                    id,
                    retry,
                    "notes-state-retry",
                    s,
                    p,
                )),
        )
}

fn edit_button(p: Palette) -> El {
    widgets::pressable(
        row()
            .gap(6.0)
            .items_center()
            .child(super::icons::draw(&super::icons::PROMPTS, 16.0, p.soft))
            .child(roles::CONTROL.wrap("Open\u{a0}instructions", p.soft)),
    )
    .key("notes-state-edit")
    .px(10.0)
    .py(6.0)
    .radius(8.0)
    .border(1.0, p.line)
    .hover(p.chip)
    .label("Open instructions")
    .on_press(|s: &mut State| {
        s.open_hex();
        super::prompt_library::show(s, "meeting-summary");
    })
}
const TASKS_RETRY: &str = "Not added to projects yet.";
const TASKS_RETRY_SUBJECT: &str = "Tasks not added to projects yet.";
const TRANSCRIPT_SAVED: &str = "Your transcript is saved.";

pub(in crate::ui) fn tasks_notice_shown(s: &State, m: &Meeting) -> bool {
    job(s, m).is_some_and(|job| {
        matches!(
            job.state,
            JobState::Done {
                tasks_failed: true,
                ..
            }
        )
    })
}

pub fn tasks_notice(s: &State, m: &Meeting, p: Palette) -> Option<El> {
    tasks_notice_shown(s, m).then(|| tasks_retry_notice(s, &m.id, TASKS_RETRY, p))
}

fn tasks_retry_notice(s: &State, id: &str, message: &str, p: Palette) -> El {
    let id = id.to_string();
    let retry = widgets::retry_action(
        widgets::notice_action("Try again", p)
            .key("notes-sort-again")
            .help(TRANSCRIPT_SAVED),
        s.ai_notes.pending.is_some(),
        move |s: &mut State| s.request_notes(id.clone(), Request::SortAgain),
    );
    col()
        .key("notes-tasks-notice")
        .gap(4.0)
        .child(widgets::inline_notice(message, retry, p))
        .children(
            s.ai_notes
                .error
                .as_ref()
                .map(|error| roles::SMALL.wrap(error, p.ink).role("alert")),
        )
        .children(
            s.ai_notes
                .pending
                .map(|text| roles::META.wrap(text, p.faint).role("status")),
        )
}
pub fn provenance(m: &Meeting, p: Palette) -> Option<El> {
    let raw: serde_json::Value = serde_json::from_str(&m.summary_raw).ok()?;
    let by = raw.get("made_by")?;
    let helper = by.get("helper")?.as_str()?;
    let helper = match helper {
        "claude" | "Claude Code" => "Claude Code",
        "codex" | "Codex" => "Codex",
        "open_code" | "OpenCode" => "OpenCode",
        _ => return None,
    };
    let model = by
        .get("model")
        .and_then(|m| m.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("configured model");
    Some(
        roles::META
            .wrap(format!("Summary by {helper} ({model})"), p.soft)
            .key("notes-provenance")
            .mt(24.0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projected_input_refusal_offers_no_helper_actions() {
        const ID: &str = "1793955600000-1";
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tools/ui-fixtures/notes-input-refusal");
        for relative in [
            "meeting-parts/1793955600000-1.json",
            "meeting-inputs/1793955600000-1/sidenote-notes-binding-1",
            "notes-jobs/1793955600000-1.json",
        ] {
            let target = root.join("local").join(relative);
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            std::fs::copy(fixture.join(relative), target).unwrap();
        }
        let job = core::notes::status_record(root, ID).unwrap();
        assert_eq!(list_label(&job), Some("Notes files need attention"));
        assert!(message(&job, None, true).contains("Restore the original notes receipt"));
        let mut state = State::new();
        state.ai_notes.jobs.insert(ID.into(), job);
        let view = |s: &State, _: &mut rune::Cx<State>| {
            banner_for(
                s,
                ID,
                &s.ai_notes.jobs[ID],
                super::super::theme::palette(false),
            )
            .unwrap()
        };
        let mut rt = rune::Runtime::new(state, view, (360.0, 480.0), rune::Env::default());
        rt.frame(0.0);
        for key in [
            "notes-state-retry",
            "notes-state-settings",
            "notes-use-codex",
        ] {
            assert!(rt.find(key).is_none(), "{key}");
        }
        rt.update(|s, _| {
            s.ai_notes.jobs.get_mut(ID).unwrap().state = JobState::BackendError {
                next_try_ms: None,
                exit: None,
            }
        });
        rt.frame(0.0);
        assert!(rt.find("notes-state-retry").is_some());
        assert!(rt.find("notes-state-settings").is_none());
        rt.update(|s, _| assert!(s.ai_notes.details.insert(ID.into())));
        rt.frame(0.0);
        assert!(rt.find("notes-state-settings").is_some());
    }

    #[test]
    fn pending_banner_only_offers_supported_retry() {
        const ID: &str = "1800000000000-1";
        fn view(s: &State, _: &mut rune::Cx<State>) -> El {
            let session = core::meeting_parts::Meeting {
                id: ID.into(),
                phase: core::meeting_parts::Phase::Ended,
                requested_parts: 1,
                ..Default::default()
            };
            multipart_banner(s, &session, super::super::theme::palette(false))
                .unwrap()
                .element
        }
        let mut state = State::new();
        state.ai_notes.settings = Some(core::notes::NotesSettings {
            engine: "scripts".into(),
            script: Some("synthetic.ps1".into()),
            ..Default::default()
        });
        let mut rt = rune::Runtime::new(state, view, (360.0, 480.0), rune::Env::default());
        rt.frame(0.0);
        assert!(rt.find("notes-state-retry").is_none());
        rt.update(|s, _| {
            s.ai_notes.settings = Some(core::notes::NotesSettings {
                helper: Some(Helper::Claude),
                enabled_at_ms: Some(1),
                ..Default::default()
            });
            s.ai_notes.error = Some("The notes request failed.".into());
        });
        rt.frame(0.0);
        assert!(rt.find("notes-state-retry").is_some());
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("The notes request failed."))
        );
        rt.update(|s, _| {
            s.ai_notes.jobs.insert(
                ID.into(),
                Job {
                    state: JobState::HelperUnavailableOnLinux,
                    ..Job::queued()
                },
            );
        });
        rt.frame(0.0);
        assert!(rt.find("notes-state-retry").is_none());
    }

    #[test]
    #[ignore = "requires queue-produced synthetic translation receipt"]
    fn queue_translation_refusal_remains_visible_after_done() {
        let root = std::path::PathBuf::from(
            std::env::var_os("SIDENOTE_TRANSLATION_STATUS_PROOF").unwrap(),
        );
        assert!(core::is_proof_path(
            &root,
            "sidenote-translation-status-public"
        ));
        let id = std::fs::read_to_string(root.join("id.txt")).unwrap();
        let job = core::notes::status_record(&root, &id).unwrap();
        assert!(matches!(
            job.state,
            JobState::Done {
                fallback: false,
                tasks_failed: false
            }
        ));
        assert_eq!(job.helper, Some(Helper::Claude));
        let (label, text) =
            visible_copy(&job, None, false, true).expect("translation refusal must stay visible");
        assert_eq!(label, "Summary used original text");
        assert!(text.contains("provider is not qualified"));
        assert!(!text.contains("default instructions"));
    }
    #[test]
    #[ignore = "requires production corruption notes-job receipts"]
    fn production_corruption_status_remains_visible_after_success() {
        let root =
            std::path::PathBuf::from(std::env::var_os("SIDENOTE_ROUTING_R1_STATUS_OUT").unwrap());
        assert!(core::is_proof_path(
            &root,
            "sidenote-routing-r1-status-public"
        ));
        for (case, reason) in [
            ("missing", "missing or damaged"),
            ("truncated", "missing or damaged"),
            ("checksum", "missing or damaged"),
            ("pending", "request record was damaged"),
        ] {
            let root = root.join(case);
            let folder = std::fs::read_dir(root.join("meetings"))
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path();
            let meeting = Meeting::load_pending(&folder).unwrap();
            let jobs = read(&root, &[meeting]);
            assert_eq!(jobs.len(), 1);
            let job = jobs.values().next().unwrap();
            assert!(matches!(
                job.state,
                JobState::Done {
                    fallback: false,
                    ..
                }
            ));
            let (label, text) =
                visible_copy(job, None, false, true).expect("routing warning must remain visible");
            assert_eq!(label, "Summary used the recorder's transcript");
            assert!(text.contains(reason), "{case}: {text}");
            assert!(!text.contains("default instructions"));
        }
    }

    #[test]
    fn task_retry_and_missing_models_each_use_their_own_copy() {
        let root = tempfile::tempdir().unwrap();
        let id = "1793955600000-1";
        let jobs = root.path().join("local/notes-jobs");
        std::fs::create_dir_all(&jobs).unwrap();
        for (failed, title, detail) in [
            (
                true,
                "Tasks not added to a project",
                "Tasks not added to projects yet.",
            ),
            (
                false,
                "Summary used the recorder's transcript",
                "Hindi and Telugu models are not installed yet",
            ),
        ] {
            let record = serde_json::json!({
                "state": "done", "fallback": false, "tasks_failed": failed,
                "transcript_revision": "a".repeat(64),
                "routing_fallbacks": [{"reason": {"cpu_language_models_missing": {"ready": 2}}}]
            });
            std::fs::write(jobs.join(format!("{id}.json")), record.to_string()).unwrap();
            let job = core::notes::status_record(root.path(), id).unwrap();
            let (shown_title, copy) = visible_copy(&job, None, false, true).unwrap();
            assert_eq!(shown_title, title);
            assert!(copy.contains(detail), "{copy}");
            assert_eq!(copy.contains("models are not installed"), !failed);
        }
    }

    #[test]
    fn live_page_task_notice_names_tasks_and_keeps_other_causes_apart() {
        const ID: &str = "1793955600000-2";
        fn view(s: &State, _: &mut rune::Cx<State>) -> El {
            let p = crate::ui::theme::palette(false);
            banner_for(s, ID, &s.ai_notes.jobs[ID], p).unwrap()
        }
        let root = tempfile::tempdir().unwrap();
        let jobs = root.path().join("local/notes-jobs");
        std::fs::create_dir_all(&jobs).unwrap();
        let record = serde_json::json!({
            "state": "done", "fallback": true, "tasks_failed": true,
            "transcript_revision": "a".repeat(64),
            "routing_fallbacks": [{"reason": {"cpu_language_models_missing": {"ready": 2}}}]
        });
        std::fs::write(jobs.join(format!("{ID}.json")), record.to_string()).unwrap();
        let job = core::notes::status_record(root.path(), ID).unwrap();
        let (engine, defaults) = (engine_message(&job), summary_message(&job, None, true));
        assert!(engine.contains("models are not installed"), "{engine}");
        let mut state = State::new();
        state.ai_notes.jobs.insert(ID.into(), job);
        let mut runtime = rune::Runtime::new(state, view, (500.0, 400.0), rune::Env::default());
        runtime.frame(0.0);
        let elements = runtime.elements();
        let notice = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("notes-tasks-notice"))
            .unwrap();
        let inside = |e: &rune::ElementInfo| e.path.starts_with(&format!("{}/", notice.path));
        let text = |wanted: &str| {
            elements
                .iter()
                .find(|e| e.text.as_deref() == Some(wanted))
                .unwrap_or_else(|| panic!("no element shows {wanted:?}"))
        };
        assert!(inside(text("Tasks not added to projects yet.")));
        assert!(!inside(text(&engine)));
        assert!(!inside(text(&defaults)));
        let edit = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("notes-state-edit"))
            .unwrap();
        assert!(!inside(edit));
    }

    #[test]
    fn open_instructions_shows_the_summary_prompt() {
        fn view(_: &State, _: &mut rune::Cx<State>) -> El {
            edit_button(crate::ui::theme::palette(false))
        }
        let _scoped = crate::test_paths::scoped();
        let index = |id: &str| {
            core::prompt_library::catalog()
                .iter()
                .position(|entry| entry.id == id)
                .unwrap()
        };
        let mut state = State::new();
        crate::ui::prompt_library::select(&mut state, index("memory-proposals"));
        let mut runtime = rune::Runtime::new(state, view, (500.0, 120.0), rune::Env::default());
        runtime.frame(0.0);
        let (x, y) = runtime.find("notes-state-edit").unwrap();
        runtime.pointer_move(x, y);
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert!(runtime.state.hex_open);
        assert_eq!(
            runtime.state.ai_notes.library.selected,
            Some(index("meeting-summary"))
        );
    }

    #[test]
    fn running_task_retry_keeps_keyboard_focus_and_ignores_a_second_press() {
        fn view(s: &State, _: &mut rune::Cx<State>) -> El {
            let p = crate::ui::theme::palette(false);
            tasks_retry_notice(s, "1793955600000-3", TASKS_RETRY, p)
        }
        fn retry(runtime: &rune::Runtime<State>) -> rune::ElementInfo {
            runtime
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some("notes-sort-again"))
                .unwrap()
        }
        let mut runtime =
            rune::Runtime::new(State::new(), view, (500.0, 120.0), rune::Env::default());
        runtime.frame(0.0);
        runtime.update(|_, tx| tx.focus("notes-sort-again", true));
        runtime.frame(1.0 / 60.0);
        assert!(retry(&runtime).focused);
        runtime.update(|s, _| s.ai_notes.pending = Some("Adding the meeting summary..."));
        runtime.frame(1.0 / 60.0);
        let running = retry(&runtime);
        assert!(running.focusable && running.focused);
        let [left, top, width, height] = running.rect;
        let (x, y) = (left + width / 2.0, top + height / 2.0);
        runtime.pointer_move(x, y);
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert!(runtime.state.ai_notes.error.is_none());
        assert!(retry(&runtime).focused);
    }

    #[test]
    fn linux_unavailable_has_specific_copy_in_both_shared_banners() {
        let job = Job {
            state: JobState::HelperUnavailableOnLinux,
            helper: Some(Helper::Codex),
            ..Job::queued()
        };
        assert!(is_failure(&job.state));
        assert!(message(&job, None, true).contains("not available on Linux yet"));
        assert_eq!(label(&job.state), "Summaries not available on Linux yet");
    }
    #[test]
    fn limit_recovery_requires_detected_codex_and_preserves_the_failed_request() {
        let mut job = Job {
            state: JobState::HelperLimit { exit: Some(1) },
            helper: Some(Helper::Claude),
            request: Some(Request::FirstPart),
            ..Job::queued()
        };
        assert_eq!(job.retry_request(), Request::FirstPart);
        assert_eq!(
            message(&job, None, true),
            "Claude Code has hit its usage limit. Your transcript is saved."
        );
        assert!(can_use_codex(&job, &[(Helper::Codex, true)]));
        assert!(!can_use_codex(&job, &[(Helper::Codex, false)]));
        job.helper = Some(Helper::Codex);
        assert!(!can_use_codex(&job, &[(Helper::Codex, true)]));
        job.helper = Some(Helper::Claude);
        job.state = JobState::HelperAuth { exit: Some(1) };
        assert!(!can_use_codex(&job, &[(Helper::Codex, true)]));
    }
    #[test]
    fn unavailable_transcript_offers_retry_without_ai_tool_advice() {
        use sidenote::core::notes::queue::{
            ABANDONED, INTERRUPTED, MISSING_AUDIO, MISSING_TEXT, SHORT, UNAVAILABLE_TRANSCRIPT,
        };
        const ID: &str = "1800000000000-1";
        fn view(s: &State, _: &mut rune::Cx<State>) -> El {
            banner_for(
                s,
                ID,
                &s.ai_notes.jobs[ID],
                super::super::theme::palette(false),
            )
            .unwrap()
        }
        let _scoped = crate::test_paths::scoped();
        for (reason, unavailable) in [
            (ABANDONED, true),
            (INTERRUPTED, true),
            (MISSING_AUDIO, true),
            (MISSING_TEXT, true),
            (SHORT, true),
            (UNAVAILABLE_TRANSCRIPT, true),
            ("backend error", false),
        ] {
            let job: Job = serde_json::from_value(serde_json::json!({
                "state": "backend_error", "request": "make_notes", "message": reason
            }))
            .unwrap();
            assert_eq!(job.transcript_unavailable(), unavailable, "{reason}");
            assert_eq!(job.retry_request(), Request::MakeNotes);
            assert_eq!(message(&job, None, true) == reason, unavailable, "{reason}");
            let mut state = State::new();
            state.ai_notes.jobs.insert(ID.into(), job);
            state.ai_notes.details.insert(ID.into());
            let mut rt = rune::Runtime::new(state, view, (360.0, 480.0), rune::Env::default());
            rt.frame(0.0);
            assert!(rt.find("notes-state-retry").is_some(), "{reason}");
            assert_eq!(
                rt.find("notes-state-settings").is_none(),
                unavailable,
                "{reason}"
            );
        }
    }

    #[test]
    fn the_running_card_names_no_engine_and_no_timer() {
        let started = 1_800_000_000_000;
        for waited in [0, 59_000, 4 * 60_000] {
            let copy = running_message_at(started, started + waited);
            assert_eq!(
                copy,
                "Writing the summary. It will appear here when it is ready."
            );
        }
        let slow = running_message_at(started, started + 6 * 60_000);
        assert_eq!(slow, "Still writing the summary. Your transcript is saved.");
        for copy in [running_message_at(started, started), slow] {
            for banned in [
                "Claude",
                "Codex",
                "OpenCode",
                "15 minutes",
                "ago",
                "Started",
            ] {
                assert!(!copy.contains(banned), "{banned}");
            }
        }
        let job = Job {
            state: JobState::Running,
            helper: Some(Helper::Codex),
            updated_at: chrono::Utc::now().timestamp_millis(),
            ..Job::queued()
        };
        assert!(!message(&job, None, true).contains("Codex"));
    }
    #[test]
    fn meetings_that_previously_needed_setup_offer_a_manual_request_after_setup() {
        let job: Job = serde_json::from_str(r#"{"state":"no_helper","updated_at":1}"#).unwrap();
        assert_eq!(after_setup(job.state.clone(), false), JobState::NoHelper);
        assert_eq!(after_setup(job.state, true), JobState::NeedsClick);
        assert_eq!(after_setup(JobState::Empty, true), JobState::Empty);
        assert_eq!(after_setup(JobState::Running, true), JobState::Running);
    }

    #[test]
    fn edit_confirmation_does_not_depend_on_transcript_availability() {
        let job = Job {
            state: JobState::NeedsClick,
            message: core::notes::queue::EDITS_NEED_CONFIRM.into(),
            ..Job::queued()
        };
        for saved in [false, true] {
            assert_eq!(
                summary_message(&job, None, saved),
                "You edited this summary. Write the notes again if you want to replace it."
            );
        }
    }

    #[test]
    fn every_failure_has_plain_copy_without_raw_helper_output() {
        for (name, state) in [
            ("no-helper", JobState::NoHelper),
            ("needs-click", JobState::NeedsClick),
            ("queued", JobState::Queued),
            ("running", JobState::Running),
            ("helper-missing", JobState::HelperMissing),
            (
                "backend-error",
                JobState::BackendError {
                    next_try_ms: Some(1794305400000),
                    exit: Some(1),
                },
            ),
            (
                "backend-manual",
                JobState::BackendError {
                    next_try_ms: None,
                    exit: None,
                },
            ),
            ("linux", JobState::HelperUnavailableOnLinux),
            ("limit", JobState::HelperLimit { exit: None }),
            ("auth", JobState::HelperAuth { exit: None }),
            (
                "context",
                JobState::ContextTooLong {
                    typed_notes: true,
                    glossary: false,
                },
            ),
            ("timeout", JobState::TimedOut),
            ("bad-output", JobState::BadOutput),
            (
                "fallback",
                JobState::Done {
                    fallback: true,
                    tasks_failed: false,
                },
            ),
            ("too-long", JobState::TooLong { minutes: 360 }),
            ("empty", JobState::Empty),
        ] {
            let job = Job {
                state,
                helper: Some(Helper::Codex),
                ..Job::queued()
            };
            let text = message(&job, Some(Helper::Claude), true);
            assert!(!text.is_empty(), "{name}");
            assert!(!label(&job.state).is_empty());
            assert!(!text.contains('\u{2014}'));
            if matches!(
                job.state,
                JobState::Running
                    | JobState::HelperMissing
                    | JobState::BackendError { .. }
                    | JobState::TimedOut
                    | JobState::BadOutput
            ) {
                assert!(!text.contains("Claude Code"));
            }
            if is_failure(&job.state)
                || matches!(job.state, JobState::NeedsClick | JobState::NoHelper)
            {
                let neutral = message(&job, Some(Helper::Claude), false);
                assert!(!neutral.contains(TRANSCRIPT_SAVED), "{name}");
                assert_eq!(text, format!("{neutral} {TRANSCRIPT_SAVED}"), "{name}");
                assert!(text.contains("Your transcript is saved."), "{name}");
            }
        }
    }
    #[test]
    fn backend_error_without_job_helper_uses_settings_or_selected_command() {
        for (next_try_ms, retry) in [
            (None, "Press Try again when you are ready."),
            (Some(1794305400000), "Sidenote tries again at"),
        ] {
            let job = Job {
                state: JobState::BackendError {
                    next_try_ms,
                    exit: None,
                },
                helper: None,
                ..Job::queued()
            };
            let text = summary_message(&job, None, true);
            assert!(text.starts_with("The summary tool did not finish. In Settings, choose a summary tool and sign in to it."));
            assert!(!text.contains("terminal") && !text.contains("your agent"));
            assert!(text.contains(retry) && text.ends_with(TRANSCRIPT_SAVED));
            for (helper, command) in [(Helper::Claude, "claude"), (Helper::Codex, "codex")] {
                let text = summary_message(&job, Some(helper), true);
                assert!(text.contains(&format!("type {command}, and sign in.")));
            }
        }
    }

    #[test]
    fn helper_name_command_exit_and_retry_are_specific_to_the_job() {
        let mut job = Job {
            state: JobState::BackendError {
                next_try_ms: None,
                exit: Some(7),
            },
            helper: Some(Helper::OpenCode),
            ..Job::queued()
        };
        let text = message(&job, Some(Helper::Claude), true);
        assert!(text.contains("OpenCode did not finish"));
        assert!(!text.contains("exit code"));
        assert!(text.contains("type opencode"));
        assert!(text.contains("Press Try again"));
        assert!(text.contains("Your transcript is saved."));
        job.state = JobState::BackendError {
            next_try_ms: Some(1794305400000),
            exit: None,
        };
        assert!(message(&job, None, true).contains("tries again at"));
    }
    #[test]
    fn context_retry_preserves_first_part_and_task_requests() {
        for request in [Request::FirstPart, Request::RedoTasks, Request::SortAgain] {
            let raw = serde_json::json!({"state":"context_too_long","typed_notes":true,"glossary":false,"request":request});
            let job: Job = serde_json::from_value(raw).unwrap();
            assert_eq!(job.retry_request(), request);
        }
    }
    #[test]
    fn context_overflow_names_the_input_and_offers_shortening() {
        for (typed_notes, glossary, name) in [
            (true, false, "Typed notes"),
            (false, true, "glossary"),
            (true, true, "Typed notes and glossary"),
        ] {
            let job = Job {
                state: JobState::ContextTooLong {
                    typed_notes,
                    glossary,
                },
                helper: Some(Helper::Claude),
                ..Job::queued()
            };
            let text = message(&job, None, true);
            assert!(text.contains(name));
            assert!(text.contains("16,000"));
            assert!(text.contains("Try again"));
            assert!(!text.contains("first 4 hours"));
        }
    }
    #[test]
    fn a_late_queued_scan_checks_the_current_receipt() {
        let _scope = crate::test_paths::scoped();
        let root = core::state_dir();
        let jobs = root.join("local/notes-jobs");
        std::fs::create_dir_all(&jobs).unwrap();
        let id = "1800000000000-2";
        let current = BTreeMap::from([(
            id.to_owned(),
            Job {
                state: JobState::Running,
                ..Job::queued()
            },
        )]);
        let claim = std::fs::File::create(jobs.join(format!("{id}.lock"))).unwrap();
        claim.lock().unwrap();
        for (record, expected) in [
            (r#"{"state":"running"}"#, JobState::Running),
            (r#"{"state":"queued"}"#, JobState::Queued),
        ] {
            std::fs::write(jobs.join(format!("{id}.json")), record).unwrap();
            let mut scanned = BTreeMap::from([(id.to_owned(), Job::queued())]);
            reconcile_progress(&root, &current, &mut scanned);
            assert_eq!(scanned[id].state, expected);
        }
    }

    #[test]
    fn job_state_ignores_untrusted_message_text() {
        let raw = r#"{"state":"backend_error","next_try_ms":null,"exit":1,"helper":"codex","message":"PRIVATE MEETING TEXT","updated_at":2}"#;
        let job: Job = serde_json::from_str(raw).unwrap();
        assert!(!message(&job, None, true).contains("PRIVATE"));
        assert_eq!(job.helper, Some(Helper::Codex));
    }

    #[test]
    fn idle_requested_and_needs_click_render_generate_notes_at_normal_width() {
        let _scope = crate::test_paths::scoped();
        const ID: &str = "1800000000000-2";
        fn assert_generate(rt: &rune::Runtime<State>) {
            let texts: Vec<_> = rt.elements().into_iter().filter_map(|e| e.text).collect();
            assert!(!texts.iter().any(|t| t == "Notes haven't started"));
            assert!(!texts.iter().any(|t| t.contains("Write summary")));
            assert!(rt.find("notes-state-retry").is_none());
            let make = rt
                .elements()
                .into_iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some("meeting-generate"))
                .unwrap();
            assert_eq!(make.label.as_deref(), Some("Generate notes"));
            assert!(
                make.rect[2] < 240.0,
                "expected normal width: {:?}",
                make.rect
            );
        }
        fn multipart_view(s: &State, _: &mut rune::Cx<State>) -> El {
            let session = core::meeting_parts::Meeting {
                id: ID.into(),
                phase: core::meeting_parts::Phase::Ended,
                requested_parts: 1,
                ..Default::default()
            };
            let p = super::super::theme::palette(false);
            col()
                .items_start()
                .child(multipart_banner(s, &session, p).unwrap().element)
                .children(super::super::live::generate_pill(s, p))
        }
        fn meeting_view(s: &State, _: &mut rune::Cx<State>) -> El {
            let m = s.meetings.iter().find(|m| m.id == ID).unwrap();
            let p = super::super::theme::palette(false);
            col()
                .items_start()
                .child(meeting_banner(s, m, p).unwrap().element)
                .children(super::super::live::generate_pill(s, p))
        }
        let configured = || {
            let mut s = State::new();
            s.meetings.clear();
            s.selected = Some(ID.into());
            s.ai_notes.settings = Some(core::notes::NotesSettings {
                helper: Some(Helper::Claude),
                enabled_at_ms: Some(1),
                ..Default::default()
            });
            s
        };
        let mut initial = configured();
        let mut live = super::super::live::Live::scene(super::super::live::Phase::Making, None);
        live.session = Some(core::meeting_parts::Meeting {
            id: ID.into(),
            phase: core::meeting_parts::Phase::Ended,
            requested_parts: 1,
            ..Default::default()
        });
        initial.live = Some(live);
        let mut rt = rune::Runtime::new(
            initial,
            multipart_view,
            (480.0, 240.0),
            rune::Env::default(),
        );
        rt.frame(0.0);
        assert_generate(&rt);

        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join(ID);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("manifest.json"), br#"{"status":"complete"}"#).unwrap();
        std::fs::write(
            folder.join("english-transcript.md"),
            "[00:00] Them: Northwind",
        )
        .unwrap();
        let mut state = configured();
        state.meetings.push(Meeting::load_pending(&folder).unwrap());
        state.ai_notes.jobs.insert(
            ID.into(),
            Job {
                state: JobState::NeedsClick,
                ..Job::queued()
            },
        );
        let mut rt = rune::Runtime::new(state, meeting_view, (480.0, 240.0), rune::Env::default());
        rt.frame(0.0);
        assert_generate(&rt);

        rt.update(|s, _| {
            s.ai_notes.settings.as_mut().unwrap().helper = None;
            s.ai_notes.jobs.get_mut(ID).unwrap().state = JobState::NoHelper;
        });
        rt.frame(0.0);
        let texts: Vec<_> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(!texts.iter().any(|t| t == "Notes haven't started"));
        assert!(
            texts
                .iter()
                .any(|t| t.contains("Choose Claude Code in Settings"))
        );
        assert!(rt.find("notes-state-setup").is_some());
        assert!(rt.find("notes-state-retry").is_none());
    }

    #[test]
    fn banners_only_reassure_for_saved_words_in_this_meeting() {
        let _scope = crate::test_paths::scoped();
        const ID: &str = "1800000000000-3";
        fn view(s: &State, _: &mut rune::Cx<State>) -> El {
            let p = super::super::theme::palette(false);
            let target = s.meetings.iter().find(|m| m.id == ID).unwrap();
            meeting_banner(s, target, p).unwrap().element
        }
        let job = Job {
            state: JobState::NoHelper,
            ..Job::queued()
        };
        let setup = "Choose Claude Code in Settings, then press Write summary.";
        assert_eq!(summary_message(&job, None, false), setup);

        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join(ID);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("manifest.json"), br#"{"status":"complete"}"#).unwrap();
        let empty = Meeting::load_pending(&folder).unwrap();
        assert!(empty.lines.is_empty());
        std::fs::write(
            folder.join("english-transcript.md"),
            "[00:00:00.000] Them (English): Northwind",
        )
        .unwrap();
        let meeting = Meeting::load_pending(&folder).unwrap();
        assert!(!meeting.lines.is_empty());
        let mut interrupted = empty.clone();
        interrupted.interrupted = true;
        fn live(s: &State, _: &mut rune::Cx<State>) -> El {
            banner_for(
                s,
                ID,
                &s.ai_notes.jobs[ID],
                super::super::theme::palette(false),
            )
            .unwrap()
        }
        fn settings(s: &State, _: &mut rune::Cx<State>) -> El {
            super::super::ai_notes::summary_banners(s, super::super::theme::palette(false))
        }
        fn check(rt: &rune::Runtime<State>, expected: &str, saved: bool) {
            let text = rt
                .elements()
                .into_iter()
                .filter_map(|e| e.text)
                .collect::<Vec<_>>()
                .join(" ");
            assert!(text.contains(expected), "{text}");
            assert_eq!(
                text.matches(TRANSCRIPT_SAVED).count(),
                usize::from(saved),
                "{text}"
            );
        }
        for (meeting, checked, stored, saved) in [
            (&empty, None, false, false),
            (&meeting, None, false, true),
            (&empty, None, true, false),
            (&meeting, None, true, true),
            (&interrupted, Some("other"), true, false),
            (&interrupted, Some(ID), true, true),
            (&empty, Some("other"), true, false),
        ] {
            for (state, expected) in [
                (JobState::NoHelper, setup),
                (JobState::NeedsClick, "Generate notes when you are ready."),
            ] {
                let mut s = State::new();
                s.selected = Some(ID.into());
                s.ai_notes.settings = Some(core::notes::NotesSettings {
                    helper: (state == JobState::NeedsClick).then_some(Helper::Claude),
                    enabled_at_ms: Some(1),
                    ..Default::default()
                });
                s.meetings = vec![meeting.clone()];
                if stored {
                    s.ai_notes.jobs.insert(
                        ID.into(),
                        Job {
                            state: state.clone(),
                            ..job.clone()
                        },
                    );
                }
                s.transcribe.status = checked.map(|id| {
                    (
                        id.into(),
                        core::retranscribe::TranscriptStatus {
                            saved_words: true,
                            ..Default::default()
                        },
                    )
                });
                if meeting.interrupted && checked != Some(ID) {
                    assert!(
                        meeting_banner(&s, meeting, super::super::theme::palette(false)).is_none()
                    );
                    continue;
                }
                let mut rt = rune::Runtime::new(s, view, (480.0, 240.0), rune::Env::default());
                rt.frame(0.0);
                check(&rt, expected, saved);
                assert_eq!(
                    rt.find("notes-state-setup").is_some(),
                    state == JobState::NoHelper
                );
            }
        }
        for (target, other, saved) in [(&empty, &meeting, false), (&meeting, &empty, true)] {
            for (state, expected) in [
                (JobState::HelperMissing, "was not found on this PC"),
                (
                    JobState::BackendError {
                        next_try_ms: None,
                        exit: None,
                    },
                    "did not finish",
                ),
            ] {
                for render in [
                    view as fn(&State, &mut rune::Cx<State>) -> El,
                    live,
                    settings,
                ] {
                    let mut s = State::new();
                    let mut selected = other.clone();
                    selected.id = "other".into();
                    s.selected = Some(selected.id.clone());
                    s.meetings = vec![selected, target.clone()];
                    s.ai_notes.settings = Some(core::notes::NotesSettings::default());
                    s.ai_notes.jobs.insert(
                        ID.into(),
                        Job {
                            state: state.clone(),
                            ..job.clone()
                        },
                    );
                    let mut rt =
                        rune::Runtime::new(s, render, (520.0, 600.0), rune::Env::default());
                    rt.frame(0.0);
                    if let Some(details) = rt
                        .elements()
                        .into_iter()
                        .find(|e| e.key.as_deref() == Some("notes-error-details"))
                    {
                        assert!(
                            !rt.elements()
                                .iter()
                                .any(|e| e.text.as_deref().is_some_and(|t| t.contains(expected)))
                        );
                        let [x, y, w, h] = details.rect;
                        rt.pointer_move(x + w / 2., y + h / 2.);
                        rt.pointer_down(x + w / 2., y + h / 2.);
                        rt.pointer_up(x + w / 2., y + h / 2.);
                        rt.frame(1.0 / 60.0);
                        assert!(rt.state.ai_notes.details.contains(ID));
                        assert!(rt.find("notes-state-retry").is_some());
                    } else {
                        assert!(
                            rt.elements()
                                .iter()
                                .any(|e| e.text.as_deref() == Some("Last summary problem"))
                        );
                    }
                    check(&rt, expected, saved);
                }
            }
        }
    }

    #[test]
    fn try_again_only_renders_after_a_failed_notes_attempt() {
        const ID: &str = "1800000000000-3";
        fn view(s: &State, _: &mut rune::Cx<State>) -> El {
            banner_for(
                s,
                ID,
                &s.ai_notes.jobs[ID],
                super::super::theme::palette(false),
            )
            .unwrap()
        }
        let mut state = State::new();
        state.ai_notes.jobs.insert(ID.into(), Job::queued());
        let mut rt = rune::Runtime::new(state, view, (480.0, 240.0), rune::Env::default());
        for job_state in [
            JobState::Queued,
            JobState::Running,
            JobState::NeedsClick,
            JobState::Empty,
        ] {
            rt.update(|s, _| s.ai_notes.jobs.get_mut(ID).unwrap().state = job_state.clone());
            rt.frame(0.0);
            assert!(rt.find("notes-state-retry").is_none(), "{job_state:?}");
        }
        for job_state in [
            JobState::BackendError {
                next_try_ms: None,
                exit: None,
            },
            JobState::TimedOut,
            JobState::BadOutput,
        ] {
            rt.update(|s, _| s.ai_notes.jobs.get_mut(ID).unwrap().state = job_state.clone());
            rt.frame(0.0);
            let retry = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some("notes-state-retry"))
                .unwrap();
            assert_eq!(retry.label.as_deref(), Some("Try again"));
            assert!(
                retry.rect[2] < 240.0,
                "expected normal width: {:?}",
                retry.rect
            );
        }
    }
}
