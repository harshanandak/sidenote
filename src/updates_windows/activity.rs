use super::{ActivityKind, exclusive_at, log_writer};
use crate::platform::update_processes::live_creation_time;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Write},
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
const LOCK: &str = "update-activity.lock";
pub(super) const WAITING: &str =
    "Wait for Ask, routing and notes jobs to finish before installing.";
impl ActivityKind {
    fn label(self) -> &'static str {
        match self {
            Self::Ask => "Ask",
            Self::NotesCatchUp => "Notes catch-up",
            Self::NotesEnqueue => "Notes enqueue",
            Self::NotesWorker => "Notes worker",
            Self::RoutingEnqueue => "Routing enqueue",
            Self::RoutingWorker => "Routing worker",
            Self::ListenerCatchUp => "Listener catch-up",
            Self::ListenerPipeline => "Listener pipeline",
            Self::AgentMemoryProposal => "Agent memory proposal",
            Self::DailyCheck => "Daily check",
            Self::Runner => "Runner",
            Self::HelperCommand => "Helper command",
        }
    }

    fn routine(self) -> bool {
        matches!(
            self,
            Self::ListenerCatchUp
                | Self::ListenerPipeline
                | Self::NotesCatchUp
                | Self::NotesEnqueue
                | Self::NotesWorker
                | Self::RoutingEnqueue
                | Self::RoutingWorker
        )
    }
}

const STAGES: [&str; 8] = [
    "settings read",
    "meeting scan",
    "enqueue",
    "readiness scan",
    "worker launch",
    "recovery",
    "runner wait",
    "cleanup",
];
#[cfg(test)]
#[path = "activity/stage_tests.rs"]
pub(super) mod stage_tests;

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

#[derive(Clone, Serialize, Deserialize)]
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
    Stage(u64, ActivityKind, String),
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
    kind: ActivityKind,
}

pub struct ActivityGuard {
    // The file closes before Registration enqueues retirement.
    _file: File,
    record: Option<Registration>,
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
                kind,
            }
        });
        Self {
            _file: file,
            record,
        }
    }

    pub(crate) fn notes_catch_up(&mut self) {
        if let Some(registration) = &mut self.record {
            registration.kind = ActivityKind::NotesCatchUp;
        }
    }

    pub(crate) fn stage(&self, stage: &str) {
        if let Some(registration) = &self.record {
            registration.writer.enqueue(Event::Stage(
                registration.id,
                registration.kind,
                stage.into(),
            ));
            #[cfg(test)]
            stage_tests::checkpoint(stage);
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
    let mut live = BTreeMap::<u64, (Weak<()>, Record)>::new();
    let mut sweep = Instant::now();
    loop {
        if Instant::now() >= sweep {
            live.retain(|id, (owner, _)| {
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
                let record = Record {
                    kind,
                    role: process_role().into(),
                    pid,
                    process_start: start,
                    start_ms,
                    stage: String::new(),
                };
                let _ = write(&path(id), &record).inspect_err(|_| report_failure());
                live.insert(id, (owner, record));
            }
            Ok(Event::Stage(id, kind, stage)) => {
                if let Some((owner, record)) = live.get_mut(&id)
                    && owner.strong_count() != 0
                    && (std::mem::discriminant(&record.kind) != std::mem::discriminant(&kind)
                        || record.stage != stage)
                {
                    record.kind = kind;
                    record.stage = stage;
                    let _ = write(&path(id), record).inspect_err(|_| report_failure());
                }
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
    temporary.write_all(&serde_json::to_vec(record)?)?;
    temporary.persist(path)?;
    Ok(())
}

pub(super) enum AdmissionRefusal {
    Background,
    /// Held, but with no record: the record is not written yet, or the holder keeps none.
    Unknown,
    User(String),
}

#[cfg(test)]
pub(super) fn admit(root: &Path) -> Result<File, String> {
    exclusive_at(&root.join(LOCK)).map_err(|_| refusal(root))
}

#[cfg(test)]
pub(super) fn admit_once(root: &Path) -> Result<File, AdmissionRefusal> {
    admit_detailed(root).map_err(|(reason, _, _)| reason)
}

pub(super) fn admit_detailed(root: &Path) -> Result<File, (AdmissionRefusal, String, bool)> {
    exclusive_at(&root.join(LOCK)).map_err(|error| {
        let live = live_records(root);
        let reason = classified_refusal(&live);
        let message = match &reason {
            AdmissionRefusal::User(message) => message.clone(),
            _ => description(&live),
        };
        (reason, message, error.raw_os_error() == Some(32))
    })
}

/// A writer killed between creating and persisting its temporary file leaves
/// it behind; no live writer holds one for this long.
const ORPHAN_AGE: Duration = Duration::from_secs(60 * 60);

fn remove_orphan(path: &Path) {
    let temporary = path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with(".tmp"));
    let stale = || {
        fs::metadata(path)
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age >= ORPHAN_AGE)
    };
    if temporary && stale() {
        report_removal(fs::remove_file(path));
    }
}

fn live_record(path: PathBuf) -> Option<Record> {
    if path.extension().is_none_or(|extension| extension != "json") {
        remove_orphan(&path);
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

fn live_records(root: &Path) -> Vec<Record> {
    let mut live: Vec<_> = scan(&root.join(RECORDS)).collect();
    live.sort_by_key(|record| record.start_ms);
    live
}

fn classified_refusal(live: &[Record]) -> AdmissionRefusal {
    // A runner or helper inside a process doing routine work (a notes worker's helper) is
    // part of that work. User work keeps its own record, such as Ask, so it still refuses.
    let routine = |record: &Record| {
        record.kind.routine()
            || matches!(
                record.kind,
                ActivityKind::Runner | ActivityKind::HelperCommand
            ) && live.iter().any(|other| {
                other.kind.routine()
                    && other.pid == record.pid
                    && other.process_start == record.process_start
            })
    };
    let routine: Vec<bool> = live.iter().map(routine).collect();
    if live.is_empty() {
        AdmissionRefusal::Unknown
    } else if routine.iter().all(|&routine| routine) {
        AdmissionRefusal::Background
    } else {
        let user: Vec<_> = live
            .iter()
            .cloned()
            .zip(routine)
            .filter_map(|(record, routine)| (!routine).then_some(record))
            .collect();
        AdmissionRefusal::User(describe_refusal(&user))
    }
}

#[cfg(test)]
fn refusal(root: &Path) -> String {
    describe_refusal(&live_records(root))
}

fn describe_refusal(live: &[Record]) -> String {
    let message = description(live);
    let pids: Vec<_> = live.iter().take(3).map(|record| record.pid).collect();
    log_writer::record(
        format!("phase=activity_refused {message} pids={pids:?}\n"),
        false,
    );
    message
}

fn description(live: &[Record]) -> String {
    let now = now_ms();
    let mut shown = Vec::new();
    for record in live.iter().take(3) {
        let age = now.saturating_sub(record.start_ms) / 1000;
        let age = if age < 60 {
            format!("{age} s")
        } else {
            format!("{} min", age / 60)
        };
        let role = ROLES
            .iter()
            .find(|(_, role)| record.role == *role)
            .map_or("Sidenote", |(_, role)| *role);
        let stage = match record.stage.as_str() {
            stage if STAGES.contains(&stage) => format!("{stage}, "),
            _ => String::new(),
        };
        shown.push(format!("{} in {role} ({stage}{age})", record.kind.label()));
    }
    if live.len() > 3 {
        shown.push(format!("and {} more", live.len() - 3));
    }
    match shown.as_slice() {
        [] => WAITING.into(),
        _ => format!("Waiting for {}.", shown.join("; ")),
    }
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
    fn scan_sweeps_only_stale_orphaned_temporary_files() {
        let directory = tempfile::tempdir().unwrap();
        let directory = directory.path();
        let aged = |name: &str, age: Duration| {
            let path = directory.join(name);
            let file = File::create(&path).unwrap();
            file.set_modified(std::time::SystemTime::now() - age)
                .unwrap();
            path
        };
        let orphan = aged(".tmpHf3hSS", ORPHAN_AGE + Duration::from_secs(60));
        let fresh = aged(".tmpAbC123", Duration::from_secs(1));
        let other = aged("notes.txt", ORPHAN_AGE + Duration::from_secs(60));

        assert_eq!(super::scan(directory).count(), 0);
        assert!(!orphan.exists());
        assert!(fresh.exists());
        assert!(other.exists());
    }

    #[test]
    fn install_reports_live_holders_and_falls_back_when_records_are_unavailable() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let writer = Writer::start(root).unwrap();
        let scan = activity_at(root, ActivityKind::ListenerPipeline, Some(&writer)).unwrap();
        let worker = activity_at(root, ActivityKind::NotesWorker, Some(&writer)).unwrap();
        writer.flush();
        let error = admit(root).unwrap_err();
        assert!(error.contains("Listener pipeline in Sidenote"), "{error}");
        assert!(error.contains("Notes worker in Sidenote"), "{error}");

        let directory = root.join(RECORDS);
        let mut stale = super::scan(&directory).next().unwrap();
        stale.process_start -= 1;
        drop((scan, worker));
        writer.flush();
        assert_eq!(fs::read_dir(&directory).unwrap().count(), 0);
        let exclusive = admit(root).unwrap();
        let stale_path = directory.join("stale.json");
        write(&stale_path, &stale).unwrap();
        assert_eq!(admit(root).unwrap_err(), WAITING);
        assert!(!stale_path.exists());
        drop(exclusive);

        fs::remove_dir(&directory).unwrap();
        fs::write(directory, b"synthetic obstruction").unwrap();
        let worker = activity_at(root, ActivityKind::NotesWorker, Some(&writer)).unwrap();
        writer.flush();
        assert_eq!(admit(root).unwrap_err(), WAITING);
        drop(worker);
        assert!(admit(root).is_ok());
    }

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
