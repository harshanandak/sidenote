//! A versioned, checksummed snapshot of the first screen, read before the first frame on the
//! next launch and replaced by real data as soon as it loads. It is never used for writes.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
};

pub const VERSION: u32 = 1;
pub const MAX_BYTES: usize = 1 << 20;
pub const MAX_ROWS: usize = 200;
pub const MAX_TITLE_CHARS: usize = 200;
const MAGIC: &[u8] = b"SIDENOTE-LAUNCH-SNAPSHOT\n";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    pub id: String,
    pub title: String,
    pub folder: String,
    pub started_ms: Option<i64>,
    pub minutes: Option<u64>,
    pub project: Option<String>,
    pub device: Option<String>,
    pub tags: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub version: u32,
    pub generation: u64,
    pub window_width: f32,
    pub window_height: f32,
    pub theme_mode: String,
    pub sidebar_collapsed: Option<bool>,
    pub rows: Vec<Row>,
}

/// Admits only strictly newer generations, so a stale snapshot capture cannot overwrite newer
/// state captured or applied earlier in this process.
#[derive(Clone, Copy, Debug, Default)]
pub struct GenerationGuard {
    current: u64,
}

impl GenerationGuard {
    pub fn new(current: u64) -> Self {
        Self { current }
    }

    pub fn current(&self) -> u64 {
        self.current
    }

    pub fn admit(&mut self, generation: u64) -> bool {
        if generation > self.current {
            self.current = generation;
            true
        } else {
            false
        }
    }
}

pub fn path_in(root: &Path) -> PathBuf {
    root.join("local").join("launch-snapshot.bin")
}

pub fn default_path() -> PathBuf {
    path_in(&super::state_dir())
}

fn checksum(payload: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(payload);
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn bounded_title(title: &str) -> String {
    title.chars().take(MAX_TITLE_CHARS).collect()
}

pub fn capture(
    meetings: &[super::Meeting],
    projects: &HashMap<String, String>,
    generation: u64,
    window_width: f32,
    window_height: f32,
    theme_mode: &str,
    sidebar_collapsed: Option<bool>,
) -> Snapshot {
    Snapshot {
        version: VERSION,
        generation,
        window_width,
        window_height,
        theme_mode: theme_mode.to_string(),
        sidebar_collapsed,
        rows: meetings
            .iter()
            .take(MAX_ROWS)
            .map(|meeting| Row {
                id: meeting.id.clone(),
                title: bounded_title(&meeting.title),
                folder: meeting.folder.to_string_lossy().into_owned(),
                started_ms: meeting.started.map(|at| at.timestamp_millis()),
                minutes: meeting.minutes,
                project: projects.get(&meeting.id).cloned(),
                device: meeting.device.clone(),
                tags: meeting.tags.iter().take(16).cloned().collect(),
            })
            .collect(),
    }
}

impl Snapshot {
    /// A first screen with no saved rows, for a launch that has no usable snapshot.
    pub fn empty() -> Self {
        Self {
            version: VERSION,
            generation: 0,
            window_width: 0.0,
            window_height: 0.0,
            theme_mode: "system".into(),
            sidebar_collapsed: None,
            rows: Vec::new(),
        }
    }

    pub fn window_size(&self) -> Option<(f32, f32)> {
        let (w, h) = (self.window_width, self.window_height);
        (w.is_finite()
            && h.is_finite()
            && (360.0..=10_000.0).contains(&w)
            && (480.0..=10_000.0).contains(&h))
        .then_some((w, h))
    }

    pub fn encode(&self) -> io::Result<Vec<u8>> {
        if self.version != VERSION || self.rows.len() > MAX_ROWS {
            return Err(super::store_io::invalid("Launch snapshot out of bounds"));
        }
        let mut bounded = self.clone();
        for row in &mut bounded.rows {
            row.title = bounded_title(&row.title);
        }
        let payload = serde_json::to_vec(&bounded)?;
        let mut bytes = MAGIC.to_vec();
        bytes.extend_from_slice(checksum(&payload).as_bytes());
        bytes.push(b'\n');
        bytes.extend_from_slice(&payload);
        if bytes.len() > MAX_BYTES {
            return Err(super::store_io::invalid(
                "Launch snapshot exceeds its size bound",
            ));
        }
        Ok(bytes)
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() > MAX_BYTES {
            return None;
        }
        let rest = bytes.strip_prefix(MAGIC)?;
        let newline = rest.iter().position(|b| *b == b'\n')?;
        let (digest, payload) = rest.split_at(newline);
        let payload = &payload[1..];
        if digest.len() != 64 || checksum(payload).as_bytes() != digest {
            return None;
        }
        let snapshot: Self = serde_json::from_slice(payload).ok()?;
        if snapshot.version != VERSION || snapshot.rows.len() > MAX_ROWS {
            return None;
        }
        if snapshot
            .rows
            .iter()
            .any(|row| row.id.is_empty() || row.title.chars().count() > MAX_TITLE_CHARS)
        {
            return None;
        }
        snapshot.window_size()?;
        Some(snapshot)
    }

    pub fn write_to(&self, path: &Path) -> io::Result<()> {
        super::store_io::atomic_write(path, &self.encode()?)
    }

    pub fn load_from(path: &Path) -> Option<Self> {
        let bytes = super::store_io::read_bounded(path, MAX_BYTES as u64).ok()?;
        match Self::decode(&bytes) {
            Some(snapshot) => Some(snapshot),
            None => {
                let _ = std::fs::remove_file(path);
                None
            }
        }
    }

    pub fn load_default() -> Option<Self> {
        Self::load_from(&default_path())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(generation: u64) -> Snapshot {
        Snapshot {
            version: VERSION,
            generation,
            window_width: 1320.0,
            window_height: 800.0,
            theme_mode: "dark".into(),
            sidebar_collapsed: Some(true),
            rows: vec![Row {
                id: "1-1".into(),
                title: "Planning".into(),
                folder: "meetings/1-1".into(),
                started_ms: Some(1_700_000_000_000),
                minutes: Some(42),
                project: Some("Alpha".into()),
                device: None,
                tags: vec!["work".into()],
            }],
        }
    }

    #[test]
    fn snapshot_round_trips_through_bytes() {
        let snapshot = sample(7);
        let bytes = snapshot.encode().unwrap();
        assert!(bytes.len() <= MAX_BYTES);
        assert_eq!(Snapshot::decode(&bytes), Some(snapshot));
    }

    #[test]
    fn corrupt_and_old_version_files_are_ignored_and_removed() {
        let root = tempfile::tempdir().unwrap();
        let path = path_in(root.path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        sample(1).write_to(&path).unwrap();
        let mut bytes = std::fs::read(&path).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff;
        std::fs::write(&path, &bytes).unwrap();
        assert!(Snapshot::load_from(&path).is_none());
        assert!(!path.exists(), "corrupt snapshot must be removed");

        let mut old = sample(1);
        old.version = VERSION + 1;
        let payload = serde_json::to_vec(&old).unwrap();
        let mut framed = MAGIC.to_vec();
        framed.extend_from_slice(checksum(&payload).as_bytes());
        framed.push(b'\n');
        framed.extend_from_slice(&payload);
        std::fs::write(&path, &framed).unwrap();
        assert!(Snapshot::load_from(&path).is_none());
        assert!(!path.exists(), "old-version snapshot must be removed");
    }

    #[test]
    fn atomic_write_leaves_only_the_snapshot_file() {
        let root = tempfile::tempdir().unwrap();
        let path = path_in(root.path());
        sample(3).write_to(&path).unwrap();
        sample(4).write_to(&path).unwrap();
        let names: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            ["launch-snapshot.bin"],
            "no temp files may remain: {names:?}"
        );
        assert_eq!(Snapshot::load_from(&path).unwrap().generation, 4);
    }

    #[test]
    fn generation_guard_rejects_stale_and_equal_generations() {
        let mut guard = GenerationGuard::new(5);
        assert!(!guard.admit(4));
        assert!(!guard.admit(5));
        assert!(guard.admit(6));
        assert!(!guard.admit(6));
        assert_eq!(guard.current(), 6);
    }

    #[test]
    fn oversize_and_garbage_inputs_never_decode() {
        assert!(Snapshot::decode(b"not a snapshot").is_none());
        let mut many = sample(1);
        many.rows = (0..=MAX_ROWS)
            .map(|i| Row {
                id: format!("m{i}"),
                title: "x".repeat(MAX_TITLE_CHARS + 1),
                folder: String::new(),
                started_ms: None,
                minutes: None,
                project: None,
                device: None,
                tags: Vec::new(),
            })
            .collect();
        assert!(
            many.encode().is_err()
                || Snapshot::decode(&many.encode().unwrap_or_default()).is_none()
        );
    }
}
