//! One startup check for an existing, verified Hex installation.
use crate::{
    core::hex_pin::{self, Failed, Pending, Phase, Session},
    hex_engine::{EngineState, HexEngine, PROTOCOL},
    hex_install::{self, InstallCheck, Installation},
    hex_policy::{self, UserRegistry},
};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

trait Backend {
    fn registry(&mut self) -> &mut impl hex_policy::Backend;
    fn detect(&mut self) -> Installation;
    fn verify(&mut self, install: &Installation) -> InstallCheck;
    fn install_key(&mut self, install: &Installation) -> String {
        hex_install::install_key(install)
    }
    fn status(&mut self) -> Option<EngineState>;
    fn running(&mut self) -> Option<bool>;
}

const AWAIT_EXIT: Phase = Phase::Pending(Pending::AwaitExit);
const AWAIT_LAUNCH: Phase = Phase::Pending(Pending::AwaitLaunch);
const INVALID: Phase = Phase::Failed(Failed::InvalidJournal);
const REJECTED: Phase = Phase::Failed(Failed::RejectedInstall);
type Result<T> = std::result::Result<T, Phase>;

fn reconcile_in(root: &Path, backend: &mut impl Backend) -> Result<Phase> {
    let session = Session::open(root)?;
    session.accept(None).map_err(|_| INVALID)?;
    if session.recover(backend.registry())? {
        return Ok(Phase::Unmanaged);
    }
    let pin_changed = session.pin_changed();
    session.invalidate_ready().map_err(|_| INVALID)?;
    let phase = qualify(&session, backend, pin_changed)?;
    session.set_phase(phase).map_err(|_| INVALID)?;
    Ok(phase)
}

/// A rejected install is re-tested on startup, but a spent budget stops the retry rather than
/// re-verifying the same files on every start. Another build cannot be hash-checked, so it counts
/// as installed only while Hex answers with exactly the version and files recorded on disk.
fn qualify(session: &Session, backend: &mut impl Backend, pin_changed: bool) -> Result<Phase> {
    let install = backend.detect();
    let key = backend.install_key(&install);
    if !session
        .retry_rejection(&key, pin_changed)
        .map_err(|_| INVALID)?
    {
        return Ok(REJECTED);
    }
    let (version, check) = match &install {
        Installation::Missing if session.phase() != REJECTED => {
            return Ok(Phase::Pending(Pending::Missing));
        }
        Installation::Installed { version, .. } => (version, backend.verify(&install)),
        _ => return Ok(REJECTED),
    };
    let status = backend.status();
    let running = backend.running();
    if check == InstallCheck::Rejected {
        return Ok(REJECTED);
    }
    let usable = check == InstallCheck::Verified
        || (check == InstallCheck::Unpinned
            && status.as_ref().is_some_and(|state| {
                state.running && state.protocol == PROTOCOL && state.version == *version
            }));
    if !usable {
        if check == InstallCheck::Unpinned
            && running == Some(true)
            && status
                .as_ref()
                .is_some_and(|state| state.version != *version)
        {
            return Ok(REJECTED);
        }
        if check == InstallCheck::Unpinned {
            session
                .record_candidate(Some(key.as_str()))
                .map_err(|_| INVALID)?;
        }
        return Ok(AWAIT_EXIT);
    }
    if check == InstallCheck::Unpinned {
        session.accept(Some(key.as_str())).map_err(|_| INVALID)?;
    }
    match (backend.detect() == install, running, status) {
        (false, Some(true), _) => Ok(AWAIT_EXIT),
        (false, _, _) => Ok(REJECTED),
        (true, Some(true), Some(state))
            if session.witnessed()
                && state.running
                && state.protocol == PROTOCOL
                && state.version == *version
                && state.recording.is_none()
                && state.dictating == Some(false)
                && state.meeting_state == "idle"
                && state.capture_state == "idle"
                && state.model.preparing.is_none()
                && state.model.id.as_deref() == Some("parakeet_unified_en") =>
        {
            session.recover(backend.registry())?;
            Ok(Phase::Ready)
        }
        (true, Some(false), None) if backend.running() == Some(false) => {
            if session.witnessed() {
                return Ok(AWAIT_LAUNCH);
            }
            if !session.applied() {
                hex_pin::apply_locked(session, backend.registry(), true)?;
            }
            match backend.running() {
                Some(false) => session.witness_exit(),
                _ => Ok(AWAIT_EXIT),
            }
        }
        _ => Ok(AWAIT_EXIT),
    }
}

struct Windows {
    root: PathBuf,
    registry: UserRegistry,
    observed: Option<EngineState>,
}

impl Backend for Windows {
    fn registry(&mut self) -> &mut impl hex_policy::Backend {
        &mut self.registry
    }
    fn detect(&mut self) -> Installation {
        hex_install::detect_raw(&self.root)
    }
    fn verify(&mut self, install: &Installation) -> InstallCheck {
        hex_install::verify_for_reconcile(&self.root, install)
    }
    fn status(&mut self) -> Option<EngineState> {
        self.observed
            .clone()
            .or_else(|| HexEngine::new().status_for_maintenance().ok())
    }
    fn running(&mut self) -> Option<bool> {
        if self.observed.is_some() {
            Some(true)
        } else {
            crate::platform::hex_running().ok()
        }
    }
}

fn desktop_command(args: &[OsString]) -> bool {
    args.is_empty() || matches!(args, [flag, _] if flag == "--data-dir")
}

fn reconcile_failure_message(outcome: Result<Phase>) -> Option<String> {
    let (result, phase) = match outcome {
        Ok(Phase::Failed(failure)) => ("failed_phase", Phase::Failed(failure)),
        Err(phase) => ("error", phase),
        Ok(Phase::Pending(_) | Phase::Ready | Phase::Unmanaged) => return None,
    };
    let reason = match phase {
        Phase::Failed(Failed::RejectedInstall) => "rejected_install",
        Phase::Failed(Failed::InvalidJournal) => "invalid_journal",
        Phase::Failed(Failed::PolicyConflict) => "policy_conflict",
        Phase::Pending(Pending::Busy) => "journal_busy",
        Phase::Pending(Pending::PolicyUncertain) => "policy_uncertain",
        Phase::Pending(Pending::PolicyFinalize) => "policy_finalize",
        Phase::Pending(Pending::ReverseFinalize) => "reverse_finalize",
        Phase::Pending(Pending::Missing) => "missing",
        Phase::Pending(Pending::AwaitExit) => "await_exit",
        Phase::Pending(Pending::AwaitLaunch) => "await_launch",
        Phase::Ready => "ready",
        Phase::Unmanaged => "unmanaged",
    };
    Some(format!(
        "hex_pin_reconcile_failed result={result} reason={reason}"
    ))
}

static STARTUP_ENABLED: AtomicBool = AtomicBool::new(false);
static STARTUP_CLAIMED: AtomicBool = AtomicBool::new(false);

pub fn enable_startup() {
    STARTUP_ENABLED.store(true, Ordering::Release);
}

/// The entry points and build the reconciliation is allowed in. `STARTUP_ENABLED` stays set so
/// the later live-status reconcile can reuse the same decision the startup one made.
fn eligible() -> bool {
    use velopack::locator::{LocationContext, auto_locate_app_manifest};
    STARTUP_ENABLED.load(Ordering::Acquire)
        && desktop_command(&std::env::args_os().skip(1).collect::<Vec<_>>())
        && auto_locate_app_manifest(LocationContext::FromCurrentExe)
            .is_ok_and(|app| !app.get_is_portable())
}

pub fn startup() {
    if STARTUP_CLAIMED.load(Ordering::Acquire) {
        return;
    }
    if !eligible() || STARTUP_CLAIMED.swap(true, Ordering::AcqRel) {
        return;
    }
    let (Some(journal), Some(root)) = (hex_pin::root(), hex_install::install_root()) else {
        crate::listener::log_process("hex_pin_root_unavailable");
        return;
    };
    let mut backend = Windows {
        root,
        registry: UserRegistry,
        observed: None,
    };
    if let Some(message) = reconcile_failure_message(reconcile_in(&journal, &mut backend)) {
        crate::listener::log_process(&message);
    }
}

/// Reconciles from a status sample that already proves Hex is answering, so a build whose
/// version differs from the pin is accepted once Hex confirms the exact install on disk.
/// Returns false when the journal was busy, so the caller can retry on a later sample.
pub fn running(status: EngineState) -> bool {
    if !eligible() {
        return true;
    }
    let (Some(journal), Some(root)) = (hex_pin::root(), hex_install::install_root()) else {
        return true;
    };
    let mut backend = Windows {
        root,
        registry: UserRegistry,
        observed: Some(status),
    };
    let outcome = reconcile_in(&journal, &mut backend);
    let busy = outcome == Err(Phase::Pending(Pending::Busy));
    if let Some(message) = reconcile_failure_message(outcome) {
        crate::listener::log_process(&message);
    }
    !busy
}

#[cfg(test)]
pub(crate) mod tests;
