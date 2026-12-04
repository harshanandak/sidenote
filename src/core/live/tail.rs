use super::{
    LiveLine, ManifestStamp, ROLLING_FILE, ROLLING_MAX_BYTES, Read, SpeakerNames, Stamp,
    manifest_file_stamp, parse_raw_line,
};
use crate::core::{meeting_router::inputs::Snapshot, speakers};
use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

/// The accepted position and rows for one rolling transcript.
#[derive(Default)]
pub struct RollingReader {
    cursor: Option<Cursor>,
}

pub struct Cursor {
    folder: PathBuf,
    revision: String,
    names: SpeakerNames,
    manifest_readable: bool,
    transcript: Arc<Transcript>,
}

pub struct Candidate {
    pub result: Read,
    pub cursor: Option<Cursor>,
    /// Rolling transcript bytes read, including bytes used to verify the previous prefix.
    pub bytes_read: usize,
    pub records_parsed: usize,
}

impl RollingReader {
    /// Read against the accepted cursor. A rejected candidate leaves it untouched.
    pub fn read(&self, folder: &Path) -> io::Result<Candidate> {
        read(folder, self.cursor.as_ref())
    }

    /// Commit only after the feed accepts the candidate's recording and generation.
    pub fn commit(&mut self, cursor: Option<Cursor>) {
        self.cursor = cursor;
    }
}

fn read(folder: &Path, accepted: Option<&Cursor>) -> io::Result<Candidate> {
    let path = folder.join(ROLLING_FILE);
    let file = match Snapshot::open_file(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(Candidate {
                result: Read::Waiting,
                cursor: None,
                bytes_read: 0,
                records_parsed: 0,
            });
        }
        Err(error) => return Err(error),
    };
    let meta = file.metadata()?;
    if meta.len() > ROLLING_MAX_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let revision = Snapshot::stamp(&file)?;
    drop(file);
    let accepted = accepted.filter(|c| c.folder == folder);
    let unchanged = accepted.filter(|cursor| cursor.revision == revision);
    let manifest = speakers::manifest(folder).ok();
    let manifest_readable = manifest.is_some();
    let names = SpeakerNames::from_manifest(&manifest.unwrap_or_default(), true);
    let same_mapping = accepted.filter(|cursor| cursor.names.same_labels(&names));
    let (transcript, bytes_read, records_parsed) = if let Some(cursor) = unchanged {
        (Arc::clone(&cursor.transcript), 0, 0)
    } else {
        // Hex replaces whole snapshots. Validate the whole prefix before retaining parsed rows.
        let (bytes, current) = Snapshot::read_stamped(&path, ROLLING_MAX_BYTES)?;
        if current != revision {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let (transcript, parsed) =
            Transcript::parse(&bytes, same_mapping.map(|c| c.transcript.as_ref()));
        (Arc::new(transcript), bytes.len(), parsed)
    };

    let result = if same_mapping
        .is_some_and(|c| c.revision == revision && c.manifest_readable == manifest_readable)
    {
        Read::Same
    } else {
        let rows = transcript
            .raw_rows
            .iter()
            .cloned()
            .map(|row| row.label(&names))
            .collect();
        let manifest = if manifest_readable {
            ManifestStamp::Readable(manifest_file_stamp(folder))
        } else {
            ManifestStamp::Unreadable
        };
        Read::Lines(
            rows,
            Stamp {
                rolling: (meta.len(), meta.modified().ok()),
                manifest,
            },
        )
    };
    Ok(Candidate {
        result,
        cursor: Some(Cursor {
            folder: folder.into(),
            revision,
            names,
            manifest_readable,
            transcript,
        }),
        bytes_read,
        records_parsed,
    })
}

#[derive(Clone, Default)]
struct Transcript {
    offset: usize,
    digest: [u8; 32],
    incomplete: Vec<u8>,
    raw_rows: Vec<LiveLine>,
}

impl Transcript {
    fn parse(bytes: &[u8], previous: Option<&Self>) -> (Self, usize) {
        let mut digest = blake3::Hasher::new();
        let previous = previous.filter(|old| {
            bytes
                .get(..old.offset)
                .is_some_and(|prefix| digest.update(prefix).finalize().as_bytes() == &old.digest)
        });
        if previous.is_none() {
            digest = blake3::Hasher::new();
        }
        let mut next = previous.cloned().unwrap_or_default();
        let suffix = &bytes[next.offset..];
        let before = next.raw_rows.len();
        parse_suffix(&mut next.incomplete, suffix, &mut next.raw_rows);
        let parsed = next.raw_rows.len() - before;
        // Stable order keeps existing rows first when late records have the same timestamp.
        if parsed > 0 {
            next.raw_rows.sort_by_key(|row| row.seconds);
        }
        next.offset = bytes.len();
        next.digest = *digest.update(suffix).finalize().as_bytes();
        (next, parsed)
    }
}

fn parse_suffix(incomplete: &mut Vec<u8>, suffix: &[u8], rows: &mut Vec<LiveLine>) {
    let bytes = if incomplete.is_empty() {
        suffix
    } else {
        incomplete.extend_from_slice(suffix);
        incomplete.as_slice()
    };
    let complete = bytes
        .iter()
        .rposition(|&byte| byte == b'\n')
        .map_or(0, |i| i + 1);
    rows.extend(
        String::from_utf8_lossy(&bytes[..complete])
            .lines()
            .filter_map(parse_raw_line),
    );
    *incomplete = bytes[complete..].to_vec();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io::Write as _, time::SystemTime};

    fn lines(candidate: &Candidate) -> &[LiveLine] {
        let Read::Lines(lines, _) = &candidate.result else {
            panic!("expected a new transcript");
        };
        lines
    }

    fn replace(path: &Path, contents: impl AsRef<[u8]>) {
        let temporary = path.with_extension("ndjson.tmp");
        fs::write(&temporary, contents).unwrap();
        fs::rename(temporary, path).unwrap();
    }

    fn write_manifest(folder: &Path, status: &str, name: &str) {
        fs::write(
            folder.join("manifest.json"),
            serde_json::json!({
                "status": status, "speakers": [{"id": "s2", "name": name, "from": "call_app"}],
            })
            .to_string(),
        )
        .unwrap();
    }

    #[test]
    fn append_reads_only_suffix_and_keeps_split_utf8_record() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path();
        let path = folder.join(ROLLING_FILE);
        let prefix = b"{\"start_ms\":1000,\"text\":\"first\"}\n{\"start_ms\":1000,\"text\":\"\xc3";
        let suffix = b"\xa9\"}\n{\"start_ms\":0,\"text\":\"late\"}\n";
        fs::write(&path, prefix).unwrap();
        let mut reader = RollingReader::default();
        let first = reader.read(folder).unwrap();
        assert_eq!(lines(&first).len(), 1);
        reader.commit(first.cursor);
        fs::OpenOptions::new()
            .append(true)
            .open(path)
            .unwrap()
            .write_all(suffix)
            .unwrap();

        for _ in 0..2 {
            let candidate = reader.read(folder).unwrap();
            // The parser consumes only the suffix plus the pending line. Disk reads
            // include the prefix because the pinned writer has no append contract.
            assert_eq!(candidate.bytes_read, prefix.len() + suffix.len());
            assert_eq!(candidate.records_parsed, 2);
            let text: Vec<_> = lines(&candidate)
                .iter()
                .map(|line| line.text.as_str())
                .collect();
            assert_eq!(text, ["late", "first", "\u{e9}"]);
        }
    }

    #[test]
    fn truncate_replace_and_same_size_rewrite_reset_cursor() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path();
        let path = folder.join(ROLLING_FILE);
        let snapshot = |text: &str| {
            let padding = "\n".repeat(8192);
            format!("{padding}{{\"text\":\"{text}\"}}\n{padding}")
        };
        fs::write(&path, snapshot("old")).unwrap();
        let mut reader = RollingReader::default();
        reader.commit(reader.read(folder).unwrap().cursor);
        replace(&path, snapshot("new") + "{\"text\":\"extra\"}\n");
        let growth = reader.read(folder).unwrap();
        assert_eq!(growth.records_parsed, 2);
        assert_eq!(lines(&growth)[0].text, "new");
        reader.commit(growth.cursor);
        fs::write(&path, snapshot("mid") + "{\"text\":\"extra\"}\n").unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH)
            .unwrap();
        let rewrite = reader.read(folder).unwrap();
        assert_eq!(lines(&rewrite)[0].text, "mid");
        reader.commit(rewrite.cursor);
        fs::write(&path, b"{\"text\":\"short\"}\n").unwrap();
        let short = reader.read(folder).unwrap();
        assert_eq!(lines(&short).len(), 1);
        assert_eq!(lines(&short)[0].text, "short");
        reader.commit(short.cursor);

        let extended = b"{\"text\":\"short\"}\n{\"text\":\"other\"}\n";
        replace(&path, extended);
        let replaced = reader.read(folder).unwrap();
        assert_eq!(replaced.records_parsed, 1);
        assert_eq!(lines(&replaced).len(), 2);
        assert_eq!(lines(&replaced)[1].text, "other");
        reader.commit(replaced.cursor);
        replace(&path, extended);
        assert_eq!(reader.read(folder).unwrap().records_parsed, 0);
    }

    #[test]
    fn manifest_relabel_does_not_duplicate_or_lose_rows() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path();
        let path = folder.join(ROLLING_FILE);
        let initial = b"{\"source\":\"system\",\"speaker\":\"s2\",\"text\":\"Remote\"}\n\
                        {\"source\":\"microphone\",\"speaker\":\"s2\",\"text\":\"Local\"}\n";
        fs::write(&path, initial).unwrap();
        let mut reader = RollingReader::default();
        let first = reader.read(folder).unwrap();
        assert!(lines(&first).iter().all(|line| line.speaker.is_none()));
        reader.commit(first.cursor);
        for (status, name, expected) in [
            ("recording", "Alice", Some("Alice")),
            ("recording", "Bobby", Some("Bobby")),
            ("complete", "Charlie", None),
        ] {
            write_manifest(folder, status, name);
            let candidate = reader.read(folder).unwrap();
            assert_eq!((candidate.bytes_read, candidate.records_parsed), (0, 0));
            let rows = lines(&candidate);
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[0].text, "Remote");
            assert_eq!(rows[0].speaker.as_deref(), expected);
            assert_eq!(rows[1].text, "Local");
            assert!(rows[1].you && rows[1].speaker.is_none());
            reader.commit(candidate.cursor);
        }
        assert_eq!(reader.read(folder).unwrap().result, Read::Same);

        write_manifest(folder, "recording", "Dana");
        let extended = [initial.as_slice(), b"{\"text\":\"extra\"}\n"].concat();
        replace(&path, &extended);
        let reset = reader.read(folder).unwrap();
        assert_eq!(reset.records_parsed, 3);
        assert_eq!(lines(&reset)[0].speaker.as_deref(), Some("Dana"));
        reader.commit(reset.cursor);

        write_manifest(folder, "recording", " Dana ");
        let extended = [extended.as_slice(), b"{\"text\":\"new suffix\"}\n"].concat();
        replace(&path, extended);
        assert_eq!(reader.read(folder).unwrap().records_parsed, 1);
    }
}
