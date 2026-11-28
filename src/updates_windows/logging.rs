use super::{VERSION, exclusive_at};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    process,
    sync::OnceLock,
    time::Duration,
};
use windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION;

const MAX_FILE: u64 = 1024 * 1024;
const MAX_RECORD: usize = 8 * 1024;
const ACTIVE: &str = "velopack.log";
const ARCHIVE: &str = "velopack.log.old";
static LOGGER: OnceLock<UpdateLogger> = OnceLock::new();

struct UpdateLogger(PathBuf);

pub(super) fn init(update_data: PathBuf) {
    let logger = LOGGER.get_or_init(|| UpdateLogger(update_data.join("logs")));
    if log::set_logger(logger).is_ok() {
        log::set_max_level(log::LevelFilter::Info);
    }
}

pub(super) fn event(phase: &'static str, target: Option<&semver::Version>, os_error: Option<i32>) {
    if let Some(logger) = LOGGER.get() {
        let target = target.map(ToString::to_string);
        let os_error = os_error.map(|code| code.to_string());
        let record = format!(
            "phase={phase} pid={} current={VERSION} target={} os_error={}\n",
            process::id(),
            target.as_deref().unwrap_or("-"),
            os_error.as_deref().unwrap_or("-"),
        );
        let _ = append_record(&logger.0, record.as_bytes());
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
        let _ = append_record(&self.0, line.as_bytes());
    }

    fn flush(&self) {}
}

fn write_lock(directory: &Path) -> io::Result<File> {
    let path = directory.join("velopack.log.lock");
    for _ in 0..20 {
        match exclusive_at(&path) {
            Err(error) if error.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32) => {
                std::thread::sleep(Duration::from_millis(5));
            }
            result => return result,
        }
    }
    exclusive_at(&path)
}

fn append_record(directory: &Path, record: &[u8]) -> io::Result<()> {
    if record.len() > MAX_RECORD {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let _lock = write_lock(directory)?;
    let active = directory.join(ACTIVE);
    match fs::metadata(&active) {
        Ok(metadata) if metadata.len() > MAX_FILE => fs::remove_file(&active)?,
        Ok(metadata) if metadata.len() + record.len() as u64 > MAX_FILE => {
            fs::rename(&active, directory.join(ARCHIVE))?;
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(&active)?
        .write_all(record)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    const ROOT: &str = "SIDENOTE_TEST_UPDATE_LOG_ROOT";
    const WRITER: &str = "SIDENOTE_TEST_UPDATE_LOG_WRITER";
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

    #[test]
    fn logger_writes_velopack_records_to_update_data() {
        if std::env::var_os(ROOT).is_some() {
            super::super::init_logging();
            log::info!(target: "velopack::app", "VelopackApp: Fast callback hook triggered.");
            let version = "2.3.4-dev.1".parse().unwrap();
            event("test_handoff", Some(&version), Some(5));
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

    #[test]
    fn logger_omits_arguments_payloads_and_console_output() {
        if std::env::var_os(ROOT).is_some() {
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
            log::info!(target: "sidenote::mcp", "VelopackApp: Fast callback hook triggered.");
            log::info!(target: "velopack::app", "VelopackApp: Fast callback hook triggered.");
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
