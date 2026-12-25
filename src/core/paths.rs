//! Process-wide folder overrides, installed before any worker or UI starts.
use std::{ffi::OsString, path::PathBuf, sync::OnceLock};

#[derive(Default)]
struct Paths {
    data: Option<PathBuf>,
    meetings: Option<PathBuf>,
    peers: Option<PathBuf>,
    read_only: bool,
    scene: bool,
}
static PATHS: OnceLock<Paths> = OnceLock::new();
thread_local! {static READ_ONLY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };}
thread_local! {
    static TEST_SCOPED: std::cell::RefCell<Option<TestScopedPaths>> =
        const { std::cell::RefCell::new(None) };
}
#[doc(hidden)]
pub type TestScopedPaths = (Option<PathBuf>, Option<PathBuf>, Option<PathBuf>);
#[doc(hidden)]
pub fn set_test_scoped_paths(paths: TestScopedPaths) -> Option<TestScopedPaths> {
    TEST_SCOPED.with(|scoped| scoped.borrow_mut().replace(paths))
}
#[doc(hidden)]
pub fn restore_test_scoped_paths(previous: Option<TestScopedPaths>) {
    TEST_SCOPED.with(|scoped| *scoped.borrow_mut() = previous);
}
fn test_scoped(slot: usize) -> Option<Option<PathBuf>> {
    TEST_SCOPED.with(|scoped| {
        scoped.borrow().as_ref().map(|paths| match slot {
            0 => paths.0.clone(),
            1 => paths.1.clone(),
            _ => paths.2.clone(),
        })
    })
}

pub(crate) struct ReadOnlyScope(bool, std::marker::PhantomData<std::rc::Rc<()>>);
impl ReadOnlyScope {
    pub(crate) fn begin(enabled: bool) -> Self {
        Self(
            READ_ONLY.with(|mode| mode.replace(mode.get() || enabled)),
            Default::default(),
        )
    }
}
impl Drop for ReadOnlyScope {
    fn drop(&mut self) {
        READ_ONLY.with(|mode| mode.set(self.0));
    }
}

/// Confine synthetic proof paths, including fresh descendants, to a named OS temp folder.
#[doc(hidden)]
pub fn is_proof_path(path: &std::path::Path, name: &str) -> bool {
    let Ok(temp) = std::env::temp_dir().canonicalize() else {
        return false;
    };
    resolved_path(path).is_some_and(|resolved| resolved.starts_with(temp.join(name)))
}

fn resolved_path(path: &std::path::Path) -> Option<PathBuf> {
    if path
        .components()
        .any(|c| c == std::path::Component::ParentDir)
    {
        return None;
    }
    let mut missing = Vec::new();
    let mut ancestor = path;
    loop {
        match ancestor.canonicalize() {
            Ok(mut resolved) => {
                for part in missing.into_iter().rev() {
                    resolved.push(part);
                }
                return Some(resolved);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let (Some(part), Some(parent)) = (ancestor.file_name(), ancestor.parent()) else {
                    return None;
                };
                missing.push(part);
                ancestor = parent;
            }
            Err(_) => return None,
        }
    }
}

pub fn scene_isolated() -> bool {
    PATHS.get().is_some_and(|paths| paths.scene)
}

pub fn configure_paths(args: &[OsString]) -> Result<(), String> {
    let paths = parse_paths(args, crate::env_var)?;
    PATHS
        .set(paths)
        .map_err(|_| "Folder overrides were already configured".into())
}

/// Overrides are made absolute here, once: file watchers report absolute event paths, so a
/// relative root would never match them.
fn parse_paths(args: &[OsString], env: impl Fn(&str) -> Option<OsString>) -> Result<Paths, String> {
    let env_path = |name: &str| env(name).filter(|s| !s.is_empty()).map(PathBuf::from);
    let mut paths = Paths {
        scene: args.iter().any(|arg| arg == "--scene"),
        ..Default::default()
    };
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let slot = match arg.to_str() {
            Some("--data-dir") => &mut paths.data,
            Some("--meetings-dir") => &mut paths.meetings,
            Some("--peers-dir") => &mut paths.peers,
            Some("--mcp") => {
                paths.read_only = true;
                continue;
            }
            _ => continue,
        };
        let value = args
            .next()
            .filter(|a| !a.is_empty() && !a.to_string_lossy().starts_with("--"))
            .ok_or("Folder flags require a path argument")?;
        *slot = Some(PathBuf::from(value));
    }
    if paths.scene {
        let error = "Scenes require an isolated --data-dir outside the normal Sidenote folders";
        let root = paths.data.as_ref().ok_or(error)?;
        paths
            .meetings
            .get_or_insert_with(|| root.join("hex/meetings"));
        paths.peers.get_or_insert_with(|| root.join("peers"));
        for path in [&paths.data, &paths.meetings, &paths.peers]
            .into_iter()
            .flatten()
        {
            let resolved =
                resolved_path(&std::path::absolute(path).map_err(|_| error)?).ok_or(error)?;
            for name in [
                "sidenote",
                "hex-meetings",
                "hex/meetings",
                "sidenote-peers",
                "hex-meetings-peers",
            ] {
                let normal = crate::platform::data_home().join(name);
                if resolved.starts_with(resolved_path(&normal).ok_or(error)?) {
                    return Err(error.into());
                }
            }
        }
    }
    if paths.data.is_none() {
        paths.data = env_path("SIDENOTE_DATA_DIR").or_else(|| env_path("SIDENOTE_STATE_DIR"));
    }
    paths.meetings = paths.meetings.or_else(|| env_path("SIDENOTE_HEX_DIR"));
    paths.peers = paths.peers.or_else(|| env_path("SIDENOTE_PEERS_DIR"));
    for slot in [&mut paths.data, &mut paths.meetings, &mut paths.peers] {
        if let Some(path) = slot.take() {
            *slot = Some(
                std::path::absolute(&path)
                    .map_err(|e| format!("Could not resolve folder {}: {e}", path.display()))?,
            );
        }
    }
    Ok(paths)
}
#[cfg(not(test))]
fn env_path(name: &str) -> Option<PathBuf> {
    crate::env_var(name)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}
pub(super) fn read_only() -> bool {
    READ_ONLY.with(|mode| mode.get())
        || super::file_reads::refreshing()
        || PATHS.get().is_some_and(|p| p.read_only)
}
pub(super) fn data() -> Option<PathBuf> {
    if let Some(Some(path)) = test_scoped(0) {
        return Some(path);
    }
    #[cfg(test)]
    {
        #[cfg(all(target_os = "linux", feature = "asr-runtime"))]
        if let Some(root) = std::env::var_os("SIDENOTE_L7_ROOT") {
            return Some(root.into());
        }
        Some(crate::test_home().join("state"))
    }
    #[cfg(not(test))]
    {
        PATHS
            .get()
            .and_then(|p| p.data.clone())
            .or_else(|| env_path("SIDENOTE_DATA_DIR"))
            .or_else(|| env_path("SIDENOTE_STATE_DIR"))
    }
}
pub(super) fn meetings() -> Option<PathBuf> {
    if let Some(Some(path)) = test_scoped(1) {
        return Some(path);
    }
    #[cfg(test)]
    {
        Some(crate::test_home().join("meetings"))
    }
    #[cfg(not(test))]
    {
        let meetings = PATHS
            .get()
            .and_then(|p| p.meetings.clone())
            .or_else(|| env_path("SIDENOTE_HEX_DIR"));
        #[cfg(not(windows))]
        let meetings = meetings.or_else(|| data().map(|p| p.join("hex/meetings")));
        meetings
    }
}
pub(super) fn peers() -> Option<PathBuf> {
    if let Some(Some(path)) = test_scoped(2) {
        return Some(path);
    }
    #[cfg(test)]
    {
        Some(crate::test_home().join("peers"))
    }
    #[cfg(not(test))]
    {
        PATHS
            .get()
            .and_then(|p| p.peers.clone())
            .or_else(|| env_path("SIDENOTE_PEERS_DIR"))
            // An isolated data directory must never accidentally read the owner's peer meetings.
            .or_else(|| data().map(|p| p.join("peers")))
    }
}

pub(super) fn appdata_dir(name: &str, legacy: &str) -> PathBuf {
    let root = crate::platform::data_home();
    prefer_legacy_path(root.join(name), root.join(legacy))
}

/// Keep legacy paths in place: Syncthing shares and scheduled jobs may point at them.
pub(super) fn prefer_legacy_path(current: PathBuf, old: PathBuf) -> PathBuf {
    if !current.exists() && old.exists() {
        old
    } else {
        current
    }
}

#[cfg(test)]
mod tests {
    use super::{is_proof_path, parse_paths};
    use std::{ffi::OsString, path::PathBuf};

    fn parse(args: &[&str], env: &[(&str, &str)]) -> super::Paths {
        let args: Vec<OsString> = args.iter().map(OsString::from).collect();
        parse_paths(&args, |name| {
            env.iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| OsString::from(v))
        })
        .unwrap()
    }

    #[test]
    fn scenes_require_explicit_isolated_data_before_startup() {
        let args = [OsString::from("--scene"), OsString::from("live")];
        for inherited in [None, Some(OsString::from("inherited"))] {
            let result = parse_paths(&args, |_| inherited.clone());
            assert!(matches!(result, Err(message) if message.contains("--data-dir")));
        }
        let root = tempfile::tempdir().unwrap();
        let mut args = args.to_vec();
        args.extend([OsString::from("--data-dir"), root.path().into()]);
        let paths = parse_paths(&args, |_| None).unwrap();
        assert_eq!(paths.data.as_deref(), Some(root.path()));
        assert_eq!(paths.meetings, Some(root.path().join("hex/meetings")));
        args[3] = crate::platform::data_home()
            .join("sidenote")
            .into_os_string();
        assert!(parse_paths(&args, |_| None).is_err());
    }

    fn assert_scene_rejects(flag: &str, folder: &str) {
        let root = tempfile::tempdir().unwrap();
        let args = [
            "--scene".into(),
            "live".into(),
            "--data-dir".into(),
            root.path().into(),
            flag.into(),
            crate::platform::data_home().join(folder).into_os_string(),
        ];
        assert!(parse_paths(&args, |_| None).is_err());
    }

    #[test]
    fn scenes_reject_normal_meetings_dir() {
        let _scoped = crate::test_paths::scoped();
        assert_scene_rejects("--meetings-dir", "hex/meetings");
    }

    #[test]
    fn scenes_reject_normal_peers_dir() {
        let _scoped = crate::test_paths::scoped();
        for folder in ["sidenote-peers", "hex-meetings-peers"] {
            assert_scene_rejects("--peers-dir", folder);
        }
    }

    #[test]
    fn relative_flags_become_absolute_under_the_current_directory() {
        let cwd = std::env::current_dir().unwrap();
        let paths = parse(
            &[
                "--data-dir",
                "rel-data/state",
                "--meetings-dir",
                "rel-meetings",
                "--peers-dir",
                "rel-peers",
            ],
            &[],
        );
        assert_eq!(paths.data, Some(cwd.join("rel-data/state")));
        assert_eq!(paths.meetings, Some(cwd.join("rel-meetings")));
        assert_eq!(paths.peers, Some(cwd.join("rel-peers")));
        assert!(paths.data.unwrap().starts_with(&cwd));
    }

    #[test]
    fn relative_env_values_become_absolute() {
        let cwd = std::env::current_dir().unwrap();
        let paths = parse(
            &[],
            &[
                ("SIDENOTE_DATA_DIR", "env-data"),
                ("SIDENOTE_HEX_DIR", "env-meetings"),
                ("SIDENOTE_PEERS_DIR", "env-peers"),
            ],
        );
        assert_eq!(paths.data, Some(cwd.join("env-data")));
        assert_eq!(paths.meetings, Some(cwd.join("env-meetings")));
        assert_eq!(paths.peers, Some(cwd.join("env-peers")));
    }

    #[test]
    fn absolute_paths_are_unchanged_and_need_not_exist() {
        let missing: PathBuf = std::env::temp_dir().join("paths-test-missing/never/created");
        assert!(!missing.exists());
        let paths = parse(&["--data-dir", missing.to_str().unwrap()], &[]);
        assert_eq!(paths.data, Some(missing));
    }

    #[test]
    fn proof_paths_resolve_temp_aliases_and_confine_fresh_descendants() {
        let temp = std::env::temp_dir();
        for base in [temp.clone(), temp.canonicalize().unwrap()] {
            assert!(is_proof_path(
                &base.join("areas-proof/fresh/data"),
                "areas-proof"
            ));
            assert!(!is_proof_path(
                &base.join("areas-proof-other/data"),
                "areas-proof"
            ));
            assert!(!is_proof_path(
                &base.join("areas-proof/../outside"),
                "areas-proof"
            ));
        }
    }
}
