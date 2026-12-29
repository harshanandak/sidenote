use crate::core::failure::{AtStage, Stage};
use serde::Deserialize;
use std::{
    collections::BTreeSet,
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpStream},
    path::PathBuf,
    process::Command,
    sync::Arc,
    time::{Duration, Instant},
};

#[cfg(any(windows, test))]
pub(crate) mod completion;
pub mod heartbeat;
#[cfg(windows)]
mod notes_environment;
pub mod status;
mod timings;
#[derive(Deserialize)]
struct Discovery {
    port: u16,
    token: String,
}
enum Problem {
    Http(u16),
    UnsupportedEvents,
    Io(io::ErrorKind),
    Value,
}
impl From<io::Error> for Problem {
    fn from(e: io::Error) -> Self {
        Self::Io(e.kind())
    }
}
impl Problem {
    fn message(&self) -> String {
        match self {
            Self::Http(404) => "Labs > Meeting finished event is off".into(),
            Self::Http(409) => "another app is already listening".into(),
            Self::Http(code) => format!("HTTP {code}"),
            Self::UnsupportedEvents => "HTTP 400".into(),
            Self::Value => "Hex not reachable (JSONDecodeError)".into(),
            Self::Io(kind) => format!(
                "Hex not reachable ({})",
                match kind {
                    io::ErrorKind::NotFound => "FileNotFoundError",
                    io::ErrorKind::PermissionDenied => "PermissionError",
                    io::ErrorKind::ConnectionRefused => "URLError",
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => "TimeoutError",
                    _ => "OSError",
                }
            ),
        }
    }
}
fn process_details(message: &str) -> String {
    let role = if std::env::args_os().any(|arg| arg == "--listen") {
        "listener"
    } else {
        "ui"
    };
    format!("{message} role={role} pid={}", std::process::id())
}
/// Append a content-free diagnostic to the existing app log.
pub fn log_process(message: &str) {
    log(&process_details(message));
}

/// Append a content-free diagnostic to the existing app log.
pub fn log(message: &str) {
    #[cfg(feature = "desktop")]
    if crate::desktop::startup::on_window_thread() {
        let _ = crate::desktop::startup::enqueue(None, message.to_owned());
        return;
    }
    #[cfg(target_os = "linux")]
    if crate::service::role() != crate::service::DeviceRole::Full || crate::service::active() {
        let _ = crate::operations::record(
            &crate::core::state_dir(),
            crate::operations::EventKind::WorkerChanged,
        );
        return;
    }
    if cfg!(not(windows)) && crate::service::active() {
        log_at(&crate::core::log_path(), "worker status=changed");
        return;
    }
    log_at(&crate::core::log_path(), message);
}
/// Record only non-sensitive diagnostics for a failed Areas worker.
pub fn log_area_io_error(refresh: bool, error: &io::Error) {
    let stage = if refresh { "refresh" } else { "operation" };
    log(&format!(
        "areas {stage} io_error kind={:?} raw_os_error={:?}",
        error.kind(),
        error.raw_os_error()
    ));
}
/// Existing catch-up and queue drains, owned by the service instead of a window.
pub(crate) fn service_tick() -> io::Result<()> {
    #[cfg(target_os = "linux")]
    if crate::service::role() == crate::service::DeviceRole::Server {
        return native_service_tick();
    }
    crate::core::notes::source::sweep(&crate::core::state_dir(), &crate::core::meetings_dir());
    catch_up()?;
    crate::core::meeting_router::jobs::start_worker()?;
    crate::core::notes::queue::start_worker()
}
/// Linux consumes complete folders synchronized into the configured meetings root.
/// Peer inventories remain read-only; their files are never edited in place.
#[cfg(target_os = "linux")]
fn native_service_tick() -> io::Result<()> {
    let meetings = crate::core::meetings_dir();
    fs::create_dir_all(&meetings)?;
    crate::core::notes::source::sweep(&crate::core::state_dir(), &meetings);
    let mut failure = None;
    if crate::core::meeting_router::jobs::configured() {
        if let Err(error) = catch_up_routing_automatic(&meetings) {
            failure = Some(error);
        }
        if let Err(error) = crate::core::meeting_router::jobs::start_worker() {
            failure.get_or_insert(error);
        }
    }
    // A routing error must not starve notes for other meetings.
    match crate::core::notes::settings()?.engine() {
        crate::core::notes::Engine::App => {
            if let Err(error) = crate::core::notes::queue::catch_up(None) {
                failure.get_or_insert(error);
            }
        }
        crate::core::notes::Engine::Scripts(_) => {
            failure.get_or_insert_with(crate::platform::unavailable);
        }
        crate::core::notes::Engine::Off => {}
    }
    failure.map_or(Ok(()), Err)
}
pub(crate) fn log_at(path: &std::path::Path, message: &str) {
    let line = format!(
        "{} listener: {message}\n",
        chrono::Local::now().format("%Y-%m-%dT%H:%M:%S")
    );
    let _ = append_log(path.to_owned(), line);
}

pub(crate) fn append_log(path: PathBuf, line: String) -> io::Result<()> {
    #[cfg(feature = "desktop")]
    if crate::desktop::startup::on_window_thread() {
        return crate::desktop::startup::enqueue(Some(path), line);
    }
    crate::core::app_log::append(&path, line.as_bytes())
}

pub(crate) fn pipeline(meeting_id: Option<&str>) -> io::Result<()> {
    let root = crate::core::state_dir();
    let hex = crate::core::meetings_dir();
    let source = meeting_id
        .map(|id| crate::core::meeting_parts::source(&root, &hex, id))
        .unwrap_or(hex);
    pipeline_in(&root, &source, meeting_id)
}
fn pipeline_ids(ids: &BTreeSet<String>) -> io::Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    let Some(settings) = crate::core::store_io::defer_busy(crate::core::notes::settings())
        .at(Stage::CatchUpSettings)?
    else {
        return Ok(());
    };
    match settings.engine() {
        crate::core::notes::Engine::App => {
            let mut activity =
                crate::updates::activity(crate::updates::ActivityKind::ListenerPipeline)
                    .at(Stage::CatchUpActivity)?;
            crate::core::notes::queue::catch_up_ids(ids, activity.as_mut())
        }
        crate::core::notes::Engine::Scripts(_) => {
            let mut failure = None;
            for id in ids {
                if let Err(error) = pipeline(Some(id)) {
                    failure.get_or_insert(error);
                }
            }
            failure.map_or(Ok(()), Err)
        }
        crate::core::notes::Engine::Off => Ok(()),
    }
}
/// App submissions carry a queue receipt. Successful script dispatch returns None.
pub fn generate_meeting(
    id: &str,
    edit_consent: Option<String>,
) -> io::Result<Option<crate::core::notes::Submission>> {
    generate_meeting_with_override(id, false, edit_consent)
}

pub fn generate_short_meeting(id: &str) -> io::Result<Option<crate::core::notes::Submission>> {
    generate_meeting_with_override(id, true, None)
}

fn generate_meeting_with_override(
    id: &str,
    short: bool,
    edit_consent: Option<String>,
) -> io::Result<Option<crate::core::notes::Submission>> {
    if crate::core::notes::settings()?.engine() == crate::core::notes::Engine::App {
        if crate::core::meeting_router::jobs::notes_enabled(&crate::core::state_dir())?
            && let Some(meeting) = crate::core::meeting_parts::read(&crate::core::state_dir(), id)?
        {
            for part in meeting.parts.iter().take(meeting.requested_parts) {
                if meeting.parts.len() == 1
                    && !meeting.ended_in_hex()
                    && crate::core::notes::queue::interrupted(
                        &crate::core::meeting_parts::inputs(&crate::core::state_dir()).join(id),
                    )
                {
                    continue;
                }
                crate::core::meeting_router::jobs::enqueue_automatic(&part.id)
                    .map_err(io::Error::other)?;
            }
            crate::core::meeting_router::jobs::start_worker().map_err(io::Error::other)?;
        }
        if short {
            let admission = crate::core::notes::queue::enqueue_short(
                &crate::core::state_dir(),
                id,
                &crate::core::notes::settings()?,
            )?;
            return Ok(Some(crate::core::notes::Submission {
                admission,
                wake: crate::core::notes::queue::start_worker(),
            }));
        }
        crate::core::notes::submit_with_consent(
            id,
            crate::core::notes::Request::TryAgain,
            edit_consent,
        )
        .map(Some)
    } else if crate::core::notes::settings()?.engine() == crate::core::notes::Engine::Off {
        Err(io::Error::other("Notes are off"))
    } else {
        crate::core::meeting_parts::prepare_script_update(&crate::core::state_dir(), id)?;
        let root = crate::core::state_dir();
        let source = crate::core::meeting_parts::source(&root, &crate::core::meetings_dir(), id);
        run_pipeline(&root, &source, Some(id), Pipeline::Generate { short })?;
        Ok(None)
    }
}
fn pipeline_in(
    state: &std::path::Path,
    meetings: &std::path::Path,
    meeting_id: Option<&str>,
) -> io::Result<()> {
    pipeline_with(state, meetings, meeting_id, false)
}
fn pipeline_with(
    state: &std::path::Path,
    meetings: &std::path::Path,
    meeting_id: Option<&str>,
    automatic: bool,
) -> io::Result<()> {
    let mode = if automatic {
        Pipeline::Automatic
    } else {
        Pipeline::Normal
    };
    run_pipeline(state, meetings, meeting_id, mode)
}

#[derive(Clone, Copy)]
enum Pipeline {
    Normal,
    Automatic,
    Generate { short: bool },
}

impl Pipeline {
    fn short(self) -> bool {
        matches!(self, Self::Generate { short: true })
    }

    fn skipped(self) -> io::Result<()> {
        match self {
            Self::Generate { .. } => Err(io::Error::other("Notes script was not dispatched")),
            _ => Ok(()),
        }
    }
}

fn run_pipeline(
    state: &std::path::Path,
    meetings: &std::path::Path,
    meeting_id: Option<&str>,
    mode: Pipeline,
) -> io::Result<()> {
    let mut activity = crate::updates::activity(crate::updates::ActivityKind::ListenerPipeline)
        .at(Stage::CatchUpActivity)?;
    if let Some(id) = meeting_id
        && !crate::core::meeting_parts::held_in(state, meetings, id)?
        && crate::core::meeting_router::jobs::configured()
    {
        let queued = if matches!(mode, Pipeline::Automatic) {
            crate::core::meeting_router::jobs::enqueue_automatic(id)
        } else {
            crate::core::meeting_router::jobs::enqueue(id)
        };
        if queued.is_err() {
            log("could not queue meeting routing; existing pipeline continues");
        } else if crate::core::meeting_router::jobs::start_worker().is_err() {
            log("routing remains queued for the next drain");
        }
    }
    let Some(settings) = crate::core::store_io::defer_busy(crate::core::notes::settings())
        .at(Stage::CatchUpSettings)?
    else {
        return mode.skipped();
    };
    let script = match settings.engine() {
        crate::core::notes::Engine::App => {
            if matches!(mode, Pipeline::Generate { .. }) {
                return mode.skipped();
            }
            if let Some(id) = meeting_id {
                crate::core::notes::queue::enqueue(id).at(Stage::CatchUpEnqueue)?;
                crate::core::notes::queue::start_worker()?;
            } else {
                crate::core::notes::queue::catch_up(activity.as_mut())?;
            }
            return Ok(());
        }
        crate::core::notes::Engine::Scripts(script) => {
            if let Some(id) = meeting_id {
                crate::core::notes::draft::start(
                    state.to_owned(),
                    meetings.to_owned(),
                    id.to_owned(),
                    settings,
                );
            }
            script
        }
        crate::core::notes::Engine::Off => {
            if let Some(id) = meeting_id {
                log(&format!("notes engine=off meeting={id}"));
            }
            return mode.skipped();
        }
    };
    if !script.is_file() {
        log(crate::core::live::NOTES_UNAVAILABLE);
        return mode.skipped();
    }
    let mut folders =
        script_folders(state, meetings, meeting_id, mode).at(Stage::CatchUpMeetings)?;
    let script_lock = match crate::core::meeting_delete::MeetingClaim::lock(
        &state.join("local/notes-script.lock"),
    ) {
        Ok(lock) => lock,
        Err(e) if matches!(e.raw_os_error(), Some(32 | 33)) => return mode.skipped(),
        Err(e) => return Err(Stage::CatchUpScriptLock.error(e)),
    };
    if folders.is_empty()
        && matches!(mode, Pipeline::Generate { short: false })
        && let Some(id) = meeting_id
        && crate::core::recording_guard::eligibility(state, meetings, id)?
            == crate::core::recording_guard::Eligibility::Short
    {
        return Ok(());
    }
    let (mut command, filtered) =
        script_command(&script, &folders, log).at(Stage::CatchUpScriptCommand)?;
    if !filtered && mode.short() {
        return mode.skipped();
    }
    if !filtered {
        folders = legacy_script_folders(state, meetings, meeting_id).at(Stage::CatchUpMeetings)?;
    }
    let empty = folders.is_empty() && (filtered || matches!(mode, Pipeline::Generate { .. }));
    dispatch_script(state, meeting_id, mode, empty, || {
        command
            .env("SIDENOTE_DATA_DIR", state)
            .env("SIDENOTE_NOTES_QUERY_EXE", std::env::current_exe()?)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        let child = command
            .spawn()
            .at(Stage::CatchUpScriptCommand)
            .inspect_err(|_| script_markers(&folders, false))?;
        let state = state.to_owned();
        std::thread::spawn(move || {
            let mut first = Some(((script_lock, activity), Ok(child)));
            wait_for_script(
                &folders,
                || {
                    let (guards, child) = match first.take() {
                        Some(first) => first,
                        None => {
                            let activity = crate::updates::activity(
                                crate::updates::ActivityKind::ListenerPipeline,
                            )
                            .ok()?;
                            let lock = crate::core::meeting_delete::MeetingClaim::lock(
                                &state.join("local/notes-script.lock"),
                            )
                            .ok()?;
                            if crate::updates::listener_stopping()
                                || folders.iter().any(|folder| !folder.is_dir())
                            {
                                return None;
                            }
                            ((lock, activity), command.spawn())
                        }
                    };
                    let result = child.and_then(|mut child| {
                        if let Some(stdout) = child.stdout.take() {
                            timings::capture(stdout, &folders, |message| log(&message));
                        }
                        child.wait()
                    });
                    Some((guards, result))
                },
                || {
                    for _ in 0..20 {
                        if crate::updates::listener_stopping() {
                            return false;
                        }
                        std::thread::sleep(Duration::from_millis(250));
                    }
                    !crate::updates::listener_stopping()
                },
                || {
                    for folder in &folders {
                        if let Some(id) = folder.file_name().and_then(|n| n.to_str()) {
                            let _ = crate::core::notes::draft::read(&state, folder, id);
                        }
                    }
                },
            );
        });
        Ok(())
    })
}

fn wait_for_script<G>(
    folders: &[PathBuf],
    mut run: impl FnMut() -> Option<(G, io::Result<std::process::ExitStatus>)>,
    mut pause: impl FnMut() -> bool,
    finish: impl FnOnce(),
) {
    for attempt in 0..=2 {
        let Some((guards, result)) = run() else {
            return;
        };
        if result
            .as_ref()
            .is_ok_and(|status| status.code() == Some(75))
        {
            drop(guards);
            if attempt == 0 {
                log("Notes script busy, another run is working");
            }
            if attempt == 2 || !pause() {
                return;
            }
            continue;
        }
        let result = script_result(result);
        finish();
        script_markers(folders, result.is_ok());
        if let Err(error) = result {
            log(&format!("catch-up: {error}"));
        }
        return;
    }
}

fn dispatch_script(
    state: &std::path::Path,
    meeting_id: Option<&str>,
    mode: Pipeline,
    empty: bool,
    start: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    if empty {
        return mode.skipped();
    }
    start()?;
    if let Some(id) = meeting_id.filter(|_| mode.short())
        && let Err(error) = crate::core::recording_guard::keep_in(state, id)
    {
        log(&format!(
            "notes script started but could not keep recording {id}: {error}"
        ));
    }
    Ok(())
}
fn script_result(result: io::Result<std::process::ExitStatus>) -> io::Result<()> {
    let status = result.at(Stage::CatchUpScriptCommand)?;
    if status.success() {
        Ok(())
    } else {
        Err(Stage::CatchUpScriptCommand.error(io::Error::other("Script exited unsuccessfully")))
    }
}

/// Held/pending state is scanned once for the corpus; holders and pending
/// claims still take the full held_in path per folder.
fn script_folders(
    state: &std::path::Path,
    meetings: &std::path::Path,
    meeting_id: Option<&str>,
    mode: Pipeline,
) -> io::Result<Vec<PathBuf>> {
    let is_inputs = meetings == crate::core::meeting_parts::inputs(state);
    let (held_ids, any_pending) = match (!is_inputs)
        .then(|| crate::core::meeting_parts::held_ids_and_pending(state).ok())
        .flatten()
    {
        Some((ids, pending)) => (Some(ids), Some(pending)),
        None => (None, None),
    };
    let mut folders = Vec::new();
    for entry in fs::read_dir(meetings)?.flatten() {
        let folder = entry.path();
        let Some(id) = folder.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !meeting_id.is_none_or(|requested| requested == id) {
            continue;
        }
        let held = if is_inputs {
            false
        } else if held_ids.as_ref().is_some() {
            match (held_ids.as_ref().unwrap().contains(id), any_pending) {
                (true, _) => true,
                (false, Some(false)) => false,
                _ => crate::core::meeting_parts::held_in(state, meetings, id).unwrap_or(true),
            }
        } else {
            crate::core::meeting_parts::held_in(state, meetings, id).unwrap_or(true)
        };
        if held {
            continue;
        }
        if folder.join("english-summary.json").is_file() {
            continue;
        }
        if !crate::core::recording_guard::eligibility(state, meetings, id).is_ok_and(|e| {
            e == crate::core::recording_guard::Eligibility::Eligible
                || (mode.short()
                    && meeting_id == Some(id)
                    && e == crate::core::recording_guard::Eligibility::Short)
        }) {
            continue;
        }
        folders.push(folder);
    }
    Ok(folders)
}
pub(crate) fn catch_up_routing_automatic(meetings: &std::path::Path) -> io::Result<()> {
    catch_up_routing(meetings, |id| {
        crate::core::meeting_router::jobs::enqueue_automatic(id).map_err(io::Error::other)
    })
}
fn catch_up_routing_ids(
    state: &std::path::Path,
    meetings: &std::path::Path,
    ids: &BTreeSet<String>,
    mut enqueue: impl FnMut(&str) -> io::Result<()>,
) -> io::Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    let (held_ids, any_pending) = match crate::core::meeting_parts::held_ids_and_pending(state).ok()
    {
        Some((ids, pending)) => (Some(ids), Some(pending)),
        None => (None, None),
    };
    for id in ids {
        if !id.is_empty()
            && id.bytes().any(|b| b.is_ascii_digit())
            && id.bytes().all(|b| b.is_ascii_digit() || b == b'-')
            && meetings.join(id).exists()
        {
            let held = match (&held_ids, any_pending) {
                (Some(ids), _) if ids.contains(id) => true,
                (Some(_), Some(false)) => false,
                _ => crate::core::meeting_parts::held_in(state, meetings, id)?,
            };
            if !held {
                enqueue(id).at(Stage::CatchUpRouting)?;
            }
        }
    }
    Ok(())
}
fn catch_up_routing(
    meetings: &std::path::Path,
    enqueue: impl FnMut(&str) -> io::Result<()>,
) -> io::Result<()> {
    catch_up_routing_in(&crate::core::state_dir(), meetings, enqueue)
}
/// One parts scan for the corpus; on failure the per-folder check (and its
/// error propagation) is kept.
fn catch_up_routing_in(
    state: &std::path::Path,
    meetings: &std::path::Path,
    mut enqueue: impl FnMut(&str) -> io::Result<()>,
) -> io::Result<()> {
    let mut entries = fs::read_dir(meetings).at(Stage::CatchUpMeetings)?;
    let (held_ids, any_pending) = match crate::core::meeting_parts::held_ids_and_pending(state).ok()
    {
        Some((ids, pending)) => (Some(ids), Some(pending)),
        None => (None, None),
    };
    for entry in entries.by_ref() {
        let entry = entry.at(Stage::CatchUpMeetings)?;
        let id = entry.file_name().to_string_lossy().into_owned();
        if !id.is_empty()
            && id.bytes().any(|b| b.is_ascii_digit())
            && id.bytes().all(|b| b.is_ascii_digit() || b == b'-')
        {
            let held = match (&held_ids, any_pending) {
                (Some(ids), _) if ids.contains(&id) => true,
                (Some(_), Some(false)) => false,
                _ => crate::core::meeting_parts::held_in(state, meetings, &id)?,
            };
            if !held {
                enqueue(&id).at(Stage::CatchUpRouting)?;
            }
        }
    }
    Ok(())
}
#[cfg(windows)]
const LEGACY_SCRIPT_NOTICE: &str =
    "notes script does not accept MeetingFolders; short-recording filter not applied to the script";
fn legacy_script_folders(
    state: &std::path::Path,
    meetings: &std::path::Path,
    meeting_id: Option<&str>,
) -> io::Result<Vec<PathBuf>> {
    Ok(fs::read_dir(meetings)?
        .flatten()
        .map(|entry| entry.path())
        .filter(|folder| {
            !folder.join("english-summary.json").is_file()
                && (meetings == crate::core::meeting_parts::inputs(state)
                    || !crate::core::meeting_parts::held_in(
                        state,
                        meetings,
                        folder.file_name().and_then(|n| n.to_str()).unwrap_or(""),
                    )
                    .unwrap_or(true))
                && (meeting_id.is_some_and(|id| folder.file_name().is_some_and(|n| n == id))
                    || fs::read(folder.join("manifest.json"))
                        .ok()
                        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
                        .is_some_and(|m| m["status"] == "complete"))
        })
        .collect())
}
fn script_markers(folders: &[PathBuf], succeeded: bool) {
    for folder in folders {
        if !succeeded {
            let _ = fs::write(folder.join("notes-failed"), b"failed");
        } else {
            let _ = fs::remove_file(folder.join("notes-failed"));
        }
    }
}
#[cfg(windows)]
fn script_command(
    script: &std::path::Path,
    folders: &[PathBuf],
    report: impl FnOnce(&str),
) -> io::Result<(Command, bool)> {
    script_command_with_environment(script, folders, report, |command| {
        notes_environment::apply(
            command,
            notes_environment::read_user,
            |name| std::env::var_os(name),
            log,
        )
    })
}
#[cfg(windows)]
static SCRIPT_PROBE: std::sync::OnceLock<std::sync::Mutex<Option<(PathBuf, String, bool)>>> =
    std::sync::OnceLock::new();
/// The probe spawns PowerShell; an unchanged script file keeps its answer.
#[cfg(windows)]
fn script_accepts_folders(script: &std::path::Path) -> bool {
    let fingerprint = crate::core::recording_source::revision::file(script).ok();
    let cache = SCRIPT_PROBE.get_or_init(|| std::sync::Mutex::new(None));
    if let Some(fingerprint) = &fingerprint
        && let Some((path, cached, filtered)) = &*cache.lock().unwrap()
        && path.as_path() == script
        && cached == fingerprint
    {
        return *filtered;
    }
    let filtered = crate::platform::windows_powershell()
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-NonInteractive", "-Command",
            "$ErrorActionPreference='Stop'; if ((Get-Command -Name $env:SIDENOTE_NOTES_SCRIPT).Parameters.ContainsKey('MeetingFolders')) { exit 0 }; exit 1"])
        .env("SIDENOTE_NOTES_SCRIPT", script)
        .output().is_ok_and(|output| output.status.success());
    if let Some(fingerprint) = fingerprint {
        *cache.lock().unwrap() = Some((script.to_owned(), fingerprint, filtered));
    }
    filtered
}
#[cfg(windows)]
fn script_command_with_environment(
    script: &std::path::Path,
    folders: &[PathBuf],
    report: impl FnOnce(&str),
    refresh: impl FnOnce(&mut Command) -> io::Result<()>,
) -> io::Result<(Command, bool)> {
    let filtered = script_accepts_folders(script);
    let mut command = crate::platform::windows_powershell();
    if filtered {
        command.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-NonInteractive", "-Command",
            "$ErrorActionPreference='Stop'; $folders=@(ConvertFrom-Json $env:SIDENOTE_MEETING_FOLDERS); & $env:SIDENOTE_NOTES_SCRIPT -MeetingFolders $folders; if (!$?) { if ($LASTEXITCODE -eq 75) { exit 75 }; exit 1 }"])
            .env("SIDENOTE_NOTES_SCRIPT", script)
            .env("SIDENOTE_MEETING_FOLDERS", serde_json::to_string(folders)?);
    } else {
        report(LEGACY_SCRIPT_NOTICE);
        command
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(script);
    }
    refresh(&mut command)?;
    Ok((command, filtered))
}
fn catch_up() -> io::Result<()> {
    let _activity = crate::updates::activity(crate::updates::ActivityKind::ListenerCatchUp)
        .at(Stage::CatchUpActivity)?;
    if crate::core::meeting_router::jobs::configured() {
        catch_up_routing_automatic(&crate::core::meetings_dir()).at(Stage::CatchUpRouting)?;
        crate::core::meeting_router::jobs::start_worker().at(Stage::CatchUpRouting)?;
    }
    pipeline(None)
}
fn continue_after_pipeline(result: io::Result<()>, report: impl FnOnce(&str)) {
    if let Err(error) = result {
        report(&format!("catch-up: {}", Stage::CatchUpEnqueue.error(error)));
    }
}
// Hex emits only the event type and an optional meeting ID.
const MAX_SSE_FRAME: u64 = 8192;

// A streaming HTTP body, with no TLS or proxy needed for the loopback API.
struct Body {
    stream: BufReader<TcpStream>,
    chunked: bool,
    remaining: usize,
    ended: bool,
    _watch: std::sync::mpsc::Sender<()>,
}
impl Read for Body {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() || self.ended {
            return Ok(0);
        }
        if !self.chunked {
            return self.stream.read(out);
        }
        if self.remaining == 0 {
            let mut line = String::new();
            let mut chunk_header = (&mut self.stream).take(MAX_SSE_FRAME);
            chunk_header.read_line(&mut line)?;
            let line = line.strip_suffix('\n').ok_or(io::ErrorKind::InvalidData)?;
            self.remaining = usize::from_str_radix(line.trim().split(';').next().unwrap_or(""), 16)
                .map_err(|_| io::ErrorKind::InvalidData)?;
            if self.remaining == 0 {
                self.ended = true;
                return Ok(0);
            }
        }
        let len = out.len().min(self.remaining);
        let n = self.stream.read(&mut out[..len])?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.remaining -= n;
        if self.remaining == 0 {
            let mut end = [0; 2];
            self.stream.read_exact(&mut end)?;
            if end != *b"\r\n" {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
        Ok(n)
    }
}
fn listen(
    corpus: &crate::core::corpus_watch::CorpusWatch,
    mut recover: impl FnMut(bool),
) -> Result<(), Problem> {
    let path = crate::core::meetings_dir()
        .parent()
        .ok_or(Problem::Value)?
        .join("local-api.json");
    let config: Discovery = serde_json::from_slice(&fs::read(path)?).map_err(|_| Problem::Value)?;
    // Reject header injection without ever including the credential in an error.
    if config.token.contains(['\r', '\n']) {
        return Err(Problem::Value);
    }
    listen_events(
        &config,
        Duration::from_secs(60),
        crate::updates::listener_stopping,
        crate::hex_engine::meeting_event,
        |id| {
            log(&format!("meeting finished {id}"));
            corpus.notify_finished(id);
            #[cfg(not(windows))]
            {
                let (state, meetings) = (crate::core::state_dir(), crate::core::meetings_dir());
                continue_after_pipeline(pipeline_with(&state, &meetings, Some(id), true), log);
            }
        },
        |connected| {
            if connected {
                recover(true);
                crate::hex_engine::meeting_event();
                corpus.notify_full();
            } else {
                recover(false);
            }
            continue_after_pipeline(catch_up(), log);
        },
    )
}

fn listen_events(
    config: &Discovery,
    timeout: Duration,
    stopping: fn() -> bool,
    wake: impl FnMut(),
    finished: impl FnMut(&str),
    mut recover: impl FnMut(bool),
) -> Result<(), Problem> {
    let body = match connect_events(config, "?events=lifecycle", timeout, stopping) {
        Err(Problem::Http(403 | 404) | Problem::UnsupportedEvents) => {
            connect_events(config, "", timeout, stopping)
        }
        result => result,
    };
    let result = match body {
        Ok(body) => {
            recover(true);
            read_sse(body, wake, finished)
        }
        Err(error @ Problem::Http(409)) => Err(error),
        Err(error) => return Err(error),
    };
    if !stopping() {
        recover(false);
    }
    result
}

fn connect_events(
    config: &Discovery,
    query: &str,
    timeout: Duration,
    stopping: fn() -> bool,
) -> Result<Body, Problem> {
    if stopping() {
        return Err(io::Error::from(io::ErrorKind::Interrupted).into());
    }
    let addr: SocketAddr = ([127, 0, 0, 1], config.port).into();
    let mut socket = TcpStream::connect_timeout(
        &addr,
        Duration::from_secs(if crate::service::active() { 2 } else { 60 }).min(timeout),
    )?;
    let (watch, stopped) = std::sync::mpsc::channel::<()>();
    if let Ok(control) = socket.try_clone() {
        std::thread::spawn(move || {
            while !stopping() {
                if matches!(
                    stopped.recv_timeout(Duration::from_millis(250)),
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
                ) {
                    return;
                }
            }
            let _ = control.shutdown(std::net::Shutdown::Both);
        });
    }
    socket.set_read_timeout(Some(timeout))?;
    socket.set_write_timeout(Some(timeout))?;
    write!(
        socket,
        "GET /meetings/events{query} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\nAccept: text/event-stream\r\nConnection: close\r\n\r\n",
        config.port, config.token
    )?;
    let mut stream = BufReader::new(socket);
    let mut headers = (&mut stream).take(8192);
    let mut header = String::new();
    headers.read_line(&mut header)?;
    let http_version = header.split_whitespace().next();
    if !header.ends_with('\n') || !matches!(http_version, Some("HTTP/1.0" | "HTTP/1.1")) {
        return Err(Problem::Value);
    }
    let status = header
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or(Problem::Value)?;
    if !(200..300).contains(&status) {
        let problem = if status == 400 && !query.is_empty() && invalid_events_query(&mut headers)? {
            Problem::UnsupportedEvents
        } else {
            Problem::Http(status)
        };
        // The watcher may still hold a clone when a fallback starts.
        let _ = stream.get_ref().shutdown(std::net::Shutdown::Both);
        return Err(problem);
    }
    let mut chunked = false;
    loop {
        header.clear();
        let n = headers.read_line(&mut header)?;
        if n == 0 {
            return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
        }
        if header == "\r\n" || header == "\n" {
            break;
        }
        if header
            .to_ascii_lowercase()
            .starts_with("transfer-encoding:")
            && header.to_ascii_lowercase().contains("chunked")
        {
            chunked = true;
        }
    }
    Ok(Body {
        stream,
        chunked,
        remaining: 0,
        ended: false,
        _watch: watch,
    })
}

fn invalid_events_query(stream: &mut impl BufRead) -> io::Result<bool> {
    let mut header = String::new();
    let mut length = None;
    while stream.read_line(&mut header)? != 0 {
        if header == "\r\n" {
            let mut body = [0; 26];
            return Ok(length == Some(true)
                && stream.read_exact(&mut body).is_ok()
                && body == *br#"{"code":"invalid-request"}"#);
        }
        let (name, value) = header.split_once(':').unwrap_or_default();
        match name.to_ascii_lowercase().as_str() {
            "" | "transfer-encoding" => return Ok(false),
            "content-length" if length.replace(value.trim() == "26").is_some() => return Ok(false),
            _ => {}
        }
        header.clear();
    }
    Ok(false)
}

fn read_sse(body: Body, mut wake: impl FnMut(), mut send: impl FnMut(&str)) -> Result<(), Problem> {
    let mut body = BufReader::new(body).take(MAX_SSE_FRAME + 1);
    let mut raw = Vec::new();
    let mut pending = Vec::new();
    loop {
        raw.clear();
        let size = body.read_until(b'\n', &mut raw)?;
        if body.limit() == 0 {
            return Err(Problem::Io(io::ErrorKind::InvalidData));
        }
        if size == 0 && pending.is_empty() {
            return Ok(());
        }
        let mut event_span = crate::core::idle_pass::Span::begin("sse_handling");
        event_span.bytes(raw.len());
        let line = raw
            .strip_suffix(b"\n")
            .ok_or_else(|| io::Error::from(io::ErrorKind::UnexpectedEof))?;
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if let Some(data) = line.strip_prefix(b"data:") {
            pending.extend_from_slice(data.strip_prefix(b" ").unwrap_or(data));
            pending.push(b'\n');
        }
        if !line.is_empty() {
            continue;
        }
        body.set_limit(MAX_SSE_FRAME + 1);
        if pending.is_empty() {
            continue;
        }
        let event: serde_json::Value =
            serde_json::from_slice(&pending).map_err(|_| Problem::Value)?;
        pending.clear();
        let kind = event["type"].as_str().ok_or(Problem::Value)?;
        wake();
        if kind == "meeting.finished"
            && let Some(id) = event["id"].as_str()
            && id.bytes().any(|c| c.is_ascii_digit())
            && id.bytes().all(|c| c.is_ascii_digit() || c == b'-')
        {
            send(id);
        }
    }
}

// Exit independently of catch-up and worker joins, within the updater's 8 s wait.
pub(crate) fn watch_update_stop() {
    let mut recorder = heartbeat::Recorder::start();
    std::thread::spawn(move || {
        loop {
            if let Some(source) = crate::updates::listener_stop_source() {
                recorder.stop(heartbeat::planned_stop(source));
                log(&format!("exit reason=stop source=watcher/{source}"));
                std::process::exit(0);
            }
            recorder.tick();
            std::thread::sleep(Duration::from_millis(250));
        }
    });
}

pub(crate) fn acquire_lock() -> io::Result<Option<crate::updates::ListenerLock>> {
    retry_lock(crate::updates::listener_lock, std::thread::sleep, 30)
}
fn retry_lock<T>(
    mut acquire: impl FnMut() -> io::Result<T>,
    mut wait: impl FnMut(Duration),
    retries: usize,
) -> io::Result<T> {
    for attempt in 0..=retries {
        match acquire() {
            Err(error)
                if cfg!(windows) && error.raw_os_error() == Some(32) && attempt < retries =>
            {
                wait(Duration::from_millis(100));
            }
            result => return result,
        }
    }
    unreachable!()
}
pub(crate) fn log_lock_exit(error: &io::Error) {
    // The repeating task can race a manual start; an existing listener is expected.
    if !(cfg!(windows) && error.raw_os_error() == Some(32)) {
        log(&format!("exit reason=lock-error kind={:?}", error.kind()));
    }
}

#[cfg(all(windows, feature = "desktop"))]
fn launch_meeting_overlay(ui_allowed: bool, launch: impl FnOnce()) {
    const SIDENOTE_RECORDING_OVERLAY: bool = false;
    if !SIDENOTE_RECORDING_OVERLAY {
        return;
    }
    if ui_allowed {
        launch();
    }
}

#[cfg(all(windows, feature = "desktop", test))]
pub(crate) fn overlay_startup_fixture() -> bool {
    std::env::var_os("SIDENOTE_TEST_OVERLAY_STARTUP").is_some()
}

fn listener_startup() -> (Option<crate::updates::ListenerLock>, bool) {
    let instance = match acquire_lock() {
        Ok(lock) => lock,
        Err(error) => {
            log_lock_exit(&error);
            std::process::exit(0);
        }
    };
    if let Some(source) = crate::updates::listener_stop_source() {
        log(&format!("exit reason=stop source=startup/{source}"));
        std::process::exit(0);
    }
    watch_update_stop();
    let isolated = std::env::args().any(|a| a == "--listener-isolated")
        && std::env::args().any(|a| a == "--data-dir");
    #[cfg(all(windows, feature = "desktop"))]
    launch_meeting_overlay(crate::service::ui_allowed(), || {
        crate::meeting_icon::start(isolated);
    });
    (instance, isolated)
}

fn start_listener_workers() {
    let _ = crate::core::meeting_router::jobs::start_worker();
    if let Err(error) = crate::core::notes::queue::start_worker() {
        log(&format!(
            "notes worker: {}",
            Stage::NotesWorkerSpawn.error(error)
        ));
    }
}

/// When to wake for the earliest notes or router retry. `last_pass` is the last
/// wake for a retry.
fn next_retry_instant(state: &std::path::Path, last_pass: Option<Instant>) -> Option<Instant> {
    let now_ms = chrono::Utc::now().timestamp_millis();
    let notes_due = crate::core::notes::queue::next_retry_at(state, now_ms);
    let router_due = crate::core::meeting_router::jobs::next_retry_at(state, now_ms);
    let earliest = [notes_due, router_due].into_iter().flatten().min()?;
    retry_wake(earliest, now_ms, Instant::now(), last_pass)
}

/// A due retry wakes at once. If it is still due after that pass (its worker is
/// busy or its input is not ready), it waits out `FALLBACK_POLL` so the loop
/// does not launch workers continuously.
fn retry_wake(
    due_ms: i64,
    now_ms: i64,
    now: Instant,
    last_pass: Option<Instant>,
) -> Option<Instant> {
    use crate::core::corpus_watch::FALLBACK_POLL;
    let delay_ms = u64::try_from(due_ms.saturating_sub(now_ms)).unwrap_or(0);
    if delay_ms > 0 {
        return now.checked_add(Duration::from_millis(delay_ms));
    }
    let spaced = last_pass.and_then(|last| last.checked_add(FALLBACK_POLL));
    Some(spaced.map_or(now, |at| at.max(now)))
}

fn run_full_listener_pass() {
    start_listener_workers();
    if crate::core::meeting_router::jobs::configured() {
        let _ = catch_up_routing_automatic(&crate::core::meetings_dir());
    }
    if let Err(error) = pipeline(None) {
        log(&format!(
            "catch-up: {}",
            Stage::CatchUpMeetings.error(error)
        ));
    }
}

const RECONNECT_AFTER: Duration = Duration::from_secs(30);
struct ReconnectLog<L> {
    last: Option<String>,
    log: L,
}
impl<L: FnMut(&str)> ReconnectLog<L> {
    fn connected(&mut self) {
        let recovered = self.last.take().is_some();
        (self.log)(if recovered {
            "hex connection recovered"
        } else {
            "connected"
        });
    }
    fn problem(&mut self, problem: String) {
        if self.last.as_deref() != Some(problem.as_str()) {
            (self.log)(&format!("{problem}; retrying every 30 s"));
            self.last = Some(problem);
        }
    }
}
fn reconnect_loop<L>(
    mut attempt: impl FnMut(&mut ReconnectLog<L>) -> Result<(), Problem>,
    mut wait: impl FnMut(Duration),
    mut running: impl FnMut() -> bool,
    log: L,
) where
    L: FnMut(&str),
{
    let mut recovery = ReconnectLog { last: None, log };
    while running() {
        let result = attempt(&mut recovery);
        let problem = match result {
            Ok(()) => "stream ended".into(),
            Err(error) => error.message(),
        };
        recovery.problem(problem);
        wait(RECONNECT_AFTER);
    }
}

pub fn run() -> ! {
    let (_instance, isolated) = listener_startup();
    if isolated {
        loop {
            if let Some(source) = crate::updates::listener_stop_source() {
                log(&format!("exit reason=stop source=isolated/{source}"));
                std::process::exit(0);
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }
    status::start();
    let state = crate::core::state_dir();
    let meetings = crate::core::meetings_dir();
    let corpus = crate::core::corpus_watch::CorpusWatch::start(state.clone(), meetings.clone());
    let _watcher = crate::core::meeting_watch::start_with_watch(log, corpus.clone());
    let subscription = corpus.subscribe();
    if let Err(error) = catch_up() {
        log(&format!(
            "startup catch-up: {}",
            Stage::CatchUpRouting.error(error)
        ));
    }
    start_listener_workers();
    std::thread::spawn(move || {
        use crate::core::corpus_watch::{DEBOUNCE_MAX, DEBOUNCE_QUIET, FALLBACK_POLL, WaitResult};
        let mut last_retry_pass = None;
        loop {
            let next_due = next_retry_instant(&state, last_retry_pass);
            match subscription.wait_next(
                DEBOUNCE_QUIET,
                DEBOUNCE_MAX,
                next_due,
                FALLBACK_POLL,
                crate::updates::listener_stopping,
            ) {
                WaitResult::Stopped => return,
                WaitResult::Finished(_) => {}
                WaitResult::TimerDue => {
                    last_retry_pass = Some(Instant::now());
                    let pass = crate::core::idle_pass::Span::begin("listener_pass");
                    start_listener_workers();
                    drop(pass);
                }
                WaitResult::FallbackPoll => {
                    let pass = crate::core::idle_pass::Span::begin("listener_pass");
                    run_full_listener_pass();
                    if next_due.is_some_and(|due| Instant::now() >= due) {
                        start_listener_workers();
                    }
                    drop(pass);
                }
                WaitResult::Change(pending) => {
                    let pass = crate::core::idle_pass::Span::begin("listener_pass");
                    if pending.full {
                        run_full_listener_pass();
                    } else if !pending.meetings.is_empty() {
                        start_listener_workers();
                        if crate::core::meeting_router::jobs::configured() {
                            let _ =
                                catch_up_routing_ids(&state, &meetings, &pending.meetings, |id| {
                                    crate::core::meeting_router::jobs::enqueue_automatic(id)
                                        .map_err(io::Error::other)
                                });
                        }
                        if let Err(error) = pipeline_ids(&pending.meetings) {
                            log(&format!(
                                "catch-up: {}",
                                Stage::CatchUpMeetings.error(error)
                            ));
                        }
                    } else if pending.queues {
                        start_listener_workers();
                    }
                    if next_due.is_some_and(|due| Instant::now() >= due) {
                        start_listener_workers();
                    }
                    drop(pass);
                }
            }
        }
    });
    reconnect_loop(
        |recovery| {
            listen(&corpus, |connected| {
                if connected {
                    recovery.connected();
                }
            })
        },
        std::thread::sleep,
        || true,
        log_process,
    );
    unreachable!()
}

#[cfg(not(windows))]
fn script_command(
    _script: &std::path::Path,
    _folders: &[PathBuf],
    _report: impl FnOnce(&str),
) -> io::Result<(Command, bool)> {
    Err(crate::platform::unavailable())
}

pub(crate) struct Background {
    corpus: Arc<crate::core::corpus_watch::CorpusWatch>,
    handles: Vec<std::thread::JoinHandle<()>>,
}
impl Drop for Background {
    fn drop(&mut self) {
        self.corpus.wake_subscribers();
        for handle in self.handles.drain(..) {
            let _ = handle.join();
        }
    }
}
pub(crate) fn service_background() -> Background {
    let status = status::start();
    let corpus = crate::core::corpus_watch::CorpusWatch::start(
        crate::core::state_dir(),
        crate::core::meetings_dir(),
    );
    let watcher = crate::core::meeting_watch::start_with_watch(log, corpus.clone());
    let events_corpus = corpus.clone();
    let events = std::thread::spawn(move || {
        reconnect_loop(
            |recovery| {
                listen(&events_corpus, |connected| {
                    if connected {
                        recovery.connected();
                    }
                })
            },
            crate::service::pause,
            || !crate::service::stopping(),
            log_process,
        );
    });
    Background {
        corpus,
        handles: vec![events, watcher, status],
    }
}

#[cfg(test)]
mod lifecycle_tests;
#[cfg(test)]
mod pipeline_tests {
    use super::*;
    fn isolate(test: impl FnOnce(&std::path::Path)) {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let previous = crate::core::set_test_scoped_paths((
            Some(root.to_owned()),
            Some(root.join("meetings")),
            None,
        ));
        test(root);
        crate::core::restore_test_scoped_paths(previous);
    }

    fn configure_script(root: &std::path::Path) {
        let config = serde_json::json!({
            "version": 1,
            "features": {},
            "notes": crate::core::notes::NotesSettings {
                engine: "scripts".into(),
                script: Some(root.join("notes.ps1")),
                ..Default::default()
            }
        });
        fs::write(
            root.join("config.json"),
            serde_json::to_vec(&config).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn ordinary_script_skips_short_meeting_and_leaves_it_ended() {
        use crate::core::{meeting_parts, recording_guard};
        isolate(|root| {
            configure_script(root);
            fs::write(root.join("notes.ps1"), "param([string[]]$MeetingFolders)").unwrap();
            let hex = root.join("meetings");
            let part = hex.join("100-1");
            fs::create_dir_all(&part).unwrap();
            fs::write(
                part.join("manifest.json"),
                r#"{"status":"complete","created_at_ms":100,"duration_ms":10000}"#,
            )
            .unwrap();
            fs::write(part.join("transcript.ndjson"), r#"{"start_ms":0,"end_ms":1000,"text":"Synthetic transcript","source":"microphone"}"#).unwrap();
            let mut meeting = meeting_parts::Meeting::pending(root, 100).unwrap();
            meeting.resume(root, "100-1", 100).unwrap();
            meeting.pause(root).unwrap();
            meeting.prepare_notes(root, &hex).unwrap();
            let id = &meeting.id;
            assert_eq!(
                recording_guard::eligibility(root, &meeting_parts::inputs(root), id).unwrap(),
                recording_guard::Eligibility::Short
            );
            assert!(matches!(generate_meeting(id, None), Ok(None)));
            assert_eq!(
                meeting_parts::read(root, id).unwrap().unwrap().phase,
                meeting_parts::Phase::Ended
            );
            assert!(!recording_guard::is_kept(root, id));
        });
    }

    #[test]
    fn started_script_stays_accepted_when_keep_fails() {
        isolate(|root| {
            let id = "1793946600000-2";
            fs::create_dir_all(root.join("local")).unwrap();
            fs::write(root.join("local/recording-guard"), b"blocked").unwrap();
            let mut started = false;
            dispatch_script(
                root,
                Some(id),
                Pipeline::Generate { short: true },
                false,
                || {
                    started = true;
                    Ok(())
                },
            )
            .unwrap();
            assert!(started);
            assert!(!crate::core::recording_guard::is_kept(root, id));
        });
    }

    #[test]
    fn short_script_keeps_only_after_dispatch() {
        isolate(|root| {
            let id = "1793946600000-2";
            let mode = Pipeline::Generate { short: true };
            assert!(
                dispatch_script(root, Some(id), mode, true, || panic!("empty dispatch")).is_err()
            );
            assert!(!crate::core::recording_guard::is_kept(root, id));
            let fail = || Command::new(root.join("missing-script")).status().map(drop);
            assert!(dispatch_script(root, Some(id), mode, false, fail).is_err());
            assert!(!crate::core::recording_guard::is_kept(root, id));
            dispatch_script(root, Some(id), mode, false, || Ok(())).unwrap();
            assert!(crate::core::recording_guard::is_kept(root, id));
            assert!(dispatch_script(root, Some(id), mode, false, fail).is_err());
            assert!(crate::core::recording_guard::is_kept(root, id));
        });
    }

    #[test]
    fn missing_script_refuses_short_override_without_keeping_recording() {
        isolate(|root| {
            let id = "1793946600000-2";
            configure_script(root);
            let result = generate_short_meeting(id);
            assert_eq!(
                result.err().unwrap().to_string(),
                "Notes script was not dispatched"
            );
            assert!(!crate::core::recording_guard::is_kept(root, id));
        });
    }
    #[cfg(all(windows, feature = "desktop"))]
    #[test]
    fn saved_enabled_meeting_overlay_does_not_launch() {
        if !overlay_startup_fixture() {
            let app_data = tempfile::tempdir().unwrap();
            let child = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "listener::pipeline_tests::saved_enabled_meeting_overlay_does_not_launch",
                ])
                .env("SIDENOTE_TEST_OVERLAY_STARTUP", "1")
                .env("LOCALAPPDATA", app_data.path())
                .output()
                .unwrap();
            let output = String::from_utf8_lossy(&child.stdout);
            assert!(
                child.status.success() && output.contains("1 passed"),
                "{output}"
            );
            return;
        }
        let state = crate::core::state_dir();
        assert!(state.starts_with(crate::test_home()));
        fs::create_dir_all(&state).unwrap();
        let path = state.join("config.json");
        let config = br#"{"version":1,"features":{},"meeting_icon_enabled":true,"floating_pill_in_captures":true}"#;
        fs::write(&path, config).unwrap();
        assert_eq!(
            crate::core::Config::meeting_icon_settings(&state),
            (true, true)
        );
        assert!(crate::service::ui_allowed());
        let _startup = listener_startup();
        assert!(state.join("local/recorder-heartbeat.json").is_file());
        assert_eq!(
            crate::core::Config::meeting_icon_settings(&state),
            (true, true)
        );
        assert_eq!(fs::read(&path).unwrap(), config);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn discovery_does_not_open_inputs_before_the_queue_captures_them() {
        use std::os::{
            fd::{AsRawFd, FromRawFd, OwnedFd},
            unix::{ffi::OsStrExt, fs::symlink},
        };
        for ancestor in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let meetings = root.path().join("meetings");
            let folder = meetings.join("123-4");
            fs::create_dir_all(&folder).unwrap();
            fs::write(
                folder.join("manifest.json"),
                br#"{"status":"complete","duration_ms":30000}"#,
            )
            .unwrap();
            fs::write(
                folder.join("transcript.ndjson"),
                serde_json::json!({"text":vec!["synthetic";25].join(" ")}).to_string(),
            )
            .unwrap();
            let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
            assert!(fd >= 0);
            let watch = unsafe { OwnedFd::from_raw_fd(fd) };
            let name = std::ffi::CString::new(folder.as_os_str().as_bytes()).unwrap();
            assert!(unsafe { libc::inotify_add_watch(fd, name.as_ptr(), libc::IN_OPEN) } >= 0);
            catch_up_routing(&meetings, |id| {
                let mut events = [0u8; 4096];
                assert_eq!(
                    unsafe {
                        libc::read(watch.as_raw_fd(), events.as_mut_ptr().cast(), events.len())
                    },
                    -1,
                    "discovery opened unpinned inputs before queue capture"
                );
                assert_eq!(io::Error::last_os_error().kind(), io::ErrorKind::WouldBlock);
                if ancestor {
                    fs::rename(&meetings, root.path().join("saved")).unwrap();
                    symlink(root.path().join("saved"), &meetings).unwrap();
                } else {
                    fs::rename(folder.join("transcript.ndjson"), folder.join("saved")).unwrap();
                    symlink(folder.join("saved"), folder.join("transcript.ndjson")).unwrap();
                }
                assert!(
                    crate::core::meeting_router::inputs::Snapshot::capture(&meetings.join(id))
                        .is_err()
                );
                Ok(())
            })
            .unwrap();
        }
    }
    #[cfg(target_os = "linux")]
    fn idle_fixture(root: &std::path::Path, count: usize) -> (PathBuf, PathBuf) {
        let state = root.join("state");
        let meetings = root.join("meetings");
        fs::create_dir_all(&state).unwrap();
        for n in 0..count {
            let folder = meetings.join(format!("1700000000000-{n}"));
            fs::create_dir_all(&folder).unwrap();
            fs::write(
                folder.join("manifest.json"),
                br#"{"status":"complete","duration_ms":30000}"#,
            )
            .unwrap();
            fs::write(
                folder.join("transcript.ndjson"),
                serde_json::json!({"text":vec!["word";30].join(" ")}).to_string(),
            )
            .unwrap();
        }
        (state, meetings)
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn catch_up_routing_skips_a_meeting_with_a_pending_claim() {
        let root = tempfile::tempdir().unwrap();
        let (state, meetings) = idle_fixture(root.path(), 0);
        crate::core::meeting_parts::Meeting::pending(&state, 200).unwrap();
        let folder = meetings.join("200-2");
        fs::create_dir_all(&folder).unwrap();
        fs::write(
            folder.join("manifest.json"),
            br#"{"status":"complete","duration_ms":30000,"created_at_ms":200}"#,
        )
        .unwrap();
        fs::write(
            folder.join("transcript.ndjson"),
            serde_json::json!({"text":vec!["word";30].join(" ")}).to_string(),
        )
        .unwrap();
        let mut queued = Vec::new();
        catch_up_routing_in(&state, &meetings, |id| {
            queued.push(id.to_owned());
            Ok(())
        })
        .unwrap();
        assert!(
            queued.is_empty(),
            "a meeting with a pending claim was auto-routed: {queued:?}"
        );
    }

    #[test]
    fn legacy_notes_catch_up_skips_a_completion_deferred_by_a_pending_hold() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path();
        let meetings = state.join("hex");
        crate::core::meeting_parts::Meeting::pending(state, 200).unwrap();
        for (id, status) in [("200-2", "complete"), ("210-3", "recording")] {
            let folder = meetings.join(id);
            fs::create_dir_all(&folder).unwrap();
            fs::write(
                folder.join("manifest.json"),
                serde_json::json!({"status":status,"created_at_ms":id.split('-').next().unwrap().parse::<i64>().unwrap(),"duration_ms":30000})
                    .to_string(),
            )
            .unwrap();
        }
        let folders = legacy_script_folders(state, &meetings, None).unwrap();
        assert!(folders.is_empty(), "{folders:?}");
    }

    #[cfg(windows)]
    fn script_command(
        script: &std::path::Path,
        folders: &[PathBuf],
        report: impl FnOnce(&str),
    ) -> io::Result<(Command, bool)> {
        super::script_command_with_environment(script, folders, report, |command| {
            notes_environment::apply(
                command,
                |_| Ok(Some("synthetic environment value".into())),
                |_| None,
                |_| panic!("nothing missing"),
            )
        })
    }
    #[cfg(windows)]
    #[test]
    fn notes_script_runs_without_the_inherited_module_path() {
        let root = tempfile::tempdir().unwrap();
        let script = root.path().join("notes.ps1");
        fs::write(&script, "param()\n").unwrap();
        let (command, _) = script_command(&script, &[], |_| {}).unwrap();
        assert!(command.get_envs().any(|(key, value)| {
            key == std::ffi::OsStr::new("PSModulePath") && value.is_none()
        }));
    }
    #[cfg(windows)]
    #[test]
    fn listener_retries_contention_and_acquires_after_the_probe_releases() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("listener.lock");
        let open = || {
            fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .share_mode(0)
                .open(&path)
        };
        let mut probe = Some(open().unwrap());
        let mut waits = 0;
        let listener = retry_lock(
            open,
            |_| {
                waits += 1;
                drop(probe.take());
            },
            30,
        )
        .unwrap();
        assert_eq!(waits, 1);
        assert_eq!(open().unwrap_err().raw_os_error(), Some(32));
        drop(listener);
        assert!(open().is_ok());
    }
    #[cfg(windows)]
    #[test]
    fn lock_retry_is_bounded_and_does_not_retry_other_errors() {
        for code in [32, 5, 112] {
            let mut waits = 0;
            let error = retry_lock::<()>(
                || Err(io::Error::from_raw_os_error(code)),
                |_| waits += 1,
                30,
            )
            .unwrap_err();
            assert_eq!(error.raw_os_error(), Some(code));
            assert_eq!(waits, if code == 32 { 30 } else { 0 });
        }
    }
    #[test]
    fn script_execution_failures_keep_only_stage_and_error_kind() {
        #[cfg(unix)]
        use std::os::unix::process::ExitStatusExt;
        #[cfg(windows)]
        use std::os::windows::process::ExitStatusExt;
        for kind in [io::ErrorKind::PermissionDenied, io::ErrorKind::TimedOut] {
            let error =
                script_result(Err(io::Error::new(kind, "synthetic private detail"))).unwrap_err();
            assert_eq!(
                error.to_string(),
                format!("CATCH_UP_SCRIPT_COMMAND ({kind:?})")
            );
        }
        let error = script_result(Ok(std::process::ExitStatus::from_raw(1))).unwrap_err();
        assert_eq!(error.to_string(), "CATCH_UP_SCRIPT_COMMAND (Other)");
        assert!(script_result(Ok(std::process::ExitStatus::from_raw(0))).is_ok());
    }

    #[test]
    fn discovery_defers_to_the_pinned_queue_gate_and_scripts_share_it() {
        let root = std::env::temp_dir().join(format!(
            "rec-guard-listener-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        let meetings = root.join("meetings");
        for (id, duration) in [("1793946600000-1", 29999), ("1793946600000-2", 30000)] {
            let folder = meetings.join(id);
            fs::create_dir_all(&folder).unwrap();
            fs::write(
                folder.join("manifest.json"),
                serde_json::json!({"status":"complete","duration_ms":duration}).to_string(),
            )
            .unwrap();
            fs::write(
                folder.join("transcript.ndjson"),
                serde_json::json!({"text":vec!["synthetic";25].join(" ")}).to_string(),
            )
            .unwrap();
        }
        assert_eq!(
            script_folders(
                &root,
                &meetings,
                Some("1793946600000-1"),
                Pipeline::Generate { short: true }
            )
            .unwrap(),
            [meetings.join("1793946600000-1")]
        );
        let mut queued = Vec::new();
        catch_up_routing(&meetings, |id| {
            if crate::core::recording_guard::eligibility(&root, &meetings, id)?
                == crate::core::recording_guard::Eligibility::Eligible
            {
                queued.push(id.to_owned());
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(queued, ["1793946600000-2"]);
        let folders = script_folders(&root, &meetings, None, Pipeline::Automatic).unwrap();
        assert_eq!(folders, [meetings.join("1793946600000-2")]);
        assert!(
            script_folders(&root, &meetings, Some("1793946600000-1"), Pipeline::Normal)
                .unwrap()
                .is_empty()
        );
    }
    #[test]
    fn script_folders_skip_classification_for_summarised_folders() {
        let root = std::env::temp_dir().join(format!(
            "rec-guard-summary-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        let meetings = root.join("meetings");
        let folder = meetings.join("1793946600000-2");
        fs::create_dir_all(&folder).unwrap();
        fs::write(
            folder.join("manifest.json"),
            br#"{"status":"complete","duration_ms":1000}"#,
        )
        .unwrap();
        fs::write(
            folder.join("transcript.ndjson"),
            b"{\"text\":\"one two\"}\n",
        )
        .unwrap();
        fs::write(folder.join("english-summary.json"), b"{}").unwrap();
        assert!(
            script_folders(&root, &meetings, None, Pipeline::Automatic)
                .unwrap()
                .is_empty()
        );
        assert!(
            !root
                .join("local/recording-guard/1793946600000-2.json")
                .exists()
        );
    }
    fn script_fixture() -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "rec-guard-script-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        fs::create_dir_all(&root).unwrap();
        root
    }
    #[test]
    #[cfg(windows)]
    fn legacy_no_param_script_runs_without_arguments_or_folder_environment_and_logs_once() {
        let root = script_fixture();
        let script = root.join("notes.ps1");
        let output = root.join("legacy.json");
        let logfile = root.join("listener.log");
        fs::write(&script, "@{arguments=@($args); parameters=@($PSBoundParameters.Keys); folders=$env:SIDENOTE_MEETING_FOLDERS} | ConvertTo-Json | Set-Content -LiteralPath $env:REC_GUARD_OUTPUT").unwrap();
        let (mut command, filtered) =
            script_command(&script, &[root.join("1793946600000-2")], |message| {
                log_at(&logfile, message)
            })
            .unwrap();
        assert!(!filtered);
        // Eight synthetic settings plus the removed PSModulePath.
        assert_eq!(command.get_envs().count(), 9);
        assert!(command.get_envs().all(|(key, value)| {
            if key == std::ffi::OsStr::new("PSModulePath") {
                value.is_none()
            } else {
                value == Some(std::ffi::OsStr::new("synthetic environment value"))
            }
        }));
        assert_eq!(
            command
                .get_args()
                .map(|v| v.to_string_lossy().into_owned())
                .collect::<Vec<_>>(),
            vec![
                "-NoProfile".to_owned(),
                "-ExecutionPolicy".into(),
                "Bypass".into(),
                "-File".into(),
                script.to_string_lossy().into_owned()
            ]
        );
        let result = command.env("REC_GUARD_OUTPUT", &output).output().unwrap();
        assert!(result.status.success());
        let actual: serde_json::Value = serde_json::from_slice(&fs::read(output).unwrap()).unwrap();
        assert_eq!(actual["arguments"], serde_json::json!([]));
        assert_eq!(actual["parameters"], serde_json::json!([]));
        assert_eq!(
            actual["folders"].as_str(),
            std::env::var("SIDENOTE_MEETING_FOLDERS").ok().as_deref()
        );
        let log = fs::read_to_string(logfile).unwrap();
        assert_eq!(log.lines().count(), 1);
        assert!(log.contains(LEGACY_SCRIPT_NOTICE));
    }
    #[test]
    #[cfg(windows)]
    fn param_script_receives_only_eligible_folders() {
        let root = script_fixture();
        let meetings = root.join("meetings");
        let script = root.join("notes.ps1");
        let output = root.join("folders.json");
        for (id, duration) in [("1793946600000-1", 29999), ("1793946600000-2", 30000)] {
            let folder = meetings.join(id);
            fs::create_dir_all(&folder).unwrap();
            fs::write(
                folder.join("manifest.json"),
                serde_json::json!({"status":"complete","duration_ms":duration}).to_string(),
            )
            .unwrap();
            fs::write(
                folder.join("transcript.ndjson"),
                serde_json::json!({"text":vec!["synthetic";25].join(" ")}).to_string(),
            )
            .unwrap();
        }
        fs::write(&script, "param([string[]]$MeetingFolders)\nConvertTo-Json -InputObject @($MeetingFolders) | Set-Content -LiteralPath $env:REC_GUARD_OUTPUT").unwrap();
        let folders = script_folders(&root, &meetings, None, Pipeline::Automatic).unwrap();
        let (mut command, filtered) = script_command(&script, &folders, |_| {
            panic!("parameter script must not log a legacy notice")
        })
        .unwrap();
        assert!(filtered);
        assert!(
            command
                .env("REC_GUARD_OUTPUT", &output)
                .output()
                .unwrap()
                .status
                .success()
        );
        let actual: Vec<PathBuf> = serde_json::from_slice(&fs::read(output).unwrap()).unwrap();
        assert_eq!(actual, [meetings.join("1793946600000-2")]);
        assert_eq!(
            legacy_script_folders(&root, &meetings, None).unwrap().len(),
            2
        );
    }
    #[test]
    #[cfg(windows)]
    fn param_script_keeps_mixed_separator_paths_by_meeting_id() {
        let root = script_fixture();
        let meetings = root.join("hex/meetings");
        let id = "1793946600000-2";
        for name in [id, "1793946600000-3"] {
            fs::create_dir_all(meetings.join(name)).unwrap();
        }
        let mixed = PathBuf::from(format!(r"{}\hex/meetings\{id}", root.display()));
        assert!(mixed.to_string_lossy().contains(r"hex/meetings\"));
        let script = root.join("leaf-filter.ps1");
        let output = root.join("kept.json");
        fs::write(&script, r#"param([string[]]$MeetingFolders)
$allowed = if ($PSBoundParameters.ContainsKey('MeetingFolders')) { @($MeetingFolders | ForEach-Object { Split-Path -Leaf $_ }) }
if ((Get-ExecutionPolicy -Scope Process) -ne 'Bypass') { throw 'Expected the dev16 execution policy' }
$kept = @(foreach ($dir in Get-ChildItem -LiteralPath $env:REC_GUARD_MEETINGS -Directory) {
    if ($null -ne $allowed -and $dir.Name -notin $allowed) { continue }
    $dir.Name
})
ConvertTo-Json -InputObject $kept | Set-Content -LiteralPath $env:REC_GUARD_OUTPUT
"#).unwrap();
        let (mut command, filtered) = script_command(&script, &[mixed], |_| {
            panic!("parameter script must not use the legacy fallback")
        })
        .unwrap();
        assert!(filtered);
        let result = command
            .env("REC_GUARD_MEETINGS", &meetings)
            .env("REC_GUARD_OUTPUT", &output)
            .output()
            .unwrap();
        assert!(result.status.success());
        let kept: Vec<String> = serde_json::from_slice(&fs::read(output).unwrap()).unwrap();
        assert_eq!(kept, [id]);
    }
    #[test]
    fn busy_script_retries_without_changing_markers() {
        #[cfg(unix)]
        use std::os::unix::process::ExitStatusExt;
        #[cfg(windows)]
        use std::os::windows::process::ExitStatusExt;

        isolate(|root| {
            let marker = root.join("notes-failed");
            for (code, attempts, expected) in [
                (75, 3, Some("previous")),
                (0, 2, None),
                (1, 2, Some("failed")),
            ] {
                fs::write(&marker, "previous").unwrap();
                let mut runs = 0;
                let mut pauses = 0;
                let mut finished = false;
                wait_for_script(
                    &[root.to_owned()],
                    || {
                        runs += 1;
                        let exit: i32 = if runs == 1 { 75 } else { code };
                        #[cfg(unix)]
                        let raw = exit << 8;
                        #[cfg(windows)]
                        let raw = exit as u32;
                        Some(((), Ok(std::process::ExitStatus::from_raw(raw))))
                    },
                    || {
                        assert_eq!(fs::read_to_string(&marker).unwrap(), "previous");
                        pauses += 1;
                        true
                    },
                    || finished = true,
                );
                assert_eq!(runs, attempts);
                assert_eq!(pauses, attempts - 1);
                assert_eq!(finished, code != 75);
                assert_eq!(fs::read_to_string(&marker).ok().as_deref(), expected);
            }
        });
    }

    #[test]
    fn script_failure_markers_match_dev16() {
        let root = script_fixture();
        let folders = [root.clone()];
        script_markers(&folders, false);
        assert_eq!(fs::read(root.join("notes-failed")).unwrap(), b"failed");
        script_markers(&folders, true);
        assert!(!root.join("notes-failed").exists());
    }
    #[test]
    fn enqueue_failure_is_reported_without_ending_event_handling() {
        let mut messages = Vec::new();
        for result in [Err(io::Error::other("private failure")), Ok(())] {
            continue_after_pipeline(result, |message| messages.push(message.to_owned()));
        }
        assert_eq!(messages, ["catch-up: CATCH_UP_ENQUEUE (Other)"]);
    }
    #[test]
    fn a_due_retry_wakes_at_once_then_at_most_every_fallback_poll() {
        use crate::core::corpus_watch::FALLBACK_POLL;
        let now = Instant::now();
        assert_eq!(retry_wake(1_000, 1_000, now, None), Some(now));
        assert_eq!(retry_wake(400, 1_000, now, None), Some(now));
        assert_eq!(
            retry_wake(1_000, 1_000, now, Some(now)),
            Some(now + FALLBACK_POLL)
        );
        let later = now + FALLBACK_POLL * 2;
        assert_eq!(retry_wake(1_000, 1_000, later, Some(now)), Some(later));
        assert_eq!(
            retry_wake(1_250, 1_000, now, Some(now)),
            Some(now + Duration::from_millis(250)),
            "a future retry keeps its own deadline"
        );
    }
    #[test]
    fn notes_next_retry_at_reports_due_backoffs_as_due_now() {
        let root = tempfile::tempdir().unwrap();
        let jobs_dir = root.path().join("local/notes-jobs");
        fs::create_dir_all(&jobs_dir).unwrap();
        let now_ms = 1_000_000i64;
        fs::write(
            jobs_dir.join("100-1.json"),
            serde_json::json!({
                "stage": "pipeline",
                "state": "done",
                "attempts": 1,
                "next_try_at": null,
                "helper": null,
                "model": "",
                "instructions": "default",
                "updated_at": now_ms,
                "message": "done",
                "request": null
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            jobs_dir.join("100-2.json"),
            serde_json::json!({
                "stage": "pipeline",
                "state": "queued",
                "attempts": 0,
                "next_try_at": null,
                "helper": null,
                "model": "",
                "instructions": "default",
                "updated_at": now_ms,
                "message": "queued",
                "request": null
            })
            .to_string(),
        )
        .unwrap();
        assert_eq!(
            crate::core::notes::queue::next_retry_at(root.path(), now_ms),
            None
        );
        fs::write(
            jobs_dir.join("100-3.json"),
            serde_json::json!({
                "stage": "pipeline",
                "state": "backend_error",
                "error": "busy",
                "next_try_ms": now_ms + 45_000,
                "attempts": 1,
                "next_try_at": now_ms + 45_000,
                "helper": null,
                "model": "",
                "instructions": "default",
                "updated_at": now_ms,
                "message": "retrying",
                "request": null
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            jobs_dir.join("100-4.json"),
            serde_json::json!({
                "stage": "pipeline",
                "state": "backend_error",
                "error": "busy",
                "next_try_ms": now_ms + 15_000,
                "attempts": 1,
                "next_try_at": now_ms + 15_000,
                "helper": null,
                "model": "",
                "instructions": "default",
                "updated_at": now_ms,
                "message": "retrying",
                "request": null
            })
            .to_string(),
        )
        .unwrap();
        assert_eq!(
            crate::core::notes::queue::next_retry_at(root.path(), now_ms),
            Some(now_ms + 15_000)
        );
        assert_eq!(
            crate::core::notes::queue::next_retry_at(root.path(), now_ms + 50_000),
            Some(now_ms + 50_000)
        );
    }
}

#[cfg(all(test, target_os = "linux"))]
mod linux_script_tests {
    #[test]
    fn legacy_powershell_is_explicitly_unavailable() {
        let result =
            super::script_command(std::path::Path::new("/synthetic/notes.ps1"), &[], |_| {});
        assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::Unsupported);
    }
}
