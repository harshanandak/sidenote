use super::*;
use crate::core::meeting_parts::{Part, Phase};
use sidenote_recorder::{Chunk, TranscribeError, Transcriber, Transcript};
use std::fs;

const OLD: &str = "{\"source\":\"system\",\"start_ms\":0,\"end_ms\":900,\"text\":\"Old words\"}\n";
const OLD_READABLE: &str = "[00:00:00.000] Them (English): Old words\n";

struct Speaks(&'static str);

impl Transcriber for Speaks {
    fn id(&self) -> &str {
        "speaks"
    }
    fn supports(&self, _: &str) -> bool {
        true
    }
    fn transcribe(
        &mut self,
        _: &Chunk<'_>,
        hint: &LanguageHint,
    ) -> Result<Transcript, TranscribeError> {
        assert_eq!(hint.forced.as_deref(), Some("hi"));
        Ok(Transcript {
            text: self.0.into(),
            ..Transcript::default()
        })
    }
}

struct Fixture {
    root: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        Self {
            root: tempfile::tempdir().unwrap(),
        }
    }
    fn recordings(&self) -> PathBuf {
        self.root.path().join("meetings")
    }
    fn part(&self, id: &str) -> PathBuf {
        let folder = self.recordings().join(id);
        fs::create_dir_all(&folder).unwrap();
        fs::write(
            folder.join("manifest.json"),
            r#"{"status":"complete","duration_ms":20000}"#,
        )
        .unwrap();
        fs::write(folder.join(LIVE), OLD).unwrap();
        let mut wav = hound::WavWriter::create(
            folder.join("system.wav"),
            hound::WavSpec {
                channels: 1,
                sample_rate: 16_000,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        for index in 0..20 * 16_000 {
            wav.write_sample(((index as f32 * 0.17).sin() * 16_000.0) as i16)
                .unwrap();
        }
        wav.finalize().unwrap();
        folder
    }
    fn plain(&self) -> Meeting {
        let folder = self.part("100-1");
        fs::write(folder.join(READABLE), OLD_READABLE).unwrap();
        fs::write(folder.join("english-summary.json"), "{}").unwrap();
        fs::write(folder.join("notes.md"), "My own notes").unwrap();
        Meeting::load(&folder).unwrap()
    }
    fn run(&self, meeting: &Meeting, words: &'static str) -> Result<bool, Failure> {
        self.run_with(meeting, words, &Handle::default())
    }
    fn run_with(
        &self,
        meeting: &Meeting,
        words: &'static str,
        handle: &Handle,
    ) -> Result<bool, Failure> {
        run_in(
            self.root.path(),
            &self.recordings(),
            meeting,
            "hi",
            handle,
            &|| Box::new(move || Ok(Box::new(Speaks(words)))),
        )
    }
    fn restore(&self, meeting: &Meeting) -> Result<(), Failure> {
        restore_in(self.root.path(), &self.recordings(), meeting)
    }
}

fn text(path: PathBuf) -> String {
    fs::read_to_string(path).unwrap()
}

#[test]
fn a_new_transcript_keeps_notes_and_names_and_can_be_undone() {
    let f = Fixture::new();
    let meeting = f.plain();
    let folder = meeting.folder.clone();
    let routed = meeting_router::jobs::destination(f.root.path(), "100-1");
    fs::create_dir_all(routed.parent().unwrap()).unwrap();
    fs::write(&routed, "routed").unwrap();
    let labels = r#"{"schema":1,"names":{"Them":"Asha"},"lines":{"0":{"Them":"Ravi"}}}"#;
    fs::write(folder.join(speaker_labels::FILE), labels).unwrap();
    assert!(!has_previous(&meeting));

    let handle = Handle::default();
    assert_eq!(f.run_with(&meeting, "naye shabd", &handle), Ok(true));
    assert_eq!(handle.percent(), 100);
    let after = Meeting::load(&folder).unwrap();
    assert!(after.lines.iter().all(|line| line.text.contains("naye")));
    assert!(after.lines.iter().all(|line| line.who == "Asha"));
    assert!(!text(folder.join(LIVE)).contains("Old words"));
    assert!(!routed.exists());
    assert_eq!(text(folder.join("notes.md")), "My own notes");
    assert!(has_previous(&after));

    f.restore(&after).unwrap();
    assert_eq!(text(folder.join(LIVE)), OLD);
    assert_eq!(text(folder.join(READABLE)), OLD_READABLE);
    assert_eq!(text(folder.join(speaker_labels::FILE)), labels);
    assert_eq!(text(routed), "routed");
    f.restore(&after).unwrap();
    assert!(text(folder.join(READABLE)).contains("naye shabd"));
}

#[test]
fn a_run_with_nothing_to_show_changes_nothing() {
    let f = Fixture::new();
    let meeting = f.plain();
    let cancelled = Handle::default();
    cancelled.cancel();
    assert_eq!(
        f.run_with(&meeting, "words", &cancelled),
        Err(Failure::Cancelled)
    );
    assert!(matches!(f.run(&meeting, ""), Err(Failure::Failed(_))));
    let mut peer = meeting.clone();
    peer.device = Some("other".into());
    assert!(f.run(&peer, "words").is_err());
    {
        let _other = exclusive(f.root.path()).unwrap();
        assert!(f.run(&meeting, "words").is_err());
    }
    fs::write(
        meeting.folder.join("manifest.json"),
        r#"{"status":"transcribing"}"#,
    )
    .unwrap();
    assert!(f.run(&meeting, "words").is_err());
    assert_eq!(text(meeting.folder.join(LIVE)), OLD);
    assert_eq!(text(meeting.folder.join(READABLE)), OLD_READABLE);
    assert!(!has_previous(&meeting));
}

#[test]
fn every_part_of_a_resumed_meeting_is_replaced() {
    let f = Fixture::new();
    let (first, second) = (f.part("100-1"), f.part("200-2"));
    let mut session = meeting_parts::Meeting {
        id: "100-1".into(),
        parts: ["100-1", "200-2"]
            .map(|id| Part {
                id: id.into(),
                started_ms: 100,
                duration_ms: 20_000,
            })
            .into(),
        phase: Phase::Ended,
        ..Default::default()
    };
    session.save(f.root.path()).unwrap();
    let view = session
        .prepare_notes(f.root.path(), &f.recordings())
        .unwrap();
    fs::write(view.join("english-summary.json"), "{}").unwrap();
    let shown = "[00:00:00.000] Them (English): A chosen reading\n";
    fs::write(view.join(READABLE), shown).unwrap();
    let meeting = Meeting::load(&view).unwrap();
    assert_eq!(f.run(&meeting, "naye shabd"), Ok(true));
    let joined = text(view.join(READABLE));
    assert!(!joined.contains("Old words") && joined.contains("naye shabd"));
    assert!(!first.join(READABLE).exists());
    assert!(text(second.join(LIVE)).contains("naye shabd"));
    f.restore(&meeting).unwrap();
    assert_eq!(text(first.join(LIVE)), OLD);
    assert_eq!(text(second.join(LIVE)), OLD);
    assert_eq!(text(view.join(READABLE)), shown);
    f.restore(&meeting).unwrap();
    assert_eq!(text(view.join(READABLE)), joined);
}

#[test]
fn a_failed_swap_keeps_both_transcripts() {
    let f = Fixture::new();
    let meeting = f.plain();
    assert_eq!(f.run(&meeting, "naye shabd"), Ok(true));
    let folder = &meeting.folder;
    let (shown, previous) = (text(folder.join(LIVE)), text(folder.join(PREVIOUS)));
    let recordings = f.recordings();
    let target = Target::open(f.root.path(), &recordings, &meeting)
        .ok()
        .unwrap();
    let current = target.read().unwrap();
    let mut broken = current.clone();
    broken.parts[0].live = Some("half".into());
    broken.parts.push(PartFiles {
        id: "100-1/manifest.json".into(),
        live: Some("no folder to put this in".into()),
        ..PartFiles::default()
    });
    assert_eq!(
        target.replace(&current, &broken, "failed"),
        Err("failed".into())
    );
    drop(target);
    assert_eq!(text(folder.join(LIVE)), shown);
    assert_eq!(text(folder.join(PREVIOUS)), previous);
    assert!(!folder.join(SWAPPING).exists());

    fs::rename(folder.join(PREVIOUS), folder.join(SWAPPING)).unwrap();
    assert!(has_previous(&meeting), "a swap that stopped can be undone");
    f.restore(&meeting).unwrap();
    assert_eq!(text(folder.join(LIVE)), OLD);
    assert!(!folder.join(SWAPPING).exists());
}

#[test]
fn automatic_notes_are_not_remade_from_the_new_transcript() {
    let f = Fixture::new();
    let meeting = f.plain();
    let root = f.root.path();
    let summary = meeting.folder.join("english-summary.json");
    let saved = r#"{"title":"Map","verify":["Print the map"]}"#;
    fs::write(&summary, saved).unwrap();
    recording_guard::keep_in(root, &meeting.id).unwrap();
    notes::queue::keep_notes(root, &meeting.folder, &meeting.id).unwrap();
    let enqueue = || {
        let settings = notes::NotesSettings::default();
        let recordings = f.recordings();
        notes::queue::enqueue_request(root, &recordings, &meeting.id, None, &settings, false)
            .unwrap()
    };
    let catch_up = || {
        assert!(matches!(enqueue(), notes::Admission::Existing(_)));
        assert!(!notes::queue::active(root, &meeting.id).unwrap());
        assert_eq!(text(summary.clone()), saved);
    };
    catch_up();
    assert_eq!(f.run(&meeting, "naye shabd"), Ok(true));
    catch_up();
    f.restore(&meeting).unwrap();
    catch_up();
    fs::rename(meeting.folder.join(PREVIOUS), meeting.folder.join(SWAPPING)).unwrap();
    fs::write(meeting.folder.join(LIVE), OLD.repeat(2)).unwrap();
    assert!(matches!(enqueue(), notes::Admission::Skipped));
    f.restore(&meeting).unwrap();
    catch_up();
}

#[test]
fn a_sparse_new_transcript_does_not_hide_the_meeting() {
    let f = Fixture::new();
    let meeting = f.plain();
    let folder = &meeting.folder;
    fs::write(
        folder.join("manifest.json"),
        r#"{"status":"complete","duration_ms":60000}"#,
    )
    .unwrap();
    fs::write(folder.join(LIVE), OLD.repeat(20)).unwrap();
    let hidden = || recording_guard::hidden(f.root.path(), folder, &meeting.id);
    assert!(!hidden());
    assert_eq!(f.run(&meeting, "naye shabd"), Ok(true));
    assert!(!hidden());
}

#[test]
fn a_transcript_too_long_to_read_back_is_refused() {
    let mut saved = Saved {
        joined: Some("words".into()),
        ..Saved::default()
    };
    assert!(snapshot(&saved).is_some());
    saved.joined = Some("a".repeat(live::ROLLING_MAX_BYTES as usize + 1));
    assert!(snapshot(&saved).is_none());
}

#[test]
fn saving_and_cancelling_exclude_each_other() {
    let handle = Handle::default();
    assert!(handle.start_saving());
    handle.cancel();
    assert!(!handle.cancelled() && handle.saving());
    let handle = Handle::default();
    handle.cancel();
    assert!(!handle.start_saving() && !handle.saving());
}

#[test]
fn a_model_that_obeys_the_language_goes_first() {
    let model = |id, languages| SpeechModel {
        id,
        languages,
        path: PathBuf::new(),
    };
    let english = [model("parakeet_v2", &["en"])];
    let names = |models: &[SpeechModel]| -> Vec<_> {
        offered(models).into_iter().map(|l| l.name).collect()
    };
    assert_eq!(names(&english), ["English"]);
    assert!(names(&[]).is_empty());
    let models = [
        model("parakeet_v3", &["en", "es"]),
        model("whisper", &["*"]),
    ];
    assert_eq!(model_for(&models, "en").unwrap().id, "parakeet_v3");
    assert_eq!(model_for(&models, "es").unwrap().id, "whisper");
    assert_eq!(model_for(&models[..1], "es").unwrap().id, "parakeet_v3");
    assert!(model_for(&models, "fil").is_none());
    assert!(names(&models).contains(&"Telugu"));
}
