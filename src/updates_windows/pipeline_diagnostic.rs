use super::{PIPELINE_INSTALL_ERROR, log_writer};
use crate::platform::update_processes::live_creation_time;
use std::{
    cell::RefCell,
    fs::File,
    io::{self, Read},
    path::Path,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

const STAGES: &str = "initialize mutex input profile settings bundle pointer_selection pointer_read \
    manifest_read member_read generation_create member_stage manifest_stage legacy_read legacy_backup \
    entry_replace pointer_publish";
const REASONS: &str = "invalid busy missing_setting hash_mismatch \
    missing_file io_error unsupported_root";
pub(super) const SETTINGS: &str = "HEX_MEETING_PROJECT HEX_MEETING_PROJECT_PATTERN \
    HEX_MEETING_PROJECT_CONTEXT_PATTERN HEX_MEETING_KB_REPO HEX_MEETING_OWNER_NAME \
    HEX_MEETING_COMPANY_NAME HEX_MEETING_PRODUCT_NAME HEX_TE_ASR_MODEL";
pub(super) const PENDING: &str = "updates/pipeline-pending";
pub(super) const ENV: &str = "SIDENOTE_PIPELINE_DIAGNOSTIC";
const MAX_RECORD: usize = 256;

#[derive(Clone, Copy)]
pub(super) struct Detail(
    pub &'static str,
    pub &'static str,
    pub &'static str,
    pub Option<i32>,
);

pub(super) fn read(path: &Path, mut members: impl Iterator<Item = &'static str>) -> Option<Detail> {
    let mut text = String::new();
    File::open(path)
        .ok()?
        .take(MAX_RECORD as u64 + 1)
        .read_to_string(&mut text)
        .ok()?;
    if text.len() > MAX_RECORD {
        return None;
    }
    let [stage, reason, target, native] = text.split('|').collect::<Vec<_>>().try_into().ok()?;
    let stage = STAGES
        .split_ascii_whitespace()
        .find(|&item| item == stage)?;
    let reason = REASONS
        .split_ascii_whitespace()
        .find(|&item| item == reason)?;
    let fixed = match stage {
        "settings" => SETTINGS,
        "pointer_selection" | "pointer_read" | "pointer_publish" => ".pipeline-current.json",
        "manifest_read" | "manifest_stage" => ".generation.json",
        "entry_replace" => "hex-meeting-watch.ps1",
        "profile" => "scripts/root",
        "member_read" | "member_stage" | "legacy_read" => "",
        "legacy_backup" => "scripts/backups",
        _ => "-",
    };
    let target = fixed
        .split_ascii_whitespace()
        .find(|&item| item == target)
        .or_else(|| {
            if matches!(
                stage,
                "member_read" | "member_stage" | "legacy_read" | "bundle" | "legacy_backup"
            ) {
                members.find(|&item| item == target)
            } else {
                None
            }
        })?;
    let native = match native {
        "-" if reason != "io_error" => None,
        raw if matches!(reason, "io_error" | "missing_file") => {
            let code = raw.parse::<u16>().ok()?;
            if code == 0 || code.to_string() != raw {
                return None;
            }
            Some(i32::from(code))
        }
        _ => return None,
    };
    if reason == "missing_setting" && stage != "settings" {
        return None;
    }
    Some(Detail(stage, reason, target, native))
}

pub(super) struct Run {
    pub mode: &'static str,
    pub started: Instant,
    pub deadline: Option<Instant>,
    failure: RefCell<Option<(Detail, Option<i32>, Instant)>>,
}

#[cfg(test)]
impl From<Instant> for Run {
    fn from(started: Instant) -> Self {
        Self::new("test_hook", started)
    }
}

impl Run {
    pub fn new(mode: &'static str, started: Instant) -> Self {
        Self {
            mode,
            started,
            deadline: None,
            failure: RefCell::new(None),
        }
    }

    fn format(&self, detail: &Detail, exit: Option<i32>, now: Instant) -> String {
        let Detail(stage, reason, target, os_error) = *detail;
        let mode = self.mode;
        let elapsed = now.duration_since(self.started).as_millis();
        let remaining = self
            .deadline
            .map(|end| end.saturating_duration_since(now).as_millis());
        let scopes = if stage == "settings" && reason == "missing_setting" {
            " scopes=process,user"
        } else {
            ""
        };
        fn value(number: Option<impl ToString>) -> String {
            number.map_or_else(|| "-".into(), |number| number.to_string())
        }
        let (remaining, exit, os_error) = (value(remaining), value(exit), value(os_error));
        format!(
            "mode={mode} elapsed_ms={elapsed} remaining_ms={remaining} stage={stage} \
            reason={reason} target={target} exit={exit} os_error={os_error}{scopes}"
        )
    }

    pub fn record(&self, detail: Detail, exit: Option<i32>, failed: bool) {
        let now = Instant::now();
        if failed && self.failure.borrow().is_none() {
            self.failure.replace(Some((detail, exit, now)));
        }
        let wait = failed || (detail.0 == "child_exit" && self.mode == "after_update_fast");
        self.write(&self.format(&detail, exit, now), wait);
    }

    /// Log how long the process ran before the hook: a new executable can be slow to load.
    pub fn hook_started(&self) {
        const FILETIME_TO_UNIX_EPOCH_MS: u128 = 11_644_473_600_000;
        let created = live_creation_time(std::process::id()).ok().flatten();
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok();
        let age = created.zip(now).map_or_else(
            || "-".into(),
            |(created, now)| {
                (now.as_millis() + FILETIME_TO_UNIX_EPOCH_MS)
                    .saturating_sub(u128::from(created) / 10_000)
                    .to_string()
            },
        );
        self.write_hook(&format!(
            "mode={} stage=hook reason=start process_age_ms={age}",
            self.mode
        ));
    }

    pub fn step(&self, stage: &'static str, ok: bool) {
        let reason = if ok { "complete" } else { "failed" };
        self.write_hook(&self.format(&Detail(stage, reason, "-", None), None, Instant::now()));
    }

    /// The fast hook's process exits as soon as it returns, so its lines wait for the write.
    fn write_hook(&self, fields: &str) {
        self.write(fields, self.mode == "after_update_fast");
    }

    fn write(&self, fields: &str, wait: bool) {
        let pid = std::process::id();
        let current = log_writer::current_version();
        let line = format!("phase=pipeline_install pid={pid} current={current} {fields}\n");
        match self.deadline.filter(|_| wait) {
            Some(deadline) => log_writer::record_until(line, deadline),
            None => log_writer::record(line, wait),
        }
    }

    pub fn fail(&self, detail: Detail, exit: Option<i32>) -> String {
        self.record(detail, exit, true);
        PIPELINE_INSTALL_ERROR.into()
    }

    pub fn io_error(&self, stage: &'static str, error: &io::Error) -> String {
        self.fail(Self::io_detail(stage, error), None)
    }

    fn io_detail(stage: &'static str, error: &io::Error) -> Detail {
        let target = match stage {
            "status_save" => "updates/status",
            "pending_write" | "pending_read" | "pending_remove" => PENDING,
            _ => "-",
        };
        let native = error.raw_os_error();
        Detail(stage, "diagnostic_unavailable", target, native)
    }

    pub fn final_status_save_error(&self, error: &io::Error) -> String {
        let detail = Self::io_detail("status_save", error);
        let fields = self.format(&detail, None, Instant::now());
        self.write(&fields, true);
        format!("Could not save installation status. ({fields})")
    }

    pub fn explain(&self, error: String) -> String {
        if error == PIPELINE_INSTALL_ERROR
            && let Some((detail, exit, now)) = self.failure.borrow().as_ref()
        {
            return format!("{error} ({})", self.format(detail, *exit, *now));
        }
        error
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn pipeline_diagnostics_reject_untrusted_fields() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("record");
        let read_record = |wire: &[u8]| {
            fs::write(&path, wire).unwrap();
            read(&path, ["meeting-audio.py"].into_iter())
        };
        for bad in [
            &b" "[..],
            b"unknown|invalid|-|-",
            b"input|raw exception text|-|-",
            b"member_read|missing_file|unknown.py|-",
            b"member_read|missing_file|C:\\synthetic\\meeting-audio.py|-",
            b"member_read|missing_file|../meeting-audio.py|-",
            b"member_read|missing_file|meeting-audio.py\n|-",
            b"settings|missing_setting|unknown_setting|-",
            b"settings|missing_setting|meeting-audio.py|-",
            b"input|invalid|-|-|{\"credential\":\"synthetic-secret\"}",
            b"input|invalid|-|\xff",
            b"settings|missing_setting|HEX_TE_ASR_MODEL|1",
            b"pointer_publish|io_error|.pipeline-current.json|+32",
            &[b'a'; MAX_RECORD + 1],
        ] {
            assert!(read_record(bad).is_none());
        }
        let run = Run::new("startup", Instant::now());
        let detail = read_record(b"settings|missing_setting|HEX_TE_ASR_MODEL|-").unwrap();
        assert!(run.format(&detail, Some(1), Instant::now()).ends_with(
            "stage=settings reason=missing_setting target=HEX_TE_ASR_MODEL exit=1 os_error=- scopes=process,user"
        ));
        let detail = read_record(b"pointer_publish|io_error|.pipeline-current.json|32").unwrap();
        assert!(run.format(&detail, Some(1), Instant::now()).ends_with(
            "stage=pointer_publish reason=io_error target=.pipeline-current.json exit=1 os_error=32"
        ));
    }
}
