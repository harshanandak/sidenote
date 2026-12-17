//! Speaker names the user gives a meeting's transcript. They live in their own file beside the
//! transcript and are laid over it when it is read, so the recording's files never change and
//! naming someone does not make the notes again.
use super::{
    Meeting, file_reads, meeting_delete, meeting_parts, meetings, retranscribe, speakers, store_io,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io,
    ops::{Range, RangeInclusive},
    path::Path,
};

pub(crate) const FILE: &str = "speaker-labels.json";
const MAX_BYTES: u64 = 4 * 1024 * 1024;
const YOU: &str = "You";
const THEM: &str = "Them";

/// `names` renames a recorded label everywhere. `lines` names the line a recorded label starts
/// at one second, and wins over `names`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub(crate) struct Labels {
    schema: u32,
    names: BTreeMap<String, String>,
    lines: BTreeMap<u64, BTreeMap<String, String>>,
}

impl Labels {
    /// A missing or unreadable file leaves the recorded labels as they are.
    pub(crate) fn load(folder: &Path) -> Self {
        Self::read(folder).unwrap_or_default()
    }

    fn read(folder: &Path) -> io::Result<Self> {
        match file_reads::read(&folder.join(FILE), MAX_BYTES) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    fn save(&mut self, folder: &Path) -> io::Result<()> {
        self.schema = 1;
        self.lines.retain(|_, names| !names.is_empty());
        store_io::write(&folder.join(FILE), self)
    }

    /// The same names without the single lines, which belong to one transcript's times.
    pub(crate) fn without_lines(folder: &Path) -> io::Result<Option<Vec<u8>>> {
        let mut labels = Self::read(folder)?;
        if labels.names.is_empty() {
            return Ok(None);
        }
        labels.lines.clear();
        Ok(Some(serde_json::to_vec_pretty(&labels)?))
    }

    /// The names as data for a prompt that points at the saved transcript instead of quoting it.
    pub(crate) fn for_prompt(&self) -> Option<String> {
        (!self.is_empty()).then(|| {
            serde_json::json!({"names": self.names, "from_second": self.lines}).to_string()
        })
    }

    fn is_empty(&self) -> bool {
        self.names.is_empty() && self.lines.is_empty()
    }

    fn shown<'a>(&'a self, second: u64, recorded: &'a str) -> &'a str {
        self.lines
            .get(&second)
            .and_then(|names| names.get(recorded))
            .or_else(|| self.names.get(recorded))
            .map_or(recorded, String::as_str)
    }

    /// Applies the names to a saved transcript whose recorded speakers are already resolved.
    pub(crate) fn render(&self, raw: String) -> String {
        if self.is_empty() {
            return raw;
        }
        let mut rendered = String::with_capacity(raw.len());
        for line in raw.split_inclusive('\n') {
            match split_line(line) {
                Some((second, label)) => {
                    let recorded = line[label.clone()].replace('_', " ");
                    rendered.push_str(&line[..label.start]);
                    rendered.push_str(&self.shown(second, &recorded).replace(' ', "_"));
                    rendered.push_str(&line[label.end..]);
                }
                None => rendered.push_str(line),
            }
        }
        rendered
    }

    /// Applies the names to a language-routed transcript, whose chunks keep their own times.
    pub(crate) fn apply_routed(&self, transcript: &mut super::meeting_router::Transcript) {
        if self.is_empty() {
            return;
        }
        for chunk in transcript
            .segments
            .iter_mut()
            .flat_map(|segment| &mut segment.sources)
            .map(|source| &mut source.chunk)
        {
            let recorded = match chunk.speaker.as_deref() {
                Some(speaker) if !speakers::hex_id(speaker) => speaker.replace('_', " "),
                _ if chunk.track == "microphone" => YOU.into(),
                _ => THEM.into(),
            };
            let shown = self.shown(chunk.start as u64, &recorded);
            if shown != recorded {
                chunk.speaker = Some(shown.to_owned());
            }
        }
    }

    fn rename(&mut self, from: &str, to: &str) {
        for name in self
            .names
            .values_mut()
            .chain(self.lines.values_mut().flat_map(BTreeMap::values_mut))
            .filter(|name| *name == from)
        {
            *name = to.to_owned();
        }
        if !self.names.contains_key(from) {
            self.names.insert(from.to_owned(), to.to_owned());
        }
        self.names.retain(|recorded, name| recorded != name);
    }

    /// Shows the speaker's lines in `seconds` as `to`, or as recorded. False when there are none.
    fn name_lines(
        &mut self,
        recorded: &str,
        seconds: &RangeInclusive<u64>,
        shown: &str,
        to: Option<&str>,
    ) -> bool {
        let mut found = false;
        for (second, label) in recorded.lines().filter_map(|line| {
            split_line(line).map(|(second, label)| (second, line[label].replace('_', " ")))
        }) {
            if !seconds.contains(&second) || self.shown(second, &label) != shown {
                continue;
            }
            found = true;
            let to = to.unwrap_or(&label).to_owned();
            let names = self.lines.entry(second).or_default();
            names.remove(&label);
            if label != to || self.names.contains_key(&label) {
                names.insert(label, to);
            }
        }
        found
    }

    /// A line whose speaker still has a name everywhere keeps the recorded label as its own name.
    fn reset(&mut self, shown: &str) {
        self.names.retain(|_, name| name != shown);
        for names in self.lines.values_mut() {
            names.retain(|recorded, name| {
                if name == shown && self.names.contains_key(recorded) {
                    recorded.clone_into(name);
                }
                name != shown
            });
        }
    }
}

/// The second a saved line starts at, and where its speaker label sits.
fn split_line(line: &str) -> Option<(u64, Range<usize>)> {
    let open = line.find('[')?;
    if !line[..open].trim().is_empty() {
        return None;
    }
    let (stamp, rest) = line[open + 1..].split_once("] ")?;
    let second = meetings::seconds(stamp)?;
    let start = line.len() - rest.len();
    let (token, after) = rest.split_once(' ').unwrap_or((rest, ""));
    let length = if after.starts_with('(') && !token.ends_with(':') {
        token.len()
    } else {
        token.find(':')?
    };
    (length > 0).then_some((second, start..start + length))
}

/// What naming a speaker changes.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    /// Every line shown as the speaker. Giving a name someone already has merges the two.
    Everywhere(String),
    /// Only the speaker's lines that start in these seconds.
    Lines(RangeInclusive<u64>, String),
    /// Back to the recorded label on every line shown as the speaker.
    Reset,
    /// Back to the recorded label only on the lines that start in these seconds.
    ResetLines(RangeInclusive<u64>),
}

/// Whether `shown` is a name the user gave, so [`Change::Reset`] would take it back.
pub fn is_given(folder: &Path, shown: &str) -> bool {
    let labels = Labels::load(folder);
    labels
        .names
        .values()
        .chain(labels.lines.values().flat_map(BTreeMap::values))
        .any(|name| name == shown)
}

/// Held while the names, or the transcript they belong to, are written.
pub(crate) fn lock(state: &Path, id: &str) -> io::Result<std::fs::File> {
    store_io::lock(
        &state
            .join("local/speaker-labels")
            .join(format!("{id}.lock")),
    )
}

/// Identifies a transcript by its times and words, whoever is named as saying them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Words(blake3::Hash);

impl Words {
    pub fn of(transcript: &str) -> Self {
        let mut hash = blake3::Hasher::new();
        for line in transcript.split_inclusive('\n') {
            let label = split_line(line).map_or(0..0, |(_, label)| label);
            hash.update(&line.as_bytes()[..label.start]);
            hash.update(&line.as_bytes()[label.end..]);
        }
        Self(hash.finalize())
    }
}

/// Applies `change` to the speaker shown as `shown` while the transcript still has the `words` it
/// was shown with. The words of an error are for the user.
pub fn change(meeting: &Meeting, shown: &str, words: Words, change: Change) -> Result<(), String> {
    change_in(
        &super::state_dir(),
        &super::meetings_dir(),
        meeting,
        shown,
        words,
        change,
    )
}

/// A saved line writes a name's spaces as `_` and ends it with `:`, so neither stays in a name.
/// A line keeps its own name, even the recorded one, while the whole speaker has a name, or that
/// name would come back on it.
fn change_in(
    state: &Path,
    hex: &Path,
    meeting: &Meeting,
    shown: &str,
    words: Words,
    change: Change,
) -> Result<(), String> {
    const FAILED: &str = "Could not save the speaker name. Try again.";
    const CHANGED: &str = "That line changed. Reopen the meeting and try again.";
    if meeting.device.is_some() {
        return Err(
            "This meeting is from another device, so its speakers can't be named here.".into(),
        );
    }
    let name = |raw: &str| {
        speakers::clean_name(&raw.replace(['_', ':'], " "))
            .filter(|name| !speakers::hex_id(name))
            .ok_or_else(|| "Type a name other than You, Them, Speaker or Notes.".to_owned())
    };
    let folder = &meeting.folder;
    let _claim = meeting_delete::claim_write(state, &meeting.id)
        .ok()
        .flatten()
        .ok_or(FAILED)?;
    let _lock = lock(state, &meeting.id).map_err(|_| FAILED)?;
    if retranscribe::swap_pending(folder) {
        return Err(retranscribe::RESTORE_FIRST.into());
    }
    let recorded = recorded_transcript(state, hex, folder, &meeting.id)
        .map_err(|_| "Could not read the meeting transcript. Try again.")?;
    if Words::of(&recorded) != words {
        return Err(CHANGED.into());
    }
    let mut labels =
        Labels::read(folder).map_err(|_| "Could not read this meeting's speaker names.")?;
    let (seconds, to) = match change {
        Change::Everywhere(_) if shown == YOU => {
            return Err("Your own lines can be named one at a time.".into());
        }
        Change::Everywhere(to) => {
            labels.rename(shown, &name(&to)?);
            (None, None)
        }
        Change::Reset => {
            labels.reset(shown);
            (None, None)
        }
        Change::ResetLines(seconds) => (Some(seconds), None),
        Change::Lines(seconds, to) => {
            let to = match to.trim() {
                to if to == YOU || to == THEM => to.to_owned(),
                to => name(to)?,
            };
            (Some(seconds), Some(to))
        }
    };
    if let Some(seconds) = seconds
        && !labels.name_lines(&recorded, &seconds, shown, to.as_deref())
    {
        return Err(CHANGED.into());
    }
    labels.save(folder).map_err(|_| FAILED.into())
}

/// The transcript as recorded, with the recording's own names but none the user gave. Empty when
/// there is no saved text, as in [`Meeting::load`].
fn recorded_transcript(state: &Path, hex: &Path, folder: &Path, id: &str) -> io::Result<String> {
    let session = meeting_parts::read(state, id)?;
    if let Some(session) = session.as_ref().filter(|s| s.shows_linked_text()) {
        return session.view_text(hex);
    }
    let raw = match file_reads::text(
        &folder.join("english-transcript.md"),
        super::live::ROLLING_MAX_BYTES,
    ) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        raw => raw?,
    };
    Ok(match session {
        Some(session) => session.prepared_text(hex, raw),
        None => speakers::resolve_recorded(folder, raw),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const RAW: &str = "[00:00:01.000] You (English): Hi\n[00:00:02.500] Them (English): Hello\n[00:00:09.000] Them (English): Bye\nstray Them (English): text\n";

    struct Fixture {
        root: tempfile::TempDir,
        meeting: Meeting,
    }

    impl Fixture {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            let folder = root.path().join("meetings/100-1");
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("manifest.json"), r#"{"status":"complete"}"#).unwrap();
            fs::write(folder.join("english-summary.json"), "{}").unwrap();
            fs::write(folder.join("english-transcript.md"), RAW).unwrap();
            let meeting = Meeting::load(&folder).unwrap();
            Self { root, meeting }
        }

        fn change(&mut self, shown: &str, change: Change) -> Result<(), String> {
            let hex = self.root.path().join("meetings");
            let words = Words::of(&self.meeting.transcript_raw);
            change_in(self.root.path(), &hex, &self.meeting, shown, words, change)?;
            self.meeting = Meeting::load(&self.meeting.folder).unwrap();
            Ok(())
        }

        fn speakers(&self) -> Vec<&str> {
            self.meeting.lines.iter().map(|l| l.who.as_str()).collect()
        }
    }

    #[test]
    fn a_name_with_separators_reads_back_and_resets() {
        let mut f = Fixture::new();
        f.change("Them", Change::Everywhere("Mary_Jane: Sales".into()))
            .unwrap();
        assert_eq!(f.speakers(), ["You", "Mary Jane Sales", "Mary Jane Sales"]);
        assert!(is_given(&f.meeting.folder, "Mary Jane Sales"));
        f.change("Mary Jane Sales", Change::Reset).unwrap();
        assert_eq!(f.speakers(), ["You", "Them", "Them"]);
        assert!(
            f.change("Them", Change::Everywhere("_You_".into()))
                .is_err()
        );
    }

    #[test]
    fn resetting_one_line_does_not_show_the_name_used_elsewhere() {
        let mut f = Fixture::new();
        f.change("Them", Change::Everywhere("Asha".into())).unwrap();
        f.change("Asha", Change::Lines(2..=2, "Ravi".into()))
            .unwrap();
        assert_eq!(f.speakers(), ["You", "Ravi", "Asha"]);
        f.change("Ravi", Change::Reset).unwrap();
        assert_eq!(f.speakers(), ["You", "Them", "Asha"]);
        f.change("Asha", Change::ResetLines(9..=9)).unwrap();
        assert_eq!(f.speakers(), ["You", "Them", "Them"]);
        assert!(f.change("Asha", Change::ResetLines(9..=9)).is_err());
        f.change("Them", Change::Lines(2..=2, "Asha".into()))
            .unwrap();
        assert_eq!(f.speakers(), ["You", "Asha", "Them"]);
    }

    #[test]
    fn a_rename_reaches_every_line_and_leaves_the_recording_alone() {
        let mut f = Fixture::new();
        let manifest = fs::read(f.meeting.folder.join("manifest.json")).unwrap();
        f.change("Them", Change::Everywhere("Asha  Rao".into()))
            .unwrap();
        assert_eq!(f.speakers(), ["You", "Asha Rao", "Asha Rao"]);
        assert_eq!(
            fs::read_to_string(f.meeting.folder.join("english-transcript.md")).unwrap(),
            RAW
        );
        assert_eq!(
            fs::read(f.meeting.folder.join("manifest.json")).unwrap(),
            manifest
        );
        f.change("Asha Rao", Change::Everywhere("Ravi".into()))
            .unwrap();
        assert_eq!(f.speakers(), ["You", "Ravi", "Ravi"]);
        assert!(is_given(&f.meeting.folder, "Ravi"));
        f.change("Ravi", Change::Reset).unwrap();
        assert_eq!(f.speakers(), ["You", "Them", "Them"]);
        assert!(!is_given(&f.meeting.folder, "Them"));
    }

    #[test]
    fn one_line_can_be_named_merged_and_put_back() {
        let mut f = Fixture::new();
        f.change("Them", Change::Lines(9..=9, "Ravi".into()))
            .unwrap();
        assert_eq!(f.speakers(), ["You", "Them", "Ravi"]);
        f.change("Them", Change::Everywhere("Asha".into())).unwrap();
        assert_eq!(f.speakers(), ["You", "Asha", "Ravi"]);
        f.change("Ravi", Change::Everywhere("Asha".into())).unwrap();
        assert_eq!(f.speakers(), ["You", "Asha", "Asha"]);
        f.change("Asha", Change::Lines(9..=9, "Them".into()))
            .unwrap();
        assert_eq!(f.speakers(), ["You", "Asha", "Them"]);
        f.change("You", Change::Lines(1..=1, "Meera".into()))
            .unwrap();
        assert_eq!(f.speakers(), ["Meera", "Asha", "Them"]);
    }

    #[test]
    fn refused_names_change_nothing() {
        let mut f = Fixture::new();
        for name in ["", "  ", "Them", "notes", "s2"] {
            assert!(f.change("Them", Change::Everywhere(name.into())).is_err());
        }
        assert!(f.change("You", Change::Everywhere("Asha".into())).is_err());
        assert!(
            f.change("Them", Change::Lines(5..=6, "Asha".into()))
                .is_err()
        );
        assert!(!f.meeting.folder.join(FILE).exists());
        f.meeting.device = Some("other".into());
        assert!(f.change("Them", Change::Everywhere("Asha".into())).is_err());
    }

    #[test]
    fn a_name_is_refused_after_the_transcript_is_swapped() {
        let mut f = Fixture::new();
        f.change("Them", Change::Everywhere("Asha".into())).unwrap();
        let transcript = f.meeting.folder.join("english-transcript.md");
        let labels = fs::read(f.meeting.folder.join(FILE)).unwrap();
        fs::write(&transcript, RAW.replace("Hello", "Namaste")).unwrap();
        for change in [
            Change::Lines(2..=2, "Ravi".into()),
            Change::Everywhere("Ravi".into()),
            Change::ResetLines(2..=2),
            Change::Reset,
        ] {
            let refused = f.change("Asha", change).unwrap_err();
            assert!(refused.starts_with("That line changed"));
        }
        assert_eq!(fs::read(f.meeting.folder.join(FILE)).unwrap(), labels);
        fs::write(&transcript, RAW).unwrap();
        f.change("Asha", Change::Lines(2..=2, "Ravi".into()))
            .unwrap();
        assert_eq!(f.speakers(), ["You", "Ravi", "Asha"]);
    }

    #[test]
    fn prompts_read_the_given_names() {
        let mut f = Fixture::new();
        f.change("Them", Change::Everywhere("Asha Rao".into()))
            .unwrap();
        let prompt = speakers::resolve_saved_transcript(&f.meeting.folder, RAW.into());
        assert!(prompt.contains("] Asha_Rao (English): Hello"));
        assert!(prompt.contains("stray Them (English): text"));
    }

    #[test]
    fn routed_lines_take_the_same_names() {
        use crate::core::meeting_router::{english_fallback, jobs};
        let baseline = jobs::read_baseline(
            br#"{"source":"system","start_ms":2500,"end_ms":3000,"text":"Hello"}
{"source":"system","start_ms":9000,"end_ms":9500,"text":"Bye"}"#,
        )
        .unwrap();
        let mut routed =
            english_fallback(&baseline, &Default::default(), "fixture".into(), "fixture");
        let mut labels = Labels::default();
        labels.rename("Them", "Asha");
        labels
            .lines
            .insert(9, BTreeMap::from([("Them".into(), "Ravi".into())]));
        labels.apply_routed(&mut routed);
        let who: Vec<_> = routed.original_lines().into_iter().map(|l| l.who).collect();
        assert_eq!(who, ["Asha", "Ravi"]);

        routed.segments[0].sources[0].chunk.speaker = Some("Ana_Lee".into());
        labels.rename("Ana Lee", "Meera");
        labels.apply_routed(&mut routed);
        assert_eq!(routed.original_lines()[0].who, "Meera");
    }

    #[test]
    fn a_recorded_name_with_a_colon_is_read_whole() {
        let label = |line: &'static str| split_line(line).map(|(_, label)| &line[label]);
        assert_eq!(label("[00:00:01] Ana:_PM (English): Hi"), Some("Ana:_PM"));
        assert_eq!(label("[00:00:01] Them: Hi (again)"), Some("Them"));
        assert_eq!(label("[00:00:01] Them: (laughs)"), Some("Them"));
        assert_eq!(label("[00:00:01] Them (English): Hi"), Some("Them"));
    }

    fn test_fingerprints(raw: &str) -> (String, BTreeMap<String, String>) {
        let mut diar = blake3::Hasher::new();
        let mut per_speaker: BTreeMap<String, blake3::Hasher> = BTreeMap::new();
        let mut second_counts: BTreeMap<u64, u32> = BTreeMap::new();
        for line in raw.split_inclusive('\n') {
            if let Some((second, label)) = split_line(line) {
                let speaker = line[label].replace('_', " ");
                diar.update(&second.to_le_bytes());
                diar.update(&(speaker.len() as u32).to_le_bytes());
                diar.update(speaker.as_bytes());
                let slot = second_counts.entry(second).or_insert(0);
                let ord = *slot;
                *slot += 1;
                let hasher = per_speaker.entry(speaker).or_default();
                hasher.update(&second.to_le_bytes());
                hasher.update(&ord.to_le_bytes());
            }
        }
        let clusters = per_speaker
            .into_iter()
            .map(|(k, h)| (k, h.finalize().to_hex().to_string()))
            .collect();
        (diar.finalize().to_hex().to_string(), clusters)
    }

    #[test]
    fn schema_1_files_read_without_loss() {
        let f = Fixture::new();
        fs::write(
            f.meeting.folder.join(FILE),
            r#"{"schema":1,"names":{"Them":"Asha"},"lines":{"2":{"Them":"Ravi"}}}"#,
        )
        .unwrap();
        let meeting = Meeting::load(&f.meeting.folder).unwrap();
        let who: Vec<_> = meeting.lines.iter().map(|l| l.who.as_str()).collect();
        assert_eq!(who, ["You", "Ravi", "Asha"]);
    }

    #[test]
    fn naming_s2_cluster_never_renames_s3_even_in_the_same_second() {
        let raw = "[00:00:02.000] s2 (English): Hi from two\n\
                   [00:00:02.400] s3 (English): Hi from three\n\
                   [00:00:05.000] s2 (English): Again two\n\
                   [00:00:05.500] s3 (English): Again three\n";
        let f = Fixture::new();
        fs::write(f.meeting.folder.join("english-transcript.md"), raw).unwrap();
        let (diar, clusters) = test_fingerprints(raw);
        let schema2 = serde_json::json!({
            "schema": 2,
            "names": {},
            "lines": {},
            "words_fingerprint": Words::of(raw).0.to_hex().as_str(),
            "diarization_fingerprint": diar,
            "cluster_fingerprints": clusters,
            "clusters": {
                "s2": { "name": "Priya", "person_id": "person-priya" }
            }
        });
        fs::write(
            f.meeting.folder.join(FILE),
            serde_json::to_vec_pretty(&schema2).unwrap(),
        )
        .unwrap();
        let meeting = Meeting::load(&f.meeting.folder).unwrap();
        let who: Vec<_> = meeting.lines.iter().map(|l| l.who.as_str()).collect();
        assert_eq!(who, ["Priya", "Them", "Priya", "Them"]);
    }

    #[test]
    fn swapped_clusters_with_identical_words_drop_affected_links() {
        let before = "[00:00:02.000] s1 (English): Hello\n\
                      [00:00:05.000] s2 (English): World\n\
                      [00:00:09.000] s3 (English): Bye\n";
        let swapped = "[00:00:02.000] s2 (English): Hello\n\
                       [00:00:05.000] s1 (English): World\n\
                       [00:00:09.000] s3 (English): Bye\n";
        assert_eq!(Words::of(before), Words::of(swapped));
        let f = Fixture::new();
        let (diar, clusters) = test_fingerprints(before);
        let schema2 = serde_json::json!({
            "schema": 2,
            "names": {},
            "lines": {},
            "words_fingerprint": Words::of(before).0.to_hex().as_str(),
            "diarization_fingerprint": diar,
            "cluster_fingerprints": clusters,
            "clusters": {
                "s1": { "name": "Priya", "person_id": "person-priya" },
                "s2": { "name": "Ravi", "person_id": "person-ravi" },
                "s3": { "name": "Meera", "person_id": "person-meera" }
            }
        });
        fs::write(
            f.meeting.folder.join(FILE),
            serde_json::to_vec_pretty(&schema2).unwrap(),
        )
        .unwrap();
        fs::write(f.meeting.folder.join("english-transcript.md"), swapped).unwrap();
        let meeting = Meeting::load(&f.meeting.folder).unwrap();
        let who: Vec<_> = meeting.lines.iter().map(|l| l.who.as_str()).collect();
        assert_eq!(who, ["Them", "Them", "Meera"]);
    }
}
