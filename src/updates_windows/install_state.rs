use super::install_record::{Diagnostic, ListenerWork, PipelineWork, Record, read};
use super::pipeline_diagnostic::{Detail, PENDING};
use super::{INSTALL_LISTENER_ERROR, InstallGuard, PIPELINE_INSTALL_ERROR, VERSION};
use std::{
    fs,
    io::{self, Write},
    path::Path,
};

const RECEIPT: &str = "install-hook.complete";
const PIPELINE: &str = "pipeline-install.pending";
const ACTIVATION_FAILED: &str = "pipeline-install.activation-failed";
const DEFERRED_PIPELINE: &str = concat!(env!("CARGO_PKG_VERSION"), "\ndeferred");
const RESUME: &str = "update-listener.resume";
pub(super) const CONTENTION: &str = "Another install hook is reconciling Sidenote. Try again.";
pub(super) const ROLLBACK: &str =
    "The update finished, but the listener could not restart. Check its Sidenote task.";

#[derive(Debug, PartialEq, Eq)]
pub(super) enum PipelineCompletion {
    Complete,
    NotConfigured,
    Deferred,
}

impl Record {
    fn from_legacy(directory: &Path) -> Self {
        let saved = saved_status(directory);
        let listener_diagnostic = saved["error"]
            .as_str()
            .filter(|error| listener_error(error, &saved))
            .map(|_| Diagnostic::ListenerRecovery);
        Self {
            schema_version: 1,
            app_version: VERSION.into(),
            listener_work: if listener_pending(directory) {
                ListenerWork::Pending
            } else {
                ListenerWork::Complete
            },
            pipeline_work: if pipeline_pending(directory) {
                PipelineWork::Pending
            } else {
                PipelineWork::Complete
            },
            listener_diagnostic,
            pipeline_diagnostic: (saved["error"].as_str() == Some(PIPELINE_INSTALL_ERROR))
                .then_some(Diagnostic::PipelineInstall),
        }
    }

    pub(super) fn needs_listener_recovery(&self) -> bool {
        self.app_version != VERSION || self.listener_work == ListenerWork::Pending
    }

    pub(super) fn pipeline_pending(&self) -> bool {
        self.pipeline_work == PipelineWork::Pending
    }
}

fn saved_status(directory: &Path) -> serde_json::Value {
    fs::read(directory.join("updates.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn listener_error(error: &str, saved: &serde_json::Value) -> bool {
    match error {
        CONTENTION | PIPELINE_INSTALL_ERROR => false,
        INSTALL_LISTENER_ERROR | ROLLBACK => true,
        _ => saved["reconcile_error"] == true && saved["error"].as_str() == Some(error),
    }
}

pub(super) fn owns_error(directory: &Path, error: &str) -> bool {
    matches!(error, CONTENTION | PIPELINE_INSTALL_ERROR)
        || listener_error(error, &saved_status(directory))
}

pub(super) fn status_record(directory: &Path) -> Result<(Record, bool), String> {
    let record = read(directory)?;
    let canonical = record.is_some();
    Ok((
        record.unwrap_or_else(|| Record::from_legacy(directory)),
        canonical,
    ))
}

// Display and feed status can sample the legacy files without install admission.
pub(super) fn pipeline_pending(directory: &Path) -> bool {
    directory.join(PIPELINE).exists()
}

pub(super) fn pipeline_deferred(directory: &Path) -> bool {
    !directory.join(ACTIVATION_FAILED).exists()
        && fs::read(directory.join(PIPELINE))
            .is_ok_and(|bytes| bytes == DEFERRED_PIPELINE.as_bytes())
}

pub(super) fn listener_pending(directory: &Path) -> bool {
    directory.join(RESUME).exists()
}

pub(super) fn completion_receipt_version(directory: &Path) -> Option<String> {
    fs::read_to_string(directory.join(RECEIPT)).ok()
}

#[cfg(test)]
pub(super) fn pipeline_version(directory: &Path) -> Option<String> {
    fs::read_to_string(directory.join(PIPELINE)).ok()
}

fn write_atomic(directory: &Path, name: &str, contents: &[u8]) -> io::Result<()> {
    let mut temp = tempfile::NamedTempFile::new_in(directory)?;
    temp.write_all(contents)?;
    temp.as_file().sync_all()?;
    crate::platform::replace_file(&temp.into_temp_path(), &directory.join(name))
}

fn is_truncated_version_prefix(marker: &[u8]) -> bool {
    !marker.is_empty() && marker.len() < VERSION.len() && VERSION.as_bytes().starts_with(marker)
}

impl InstallGuard<'_> {
    pub(super) fn listener_pending(&self) -> bool {
        listener_pending(self.directory)
    }

    pub(super) fn mark_listener_pending(&self) -> io::Result<()> {
        write_atomic(self.directory, RESUME, b"resume")
    }

    pub(super) fn clear_listener_pending(&self) -> io::Result<()> {
        fs::remove_file(self.directory.join(RESUME))
    }

    fn write_pipeline_pending(&self, marker: &str) -> Result<(), String> {
        write_atomic(self.directory, PIPELINE, marker.as_bytes())
            .map_err(|error| self.pipeline.io_error("pending_write", &error))
    }

    pub(super) fn activate_pipeline_retry(&self, repair_malformed: bool) -> Result<(), String> {
        let Ok(marker) = fs::read(self.directory.join(PIPELINE)) else {
            return Ok(());
        };
        let version = marker.strip_suffix(b"\ndeferred").unwrap_or(&marker);
        let version = std::str::from_utf8(version)
            .ok()
            .and_then(|version| semver::Version::parse(version).ok());
        // A malformed or prefix-truncated legacy marker still records debt.
        // Preserve recognizable foreign versions that are not prefixes of VERSION.
        if marker == DEFERRED_PIPELINE.as_bytes()
            || (repair_malformed && (version.is_none() || is_truncated_version_prefix(&marker)))
        {
            self.write_pipeline_pending(VERSION).inspect_err(|_| {
                let _ = fs::File::create(self.directory.join(ACTIVATION_FAILED));
            })?;
        }
        Ok(())
    }

    pub(super) fn begin_reconciliation(&self, defer: bool) -> Result<bool, String> {
        let receipt = self.directory.join(RECEIPT);
        let current = completion_receipt_version(self.directory).as_deref() == Some(VERSION)
            && !pipeline_pending(self.directory);
        if receipt.exists() {
            fs::remove_file(&receipt).map_err(|_| "Could not retire install hook completion.")?;
        }
        self.write_pipeline_pending(if defer { DEFERRED_PIPELINE } else { VERSION })?;
        let failed = self.directory.join(ACTIVATION_FAILED);
        if defer && failed.exists() {
            fs::remove_file(failed)
                .map_err(|error| self.pipeline.io_error("pending_write", &error))?;
        }
        self.mark_listener_pending()
            .map_err(|_| INSTALL_LISTENER_ERROR)?;
        Ok(current)
    }

    pub(super) fn finish_reconciliation(
        &self,
        listener_recovered: bool,
        pipeline_complete: bool,
    ) -> Result<(), String> {
        if listener_recovered {
            if pipeline_complete {
                self.publish_completion_receipt()?;
            }
            self.clear_listener_pending()
                .map_err(|_| "Could not clear listener restart state.")?;
        }
        Ok(())
    }

    pub(super) fn publish_completion_receipt(&self) -> Result<(), String> {
        write_atomic(self.directory, RECEIPT, VERSION.as_bytes())
            .map_err(|_| "Could not save install hook completion.".into())
    }
}

pub(super) fn install_pending_pipeline(
    guard: &InstallGuard<'_>,
    install: impl FnOnce() -> Result<PipelineCompletion, String>,
    clear_status: impl FnOnce() -> Result<(), String>,
) -> Result<bool, String> {
    let marker = guard.directory.join(PIPELINE);
    if !marker.exists() {
        return Ok(false);
    }
    let version =
        fs::read(&marker).map_err(|error| guard.pipeline.io_error("pending_read", &error))?;
    if version != VERSION.as_bytes() {
        return Err(guard.pipeline.fail(
            Detail("pending_read", "version_mismatch", PENDING, None),
            None,
        ));
    }
    if matches!(install()?, PipelineCompletion::Deferred) {
        return Ok(false);
    }
    clear_status()?;
    fs::remove_file(marker).map_err(|error| guard.pipeline.io_error("pending_remove", &error))?;
    let _ = fs::remove_file(guard.directory.join(ACTIVATION_FAILED));
    Ok(true)
}
