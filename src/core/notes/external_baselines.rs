use super::transcript;
use crate::core::{
    file_reads, live::ROLLING_MAX_BYTES, meeting_router::inputs::Snapshot, store_io,
};
use std::{io, path::Path};

pub(crate) const FILE: &str = "sidenote-part-baselines.bin";
pub(crate) const MAX_BYTES: u64 = ROLLING_MAX_BYTES;

pub(crate) struct PreparedSnapshot {
    pub manifest: Vec<u8>,
    pub parts: Vec<u8>,
    pub transcript: Vec<u8>,
    pub baselines: Option<Vec<u8>>,
}

impl PreparedSnapshot {
    pub fn read(folder: &Path) -> io::Result<Self> {
        Ok(Self {
            manifest: Snapshot::read_file(&folder.join("manifest.json"), 1024 * 1024)?,
            parts: Snapshot::read_file(
                &folder.join("sidenote-parts.json"),
                file_reads::SUMMARY_MAX,
            )?,
            transcript: Snapshot::read_file(&folder.join("transcript.ndjson"), MAX_BYTES)?,
            baselines: read_baselines(folder)?,
        })
    }
}

pub(crate) fn read_baselines(folder: &Path) -> io::Result<Option<Vec<u8>>> {
    match Snapshot::read_file(&folder.join(FILE), MAX_BYTES) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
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
            if !transcript::valid_external_row(line) {
                return Err(store_io::invalid("Invalid preferred transcript row"));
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
