use super::{processes, wide};
use std::{
    ffi::{OsStr, OsString},
    io,
    os::windows::{
        ffi::OsStringExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{ERROR_INVALID_PARAMETER, FILETIME, WAIT_OBJECT_0, WAIT_TIMEOUT},
    Globalization::{CSTR_EQUAL, CompareStringOrdinal},
    System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
        QueryFullProcessImageNameW, WaitForSingleObject,
    },
};

pub(crate) const BLOCKER_DISPLAY_LIMIT: usize = 6;
// Application executables staged by tools/pack_release.ps1.
const SHIPPED_EXECUTABLES: [&str; 2] = ["sidenote.exe", "sidenote-sync-worker.exe"];

type Released = Box<dyn Fn() -> io::Result<bool>>;

pub struct Blocker {
    pub(crate) name: String,
    pub(crate) pid: u32,
    pub(crate) process: Option<(u64, Released)>,
}

fn same_name(a: &OsStr, b: &OsStr) -> bool {
    let (a, b) = (wide(a), wide(b));
    unsafe { CompareStringOrdinal(a.as_ptr(), -1, b.as_ptr(), -1, 1) == CSTR_EQUAL }
}

fn in_app_directory(image: &Path, root: &Path) -> bool {
    root.is_absolute()
        && image.is_absolute()
        && image.components().count() > root.components().count()
        && image
            .components()
            .zip(root.components())
            .all(|(a, b)| same_name(a.as_os_str(), b.as_os_str()))
}

fn image_path(handle: &OwnedHandle) -> io::Result<PathBuf> {
    let mut buffer = vec![0; 32768];
    let mut len = buffer.len() as u32;
    if unsafe {
        QueryFullProcessImageNameW(handle.as_raw_handle(), 0, buffer.as_mut_ptr(), &mut len)
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(OsString::from_wide(&buffer[..len as usize]).into())
}

fn creation_time(handle: &OwnedHandle) -> io::Result<u64> {
    let [mut created, mut exit, mut kernel, mut user] = [FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    }; 4];
    if unsafe {
        GetProcessTimes(
            handle.as_raw_handle(),
            &mut created,
            &mut exit,
            &mut kernel,
            &mut user,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

fn open_process(pid: u32, access: u32) -> io::Result<OwnedHandle> {
    let raw = unsafe { OpenProcess(access, 0, pid) };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
}

pub(crate) fn live_creation_time(pid: u32) -> io::Result<Option<u64>> {
    if pid == 0 {
        return Ok(None);
    }
    let handle = match open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE) {
        Err(error) if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) => {
            return Ok(None);
        }
        handle => handle?,
    };
    match unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) } {
        WAIT_OBJECT_0 => Ok(None),
        WAIT_TIMEOUT => creation_time(&handle).map(Some),
        _ => Err(io::Error::last_os_error()),
    }
}

fn inspect(
    pid: u32,
    root: &Path,
    open: impl Fn(u32, u32) -> io::Result<OwnedHandle>,
) -> io::Result<Option<Blocker>> {
    let query = match open(pid, PROCESS_QUERY_LIMITED_INFORMATION) {
        Err(error) if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) => {
            return Ok(None);
        }
        opened => opened?,
    };
    let image = image_path(&query)?.canonicalize()?;
    if !in_app_directory(&image, root) {
        return Ok(None);
    }
    // Keep the query handle open while acquiring the wait handle for this PID.
    let process = if let Ok(created) = creation_time(&query)
        && let Ok(wait) = open(pid, PROCESS_SYNCHRONIZE)
    {
        let released = move || match unsafe { WaitForSingleObject(wait.as_raw_handle(), 0) } {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT => Ok(false),
            _ => Err(io::Error::last_os_error()),
        };
        match released() {
            Ok(true) => return Ok(None),
            Ok(false) => Some((created, Box::new(released) as Released)),
            Err(_) => None,
        }
    } else {
        None
    };
    Ok(Some(Blocker {
        name: image
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        pid,
        process,
    }))
}

fn candidate(
    pid: u32,
    caller: u32,
    name: String,
    inspect: impl FnOnce() -> io::Result<Option<Blocker>>,
) -> Option<Blocker> {
    if pid == caller {
        return None;
    }
    let mut blocker = match inspect() {
        Ok(result) => result?,
        Err(_)
            if SHIPPED_EXECUTABLES
                .iter()
                .any(|shipped| same_name(OsStr::new(shipped), OsStr::new(&name))) =>
        {
            Blocker {
                name,
                pid,
                process: None,
            }
        }
        Err(_) => return None,
    };
    blocker.name = blocker
        .name
        .chars()
        .take(64)
        .map(|c| if c.is_control() { '?' } else { c })
        .collect();
    Some(blocker)
}

pub fn snapshot() -> io::Result<Vec<Blocker>> {
    let image = std::env::current_exe()?.canonicalize()?;
    let root = image
        .parent()
        .ok_or_else(|| io::Error::other("Missing application directory"))?;
    Ok(snapshot_in(
        root,
        std::process::id(),
        processes()?,
        open_process,
    ))
}

fn snapshot_in(
    root: &Path,
    caller: u32,
    entries: impl IntoIterator<Item = (u32, u32, String)>,
    open: impl Fn(u32, u32) -> io::Result<OwnedHandle>,
) -> Vec<Blocker> {
    let mut blockers: Vec<_> = entries
        .into_iter()
        .filter_map(|(pid, _, name)| candidate(pid, caller, name, || inspect(pid, root, &open)))
        .collect();
    blockers.sort_by_key(|b| (b.pid, b.process.as_ref().map(|(created, _)| *created)));
    blockers
}

pub fn wait_released(
    mut blockers: Vec<Blocker>,
    deadline: Instant,
    now: impl Fn() -> Instant,
    sleep: impl Fn(Duration),
) -> io::Result<Vec<Blocker>> {
    loop {
        // Poll the original handles. Looking up these PIDs again could observe replacements.
        for i in (0..blockers.len()).rev() {
            if let Some((_, released)) = &blockers[i].process
                && released()?
            {
                blockers.remove(i);
            }
        }
        let remaining = deadline.saturating_duration_since(now());
        if blockers.is_empty()
            || remaining.is_zero()
            || blockers.iter().any(|b| b.process.is_none())
        {
            return Ok(blockers);
        }
        sleep(remaining.min(Duration::from_millis(100)));
    }
}

pub fn format_blockers(blockers: &[Blocker]) -> String {
    let mut labels = blockers
        .iter()
        .take(BLOCKER_DISPLAY_LIMIT)
        .map(|b| {
            let prefix = if b.process.is_none() {
                "could not inspect "
            } else {
                ""
            };
            format!("{prefix}{} (PID {})", b.name, b.pid)
        })
        .collect::<Vec<_>>();
    if blockers.len() > BLOCKER_DISPLAY_LIMIT {
        labels.push(format!(
            "and {} more",
            blockers.len() - BLOCKER_DISPLAY_LIMIT
        ));
    }
    let retry = if blockers
        .iter()
        .any(|b| b.name.eq_ignore_ascii_case("sidenote.exe"))
    {
        "close its Sidenote MCP connection or other Sidenote command and retry."
    } else {
        "close the listed programs and retry."
    };
    format!(
        "Sidenote cannot install the update while its app folder is in use: {}; {retry}",
        labels.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    #[test]
    fn inventory_matches_app_directory_not_similar_prefix_or_other_install() {
        let root = Path::new(r"C:\Sidenote\current");
        let inside = |image| in_app_directory(Path::new(image), root);
        assert!(inside(r"c:\SIDENOTE\current\tools\worker.exe"));
        assert!(!inside(r"C:\Sidenote\current-old\worker.exe"));
        assert!(!inside(r"C:\Other\current\worker.exe"));
        assert!(!inside(r"Sidenote\current\worker.exe"));
    }

    #[test]
    fn wait_uses_process_identity_and_excludes_only_caller() {
        const TEST: &str = "wait_uses_process_identity_and_excludes_only_caller";
        const CHILD: &str = "SIDENOTE_TEST_UPDATE_PROCESS_CHILD";
        if std::env::var_os(CHILD).is_some() {
            io::copy(&mut io::stdin(), &mut io::sink()).unwrap();
            return;
        }
        let image = std::env::current_exe().unwrap().canonicalize().unwrap();
        let root = image.parent().unwrap();
        let mut child = Command::new(&image)
            .args([
                "--exact",
                &format!("platform::windows::update_processes::tests::{TEST}"),
            ])
            .env(CHILD, "1")
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let caller = std::process::id();
        let mut blockers = snapshot_in(
            root,
            caller,
            [
                (caller, 0, "caller.exe".into()),
                (child.id(), caller, "stale-name.exe".into()),
            ],
            open_process,
        );
        assert_eq!(blockers.len(), 1);
        let blocker = blockers.pop().unwrap();
        assert_eq!(blocker.pid, child.id());
        assert_eq!(blocker.name, image.file_name().unwrap().to_string_lossy());
        let (created, released) = blocker.process.as_ref().unwrap();
        assert_ne!(*created, 0);
        assert!(!released().unwrap());

        let other_install = tempfile::tempdir().unwrap();
        let other_root = other_install.path().canonicalize().unwrap();
        let query_only = |pid, access| {
            assert_eq!(access, PROCESS_QUERY_LIMITED_INFORMATION);
            open_process(pid, access)
        };
        let denied_wait = |pid, access| {
            if access == PROCESS_SYNCHRONIZE {
                Err(io::ErrorKind::PermissionDenied.into())
            } else {
                query_only(pid, access)
            }
        };
        let row = || [(child.id(), caller, "sidenote.exe".into())];
        assert!(snapshot_in(&other_root, caller, row(), query_only).is_empty());
        let blocked = snapshot_in(root, caller, row(), denied_wait);
        assert_eq!(blocked.len(), 1);
        assert_eq!(
            blocked[0].name,
            image.file_name().unwrap().to_string_lossy()
        );
        assert!(blocked[0].process.is_none());

        drop(child.stdin.take());
        assert!(child.wait().unwrap().success());
        let now = Instant::now();
        let blockers = wait_released(vec![blocker], now, || now, |_| unreachable!()).unwrap();
        assert!(blockers.is_empty());
    }

    #[test]
    fn inaccessible_candidate_is_named_but_unrelated_protected_process_is_ignored() {
        let denied = |_, _| Err(io::ErrorKind::PermissionDenied.into());
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("protected.exe"), []).unwrap();
        let rows = || {
            [
                (2, 1, "SIDENOTE.exe".into()),
                (3, 1, "protected.exe".into()),
                (4, 1, "sidenote-sync-worker.exe".into()),
            ]
        };
        let blockers = snapshot_in(root.path(), 1, rows(), denied);
        assert_eq!(blockers.iter().map(|b| b.pid).collect::<Vec<_>>(), [2, 4]);
        assert!(format_blockers(&blockers).contains("could not inspect SIDENOTE.exe (PID 2)"));
        let unavailable_root = root.path().join("missing");
        assert_eq!(snapshot_in(&unavailable_root, 1, rows(), denied).len(), 2);
    }
}
