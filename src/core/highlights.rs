//! Moments a person marks while a meeting runs. They live in the meeting's own SideNote folder,
//! `local/meeting-inputs/<id>/highlights.json`, so deleting or restoring a meeting takes them along.
use super::{
    file_reads, meeting_delete,
    meeting_parts::{self, Part},
    store_io,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    io,
    path::{Path, PathBuf},
};

const CAP: u64 = 1024 * 1024;
/// Words that began longer ago than this, in seconds, were not spoken around the moment.
const BEFORE: u64 = 60;
const AFTER: u64 = 15;

/// One marked moment, as a place in the part being recorded. The length of an earlier part can
/// still be corrected later without moving it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Highlight {
    pub part: String,
    pub offset_ms: u64,
}

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    highlights: Vec<Highlight>,
}

fn path(root: &Path, id: &str) -> PathBuf {
    meeting_parts::inputs(root).join(id).join("highlights.json")
}

/// A missing or damaged file holds no highlights. Any other error means it could not be read.
fn load(bytes: io::Result<impl AsRef<[u8]>>) -> io::Result<Saved> {
    match bytes {
        Ok(bytes) => Ok(serde_json::from_slice(bytes.as_ref()).unwrap_or_default()),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::InvalidData
            ) =>
        {
            Ok(Saved::default())
        }
        Err(error) => Err(error),
    }
}

/// Saves one more highlight. Fails for a deleted meeting.
pub fn add(root: &Path, id: &str, highlight: Highlight) -> io::Result<()> {
    let Some(_claim) = meeting_delete::claim_write(root, id)? else {
        return Err(io::ErrorKind::NotFound.into());
    };
    let path = path(root, id);
    let _lock = store_io::lock(&path.with_extension("lock"))?;
    let mut saved = load(file_reads::read_fresh(&path, CAP))?;
    saved.highlights.push(highlight);
    store_io::write(&path, &saved)
}

/// The meeting's highlights. A deleted meeting, or a file that cannot be read, has none.
pub fn read(root: &Path, id: &str) -> Vec<Highlight> {
    let hidden = meeting_delete::suppressed_ids(root).map_or(true, |ids| ids.contains(id));
    if hidden {
        return Vec::new();
    }
    let saved = load(file_reads::read(&path(root, id), CAP));
    saved.unwrap_or_default().highlights
}

/// Where the highlights fall in the whole meeting, in seconds, like the times of its transcript.
pub fn times(highlights: &[Highlight], parts: &[Part]) -> Vec<u64> {
    highlights
        .iter()
        .filter_map(|highlight| {
            let part = parts.iter().position(|part| part.id == highlight.part)?;
            let before = parts[..part]
                .iter()
                .fold(0u64, |sum, part| sum.saturating_add(part.duration_ms));
            Some(before.saturating_add(highlight.offset_ms) / 1000)
        })
        .collect()
}

/// The transcript lines being spoken at `times`, given when each line starts. Lines without a
/// start are never marked. Worked out for the lines there are now, so a late one still counts.
pub fn marked(times: &[u64], starts: impl IntoIterator<Item = Option<u64>>) -> BTreeSet<usize> {
    if times.is_empty() {
        return BTreeSet::new();
    }
    let lines: Vec<(u64, usize)> = starts
        .into_iter()
        .enumerate()
        .filter_map(|(line, start)| Some((start?, line)))
        .collect();
    let around = |&at: &u64| {
        let spoken = lines
            .iter()
            .filter(|(start, _)| *start <= at && at - start <= BEFORE)
            .max();
        let next = || {
            lines
                .iter()
                .filter(|(start, _)| *start > at && start - at <= AFTER)
                .min()
        };
        spoken.or_else(next).map(|(_, line)| *line)
    };
    times.iter().filter_map(around).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MEETING: &str = "1765262400000-7";

    fn at(part: &str, offset_ms: u64) -> Highlight {
        Highlight {
            part: part.into(),
            offset_ms,
        }
    }

    fn part(id: &str, duration_ms: u64) -> Part {
        Part {
            id: id.into(),
            started_ms: 0,
            duration_ms,
        }
    }

    #[test]
    fn highlights_are_saved_in_the_meetings_own_folder_and_read_again() {
        let root = tempfile::tempdir().unwrap();
        assert!(read(root.path(), MEETING).is_empty());
        add(root.path(), MEETING, at("1", 5_000)).unwrap();
        add(root.path(), MEETING, at("2", 9_000)).unwrap();
        let saved = [at("1", 5_000), at("2", 9_000)];
        assert_eq!(read(root.path(), MEETING), saved);
        let folder = meeting_parts::inputs(root.path()).join(MEETING);
        assert!(folder.join("highlights.json").is_file());
        assert!(read(root.path(), "1765262400000-8").is_empty());
    }

    #[test]
    fn highlights_from_a_damaged_file_are_none_and_the_next_one_is_saved() {
        let root = tempfile::tempdir().unwrap();
        let file = path(root.path(), MEETING);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        for damaged in ["", "{\"highlights\":[{", "[]", "{\"highlights\":7}"] {
            std::fs::write(&file, damaged).unwrap();
            assert!(read(root.path(), MEETING).is_empty(), "{damaged}");
            add(root.path(), MEETING, at("1", 1_000)).unwrap();
            assert_eq!(read(root.path(), MEETING), [at("1", 1_000)]);
        }
    }

    #[test]
    fn highlights_of_a_deleted_meeting_stay_hidden_and_cannot_be_added() {
        let root = tempfile::tempdir().unwrap();
        add(root.path(), MEETING, at("1", 1_000)).unwrap();
        let deleted = serde_json::json!({ MEETING: "transaction" });
        let ids = root.path().join("local/deleted-meeting-ids.json");
        std::fs::write(&ids, deleted.to_string()).unwrap();
        assert!(read(root.path(), MEETING).is_empty());
        assert!(add(root.path(), MEETING, at("1", 2_000)).is_err());
        std::fs::remove_file(&ids).unwrap();
        assert_eq!(read(root.path(), MEETING), [at("1", 1_000)]);
    }

    #[test]
    fn a_failed_save_is_an_error() {
        let root = tempfile::tempdir().unwrap();
        assert!(add(root.path(), "not a meeting", at("1", 1_000)).is_err());
        std::fs::create_dir_all(path(root.path(), MEETING)).unwrap();
        assert!(add(root.path(), MEETING, at("1", 1_000)).is_err());
    }

    #[test]
    fn highlights_in_a_later_part_count_the_parts_before_it() {
        let parts = [part("1", 60_000), part("2", 30_000), part("3", 0)];
        let highlights = [at("1", 5_000), at("3", 2_500), at("gone", 1_000)];
        assert_eq!(times(&highlights, &parts), [5, 92]);
    }

    #[test]
    fn a_line_that_arrives_late_takes_the_mark() {
        let early = [Some(10), None, Some(40)];
        assert_eq!(marked(&[52], early), BTreeSet::from([2]));
        let late = [Some(10), None, Some(40), Some(50), Some(58)];
        assert_eq!(marked(&[52], late), BTreeSet::from([3]));
    }

    #[test]
    fn only_words_spoken_around_the_moment_are_marked() {
        assert!(marked(&[500], [Some(10), Some(900)]).is_empty());
        assert_eq!(marked(&[5], [Some(12)]), BTreeSet::from([0]));
        assert!(marked(&[5], [None, None]).is_empty());
        assert_eq!(marked(&[11, 12], [Some(10)]), BTreeSet::from([0]));
    }
}
