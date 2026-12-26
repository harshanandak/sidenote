use super::{file_reads, store_io};
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::Path,
};

const LIMIT: usize = 1024 * 1024;

fn open(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).truncate(false).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    #[cfg(unix)]
    let links = std::os::unix::fs::MetadataExt::nlink(&meta);
    #[cfg(windows)]
    let links = super::meeting_delete::windows_file_info(&file)?.nNumberOfLinks;
    if !file_reads::regular(&meta) || links != 1 {
        return Err(store_io::linked_path());
    }
    Ok(file)
}

pub(crate) fn append(path: &Path, record: &[u8]) -> io::Result<()> {
    append_with(path, record, |temp, target| {
        temp.persist(target).map_err(|error| error.error)?;
        Ok(())
    })
}

fn append_with(
    path: &Path,
    record: &[u8],
    publish: impl FnOnce(tempfile::NamedTempFile, &Path) -> io::Result<()>,
) -> io::Result<()> {
    if record.len() > LIMIT {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let parent = store_io::checked_parent(path)?;
    let target = parent.path.join(name);
    let legacy = name == "hex-meeting-watch.log";
    let directory = if legacy {
        super::state_dir().join("logs")
    } else {
        path.with_file_name("logs")
    };
    let lock_path = directory.join("app-log.lock");
    let logs = store_io::checked_parent(&lock_path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let expected = if legacy {
            directory
        } else {
            parent.path.join("logs")
        }
        .symlink_metadata()?;
        let actual = logs.path.metadata()?;
        if (expected.dev(), expected.ino()) != (actual.dev(), actual.ino()) {
            return Err(store_io::linked_path());
        }
    }
    let lock = open(&logs.path.join("app-log.lock"))?;
    lock.lock()?;
    let mut file = open(&target)?;
    let len = file.metadata()?.len();
    if len >= (LIMIT - record.len()) as u64 {
        let room = (LIMIT / 2).saturating_sub(record.len());
        let rotate = || -> io::Result<()> {
            let mut temp = tempfile::NamedTempFile::new_in(&logs.path)?;
            if room > 0 {
                file.seek(SeekFrom::Start(len - room as u64 - 1))?;
                let mut tail = vec![0; room + 1];
                file.read_exact(&mut tail)?;
                if let Some(end) = tail.iter().position(|&byte| byte == b'\n') {
                    temp.write_all(&tail[end + 1..])?;
                }
            }
            temp.write_all(record)?;
            drop(file);
            publish(temp, &target)
        };
        if rotate().is_ok() {
            return Ok(());
        }
        file = open(&target)?;
    }
    file.seek(SeekFrom::End(0))?;
    file.write_all(record)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        process::Command,
        time::{Duration, Instant},
    };

    #[test]
    fn repeated_launches_keep_only_whole_newest_records() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        let previous = crate::core::set_test_scoped_paths((Some(state.clone()), None, None));
        for name in ["hex-meeting-watch.log", "sidenote.log"] {
            let path = root.path().join(name);
            let mut expected = std::collections::VecDeque::new();
            let mut size = 0;
            for launch in 0..80 {
                let line = format!(
                    "startup stage=process_start launch={launch} {}\n",
                    "é".repeat(16000)
                );
                append(&path, line.as_bytes()).unwrap();
                size += line.len();
                expected.push_back(line);
                if size >= LIMIT {
                    while size > LIMIT / 2 {
                        size -= expected.pop_front().unwrap().len();
                    }
                }
                assert_eq!(path.metadata().unwrap().len(), size as u64);
            }
            if name == "hex-meeting-watch.log" {
                assert!(state.join("logs/app-log.lock").is_file());
                assert!(!root.path().join("logs").exists());
            }
            assert_eq!(
                fs::read_to_string(path).unwrap(),
                expected.into_iter().collect::<String>()
            );
        }
        crate::core::restore_test_scoped_paths(previous);
    }

    #[test]
    fn short_records_do_not_rotate_again_after_reaching_limit() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("sidenote.log");
        fs::write(&path, "old\n".repeat(LIMIT / 4 - 1)).unwrap();
        let mut rotations = 0;
        for _ in 0..257 {
            append_with(&path, b"new\n", |temp, target| {
                rotations += 1;
                temp.persist(target).map_err(|error| error.error)?;
                Ok(())
            })
            .unwrap();
        }
        assert_eq!(rotations, 1);
        assert_eq!(
            fs::metadata(path).unwrap().len(),
            (LIMIT / 2 + 256 * 4) as u64
        );
    }

    #[test]
    fn failed_publish_preserves_history_and_still_appends() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("sidenote.log");
        let old = "old\n".repeat(LIMIT / 4);
        fs::write(&path, &old).unwrap();
        append_with(&path, b"new\n", |_, target| {
            assert_eq!(fs::read_to_string(target).unwrap(), old);
            Err(io::ErrorKind::PermissionDenied.into())
        })
        .unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), format!("{old}new\n"));
        append(&path, b"next\n").unwrap();
        assert!(path.metadata().unwrap().len() <= LIMIT as u64);
        assert!(fs::read_to_string(path).unwrap().ends_with("new\nnext\n"));
    }

    #[test]
    fn linked_log_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let outside = root.path().join("outside");
        let path = root.path().join("sidenote.log");
        fs::write(&outside, "original").unwrap();
        fs::hard_link(&outside, &path).unwrap();
        assert!(append(&path, b"bad\n").is_err());
        #[cfg(unix)]
        {
            fs::remove_file(&path).unwrap();
            std::os::unix::fs::symlink(&outside, &path).unwrap();
            assert!(append(&path, b"bad\n").is_err());
        }
        assert_eq!(fs::read_to_string(outside).unwrap(), "original");
    }

    #[test]
    fn two_processes_keep_every_recent_record_across_rotation() {
        const ROOT: &str = "SIDENOTE_APP_LOG_RACE_ROOT";
        const WRITER: &str = "SIDENOTE_APP_LOG_RACE_WRITER";
        if let Some(root) = std::env::var_os(ROOT) {
            let root = Path::new(&root);
            let writer = std::env::var(WRITER).unwrap();
            fs::write(root.join(&writer), []).unwrap();
            let deadline = Instant::now() + Duration::from_secs(10);
            while !(root.join("a").exists() && root.join("b").exists()) {
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(5));
            }
            for index in 0..32 {
                let line = format!("{writer}{index:02}\n");
                append(&root.join("sidenote.log"), line.as_bytes()).unwrap();
            }
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("sidenote.log");
        fs::write(&path, "old\n".repeat(LIMIT / 4)).unwrap();
        let mut children = ["a", "b"].map(|writer| {
            Command::new(std::env::current_exe().unwrap())
                .args(["--exact", std::thread::current().name().unwrap()])
                .env(ROOT, root.path())
                .env(WRITER, writer)
                .spawn()
                .unwrap()
        });
        for child in &mut children {
            assert!(child.wait().unwrap().success());
        }
        let data = fs::read_to_string(path).unwrap();
        let retained = LIMIT / 2 - 4;
        assert_eq!(data.len(), retained + 64 * 4);
        let (history, records) = data.split_at(retained);
        assert_eq!(history, "old\n".repeat(retained / 4));
        let mut lines = records.lines().collect::<Vec<_>>();
        lines.sort_unstable();
        let expected = ["a", "b"]
            .into_iter()
            .flat_map(|writer| (0..32).map(move |index| format!("{writer}{index:02}")))
            .collect::<Vec<_>>();
        assert_eq!(lines, expected);
    }
}
