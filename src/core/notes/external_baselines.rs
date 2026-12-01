use super::transcript;
use crate::core::{live::ROLLING_MAX_BYTES, meeting_router::inputs::Snapshot, store_io};
use std::{io, path::Path};

pub(crate) const FILE: &str = "sidenote-part-baselines.bin";
pub(crate) const MAX_BYTES: u64 = ROLLING_MAX_BYTES;

pub(crate) fn read(folder: &Path) -> io::Result<Vec<u8>> {
    Snapshot::read_file(&folder.join(FILE), MAX_BYTES)
}

/// Returns the exact UTF-8 payload for each saved part, in snapshot order.
pub(crate) fn frames(bytes: &[u8], part_count: usize) -> io::Result<Vec<&str>> {
    if bytes.len() as u64 > MAX_BYTES {
        return Err(store_io::invalid("Meeting part baselines are too large"));
    }
    let invalid_frame = || store_io::invalid("Invalid meeting part baseline framing");
    let mut remaining = bytes;
    let mut frames = Vec::new();
    for _ in 0..part_count {
        let (header, payload) = remaining
            .split_first_chunk::<8>()
            .ok_or_else(invalid_frame)?;
        let len = usize::try_from(u64::from_le_bytes(*header)).map_err(|_| invalid_frame())?;
        let (frame, rest) = payload.split_at_checked(len).ok_or_else(invalid_frame)?;
        let frame = std::str::from_utf8(frame)
            .map_err(|_| store_io::invalid("Invalid preferred transcript encoding"))?;
        for line in frame.lines().filter(|line| !line.trim().is_empty()) {
            let invalid_row = || store_io::invalid("Invalid preferred transcript row");
            let row = serde_json::from_str(line).map_err(|_| invalid_row())?;
            if !transcript::valid_external_row(&row) {
                return Err(invalid_row());
            }
        }
        frames.push(frame);
        remaining = rest;
    }
    if !remaining.is_empty() {
        return Err(invalid_frame());
    }
    Ok(frames)
}
