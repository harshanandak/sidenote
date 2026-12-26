use super::{
    LiveLine, ManifestStamp, ROLLING_FILE, ROLLING_MAX_BYTES, Read, SpeakerNames, Stamp,
    manifest_file_stamp, parse_raw_line,
};
use crate::core::{
    meeting_router::inputs::{Snapshot, retry_changed},
    speakers,
};
use serde_json::Value;
use std::{
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

const PARSED_CACHE_SLOTS: usize = 8;
type ParsedEntry = (PathBuf, Arc<Transcript>);
static PARSED_CACHE: Mutex<Vec<ParsedEntry>> = Mutex::new(Vec::new());

pub(super) fn parse_cached(folder: &Path, bytes: &[u8]) -> (Vec<LiveLine>, usize) {
    parse_cached_in(&PARSED_CACHE, folder, bytes)
}

fn parse_cached_in(
    cache: &Mutex<Vec<ParsedEntry>>,
    folder: &Path,
    bytes: &[u8],
) -> (Vec<LiveLine>, usize) {
    let previous = cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(path, _)| path == folder)
        .map(|(_, transcript)| Arc::clone(transcript));
    let (next, records_parsed, _) = Transcript::parse(bytes, previous.as_ref(), true);
    {
        let mut entries = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = entries.iter().position(|(path, _)| path == folder) {
            entries.remove(pos);
        } else if entries.len() >= PARSED_CACHE_SLOTS {
            entries.remove(0);
        }
        entries.push((folder.to_path_buf(), Arc::clone(&next)));
    }
    let mut rows = next.raw_rows.clone();
    if !next.incomplete.is_empty()
        && let Some(tail_line) = parse_raw_line(&String::from_utf8_lossy(&next.incomplete))
    {
        let at = rows.partition_point(|row| row.seconds <= tail_line.seconds);
        rows.insert(at, tail_line);
    }
    (rows, records_parsed)
}

#[derive(Default)]
pub struct RollingReader {
    cursor: Option<Cursor>,
}

pub struct Cursor {
    folder: PathBuf,
    names: SpeakerNames,
    manifest: Option<Value>,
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
    /// Commit only after the feed accepts the candidate's recording and generation.
    pub fn commit(&mut self, cursor: Option<Cursor>) {
        self.cursor = cursor;
    }

    pub fn read(&self, folder: &Path) -> io::Result<Candidate> {
        retry_changed(|| self.read_once(folder))
    }

    fn read_once(&self, folder: &Path) -> io::Result<Candidate> {
        let path = folder.join(ROLLING_FILE);
        let (meta, revision) = match Snapshot::open_file_live(&path) {
            Ok(file) => (file.metadata()?, Snapshot::stamp(&file)?),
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
        let accepted = self.cursor.as_ref().filter(|c| c.folder == folder);
        let manifest = speakers::manifest(folder).ok();
        let names = SpeakerNames::from_manifest(manifest.as_ref().unwrap_or(&Value::Null), true);
        let same_mapping = accepted.is_some_and(|c| c.names.same_labels(&names));
        let (bytes, current) = Snapshot::read_file_live(&path, ROLLING_MAX_BYTES)?;
        if current != revision {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let (transcript, records_parsed, same_content) =
            Transcript::parse(&bytes, accepted.map(|c| &c.transcript), same_mapping);
        let same_manifest = accepted.is_some_and(|c| c.manifest == manifest);
        let result = if same_content && same_mapping && same_manifest {
            Read::Same
        } else {
            let rows = transcript
                .raw_rows
                .iter()
                .map(|row| row.clone().label(&names))
                .collect();
            let manifest = manifest.as_ref().map_or(ManifestStamp::Unreadable, |_| {
                ManifestStamp::Readable(manifest_file_stamp(folder))
            });
            let rolling = (meta.len(), meta.modified().ok());
            Read::Lines(rows, Stamp { rolling, manifest })
        };
        Ok(Candidate {
            result,
            cursor: Some(Cursor {
                folder: folder.into(),
                names,
                manifest,
                transcript,
            }),
            bytes_read: bytes.len(),
            records_parsed,
        })
    }
}

#[derive(Clone, Default)]
struct Transcript {
    header: Option<blake3::Hash>,
    offset: usize,
    digest: [u8; 32],
    incomplete: Vec<u8>,
    raw_rows: Vec<LiveLine>,
}

impl Transcript {
    fn parse(bytes: &[u8], old: Option<&Arc<Self>>, reuse: bool) -> (Arc<Self>, usize, bool) {
        // Hex's coverage can advance while the speech rows stay byte-identical.
        let mut lines = bytes.splitn(2, |&byte| byte == b'\n');
        let first = lines.next().unwrap_or_default();
        let (header, bytes) = if first.starts_with(br#"{"covered_ms":{"#)
            && serde_json::from_slice::<Value>(first).is_ok_and(|value| value.get("text").is_none())
            && let Some(rest) = lines.next()
        {
            (Some(blake3::hash(first)), rest)
        } else {
            (None, bytes)
        };
        let mut digest = blake3::Hasher::new();
        let previous = old.filter(|old| {
            bytes
                .get(..old.offset)
                .is_some_and(|prefix| digest.update(prefix).finalize().as_bytes() == &old.digest)
        });
        if let Some(old) = previous.filter(|t| t.offset == bytes.len() && t.header == header) {
            return (Arc::clone(old), 0, true);
        }
        let previous = previous.filter(|_| reuse);
        if previous.is_none() {
            digest = blake3::Hasher::new();
        }
        let mut next = previous.map(|old| old.as_ref().clone()).unwrap_or_default();
        let suffix = &bytes[next.offset..];
        let before = next.raw_rows.len();
        parse_suffix(&mut next.incomplete, suffix, &mut next.raw_rows);
        let parsed = next.raw_rows.len() - before;
        if parsed > 0 {
            next.raw_rows.sort_by_key(|row| row.seconds);
        }
        next.offset = bytes.len();
        next.header = header;
        next.digest = *digest.update(suffix).finalize().as_bytes();
        (Arc::new(next), parsed, false)
    }
}

fn parse_suffix(incomplete: &mut Vec<u8>, suffix: &[u8], rows: &mut Vec<LiveLine>) {
    let bytes = if incomplete.is_empty() {
        suffix
    } else {
        incomplete.extend_from_slice(suffix);
        incomplete.as_slice()
    };
    let mut parts = bytes.rsplitn(2, |&byte| byte == b'\n');
    // A valid final row stays pending until its newline, which Hex writes for every row.
    let pending = parts.next().unwrap_or_default();
    if let Some(complete) = parts.next() {
        let text = String::from_utf8_lossy(complete);
        rows.extend(text.lines().filter_map(parse_raw_line));
    }
    *incomplete = pending.to_vec();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::meeting_router::inputs::{AFTER_FILE_READ, FIXED_FILE_STAMP};
    use std::{fs, io::Write as _};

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
        let manifest = serde_json::json!({
            "status": status, "speakers": [{"id": "s2", "name": name, "from": "call_app"}],
        });
        fs::write(folder.join("manifest.json"), manifest.to_string()).unwrap();
    }

    #[test]
    fn append_parses_only_suffix_and_keeps_split_utf8_record() {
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
    fn a_line_added_during_a_read_is_delivered_whole_and_once() {
        fn add(path: &Path, text: &[u8]) {
            let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
            file.write_all(text).unwrap();
        }
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path();
        let path = folder.join(ROLLING_FILE);
        fs::write(&path, b"{\"text\":\"first\"}\n").unwrap();
        let mut reader = RollingReader::default();
        reader.commit(reader.read(folder).unwrap().cursor);
        AFTER_FILE_READ.set(Some(|path| {
            add(path, b"{\"text\":\"second\"}\n{\"text\":\"th");
        }));
        let during = reader.read(folder).unwrap();
        assert!(AFTER_FILE_READ.take().is_none());
        let texts = |candidate: &Candidate| -> Vec<String> {
            let rows = lines(candidate).iter();
            rows.map(|line| line.text.to_string()).collect()
        };
        assert_eq!(texts(&during), ["first", "second"]);
        reader.commit(during.cursor);
        add(&path, b"ird\"}\n");
        let after = reader.read(folder).unwrap();
        assert_eq!(texts(&after), ["first", "second", "third"]);
        assert_eq!(after.records_parsed, 1);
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
        FIXED_FILE_STAMP.set(true);
        replace(&path, snapshot("new") + "{\"text\":\"extra\"}\n");
        let growth = reader.read(folder).unwrap();
        assert_eq!(growth.records_parsed, 2);
        assert_eq!(lines(&growth)[0].text, "new");
        reader.commit(growth.cursor);
        let edited = snapshot("mid") + "{\"text\":\"extra\"}\n";
        assert_eq!(fs::metadata(&path).unwrap().len(), edited.len() as u64);
        let stamp = Snapshot::stamp(&Snapshot::open_file(&path).unwrap()).unwrap();
        fs::write(&path, edited).unwrap();
        assert_eq!(
            Snapshot::stamp(&Snapshot::open_file(&path).unwrap()).unwrap(),
            stamp
        );
        let rewrite = reader.read(folder).unwrap();
        FIXED_FILE_STAMP.set(false);
        assert_eq!(lines(&rewrite)[0].text, "mid");
        reader.commit(rewrite.cursor);
        fs::write(&path, b"{\"text\":\"short\"}\n").unwrap();
        let short = reader.read(folder).unwrap();
        assert_eq!(lines(&short).len(), 1);
        assert_eq!(lines(&short)[0].text, "short");
    }

    #[test]
    fn advancing_coverage_header_reuses_speech_rows() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join(ROLLING_FILE);
        let mut reader = RollingReader::default();
        let row = "{\"text\":\"other\"}\n";
        for (coverage, suffix, count, parsed) in [(9, "", 1, 1), (10, row, 2, 1), (11, row, 2, 0)] {
            let snapshot = format!(
                "{{\"covered_ms\":{{\"system\":{coverage},\"microphone\":null}}}}\n{{\"text\":\"short\"}}\n{suffix}"
            );
            replace(&path, snapshot);
            let candidate = reader.read(temp.path()).unwrap();
            assert_eq!(candidate.records_parsed, parsed);
            let rows = lines(&candidate);
            assert_eq!(rows.len(), count);
            assert_eq!(rows[0].text, "short");
            let last = if count == 2 { "other" } else { "short" };
            assert_eq!(rows[count - 1].text, last);
            reader.commit(candidate.cursor);
        }
        replace(&path, fs::read(&path).unwrap());
        let same = reader.read(temp.path()).unwrap();
        assert_eq!((same.result, same.records_parsed), (Read::Same, 0));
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
            assert_eq!(candidate.bytes_read, initial.len());
            assert_eq!(candidate.records_parsed, 0);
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

    fn rolling_fixture(base_lines: usize, appends: usize) -> (String, Vec<String>) {
        let mut buf = String::with_capacity((base_lines + appends) * 96);
        buf.push_str("{\"covered_ms\":{\"system\":1000,\"microphone\":1000}}\n");
        for i in 0..base_lines {
            let ms = i as u64 * 1_000;
            let src = if i % 3 == 0 { "microphone" } else { "system" };
            buf.push_str(&format!(
                "{{\"source\":\"{src}\",\"speaker\":\"s2\",\"start_ms\":{ms},\"text\":\"Synthetic rolling line {i} discussing budget roadmap.\"}}\n"
            ));
        }
        let mut snapshots = Vec::with_capacity(appends);
        let mut grow = buf.clone();
        for step in 0..appends {
            let i = base_lines + step;
            let ms = i as u64 * 1_000;
            grow.push_str(&format!(
                "{{\"source\":\"system\",\"speaker\":\"s2\",\"start_ms\":{ms},\"text\":\"Appended live line {i} confirming next steps.\"}}\n"
            ));
            snapshots.push(grow.clone());
        }
        (buf, snapshots)
    }

    #[test]
    fn parse_cached_matches_full_parse_and_avoids_reparsing_long_rolling_transcripts() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path();
        let cache = Mutex::new(Vec::new());

        let no_nl = br#"{"source":"system","start_ms":2000,"text":"second"}
{"source":"microphone","start_ms":1000,"text":"first"}"#;
        let (rows_no_nl, _) = parse_cached_in(&cache, folder, no_nl);
        let expected_no_nl: Vec<_> = rows_no_nl
            .iter()
            .map(|r| (r.seconds, r.you, r.text.as_str()))
            .collect();
        assert_eq!(expected_no_nl, [(1, true, "first"), (2, false, "second")]);

        let (buf, snapshots) = rolling_fixture(3_000, 60);
        let (seed_rows, seed_parsed) = parse_cached_in(&cache, folder, buf.as_bytes());
        assert_eq!(seed_rows.len(), 3_000);
        assert_eq!(seed_parsed, 3_000);

        let names = SpeakerNames::default();
        let expected_last = super::super::parse_named_rolling(snapshots.last().unwrap(), &names);
        let mut total_parsed = 0usize;
        let mut actual_last = Vec::new();
        for snap in &snapshots {
            let (rows, parsed) = parse_cached_in(&cache, folder, snap.as_bytes());
            total_parsed += parsed;
            actual_last = rows.into_iter().map(|l| l.label(&names)).collect();
        }
        assert_eq!(total_parsed, 60);
        assert_eq!(actual_last, expected_last);

        let header_bumped = snapshots.last().unwrap().replacen("1000", "999999", 1);
        let (bumped_rows, bumped_parsed) =
            parse_cached_in(&cache, folder, header_bumped.as_bytes());
        assert_eq!(bumped_parsed, 0);
        assert_eq!(bumped_rows.len(), 3_060);
    }

    #[test]
    #[ignore = "benchmark"]
    fn measure_live_rolling_tail() {
        use std::hint::black_box;

        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path();
        let cache = Mutex::new(Vec::new());
        let (buf, snapshots) = rolling_fixture(3_000, 60);
        let names = SpeakerNames::default();
        let _ = parse_cached_in(&cache, folder, buf.as_bytes());

        let before_start = std::time::Instant::now();
        let mut expected_last = Vec::new();
        for snap in &snapshots {
            expected_last = black_box(super::super::parse_named_rolling(black_box(snap), &names));
        }
        let before_ms = before_start.elapsed().as_secs_f64() * 1000.0;

        let after_start = std::time::Instant::now();
        let mut total_parsed = 0usize;
        let mut actual_last = Vec::new();
        for snap in &snapshots {
            let (rows, parsed) =
                black_box(parse_cached_in(&cache, folder, black_box(snap.as_bytes())));
            total_parsed += parsed;
            actual_last = black_box(rows.into_iter().map(|l| l.label(&names)).collect());
        }
        let after_ms = after_start.elapsed().as_secs_f64() * 1000.0;

        assert_eq!(total_parsed, 60);
        assert_eq!(actual_last, expected_last);
        eprintln!(
            "10WH live_rolling_tail 60x appends on 3000-line transcript: before={before_ms:.2}ms (181830 JSON parses) after={after_ms:.2}ms ({total_parsed} JSON parses)"
        );
    }
}
