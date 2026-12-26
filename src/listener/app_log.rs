use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::Path,
};

const LIMIT: usize = 2 * 1024 * 1024;

#[cfg(feature = "desktop")]
pub(crate) fn startup(message: &str) {
    super::log_process(message);
    maintain();
}

pub(super) fn maintain() {
    let _ = rotate(&crate::core::log_path(), LIMIT);
}

fn open(path: &Path, append: bool, create: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options
        .read(true)
        .append(append)
        .write(!append)
        .create(create);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    #[cfg(unix)]
    let regular = {
        use std::os::unix::fs::MetadataExt;
        let meta = file.metadata()?;
        meta.is_file() && meta.nlink() == 1
    };
    #[cfg(windows)]
    let regular = {
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        let info = crate::core::meeting_delete::windows_file_info(&file)?;
        info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT == 0
            && info.nNumberOfLinks == 1
            && file.metadata()?.is_file()
    };
    if !regular {
        return Err(io::Error::other("invalid log file"));
    }
    Ok(file)
}

pub(crate) fn append(path: &Path, line: &str) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut file = open(path, true, true)?;
    file.lock()?;
    file.write_all(line.as_bytes())
}

fn replace(file: &mut File, bytes: &[u8]) -> io::Result<()> {
    file.rewind()?;
    file.write_all(bytes)?;
    file.set_len(bytes.len() as u64)
}

/// Keep the active inode stable for writers already waiting on its lock.
fn rotate(path: &Path, limit: usize) -> io::Result<()> {
    if fs::symlink_metadata(path)?.len() <= limit as u64 {
        return Ok(());
    }
    let mut current = open(path, false, false)?;
    current.try_lock()?;
    let len = current.metadata()?.len();
    if len <= limit as u64 {
        return Ok(());
    }
    let mut old = open(&path.with_extension("log.old"), false, true)?;
    old.try_lock()?;
    let start = len.saturating_sub((2 * limit + 1) as u64);
    current.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    current.read_to_end(&mut bytes)?;
    let end = bytes.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    let bytes = &bytes[..end];
    let first_whole = |offset: usize| {
        if offset == 0 && start == 0 {
            return 0;
        }
        let from = offset.saturating_sub(1);
        bytes[from..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(end, |i| from + i + 1)
    };
    let prefix = bytes[..limit.min(end)]
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |i| i + 1);
    let split = prefix.max(first_whole(end.saturating_sub(limit)));
    let begin = first_whole(split.saturating_sub(limit));
    replace(&mut old, &bytes[begin..split])?;
    replace(&mut current, &bytes[split..])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn history(path: &Path) -> String {
        let mut history = fs::read_to_string(path.with_extension("log.old")).unwrap();
        history.push_str(&fs::read_to_string(path).unwrap());
        history
    }

    #[test]
    fn repeated_rotation_retains_recent_whole_records() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("sidenote.log");
        for i in 0..100 {
            let line = format!("{i:03}\n");
            append(&path, &line).unwrap();
            rotate(&path, 16).unwrap();
            assert!(fs::metadata(&path).unwrap().len() <= 16);
            assert!(fs::read_to_string(&path).unwrap().ends_with(&line));
        }
        assert!(fs::metadata(path.with_extension("log.old")).unwrap().len() <= 16);
        assert_eq!(history(&path), "092\n093\n094\n095\n096\n097\n098\n099\n");
    }

    #[test]
    fn busy_archive_defers_rotation_without_losing_appends() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("sidenote.log");
        let old = open(&path.with_extension("log.old"), false, true).unwrap();
        old.lock().unwrap();
        append(&path, "one\ntwo\nthree\n").unwrap();
        assert!(rotate(&path, 10).is_err());
        append(&path, "end\n").unwrap();
        drop(old);
        rotate(&path, 10).unwrap();
        assert_eq!(history(&path), "one\ntwo\nthree\nend\n");
    }

    #[test]
    fn concurrent_rotation_preserves_every_record_in_the_window() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("sidenote.log");
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            for id in ["A", "B"] {
                let path = &path;
                let barrier = &barrier;
                scope.spawn(move || {
                    barrier.wait();
                    for i in 0..32 {
                        let line = format!("{id}{i:02}\n");
                        append(path, &line).unwrap();
                        let _ = rotate(path, 128);
                    }
                });
            }
        });
        rotate(&path, 128).unwrap();
        let history = history(&path);
        assert_eq!(history.len(), 256);
        for id in ["A", "B"] {
            for i in 0..32 {
                let expected = format!("{id}{i:02}");
                assert_eq!(history.lines().filter(|line| *line == expected).count(), 1);
            }
        }
    }

    #[test]
    fn oversized_installation_discards_partial_first_record() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("sidenote.log");
        fs::write(&path, "discard this long record\none\ntwo\nthree\nend\n").unwrap();
        rotate(&path, 10).unwrap();
        assert_eq!(history(&path), "one\ntwo\nthree\nend\n");
    }

    #[cfg(unix)]
    #[test]
    fn refuses_symbolic_links_and_special_files() {
        use std::os::unix::{fs::symlink, net::UnixListener};
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("sidenote.log");
        let outside = root.path().join("outside");
        fs::write(&outside, "outside\n").unwrap();
        symlink(&outside, &path).unwrap();
        assert!(append(&path, "new\n").is_err());
        fs::remove_file(&path).unwrap();
        let _socket = UnixListener::bind(&path).unwrap();
        assert!(append(&path, "new\n").is_err());
        fs::remove_file(&path).unwrap();
        append(&path, "one\ntwo\n").unwrap();
        symlink(&outside, path.with_extension("log.old")).unwrap();
        assert!(rotate(&path, 4).is_err());
        assert_eq!(fs::read_to_string(outside).unwrap(), "outside\n");
    }

    #[test]
    fn refuses_links_for_both_files() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("sidenote.log");
        let outside = root.path().join("outside");
        fs::write(&outside, "outside\n").unwrap();
        fs::hard_link(&outside, &path).unwrap();
        assert!(append(&path, "new\n").is_err());
        assert!(rotate(&path, 4).is_err());
        fs::remove_file(&path).unwrap();
        append(&path, "one\ntwo\n").unwrap();
        fs::hard_link(&outside, path.with_extension("log.old")).unwrap();
        assert!(rotate(&path, 4).is_err());
        assert_eq!(fs::read_to_string(&outside).unwrap(), "outside\n");
        assert_eq!(fs::read_to_string(path).unwrap(), "one\ntwo\n");
    }
}
