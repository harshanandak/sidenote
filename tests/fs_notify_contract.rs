#![cfg(any(target_os = "linux", windows))]

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use notify::event::ModifyKind;
use notify::{
    Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher, WatcherKind, recommended_watcher,
};

const TIMEOUT: Duration = Duration::from_secs(10);
type Hints = Receiver<notify::Result<Event>>;

fn watch_with(
    dir: &Path,
    create: impl FnOnce(Sender<notify::Result<Event>>) -> notify::Result<RecommendedWatcher>,
) -> notify::Result<(RecommendedWatcher, Hints)> {
    let (tx, rx) = mpsc::channel();
    let mut watcher = create(tx)?;
    watcher.watch(dir, RecursiveMode::NonRecursive)?;
    Ok((watcher, rx))
}

fn watch(dir: &Path) -> (RecommendedWatcher, Hints) {
    watch_with(dir, |tx| {
        // The callback forwards metadata only. It never opens any path in the event.
        recommended_watcher(move |event| {
            let _ = tx.send(event);
        })
    })
    .expect("start real filesystem watcher")
}

fn wait_for(hints: &Hints, description: &str, mut matches: impl FnMut(&Event) -> bool) {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        assert!(Instant::now() < deadline, "missing hint: {description}");
        let event = hints
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap_or_else(|err| panic!("missing hint: {description}: {err}"))
            .expect("watcher reported an error");
        if matches(&event) {
            return;
        }
    }
}

fn shutdown(watcher: RecommendedWatcher, hints: &Hints) {
    drop(watcher);
    // Only the backend's callback owns the sender. Disconnection shows the
    // backend released it, even if duplicate notifications were still queued.
    let deadline = Instant::now() + TIMEOUT;
    loop {
        assert!(Instant::now() < deadline, "watcher retained its callback");
        match hints.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(_) => {}
            Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => panic!("watcher retained its callback"),
        }
    }
}

fn checked_existing_parent(base: &Path, missing: &Path) -> io::Result<PathBuf> {
    for parent in missing
        .ancestors()
        .skip(1)
        .take_while(|parent| parent.starts_with(base))
    {
        match fs::symlink_metadata(parent) {
            Ok(metadata) if metadata.is_dir() && parent.canonicalize()? == parent => {
                return Ok(parent.to_path_buf());
            }
            Ok(_) => return Err(io::Error::other("watch parent is not a direct directory")),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::other("no existing watch parent inside fixture"))
}

#[test]
fn native_watcher_reports_file_lifecycle_and_shuts_down() {
    #[cfg(target_os = "linux")]
    let expected_kind = WatcherKind::Inotify;
    #[cfg(windows)]
    let expected_kind = WatcherKind::ReadDirectoryChangesWatcher;
    assert_eq!(RecommendedWatcher::kind(), expected_kind);

    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().canonicalize().unwrap();
    let (watcher, hints) = watch(&dir);
    let before = dir.join("fixture-before.txt");
    let after = dir.join("fixture-after.txt");

    drop(File::create(&before).unwrap());
    wait_for(&hints, "create", |event| {
        event.kind.is_create() && event.paths.contains(&before)
    });
    shutdown(watcher, &hints);

    // A fresh subscription cannot mistake a queued create-side update for the write.
    let (watcher, hints) = watch(&dir);
    OpenOptions::new()
        .append(true)
        .open(&before)
        .unwrap()
        .write_all(b"synthetic fixture\n")
        .unwrap();
    wait_for(&hints, "write", |event| {
        matches!(
            event.kind,
            EventKind::Modify(ModifyKind::Any | ModifyKind::Data(_))
        ) && event.paths.contains(&before)
    });

    fs::rename(&before, &after).unwrap();
    let (mut saw_before, mut saw_after) = (false, false);
    wait_for(&hints, "both rename paths", |event| {
        if matches!(event.kind, EventKind::Modify(ModifyKind::Name(_))) {
            saw_before |= event.paths.contains(&before);
            saw_after |= event.paths.contains(&after);
        }
        saw_before && saw_after
    });

    fs::remove_file(&after).unwrap();
    wait_for(&hints, "delete", |event| {
        event.kind.is_remove() && event.paths.contains(&after)
    });
    shutdown(watcher, &hints);
    temp.close().unwrap();
}

#[test]
fn checked_parent_watch_reports_missing_root_creation() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let parent = base.join("existing");
    let root = parent.join("missing-root");
    fs::create_dir(&parent).unwrap();
    assert_eq!(
        fs::symlink_metadata(&root).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );

    let checked = checked_existing_parent(&base, &root).unwrap();
    assert_eq!(checked, parent);
    let (mut watcher, hints) = watch(&checked);
    assert!(watcher.watch(&root, RecursiveMode::NonRecursive).is_err());

    fs::create_dir(&root).unwrap();
    wait_for(&hints, "create missing root", |event| {
        event.kind.is_create() && event.paths.contains(&root)
    });
    shutdown(watcher, &hints);
    temp.close().unwrap();
}

#[test]
fn watcher_creation_failure_is_returned_to_the_caller() {
    let temp = tempfile::tempdir().unwrap();
    let result = watch_with(temp.path(), |_| {
        Err(notify::Error::io(io::Error::other(
            "synthetic backend startup failure",
        )))
    });
    let Err(error) = result else {
        panic!("startup failure returned a live watcher");
    };
    assert!(matches!(
        error.kind,
        notify::ErrorKind::Io(ref err)
            if err.kind() == io::ErrorKind::Other
                && err.to_string() == "synthetic backend startup failure"
    ));
}
