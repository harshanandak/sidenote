//! Join immutable per-part language readings only after an explicit notes request.
use super::*;
use crate::core::{
    self, file_reads,
    meeting_parts::Part,
    meeting_router::fallback::{Reason, RoutingFallback},
    speakers, store_io,
};
use serde::{Deserialize, Serialize};
use std::{io, path::Path};
pub(super) type PartSpans = Vec<(String, usize)>;
pub(super) type Stored = (
    String,
    String,
    Vec<RoutingFallback>,
    Option<Language>,
    PartSpans,
);
pub(super) type Chosen = Option<Stored>;
pub(super) struct Retained<'a> {
    pub requested_ms: i64,
    pub parts: &'a [Part],
    pub frames: &'a [&'a str],
    pub transcript: &'a str,
    /// Parts notes were made without; they have no baseline and no routing.
    pub left_out: &'a [String],
}

#[cfg(all(test, windows))]
thread_local! {
    pub(super) static BEFORE_RETAINED_CONFIG: std::cell::Cell<Option<fn(&Path)>> =
        const { std::cell::Cell::new(None) };
}

#[derive(Serialize, Deserialize)]
struct Reading {
    text: String,
    reasons: Vec<RoutingFallback>,
    parts: Vec<(String, String)>,
    /// End byte of each part in the unmodified joined text.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    part_ends: Vec<usize>,
    /// Absent in readings stored before the word existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    language: Option<Language>,
}
impl Reading {
    fn stored(self, revision: String) -> Stored {
        let spans = if self.parts.len() == self.part_ends.len() {
            self.parts
                .into_iter()
                .map(|(id, _)| id)
                .zip(self.part_ends)
                .collect()
        } else {
            Vec::new()
        };
        (revision, self.text, self.reasons, self.language, spans)
    }
}

pub(super) fn resolve_part_speakers(
    hex: &Path,
    spans: &[(String, usize)],
    raw: &str,
) -> Option<String> {
    if spans.is_empty() || spans.last()?.1 != raw.len() {
        return None;
    }
    let mut rendered = String::with_capacity(raw.len());
    let mut start = 0;
    for (id, end) in spans {
        let part = raw.get(start..*end)?;
        if !queue::valid_id(id) || (!part.is_empty() && !part.ends_with('\n')) {
            return None;
        }
        rendered.push_str(&speakers::resolve_part(
            &hex.join(id),
            part.into(),
            spans.len() == 1,
        ));
        start = *end;
    }
    Some(rendered)
}
impl core::meeting_parts::Meeting {
    /// Only the exact pinned bytes and the owning session can establish part boundaries.
    pub(in crate::core) fn pinned_speakers(
        &self,
        root: &Path,
        hex: &Path,
        raw: &str,
    ) -> Option<(String, PartSpans, String)> {
        if self.shows_linked_text() {
            return None;
        }
        let pin = queue::read(root, &self.id).ok()??.transcript_revision?;
        let (revision, text, _, _, spans) = pinned(root, &self.id, &pin).ok()??;
        let mut seen = std::collections::BTreeSet::new();
        if text != raw
            || !spans
                .iter()
                .map(|(id, _)| id)
                .eq(self.parts.iter().map(|p| &p.id))
            || !self.parts.iter().all(|p| seen.insert(&p.id))
        {
            return None;
        }
        let recorded = resolve_part_speakers(hex, &spans, raw)?;
        Some((revision, spans, recorded))
    }
}

fn waiting() -> io::Error {
    io::Error::new(
        io::ErrorKind::WouldBlock,
        store_io::UserMessage("routing_pending".into()),
    )
}
fn publish(
    root: &Path,
    hex: &Path,
    id: &str,
    folder: &Path,
    reading: Reading,
) -> io::Result<Chosen> {
    let bytes = serde_json::to_vec(&reading)?;
    let revision = blake3::hash(&bytes).to_hex().to_string();
    core::speaker_labels::write_joined(
        (root, hex),
        id,
        folder,
        reading.parts.len(),
        reading.text.as_bytes(),
        || {
            store_io::atomic_write(
                &root
                    .join("local/joined-transcripts")
                    .join(id)
                    .join(format!("{revision}.json")),
                &bytes,
            )?;
            store_io::atomic_write(
                &folder.join("english-transcript.md"),
                reading.text.as_bytes(),
            )
        },
    )?;
    Ok(Some(reading.stored(revision)))
}
pub(super) fn pinned(root: &Path, id: &str, pin: &str) -> io::Result<Chosen> {
    if pin.len() != 64 || !pin.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(store_io::invalid("Invalid joined reading"));
    }
    let path = root
        .join("local/joined-transcripts")
        .join(id)
        .join(format!("{pin}.json"));
    if let Ok(bytes) =
        core::meeting_router::inputs::Snapshot::read_file(&path, file_reads::STORE_MAX)
        && blake3::hash(&bytes).to_hex().as_str() == pin
    {
        let reading: Reading = serde_json::from_slice(&bytes)?;
        return Ok(Some(reading.stored(pin.into())));
    }
    Ok(None)
}
pub(super) fn chosen(
    root: &Path,
    hex: &Path,
    id: &str,
    folder: &Path,
    chosen: Option<&str>,
    ended_ms: i64,
    now_ms: i64,
) -> io::Result<Chosen> {
    chosen_with(root, hex, id, folder, chosen, (ended_ms, now_ms), None)
}

pub(super) fn chosen_with(
    root: &Path,
    hex: &Path,
    id: &str,
    folder: &Path,
    chosen: Option<&str>,
    (ended_ms, now_ms): (i64, i64),
    retained: Option<&Retained<'_>>,
) -> io::Result<Chosen> {
    if !core::meeting_router::jobs::notes_enabled(root)? {
        return Ok(None);
    }
    let manifest_left_out: Vec<String>;
    let (requested, left_out) = if let Some(retained) = retained {
        (retained.requested_ms, retained.left_out)
    } else {
        let manifest: serde_json::Value = serde_json::from_slice(&file_reads::read(
            &folder.join("manifest.json"),
            1024 * 1024,
        )?)?;
        manifest_left_out = super::external_baselines::left_out(&manifest);
        (
            manifest["notes_requested_at_ms"]
                .as_i64()
                .unwrap_or(ended_ms),
            manifest_left_out.as_slice(),
        )
    };
    if let Some(pin) = chosen {
        if let Some(reading) = pinned(root, id, pin)? {
            core::speaker_labels::write_joined(
                (root, hex),
                id,
                folder,
                reading.4.len(),
                reading.1.as_bytes(),
                || {
                    store_io::atomic_write(
                        &folder.join("english-transcript.md"),
                        reading.1.as_bytes(),
                    )
                },
            )?;
            return Ok(Some(reading));
        }
        let config = if retained.is_some() {
            #[cfg(all(test, windows))]
            if let Some(checkpoint) = BEFORE_RETAINED_CONFIG.take() {
                checkpoint(root);
            }
            core::Config::read_config(root)?.ok_or(io::ErrorKind::NotFound)?
        } else {
            core::Config::load_in(root)?
        };
        let deadline = requested.saturating_add(
            i64::from(config.engine_settings.stages.routing_deadline_seconds) * 1000,
        );
        if now_ms < deadline {
            return Err(waiting());
        }
        return publish(
            root,
            hex,
            id,
            folder,
            Reading {
                text: match retained {
                    Some(input) => transcript::render(input.transcript),
                    None => transcript::read(folder)?,
                },
                reasons: vec![RoutingFallback::new(Reason::PinnedRevisionUnavailable)],
                parts: Vec::new(),
                part_ends: Vec::new(),
                language: Some(Language::EnglishOnly),
            },
        );
    }
    let legacy_parts: Vec<Part>;
    let parts = if let Some(input) = retained {
        if input.parts.len() != input.frames.len() {
            return Err(store_io::invalid("Invalid meeting part baseline framing"));
        }
        input.parts
    } else {
        legacy_parts = serde_json::from_slice(&file_reads::read(
            &folder.join("sidenote-parts.json"),
            file_reads::SUMMARY_MAX,
        )?)?;
        &legacy_parts
    };
    let mut reading = Reading {
        text: String::new(),
        reasons: Vec::new(),
        parts: Vec::new(),
        part_ends: Vec::new(),
        language: None,
    };
    // As for one recording: routed if any part has Hindi or Telugu text, or every part was sure.
    let (mut any_text, mut any_unsure) = (false, false);
    let mut offset = 0u64;
    for (index, part) in parts.iter().enumerate() {
        if !queue::valid_id(&part.id) {
            return Err(store_io::invalid("Invalid meeting part"));
        }
        if left_out.contains(&part.id) {
            offset = offset.saturating_add(part.duration_ms);
            continue;
        }
        let selection = match retained {
            Some(input) => transcript::chosen_part_sized(
                root,
                &part.id,
                || Ok(input.frames[index].as_bytes()),
                None,
                requested,
                &|| now_ms,
                None,
            )?,
            None => transcript::chosen_part(
                root,
                &part.id,
                &hex.join(&part.id),
                None,
                requested,
                now_ms,
            )?,
        };
        let Some(selection) = selection else {
            return Ok(None);
        };
        reading
            .text
            .push_str(&core::notes::shift_transcript(&selection.render(), offset)?);
        reading.parts.push((part.id.clone(), selection.revision));
        reading.part_ends.push(reading.text.len());
        reading.reasons.extend(selection.reasons);
        any_text |= selection
            .transcript
            .as_ref()
            .is_some_and(|t| t.segments.iter().any(|s| s.lang != "en"));
        any_unsure |= selection.language != Some(Language::Routed);
        offset = offset.saturating_add(part.duration_ms);
        if reading.text.len() as u64 > file_reads::STORE_MAX {
            return Err(store_io::invalid("Meeting transcript is too large"));
        }
    }
    if !reading.text.contains("] s") {
        reading.part_ends.clear();
    }
    reading.language = Some(if any_text || !any_unsure {
        Language::Routed
    } else {
        Language::EnglishOnly
    });
    publish(root, hex, id, folder, reading)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publish_stops_when_first_join_guard_fails() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let id = "100-1";
        let folder = root.join("input");
        std::fs::create_dir_all(&folder).unwrap();
        let old_english = b"old-english\n";
        let old_labels = br#"{"schema":99,"names":{},"lines":{}}"#;
        std::fs::write(folder.join("english-transcript.md"), old_english).unwrap();
        std::fs::write(folder.join(core::speaker_labels::FILE), old_labels).unwrap();
        let text = "[00:00:02.000] s1 (English): New\n".to_owned();
        let reading = Reading {
            part_ends: vec![text.len(), text.len()],
            text,
            reasons: Vec::new(),
            parts: vec![("100-1".into(), "r1".into()), ("200-2".into(), "r2".into())],
            language: Some(Language::EnglishOnly),
        };
        let err = publish(root, root, id, &folder, reading).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Unsupported);
        assert_eq!(
            std::fs::read(folder.join("english-transcript.md")).unwrap(),
            old_english
        );
        assert_eq!(
            std::fs::read(folder.join(core::speaker_labels::FILE)).unwrap(),
            old_labels
        );
        assert!(!root.join("local/joined-transcripts").join(id).exists());
    }

    #[test]
    fn pinned_reading_without_part_ends_uses_saved_meeting_record_for_guard() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let id = "100-1";
        let folder = core::meeting_parts::inputs(root).join(id);
        std::fs::create_dir_all(&folder).unwrap();
        let record = core::meeting_parts::Meeting {
            id: id.into(),
            phase: core::meeting_parts::Phase::Ended,
            parts: ["100-1", "200-2"]
                .map(|part| Part {
                    id: part.into(),
                    started_ms: 0,
                    duration_ms: 1000,
                })
                .into(),
            ..Default::default()
        };
        record.save(root).unwrap();
        let old_english = b"old-english\n";
        let old_labels = br#"{"schema":99,"names":{},"lines":{}}"#;
        std::fs::write(folder.join("english-transcript.md"), old_english).unwrap();
        std::fs::write(folder.join(core::speaker_labels::FILE), old_labels).unwrap();
        let text = "[00:00:02.000] s1 (English): New\n".to_owned();
        let reading = Reading {
            text: text.clone(),
            reasons: Vec::new(),
            parts: vec![("100-1".into(), "r1".into()), ("200-2".into(), "r2".into())],
            part_ends: Vec::new(),
            language: Some(Language::EnglishOnly),
        };
        let bytes = serde_json::to_vec(&reading).unwrap();
        let pin = blake3::hash(&bytes).to_hex().to_string();
        store_io::atomic_write(
            &root
                .join("local/joined-transcripts")
                .join(id)
                .join(format!("{pin}.json")),
            &bytes,
        )
        .unwrap();
        let stored = pinned(root, id, &pin).unwrap().unwrap();
        assert!(stored.4.is_empty());
        let err = core::speaker_labels::write_joined(
            (root, &root.join("hex")),
            id,
            &folder,
            stored.4.len(),
            stored.1.as_bytes(),
            || store_io::atomic_write(&folder.join("english-transcript.md"), stored.1.as_bytes()),
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Unsupported);
        assert_eq!(
            std::fs::read(folder.join("english-transcript.md")).unwrap(),
            old_english
        );
        assert_eq!(
            std::fs::read(folder.join(core::speaker_labels::FILE)).unwrap(),
            old_labels
        );
    }
}
