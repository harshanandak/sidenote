//! One startup check for an existing, verified Hex installation.
use crate::{
    core::hex_pin::{self, Failed, Pending, Phase, Session},
    hex_engine::{EngineState, HexEngine, PROTOCOL},
    hex_install::{self, Installation},
    hex_policy::{self, UserRegistry},
};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

trait Backend {
    fn registry(&mut self) -> &mut impl hex_policy::Backend;
    fn detect(&mut self) -> Installation;
    fn verify(&mut self, install: &Installation) -> bool;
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
    if session.recover(backend.registry())? {
        return Ok(Phase::Unmanaged);
    }
    session.invalidate_ready().map_err(|_| INVALID)?;
    let phase = qualify(&session, backend)?;
    session.set_phase(phase).map_err(|_| INVALID)?;
    Ok(phase)
}

fn qualify(session: &Session, backend: &mut impl Backend) -> Result<Phase> {
    let install = backend.detect();
    let version = match &install {
        Installation::Missing if session.phase() != REJECTED => {
            return Ok(Phase::Pending(Pending::Missing));
        }
        Installation::Installed { version, .. } if backend.verify(&install) => version,
        _ => return Ok(REJECTED),
    };
    let status = backend.status();
    let running = backend.running();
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
}

impl Backend for Windows {
    fn registry(&mut self) -> &mut impl hex_policy::Backend {
        &mut self.registry
    }
    fn detect(&mut self) -> Installation {
        hex_install::detect_raw(&self.root)
    }
    fn verify(&mut self, install: &Installation) -> bool {
        hex_install::verify_for_reconcile(&self.root, install)
    }
    fn status(&mut self) -> Option<EngineState> {
        HexEngine::new().status_for_maintenance().ok()
    }
    fn running(&mut self) -> Option<bool> {
        crate::platform::hex_running().ok()
    }
}

fn desktop_command(args: &[OsString]) -> bool {
    args.is_empty() || matches!(args, [flag, _] if flag == "--data-dir")
}

pub fn startup() {
    use velopack::locator::{LocationContext, auto_locate_app_manifest};
    if !desktop_command(&std::env::args_os().skip(1).collect::<Vec<_>>())
        || !auto_locate_app_manifest(LocationContext::FromCurrentExe)
            .is_ok_and(|app| !app.get_is_portable())
    {
        return;
    }
    let (Some(journal), Some(root)) = (hex_pin::root(), hex_install::install_root()) else {
        crate::listener::log_process("hex_pin_root_unavailable");
        return;
    };
    let mut backend = Windows {
        root,
        registry: UserRegistry,
    };
    let worker = std::thread::Builder::new()
        .name("hex-reconcile".into())
        .spawn(move || match reconcile_in(&journal, &mut backend) {
            Ok(Phase::Failed(_)) | Err(_) => {
                crate::listener::log_process("hex_pin_reconcile_failed")
            }
            _ => {}
        });
    if worker.is_err() {
        crate::listener::log_process("hex_pin_worker_failed");
    }
}

#[cfg(test)]
pub(crate) mod tests;
