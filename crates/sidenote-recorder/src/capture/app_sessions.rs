//! Windows audio-session and process listing helpers for per-app capture.
//!
//! Adapted from Hex `src/microphone_activity/windows.rs` (MIT); see ADR 0011.
//! Only metadata is read; no audio is captured here.

use windows::Win32::Media::Audio::{
    AudioSessionStateActive, DEVICE_STATE_ACTIVE, IAudioSessionControl2, IAudioSessionManager2,
    IMMDeviceEnumerator, MMDeviceEnumerator, eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::core::Interface;

use super::audio_source::SourceEntry;

/// One active endpoint and the pids with an active session on it.
pub(crate) struct EndpointSessions {
    pub(crate) pids: Vec<u32>,
}

/// Every active render endpoint and the pids with an active
/// (`AudioSessionStateActive`) session on it, Sidenote's own pid excluded.
pub(crate) fn active_endpoint_sessions() -> Result<Vec<EndpointSessions>, String> {
    struct ComGuard(bool);
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: Balances the successful CoInitializeEx below on this
                // thread after every COM interface has dropped.
                unsafe {
                    CoUninitialize();
                }
            }
        }
    }
    // SAFETY: Joins this thread to the multithreaded apartment. RPC_E_CHANGED_MODE
    // is an error and leaves the caller's existing apartment untouched.
    let _com = ComGuard(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok());
    let own_pid = std::process::id();
    // SAFETY: Plain COM calls on interfaces this function owns. `GetId` hands
    // back a CoTaskMem string read once and freed once.
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(|error| {
                format!("could not create the audio endpoint enumerator: {error}")
            })?;
        let devices = enumerator
            .EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)
            .map_err(|error| format!("could not list audio endpoints: {error}"))?;
        let count = devices
            .GetCount()
            .map_err(|error| format!("could not count audio endpoints: {error}"))?;
        let mut endpoints = Vec::new();
        for index in 0..count {
            let Ok(device) = devices.Item(index) else {
                continue;
            };
            let Ok(id) = device.GetId() else {
                continue;
            };
            CoTaskMemFree(Some(id.as_ptr().cast_const().cast()));
            let Ok(manager) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
                continue;
            };
            let Ok(sessions) = manager.GetSessionEnumerator() else {
                continue;
            };
            let Ok(session_count) = sessions.GetCount() else {
                continue;
            };
            let mut pids = Vec::new();
            for session in 0..session_count {
                let Ok(control) = sessions.GetSession(session) else {
                    continue;
                };
                if control.GetState().ok() != Some(AudioSessionStateActive) {
                    continue;
                }
                if let Ok(control) = control.cast::<IAudioSessionControl2>()
                    && let Ok(pid) = control.GetProcessId()
                    && pid != 0
                    && pid != own_pid
                {
                    pids.push(pid);
                }
            }
            endpoints.push(EndpointSessions { pids });
        }
        Ok(endpoints)
    }
}

/// One running process: pid, parent pid, executable file name lowercased,
/// and when it started in Windows FILETIME ticks (`None` until attribution
/// needs it, or when the process cannot be opened).
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct RunningProcess {
    pub(crate) pid: u32,
    pub(crate) parent: u32,
    pub(crate) name: String,
    pub(crate) started: Option<u64>,
}

/// Every running process, from one Toolhelp snapshot. Start times are read
/// lazily by [`resolve_application_pid`]. `None` when the list cannot be read.
pub(crate) fn running_processes() -> Option<Vec<RunningProcess>> {
    use windows::Win32::Foundation::CloseHandle;
    // SAFETY: The snapshot handle is checked, walked once, and closed; each
    // entry is a PROCESSENTRY32W this call owns.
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
        loop {
            processes.push(RunningProcess {
                pid: entry.th32ProcessID,
                parent: entry.th32ParentProcessID,
                name: entry_name(&entry),
                started: None,
            });
            if Process32NextW(snapshot, &mut entry).is_err() {
                break;
            }
        }
        let _ = CloseHandle(snapshot);
        Some(processes)
    }
}

/// When `pid` started, in Windows FILETIME ticks, or `None` when it cannot
/// be opened.
fn process_started(pid: u32) -> Option<u64> {
    use windows::Win32::Foundation::{CloseHandle, FILETIME};
    use windows::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    // SAFETY: The handle is checked, used once, and closed; every FILETIME is
    // this call's own local.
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
fn is_helper_of(child: &str, parent: &str) -> bool {
    child.eq_ignore_ascii_case("msedgewebview2.exe") || child.eq_ignore_ascii_case(parent)
}

/// Whether an executable can name one capturable app. A WebView2 helper no
/// host claimed would capture every WebView2 app on the computer, so it never
/// lists as an app of its own.
pub(crate) fn capturable_application(id: &str) -> bool {
    !id.eq_ignore_ascii_case("msedgewebview2.exe")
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
pub(crate) fn resolve_application_pid(
    pid: u32,
    processes: &mut [RunningProcess],
    own_pid: u32,
) -> u32 {
    if pid == own_pid {
        return pid;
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
        if !is_helper_of(&processes[child_index].name, &processes[parent_index].name) {
            break;
        }
        if processes[child_index].started.is_none() {
            processes[child_index].started = process_started(app);
        }
        if processes[parent_index].started.is_none() {
            processes[parent_index].started = process_started(parent);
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
    app
}

/// `pid`'s executable file name, lowercased, and its file stem as a display
/// name.
pub(crate) fn process_application(pid: u32) -> Option<(String, String)> {
    let path = process_path(pid)?;
    let executable = path.file_name()?.to_string_lossy().to_ascii_lowercase();
    let name = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| executable.clone());
    Some((executable, name))
}

fn process_path(pid: u32) -> Option<std::path::PathBuf> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    use windows::core::PWSTR;
    // SAFETY: The process handle is checked, used once, and closed. The buffer
    // is writable for its full length and `length` receives the valid prefix.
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
/// WebView2 helper with no host in the snapshot is not listed at all.
pub(crate) fn playing_apps() -> Vec<SourceEntry> {
    let Ok(endpoints) = active_endpoint_sessions() else {
        return Vec::new();
    };
    let mut processes = running_processes().unwrap_or_default();
    let own_pid = std::process::id();
    let mut apps: Vec<SourceEntry> = Vec::new();
    for pid in endpoints
        .iter()
        .flat_map(|endpoint| endpoint.pids.iter().copied())
    {
        let app = resolve_application_pid(pid, &mut processes, own_pid);
        if app == own_pid {
            continue;
        }
        let Some((id, name)) = process_application(app) else {
            continue;
        };
        if !capturable_application(&id) {
            continue;
        }
        if !apps.iter().any(|app| app.id == id) {
            apps.push(SourceEntry { id, name });
        }
    }
    apps.sort_by_key(|app| app.name.to_lowercase());
    apps
}

#[cfg(test)]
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
}
