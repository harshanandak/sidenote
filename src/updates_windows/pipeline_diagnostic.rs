use super::{PIPELINE_INSTALL_ERROR, VERSION, log_writer};
use std::{
    cell::{Cell, RefCell},
    fs::File,
    io::{self, Read},
    path::Path,
    time::Instant,
};

const STAGES: &str = "initialize mutex input profile settings bundle pointer_selection pointer_read \
    manifest_read member_read generation_create member_stage manifest_stage legacy_read legacy_backup \
    entry_replace pointer_publish";
const REASONS: &str = "in_progress complete not_configured invalid busy missing_setting hash_mismatch \
    missing_file io_error unsupported_root";
pub(super) const SETTINGS: &str = "HEX_MEETING_PROJECT HEX_MEETING_PROJECT_PATTERN \
    HEX_MEETING_PROJECT_CONTEXT_PATTERN HEX_MEETING_KB_REPO HEX_MEETING_OWNER_NAME \
    HEX_MEETING_COMPANY_NAME HEX_MEETING_PRODUCT_NAME HEX_TE_ASR_MODEL";
const TARGETS: &str = "- scripts/root scripts/backups .pipeline-current.json .generation.json";
pub(super) const ENV: &str = "SIDENOTE_PIPELINE_DIAGNOSTIC";

pub(super) struct Detail(
    pub &'static str,
    pub &'static str,
    pub &'static str,
    pub Option<i32>,
);

pub(super) fn read(path: &Path, members: impl Iterator<Item = &'static str>) -> Option<Detail> {
    let mut text = String::new();
    File::open(path)
        .ok()?
        .take(257)
        .read_to_string(&mut text)
        .ok()?;
    if text.len() > 256 {
        return None;
    }
    let [stage, reason, target, native] = text.split('|').collect::<Vec<_>>().try_into().ok()?;
    let stage = STAGES
        .split_ascii_whitespace()
        .find(|&item| item == stage)?;
    let reason = REASONS
        .split_ascii_whitespace()
        .find(|&item| item == reason)?;
    let target = TARGETS
        .split_ascii_whitespace()
        .chain(SETTINGS.split_ascii_whitespace())
        .chain(members)
        .find(|&item| item == target)?;
    let native = match native {
        "-" => None,
        raw => {
            let code = raw.parse::<u16>().ok()?;
            if code == 0 || code.to_string() != raw {
                return None;
            }
            Some(i32::from(code))
        }
    };
    Some(Detail(stage, reason, target, native))
}

pub(super) struct Attempt {
    pub mode: &'static str,
    pub started: Instant,
    pub deadline: Cell<Option<Instant>>,
    failure: RefCell<Option<(Detail, Option<i32>, Instant)>>,
}

impl Attempt {
    pub fn new(started: Instant) -> Self {
        Self {
            mode: "startup",
            started,
            deadline: Cell::new(None),
            failure: RefCell::new(None),
        }
    }

    fn format(&self, detail: &Detail, exit: Option<i32>, now: Instant) -> String {
        let Detail(stage, reason, target, os_error) = *detail;
        let mode = self.mode;
        let elapsed = now.duration_since(self.started).as_millis();
        let remaining = self
            .deadline
            .get()
            .map(|end| end.saturating_duration_since(now).as_millis());
        let scopes = if stage == "settings" {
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
        let fields = self.format(&detail, exit, now);
        let pid = std::process::id();
        log_writer::record(
            format!("phase=pipeline_install pid={pid} current={VERSION} {fields}\n"),
            failed,
        );
        if failed && self.failure.borrow().is_none() {
            self.failure.replace(Some((detail, exit, now)));
        }
    }

    pub fn fail(
        &self,
        stage: &'static str,
        reason: &'static str,
        error: Option<io::Error>,
    ) -> String {
        let target = match stage {
            "status_save" => "updates/status",
            _ if stage.starts_with("pending_") => "updates/pipeline-pending",
            _ => "-",
        };
        self.record(
            Detail(stage, reason, target, error.and_then(|e| e.raw_os_error())),
            None,
            true,
        );
        PIPELINE_INSTALL_ERROR.into()
    }

    pub fn explain(&self, error: String) -> String {
        match &*self.failure.borrow() {
            Some((detail, exit, time)) if error == PIPELINE_INSTALL_ERROR => {
                format!("{error} ({})", self.format(detail, *exit, *time))
            }
            _ => error,
        }
    }
}
