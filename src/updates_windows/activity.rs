use super::{ActivityKind, exclusive_at, log_writer};
use crate::platform::update_processes::live_creation_time;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    process,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    time::UNIX_EPOCH,
};

const RECORDS: &str = "update-activity.d";
const LOCK: &str = "update-activity.lock";
const WAITING: &str = "Wait for Ask, routing and notes jobs to finish before installing.";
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
}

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

struct Registration(PathBuf, Record);

pub struct ActivityGuard {
    // Fields drop in declaration order, so the file closes before its record is retired.
    _file: File,
    record: Option<Registration>,
}

impl ActivityGuard {
    pub(super) fn new(file: File, root: &Path, kind: ActivityKind) -> Self {
        Self {
            _file: file,
            record: register(root, kind).inspect_err(|_| report_failure()).ok(),
        }
    }

    pub(crate) fn notes_catch_up(&mut self) {
        if let Some(Registration(_, record)) = &mut self.record {
            record.kind = ActivityKind::NotesCatchUp;
        }
    }

    pub(crate) fn stage(&self, stage: &str) {
        if let Some(Registration(path, initial)) = &self.record {
            let mut record = initial.clone();
            record.stage = stage.into();
            let _ = write(path, &record).inspect_err(|_| report_failure());
        }
    }
}

fn register(root: &Path, kind: ActivityKind) -> io::Result<Registration> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let pid = process::id();
    let record = Record {
        kind,
        role: process_role().into(),
        pid,
        process_start: live_creation_time(pid)?
            .ok_or_else(|| io::Error::other("Missing process identity"))?,
        start_ms: now_ms(),
        stage: String::new(),
    };
    let directory = root.join(RECORDS);
    fs::create_dir_all(&directory)?;
    let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
    let path = directory.join(format!("{pid}-{}{sequence:020}.json", record.process_start));
    write(&path, &record)?;
    Ok(Registration(path, record))
}

fn write(path: &Path, record: &Record) -> io::Result<()> {
    let mut temporary = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    serde_json::to_writer(&mut temporary, record)?;
    temporary.persist(path)?;
    Ok(())
}

impl Drop for Registration {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_file(&self.0)
            && error.kind() != io::ErrorKind::NotFound
        {
            report_failure();
        }
    }
}

pub(super) fn admit(root: &Path) -> Result<File, String> {
    exclusive_at(&root.join(LOCK)).map_err(|_| refusal(root))
}

fn live_record(path: PathBuf) -> Option<Record> {
    if path.extension()? != "json" {
        return None;
    }
    let record: Record = serde_json::from_slice(&fs::read(&path).ok()?).ok()?;
    if live_creation_time(record.pid).ok()? == Some(record.process_start) {
        return Some(record);
    }
    let _ = fs::remove_file(path);
    None
}

fn refusal(root: &Path) -> String {
    let mut live: Vec<_> = fs::read_dir(root.join(RECORDS))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| live_record(entry.path()))
        .collect();
    live.sort_by_key(|record| record.start_ms);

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
    let message = match shown.as_slice() {
        [] => WAITING.into(),
        _ => format!("Waiting for {}.", shown.join("; ")),
    };
    let pids: Vec<_> = live.iter().take(3).map(|record| record.pid).collect();
    log_writer::record(
        format!("phase=activity_refused {message} pids={pids:?}\n"),
        false,
    );
    message
}

#[cfg(test)]
mod tests {
    use super::super::activity_at;
    use super::*;

    #[test]
    fn install_reports_the_current_stage_of_each_holder() {
        let root = tempfile::tempdir().unwrap();
        let mut scan = activity_at(root.path(), ActivityKind::ListenerPipeline).unwrap();
        scan.notes_catch_up();
        scan.stage("meeting scan");
        let worker = activity_at(root.path(), ActivityKind::NotesWorker).unwrap();
        worker.stage("runner wait");
        let first = admit(root.path()).unwrap_err();
        assert!(
            first.contains("Notes catch-up in Sidenote (meeting scan,"),
            "{first}"
        );
        assert!(
            first.contains("Notes worker in Sidenote (runner wait,"),
            "{first}"
        );

        worker.stage("cleanup");
        let second = admit(root.path()).unwrap_err();
        assert!(
            second.contains("Notes worker in Sidenote (cleanup,"),
            "{second}"
        );
        assert!(!second.contains("runner wait"), "{second}");
    }

    #[test]
    fn install_reports_live_holders_and_falls_back_when_records_are_unavailable() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let scan = activity_at(root, ActivityKind::ListenerPipeline).unwrap();
        let worker = activity_at(root, ActivityKind::NotesWorker).unwrap();
        let error = admit(root).unwrap_err();
        assert!(error.contains("Listener pipeline in Sidenote"), "{error}");
        assert!(error.contains("Notes worker in Sidenote"), "{error}");

        let mut stale = worker.record.as_ref().unwrap().1.clone();
        stale.process_start -= 1;
        drop((scan, worker));
        let directory = root.join(RECORDS);
        assert_eq!(fs::read_dir(&directory).unwrap().count(), 0);
        let exclusive = admit(root).unwrap();
        let stale_path = directory.join("stale.json");
        write(&stale_path, &stale).unwrap();
        assert_eq!(admit(root).unwrap_err(), WAITING);
        assert!(!stale_path.exists());
        drop(exclusive);

        fs::remove_dir(&directory).unwrap();
        fs::write(directory, b"synthetic obstruction").unwrap();
        let worker = activity_at(root, ActivityKind::NotesWorker).unwrap();
        assert_eq!(admit(root).unwrap_err(), WAITING);
        drop(worker);
        assert!(admit(root).is_ok());
    }
}
