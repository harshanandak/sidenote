use super::{VERSION, log_writer};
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
            "phase=velopack pid={} current={VERSION} level={} message={message}\n",
            process::id(),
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
    use super::log_writer::event;
    use super::*;
    use std::{
        fs,
        io::{Read, Write},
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
        assert!(log.contains("phase=test_handoff pid="));
        assert!(log.contains(&format!("current={VERSION} target=2.3.4-dev.1 os_error=5")));
        for stream in [&output.stdout, &output.stderr] {
            let stream = String::from_utf8_lossy(stream);
            assert!(!stream.contains(SDK_MESSAGE));
            assert!(!stream.contains("phase=test_handoff"));
        }
    }

    #[test]
    fn logger_writes_handoff_record_before_exit() {
        if std::env::var_os(ROOT).is_some() {
            log_writer::HANDOFF_TEST_TIMINGS
                .set((Duration::from_millis(500), Duration::from_millis(750)))
                .unwrap();
            super::super::init_logging();
            let version = "2.3.4-dev.1".parse().unwrap();
            std::io::stderr().write_all(b"R").unwrap();
            let started = Instant::now();
            event("handoff_started", Some(&version), None, true);
            process::exit(i32::from(started.elapsed() <= Duration::from_millis(25)));
        }
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("Sidenote/updates/logs");
        let lock = super::super::exclusive_at(&directory.join("velopack.log.lock")).unwrap();
        let mut child = child("logger_writes_handoff_record_before_exit", root.path())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut ready = [0];
        child.stderr.take().unwrap().read_exact(&mut ready).unwrap();
        assert_eq!(ready, *b"R");

        // Hold through the old 25 ms wait while leaving time for the writer's retries.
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
        drop(lock);
        assert!(child.wait().unwrap().success());
        assert_eq!(
            fs::read_to_string(directory.join(ACTIVE)).unwrap(),
            format!(
                "phase=handoff_started pid={} current={VERSION} target=2.3.4-dev.1 os_error=-\n",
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
