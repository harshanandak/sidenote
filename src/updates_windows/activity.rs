use super::{ActivityKind, log_writer};
use crate::platform::update_processes::live_creation_time;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    process,
    sync::{
        Arc, OnceLock, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant, UNIX_EPOCH},
};

const RECORDS: &str = "update-activity.d";
const ROLES: [(&str, &str); 7] = [
    ("--listen", "the listener"),
    ("--notes-pending", "the notes helper"),
    ("--route-pending", "the routing helper"),
    ("--route-one", "the routing helper"),
    ("--transcribe-file", "a helper process"),
    ("--daily-check", "a helper process"),
    ("--mcp", "a helper process"),
];

fn process_role() -> &'static str {
    std::env::args_os()
        .find_map(|arg| ROLES.iter().find(|(flag, _)| arg == *flag))
        .map_or("Sidenote", |(_, role)| *role)
}

#[derive(Serialize, Deserialize)]
struct Record {
    kind: ActivityKind,
    role: String,
    pid: u32,
    process_start: u64,
    start_ms: u64,
    stage: String,
}

fn now_ms() -> u64 {
    UNIX_EPOCH.elapsed().unwrap_or_default().as_millis() as u64
}

fn report_failure() {
    static LOGGED: AtomicBool = AtomicBool::new(false);
    if !LOGGED.swap(true, Ordering::Relaxed) {
        log_writer::record("phase=activity_record_unavailable\n".into(), false);
    }
}

enum Event {
    Hold(u64, ActivityKind, u64, Weak<()>),
    Retire(u64),
    #[cfg(test)]
    Flush(mpsc::Sender<usize>),
}

#[derive(Clone)]
pub(super) struct Writer(mpsc::SyncSender<Event>);
pub(super) static WRITER: OnceLock<Option<Writer>> = OnceLock::new();

impl Writer {
    pub(super) fn start(root: &Path) -> Option<Self> {
        let (tx, rx) = mpsc::sync_channel(64);
        let dir = root.join(RECORDS);
        std::thread::Builder::new()
            .name("update-activity".into())
            .spawn(move || maintain(dir, rx, |path| fs::remove_file(path)))
            .inspect_err(|_| report_failure())
            .ok()?;
        Some(Self(tx))
    }

    fn enqueue(&self, event: Event) {
        if self.0.try_send(event).is_err() {
            report_failure();
        }
    }
}

struct Registration {
    writer: Writer,
    id: u64,
    _live: Arc<()>,
}

pub struct ActivityGuard {
    // The file closes before Registration enqueues retirement.
    _file: File,
    _record: Option<Registration>,
}

impl ActivityGuard {
    pub(super) fn new(file: File, writer: Option<&Writer>, kind: ActivityKind) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let record = writer.map(|writer| {
            let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
            let live = Arc::new(());
            writer.enqueue(Event::Hold(sequence, kind, now_ms(), Arc::downgrade(&live)));
            Registration {
                writer: writer.clone(),
                id: sequence,
                _live: live,
            }
        });
        Self {
            _file: file,
            _record: record,
        }
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        self.writer.enqueue(Event::Retire(self.id));
    }
}

fn maintain(dir: PathBuf, rx: mpsc::Receiver<Event>, unlink: impl Fn(&Path) -> io::Result<()>) {
    let pid = process::id();
    let Ok(Some(start)) = live_creation_time(pid) else {
        report_failure();
        return;
    };
    let path = |id: u64| dir.join(format!("{pid}-{start}{id:020}.json"));
    let mut live = BTreeMap::<u64, Weak<()>>::new();
    let mut sweep = Instant::now();
    loop {
        if Instant::now() >= sweep {
            live.retain(|id, owner| {
                if owner.strong_count() != 0 {
                    return true;
                }
                report_removal(unlink(&path(*id)));
                false
            });
            scan(&dir).for_each(drop);
            sweep = Instant::now() + Duration::from_secs(30);
        }
        match rx.recv_timeout(sweep.saturating_duration_since(Instant::now())) {
            Ok(Event::Hold(id, kind, start_ms, owner)) if owner.strong_count() != 0 => {
                live.insert(id, owner);
                let record = Record {
                    kind,
                    role: process_role().into(),
                    pid,
                    process_start: start,
                    start_ms,
                    stage: String::new(),
                };
                let _ = write(&path(id), &record).inspect_err(|_| report_failure());
            }
            Ok(Event::Retire(id)) => {
                live.remove(&id);
                report_removal(unlink(&path(id)));
            }
            #[cfg(test)]
            Ok(Event::Flush(done)) => {
                let _ = done.send(live.len());
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            _ => {}
        }
    }
}

fn report_removal(result: io::Result<()>) {
    if let Err(error) = result
        && error.kind() != io::ErrorKind::NotFound
    {
        report_failure();
    }
}

fn write(path: &Path, record: &Record) -> io::Result<()> {
    let dir = path.parent().unwrap();
    fs::create_dir_all(dir)?;
    let mut temporary = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(&mut temporary, record)?;
    temporary.persist(path)?;
    Ok(())
}

fn live_record(path: PathBuf) -> Option<Record> {
    if path.extension()? != "json" {
        return None;
    }
    let record: Record = serde_json::from_slice(&fs::read(&path).ok()?).ok()?;
    if live_creation_time(record.pid).ok()? == Some(record.process_start) {
        return Some(record);
    }
    report_removal(fs::remove_file(path));
    None
}

fn scan(dir: &Path) -> impl Iterator<Item = Record> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| live_record(entry.path()))
}

#[cfg(test)]
impl Writer {
    pub(super) fn flush(&self) -> usize {
        let (done, wait) = mpsc::channel();
        self.0
            .try_send(Event::Flush(done))
            .unwrap_or_else(|_| panic!("activity queue full"));
        wait.recv_timeout(Duration::from_secs(2)).unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::super::activity_at;
    use super::*;

    #[test]
    fn failed_removals_do_not_retain_retired_holders() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join(RECORDS);
        let (tx, rx) = mpsc::sync_channel(64);
        let writer = Writer(tx);
        let worker = std::thread::spawn(move || {
            maintain(dir, rx, |_| Err(io::ErrorKind::PermissionDenied.into()));
        });
        for _ in 0..8 {
            let guard = activity_at(root.path(), ActivityKind::Ask, Some(&writer)).unwrap();
            assert_eq!(writer.flush(), 1);
            drop(guard);
            assert_eq!(writer.flush(), 0);
        }
        drop(writer);
        worker.join().unwrap();
    }

    #[test]
    fn helper_exit_fixture() {
        let Some(root) = std::env::var_os("SIDENOTE_TEST_ACTIVITY_ROOT") else {
            return;
        };
        let root = Path::new(&root);
        let writer = Writer::start(root).unwrap();
        let _guard = activity_at(root, ActivityKind::HelperCommand, Some(&writer)).unwrap();
        writer.flush();
        process::exit(0);
    }

    #[test]
    fn ordinary_maintenance_reclaims_exited_helper() {
        let root = tempfile::tempdir().unwrap();
        let exit = process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "updates::implementation::activity::tests::helper_exit_fixture",
            ])
            .env("SIDENOTE_TEST_ACTIVITY_ROOT", root.path())
            .status()
            .unwrap();
        assert!(exit.success());
        let records = root.path().join(RECORDS);
        assert_eq!(fs::read_dir(&records).unwrap().count(), 1);
        Writer::start(root.path()).unwrap().flush();
        assert_eq!(fs::read_dir(&records).unwrap().count(), 0);
    }
}
