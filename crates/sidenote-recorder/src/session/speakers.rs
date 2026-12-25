//! Saves which remote voice spoke each line when a recording finishes, for a
//! recorder that was given a [`SpeakerPass`]. Sidenote's own; Hex has no counterpart.

use std::{
    fs, io,
    panic::{AssertUnwindSafe, catch_unwind},
    path::Path,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

use super::state::PendingFinish;
use super::{NativeRecorder, lock};
use crate::Source;
use crate::backend::StopReport;
use crate::folder::{
    MeetingFolder, MeetingManifest, MeetingStatus, NumberedTranscript, TranscriptEntry,
    number_transcript,
};
use crate::speaker_client::{NoVoices, microphone_delay_ms};

/// The waits before each attempt to save a recording whose pass has ended.
const SAVE_WAITS: [Duration; 3] = [
    Duration::ZERO,
    Duration::from_millis(500),
    Duration::from_secs(1),
];

/// Tells the remote voices of a finished recording apart, as
/// [`label_entries`](crate::speaker_client::label_entries) does: given the absolute
/// path of `system.wav`, the entries and the microphone delay in milliseconds, it
/// returns the voice of each entry in the same order. It must return soon after the
/// flag it is given turns true.
pub type SpeakerPass = Arc<
    dyn Fn(&Path, &[TranscriptEntry], i64, &AtomicBool) -> Result<Vec<Option<usize>>, NoVoices>
        + Send
        + Sync,
>;

/// Decides, as a recording finishes, whether it gets a pass.
pub(super) type ChoosePass = Arc<dyn Fn() -> Option<SpeakerPass> + Send + Sync>;

/// The speaker passes running now. Clones share them, so an app that builds a
/// recorder per recording can still cancel the pass of an earlier one.
#[derive(Clone, Default)]
pub struct SpeakerRuns(Arc<Running>);

#[derive(Default)]
struct Running {
    flags: Mutex<Vec<Arc<AtomicBool>>>,
    ended: Condvar,
}

impl SpeakerRuns {
    /// Tells every running pass to stop. Their recordings then complete without
    /// voice numbers.
    pub fn cancel(&self) {
        for cancelled in lock(&self.0.flags).iter() {
            cancelled.store(true, Ordering::Release);
        }
    }

    /// Cancels every pass, then waits up to `limit` for their recordings to be saved.
    /// Returns whether they all were.
    pub fn cancel_and_wait(&self, limit: Duration) -> bool {
        self.cancel();
        let flags = lock(&self.0.flags);
        let (flags, _) = self
            .0
            .ended
            .wait_timeout_while(flags, limit, |flags| !flags.is_empty())
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        flags.is_empty()
    }

    fn begin(&self, cancelled: Arc<AtomicBool>) -> SpeakerRun {
        lock(&self.0.flags).push(Arc::clone(&cancelled));
        SpeakerRun {
            runs: self.clone(),
            cancelled,
        }
    }
}

/// One entry of [`SpeakerRuns`], removed when dropped.
struct SpeakerRun {
    runs: SpeakerRuns,
    cancelled: Arc<AtomicBool>,
}

impl Drop for SpeakerRun {
    fn drop(&mut self) {
        lock(&self.runs.0.flags).retain(|flag| !Arc::ptr_eq(flag, &self.cancelled));
        self.runs.0.ended.notify_all();
    }
}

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
        cancelled: Arc<AtomicBool>,
    },
    /// The pass told at least two voices apart.
    Ready(NumberedTranscript),
}

impl Labels {
    /// Work for the pass that `choose` returns, when somebody on the remote side said
    /// something and the microphone entries, if any, can be placed beside it.
    pub(super) fn waiting(
        choose: impl FnOnce() -> Option<SpeakerPass>,
        entries: &[TranscriptEntry],
        manifest: &MeetingManifest,
    ) -> Self {
        let spoke = |source: Source| {
            let said =
                |entry: &TranscriptEntry| entry.source == source && !entry.text.trim().is_empty();
            entries.iter().any(said)
        };
        let delay = microphone_delay_ms(&manifest.system, &manifest.microphone)
            .or_else(|| (!spoke(Source::Microphone)).then_some(0));
        let Some(microphone_delay_ms) = delay.filter(|_| spoke(Source::System)) else {
            return Self::Ordinary;
        };
        match choose() {
            Some(pass) => Self::Waiting {
                pass,
                entries: entries.to_vec(),
                microphone_delay_ms,
                cancelled: Arc::default(),
            },
            None => Self::Ordinary,
        }
    }

    /// Runs the pass over the recording in `folder` if it has yet to run.
    fn heard(self, folder: &MeetingFolder, manifest: &MeetingManifest) -> Self {
        match self {
            Self::Waiting {
                pass,
                entries,
                microphone_delay_ms,
                cancelled,
            } => {
                let system_wav = folder.path().join(&manifest.system.file);
                run(&pass, &system_wav, entries, microphone_delay_ms, &cancelled)
                    .map_or(Self::Ordinary, Self::Ready)
            }
            done => done,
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
        let Self::Ready(numbered) = self.heard(folder, manifest) else {
            return Self::Ordinary;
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

/// Hands a stopped recording that waits for its pass to a thread of its own, and
/// returns what `stop` reports at once. The ordinary transcript is saved first, and
/// the recording stays [`MeetingStatus::Transcribing`] until that thread ends.
///
/// The run is in `runs` before this returns, so a later start always cancels it.
///
/// # Errors
///
/// Gives `pending` back, never to run a pass, when there is nothing to wait for or
/// the hand-over failed.
pub(super) fn finish_later(
    mut pending: Box<PendingFinish>,
    runs: &SpeakerRuns,
) -> Result<StopReport, Box<PendingFinish>> {
    let completes = pending.capture_error.is_none()
        && pending.transcription_error.is_none()
        && pending.has_audio
        && !pending.interrupted_by_drop;
    let cancelled = match &pending.labels {
        Labels::Waiting { cancelled, .. } if completes => Arc::clone(cancelled),
        _ => return Err(pending),
    };
    let report = StopReport {
        id: pending.id.clone(),
        duration_ms: Some(pending.duration_ms),
        capture_interrupted: false,
        capture_unclosed: false,
        no_speech: pending.no_speech,
    };
    let saved = pending
        .folder
        .finalize_transcript(&pending.coalesced)
        .and_then(|()| pending.folder.write_manifest(&pending.base));
    if saved.is_ok() {
        let run = runs.begin(cancelled);
        let (hand_over, handed) = mpsc::channel::<Box<PendingFinish>>();
        let started = thread::Builder::new()
            .name("sidenote-speaker-pass".to_owned())
            .spawn(move || {
                let _run = run;
                if let Ok(pending) = handed.recv() {
                    finish_labelled(pending);
                }
            });
        if started.is_ok() {
            match hand_over.send(pending) {
                Ok(()) => return Ok(report),
                Err(mpsc::SendError(returned)) => pending = returned,
            }
        }
    }
    pending.labels = Labels::Ordinary;
    Err(pending)
}

/// Runs the pass, then completes the recording with whatever it heard.
///
/// `system.wav` stays open for writing until then. On Windows that makes the repair
/// of recordings a killed app left behind refuse this one, as it does while recording.
/// Elsewhere the repair can win, and its finished recording is left alone.
///
/// If nothing can be saved, the ordinary transcript is put back and the recording is
/// left [`MeetingStatus::Transcribing`] for that same repair.
fn finish_labelled(mut pending: Box<PendingFinish>) {
    let folder = Arc::clone(&pending.folder);
    let system_wav = folder.path().join(&pending.base.system.file);
    let _held = fs::OpenOptions::new().write(true).open(system_wav);
    let labels = std::mem::replace(&mut pending.labels, Labels::Ordinary);
    pending.labels = labels.heard(&folder, &pending.base);
    if ended_elsewhere(&folder) {
        return;
    }
    for wait in SAVE_WAITS {
        thread::sleep(wait);
        match NativeRecorder::attempt_finish(pending) {
            Ok(_) => return,
            Err(failure) => pending = failure.pending,
        }
    }
    let _ = folder.finalize_transcript(&pending.coalesced);
    let _ = folder.write_manifest(&pending.base);
}

/// Whether the recording in `folder` was deleted, or finished by someone else.
fn ended_elsewhere(folder: &MeetingFolder) -> bool {
    match fs::read(folder.path().join("manifest.json")) {
        Ok(saved) => serde_json::from_slice::<MeetingManifest>(&saved)
            .is_ok_and(|saved| saved.status != MeetingStatus::Transcribing),
        Err(error) => error.kind() == io::ErrorKind::NotFound,
    }
}

/// Runs `pass` once. `None` when it was cancelled first, fails or panics, does not
/// answer for every entry, or finds fewer than two voices: a lone number says no more
/// than "Them" does.
fn run(
    pass: &SpeakerPass,
    system_wav: &Path,
    entries: Vec<TranscriptEntry>,
    microphone_delay_ms: i64,
    cancelled: &AtomicBool,
) -> Option<NumberedTranscript> {
    if cancelled.load(Ordering::Acquire) {
        return None;
    }
    let system_wav = std::path::absolute(system_wav).ok()?;
    let answer = catch_unwind(AssertUnwindSafe(|| {
        pass(&system_wav, &entries, microphone_delay_ms, cancelled)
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
                Arc::new(
                    move |wav: &Path, _: &[TranscriptEntry], delay: i64, _: &AtomicBool| {
                        counted.fetch_add(1, Ordering::SeqCst);
                        let dir = wav.parent().unwrap();
                        assert!(wav.is_absolute() && wav.ends_with("system.wav"));
                        assert_eq!(delay, 250);
                        assert_eq!(read(dir, "transcript.ndjson"), ORDINARY);
                        assert_ne!(manifest(dir).status, MeetingStatus::Complete);
                        answer(dir)
                    },
                )
            });
            let pending = Box::new(PendingFinish {
                id: RecordingId::new(base.id.clone()).unwrap(),
                folder: Arc::clone(&folder),
                levels: Arc::new(LevelShared::default()),
                labels: Labels::waiting(|| pass, &entries, &base),
                base,
                coalesced: coalesce_transcript(entries),
                capture_error: None,
                capture_unclosed: false,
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

    #[test]
    fn without_microphone_entries_an_unknown_delay_does_not_matter() {
        let (_recording, pending) = Finishing::new(None, |_, _| {});
        let mut base = pending.base.clone();
        base.microphone = TrackManifest::default();
        let pass: SpeakerPass =
            Arc::new(|_: &Path, _: &[TranscriptEntry], _: i64, _: &AtomicBool| two_voices());
        let mut entries = spoken();
        let labels = Labels::waiting(|| Some(Arc::clone(&pass)), &entries, &base);
        assert!(matches!(labels, Labels::Ordinary));
        entries.retain(|entry| entry.source == Source::System);
        let labels = Labels::waiting(|| Some(Arc::clone(&pass)), &entries, &base);
        assert!(matches!(
            labels,
            Labels::Waiting {
                microphone_delay_ms: 0,
                ..
            }
        ));
    }

    /// A slow fake pass, and the runs it is part of.
    #[derive(Default)]
    struct Slow {
        runs: SpeakerRuns,
        entered: AtomicBool,
        release: AtomicBool,
    }

    impl Slow {
        /// Hands a recording over to a pass that waits to be released or cancelled, and
        /// returns once it is running.
        fn hand_over() -> (Finishing, Arc<Self>, MeetingManifest) {
            let slow = Arc::new(Self::default());
            let (recording, mut pending) = Finishing::new(Some(|_| two_voices()), |_, _| {});
            fs::write(recording.dir.join("system.wav"), b"synthetic").unwrap();
            let shared = Arc::clone(&slow);
            let waits: SpeakerPass = Arc::new(
                move |_: &Path, _: &[TranscriptEntry], _: i64, cancelled: &AtomicBool| {
                    shared.entered.store(true, Ordering::SeqCst);
                    while !shared.release.load(Ordering::SeqCst) {
                        if cancelled.load(Ordering::Acquire) {
                            return Err(NoVoices::Cancelled);
                        }
                        thread::sleep(Duration::from_millis(2));
                    }
                    two_voices()
                },
            );
            let Labels::Waiting { pass, .. } = &mut pending.labels else {
                panic!("the recording must wait for its pass");
            };
            *pass = waits;
            let base = pending.base.clone();
            let Ok(report) = finish_later(pending, &slow.runs) else {
                panic!("the recording must be handed over");
            };
            assert_eq!(report.id.as_str(), base.id);
            recording.assert_ordinary(MeetingStatus::Transcribing);
            wait_for("the pass to run", || slow.entered.load(Ordering::SeqCst));
            (recording, slow, base)
        }

        fn release_and_wait(&self) {
            self.release.store(true, Ordering::SeqCst);
            wait_for("the pass to end", || lock(&self.runs.0.flags).is_empty());
        }
    }

    fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn a_handed_over_recording_keeps_its_ordinary_transcript_until_the_pass_ends() {
        let (recording, slow, _) = Slow::hand_over();
        recording.assert_ordinary(MeetingStatus::Transcribing);
        slow.release_and_wait();
        recording.assert_numbered();
    }

    #[test]
    fn quitting_during_the_pass_saves_the_ordinary_transcript() {
        let (recording, slow, _) = Slow::hand_over();
        assert!(slow.runs.cancel_and_wait(Duration::from_secs(10)));
        recording.assert_ordinary(MeetingStatus::Complete);
        assert!(slow.runs.cancel_and_wait(Duration::ZERO));
    }

    #[test]
    fn a_pass_that_ignores_its_flag_does_not_hold_up_quitting() {
        let runs = SpeakerRuns::default();
        let cancelled = Arc::new(AtomicBool::new(false));
        let run = runs.begin(Arc::clone(&cancelled));
        assert!(!runs.cancel_and_wait(Duration::from_millis(20)));
        assert!(cancelled.load(Ordering::Acquire));
        drop(run);
        assert!(runs.cancel_and_wait(Duration::ZERO));
    }

    #[test]
    fn a_recording_completed_or_deleted_during_the_pass_is_left_alone() {
        let (recording, slow, mut repaired) = Slow::hand_over();
        repaired.status = MeetingStatus::Complete;
        let repaired = serde_json::to_string(&repaired).unwrap();
        fs::write(recording.dir.join("manifest.json"), &repaired).unwrap();
        slow.release_and_wait();
        assert_eq!(read(&recording.dir, "manifest.json"), repaired);
        assert_eq!(read(&recording.dir, "transcript.ndjson"), ORDINARY);

        let (recording, slow, _) = Slow::hand_over();
        fs::remove_file(recording.dir.join("manifest.json")).unwrap();
        slow.release_and_wait();
        assert!(!recording.dir.join("manifest.json").exists());
    }

    #[test]
    fn a_recording_that_cannot_be_saved_after_the_pass_is_left_for_the_repair() {
        let (recording, slow, _) = Slow::hand_over();
        block(&recording.dir, "manifest.json");
        slow.release_and_wait();
        recording.assert_ordinary(MeetingStatus::Transcribing);
    }

    #[test]
    fn a_failed_first_save_finishes_inside_stop_without_a_pass() {
        let (recording, pending) = Finishing::new(Some(|_| two_voices()), |_, _| {});
        block(&recording.dir, "manifest.json");
        let Err(pending) = finish_later(pending, &SpeakerRuns::default()) else {
            panic!("the recording must be given back");
        };
        unblock(&recording.dir, "manifest.json");
        finish(pending);
        recording.assert_ordinary(MeetingStatus::Complete);
        assert_eq!(recording.runs(), 0);
    }

    #[cfg(windows)]
    #[test]
    fn the_repair_cannot_open_the_track_during_the_pass() {
        use std::os::windows::fs::OpenOptionsExt;
        let (recording, slow, _) = Slow::hand_over();
        let track = recording.dir.join("system.wav");
        let repair = || {
            let mut options = fs::OpenOptions::new();
            options.read(true).write(true).share_mode(1).open(&track)
        };
        assert!(repair().is_err());
        assert!(fs::File::open(&track).is_ok());
        slow.release_and_wait();
        assert!(repair().is_ok());
    }
}
