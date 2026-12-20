#[path = "common/isolated_process.rs"]
mod isolated_process;

use sidenote::core::knowledge_index::{KnowledgeIndex, RefreshLock};
use std::{
    fs::{self, File, TryLockError},
    path::{Path, PathBuf},
};

fn open_lock(state: &Path) -> File {
    let lock = KnowledgeIndex::path_in(state).with_file_name("refresh.lock");
    File::options().read(true).write(true).open(lock).unwrap()
}

#[test]
fn refresh_lock_excludes_another_process_until_drop() {
    const NAME: &str = "refresh_lock_excludes_another_process_until_drop";
    const CHILD: &str = "SIDENOTE_TEST_REFRESH_LOCK_CHILD";

    if std::env::var(CHILD).as_deref() == Ok(NAME) {
        let state = sidenote::core::state_dir();
        let (owner, held): (PathBuf, bool) =
            serde_json::from_slice(&fs::read(state.join("probe.json")).unwrap()).unwrap();
        let file = open_lock(&owner);
        if held {
            assert!(matches!(file.try_lock(), Err(TryLockError::WouldBlock)));
        } else {
            file.try_lock().unwrap();
        }
        drop(file);
        let attempt = RefreshLock::try_acquire(&KnowledgeIndex::path_in(&owner)).unwrap();
        assert_eq!(attempt.is_none(), held);
        let independent = open_lock(&state);
        independent.try_lock().unwrap();
        isolated_process::acknowledge_pass();
        return;
    }

    let owner = tempfile::tempdir().unwrap();
    let probe = |held: bool| {
        assert!(isolated_process::run(CHILD, NAME, |state| {
            let other = KnowledgeIndex::path_in(state).with_file_name("refresh.lock");
            fs::create_dir_all(other.parent().unwrap()).unwrap();
            File::create_new(other).unwrap();
            let request = serde_json::to_vec(&(owner.path(), held)).unwrap();
            fs::write(state.join("probe.json"), request).unwrap();
        }));
    };
    let guard = RefreshLock::acquire(&KnowledgeIndex::path_in(owner.path())).unwrap();
    probe(true);
    drop(guard);
    probe(false);
    let guard = RefreshLock::try_acquire(&KnowledgeIndex::path_in(owner.path()))
        .unwrap()
        .unwrap();
    probe(true);
    drop(guard);
    probe(false);
}

#[test]
fn try_acquire_reports_directory_errors_as_errors() {
    let root = tempfile::tempdir().unwrap();
    let path = KnowledgeIndex::path_in(root.path());
    File::create_new(path.parent().unwrap()).unwrap();
    assert!(RefreshLock::try_acquire(&path).is_err());
}
