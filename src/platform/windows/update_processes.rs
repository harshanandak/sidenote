use super::{processes, wide};
use std::{
    ffi::{OsStr, OsString},
    io,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Component, Path, PathBuf},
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

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut units: Vec<u16> = path.as_os_str().encode_wide().collect();
    for unit in &mut units {
        if *unit == u16::from(b'/') {
            *unit = u16::from(b'\\');
        }
    }
    let verbatim = [
        u16::from(b'\\'),
        u16::from(b'\\'),
        u16::from(b'?'),
        u16::from(b'\\'),
    ];
    let stripped = if let Some(rest) = units.strip_prefix(&verbatim) {
        let is_drive = rest.len() >= 2
            && u8::try_from(rest[0]).is_ok_and(|b| b.is_ascii_alphabetic())
            && rest[1] == u16::from(b':')
            && (rest.len() == 2 || rest[2] == u16::from(b'\\'));
        let is_unc = rest.len() >= 4
            && rest[..4].iter().zip(b"unc\\").all(|(&unit, &expected)| {
                u8::try_from(unit).is_ok_and(|b| b.eq_ignore_ascii_case(&expected))
            });
        if is_drive {
            rest.to_vec()
        } else if is_unc {
            let mut unc = Vec::with_capacity(rest.len() - 2);
            unc.push(u16::from(b'\\'));
            unc.push(u16::from(b'\\'));
            unc.extend_from_slice(&rest[4..]);
            unc
        } else {
            units
        }
    } else {
        units
    };
    let raw = PathBuf::from(OsString::from_wide(&stripped));
    let mut normalized = PathBuf::new();
    let mut normal_depth = 0usize;
    for component in raw.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => {
                normalized.push(component.as_os_str());
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if normal_depth > 0 {
                    normalized.pop();
                    normal_depth -= 1;
                } else if !normalized.has_root() {
                    normalized.push(component.as_os_str());
                }
            }
            Component::Normal(part) => {
                normalized.push(part);
                normal_depth += 1;
            }
        }
    }
    normalized
}

/// Resolves the longest existing ancestor when the image path cannot be canonicalized.
fn normalize_path(path: &Path, canonicalize: impl Fn(&Path) -> io::Result<PathBuf>) -> PathBuf {
    if let Ok(resolved) = canonicalize(path) {
        return normalize_lexical(&resolved);
    }
    let lexical = normalize_lexical(path);
    let mut tail = Vec::new();
    let mut current = lexical.as_path();
    while let Some(name) = current.file_name() {
        let Some(parent) = current.parent() else {
            break;
        };
        tail.push(name);
        current = parent;
        if let Ok(mut resolved) = canonicalize(current) {
            for component in tail.into_iter().rev() {
                resolved.push(component);
            }
            return normalize_lexical(&resolved);
        }
    }
    lexical
}

fn in_app_directory(image: &Path, root: &Path) -> bool {
    let image = normalize_lexical(image);
    let root = normalize_lexical(root);
    if !root.is_absolute() || !image.is_absolute() {
        return false;
    }
    let mut image_parts = image.components();
    let mut root_parts = root.components();
    loop {
        match (root_parts.next(), image_parts.next()) {
            (Some(expected), Some(actual)) => {
                if !same_name(actual.as_os_str(), expected.as_os_str()) {
                    return false;
                }
            }
            (None, Some(_)) => return true,
            (Some(_), None) | (None, None) => return false,
        }
    }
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
    inspect_with(pid, root, open, image_path, std::fs::canonicalize)
}

fn inspect_with(
    pid: u32,
    root: &Path,
    open: impl Fn(u32, u32) -> io::Result<OwnedHandle>,
    query_image: impl Fn(&OwnedHandle) -> io::Result<PathBuf>,
    canonicalize: impl Fn(&Path) -> io::Result<PathBuf>,
) -> io::Result<Option<Blocker>> {
    let query = match open(pid, PROCESS_QUERY_LIMITED_INFORMATION) {
        Err(error) if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) => {
            return Ok(None);
        }
        opened => opened?,
    };
    let image = normalize_path(&query_image(&query)?, canonicalize);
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
    refresh: impl FnOnce() -> io::Result<Option<String>>,
) -> Option<Blocker> {
    if pid == caller {
        return None;
    }
    let shipped = |name: &str| {
        SHIPPED_EXECUTABLES
            .iter()
            .any(|shipped| same_name(OsStr::new(shipped), OsStr::new(name)))
    };
    let mut blocker = match inspect() {
        Ok(result) => result?,
        Err(_) if shipped(&name) => Blocker {
            name: match refresh() {
                Ok(current) => current.filter(|name| shipped(name))?,
                Err(_) => name,
            },
            pid,
            process: None,
        },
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
        current_name,
    ))
}

/// The name now held by a PID, which may have been reused since the process list was read.
fn current_name(pid: u32) -> io::Result<Option<String>> {
    Ok(processes()?
        .into_iter()
        .find(|(id, _, _)| *id == pid)
        .map(|(_, _, name)| name))
}

fn snapshot_in(
    root: &Path,
    caller: u32,
    entries: impl IntoIterator<Item = (u32, u32, String)>,
    open: impl Fn(u32, u32) -> io::Result<OwnedHandle>,
    current_name: impl Fn(u32) -> io::Result<Option<String>>,
) -> Vec<Blocker> {
    let mut blockers: Vec<_> = entries
        .into_iter()
        .filter_map(|(pid, _, name)| {
            candidate(
                pid,
                caller,
                name,
                || inspect(pid, root, &open),
                || current_name(pid),
            )
        })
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
        let mut survivors = Vec::with_capacity(blockers.len());
        for blocker in blockers {
            let keep = match &blocker.process {
                Some((_, released)) => !released()?,
                None => true,
            };
            if keep {
                survivors.push(blocker);
            }
        }
        blockers = survivors;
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
    let mut ordered: Vec<&Blocker> = blockers.iter().collect();
    ordered.sort_by_key(|b| !b.name.eq_ignore_ascii_case("sidenote.exe"));
    let shown = &ordered[..ordered.len().min(BLOCKER_DISPLAY_LIMIT)];
    let mut labels = shown
        .iter()
        .map(|b| {
            let prefix = if b.process.is_none() {
                "could not inspect "
            } else {
                ""
            };
            format!("{prefix}{} (PID {})", b.name, b.pid)
        })
        .collect::<Vec<_>>();
    if ordered.len() > BLOCKER_DISPLAY_LIMIT {
        labels.push(format!(
            "and {} more",
            ordered.len() - BLOCKER_DISPLAY_LIMIT
        ));
    }
    let retry = if shown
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
        const CHILD: &str = "SIDENOTE_TEST_UPDATE_PROCESS_CHILD";
        if std::env::var_os(CHILD).is_some() {
            io::copy(&mut io::stdin(), &mut io::sink()).unwrap();
            return;
        }
        let image = std::env::current_exe().unwrap().canonicalize().unwrap();
        let root = image.parent().unwrap();
        let current = std::thread::current();
        let test = current.name().unwrap();
        let mut child = Command::new(&image)
            .args(["--exact", test])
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
            current_name,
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
        assert!(snapshot_in(&other_root, caller, row(), query_only, current_name).is_empty());
        let blocked = snapshot_in(root, caller, row(), denied_wait, current_name);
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
        let unchanged = |pid: u32| -> io::Result<Option<String>> {
            Ok(rows()
                .into_iter()
                .find(|(id, _, _)| *id == pid)
                .map(|(_, _, name)| name))
        };
        let blockers = snapshot_in(root.path(), 1, rows(), denied, unchanged);
        assert_eq!(blockers.iter().map(|b| b.pid).collect::<Vec<_>>(), [2, 4]);
        assert!(format_blockers(&blockers).contains("could not inspect SIDENOTE.exe (PID 2)"));
        let unavailable_root = root.path().join("missing");
        assert_eq!(
            snapshot_in(&unavailable_root, 1, rows(), denied, unchanged).len(),
            2
        );
    }

    #[test]
    fn path_normalization_handles_verbatim_short_names_slashes_and_casing() {
        let root = Path::new(r"C:\Northwind\current");
        let inside = |image, root_dir| in_app_directory(Path::new(image), Path::new(root_dir));
        assert!(inside(
            r"\\?\C:\Northwind\current\tools\worker.exe",
            r"C:\Northwind\current"
        ));
        assert!(inside(
            r"C:\Northwind\current\tools\worker.exe",
            r"\\?\C:\Northwind\current"
        ));
        assert!(inside(
            r"\\?\UNC\contoso\share\Northwind\current\worker.exe",
            r"\\CONTOSO\SHARE\northwind\current"
        ));
        assert!(inside(
            r"\\?\c:/NORTHWIND/CURRENT\tools/./sub/../worker.exe",
            r"C:\Northwind\current"
        ));
        assert!(!inside(
            r"\\?\C:\Northwind\current-old\worker.exe",
            r"C:\Northwind\current"
        ));
        assert!(!inside(
            r"C:\Northwind\current\..\current-old\worker.exe",
            r"C:\Northwind\current"
        ));
        assert!(!inside(r"C:\Northwind\current", r"C:\Northwind\current"));
        assert!(!inside(
            r"\\?\C:\Northwind\current-pkg\sidenote.exe",
            r"C:\Northwind\current"
        ));
        let volume = r"\\?\Volume{01234567-89ab-cdef-0123-456789abcdef}\Northwind\current";
        assert!(inside(
            r"\\?\Volume{01234567-89ab-cdef-0123-456789abcdef}\Northwind\current\worker.exe",
            volume
        ));
        assert!(!inside(
            r"\\?\Volume{01234567-89ab-cdef-0123-456789abcdef}\Northwind\current\worker.exe",
            r"C:\Northwind\current"
        ));
        let expanded = normalize_path(Path::new(r"c:/NORTHW~1/current\sidenote.exe"), |path| {
            if same_name(path.as_os_str(), OsStr::new(r"c:\NORTHW~1\current")) {
                Ok(PathBuf::from(r"\\?\C:\Northwind App\current"))
            } else {
                Err(io::ErrorKind::NotFound.into())
            }
        });
        assert_eq!(
            expanded,
            PathBuf::from(r"C:\Northwind App\current\sidenote.exe")
        );
        assert!(in_app_directory(
            &expanded,
            Path::new(r"C:\Northwind App\current")
        ));
        let fallback = normalize_path(
            Path::new(r"\\?\C:/Northwind/current/./sub/../worker.exe"),
            |_| Err(io::ErrorKind::NotFound.into()),
        );
        assert_eq!(fallback, PathBuf::from(r"C:\Northwind\current\worker.exe"));
        assert!(in_app_directory(&fallback, root));
    }

    #[test]
    fn canonicalization_failure_keeps_process_inside_app_folder() {
        let caller = std::process::id();
        let root = Path::new(r"\\?\C:\Northwind\current");
        let kept = candidate(
            caller,
            caller.wrapping_add(1),
            "renamed-helper.exe".into(),
            || {
                inspect_with(
                    caller,
                    root,
                    open_process,
                    |_| Ok(PathBuf::from(r"C:/NORTHWIND/CURRENT/renamed-helper.exe")),
                    |_| Err(io::ErrorKind::NotFound.into()),
                )
            },
            || unreachable!(),
        );
        let blocker = kept.expect("process inside app folder must not be dropped");
        assert_eq!(blocker.pid, caller);
        assert_eq!(blocker.name, "renamed-helper.exe");
        assert!(blocker.process.is_some());

        let sibling = candidate(
            caller,
            caller.wrapping_add(1),
            "sidenote.exe".into(),
            || {
                inspect_with(
                    caller,
                    root,
                    open_process,
                    |_| Ok(PathBuf::from(r"C:\Northwind\current-old\sidenote.exe")),
                    |_| Err(io::ErrorKind::NotFound.into()),
                )
            },
            || unreachable!(),
        );
        assert!(sibling.is_none());
    }

    #[test]
    fn reused_pid_does_not_show_stale_snapshot_name_or_wait_on_live_pid() {
        let caller = std::process::id();
        let denied = |_, _| Err(io::ErrorKind::PermissionDenied.into());
        let root = Path::new(r"C:\Fabrikam\current");
        let listed = || [(2, 1, "SIDENOTE.exe".into())];
        let named = |current: fn(u32) -> io::Result<Option<String>>| {
            snapshot_in(root, 1, listed(), denied, current)
                .into_iter()
                .map(|b| b.name)
                .collect::<Vec<_>>()
        };
        assert!(named(|_| Ok(Some("contoso.exe".into()))).is_empty());
        assert!(named(|_| Ok(None)).is_empty());
        assert_eq!(
            named(|_| Ok(Some("sidenote-sync-worker.exe".into()))),
            ["sidenote-sync-worker.exe"]
        );
        assert_eq!(
            named(|_| Err(io::ErrorKind::PermissionDenied.into())),
            ["SIDENOTE.exe"]
        );

        let other_app = candidate(
            caller,
            caller.wrapping_add(1),
            "sidenote.exe".into(),
            || {
                inspect_with(
                    caller,
                    root,
                    open_process,
                    |_| Ok(PathBuf::from(r"C:\Contoso\other\other.exe")),
                    |_| Err(io::ErrorKind::NotFound.into()),
                )
            },
            || unreachable!(),
        );
        assert!(other_app.is_none());

        let now = Instant::now();
        let exited = Blocker {
            name: "sidenote.exe".into(),
            pid: caller,
            process: Some((1, Box::new(|| Ok(true)))),
        };
        let remaining = wait_released(vec![exited], now, || now, |_| unreachable!()).unwrap();
        assert!(remaining.is_empty());
    }

    #[test]
    fn wait_released_removes_exited_processes_in_one_pass() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        let calls = Arc::new(AtomicUsize::new(0));
        let make = |pid: u32, exited: bool| {
            let calls = Arc::clone(&calls);
            Blocker {
                name: format!("worker-{pid}.exe"),
                pid,
                process: Some((
                    u64::from(pid),
                    Box::new(move || {
                        calls.fetch_add(1, Ordering::Relaxed);
                        Ok(exited)
                    }),
                )),
            }
        };
        let now = Instant::now();
        let blockers = (0..8).map(|i| make(i + 10, i % 2 == 0)).collect();
        let survivors = wait_released(blockers, now, || now, |_| unreachable!()).unwrap();
        assert_eq!(calls.load(Ordering::Relaxed), 8);
        assert_eq!(
            survivors.iter().map(|b| b.pid).collect::<Vec<_>>(),
            [11, 13, 15, 17]
        );

        let failed = Blocker {
            name: "broken.exe".into(),
            pid: 99,
            process: Some((99, Box::new(|| Err(io::ErrorKind::PermissionDenied.into())))),
        };
        assert_eq!(
            wait_released(vec![failed], now, || now, |_| unreachable!())
                .err()
                .expect("expected release error")
                .kind(),
            io::ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn format_blockers_keeps_sidenote_visible_before_truncation() {
        let mut blockers: Vec<Blocker> = (0..BLOCKER_DISPLAY_LIMIT)
            .map(|i| Blocker {
                name: format!("helper-{i}.exe"),
                pid: 10 + i as u32,
                process: Some((1, Box::new(|| Ok(false)))),
            })
            .collect();
        blockers.push(Blocker {
            name: "sidenote.exe".into(),
            pid: 20,
            process: Some((1, Box::new(|| Ok(false)))),
        });
        let text = format_blockers(&blockers);
        assert!(text.contains("sidenote.exe (PID 20)"));
        assert!(text.contains("and 1 more"));
        assert!(
            text.contains("close its Sidenote MCP connection or other Sidenote command and retry.")
        );

        let helpers_only: Vec<Blocker> = (0..=BLOCKER_DISPLAY_LIMIT)
            .map(|i| Blocker {
                name: format!("helper-{i}.exe"),
                pid: 30 + i as u32,
                process: Some((1, Box::new(|| Ok(false)))),
            })
            .collect();
        let text = format_blockers(&helpers_only);
        assert!(text.contains("and 1 more"));
        assert!(text.contains("close the listed programs and retry."));
        assert!(!text.contains("MCP connection"));
    }
}
