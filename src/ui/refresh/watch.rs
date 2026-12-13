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
}

impl Roots {
    pub(super) fn current() -> Self {
        Self {
            state: core::state_dir(),
            meetings: core::meetings_dir(),
            peers: core::peers_dir(),
        }
    }

    pub(super) fn all(&self) -> [&Path; 3] {
        [&self.state, &self.meetings, &self.peers]
    }
}

#[derive(Default)]
pub(super) struct Registry {
    recursive: BTreeSet<PathBuf>,
    parents: BTreeSet<PathBuf>,
}

impl Registry {
    pub(super) fn sync(&mut self, watcher: &mut impl Watcher, roots: &Roots) -> notify::Result<()> {
        for root in roots.all() {
            if core::file_reads::directory(root) {
                if self.recursive.insert(root.to_path_buf())
                    && let Err(error) = watcher.watch(root, RecursiveMode::Recursive)
                {
                    self.recursive.remove(root);
                    return Err(error);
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
                return Err(error);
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

pub(super) fn metadata_path(path: &Path) -> bool {
    let Some(extension) = path.extension().and_then(|extension| extension.to_str()) else {
        return true;
    };
    matches!(extension, "json" | "md" | "ndjson")
        || path.file_name() == Some(std::ffi::OsStr::new("sidenote-part-baselines.bin"))
}

pub(super) fn hint(path: &Path, roots: &Roots) -> Option<Hint> {
    if roots.all().iter().any(|root| root.starts_with(path)) {
        return Some(Hint::AllRoots);
    }
    if path.starts_with(&roots.meetings) {
        return Some(Hint::AllRoots);
    }
    if meeting_state_path(path, &roots.state) {
        return Some(Hint::Root(roots.meetings.clone()));
    }
    if path.starts_with(&roots.state) || path.starts_with(&roots.peers) {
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
        };
        assert!(matches!(
            hint(Path::new("/state/local/meeting-inputs/1/manifest.json"), &roots),
            Some(Hint::Root(ref root)) if root == &roots.meetings
        ));
        assert!(matches!(
            hint(Path::new("/meetings/1/manifest.json"), &roots),
            Some(Hint::AllRoots)
        ));
        assert!(matches!(
            hint(Path::new("/peers/device/1/manifest.json"), &roots),
            Some(Hint::Root(ref root)) if root == &roots.state
        ));
        assert!(matches!(
            hint(Path::new("/state/memory/memory.json"), &roots),
            Some(Hint::Root(ref root)) if root == &roots.state
        ));
        assert!(matches!(hint(Path::new("/"), &roots), Some(Hint::AllRoots)));
        assert!(hint(Path::new("/outside/file.json"), &roots).is_none());
        assert!(metadata_path(Path::new("/state/memory/memory.json")));
        assert!(metadata_path(Path::new(
            "/state/local/meeting-inputs/1/sidenote-part-baselines.bin"
        )));
        assert!(metadata_path(Path::new("/meetings/100-1")));
        assert!(!metadata_path(Path::new(
            "/state/local/meeting-inputs/1/microphone.wav"
        )));
    }
}
