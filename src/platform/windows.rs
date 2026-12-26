use std::{
    io,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
};
#[cfg(feature = "desktop")]
use windows_sys::Win32::{
    Foundation::ERROR_ALREADY_EXISTS,
    System::Threading::CreateMutexW,
    UI::WindowsAndMessaging::{
        FindWindowW, IsIconic, SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindow,
    },
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, GetLastError, HANDLE},
    Storage::FileSystem::{MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW},
};
fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
    s.encode_wide().chain(Some(0)).collect()
}

/// Windows PowerShell must use its own module path; a PSModulePath inherited from
/// PowerShell 7 hides built-in script-module commands such as Get-FileHash.
pub fn windows_powershell_at(exe: impl AsRef<std::ffi::OsStr>) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    let mut command = std::process::Command::new(exe);
    command
        .env_remove("PSModulePath")
        .creation_flags(0x08000000);
    command
}

/// Windows PowerShell must use its own module path; a PSModulePath inherited from
/// PowerShell 7 hides built-in script-module commands such as Get-FileHash.
pub fn windows_powershell() -> std::process::Command {
    windows_powershell_at("powershell.exe")
}
#[cfg(feature = "desktop")]
pub fn show_error(message: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
    let title = wide(std::ffi::OsStr::new("Sidenote"));
    let text = wide(std::ffi::OsStr::new(message));
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}
pub fn process_running(pid: u32) -> bool {
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return GetLastError() != 87;
        }
        let mut code = 0;
        let running = GetExitCodeProcess(handle, &mut code) == 0 || code == 259;
        CloseHandle(handle);
        running
    }
}
#[cfg(feature = "desktop")]
pub fn desktop_session() -> bool {
    use windows_sys::Win32::System::StationsAndDesktops::{
        CloseDesktop, DESKTOP_READOBJECTS, OpenInputDesktop,
    };
    let desktop = unsafe { OpenInputDesktop(0, 0, DESKTOP_READOBJECTS) };
    if desktop.is_null() {
        return false;
    }
    unsafe {
        CloseDesktop(desktop);
    }
    true
}
fn processes() -> io::Result<Vec<(u32, u32, String)>> {
    use windows_sys::Win32::{Foundation::INVALID_HANDLE_VALUE, System::Diagnostics::ToolHelp::*};
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of_val(&entry) as u32;
        let mut next = Process32FirstW(snapshot, &mut entry);
        let mut found = Vec::new();
        while next != 0 {
            let end = entry
                .szExeFile
                .iter()
                .position(|c| *c == 0)
                .unwrap_or(entry.szExeFile.len());
            found.push((
                entry.th32ProcessID,
                entry.th32ParentProcessID,
                String::from_utf16_lossy(&entry.szExeFile[..end]),
            ));
            next = Process32NextW(snapshot, &mut entry);
        }
        let error = GetLastError();
        CloseHandle(snapshot);
        if error != 18 {
            return Err(io::Error::from_raw_os_error(error as i32));
        }
        Ok(found)
    }
}
pub fn hex_running() -> io::Result<bool> {
    Ok(processes()?.iter().any(|(_, _, name)| {
        name.eq_ignore_ascii_case("hex.exe") || name.eq_ignore_ascii_case("hex.com")
    }))
}
pub fn updater_child() -> io::Result<Option<u32>> {
    Ok(processes()?
        .iter()
        .find(|(_, parent, name)| {
            *parent == std::process::id() && name.eq_ignore_ascii_case("Update.exe")
        })
        .map(|(pid, _, _)| *pid))
}
pub fn replace_file(from: &Path, to: &Path) -> io::Result<()> {
    move_file(from, to, MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)
}
/// Durable publication of an immutable file. An existing destination is never replaced.
pub fn publish_file(from: &Path, to: &Path) -> io::Result<()> {
    move_file(from, to, MOVEFILE_WRITE_THROUGH)
}
fn rename_path(path: &Path) -> io::Result<PathBuf> {
    let path = std::path::absolute(path)?;
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Missing file name"))?;
    // Canonical parents give Win32 verbatim paths without requiring the destination to exist.
    Ok(path.parent().unwrap().canonicalize()?.join(name))
}
fn replace_open_file(
    from: &Path,
    to: &Path,
    published: &mut Option<std::fs::File>,
) -> io::Result<()> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Foundation::GENERIC_WRITE;
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_FLAG_OPEN_REPARSE_POINT, FILE_FLAG_WRITE_THROUGH, FILE_RENAME_INFO,
        FileRenameInfoEx, SetFileInformationByHandle,
    };
    if let Some(source) = published {
        return source.sync_all();
    }
    let source = std::fs::OpenOptions::new()
        .access_mode(DELETE | GENERIC_WRITE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_WRITE_THROUGH)
        .open(from)?;
    let name: Vec<u16> = to.as_os_str().encode_wide().collect();
    let bytes = std::mem::size_of::<FILE_RENAME_INFO>() + name.len() * 2;
    // The variable-length Win32 structure needs pointer-aligned storage.
    let mut buffer = vec![0usize; bytes.div_ceil(std::mem::size_of::<usize>())];
    let info = buffer.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    unsafe {
        // REPLACE_IF_EXISTS | POSIX_SEMANTICS keeps open readers on the old snapshot.
        (*info).Anonymous.Flags = 3;
        (*info).FileNameLength = (name.len() * 2)
            .try_into()
            .map_err(|_| io::Error::other("Rename path too long"))?;
        let target = buffer
            .as_mut_ptr()
            .cast::<u8>()
            .add(std::mem::offset_of!(FILE_RENAME_INFO, FileName))
            .cast::<u16>();
        std::ptr::copy_nonoverlapping(name.as_ptr(), target, name.len());
        if SetFileInformationByHandle(
            source.as_raw_handle(),
            FileRenameInfoEx,
            info.cast(),
            bytes
                .try_into()
                .map_err(|_| io::Error::other("Rename path too long"))?,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    // WRITE_THROUGH flushes rename metadata; sync_all (FlushFileBuffers) completes before success.
    let file = published.insert(source);
    #[cfg(test)]
    if let Some(sync) = REPLACE_FALLBACK_SYNC.take() {
        return sync();
    }
    file.sync_all()
}
#[cfg(test)]
type ReplaceFallbackSync = Box<dyn FnOnce() -> io::Result<()>>;
#[cfg(test)]
thread_local! {
    static FORCE_MOVE_ACCESS_DENIED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static REPLACE_FALLBACK_SYNC: std::cell::Cell<Option<ReplaceFallbackSync>> =
        const { std::cell::Cell::new(None) };
}
fn move_file(from: &Path, to: &Path, flags: u32) -> io::Result<()> {
    let from = rename_path(from)?;
    let to = rename_path(to)?;
    let mut published = None;
    let result = move_file_using(
        &from,
        &to,
        flags,
        || {
            #[cfg(test)]
            if FORCE_MOVE_ACCESS_DENIED.replace(false) {
                return Err(io::Error::from_raw_os_error(5));
            }
            if unsafe {
                MoveFileExW(
                    wide(from.as_os_str()).as_ptr(),
                    wide(to.as_os_str()).as_ptr(),
                    flags,
                )
            } == 0
            {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        },
        || replace_open_file(&from, &to, &mut published),
    );
    result.map_err(|error| {
        if published.is_some() {
            crate::core::store_io::written_not_durable(error)
        } else {
            error
        }
    })
}
fn move_file_using(
    from: &Path,
    to: &Path,
    flags: u32,
    mut move_once: impl FnMut() -> io::Result<()>,
    mut replace_once: impl FnMut() -> io::Result<()>,
) -> io::Result<()> {
    let mut fallback = false;
    crate::core::store_io::retry_sharing_violation(|| {
        if fallback {
            return replace_once();
        }
        if let Err(error) = move_once() {
            if error.raw_os_error() == Some(5) && flags & MOVEFILE_REPLACE_EXISTING != 0 {
                fallback = true;
                return replace_once();
            }
            // MoveFileEx can report access denied for a locked destination. Confirm sharing before retrying.
            if error.raw_os_error() == Some(5) {
                for path in [&to, &from] {
                    if let Err(sharing) = std::fs::File::open(path)
                        && matches!(sharing.raw_os_error(), Some(32 | 33))
                    {
                        return Err(sharing);
                    }
                }
            }
            Err(error)
        } else {
            Ok(())
        }
    })
}
pub struct Instance(HANDLE);
/// All runner children die when their owning job closes, including on timeout.
pub struct ProcessJob(std::os::windows::io::OwnedHandle);
impl ProcessJob {
    pub fn new() -> io::Result<Self> {
        use std::os::windows::io::FromRawHandle;
        use windows_sys::Win32::System::JobObjects::*;
        unsafe {
            let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = Self(std::os::windows::io::OwnedHandle::from_raw_handle(handle));
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const _,
                std::mem::size_of_val(&info) as u32,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(job)
        }
    }
    pub(crate) fn terminate(&self) -> io::Result<()> {
        use std::os::windows::io::AsRawHandle;
        if unsafe {
            windows_sys::Win32::System::JobObjects::TerminateJobObject(self.0.as_raw_handle(), 1)
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    pub(crate) fn empty(&self) -> io::Result<bool> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::*;
        let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe {
            QueryInformationJobObject(
                self.0.as_raw_handle(),
                JobObjectBasicAccountingInformation,
                (&mut info as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
                std::mem::size_of_val(&info) as u32,
                std::ptr::null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(info.ActiveProcesses == 0)
    }
    pub fn attach(child: &std::process::Child) -> io::Result<Self> {
        use std::os::windows::io::AsRawHandle;
        let job = Self::new()?;
        if unsafe {
            windows_sys::Win32::System::JobObjects::AssignProcessToJobObject(
                job.0.as_raw_handle(),
                child.as_raw_handle(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(job)
    }
}
/// Resumes a process started with CREATE_SUSPENDED (0x4), after it joined its job.
pub fn resume_suspended(child: &std::process::Child) -> io::Result<()> {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, INVALID_HANDLE_VALUE},
        System::{
            Diagnostics::ToolHelp::*,
            Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME},
        },
    };
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let mut entry: THREADENTRY32 = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
        let mut result = Err(io::Error::other("Suspended thread unavailable"));
        let mut next = Thread32First(snapshot, &mut entry);
        while next != 0 {
            if entry.th32OwnerProcessID == child.id() {
                let thread = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
                result = if thread.is_null() {
                    Err(io::Error::last_os_error())
                } else {
                    let value = ResumeThread(thread);
                    let error = io::Error::last_os_error();
                    CloseHandle(thread);
                    if value == u32::MAX {
                        Err(error)
                    } else {
                        Ok(())
                    }
                };
                break;
            }
            next = Thread32Next(snapshot, &mut entry);
        }
        CloseHandle(snapshot);
        result
    }
}
impl Drop for Instance {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}
#[cfg(feature = "desktop")]
pub fn single_instance() -> io::Result<Option<Instance>> {
    // Share the old mutex so an existing install and Sidenote cannot open competing windows.
    let name = wide(std::ffi::OsStr::new("Local\\HexMeetingsWindow"));
    let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        unsafe {
            CloseHandle(handle);
        }
        // The first window may still be starting when a second launch arrives.
        for _ in 0..40 {
            let title = wide(std::ffi::OsStr::new("Sidenote"));
            let mut hwnd = unsafe { FindWindowW(std::ptr::null(), title.as_ptr()) };
            if hwnd.is_null() {
                let legacy = wide(std::ffi::OsStr::new("Meetings"));
                hwnd = unsafe { FindWindowW(std::ptr::null(), legacy.as_ptr()) };
            }
            if !hwnd.is_null() {
                unsafe {
                    let show = if IsIconic(hwnd) != 0 {
                        SW_RESTORE
                    } else {
                        SW_SHOW
                    };
                    ShowWindow(hwnd, show);
                    SetForegroundWindow(hwnd);
                }
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        Ok(None)
    } else {
        Ok(Some(Instance(handle)))
    }
}
#[cfg(feature = "desktop")]
mod window_icon;

/// Called once on window creation to set the title-bar and Alt+Tab icons for its DPI.
#[cfg(feature = "desktop")]
pub fn set_window_icon(hwnd: isize) {
    window_icon::set_window_icon(hwnd);
}
/// The client size, in points, that keeps a window of about `want` points inside the work area
/// of the monitor `hwnd` is on, leaving room for the title bar, the frame and a margin.
#[cfg(feature = "desktop")]
pub fn fit_to_work_area(hwnd: isize, want: (f32, f32)) -> (f32, f32) {
    use windows_sys::Win32::{
        Graphics::Gdi::{
            GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
        },
        UI::HiDpi::GetDpiForWindow,
    };
    unsafe {
        let hwnd = hwnd as *mut std::ffi::c_void;
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if monitor.is_null() || GetMonitorInfoW(monitor, &mut info) == 0 {
            return want;
        }
        let dpi = GetDpiForWindow(hwnd);
        let scale = if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 };
        let area_w = (info.rcWork.right - info.rcWork.left) as f32 / scale;
        let area_h = (info.rcWork.bottom - info.rcWork.top) as f32 / scale;
        (
            want.0.min(area_w - 32.0).max(360.0),
            want.1.min(area_h - 80.0).max(480.0),
        )
    }
}

/// Opens `folder` in File Explorer. It must be an existing folder. The path goes to
/// `explorer.exe` as one argument and never through a shell, so no name in it can run anything.
#[cfg(feature = "desktop")]
pub fn open_folder(folder: &Path) -> io::Result<()> {
    if !std::fs::metadata(folder)?.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "that is not a folder",
        ));
    }
    std::process::Command::new("explorer.exe")
        .arg(folder)
        .spawn()
        .map(|_| ())
}

/// Opens File Explorer on `file`'s folder with the file selected. It must be an existing file.
#[cfg(feature = "desktop")]
pub fn reveal_file(file: &Path) -> io::Result<()> {
    use std::os::windows::process::CommandExt;
    if !std::fs::metadata(file)?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "that is not a file",
        ));
    }
    // A file name cannot hold a quote on Windows, so the quoted form below cannot be broken
    // out of. `raw_arg` keeps the quotes explorer needs for a path with spaces.
    std::process::Command::new("explorer.exe")
        .raw_arg(format!("/select,\"{}\"", file.display()))
        .spawn()
        .map(|_| ())
}

#[cfg(feature = "desktop")]
#[link(name = "ole32")]
unsafe extern "system" {
    fn CoInitializeEx(reserved: *mut std::ffi::c_void, flags: u32) -> i32;
    fn CoUninitialize();
}

/// Opens an `.mp4` in the default player. The path is the one file named to Windows' own open
/// call, with no arguments and no shell command line. It must be absolute and an existing
/// regular file, not a link. Call it from a worker: Windows can take a while to answer.
#[cfg(feature = "desktop")]
pub fn open_video_file(file: &Path) -> io::Result<()> {
    use windows_sys::Win32::UI::{
        Shell::{SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW},
        WindowsAndMessaging::SW_SHOWNORMAL,
    };
    const APARTMENT_THREADED_NO_DDE: u32 = 0x2 | 0x4;
    let mp4 = file
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("mp4"));
    if !mp4 || !file.is_absolute() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let meta = std::fs::symlink_metadata(file)?;
    if !meta.is_file() || super::linked(&meta) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let path = wide(file.as_os_str());
    // SAFETY: `path` is NUL-terminated and outlives the call; a successful CoInitializeEx is balanced.
    unsafe {
        let com = CoInitializeEx(std::ptr::null_mut(), APARTMENT_THREADED_NO_DDE);
        let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
        info.lpFile = path.as_ptr();
        info.nShow = SW_SHOWNORMAL;
        let result = if ShellExecuteExW(&mut info) == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        };
        if com >= 0 {
            CoUninitialize();
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Read;

    #[test]
    fn powershell_children_drop_the_inherited_module_path() {
        let command = windows_powershell();
        assert_eq!(command.get_program(), "powershell.exe");
        assert!(command.get_envs().any(|(key, value)| {
            key == std::ffi::OsStr::new("PSModulePath") && value.is_none()
        }));
        let command =
            windows_powershell_at(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe");
        assert_eq!(
            command.get_program(),
            r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe"
        );
        assert!(command.get_envs().any(|(key, value)| {
            key == std::ffi::OsStr::new("PSModulePath") && value.is_none()
        }));
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn open_video_file_refuses_everything_but_a_regular_mp4() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("a.cmd"), b"synthetic").unwrap();
        fs::create_dir(root.path().join("folder.mp4")).unwrap();
        for refused in ["a.cmd", "folder.mp4"] {
            let error = open_video_file(&root.path().join(refused)).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{refused}");
        }
        let gone = open_video_file(&root.path().join("gone.mp4")).unwrap_err();
        assert_eq!(gone.kind(), io::ErrorKind::NotFound);
        let relative = open_video_file(Path::new("a.mp4")).unwrap_err();
        assert_eq!(relative.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn fallback_errors_surface_and_sharing_retries_remain_bounded() {
        let root = tempfile::tempdir().unwrap();
        for code in [50, 32, 33] {
            let (mut moves, mut replacements) = (0, 0);
            let error = move_file_using(
                &root.path().join("source.tmp"),
                &root.path().join("target.json"),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
                || {
                    moves += 1;
                    Err(io::Error::from_raw_os_error(5))
                },
                || {
                    replacements += 1;
                    Err(io::Error::from_raw_os_error(code))
                },
            )
            .unwrap_err();
            assert_eq!(error.raw_os_error(), Some(code));
            assert_eq!(moves, 1);
            assert_eq!(replacements, if code == 50 { 1 } else { 5 });
        }
    }

    #[test]
    fn fallback_sharing_retries_can_recover() {
        let root = tempfile::tempdir().unwrap();
        let (mut moves, mut replacements) = (0, 0);
        move_file_using(
            &root.path().join("source.tmp"),
            &root.path().join("target.json"),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            || {
                moves += 1;
                Err(io::Error::from_raw_os_error(5))
            },
            || {
                replacements += 1;
                match replacements {
                    1 => Err(io::Error::from_raw_os_error(32)),
                    2 => Err(io::Error::from_raw_os_error(33)),
                    _ => Ok(()),
                }
            },
        )
        .unwrap();
        assert_eq!((moves, replacements), (1, 3));
    }

    #[test]
    fn fallback_flush_retry_uses_the_published_handle() {
        let root = tempfile::tempdir().unwrap();
        let from = root.path().join("source.tmp");
        let to = root.path().join("target.json");
        fs::write(&from, b"synthetic publication").unwrap();
        let mut published = None;
        replace_open_file(&from, &to, &mut published).unwrap();
        assert!(!from.exists());
        replace_open_file(&from, &to, &mut published).unwrap();
        assert_eq!(fs::read(to).unwrap(), b"synthetic publication");
    }

    #[test]
    fn fallback_flush_failure_after_replace_counts_as_saved_for_ui_prefs() {
        use crate::core::{LightTheme, Teams, ThemeMode, UiPrefs, people, store_io};
        const ERROR_IO_DEVICE: i32 = 1117;

        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let file = root.join("local").join("ui.json");

        let arm_fail_flush = || {
            FORCE_MOVE_ACCESS_DENIED.set(true);
            REPLACE_FALLBACK_SYNC.set(Some(Box::new(|| {
                Err(io::Error::from_raw_os_error(ERROR_IO_DEVICE))
            })));
        };

        let initial = UiPrefs {
            light_theme: Some(LightTheme::Sage),
            theme_mode: ThemeMode::Light,
            ..UiPrefs::default()
        };
        UiPrefs::save_appearance_prefs(root, &initial).unwrap();

        let direct = root.join("direct.json");
        store_io::write(&direct, &serde_json::json!({ "value": "old" })).unwrap();
        arm_fail_flush();
        let error = store_io::write(&direct, &serde_json::json!({ "value": "new" }))
            .expect_err("flush failure after fallback replace must still return an error");
        assert!(!FORCE_MOVE_ACCESS_DENIED.get());
        assert!(REPLACE_FALLBACK_SYNC.take().is_none());
        assert!(store_io::is_written_not_durable(&error));
        assert_eq!(
            error.kind(),
            io::Error::from_raw_os_error(ERROR_IO_DEVICE).kind()
        );
        assert_eq!(store_io::os_code(&error), Some(ERROR_IO_DEVICE));
        let direct_saved: serde_json::Value = store_io::read(&direct).unwrap();
        assert_eq!(direct_saved["value"], "new");

        let mut updated = initial;
        updated.light_theme = Some(LightTheme::Rose);
        arm_fail_flush();
        UiPrefs::save_appearance_prefs(root, &updated).unwrap();
        assert!(!FORCE_MOVE_ACCESS_DENIED.get());
        assert!(REPLACE_FALLBACK_SYNC.take().is_none());
        assert_eq!(UiPrefs::load(root).light_theme, Some(LightTheme::Rose));

        arm_fail_flush();
        UiPrefs::save_theme_mode(root, ThemeMode::Dark).unwrap();
        assert!(!FORCE_MOVE_ACCESS_DENIED.get());
        assert!(REPLACE_FALLBACK_SYNC.take().is_none());
        assert_eq!(UiPrefs::load(root).theme_mode, ThemeMode::Dark);

        let mut snapshot = UiPrefs::load(root);
        snapshot.show_full_titles = true;
        arm_fail_flush();
        snapshot.save(root).unwrap();
        assert!(!FORCE_MOVE_ACCESS_DENIED.get());
        assert!(REPLACE_FALLBACK_SYNC.take().is_none());
        assert!(UiPrefs::load(root).show_full_titles);

        arm_fail_flush();
        snapshot
            .save_person_side(
                root,
                "Avery",
                &Teams::default(),
                &people::Affiliations::default(),
                Some(people::Side::OurTeam),
            )
            .unwrap();
        assert!(!FORCE_MOVE_ACCESS_DENIED.get());
        assert!(REPLACE_FALLBACK_SYNC.take().is_none());
        let saved: serde_json::Value = store_io::read(&file).unwrap();
        assert_eq!(saved["people_sides"]["avery"], "our_team");
    }

    #[test]
    fn failure_before_replace_is_not_marked_written_not_durable() {
        use crate::core::store_io;

        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("settings.json");
        fs::create_dir(&path).unwrap();
        REPLACE_FALLBACK_SYNC.set(Some(Box::new(|| Err(io::Error::from_raw_os_error(1117)))));
        let error = store_io::write(&path, &serde_json::json!({ "value": "new" }))
            .expect_err("replacing a directory with a file must fail");
        assert!(REPLACE_FALLBACK_SYNC.take().is_some());
        assert!(!store_io::is_written_not_durable(&error));
        assert!(path.is_dir());
    }

    #[test]
    fn long_paths_keep_publication_and_replacement_semantics() {
        let root = std::env::temp_dir().join(format!(
            "sidenote-rename-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        let folder = root.join("a".repeat(100)).join("b".repeat(100));
        fs::create_dir_all(&folder).unwrap();
        let from = folder.join("source.tmp");
        let to = folder.join("target.json");
        assert!(from.as_os_str().encode_wide().count() > 260);
        fs::write(&from, b"first").unwrap();
        let result = (|| -> io::Result<()> {
            publish_file(&from, &to)?;
            assert_eq!(fs::read(&to)?, b"first");
            fs::write(&from, b"second")?;
            assert!(publish_file(&from, &to).is_err());
            assert_eq!(fs::read(&to)?, b"first");
            assert_eq!(fs::read(&from)?, b"second");
            let mut reader = fs::File::open(&to)?;
            replace_file(&from, &to)?;
            assert_eq!(fs::read(&to)?, b"second");
            let mut previous = Vec::new();
            reader.read_to_end(&mut previous)?;
            assert_eq!(previous, b"first");
            assert!(!from.exists());
            Ok(())
        })();
        assert!(root.starts_with(std::env::temp_dir()) && root != std::env::temp_dir());
        fs::remove_dir_all(&root).unwrap();
        result.unwrap();
    }

    #[test]
    fn dropping_process_job_terminates_spawned_child() {
        let ping =
            PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()))
                .join("System32")
                .join("PING.EXE");
        let mut command = std::process::Command::new(ping);
        command
            .args(["-n", "30", "127.0.0.1"])
            .envs(std::env::vars_os());
        let job = ProcessJob::new().unwrap();
        let JobProcess { handle, input } = job.spawn_output(&command, None).unwrap();
        assert!(JobProcess::wait_handle(&handle, 0).unwrap().is_none());
        drop(input);
        drop(job);
        assert!(
            JobProcess::wait_handle(&handle, 2000).unwrap().is_some(),
            "dropping ProcessJob must terminate the spawned child"
        );
    }
}

/// Rune's pinned close hook cannot veto a close. Catch WM_CLOSE before winit sees it,
/// then queue the save decision on Rune's UI thread.
#[cfg(feature = "desktop")]
pub fn guard_window_close(hwnd: isize, request: impl Fn() + 'static) -> io::Result<()> {
    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        UI::{
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::{WM_CLOSE, WM_NCDESTROY},
        },
    };
    type Request = Box<dyn Fn()>;
    unsafe extern "system" fn procedure(
        hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
        id: usize,
        data: usize,
    ) -> LRESULT {
        if msg == WM_CLOSE {
            unsafe {
                (&*(data as *const Request))();
            }
            return 0;
        }
        if msg == WM_NCDESTROY {
            unsafe {
                RemoveWindowSubclass(hwnd, Some(procedure), id);
                drop(Box::from_raw(data as *mut Request));
            }
        }
        unsafe { DefSubclassProc(hwnd, msg, wp, lp) }
    }
    let request: Box<Request> = Box::new(Box::new(request));
    let data = Box::into_raw(request);
    if unsafe { SetWindowSubclass(hwnd as _, Some(procedure), 1, data as usize) } == 0 {
        unsafe {
            drop(Box::from_raw(data));
        }
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(all(test, feature = "desktop"))]
mod close_tests {
    use super::*;
    #[test]
    fn close_request_is_intercepted_before_windows_destroys_the_window() {
        use std::{cell::Cell, rc::Rc};
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, HWND_MESSAGE, IsWindow, SendMessageW, WM_CLOSE,
        };
        let requested = Rc::new(Cell::new(0));
        let destroyed = Rc::new(Cell::new(false));
        struct Request {
            calls: Rc<Cell<u32>>,
            destroyed: Rc<Cell<bool>>,
        }
        impl Drop for Request {
            fn drop(&mut self) {
                self.destroyed.set(true);
            }
        }
        let request = Request {
            calls: requested.clone(),
            destroyed: destroyed.clone(),
        };
        let class = wide(std::ffi::OsStr::new("STATIC"));
        // A message-only window has no visible UI and runs no application code.
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                std::ptr::null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        assert!(!hwnd.is_null());
        guard_window_close(hwnd as isize, move || {
            request.calls.set(request.calls.get() + 1);
            let _ = &request;
        })
        .unwrap();
        for count in 1..=2 {
            unsafe {
                SendMessageW(hwnd, WM_CLOSE, 0, 0);
            }
            assert_eq!(requested.get(), count);
            assert_ne!(unsafe { IsWindow(hwnd) }, 0);
        }
        assert_ne!(unsafe { DestroyWindow(hwnd) }, 0);
        assert!(destroyed.get());
    }
}

/// Called only by a person's Share action, never by offscreen proofs.
#[cfg(feature = "desktop")]
pub fn save_html_dialog(default_name: &str) -> io::Result<Option<PathBuf>> {
    use windows_sys::Win32::UI::{Controls::Dialogs::*, Input::KeyboardAndMouse::GetActiveWindow};
    let mut buffer = vec![0u16; 32768];
    let name = wide(std::ffi::OsStr::new(default_name));
    if name.len() > buffer.len() {
        return Err(io::Error::other("The file name is too long."));
    }
    buffer[..name.len()].copy_from_slice(&name);
    let filter: Vec<u16> = "HTML page (*.html)\0*.html\0\0".encode_utf16().collect();
    let extension = wide(std::ffi::OsStr::new("html"));
    let title = wide(std::ffi::OsStr::new("Share annotation note"));
    unsafe {
        let mut dialog: OPENFILENAMEW = std::mem::zeroed();
        dialog.lStructSize = std::mem::size_of_val(&dialog) as u32;
        dialog.hwndOwner = GetActiveWindow();
        dialog.lpstrFilter = filter.as_ptr();
        dialog.lpstrFile = buffer.as_mut_ptr();
        dialog.nMaxFile = buffer.len() as u32;
        dialog.lpstrDefExt = extension.as_ptr();
        dialog.lpstrTitle = title.as_ptr();
        dialog.Flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
        if GetSaveFileNameW(&mut dialog) == 0 {
            let error = CommDlgExtendedError();
            return if error == 0 {
                Ok(None)
            } else {
                Err(io::Error::other("The save dialog could not open."))
            };
        }
    }
    let end = buffer.iter().position(|c| *c == 0).unwrap_or(buffer.len());
    use std::os::windows::ffi::OsStringExt;
    Ok(Some(std::ffi::OsString::from_wide(&buffer[..end]).into()))
}
/// A native file-drop clipboard payload, so paste transfers the HTML file itself.
#[cfg(feature = "desktop")]
pub fn copy_file(file: &Path) -> io::Result<()> {
    use windows_sys::Win32::{
        Foundation::GlobalFree,
        System::{DataExchange::*, Memory::*},
        UI::{Input::KeyboardAndMouse::GetActiveWindow, Shell::DROPFILES},
    };
    if !file.is_file() {
        return Err(io::Error::other("The shared file is missing."));
    }
    let mut path = wide(file.as_os_str());
    path.push(0);
    let size = std::mem::size_of::<DROPFILES>() + path.len() * 2;
    unsafe {
        let owner = GetActiveWindow();
        if owner.is_null() {
            return Err(io::Error::other("Activate Sidenote and try again."));
        }
        let memory = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, size);
        if memory.is_null() {
            return Err(io::Error::last_os_error());
        }
        let bytes = GlobalLock(memory);
        if bytes.is_null() {
            let error = io::Error::last_os_error();
            GlobalFree(memory);
            return Err(error);
        }
        let header = bytes.cast::<DROPFILES>();
        (*header).pFiles = std::mem::size_of::<DROPFILES>() as u32;
        (*header).fWide = 1;
        std::ptr::copy_nonoverlapping(
            path.as_ptr(),
            bytes
                .cast::<u8>()
                .add(std::mem::size_of::<DROPFILES>())
                .cast::<u16>(),
            path.len(),
        );
        GlobalUnlock(memory);
        if OpenClipboard(owner) == 0 {
            let error = io::Error::last_os_error();
            GlobalFree(memory);
            return Err(error);
        }
        // CF_HDROP is the Windows file-drop clipboard format (15).
        let result = if EmptyClipboard() == 0 || SetClipboardData(15, memory).is_null() {
            let error = io::Error::last_os_error();
            GlobalFree(memory);
            Err(error)
        } else {
            Ok(())
        };
        CloseClipboard();
        result
    }
}

mod job_process;
pub use job_process::JobProcess;
pub mod update_processes;
