use super::{Upload, elapsed_ms, remote_error};
use crate::core::speech_host::{
    Deadline, Request,
    journal::{Change, Journal},
    request,
};
use serde_json::Value;
use std::{collections::BTreeSet, io, time::Instant};

const FRAME_LIMIT: usize = 128 << 10;

fn host_seconds(value: &Value) -> Option<f64> {
    value.as_f64().filter(|n| n.is_finite() && *n >= 0.0)
}

impl Upload<'_> {
    pub(super) fn consume(
        &self,
        path: &str,
        piece_path: &str,
        id: &str,
        journal: &mut Journal,
        latest: u64,
        deadline: Deadline,
        started: Option<Instant>,
    ) -> io::Result<()> {
        if latest < journal.cursor() {
            return self.snapshot(piece_path, id, journal, None, true, deadline, started);
        }
        if !self.still_allowed() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let mut stream = Stream {
            id,
            bytes: Vec::new(),
            expected: None,
            terminal: false,
            started,
        };
        let headers = format!(
            "Accept: text/event-stream\r\nLast-Event-ID: {}\r\n",
            journal.cursor()
        );
        let events = format!("{path}/events");
        let host = self.host()?;
        let _ = request(
            &host.endpoint,
            &host.token,
            Request {
                method: "GET",
                path: &events,
                headers: &headers,
                body: &[],
                deadline: Some(deadline),
            },
            self.clock,
            |_, data| stream.feed(data, journal).is_ok() && !stream.terminal,
        );
        self.snapshot(
            piece_path,
            id,
            journal,
            stream.expected,
            false,
            deadline,
            started,
        )
    }

    fn snapshot(
        &self,
        path: &str,
        id: &str,
        journal: &mut Journal,
        expected: Option<u64>,
        reset: bool,
        deadline: Deadline,
        started: Option<Instant>,
    ) -> io::Result<()> {
        let (status, data) = self.send(path, "GET", "", &[], Some(deadline))?;
        if status == 404 && !journal.replacement() {
            return journal.record(vec![Change::Ack(false), Change::Cursor(0)]);
        }
        if status != 200 {
            return Err(remote_error());
        }
        let ranges = data["ranges"].as_array().ok_or_else(remote_error)?;
        let failures = data["failed"].as_array().ok_or_else(remote_error)?;
        let saved = journal.ranges();
        let mut seen = BTreeSet::new();
        let mut changes = Vec::new();
        let mut saw_new_range = false;
        for value in ranges {
            if value["piece"] != id {
                return Err(remote_error());
            }
            let key = journal.range(value).map_err(|_| remote_error())?;
            if seen.insert(key.clone()) && !saved.contains_key(&key) {
                saw_new_range = true;
                changes.push(Change::Range(value.clone()));
            }
        }
        let saved_len = saved.len();
        drop(saved);
        if saw_new_range && let Some(started) = started {
            let ms = elapsed_ms(started);
            journal.set_metrics(|m| {
                m.first_range_ms.get_or_insert(ms);
            });
        }
        let state = data["state"].as_str();
        let complete = seen.len() == saved_len + changes.len()
            && expected.is_none_or(|count| count == seen.len() as u64);
        match state {
            Some("done" | "failed")
                if journal.replacement()
                    && (!complete || state == Some("failed") || !failures.is_empty()) =>
            {
                changes.push(Change::HostFailed)
            }
            Some("failed") if complete => changes.push(Change::HostFailed),
            Some("done") if complete && failures.is_empty() => {
                if let Some(started) = started {
                    let ms = elapsed_ms(started);
                    journal.set_metrics(|m| {
                        m.done_ms.get_or_insert(ms);
                    });
                }
                changes.push(Change::Done(failures.clone()))
            }
            Some("done") if complete => changes.push(Change::HostFailed),
            Some("lost") if journal.replacement() => changes.push(Change::HostFailed),
            Some("lost") => changes.push(Change::Lost),
            _ => {}
        }
        if reset {
            changes.push(Change::Cursor(0));
        }
        journal.record(changes)
    }
}

struct Stream<'a> {
    id: &'a str,
    bytes: Vec<u8>,
    expected: Option<u64>,
    terminal: bool,
    started: Option<Instant>,
}

impl Stream<'_> {
    fn feed(&mut self, data: &[u8], journal: &mut Journal) -> io::Result<()> {
        self.bytes.extend_from_slice(data);
        while let Some(end) = self.bytes.windows(2).position(|w| w == b"\n\n") {
            if end > FRAME_LIMIT {
                return Err(remote_error());
            }
            let frame: Vec<_> = self.bytes.drain(..end + 2).collect();
            self.apply(&frame, journal)?;
        }
        if self.bytes.len() > FRAME_LIMIT {
            return Err(remote_error());
        }
        Ok(())
    }

    fn apply(&mut self, frame: &[u8], journal: &mut Journal) -> io::Result<()> {
        let frame = std::str::from_utf8(frame).map_err(|_| remote_error())?;
        if frame.starts_with(':') {
            return Ok(());
        }
        let mut lines = frame.lines();
        let mut field = |prefix| {
            lines
                .next()
                .and_then(|line| line.strip_prefix(prefix))
                .ok_or_else(remote_error)
        };
        let seq: u64 = field("id: ")?.parse().map_err(|_| remote_error())?;
        if seq == 0 {
            return Err(remote_error());
        }
        let event = field("event: ")?;
        let value: Value = serde_json::from_str(field("data: ")?)?;
        let cursor = journal.cursor();
        if seq <= cursor {
            return Ok(());
        }
        let mut changes = Vec::new();
        let mut metrics_changed = false;
        if value["piece"] == self.id {
            match event {
                "range.result" => {
                    let key = journal.range(&value)?;
                    let exists = journal.ranges().contains_key(&key);
                    if !exists {
                        if let Some(started) = self.started {
                            let ms = elapsed_ms(started);
                            metrics_changed |= journal.set_metrics(|m| {
                                m.first_range_ms.get_or_insert(ms);
                            });
                        }
                        changes.push(Change::Range(value));
                    }
                }
                "piece.done" => {
                    self.expected = value["ranges_ok"].as_u64();
                    self.terminal = true;
                    let asr = host_seconds(&value["asr_seconds"]);
                    let audio = host_seconds(&value["audio_seconds"]);
                    let done_ms = self.started.map(elapsed_ms);
                    if asr.is_some() || audio.is_some() || done_ms.is_some() {
                        metrics_changed |= journal.set_metrics(|m| {
                            if let Some(ms) = done_ms {
                                m.done_ms.get_or_insert(ms);
                            }
                            if let Some(seconds) = asr {
                                m.asr_seconds.get_or_insert(seconds);
                            }
                            if let Some(seconds) = audio {
                                m.audio_seconds.get_or_insert(seconds);
                            }
                        });
                    }
                }
                "piece.failed" => {
                    self.expected = value["ranges_ok"].as_u64();
                    self.terminal = true;
                }
                _ => {}
            }
        }
        // Replaying a gap is cheap: applying a range twice keeps its first reading.
        if cursor.checked_add(1) == Some(seq) {
            changes.push(Change::Cursor(seq));
        }
        if changes.is_empty() {
            if metrics_changed {
                journal.persist_metrics();
            }
            return Ok(());
        }
        journal.record(changes)
    }
}

#[cfg(test)]
mod tests {
    use super::host_seconds;
    use serde_json::json;

    #[test]
    fn host_seconds_rejects_untrusted_values() {
        assert_eq!(host_seconds(&json!(1.25)), Some(1.25));
        assert_eq!(host_seconds(&json!(0.0)), Some(0.0));
        assert_eq!(host_seconds(&json!(-0.1)), None);
        assert_eq!(host_seconds(&json!("1.25")), None);
        assert_eq!(host_seconds(&json!(null)), None);
        assert!(host_seconds(&serde_json::Value::from(f64::NAN)).is_none());
        assert!(host_seconds(&serde_json::Value::from(f64::INFINITY)).is_none());
        assert!(host_seconds(&serde_json::Value::from(f64::NEG_INFINITY)).is_none());
    }
}
