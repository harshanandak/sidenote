use super::{LiveLine, ROLLING_FILE, ROLLING_MAX_BYTES, SpeakerNames, parse_raw_line};
use crate::core::{meeting_router::inputs::Snapshot, speakers};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::Value;
use std::{
    io,
    path::{Path, PathBuf},
};

pub const BAD_CURSOR: &str = "Invalid cursor. Restart without cursor.";
pub const TOO_LARGE: &str = "The live transcript file is too large to read.";

const VERSION: u8 = 1;
const CHECK: usize = 4;
/// Delivered lines remembered one by one, so Hex can put a line between them without a reset.
const RECENT: usize = 24;
/// Tries at a file that changes during the read.
const TRIES: usize = 5;

type Tag = [u8; 6];
type Digest = [u8; 12];

/// One recording of a meeting, and how far into the meeting it began.
#[derive(Clone, Debug)]
pub struct Part {
    pub folder: PathBuf,
    pub offset_ms: u64,
}

/// The most one answer may hold. `bytes` counts text and speaker names as JSON strings.
#[derive(Clone, Copy, Debug)]
pub struct Limit {
    pub lines: usize,
    pub bytes: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Since {
    /// In written order, which is not always spoken order.
    pub lines: Vec<LiveLine>,
    pub next: String,
    /// More lines are ready now.
    pub truncated: bool,
    /// The cursor no longer fits the file, so these lines start again from the first one.
    pub reset: bool,
}

/// Reads the lines written after `cursor` and changes nothing on disk.
///
/// `parts` are a meeting's recordings, oldest first. Each has its own file, and a cursor finishes
/// its own part before the next one starts. `last_seconds` picks a starting point in the newest
/// part. It is ignored with a cursor, because it could then skip lines.
pub fn read_since(
    parts: &[Part],
    cursor: Option<&str>,
    limit: Limit,
    last_seconds: Option<u64>,
) -> io::Result<Since> {
    let last = parts.len().checked_sub(1).ok_or(io::ErrorKind::NotFound)?;
    let given = cursor.map(Position::decode).transpose()?;
    let last_seconds = last_seconds.filter(|_| given.is_none());
    let own = given.as_ref().and_then(|at| {
        parts
            .iter()
            .position(|part| tag(&folder_key(&part.folder)) == at.tag)
    });
    let mut reset = given.is_some() && own.is_none();
    let mut at = given.filter(|_| own.is_some());
    let mut index = own.unwrap_or(if last_seconds.is_some() { last } else { 0 });
    loop {
        let mut read = read_part(&parts[index], at.take(), limit, last_seconds)?;
        reset |= read.reset;
        if !read.lines.is_empty() || index == last {
            read.truncated |= index < last;
            read.reset = reset;
            return Ok(read);
        }
        index += 1;
    }
}

/// Whether `cursor` was given for the recording in `folder`.
pub fn cursor_is_for(cursor: &str, folder: &Path) -> bool {
    Position::decode(cursor).is_ok_and(|at| at.tag == tag(&folder_key(folder)))
}

fn read_part(
    part: &Part,
    at: Option<Position>,
    limit: Limit,
    last_seconds: Option<u64>,
) -> io::Result<Since> {
    let key = folder_key(&part.folder);
    let bytes = read_file(&part.folder)?;
    let body = finished_lines(&bytes);
    let resumed = at.as_ref().and_then(|at| at.resume(body, &key));
    let reset = at.is_some() && resumed.is_none();
    let (offset, mut rows) = resumed.unwrap_or_else(|| (0, split_rows(body, 0, &key)));
    if let Some(seconds) = last_seconds {
        skip_older(&mut rows, seconds);
    }
    let manifest = speakers::manifest(&part.folder).unwrap_or(Value::Null);
    let names = SpeakerNames::from_manifest(&manifest, true);
    let mut lines: Vec<LiveLine> = Vec::new();
    let mut used = 0;
    let mut stop = rows.len();
    for (index, row) in rows.iter_mut().enumerate() {
        if row.seen {
            continue;
        }
        if let Some(line) = row.line() {
            let mut line = line.label(&names);
            let cost = json_len(&line.text) + line.speaker.as_deref().map_or(0, json_len);
            if !lines.is_empty() && (lines.len() >= limit.lines || used + cost > limit.bytes) {
                stop = index;
                break;
            }
            if cost > limit.bytes {
                clip(&mut line.text, limit.bytes);
            }
            used += cost;
            line.seconds = line.seconds.saturating_add(part.offset_ms / 1000);
            lines.push(line);
        }
        row.seen = true;
    }
    Ok(Since {
        lines,
        next: Position::after(body, offset, &rows, stop, &key).encode(),
        truncated: stop < rows.len(),
        reset,
    })
}

/// A place in written order. The lines before `offset` are proved by `digest`, and the delivered
/// ones after it are named by `recent`.
struct Position {
    tag: Tag,
    offset: usize,
    digest: Digest,
    recent: Vec<Tag>,
}

impl Position {
    fn after(body: &[u8], offset: usize, rows: &[Row], stop: usize, key: &[u8; 32]) -> Self {
        let seen: Vec<usize> = (0..rows.len()).filter(|&i| rows[i].seen).collect();
        let cut = seen.len().checked_sub(RECENT).map_or(0, |i| seen[i]);
        let cut = cut.min(stop);
        let offset = rows.get(cut).map_or(offset, |row| row.at);
        Self {
            tag: tag(key),
            offset,
            digest: prefix_of(blake3::keyed_hash(key, &body[..offset])),
            recent: rows[cut..]
                .iter()
                .filter(|row| row.seen)
                .map(|row| row.mark)
                .collect(),
        }
    }

    /// The lines from this place on with the delivered ones marked, or nothing when a delivered
    /// line changed or went away.
    fn resume<'a>(&self, body: &'a [u8], key: &[u8; 32]) -> Option<(usize, Vec<Row<'a>>)> {
        let before = body.get(..self.offset)?;
        let digest: Digest = prefix_of(blake3::keyed_hash(key, before));
        if digest != self.digest || before.last().is_some_and(|&byte| byte != b'\n') {
            return None;
        }
        let mut rows = split_rows(body, self.offset, key);
        for mark in &self.recent {
            rows.iter_mut()
                .find(|row| !row.seen && row.mark == *mark)?
                .seen = true;
        }
        Some((self.offset, rows))
    }

    fn encode(&self) -> String {
        let mut out = vec![VERSION];
        out.extend(self.tag);
        out.extend((self.offset as u32).to_le_bytes());
        out.extend(self.digest);
        out.extend(self.recent.iter().flatten());
        let sum = check(&out);
        out.extend(sum);
        URL_SAFE_NO_PAD.encode(out)
    }

    fn decode(text: &str) -> io::Result<Self> {
        let bytes = (text.len() <= 512).then(|| URL_SAFE_NO_PAD.decode(text).ok());
        bytes
            .flatten()
            .and_then(|bytes| Self::from_bytes(&bytes))
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, BAD_CURSOR))
    }

    fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let (bytes, sum) = bytes.split_last_chunk::<CHECK>()?;
        let (version, rest) = bytes.split_first()?;
        let (tag, rest) = rest.split_first_chunk::<6>()?;
        let (offset, rest) = rest.split_first_chunk::<4>()?;
        let (digest, rest) = rest.split_first_chunk::<12>()?;
        let recent: Vec<Tag> = rest
            .chunks(6)
            .map(|mark| Tag::try_from(mark).ok())
            .collect::<Option<_>>()?;
        (*version == VERSION && *sum == check(bytes) && recent.len() <= RECENT).then_some(Self {
            tag: *tag,
            offset: u32::from_le_bytes(*offset) as usize,
            digest: *digest,
            recent,
        })
    }
}

/// One finished line of the file, at its byte position.
struct Row<'a> {
    at: usize,
    bytes: &'a [u8],
    mark: Tag,
    seen: bool,
}

impl Row<'_> {
    fn line(&self) -> Option<LiveLine> {
        parse_raw_line(&String::from_utf8_lossy(self.bytes))
    }
}

fn split_rows<'a>(body: &'a [u8], from: usize, key: &[u8; 32]) -> Vec<Row<'a>> {
    let mut at = from;
    let mut rows = Vec::new();
    for bytes in body[from..].split_inclusive(|&byte| byte == b'\n') {
        rows.push(Row {
            at,
            bytes,
            mark: prefix_of(blake3::keyed_hash(key, bytes)),
            seen: false,
        });
        at += bytes.len();
    }
    rows
}

/// Begins at the first written line that is within `seconds` of the newest speech.
fn skip_older(rows: &mut [Row], seconds: u64) {
    let times: Vec<_> = rows
        .iter()
        .map(|row| row.line().map(|line| line.seconds))
        .collect();
    let newest = times.iter().flatten().max().copied().unwrap_or(0);
    let from = newest.saturating_sub(seconds);
    let older = times
        .iter()
        .position(|at| at.is_some_and(|at| at >= from))
        .unwrap_or(0);
    rows[..older].iter_mut().for_each(|row| row.seen = true);
}

/// The lines without Hex's coverage header. A last line with no newline is still being written.
fn finished_lines(bytes: &[u8]) -> &[u8] {
    let end = bytes.iter().rposition(|&byte| byte == b'\n');
    let bytes = &bytes[..end.map_or(0, |at| at + 1)];
    let first = bytes.split_inclusive(|&byte| byte == b'\n').next();
    let header = first.filter(|first| {
        first.starts_with(br#"{"covered_ms":"#)
            && serde_json::from_slice::<Value>(first).is_ok_and(|value| value.get("text").is_none())
    });
    &bytes[header.map_or(0, <[u8]>::len)..]
}

/// A file that is not there yet has no lines.
fn read_file(folder: &Path) -> io::Result<Vec<u8>> {
    let path = folder.join(ROLLING_FILE);
    let read = || -> io::Result<Vec<u8>> {
        if Snapshot::open_file(&path)?.metadata()?.len() > ROLLING_MAX_BYTES {
            return Err(io::Error::new(io::ErrorKind::InvalidData, TOO_LARGE));
        }
        Snapshot::read_file(&path, ROLLING_MAX_BYTES)
    };
    let mut result = read();
    for _ in 1..TRIES {
        if !matches!(&result, Err(error) if error.kind() == io::ErrorKind::WouldBlock) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
        result = read();
    }
    match result {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        result => result,
    }
}

fn folder_key(folder: &Path) -> [u8; 32] {
    let name = folder.file_name().unwrap_or_default().to_string_lossy();
    blake3::derive_key("sidenote live transcript cursor v1", name.as_bytes())
}

fn tag(key: &[u8; 32]) -> Tag {
    prefix_of(blake3::keyed_hash(key, b"meeting"))
}

fn check(bytes: &[u8]) -> [u8; CHECK] {
    prefix_of(blake3::hash(bytes))
}

fn prefix_of<const N: usize>(hash: blake3::Hash) -> [u8; N] {
    std::array::from_fn(|i| hash.as_bytes()[i])
}

fn json_len(text: &str) -> usize {
    Value::from(text).to_string().len()
}

fn clip(text: &mut String, budget: usize) {
    let mut used = "\"…\"".len();
    let end = text.char_indices().find_map(|(at, c)| {
        used += json_len(c.encode_utf8(&mut [0; 4])) - 2;
        (used > budget).then_some(at)
    });
    if let Some(end) = end {
        text.truncate(end);
        text.push('…');
    }
}

#[cfg(test)]
mod tests;
