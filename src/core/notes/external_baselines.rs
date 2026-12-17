use super::transcript;
use crate::core::{
    file_reads,
    live::ROLLING_MAX_BYTES,
    meeting_parts::{Meeting, Part},
    meeting_router::inputs::Snapshot,
    store_io,
};
use std::{io, path::Path};

pub(crate) const FILE: &str = "sidenote-part-baselines.bin";
pub(crate) const MAX_BYTES: u64 = ROLLING_MAX_BYTES;

#[cfg(test)]
thread_local! {
    pub(crate) static BEFORE_PREPARED_TRANSCRIPT_READ: std::cell::Cell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::Cell::new(None) };
}

pub(crate) struct PreparedSnapshot<'a> {
    folder: &'a Path,
}

impl<'a> PreparedSnapshot<'a> {
    pub fn new(folder: &'a Path) -> Self {
        Self { folder }
    }

    pub fn manifest(&self) -> io::Result<Vec<u8>> {
        Snapshot::read_file(&self.folder.join("manifest.json"), 1024 * 1024)
    }

    pub fn parts(&self) -> io::Result<Vec<u8>> {
        Snapshot::read_file(
            &self.folder.join("sidenote-parts.json"),
            file_reads::SUMMARY_MAX,
        )
    }

    pub fn transcript(&self) -> io::Result<Vec<u8>> {
        #[cfg(test)]
        if let Some(hook) = BEFORE_PREPARED_TRANSCRIPT_READ.take() {
            hook();
        }
        Snapshot::read_file(&self.folder.join("transcript.ndjson"), MAX_BYTES)
    }

    pub fn baselines(&self) -> io::Result<Option<Vec<u8>>> {
        match Snapshot::read_file(&self.folder.join(FILE), MAX_BYTES) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }
}

/// Ids of the parts a prepared manifest says notes were made without.
pub(crate) fn left_out(manifest: &serde_json::Value) -> Vec<String> {
    manifest["left_out_parts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|id| id.as_str().map(str::to_owned))
        .collect()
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
        frames.push(valid_transcript(frame)?);
        remaining = rest;
    }
    if !remaining.is_empty() {
        return Err(invalid_frame());
    }
    Ok(frames)
}

fn valid_transcript(bytes: &[u8]) -> io::Result<&str> {
    let raw = std::str::from_utf8(bytes)
        .map_err(|_| store_io::invalid("Invalid preferred transcript encoding"))?;
    for line in raw.lines().filter(|line| !line.trim().is_empty()) {
        if !transcript::valid_external_row(line) {
            return Err(store_io::invalid("Invalid preferred transcript row"));
        }
    }
    Ok(raw)
}

pub(crate) struct Capture {
    pub(crate) manifest: Vec<u8>,
    ordered: Vec<u8>,
    pub(super) parts: Vec<Part>,
    transcript: Vec<u8>,
    pub(crate) baselines: Vec<u8>,
    pub(super) left_out: Vec<String>,
}

impl Capture {
    pub fn read(folder: &Path, saved: &Meeting) -> io::Result<Self> {
        if transcript::capture_transcript_override(folder, 0)?.is_some() {
            return Err(store_io::invalid("Unexpected transcript override"));
        }
        let snapshot = PreparedSnapshot::new(folder);
        let manifest = snapshot.manifest()?;
        let parsed: serde_json::Value = serde_json::from_slice(&manifest)?;
        let ordered = snapshot.parts()?;
        let parts: Vec<Part> = serde_json::from_slice(&ordered)?;
        // Progress can update durations in the record. Offsets belong to the captured parts.
        if parsed["status"] != "complete"
            || !parsed["notes_requested_at_ms"].is_i64()
            || !parts
                .iter()
                .map(|part| (&part.id, part.started_ms))
                .eq(saved.parts.iter().map(|part| (&part.id, part.started_ms)))
        {
            return Err(store_io::invalid("Prepared recording input changed"));
        }
        let transcript = snapshot.transcript()?;
        valid_transcript(&transcript)?;
        let baselines = snapshot.baselines()?.ok_or(io::ErrorKind::NotFound)?;
        frames(&baselines, parts.len())?;
        let left_out = left_out(&parsed);
        if left_out
            .iter()
            .any(|id| !parts.iter().any(|part| &part.id == id))
        {
            return Err(store_io::invalid("Prepared recording input changed"));
        }
        Ok(Self {
            manifest,
            ordered,
            parts,
            transcript,
            baselines,
            left_out,
        })
    }

    pub fn revision(&self) -> String {
        let mut hash = blake3::Hasher::new();
        for bytes in [
            &self.manifest,
            &self.ordered,
            &self.transcript,
            &self.baselines,
        ] {
            hash.update(blake3::hash(bytes).as_bytes());
        }
        format!("ended:{}:{}", self.parts.len(), hash.finalize().to_hex())
    }

    pub(super) fn eligible(
        &self,
        root: &Path,
        id: &str,
        revision: &str,
        publish: bool,
    ) -> io::Result<bool> {
        use crate::core::recording_guard as guard;
        if !publish {
            return guard::captured_ready(root, id, &self.manifest, &self.transcript, revision);
        }
        let eligibility = guard::eligibility_captured(
            root,
            id,
            &self.manifest,
            &self.transcript,
            Some(revision),
        )?;
        Ok(eligibility == guard::Eligibility::Eligible)
    }

    pub(super) fn transcript(&self) -> io::Result<&str> {
        std::str::from_utf8(&self.transcript).map_err(io::Error::other)
    }
}
