use std::{
    io,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread::{self, JoinHandle},
    time::Instant,
};

pub mod probe;
pub mod recovery;
#[derive(Clone, Copy)]
pub struct Stage(&'static str, u64);
pub const PROCESS_START: Stage = Stage("process_start", 1);
pub const WINDOW_SHOWN: Stage = Stage("window_shown", 2);
pub const FIRST_PAINT: Stage = Stage("first_paint", 4);
pub const DATA_LOADED: Stage = Stage("data_loaded", 8);
pub const LISTENER_READY: Stage = Stage("listener_ready", 16);
pub const DEFERRED_INIT_BEGIN: Stage = Stage("deferred_init_begin", 32);
pub const DEFERRED_INIT_END: Stage = Stage("deferred_init_end", 64);
pub const REFRESH_READ_BEGIN: Stage = Stage("refresh_read_begin", 128);
pub const REFRESH_READ_END: Stage = Stage("refresh_read_end", 256);
pub const REFRESHED_HANDLER_BEGIN: Stage = Stage("refreshed_handler_begin", 512);
pub const PREVIEW_CLEARED: Stage = Stage("preview_cleared", 1024);
pub const FIRST_INPUT: Stage = Stage("first_input", 2048);
pub const REFRESHED_HANDLER_CATALOG: Stage = Stage("refreshed_handler_catalog", 4096);
pub const REFRESHED_HANDLER_REPLACE: Stage = Stage("refreshed_handler_replace", 8192);
pub const REFRESHED_HANDLER_LIST: Stage = Stage("refreshed_handler_list", 16384);
pub const REFRESHED_HANDLER_PROFILE: Stage = Stage("refreshed_handler_profile", 32768);
pub const REFRESHED_HANDLER_PROJECTS: Stage = Stage("refreshed_handler_projects", 65536);
pub const REFRESHED_HANDLER_MEMORY: Stage = Stage("refreshed_handler_memory", 131072);
pub const REFRESHED_HANDLER_PIPELINE: Stage = Stage("refreshed_handler_pipeline", 262144);
pub const REFRESHED_HANDLER_RELAY: Stage = Stage("refreshed_handler_relay", 524288);
pub const REFRESHED_HANDLER_TASKS: Stage = Stage("refreshed_handler_tasks", 1048576);
pub const REFRESHED_HANDLER_SNAPSHOT: Stage = Stage("refreshed_handler_snapshot", 2097152);
pub const REFRESH_DEFERRED_RELAY_BEGIN: Stage = Stage("refresh_deferred_relay_begin", 4194304);
pub const REFRESH_DEFERRED_RELAY_END: Stage = Stage("refresh_deferred_relay_end", 8388608);
pub const REFRESH_DEFERRED_MEMORY_BEGIN: Stage = Stage("refresh_deferred_memory_begin", 16777216);
pub const REFRESH_DEFERRED_MEMORY_END: Stage = Stage("refresh_deferred_memory_end", 33554432);
const FIRST_BUFFERED: u64 = 1 << 26;
pub const UPDATE_BEGIN: Stage = Stage("update_begin", 1 << 26);
pub const UPDATE_END: Stage = Stage("update_end", 1 << 27);
pub const DESKTOP_BEGIN: Stage = Stage("desktop_begin", 1 << 28);
pub const INSTANCE_READY: Stage = Stage("instance_ready", 1 << 29);
pub const WINDOW_LOCK_READY: Stage = Stage("window_lock_ready", 1 << 30);
pub const SCREENS_BEGIN: Stage = Stage("screens_begin", 1 << 31);
pub const SNAPSHOT_READY: Stage = Stage("snapshot_ready", 1 << 32);
pub const STATE_BEGIN: Stage = Stage("state_begin", 1 << 33);
pub const STORES_READY: Stage = Stage("stores_ready", 1 << 34);
pub const STATE_READY: Stage = Stage("state_ready", 1 << 35);
pub const SETUP_READY: Stage = Stage("setup_ready", 1 << 36);
pub const VIEW_READY: Stage = Stage("view_ready", 1 << 37);
const STAGE_COUNT: usize = 38;
#[cfg(windows)]
pub static UPDATE_TIMES: std::sync::OnceLock<(Instant, Instant)> = std::sync::OnceLock::new();
// Submit under one lock to preserve order across callers. The writer never takes this lock.
static LOG: Mutex<Option<Log>> = Mutex::new(None);
static INPUT_AFTER: Mutex<Option<Instant>> = Mutex::new(None);

const DIAGNOSTIC_CAPACITY: usize = 64;
static PENDING: AtomicUsize = AtomicUsize::new(0);

enum Entry {
    Stage(String),
    Flush(mpsc::Sender<()>),
    Diagnostic(Option<std::path::PathBuf>, String),
}

thread_local! {
    static WINDOW_WRITER: std::cell::OnceCell<SyncSender<Entry>> = const { std::cell::OnceCell::new() };
}

pub(crate) fn on_window_thread() -> bool {
    WINDOW_WRITER.with(|writer| writer.get().is_some())
}

pub(crate) fn enqueue(path: Option<std::path::PathBuf>, line: String) -> io::Result<()> {
    WINDOW_WRITER.with(|writer| {
        let writer = writer.get().ok_or(io::ErrorKind::NotConnected)?;
        if PENDING.fetch_add(1, Ordering::Relaxed) >= DIAGNOSTIC_CAPACITY
            || writer.try_send(Entry::Diagnostic(path, line)).is_err()
        {
            PENDING.fetch_sub(1, Ordering::Relaxed);
            return Err(io::ErrorKind::WouldBlock.into());
        }
        Ok(())
    })
}

struct Log {
    started: Instant,
    seen: u64,
    pending: Vec<String>,
    lines: SyncSender<Entry>,
}

pub fn start(started: Instant) {
    let mut log = LOG.lock().unwrap();
    log.get_or_insert_with(|| {
        let (log, lines) = Log::new(started);
        let _ = WINDOW_WRITER.with(|writer| writer.set(log.lines.clone()));
        let _ = spawn_writer(lines, crate::listener::log_process);
        log
    })
    .submit(PROCESS_START, started);
}

pub fn observe(stage: Stage, at: Instant) {
    if let Some(log) = LOG.lock().unwrap().as_mut() {
        log.submit(stage, at);
    }
}

pub fn observe_meetings(stage: Stage, at: Instant, meetings: usize) {
    if let Some(log) = LOG.lock().unwrap().as_mut() {
        log.submit_meetings(stage, at, meetings);
    }
}

pub fn preview_cleared(at: Instant) {
    *INPUT_AFTER.lock().unwrap() = Some(at);
    observe(PREVIEW_CLEARED, at);
}

pub fn input(at: Instant) {
    let accepted = INPUT_AFTER
        .lock()
        .unwrap()
        .is_some_and(|cleared| at >= cleared);
    if accepted {
        observe(FIRST_INPUT, at);
    }
}

impl Log {
    fn new(started: Instant) -> (Self, Receiver<Entry>) {
        let (lines, receiver) = mpsc::sync_channel(STAGE_COUNT + DIAGNOSTIC_CAPACITY + 1);
        (
            Self {
                started,
                seen: 0,
                pending: Vec::new(),
                lines,
            },
            receiver,
        )
    }

    fn submit(&mut self, stage: Stage, at: Instant) {
        self.submit_with(stage, at, "");
    }

    fn submit_meetings(&mut self, stage: Stage, at: Instant, meetings: usize) {
        self.submit_with(stage, at, &format!(" meetings={meetings}"));
    }

    fn submit_with(&mut self, Stage(name, bit): Stage, at: Instant, suffix: &str) {
        if self.seen & bit == 0 {
            self.seen |= bit;
            let elapsed = at.saturating_duration_since(self.started).as_millis();
            let line = format!("startup stage={name} elapsed_ms={elapsed}{suffix}");
            if bit >= FIRST_BUFFERED && self.seen & FIRST_PAINT.1 == 0 {
                self.pending.push(line);
                return;
            }
            if bit == FIRST_PAINT.1 {
                for phase in self.pending.drain(..) {
                    let _ = self.lines.try_send(Entry::Stage(phase));
                }
            }
            let _ = self.lines.try_send(Entry::Stage(line));
        }
    }
}

pub(crate) fn flush() {
    let lines = LOG.lock().unwrap().as_ref().map(|log| log.lines.clone());
    if let Some(lines) = lines {
        flush_with(&lines, std::time::Duration::from_secs(1));
    }
}

fn flush_with(lines: &SyncSender<Entry>, timeout: std::time::Duration) {
    let (done, wait) = mpsc::channel();
    if lines.try_send(Entry::Flush(done)).is_ok() {
        let _ = wait.recv_timeout(timeout);
    }
}

fn spawn_writer(
    lines: Receiver<Entry>,
    mut append: impl FnMut(&str) + Send + 'static,
) -> io::Result<JoinHandle<()>> {
    thread::Builder::new()
        .name("startup-log".into())
        .spawn(move || {
            for line in lines {
                match line {
                    Entry::Stage(line) => append(&line),
                    Entry::Flush(done) => {
                        let _ = done.send(());
                    }
                    Entry::Diagnostic(path, line) => {
                        PENDING.fetch_sub(1, Ordering::Relaxed);
                        if let Some(path) = path {
                            let _ = crate::core::app_log::append(&path, line.as_bytes());
                        } else {
                            crate::listener::log(&line);
                        }
                    }
                }
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, time::Duration};

    #[test]
    fn flush_waits_for_queued_diagnostic() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("sidenote.log");
        let (log, lines) = Log::new(Instant::now());
        let writer = spawn_writer(lines, |_| unreachable!()).unwrap();
        thread::scope(|scope| {
            scope.spawn(|| {
                assert!(WINDOW_WRITER.with(|w| w.set(log.lines.clone())).is_ok());
                enqueue(Some(path.clone()), "queued\n".into()).unwrap();
                flush_with(&log.lines, Duration::from_secs(1));
                assert_eq!(fs::read_to_string(&path).unwrap(), "queued\n");
            });
        });
        drop(log);
        writer.join().unwrap();
    }

    #[test]
    fn flush_times_out_when_writer_is_stuck() {
        let (mut log, lines) = Log::new(Instant::now());
        let (release, blocked) = mpsc::channel();
        let writer = spawn_writer(lines, move |_| {
            let _ = blocked.recv_timeout(Duration::from_secs(5));
        })
        .unwrap();
        log.submit(PROCESS_START, Instant::now());
        let started = Instant::now();
        let timeout = Duration::from_millis(50);
        flush_with(&log.lines, timeout);
        let elapsed = started.elapsed();
        release.send(()).unwrap();
        drop(log);
        writer.join().unwrap();
        assert!(elapsed >= timeout && elapsed < Duration::from_secs(1));
    }

    #[test]
    fn phases_wait_for_paint_and_keep_their_original_times() {
        let started = Instant::now();
        let (mut log, lines) = Log::new(started);
        log.submit(STATE_BEGIN, started + Duration::from_millis(7));
        log.submit(STATE_BEGIN, started);
        assert!(lines.try_recv().is_err());
        log.submit(FIRST_PAINT, started + Duration::from_millis(12));
        assert_eq!(
            match lines.try_recv().unwrap() {
                Entry::Stage(line) => line,
                _ => panic!("expected startup stage"),
            },
            "startup stage=state_begin elapsed_ms=7"
        );
        assert_eq!(
            match lines.try_recv().unwrap() {
                Entry::Stage(line) => line,
                _ => panic!("expected startup stage"),
            },
            "startup stage=first_paint elapsed_ms=12"
        );
        assert!(lines.try_recv().is_err());
    }

    #[test]
    fn startup_log_writes_each_stage_once_in_order() {
        let started = Instant::now();
        let events = [
            (PROCESS_START, "process_start", "", None),
            (WINDOW_SHOWN, "window_shown", "", None),
            (FIRST_PAINT, "first_paint", "", None),
            (DEFERRED_INIT_BEGIN, "deferred_init_begin", "", None),
            (REFRESH_READ_BEGIN, "refresh_read_begin", "", None),
            (REFRESH_READ_END, "refresh_read_end", " meetings=7", Some(7)),
            (REFRESHED_HANDLER_BEGIN, "refreshed_handler_begin", "", None),
            (DATA_LOADED, "data_loaded", "", None),
            (PREVIEW_CLEARED, "preview_cleared", "", None),
            (FIRST_INPUT, "first_input", "", None),
            (DEFERRED_INIT_END, "deferred_init_end", "", None),
            (LISTENER_READY, "listener_ready", "", None),
        ];
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("sidenote.log");
        let (mut log, lines) = Log::new(started);
        let (appended, wait) = mpsc::channel();
        let writer_path = path.clone();
        let writer = spawn_writer(lines, move |line| {
            crate::listener::log_at(&writer_path, line);
            let _ = appended.send(());
        })
        .unwrap();
        let mut expected = Vec::new();
        for (ms, (stage, label, suffix, meetings)) in events.into_iter().enumerate() {
            if let Some(meetings) = meetings {
                log.submit_meetings(stage, started + Duration::from_millis(ms as u64), meetings);
                log.submit_meetings(stage, started, meetings);
            } else {
                log.submit(stage, started + Duration::from_millis(ms as u64));
                log.submit(stage, started);
            }
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
            expected.push(format!("startup stage={label} elapsed_ms={ms}{suffix}"));
            let file = fs::read_to_string(&path).unwrap();
            let stages = file.lines().map(|line| {
                let (timestamp, message) = line.split_once(" listener: ").unwrap();
                chrono::NaiveDateTime::parse_from_str(timestamp, "%Y-%m-%dT%H:%M:%S").unwrap();
                message
            });
            assert!(stages.eq(expected.iter().map(String::as_str)), "{file}");
        }
        drop(log);
        writer.join().unwrap();
        assert!(wait.try_recv().is_err(), "each stage appends once");
    }
}
