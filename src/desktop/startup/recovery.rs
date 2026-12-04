use crate::core::{meeting_delete, settle};
use std::{io, path::Path};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Admission {
    Clean,
    Pending,
    Unknown,
}

/// Check both recovery journals before admitting a cached Home preview.
pub fn preflight(state: &Path) -> Admission {
    match pending(state) {
        Ok(false) => Admission::Clean,
        Ok(true) => Admission::Pending,
        Err(_) => Admission::Unknown,
    }
}

fn pending(state: &Path) -> io::Result<bool> {
    let settle_lock = settle::recovery_lock(state)?;
    let recycle_lock = meeting_delete::recovery_lock(state)?;
    let settling = settle::recovery_pending(state)?;
    let recycling = meeting_delete::recovery_pending(state)?;
    settle_lock.verify()?;
    recycle_lock.verify()?;
    Ok(settling || recycling)
}
