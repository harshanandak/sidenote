//! Saves which remote voice spoke each line when a recording finishes, for a
//! recorder that was given a [`SpeakerPass`]. Sidenote's own; Hex has no counterpart.

use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    path::Path,
    sync::Arc,
};

use crate::Source;
use crate::folder::{
    MeetingFolder, MeetingManifest, NumberedTranscript, TranscriptEntry, number_transcript,
};
use crate::speaker_client::{NoVoices, microphone_delay_ms};

/// Tells the remote voices of a finished recording apart, as
/// [`label_entries`](crate::speaker_client::label_entries) does: given the absolute
/// path of `system.wav`, the entries and the microphone delay in milliseconds, it
/// returns the voice of each entry in the same order.
pub type SpeakerPass = Arc<
    dyn Fn(&Path, &[TranscriptEntry], i64) -> Result<Vec<Option<usize>>, NoVoices> + Send + Sync,
>;

/// The voice numbers of one finishing recording, kept across retries so the pass
/// runs at most once.
pub(super) enum Labels {
    /// There are none and none will be looked for: no pass was given, it cannot
    /// apply, or it ran without a result.
    Ordinary,
    /// The pass has yet to run over these entries.
    Waiting {
        pass: SpeakerPass,
        entries: Vec<TranscriptEntry>,
        microphone_delay_ms: i64,
    },
    /// The pass told at least two voices apart.
    Ready(NumberedTranscript),
}

impl Labels {
    /// Work for `pass` when both tracks of `manifest` got audio and somebody on the
    /// remote side said something.
    pub(super) fn waiting(
        pass: Option<&SpeakerPass>,
        entries: &[TranscriptEntry],
        manifest: &MeetingManifest,
    ) -> Self {
        let Some(pass) = pass else {
            return Self::Ordinary;
        };
        let spoke = |entry: &TranscriptEntry| {
            entry.source == Source::System && !entry.text.trim().is_empty()
        };
        match microphone_delay_ms(&manifest.system, &manifest.microphone) {
            Some(microphone_delay_ms) if entries.iter().any(spoke) => Self::Waiting {
                pass: Arc::clone(pass),
                entries: entries.to_vec(),
                microphone_delay_ms,
            },
            _ => Self::Ordinary,
        }
    }

    /// Runs the pass if it has yet to run, then replaces the `ordinary` transcript
    /// already in `folder` with the numbered rows and adds their table to `manifest`,
    /// which the caller writes next. Returns what a retry needs.
    ///
    /// Without numbers, or when the rows cannot be written, the ordinary transcript
    /// stays and `manifest` is untouched. It is written again after a failed write
    /// because on Unix that can fail after the rename, with the rows already in place.
    pub(super) fn save(
        self,
        folder: &MeetingFolder,
        ordinary: &[TranscriptEntry],
        manifest: &mut MeetingManifest,
    ) -> Self {
        let numbered = match self {
            Self::Ordinary => return Self::Ordinary,
            Self::Ready(numbered) => numbered,
            Self::Waiting {
                pass,
                entries,
                microphone_delay_ms,
            } => {
                let system_wav = folder.path().join(&manifest.system.file);
                match run(&pass, &system_wav, entries, microphone_delay_ms) {
                    Some(numbered) => numbered,
                    None => return Self::Ordinary,
                }
            }
        };
        if folder.finalize_transcript(&numbered.rows).is_err() {
            let _ = folder.finalize_transcript(ordinary);
            return Self::Ordinary;
        }
        let speakers = serde_json::json!(numbered.speakers);
        manifest.extra.insert("speakers".to_owned(), speakers);
        Self::Ready(numbered)
    }
}

/// Runs `pass` once. `None` when it fails or panics, does not answer for every entry,
/// or finds fewer than two voices: a lone number says no more than "Them" does.
fn run(
    pass: &SpeakerPass,
    system_wav: &Path,
    entries: Vec<TranscriptEntry>,
    microphone_delay_ms: i64,
) -> Option<NumberedTranscript> {
    let system_wav = std::path::absolute(system_wav).ok()?;
    let answer = catch_unwind(AssertUnwindSafe(|| {
        pass(&system_wav, &entries, microphone_delay_ms)
    }));
    let voices = answer.ok()?.ok()?;
    if voices.len() != entries.len() {
        return None;
    }
    let numbered = number_transcript(entries, &voices);
    (numbered.speakers.len() > 1).then_some(numbered)
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::*;
    use std::fs;
    use std::sync::atomic::AtomicUsize;

    type Voices = Result<Vec<Option<usize>>, NoVoices>;

    const ORDINARY: &str = r#"{"source":"system","start_ms":0,"end_ms":2000,"text":"Hello there. Hi all."}
{"source":"microphone","start_ms":2100,"end_ms":2900,"text":"Morning."}
{"source":"system","start_ms":3000,"end_ms":4000,"text":"Shall we start?"}
"#;
    const NUMBERED: &str = r#"{"source":"system","start_ms":0,"end_ms":1000,"text":"Hello there.","speaker":"s1"}
{"source":"system","start_ms":1200,"end_ms":2000,"text":"Hi all.","speaker":"s2"}
{"source":"microphone","start_ms":2100,"end_ms":2900,"text":"Morning."}
{"source":"system","start_ms":3000,"end_ms":4000,"text":"Shall we start?","speaker":"s1"}
"#;

    fn two_voices() -> Voices {
        Ok(vec![Some(4), Some(0), None, Some(4)])
    }

    /// What was said, before any joining: here the rows of [`NUMBERED`].
    fn spoken() -> Vec<TranscriptEntry> {
        let entry = |line| serde_json::from_str(line).unwrap();
        NUMBERED.lines().map(entry).collect()
    }

    /// A finished recording's folder, and how often its fake pass ran.
    struct Finishing {
        _root: tempfile::TempDir,
        dir: PathBuf,
        runs: Arc<AtomicUsize>,
    }

    impl Finishing {
        /// `answer` is the fake pass, given the meeting folder; `None` is a recorder
        /// without one.
        fn new(
            answer: Option<fn(&Path) -> Voices>,
            change: impl FnOnce(&mut MeetingManifest, &mut Vec<TranscriptEntry>),
        ) -> (Self, Box<PendingFinish>) {
            let root = tempfile::tempdir().unwrap();
            let mut base: MeetingManifest = serde_json::from_value(serde_json::json!({
                "schema_version": SCHEMA_VERSION, "id": "1765262400000-9", "title": "Synthetic",
                "status": "transcribing", "created_at_ms": 1_765_262_400_000_u64,
                "system": {"file": "system.wav", "first_arrival_us": 100_000,
                    "samples": 64_000, "dropped_packets": 0},
                "microphone": {"file": "microphone.wav", "first_arrival_us": 350_000,
                    "samples": 64_000, "dropped_packets": 0},
            }))
            .unwrap();
            let mut entries = spoken();
            change(&mut base, &mut entries);
            let folder = Arc::new(MeetingFolder::create(root.path(), &base).unwrap());
            let runs = Arc::new(AtomicUsize::new(0));
            let counted = Arc::clone(&runs);
            let pass = answer.map(|answer| -> SpeakerPass {
                Arc::new(move |wav: &Path, _: &[TranscriptEntry], delay: i64| {
                    counted.fetch_add(1, Ordering::SeqCst);
                    let dir = wav.parent().unwrap();
                    assert!(wav.is_absolute() && wav.ends_with("system.wav"));
                    assert_eq!(delay, 250);
                    assert_eq!(read(dir, "transcript.ndjson"), ORDINARY);
                    assert_ne!(manifest(dir).status, MeetingStatus::Complete);
                    answer(dir)
                })
            });
            let pending = Box::new(PendingFinish {
                id: RecordingId::new(base.id.clone()).unwrap(),
                folder: Arc::clone(&folder),
                levels: Arc::new(LevelShared::default()),
                labels: Labels::waiting(pass.as_ref(), &entries, &base),
                base,
                coalesced: coalesce_transcript(entries),
                capture_error: None,
                transcription_error: None,
                has_audio: true,
                interrupted_by_drop: false,
                transcribing_write_error: None,
                duration_ms: 4_000,
                no_speech: false,
            });
            let finishing = Self {
                dir: folder.path().to_path_buf(),
                _root: root,
                runs,
            };
            (finishing, pending)
        }

        fn runs(&self) -> usize {
            self.runs.load(Ordering::SeqCst)
        }

        /// Checks the folder of a recording saved without voice numbers.
        fn assert_ordinary(&self, status: MeetingStatus) {
            assert_eq!(read(&self.dir, "transcript.ndjson"), ORDINARY);
            let saved = manifest(&self.dir);
            assert_eq!(saved.status, status);
            assert!(!saved.extra.contains_key("speakers"), "{saved:?}");
        }

        /// Checks the folder of a complete recording with its two voices numbered.
        fn assert_numbered(&self) {
            assert_eq!(read(&self.dir, "transcript.ndjson"), NUMBERED);
            let saved = manifest(&self.dir);
            assert_eq!(saved.status, MeetingStatus::Complete);
            assert_eq!(saved.error, None);
            let table = serde_json::json!([
                {"id": "s1", "name": "Speaker 1", "from": "diarization"},
                {"id": "s2", "name": "Speaker 2", "from": "diarization"},
            ]);
            assert_eq!(saved.extra["speakers"], table);
        }
    }

    fn read(dir: &Path, file: &str) -> String {
        fs::read_to_string(dir.join(file)).unwrap()
    }

    fn manifest(dir: &Path) -> MeetingManifest {
        serde_json::from_str(&read(dir, "manifest.json")).unwrap()
    }

    /// Makes writing `file` fail until [`unblock`]: its temporary name is a folder.
    fn block(dir: &Path, file: &str) {
        fs::create_dir(dir.join(format!("{file}.tmp"))).unwrap();
    }

    fn unblock(dir: &Path, file: &str) {
        fs::remove_dir(dir.join(format!("{file}.tmp"))).unwrap();
    }

    fn finish(pending: Box<PendingFinish>) {
        if let Err(failure) = NativeRecorder::attempt_finish(pending) {
            panic!("finish must succeed: {}", failure.error);
        }
    }

    fn fail(pending: Box<PendingFinish>) -> Box<PendingFinish> {
        match NativeRecorder::attempt_finish(pending) {
            Err(FinishFailure {
                pending,
                retryable: true,
                ..
            }) => pending,
            _ => panic!("finish must fail and stay retryable"),
        }
    }

    #[test]
    fn without_a_pass_the_transcript_is_written_first_and_then_the_same_manifest() {
        let (recording, pending) = Finishing::new(None, |_, _| {});
        let mut expected = pending.base.clone();
        block(&recording.dir, "manifest.json");
        let pending = fail(pending);
        recording.assert_ordinary(MeetingStatus::Transcribing);
        unblock(&recording.dir, "manifest.json");
        finish(pending);
        recording.assert_ordinary(MeetingStatus::Complete);
        expected.status = MeetingStatus::Complete;
        assert_eq!(
            read(&recording.dir, "manifest.json"),
            serde_json::to_string_pretty(&expected).unwrap() + "\n"
        );
    }

    #[test]
    fn two_voices_are_saved_as_rows_and_their_table() {
        let (recording, pending) = Finishing::new(Some(|_| two_voices()), |_, _| {});
        finish(pending);
        recording.assert_numbered();
        assert_eq!(recording.runs(), 1);
        let words = |saved: &str| -> String {
            let text = |line| serde_json::from_str::<TranscriptEntry>(line).unwrap().text;
            saved.lines().map(text).collect::<Vec<_>>().join(" ")
        };
        assert_eq!(words(NUMBERED), words(ORDINARY));
    }

    #[test]
    fn without_two_voices_or_with_unwritable_rows_the_pass_leaves_an_ordinary_complete_recording() {
        let answers: [fn(&Path) -> Voices; 8] = [
            |_| Err(NoVoices::WorkerFailed),
            |_| Err(NoVoices::Cancelled),
            |_| Ok(vec![Some(0), Some(1)]),
            |_| Ok(vec![Some(0), Some(1), None, Some(0), Some(1)]),
            |_| Ok(vec![Some(0), Some(0), None, Some(0)]),
            |_| Ok(vec![None; 4]),
            |_| panic!("synthetic"),
            |dir| {
                block(dir, "transcript.ndjson");
                two_voices()
            },
        ];
        for answer in answers {
            let (recording, pending) = Finishing::new(Some(answer), |_, _| {});
            finish(pending);
            recording.assert_ordinary(MeetingStatus::Complete);
            assert_eq!(manifest(&recording.dir).error, None);
            assert_eq!(recording.runs(), 1);
        }
    }

    #[test]
    fn a_failed_ordinary_write_is_retried_before_the_pass_runs() {
        let (recording, pending) = Finishing::new(Some(|_| two_voices()), |_, _| {});
        block(&recording.dir, "transcript.ndjson");
        let pending = fail(pending);
        assert_eq!(recording.runs(), 0);
        unblock(&recording.dir, "transcript.ndjson");
        finish(pending);
        recording.assert_numbered();
        assert_eq!(recording.runs(), 1);
    }

    #[test]
    fn a_failed_manifest_write_is_retried_without_a_second_pass() {
        let numbered: fn(&Path) -> Voices = |dir| {
            block(dir, "manifest.json");
            two_voices()
        };
        let nothing: fn(&Path) -> Voices = |dir| {
            block(dir, "manifest.json");
            Err(NoVoices::TimedOut)
        };
        for (answer, dropped) in [(numbered, false), (numbered, true), (nothing, false)] {
            let (recording, pending) = Finishing::new(Some(answer), |_, _| {});
            let mut pending = fail(pending);
            let ready = read(&recording.dir, "transcript.ndjson") == NUMBERED;
            unblock(&recording.dir, "manifest.json");
            pending.interrupted_by_drop = dropped;
            finish(pending);
            match (ready, dropped) {
                (true, false) => recording.assert_numbered(),
                (true, true) => recording.assert_ordinary(MeetingStatus::Interrupted),
                (false, _) => recording.assert_ordinary(MeetingStatus::Complete),
            }
            assert_eq!(ready, answer(tempfile::tempdir().unwrap().path()).is_ok());
            assert_eq!(recording.runs(), 1);
        }
    }

    #[test]
    fn only_a_recording_that_would_be_complete_runs_the_pass() {
        let ends: [fn(&mut PendingFinish); 4] = [
            |pending| pending.capture_error = Some("synthetic".to_owned()),
            |pending| pending.transcription_error = Some("synthetic".to_owned()),
            |pending| pending.interrupted_by_drop = true,
            |pending| pending.has_audio = false,
        ];
        for end in ends {
            let (recording, mut pending) = Finishing::new(Some(|_| two_voices()), |_, _| {});
            end(&mut pending);
            let status = if pending.has_audio {
                MeetingStatus::Interrupted
            } else {
                MeetingStatus::Failed
            };
            finish(pending);
            recording.assert_ordinary(status);
            assert_eq!(recording.runs(), 0);
        }
    }

    #[test]
    fn a_recording_without_remote_speech_or_a_known_delay_never_runs_the_pass() {
        let changes: [fn(&mut MeetingManifest, &mut Vec<TranscriptEntry>); 3] = [
            |base, _| base.system = TrackManifest::default(),
            |base, _| base.microphone = TrackManifest::default(),
            |_, entries| entries.retain(|entry| entry.source == Source::Microphone),
        ];
        for change in changes {
            let (recording, pending) = Finishing::new(Some(|_| two_voices()), change);
            finish(pending);
            assert_eq!(recording.runs(), 0);
            let saved = manifest(&recording.dir);
            assert_eq!(saved.status, MeetingStatus::Complete);
            assert!(!saved.extra.contains_key("speakers"));
        }
    }
}
