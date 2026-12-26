use super::{VERSION, exclusive_at};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process,
    sync::{OnceLock, mpsc},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::ERROR_SHARING_VIOLATION,
    Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE},
};

const MAX_FILE: u64 = 1024 * 1024;
const MAX_RECORD: usize = 8 * 1024;
const ACTIVE: &str = "velopack.log";
const ARCHIVE: &str = "velopack.log.old";
const LOCK: &str = "velopack.log.lock";
const QUEUE_LOCK: &str = "velopack.log.queue";
const QUEUE_CAPACITY: usize = 64;
// Reserve part of the caller's budget for scheduling and bookkeeping.
const CALLER_BUDGET: Duration = Duration::from_millis(100);
const ACK_WAIT: Duration = Duration::from_millis(CALLER_BUDGET.as_millis() as u64 * 3 / 4);

static WRITER: OnceLock<Option<Writer<bool>>> = OnceLock::new();

// Set before initialization in the isolated handoff test child.
#[cfg(test)]
pub(super) static HANDOFF_TEST_CHILD: OnceLock<()> = OnceLock::new();

fn ack_wait(deadline: Option<Instant>, now: impl FnOnce() -> Instant) -> Duration {
    deadline.map_or(ACK_WAIT, |end| {
        ACK_WAIT.min(end.saturating_duration_since(now()))
    })
}

struct Record<T> {
    line: String,
    ack: Option<mpsc::Sender<T>>,
}

struct Writer<T>(mpsc::SyncSender<Record<T>>);

impl<T: Send + 'static> Writer<T> {
    fn start(mut append: impl FnMut(&[u8]) -> T + Send + 'static) -> io::Result<Self> {
        let (queue, records) = mpsc::sync_channel::<Record<T>>(QUEUE_CAPACITY);
        thread::Builder::new()
            .name("update-log".into())
            .spawn(move || {
                for Record { line, ack } in records {
                    let result = append(line.as_bytes());
                    if let Some(ack) = ack {
                        let _ = ack.send(result);
                    }
                }
            })?;
        Ok(Self(queue))
    }

    fn record(&self, line: String, wait_for_write: bool, deadline: Option<Instant>) -> Option<T> {
        if line.len() > MAX_RECORD {
            return None;
        }
        let (ack, receipt) = if wait_for_write {
            let (ack, receipt) = mpsc::channel();
            (Some(ack), Some(receipt))
        } else {
            (None, None)
        };
        if self.0.try_send(Record { line, ack }).is_ok()
            && let Some(receipt) = receipt
        {
            #[cfg(test)]
            if HANDOFF_TEST_CHILD.get().is_some() {
                return receipt.recv().ok();
            }
            return receipt.recv_timeout(ack_wait(deadline, Instant::now)).ok();
        }
        None
    }
}

pub(super) fn init(root: PathBuf) {
    WRITER.get_or_init(|| {
        let directory = root.join("logs");
        Writer::start(move |record| append_record(&directory, record).is_ok()).ok()
    });
}

pub(super) fn record(line: String, wait_for_write: bool) {
    let _ = record_with_deadline(line, wait_for_write, None);
}

pub(super) fn record_until(line: String, deadline: Instant) {
    let _ = record_with_deadline(line, true, Some(deadline));
}

fn record_with_deadline(
    line: String,
    wait_for_write: bool,
    deadline: Option<Instant>,
) -> Option<bool> {
    WRITER
        .get()?
        .as_ref()?
        .record(line, wait_for_write, deadline)
}

#[cfg(test)]
pub(super) fn handoff_test_record(target: &semver::Version) -> Option<bool> {
    record_with_deadline(
        event_line("handoff_started", Some(target), None),
        true,
        None,
    )
}

pub(super) fn event(
    phase: &'static str,
    target: Option<&semver::Version>,
    os_error: Option<i32>,
    wait_for_write: bool,
) {
    record(event_line(phase, target, os_error), wait_for_write);
}

pub(super) fn event_until(phase: &'static str, reason: &'static str, deadline: Instant) {
    let line = event_line(phase, None, None);
    record_until(format!("{} reason={reason}\n", line.trim_end()), deadline);
}

fn event_line(
    phase: &'static str,
    target: Option<&semver::Version>,
    os_error: Option<i32>,
) -> String {
    let target = target.map(ToString::to_string);
    let os_error = os_error.map(|code| code.to_string());
    format!(
        "phase={phase} pid={} current={VERSION} target={} os_error={}\n",
        process::id(),
        target.as_deref().unwrap_or("-"),
        os_error.as_deref().unwrap_or("-"),
    )
}

pub(super) fn queue_lock(directory: &Path) -> io::Result<File> {
    fs::create_dir_all(directory)?;
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        // Keep the lock file in place while writers are using it.
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(directory.join(QUEUE_LOCK))?;
    #[cfg(test)]
    if HANDOFF_TEST_CHILD.get().is_some() {
        assert!(matches!(file.try_lock(), Err(fs::TryLockError::WouldBlock)));
        fs::write(directory.join("handoff-ready"), b"R")?;
    }
    // Only the background writer waits for the lock. Callers have their own ack deadline.
    file.lock()?;
    Ok(file)
}

fn legacy_lock(
    directory: &Path,
    now: impl Fn() -> Instant,
    mut sleep: impl FnMut(Duration),
) -> io::Result<File> {
    let deadline = now() + Duration::from_millis(50);
    let path = directory.join(LOCK);
    loop {
        match exclusive_at(&path) {
            Err(error) if error.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32) => {
                let remaining = deadline.saturating_duration_since(now());
                if remaining.is_zero() {
                    return Err(error);
                }
                sleep(Duration::from_millis(5).min(remaining));
            }
            result => return result,
        }
    }
}

fn append_record(directory: &Path, record: &[u8]) -> io::Result<()> {
    append_record_with_legacy_lock(directory, record, |directory| {
        legacy_lock(directory, Instant::now, thread::sleep)
    })
}

fn append_record_with_legacy_lock(
    directory: &Path,
    record: &[u8],
    acquire: impl FnOnce(&Path) -> io::Result<File>,
) -> io::Result<()> {
    if record.len() > MAX_RECORD {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    // Release the legacy handle before admitting the next queued writer.
    let _queue = queue_lock(directory)?;
    let _legacy = acquire(directory)?;
    append_locked(directory, record, File::write_all)
}

fn append_locked(
    directory: &Path,
    record: &[u8],
    write: impl FnOnce(&mut File, &[u8]) -> io::Result<()>,
) -> io::Result<()> {
    let active = directory.join(ACTIVE);
    let open = || {
        OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .open(&active)
    };
    let mut file = open()?;
    let mut len = file.metadata()?.len();
    let mut separator = false;
    let size = len.saturating_add(record.len() as u64);
    if len > 0 && size <= MAX_FILE {
        file.seek(SeekFrom::End(-1))?;
        let mut last = [0];
        file.read_exact(&mut last)?;
        separator = last != [b'\n'];
    }
    if size > MAX_FILE || (size == MAX_FILE && separator) {
        drop(file);
        if len > MAX_FILE {
            fs::remove_file(&active)?;
        } else {
            fs::rename(&active, directory.join(ARCHIVE))?;
        }
        file = open()?;
        len = 0;
        separator = false;
    }
    let prefix = if separator {
        file.write_all(b"\n")
    } else {
        Ok(())
    };
    prefix
        .and_then(|()| write(&mut file, record))
        .inspect_err(|_| {
            let _ = OpenOptions::new()
                .write(true)
                .open(&active)
                .and_then(|file| file.set_len(len));
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    const ROOT: &str = "SIDENOTE_TEST_UPDATE_LOG_ROOT";
    const WRITER: &str = "SIDENOTE_TEST_UPDATE_LOG_WRITER";
    fn child(test: &str, root: &Path) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .arg("--exact")
            .arg(format!(
                "updates::implementation::log_writer::tests::{test}"
            ))
            .arg("--nocapture")
            .env(ROOT, root)
            .env("LOCALAPPDATA", root);
        command
    }

    #[test]
    fn acknowledgement_wait_respects_the_caller_deadline() {
        let now = Instant::now();
        let shorter = Duration::from_millis(20);
        assert_eq!(ACK_WAIT, Duration::from_millis(75));
        assert_eq!(ack_wait(None, || now), ACK_WAIT);
        assert_eq!(ack_wait(Some(now + CALLER_BUDGET), || now), ACK_WAIT);
        assert_eq!(ack_wait(Some(now + shorter), || now), shorter);
        assert_eq!(ack_wait(Some(now), || now + shorter), Duration::ZERO);
    }

    #[test]
    fn logger_returns_while_writer_is_stalled() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().to_path_buf();
        let (entered, blocked) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        let (written, completed) = mpsc::channel();
        let writer = Writer::start(move |record| {
            entered.send(()).unwrap();
            if resume.recv().is_ok() {
                written.send(append_record(&directory, record)).unwrap();
            }
        })
        .unwrap();
        let (returned, caller) = mpsc::channel();
        thread::spawn(move || {
            let start = std::time::Instant::now();
            assert!(writer.record("held\n".into(), true, None).is_none());
            let _ = returned.send(start.elapsed());
        });
        blocked.recv_timeout(Duration::from_secs(5)).unwrap();
        let elapsed = caller.recv_timeout(CALLER_BUDGET);
        release.send(()).unwrap();
        completed
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap();
        assert!(elapsed.unwrap() <= CALLER_BUDGET);
    }

    #[test]
    fn logger_refuses_append_while_another_process_holds_lock() {
        let record = b"probe\n";
        if let Some(root) = std::env::var_os(ROOT) {
            let started = Instant::now();
            match append_record(Path::new(&root), record) {
                Ok(()) => println!("append accepted"),
                Err(error) if error.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32) => {
                    assert!(started.elapsed() >= Duration::from_millis(50));
                    println!("append refused");
                }
                Err(error) => panic!("unexpected append error: {error}"),
            }
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let active = root.path().join(ACTIVE);
        let archive = root.path().join(ARCHIVE);
        fs::write(&active, b"active\n").unwrap();
        fs::write(&archive, b"archive\n").unwrap();
        let probe = || {
            let output = child(
                "logger_refuses_append_while_another_process_holds_lock",
                root.path(),
            )
            .output()
            .unwrap();
            assert!(output.status.success(), "{output:?}");
            String::from_utf8(output.stdout).unwrap()
        };
        // Older processes still take the lock through an exclusive open.
        let lock = super::super::exclusive_at(&root.path().join(LOCK)).unwrap();
        assert!(probe().contains("append refused"));
        assert_eq!(fs::read(&active).unwrap(), b"active\n");
        assert_eq!(fs::read(&archive).unwrap(), b"archive\n");
        drop(lock);
        assert!(probe().contains("append accepted"));
        assert_eq!(fs::read(&active).unwrap(), b"active\nprobe\n");
        assert_eq!(fs::read(&archive).unwrap(), b"archive\n");
    }

    #[test]
    fn logger_appends_when_a_legacy_holder_releases_during_retry() {
        let root = tempfile::tempdir().unwrap();
        let mut legacy_holder = Some(exclusive_at(&root.path().join(LOCK)).unwrap());
        let started = Instant::now();
        append_record_with_legacy_lock(root.path(), b"probe\n", |directory| {
            legacy_lock(
                directory,
                || started,
                |delay| {
                    assert_eq!(delay, Duration::from_millis(5));
                    drop(legacy_holder.take().expect("more than one retry"));
                },
            )
        })
        .unwrap();
        assert!(legacy_holder.is_none());
        assert_eq!(fs::read(root.path().join(ACTIVE)).unwrap(), b"probe\n");
    }

    #[test]
    fn logger_rolls_back_a_partial_write() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path();
        let active = directory.join(ACTIVE);
        append_record(directory, b"first\n").unwrap();
        let error = append_locked(directory, b"failed\n", |file, record| {
            file.write_all(&record[..record.len() / 2])?;
            Err(io::ErrorKind::WriteZero.into())
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WriteZero);
        assert_eq!(fs::read(&active).unwrap(), b"first\n");
        append_record(directory, b"next\n").unwrap();
        assert_eq!(fs::read(active).unwrap(), b"first\nnext\n");
    }

    #[test]
    fn logger_separates_an_unfinished_line() {
        let root = tempfile::tempdir().unwrap();
        let active = root.path().join(ACTIVE);
        fs::write(&active, b"first\npart").unwrap();
        append_record(root.path(), b"next\n").unwrap();
        assert_eq!(fs::read(active).unwrap(), b"first\npart\nnext\n");
    }

    #[test]
    fn logger_counts_the_separator_toward_rotation() {
        let root = tempfile::tempdir().unwrap();
        let active = root.path().join(ACTIVE);
        let archive = root.path().join(ARCHIVE);
        let mut data = vec![b'a'; MAX_FILE as usize - 2];
        fs::write(&active, &data).unwrap();
        append_record(root.path(), b"x\n").unwrap();
        assert_eq!(fs::read(&archive).unwrap(), data);
        assert_eq!(fs::read(&active).unwrap(), b"x\n");

        data.push(b'\n');
        fs::write(&active, &data).unwrap();
        append_record(root.path(), b"\n").unwrap();
        data.push(b'\n');
        assert_eq!(fs::read(active).unwrap(), data);
    }

    #[test]
    fn logger_bounds_files_and_drops_unwritable_records() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path();
        let active = directory.join(ACTIVE);
        let archive = directory.join(ARCHIVE);
        let full = vec![b'a'; MAX_FILE as usize];
        fs::write(&active, &full).unwrap();
        assert!(append_record(directory, &vec![b'x'; MAX_RECORD + 1]).is_err());
        assert_eq!(fs::read(&active).unwrap(), full);
        assert!(!archive.exists());

        fs::create_dir(&archive).unwrap();
        assert!(append_record(directory, b"blocked rotation\n").is_err());
        assert_eq!(fs::read(&active).unwrap(), full);
        fs::remove_dir(&archive).unwrap();
        append_record(directory, b"rotated\n").unwrap();
        assert_eq!(fs::read(&archive).unwrap(), full);
        assert_eq!(fs::read(&active).unwrap(), b"rotated\n");

        fs::remove_file(&active).unwrap();
        fs::create_dir(&active).unwrap();
        assert!(append_record(directory, b"blocked open\n").is_err());
        assert!(active.is_dir());
        assert_eq!(fs::read(&archive).unwrap(), full);
        fs::remove_dir(&active).unwrap();

        let next = vec![b'b'; MAX_FILE as usize];
        fs::write(&active, &next).unwrap();
        append_record(directory, b"rotated again\n").unwrap();
        assert_eq!(fs::read(&archive).unwrap(), next);
        assert_eq!(fs::read(&active).unwrap(), b"rotated again\n");
    }

    #[test]
    fn logger_serializes_rotation_between_processes() {
        if let Some(root) = std::env::var_os(ROOT) {
            let root = Path::new(&root);
            let writer = std::env::var(WRITER).unwrap().as_bytes()[0];
            fs::write(root.join(char::from(writer).to_string()), []).unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while !(root.join("a").exists() && root.join("b").exists()) {
                assert!(
                    std::time::Instant::now() < deadline,
                    "other writer did not start"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            let mut record = vec![writer; MAX_RECORD];
            record[MAX_RECORD - 1] = b'\n';
            for _ in 0..96 {
                append_record(root, &record).unwrap();
            }
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let mut writers = ["a", "b"].map(|writer| {
            child("logger_serializes_rotation_between_processes", root.path())
                .env(WRITER, writer)
                .spawn()
                .unwrap()
        });
        for writer in &mut writers {
            assert!(writer.wait().unwrap().success());
        }
        let mut counts = [0, 0];
        for (file, expected) in [(ARCHIVE, MAX_FILE), (ACTIVE, MAX_FILE / 2)] {
            let data = fs::read(root.path().join(file)).unwrap();
            assert_eq!(data.len() as u64, expected);
            let (records, remainder) = data.as_chunks::<MAX_RECORD>();
            assert!(remainder.is_empty());
            for record in records {
                assert_eq!(record[MAX_RECORD - 1], b'\n');
                let writer = record[0];
                assert!(matches!(writer, b'a' | b'b'));
                assert!(record[..MAX_RECORD - 1].iter().all(|&byte| byte == writer));
                counts[usize::from(writer - b'a')] += 1;
            }
        }
        assert_eq!(counts, [96, 96]);
    }
}
