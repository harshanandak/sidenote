//! Audio-session and process listing for per-app capture and call apps, read
//! from Windows. Working out which app owns a session is platform-free.
//!
//! Adapted from Hex `src/microphone_activity/windows.rs` (MIT); see ADR 0011.
//! Only metadata is read; no audio is captured here.

#[cfg(windows)]
use windows::Win32::Media::Audio::{
    AudioSessionStateActive, DEVICE_STATE_ACTIVE, EDataFlow, IAudioSessionControl2,
    IAudioSessionManager2, IMMDeviceEnumerator, MMDeviceEnumerator, eCapture, eRender,
};
#[cfg(windows)]
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
#[cfg(windows)]
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
#[cfg(windows)]
use windows::core::Interface;

#[cfg(windows)]
use super::app_scope::app_id;
#[cfg(windows)]
use super::audio_source::SourceEntry;

/// Which way an audio session's sound goes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Flow {
    /// From a microphone into an app.
    Microphone,
    /// From an app to an output device.
    Playback,
}

/// What a platform reads to say which apps use audio.
pub trait AudioSessions {
    /// The pids with an active session in `flow` on any device. Fails unless
    /// every one of them could be read.
    fn active_pids(&self, flow: Flow) -> Result<Vec<u32>, String>;
    /// Every running process. Fails when the list is incomplete.
    fn processes(&self) -> Result<Vec<RunningProcess>, String>;
    /// When `pid` started, or `None` when that cannot be read.
    fn started(&self, pid: u32) -> Option<u64>;
    /// What tells `pid`'s program from others with its file name, or `None`
    /// when that cannot be read.
    fn app_id(&self, pid: u32) -> Option<String>;
    /// This process, which is never the app.
    fn own_pid(&self) -> u32 {
        std::process::id()
    }
}

/// The audio sessions Windows reports now.
#[cfg(windows)]
pub struct WindowsSessions;

#[cfg(windows)]
impl AudioSessions for WindowsSessions {
    fn active_pids(&self, flow: Flow) -> Result<Vec<u32>, String> {
        session_pids(match flow {
            Flow::Microphone => eCapture,
            Flow::Playback => eRender,
        })
    }

    fn processes(&self) -> Result<Vec<RunningProcess>, String> {
        match process_snapshot() {
            Some((processes, true)) => Ok(processes),
            _ => Err("could not list every running process".into()),
        }
    }

    fn started(&self, pid: u32) -> Option<u64> {
        process_started(pid)
    }

    fn app_id(&self, pid: u32) -> Option<String> {
        process_path(pid).map(|path| app_id(&path))
    }
}

/// The pids with an active (`AudioSessionStateActive`) session on any active
/// render endpoint. Fails when any of them cannot be read: a missing one could
/// be another app playing inside the chosen app's tree.
#[cfg(windows)]
pub(super) fn active_session_pids() -> Result<Vec<u32>, String> {
    session_pids(eRender)
}

/// The pids with an active session on any active endpoint of `flow`.
#[cfg(windows)]
fn session_pids(flow: EDataFlow) -> Result<Vec<u32>, String> {
    struct ComGuard(bool);
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: Balances the successful CoInitializeEx below on this thread after every COM interface has dropped.
                unsafe {
                    CoUninitialize();
                }
            }
        }
    }
    let unread = |error| format!("could not read the audio sessions: {error}");
    // SAFETY: Joins this thread to the multithreaded apartment. RPC_E_CHANGED_MODE is an error and leaves the caller's existing apartment untouched.
    let _com = ComGuard(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok());
    // SAFETY: Plain COM calls on interfaces this function owns.
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(|error| {
                format!("could not create the audio endpoint enumerator: {error}")
            })?;
        let devices = enumerator
            .EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)
            .map_err(|error| format!("could not list audio endpoints: {error}"))?;
        let count = devices
            .GetCount()
            .map_err(|error| format!("could not count audio endpoints: {error}"))?;
        let mut pids = Vec::new();
        for index in 0..count {
            let sessions = devices
                .Item(index)
                .and_then(|device| device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None))
                .and_then(|manager| manager.GetSessionEnumerator())
                .map_err(unread)?;
            for session in 0..sessions.GetCount().map_err(unread)? {
                let control = sessions.GetSession(session).map_err(unread)?;
                if control.GetState().map_err(unread)? != AudioSessionStateActive {
                    continue;
                }
                let pid = control
                    .cast::<IAudioSessionControl2>()
                    .and_then(|control| control.GetProcessId())
                    .map_err(unread)?;
                if pid != 0 {
                    pids.push(pid);
                }
            }
        }
        Ok(pids)
    }
}

/// One running process: pid, parent pid, executable file name lowercased,
/// and when it started in Windows FILETIME ticks (`None` until attribution
/// needs it, or when the process cannot be opened).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RunningProcess {
    /// Its process id.
    pub pid: u32,
    /// The id of the process that started it, which may since be reused.
    pub parent: u32,
    /// Its executable's file name.
    pub name: String,
    /// When it started.
    pub started: Option<u64>,
}

/// Every running process, from one Toolhelp snapshot. Start times are read
/// lazily by [`resolve_application_pid`]. `None` when the list cannot be read.
#[cfg(windows)]
pub(crate) fn running_processes() -> Option<Vec<RunningProcess>> {
    process_snapshot().map(|(processes, _)| processes)
}

/// The running processes, and whether the walk reached the end of the list.
#[cfg(windows)]
fn process_snapshot() -> Option<(Vec<RunningProcess>, bool)> {
    use windows::Win32::Foundation::{CloseHandle, ERROR_NO_MORE_FILES};
    // SAFETY: The snapshot handle is checked, walked once, and closed; each entry is a PROCESSENTRY32W this call owns.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snapshot, &mut entry).is_err() {
            let _ = CloseHandle(snapshot);
            return None;
        }
        let mut processes = Vec::new();
        let complete = loop {
            processes.push(RunningProcess {
                pid: entry.th32ProcessID,
                parent: entry.th32ParentProcessID,
                name: entry_name(&entry),
                started: None,
            });
            if let Err(error) = Process32NextW(snapshot, &mut entry) {
                break error.code() == ERROR_NO_MORE_FILES.to_hresult();
            }
        };
        let _ = CloseHandle(snapshot);
        Some((processes, complete))
    }
}

/// When `pid` started, in Windows FILETIME ticks, or `None` when it cannot
/// be opened.
#[cfg(windows)]
pub(crate) fn process_started(pid: u32) -> Option<u64> {
    use windows::Win32::Foundation::{CloseHandle, FILETIME};
    use windows::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    // SAFETY: The handle is checked, used once, and closed; every FILETIME is this call's own local.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut creation = FILETIME::default();
        let mut exited = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        let read = GetProcessTimes(process, &mut creation, &mut exited, &mut kernel, &mut user);
        let _ = CloseHandle(process);
        read.ok()?;
        Some((u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime))
    }
}

/// A PROCESSENTRY32W's executable file name, lowercased to compare with an
/// app id.
#[cfg(windows)]
fn entry_name(entry: &PROCESSENTRY32W) -> String {
    let length = entry
        .szExeFile
        .iter()
        .position(|character| *character == 0)
        .unwrap_or(entry.szExeFile.len());
    String::from_utf16_lossy(&entry.szExeFile[..length]).to_ascii_lowercase()
}

/// The processes an audio session is never attributed past.
const SYSTEM_EXECUTABLES: [&str; 4] =
    ["explorer.exe", "svchost.exe", "services.exe", "wininit.exe"];

/// Whether `child` is a known helper of `parent`, so its audio belongs to
/// the parent's app: a WebView2 helper such as the new Teams' or Outlook's
/// children is its host app, and a browser's own children share its executable.
fn is_helper_of(
    child: &RunningProcess,
    parent: &RunningProcess,
    sessions: &impl AudioSessions,
) -> bool {
    !capturable_application(&child.name)
        || (child.name.eq_ignore_ascii_case(&parent.name)
            && sessions.app_id(child.pid) == sessions.app_id(parent.pid))
}

/// Whether an executable can name one capturable app. A WebView2 helper no
/// host claimed would capture every WebView2 app on the computer, so it never
/// lists as an app of its own.
pub(crate) fn capturable_application(executable: &str) -> bool {
    !executable.eq_ignore_ascii_case("msedgewebview2.exe")
}

/// Whether `parent` demonstrably started before `child`, so a recycled pid
/// cannot stand in for a launcher that never started it.
fn started_before(parent: Option<u64>, child: Option<u64>) -> bool {
    matches!((parent, child), (Some(parent), Some(child)) if parent < child)
}

/// The process whose executable names the app playing `pid`'s audio. A
/// process climbs to its parent only when it is a known helper and the parent
/// started first; anything else is its own app, so an app launched by Chrome,
/// Outlook, Terminal, VS Code, Steam, or Sidenote is not mistaken for its
/// launcher and captured as the launcher's whole tree. `own_pid` is never the app.
#[cfg(windows)]
pub(crate) fn resolve_application_pid(
    pid: u32,
    processes: &mut [RunningProcess],
    own_pid: u32,
) -> u32 {
    application_pid(pid, processes, own_pid, &WindowsSessions).unwrap_or_else(|app| app)
}

/// The app's process by the rules of `resolve_application_pid`, or as an
/// error the process the walk stopped at because a start time was unreadable.
pub(crate) fn application_pid(
    pid: u32,
    processes: &mut [RunningProcess],
    own_pid: u32,
    sessions: &impl AudioSessions,
) -> Result<u32, u32> {
    if pid == own_pid {
        return Ok(pid);
    }
    let mut app = pid;
    let mut seen = vec![pid];
    while let Some(child_index) = processes.iter().position(|process| process.pid == app) {
        let parent = processes[child_index].parent;
        if parent <= 4 || parent == own_pid || seen.contains(&parent) {
            break;
        }
        let Some(parent_index) = processes.iter().position(|process| process.pid == parent) else {
            break;
        };
        if SYSTEM_EXECUTABLES
            .iter()
            .any(|system| processes[parent_index].name.eq_ignore_ascii_case(system))
        {
            break;
        }
        if !is_helper_of(&processes[child_index], &processes[parent_index], sessions) {
            break;
        }
        if processes[child_index].started.is_none() {
            processes[child_index].started = sessions.started(app);
        }
        if processes[parent_index].started.is_none() {
            processes[parent_index].started = sessions.started(parent);
        }
        if processes[child_index].started.is_none() || processes[parent_index].started.is_none() {
            return Err(app);
        }
        if !started_before(
            processes[parent_index].started,
            processes[child_index].started,
        ) {
            break;
        }
        seen.push(parent);
        app = parent;
    }
    Ok(app)
}

/// `pid`'s executable.
#[cfg(windows)]
pub(super) fn process_path(pid: u32) -> Option<std::path::PathBuf> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    use windows::core::PWSTR;
    // SAFETY: The process handle is checked, used once, and closed. The buffer is writable for its full length and `length` receives the valid prefix.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buffer = [0_u16; 1024];
        let mut length = buffer.len() as u32;
        let read = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut length,
        );
        let _ = CloseHandle(process);
        read.ok()?;
        Some(String::from_utf16_lossy(&buffer[..length as usize]).into())
    }
}

/// The applications with an active render session now. A WebView2 helper is
/// its host app, and a browser's own children share its executable, so the new
/// Teams is listed as `ms-teams.exe` and captured with its whole tree. A
/// WebView2 helper with no host in the snapshot is not listed at all, and a
/// Windows that cannot capture one app lists none.
#[cfg(windows)]
pub(crate) fn playing_apps() -> Vec<SourceEntry> {
    if !super::process_loopback::supported() {
        return Vec::new();
    }
    let Ok(pids) = active_session_pids() else {
        return Vec::new();
    };
    let mut processes = running_processes().unwrap_or_default();
    let own_pid = std::process::id();
    let mut apps: Vec<SourceEntry> = Vec::new();
    for pid in pids {
        let app = resolve_application_pid(pid, &mut processes, own_pid);
        if app == own_pid {
            continue;
        }
        let Some(path) = process_path(app) else {
            continue;
        };
        let (Some(file), Some(stem)) = (path.file_name(), path.file_stem()) else {
            continue;
        };
        if !capturable_application(&file.to_string_lossy()) {
            continue;
        }
        let id = app_id(&path);
        let name = stem.to_string_lossy().into_owned();
        if !apps.iter().any(|app| app.id == id) {
            apps.push(SourceEntry { id, name });
        }
    }
    apps.sort_by_key(|app| app.name.to_lowercase());
    apps
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    fn process(pid: u32, parent: u32, name: &str, started: u64) -> RunningProcess {
        RunningProcess {
            pid,
            parent,
            name: name.into(),
            started: Some(started),
        }
    }

    #[test]
    fn webview_helpers_are_attributed_but_never_listed_as_their_own_app() {
        assert!(capturable_application("outlook.exe"));
        assert!(!capturable_application("msedgewebview2.exe"));
        assert!(!capturable_application("MSEDGEWEBVIEW2.EXE"));
    }

    #[test]
    fn attribution_stops_at_an_unrelated_launcher() {
        let mut processes = vec![
            process(4, 0, "wininit.exe", 1),
            process(10, 4, "chrome.exe", 10),
            process(11, 10, "slack.exe", 20),
        ];
        assert_eq!(resolve_application_pid(11, &mut processes, 99), 11);
    }

    #[test]
    fn same_executable_children_are_attributed_to_their_parent() {
        let mut processes = vec![
            process(4, 0, "wininit.exe", 1),
            process(10, 4, "chrome.exe", 10),
            process(11, 10, "chrome.exe", 20),
        ];
        assert_eq!(resolve_application_pid(11, &mut processes, 99), 10);
    }

    #[test]
    fn the_process_list_is_complete_and_holds_this_process() {
        let processes = WindowsSessions.processes().unwrap();
        let own_pid = WindowsSessions.own_pid();
        assert!(processes.iter().any(|process| process.pid == own_pid));
    }
}
