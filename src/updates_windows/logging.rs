use super::log_writer;
use std::process;

static LOGGER: UpdateLogger = UpdateLogger;

struct UpdateLogger;

pub(super) fn init() {
    if log::set_logger(&LOGGER).is_ok() {
        log::set_max_level(log::LevelFilter::Info);
    }
}

impl log::Log for UpdateLogger {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= log::Level::Info
            && matches!(
                metadata.target(),
                "velopack::app" | "velopack::locator" | "velopack::manager"
            )
    }

    fn log(&self, record: &log::Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        // Allow only fixed SDK messages. Other records can contain argv, paths or feed data.
        let Some(
            message @ ("VelopackApp: Fast callback hook triggered."
            | "VelopackApp: Debug mode enabled, not quitting for fast callback hook."
            | "Attempting to acquire exclusive lock on packages directory (non-blocking)..."
            | "Found existing staged user id..."
            | "Couldn't write out staging userId."
            | "Beginning delta update process."
            | "Falling back to full update..."
            | "Bundle loaded successfully."
            | "Successfully applied delta updates."),
        ) = record.args().as_str()
        else {
            return;
        };
        let line = format!(
            "phase=velopack pid={} current={} level={} message={message}\n",
            process::id(),
            log_writer::current_version(),
            record.level(),
        );
        log_writer::record(
            line,
            message == "VelopackApp: Fast callback hook triggered.",
        );
    }

    fn flush(&self) {}
}

#[cfg(test)]
mod tests {
    use super::super::VERSION;
    use super::log_writer::event;
    use super::*;
    use std::{
        fs,
        io::Write,
        path::{Path, PathBuf},
        process::{Command, Stdio},
        thread,
        time::{Duration, Instant},
    };

    const ROOT: &str = "SIDENOTE_TEST_UPDATE_LOG_ROOT";
    const ACTIVE: &str = "velopack.log";
    const SDK_MESSAGE: &str = "VelopackApp: Fast callback hook triggered.";
    const SENTINEL: &str = "credential=synthetic-logger-sentinel";

    fn child(test: &str, root: &Path) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .arg("--exact")
            .arg(format!("updates::implementation::logging::tests::{test}"))
            .arg("--nocapture")
            .env(ROOT, root)
            .env("LOCALAPPDATA", root);
        command
    }

    fn wait_for_record(root: PathBuf, suffix: &str) {
        let log = root.join("Sidenote/updates/logs").join(ACTIVE);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !fs::read_to_string(&log).is_ok_and(|log| log.ends_with(suffix)) {
            assert!(
                Instant::now() < deadline,
                "writer did not finish the record"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn logger_writes_velopack_records_to_update_data() {
        if let Some(root) = std::env::var_os(ROOT) {
            super::super::init_logging();
            log::info!(target: "velopack::app", "VelopackApp: Fast callback hook triggered.");
            let version = "2.3.4-dev.1".parse().unwrap();
            let build = "2.3.4-dev.5.main.135+northwind".parse().unwrap();
            event("test_build", Some(&build), None, true);
            event("test_handoff", Some(&version), Some(5), true);
            wait_for_record(root.into(), "target=2.3.4-dev.1 os_error=5\n");
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let output = child("logger_writes_velopack_records_to_update_data", root.path())
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let log =
            fs::read_to_string(root.path().join("Sidenote/updates/logs").join(ACTIVE)).unwrap();
        assert!(log.contains(SDK_MESSAGE));
        assert!(log.contains("target=2.3.4-dev.5.main.135 os_error=-\n"));
        assert!(!log.contains("northwind"));
        assert!(log.contains("phase=test_handoff pid="));
        assert!(log.contains(&format!("current={VERSION} target=2.3.4-dev.1 os_error=5")));
        for stream in [&output.stdout, &output.stderr] {
            let stream = String::from_utf8_lossy(stream);
            assert!(!stream.contains(SDK_MESSAGE));
            assert!(!stream.contains("phase=test_handoff"));
        }
    }

    /// Only stops a hung child. A slow runner must never reach it.
    const HANG_LIMIT: Duration = Duration::from_secs(60);

    struct HandoffChild(process::Child);

    impl Drop for HandoffChild {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn logger_writes_handoff_record_before_exit() {
        if std::env::var_os(ROOT).is_some() {
            log_writer::HANDOFF_TEST_CHILD.set(()).unwrap();
            super::super::init_logging();
            let version = "2.3.4-dev.1".parse().unwrap();
            assert_eq!(log_writer::handoff_test_record(&version), Some(true));
            process::exit(0);
        }
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("Sidenote/updates/logs");
        let active = directory.join(ACTIVE);
        let queue = log_writer::queue_lock(&directory).unwrap();
        let mut guard = HandoffChild(
            child("logger_writes_handoff_record_before_exit", root.path())
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let child = &mut guard.0;
        let ready = directory.join("handoff-ready");
        let deadline = Instant::now() + HANG_LIMIT;
        while !ready.try_exists().unwrap() {
            assert!(
                child.try_wait().unwrap().is_none(),
                "child exited before readiness"
            );
            assert!(Instant::now() < deadline, "child did not signal readiness");
            thread::sleep(Duration::from_millis(5));
        }

        // A queued writer must leave the legacy lock available to old processes.
        let legacy = super::super::exclusive_at(&directory.join("velopack.log.lock")).unwrap();
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&active)
            .unwrap()
            .write_all(b"legacy\n")
            .unwrap();
        drop(legacy);

        let release_at = Instant::now() + Duration::from_millis(350);
        loop {
            assert!(
                child.try_wait().unwrap().is_none(),
                "child exited while the log lock was held"
            );
            let remaining = release_at.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            thread::sleep(Duration::from_millis(1).min(remaining));
        }
        assert_eq!(fs::read(&active).unwrap(), b"legacy\n");
        queue.unlock().unwrap();
        let deadline = Instant::now() + HANG_LIMIT;
        while child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < deadline, "child hung after queue release");
            thread::sleep(Duration::from_millis(5));
        }
        assert!(child.wait().unwrap().success());
        assert_eq!(
            fs::read_to_string(active).unwrap(),
            format!(
                "legacy\nphase=handoff_started pid={} current={VERSION} target=2.3.4-dev.1 os_error=-\n",
                child.id()
            ),
        );
    }

    #[test]
    fn logger_omits_arguments_payloads_and_console_output() {
        if let Some(root) = std::env::var_os(ROOT) {
            super::super::init_logging();
            let logger = log::logger();
            for (target, args) in [
                (
                    "velopack::app",
                    format!("VelopackApp: Running with args: {SENTINEL}"),
                ),
                (
                    "velopack::manager",
                    format!("About to run Update.exe: {SENTINEL}"),
                ),
                (
                    "velopack::locator",
                    format!("Generated new staging userId: {SENTINEL}"),
                ),
            ] {
                logger.log(
                    &log::Record::builder()
                        .target(target)
                        .level(log::Level::Info)
                        .args(format_args!("{args}"))
                        .build(),
                );
            }
            log::info!(
                target: "velopack::app",
                "VelopackApp: Running with args: credential=synthetic-logger-sentinel"
            );
            log::info!(target: "sidenote::mcp", "VelopackApp: Fast callback hook triggered.");
            log::info!(target: "velopack::app", "VelopackApp: Fast callback hook triggered.");
            wait_for_record(root.into(), "VelopackApp: Fast callback hook triggered.\n");
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let output = child(
            "logger_omits_arguments_payloads_and_console_output",
            root.path(),
        )
        .output()
        .unwrap();
        assert!(output.status.success(), "{output:?}");
        let log =
            fs::read_to_string(root.path().join("Sidenote/updates/logs").join(ACTIVE)).unwrap();
        assert_eq!(log.lines().count(), 1);
        assert!(log.contains(SDK_MESSAGE));
        assert!(!log.contains(SENTINEL));
        for stream in [&output.stdout, &output.stderr] {
            let stream = String::from_utf8_lossy(stream);
            assert!(!stream.contains(SENTINEL));
            assert!(!stream.contains(SDK_MESSAGE));
        }
    }
}
