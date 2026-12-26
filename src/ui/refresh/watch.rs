use super::coalesce::Hint;
use notify::{RecursiveMode, Watcher};
use sidenote::core;
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

#[derive(Clone)]
pub(super) struct Roots {
    pub(super) state: PathBuf,
    pub(super) meetings: PathBuf,
    pub(super) peers: PathBuf,
    pub(super) captures: Vec<PathBuf>,
}

impl Roots {
    pub(super) fn current() -> Self {
        Self {
            state: core::state_dir(),
            meetings: core::meetings_dir(),
            peers: core::peers_dir(),
            captures: core::annotations::annotation_roots(),
        }
    }

    pub(super) fn all(&self) -> Vec<&Path> {
        [
            self.state.as_path(),
            self.meetings.as_path(),
            self.peers.as_path(),
        ]
        .into_iter()
        .chain(self.captures.iter().map(PathBuf::as_path))
        .collect()
    }
}

#[derive(Default)]
pub(super) struct Registry {
    recursive: BTreeSet<PathBuf>,
    parents: BTreeSet<PathBuf>,
}

impl Registry {
    pub(super) fn sync(&mut self, watcher: &mut impl Watcher, roots: &Roots) -> notify::Result<()> {
        for (index, root) in roots.all().into_iter().enumerate() {
            let optional = index >= 3;
            if core::file_reads::directory(root) {
                if self.recursive.insert(root.to_path_buf())
                    && let Err(error) = watcher.watch(root, RecursiveMode::Recursive)
                {
                    self.recursive.remove(root);
                    if !optional {
                        return Err(error);
                    }
                }
            } else if self.recursive.remove(root) {
                let _ = watcher.unwatch(root);
            }
            let Some(parent) = existing_parent(root) else {
                continue;
            };
            let covered = self
                .recursive
                .iter()
                .any(|watched| parent.starts_with(watched));
            if !covered
                && self.parents.insert(parent.clone())
                && let Err(error) = watcher.watch(&parent, RecursiveMode::NonRecursive)
            {
                self.parents.remove(&parent);
                if !optional {
                    return Err(error);
                }
            }
        }
        Ok(())
    }
}

fn existing_parent(root: &Path) -> Option<PathBuf> {
    root.ancestors()
        .skip(1)
        .find(|path| core::file_reads::directory(path))
        .map(Path::to_path_buf)
}

fn metadata_path(path: &Path, state: &Path) -> bool {
    if relay_replica_path(path, state) || retained_blob_path(path, state) {
        return true;
    }
    let Some(extension) = path.extension().and_then(|extension| extension.to_str()) else {
        return true;
    };
    matches!(extension, "json" | "md" | "ndjson")
        || extension.eq_ignore_ascii_case("scrawl")
        || extension.eq_ignore_ascii_case("hexannotation")
        || path.file_name() == Some(std::ffi::OsStr::new("sidenote-part-baselines.bin"))
}

pub(super) fn retained_blob_path(path: &Path, state: &Path) -> bool {
    path.strip_prefix(state)
        .is_ok_and(|relative| relative.starts_with("state/retained-v1"))
}

fn relay_replica_path(path: &Path, state: &Path) -> bool {
    let relay = state.join("local").join("relay");
    let Some(parent) = path.parent() else {
        return false;
    };
    parent == relay
        && matches!(
            path.file_name().and_then(|name| name.to_str()),
            Some("replica.sqlite" | "replica.sqlite-wal")
        )
}

pub(super) fn event_hint(path: &Path, roots: &Roots) -> Option<Hint> {
    let root_boundary = roots.all().iter().any(|root| root.starts_with(path));
    if !root_boundary && !metadata_path(path, &roots.state) {
        return None;
    }
    hint(path, roots)
}

pub(super) fn is_partial_path(path: &Path, state: &Path) -> bool {
    path.strip_prefix(state)
        .is_ok_and(|relative| relative.starts_with("local/notes-partial"))
}

fn hint(path: &Path, roots: &Roots) -> Option<Hint> {
    if roots.state.starts_with(path)
        || roots.meetings.starts_with(path)
        || roots.peers.starts_with(path)
    {
        return Some(Hint::AllRoots);
    }
    if roots.captures.iter().any(|root| root.starts_with(path)) {
        return Some(Hint::Root(roots.state.clone()));
    }
    if path.starts_with(&roots.meetings) {
        return Some(Hint::AllRoots);
    }
    if is_partial_path(path, &roots.state) {
        return None;
    }
    if meeting_state_path(path, &roots.state) {
        return Some(Hint::Root(roots.meetings.clone()));
    }
    if path.starts_with(&roots.state)
        || path.starts_with(&roots.peers)
        || roots.captures.iter().any(|root| path.starts_with(root))
    {
        return Some(Hint::Root(roots.state.clone()));
    }
    None
}

fn meeting_state_path(path: &Path, state: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(state) else {
        return false;
    };
    relative == Path::new("local/deleted-meeting-ids.json")
        || [
            "local/meeting-inputs",
            "local/meeting-parts",
            "local/notes-jobs",
            "local/draft-summaries",
            "local/recording-guard",
        ]
        .iter()
        .any(|root| relative.starts_with(root))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hints_follow_the_metadata_scopes() {
        let roots = Roots {
            state: PathBuf::from("/state"),
            meetings: PathBuf::from("/meetings"),
            peers: PathBuf::from("/peers"),
            captures: vec![PathBuf::from("/captures")],
        };
        assert!(matches!(
            event_hint(
                Path::new("/state/local/meeting-inputs/1/manifest.json"),
                &roots
            ),
            Some(Hint::Root(ref root)) if root == &roots.meetings
        ));
        assert!(matches!(
            event_hint(Path::new("/meetings/1/manifest.json"), &roots),
            Some(Hint::AllRoots)
        ));
        assert!(matches!(
            event_hint(Path::new("/peers/device/1/manifest.json"), &roots),
            Some(Hint::Root(ref root)) if root == &roots.state
        ));
        assert!(matches!(
            event_hint(Path::new("/state/memory/memory.json"), &roots),
            Some(Hint::Root(ref root)) if root == &roots.state
        ));
        assert!(matches!(
            event_hint(Path::new("/"), &roots),
            Some(Hint::AllRoots)
        ));
        assert!(event_hint(Path::new("/outside/file.json"), &roots).is_none());
        assert!(event_hint(Path::new("/state/local/notes-partial/1.json"), &roots).is_none());
        assert!(metadata_path(
            Path::new("/state/memory/memory.json"),
            &roots.state
        ));
        assert!(metadata_path(
            Path::new("/captures/one.scrawl"),
            &roots.state
        ));
        assert!(metadata_path(
            Path::new("/captures/two.hexannotation"),
            &roots.state
        ));
        assert!(matches!(
            event_hint(Path::new("/captures/one.scrawl/scrawl.json"), &roots),
            Some(Hint::Root(ref root)) if root == &roots.state
        ));
        assert!(matches!(
            event_hint(Path::new("/captures/one.scrawl"), &roots),
            Some(Hint::Root(ref root)) if root == &roots.state
        ));
        assert!(matches!(
            event_hint(Path::new("/captures"), &roots),
            Some(Hint::Root(ref root)) if root == &roots.state
        ));
        assert!(metadata_path(
            Path::new("/state/local/meeting-inputs/1/sidenote-part-baselines.bin"),
            &roots.state
        ));
        assert!(metadata_path(Path::new("/meetings/100-1"), &roots.state));
        assert!(!metadata_path(
            Path::new("/state/local/meeting-inputs/1/microphone.wav"),
            &roots.state
        ));
    }

    #[test]
    fn capture_parent_events_scope_background_while_meeting_events_stay_full() {
        let roots = Roots {
            state: PathBuf::from("/state"),
            meetings: PathBuf::from("/meetings"),
            peers: PathBuf::from("/peers"),
            captures: vec![PathBuf::from("/capture-parent/captures")],
        };
        for path in [
            Path::new("/capture-parent"),
            Path::new("/capture-parent/captures"),
        ] {
            assert!(
                matches!(
                    event_hint(path, &roots),
                    Some(Hint::Root(ref root)) if root == &roots.state
                ),
                "{path:?} did not produce a background-only hint"
            );
        }
        assert!(matches!(
            event_hint(Path::new("/meetings"), &roots),
            Some(Hint::AllRoots)
        ));
        assert!(matches!(
            event_hint(Path::new("/meetings/1/manifest.json"), &roots),
            Some(Hint::AllRoots)
        ));
        assert!(matches!(
            event_hint(Path::new("/"), &roots),
            Some(Hint::AllRoots)
        ));
    }

    #[test]
    fn relay_replica_database_events_are_scoped_to_the_state_root() {
        let roots = Roots {
            state: PathBuf::from("/state"),
            meetings: PathBuf::from("/meetings"),
            peers: PathBuf::from("/peers"),
            captures: vec![PathBuf::from("/captures")],
        };
        for file in ["replica.sqlite", "replica.sqlite-wal"] {
            let path = roots.state.join("local/relay").join(file);
            assert!(
                matches!(
                    event_hint(&path, &roots),
                    Some(Hint::Root(ref root)) if root == &roots.state
                ),
                "{path:?} did not produce a state-root hint"
            );
        }
        for path in [
            roots.state.join("local/relay/replica.sqlite-shm"),
            roots.state.join("local/relay/other.sqlite"),
            roots.state.join("local/relay/nested/replica.sqlite"),
            roots.state.join("memory/replica.sqlite"),
            roots.meetings.join("replica.sqlite"),
        ] {
            assert!(
                event_hint(&path, &roots).is_none(),
                "{path:?} unexpectedly produced a refresh hint"
            );
        }
    }

    #[test]
    fn retained_blob_events_are_scoped_to_the_state_root() {
        let roots = Roots {
            state: PathBuf::from("/state"),
            meetings: PathBuf::from("/meetings"),
            peers: PathBuf::from("/peers"),
            captures: vec![PathBuf::from("/captures")],
        };
        let hex = "0".repeat(64);
        let blob = roots
            .state
            .join("state/retained-v1/ab")
            .join(format!("{hex}.blob"));
        assert!(metadata_path(&blob, &roots.state));
        assert!(matches!(
            event_hint(&blob, &roots),
            Some(Hint::Root(ref root)) if root == &roots.state
        ));
        assert!(
            event_hint(
                &roots.state.join("state/other").join(format!("{hex}.blob")),
                &roots
            )
            .is_none()
        );
    }
}
