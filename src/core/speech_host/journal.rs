use super::super::{meeting_router, store_io};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sidenote_sync::identity::{protect, unprotect};
use std::{collections::BTreeMap, io, path::PathBuf, time::Instant};
use zeroize::Zeroizing;

const LIMIT: u64 = 16 << 20;

#[derive(Deserialize, Serialize, PartialEq, Eq)]
pub struct Piece {
    pub track: String,
    pub index: u32,
    pub origin_sample: i64,
    pub start_sample: u64,
    pub end_sample: u64,
    pub context_start_sample: u64,
    pub sha256: String,
}

#[derive(Deserialize, Serialize)]
pub enum Change {
    Ack(bool),
    Range(Value),
    Done(Vec<Value>),
    Cursor(u64),
    NewSession,
    Session(Option<String>),
    Lost,
    HostFailed,
    Local((u64, u64), Option<Vec<Value>>),
}

/// Local timing and size measurements for one piece upload.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct PieceMetrics {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uploaded_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_range_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asr_seconds: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_seconds: Option<f64>,
}

/// The host's numbers are untrusted, so only finite, non-negative ones are kept.
fn host_seconds(value: &Value) -> Option<f64> {
    value.as_f64().filter(|n| n.is_finite() && *n >= 0.0)
}

#[derive(Deserialize, Serialize)]
struct Log {
    cut: Piece,
    changes: Vec<Change>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    metrics: Option<PieceMetrics>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session_host: Option<String>,
}

/// A private, flushed sequence of receipts. The collector owns the WAV throughout.
pub struct Journal {
    path: PathBuf,
    log: Log,
    started: Option<Instant>,
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

pub fn key(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

impl Journal {
    pub fn load(path: PathBuf) -> io::Result<Option<Self>> {
        match store_io::read_bounded(&path, LIMIT) {
            Ok(bytes) => {
                let log = serde_json::from_slice(&unprotect(&bytes).map_err(|_| invalid())?)?;
                Ok(Some(Self {
                    path,
                    log,
                    started: None,
                }))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn create(path: PathBuf, piece: Piece) -> io::Result<Self> {
        let journal = Self {
            path,
            log: Log {
                cut: piece,
                changes: Vec::new(),
                metrics: None,
                session_host: None,
            },
            started: None,
        };
        journal.persist()?;
        Ok(journal)
    }

    fn persist(&self) -> io::Result<()> {
        let bytes = Zeroizing::new(serde_json::to_vec(&self.log)?);
        let encrypted = protect(&bytes).map_err(|_| invalid())?;
        if encrypted.len() as u64 > LIMIT {
            return Err(invalid());
        }
        store_io::atomic_write(&self.path, &encrypted)
    }

    pub fn record(&mut self, changes: Vec<Change>) -> io::Result<()> {
        if changes.is_empty() {
            return Ok(());
        }
        let before = self.log.changes.len();
        self.log.changes.extend(changes);
        let written = self.persist();
        if written.is_err() {
            self.log.changes.truncate(before);
        }
        written
    }

    pub(super) fn record_session(
        &mut self,
        changes: Vec<Change>,
        host: Option<String>,
    ) -> io::Result<()> {
        let before_changes = self.log.changes.len();
        let before_host = std::mem::replace(&mut self.log.session_host, host);
        self.log.changes.extend(changes);
        let written = self.persist();
        if written.is_err() {
            self.log.changes.truncate(before_changes);
            self.log.session_host = before_host;
        }
        written
    }

    pub fn piece(&self) -> &Piece {
        &self.log.cut
    }

    pub fn metrics(&self) -> Option<&PieceMetrics> {
        self.log.metrics.as_ref()
    }

    /// Starts fresh measurements for an accepted upload. The next `record` saves them.
    pub(super) fn uploaded(&mut self, bytes: usize, started: Instant) {
        self.started = Some(started);
        self.log.metrics = Some(PieceMetrics {
            uploaded_bytes: Some(bytes as u64),
            upload_ms: self.elapsed_ms(),
            ..PieceMetrics::default()
        });
    }

    /// Call before recording a new range. Only the piece's first range is timed.
    pub(super) fn mark_range(&mut self) {
        if let Some(ms) = self.elapsed_ms()
            && self.ranges().is_empty()
        {
            let metrics = self.log.metrics.get_or_insert_default();
            metrics.first_range_ms = metrics.first_range_ms.or(Some(ms));
        }
    }

    /// Call before recording that the host is done. `event` may lack the host's own timings.
    pub(super) fn mark_done(&mut self, event: &Value) {
        let ms = self.elapsed_ms();
        let metrics = self.log.metrics.get_or_insert_default();
        metrics.done_ms = metrics.done_ms.or(ms);
        metrics.asr_seconds = metrics.asr_seconds.or(host_seconds(&event["asr_seconds"]));
        metrics.audio_seconds = metrics
            .audio_seconds
            .or(host_seconds(&event["audio_seconds"]));
    }

    /// Absent when this process did not upload the piece.
    fn elapsed_ms(&self) -> Option<u64> {
        u64::try_from(self.started?.elapsed().as_millis()).ok()
    }

    pub fn acknowledged(&self) -> bool {
        self.log
            .changes
            .iter()
            .rev()
            .find_map(|c| match c {
                Change::Ack(acked) => Some(*acked),
                _ => None,
            })
            .unwrap_or(false)
    }

    pub fn cursor(&self) -> u64 {
        self.log
            .changes
            .iter()
            .rev()
            .find_map(|c| match c {
                Change::Cursor(id) => Some(*id),
                _ => None,
            })
            .unwrap_or(0)
    }

    pub fn session(&self) -> Option<&str> {
        self.log
            .changes
            .iter()
            .rev()
            .find_map(|change| match change {
                Change::Session(id) => Some(id.as_deref()),
                _ => None,
            })
            .flatten()
    }

    #[cfg(test)]
    pub(in crate::core) fn forget_session_host(&mut self) {
        self.log.session_host = None;
        self.persist().unwrap();
    }

    pub fn session_host(&self) -> Option<&str> {
        self.log.session_host.as_deref()
    }

    fn state(&self) -> Option<&Change> {
        self.log.changes.iter().rev().find(|change| {
            matches!(
                change,
                Change::Lost | Change::NewSession | Change::Done(_) | Change::HostFailed
            )
        })
    }

    pub fn lost(&self) -> bool {
        matches!(self.state(), Some(Change::Lost))
    }

    pub fn replacement(&self) -> bool {
        self.log
            .changes
            .iter()
            .any(|c| matches!(c, Change::NewSession))
    }

    pub fn host_failed(&self) -> bool {
        matches!(self.state(), Some(Change::HostFailed))
    }

    pub fn done(&self) -> bool {
        matches!(self.state(), Some(Change::Done(_) | Change::HostFailed))
    }

    pub fn range(&self, value: &Value) -> io::Result<String> {
        let piece = &self.log.cut;
        value["range"]
            .as_str()
            .filter(|s| key(s))
            .ok_or_else(invalid)?;
        let piece_id = value["piece"]
            .as_str()
            .filter(|s| key(s))
            .ok_or_else(invalid)?;
        let model = value["model_sha256"]
            .as_str()
            .filter(|s| key(s))
            .ok_or_else(invalid)?;
        let start = value["start_sample"].as_u64().ok_or_else(invalid)?;
        let end = value["end_sample"].as_u64().ok_or_else(invalid)?;
        if !matches!(value["language"].as_str(), Some("en" | "hi" | "te"))
            || value["route"] != value["language"]
            || value["track"] != piece.track
            || start < piece.start_sample
            || start >= end
            || end > piece.end_sample
        {
            return Err(invalid());
        }
        // L7 hashes a batch WAV path into its receipt key. Ownership survives a new session.
        Ok(super::upload::digest(&serde_json::to_vec(&(
            piece_id,
            &piece.track,
            start,
            end,
            &value["language"],
            model,
        ))?))
    }

    pub fn local(&self, span: (u64, u64)) -> bool {
        self.log
            .changes
            .iter()
            .any(|c| matches!(c, Change::Local(s, _) if *s == span))
    }

    pub fn finished_here(&self) -> bool {
        self.log
            .changes
            .iter()
            .any(|c| matches!(c, Change::Local(_, Some(_))))
    }

    pub fn missing(&self) -> Vec<(u64, u64)> {
        if !self.host_failed() {
            return Vec::new();
        }
        let piece = self.piece();
        let mut covered: Vec<_> = self
            .ranges()
            .values()
            .filter_map(|v| v["start_sample"].as_u64().zip(v["end_sample"].as_u64()))
            .chain(self.log.changes.iter().filter_map(|c| match c {
                Change::Local(span, Some(_)) => Some(*span),
                _ => None,
            }))
            .collect();
        covered.sort_unstable();
        let mut until = piece.start_sample;
        let mut missing = Vec::new();
        for (start, end) in covered
            .into_iter()
            .chain([(piece.end_sample, piece.end_sample)])
        {
            if start > until {
                missing.push((until, start));
            }
            until = until.max(end);
        }
        missing
    }

    pub(super) fn staged_receipts(&self) -> impl Serialize + '_ {
        let local: Vec<_> = self
            .log
            .changes
            .iter()
            .filter_map(|c| match c {
                Change::Local(span, Some(readings)) => Some((span, readings)),
                _ => None,
            })
            .collect();
        (&self.log.cut, self.host_failed(), self.ranges(), local)
    }

    pub fn ranges(&self) -> BTreeMap<String, &Value> {
        let mut ranges = BTreeMap::new();
        for rec in &self.log.changes {
            if let Change::Range(value) = rec
                && let Ok(id) = self.range(value)
            {
                ranges.entry(id).or_insert(value);
            }
        }
        ranges
    }
}

pub fn assemble<'a>(
    journals: impl IntoIterator<Item = &'a Journal>,
    origins: &BTreeMap<String, i64>,
    config: &str,
    source: &str,
    baseline: &[meeting_router::Chunk],
    generation: u128,
) -> super::super::asr::Result<meeting_router::revision::Revision> {
    let mut ranges = BTreeMap::new();
    let mut missing = Vec::new();
    for journal in journals {
        let origin = *origins
            .get(&journal.piece().track)
            .ok_or("Missing final track origin")?;
        let readings = journal.ranges();
        for (start, end) in journal.missing() {
            missing.push(
                serde_json::json!({"track":journal.piece().track,"start_sample":start,
                "end_sample":end,"origin_sample":origin}),
            );
        }
        for (id, value) in readings {
            ranges.entry(id).or_insert((origin, value, false));
        }
        for change in &journal.log.changes {
            if let Change::Local(_, Some(values)) = change {
                for value in values {
                    let id = journal.range(value)?;
                    ranges.entry(id).or_insert((origin, value, true));
                }
            }
        }
    }
    let mut revision =
        meeting_router::revision::assemble_host(ranges, config, source, baseline, generation)?;
    if !missing.is_empty() {
        revision.provenance["missing_ranges"] = missing.into();
    }
    Ok(revision)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn receipts_are_reopened_and_first_range_wins() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("journal.dpapi");
        let piece = Piece {
            track: "system".into(),
            index: 0,
            origin_sample: 0,
            start_sample: 0,
            end_sample: 16000,
            context_start_sample: 0,
            sha256: "a".repeat(64),
        };
        let mut journal = Journal::create(path.clone(), piece).unwrap();
        let key = "b".repeat(64);
        let mut range = json!({"piece":"d".repeat(64),"range":key,"track":"system","start_sample":0,"end_sample":16000,
            "model_sha256":"c".repeat(64),"route":"hi","language":"hi","timing":"range","text":"first reading"});
        journal
            .record(vec![
                Change::Ack(true),
                Change::Range(range.clone()),
                Change::Cursor(1),
            ])
            .unwrap();
        range["text"] = "replayed reading".into();
        journal
            .record(vec![Change::Range(range), Change::Done(Vec::new())])
            .unwrap();
        let reopened = Journal::load(path.clone()).unwrap().unwrap();
        assert!(reopened.acknowledged());
        assert!(reopened.done());
        assert_eq!(reopened.cursor(), 1);
        assert_eq!(reopened.ranges().len(), 1);
        let revision = assemble(
            [&reopened],
            &[("system".into(), 0)].into(),
            "config",
            "source",
            &[],
            1,
        )
        .unwrap();
        assert_eq!(
            revision.transcript.segments[0].text_original,
            "first reading"
        );
        assert!(
            !std::fs::read(&path)
                .unwrap()
                .windows(13)
                .any(|part| part == b"first reading")
        );
    }

    fn sample_piece() -> Piece {
        Piece {
            track: "system".into(),
            index: 0,
            origin_sample: 0,
            start_sample: 0,
            end_sample: 16000,
            context_start_sample: 0,
            sha256: "a".repeat(64),
        }
    }

    #[test]
    fn old_journal_without_metrics_loads_with_none() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("journal.dpapi");
        let old = json!({
            "cut": sample_piece(),
            "changes": [{"Ack": true}]
        });
        let encrypted = protect(&serde_json::to_vec(&old).unwrap()).unwrap();
        store_io::atomic_write(&path, &encrypted).unwrap();
        let loaded = Journal::load(path).unwrap().unwrap();
        assert!(loaded.acknowledged());
        assert!(loaded.metrics().is_none());
    }

    #[test]
    fn journal_with_metrics_remains_readable_by_old_log_shape() {
        #[derive(Deserialize)]
        struct OldLog {
            cut: Piece,
            changes: Vec<Change>,
        }
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("journal.dpapi");
        let mut journal = Journal::create(path.clone(), sample_piece()).unwrap();
        journal.log.metrics = Some(PieceMetrics {
            uploaded_bytes: Some(4096),
            upload_ms: Some(12),
            asr_seconds: Some(0.5),
            ..PieceMetrics::default()
        });
        journal.record(vec![Change::Ack(true)]).unwrap();
        let reopened = Journal::load(path.clone()).unwrap().unwrap();
        let metrics = reopened.metrics().unwrap();
        assert_eq!(metrics.uploaded_bytes, Some(4096));
        assert_eq!(metrics.upload_ms, Some(12));
        assert_eq!(metrics.first_range_ms, None);
        assert_eq!(metrics.done_ms, None);
        assert_eq!(metrics.asr_seconds, Some(0.5));
        assert_eq!(metrics.audio_seconds, None);
        let raw = unprotect(&std::fs::read(&path).unwrap()).unwrap();
        let old: OldLog = serde_json::from_slice(&raw).unwrap();
        assert!(old.cut == sample_piece());
        assert_eq!(old.changes.len(), 1);
    }

    #[test]
    fn a_second_upload_does_not_keep_the_first_uploads_times() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("journal.dpapi");
        let mut journal = Journal::create(path, sample_piece()).unwrap();
        journal.uploaded(10, Instant::now());
        journal.mark_range();
        journal.mark_done(&json!({"asr_seconds":1.0,"audio_seconds":2.0}));
        let first = journal.metrics().unwrap();
        assert!(first.first_range_ms.is_some() && first.done_ms.is_some());
        assert_eq!(first.audio_seconds, Some(2.0));
        journal.uploaded(20, Instant::now());
        let second = journal.metrics().unwrap();
        assert_eq!(second.uploaded_bytes, Some(20));
        assert!(second.upload_ms.is_some());
        assert_eq!(second.first_range_ms, None);
        assert_eq!(second.done_ms, None);
        assert_eq!(second.asr_seconds, None);
        assert_eq!(second.audio_seconds, None);
    }

    #[test]
    fn host_seconds_rejects_untrusted_values() {
        assert_eq!(host_seconds(&json!(1.25)), Some(1.25));
        assert_eq!(host_seconds(&json!(0.0)), Some(0.0));
        for bad in [json!(-0.1), json!("1.25"), json!(null), json!([1.0])] {
            assert_eq!(host_seconds(&bad), None);
        }
    }
}
