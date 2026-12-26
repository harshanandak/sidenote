use super::*;
use crate::core::meeting_parts::{Part, Phase};
use sidenote_recorder::{
    Chunk, TranscribeError, Transcriber, Transcript,
    protocol::{self, Response},
};
use std::{
    fs,
    time::{Duration, Instant},
};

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

const SUMMARY: &str = r#"{"title":"Map","verify":["Print the map"]}"#;

fn notes_settings() -> notes::NotesSettings {
    notes::NotesSettings {
        helper: Some(notes::Helper::Claude),
        enabled_at_ms: Some(1),
        ..Default::default()
    }
}

/// A summary whose regeneration failed and is due to run again.
fn due_retry(f: &Fixture, meeting: &Meeting) -> PathBuf {
    let root = f.root.path();
    fs::write(meeting.folder.join("english-summary.json"), SUMMARY).unwrap();
    recording_guard::keep_in(root, &meeting.id).unwrap();
    regenerate(f, meeting).unwrap();
    let path = root.join(format!("local/notes-jobs/{}.json", meeting.id));
    let mut job: serde_json::Value = serde_json::from_str(&text(path.clone())).unwrap();
    assert_eq!(job["replace_summary"], true);
    job["state"] = "backend_error".into();
    job["next_try_ms"] = 1.into();
    job["exit"] = serde_json::Value::Null;
    job["next_try_at"] = 1.into();
    fs::write(&path, job.to_string()).unwrap();
    path
}

fn regenerate(f: &Fixture, meeting: &Meeting) -> io::Result<notes::Admission> {
    let mode = Some(notes::Request::TryAgain);
    let (root, settings) = (f.root.path(), notes_settings());
    notes::queue::enqueue_request(root, &f.recordings(), &meeting.id, mode, &settings, true)
}

/// Leaves the meeting as a stop would after `next` is written and before the swap is finished.
fn stop_midway(f: &Fixture, meeting: &Meeting, words: &str) {
    let recordings = f.recordings();
    let target = Target::open(f.root.path(), &recordings, meeting)
        .ok()
        .unwrap();
    let nowhere = PartFiles {
        id: "100-1/manifest.json".into(),
        live: Some("no folder to put this in".into()),
        ..PartFiles::default()
    };
    let (mut current, mut next) = (target.read().unwrap(), target.read().unwrap());
    next.parts[0].live = Some(words.into());
    next.parts.push(nowhere.clone());
    current.parts.insert(0, nowhere);
    let labels = speaker_labels::lock(f.root.path(), &target.id).unwrap();
    assert!(target.replace(&current, &next, "failed", &labels).is_err());
    drop(target);
    let swapping = meeting.folder.join(SWAPPING);
    let mut saved: Saved = serde_json::from_str(&text(swapping.clone())).unwrap();
    saved.parts.remove(0);
    fs::write(swapping, serde_json::to_vec(&saved).unwrap()).unwrap();
    assert_eq!(text(meeting.folder.join(LIVE)), words);
}

#[test]
fn a_stopped_swap_is_undone_without_losing_the_older_transcript() {
    let f = Fixture::new();
    let meeting = f.plain();
    let folder = &meeting.folder;
    assert_eq!(f.run(&meeting, "naye shabd"), Ok(true));
    let shown = text(folder.join(LIVE));
    stop_midway(&f, &meeting, "half");
    assert!(has_previous(&meeting));
    f.restore(&meeting).unwrap();
    assert_eq!(text(folder.join(LIVE)), shown);
    assert!(!folder.join(SWAPPING).exists());
    f.restore(&meeting).unwrap();
    assert_eq!(text(folder.join(LIVE)), OLD);

    stop_midway(&f, &meeting, "half");
    assert_eq!(f.run(&meeting, "aur shabd"), Ok(true));
    f.restore(&meeting).unwrap();
    assert_eq!(text(folder.join(LIVE)), OLD);
}

#[test]
fn a_notes_retry_waits_for_a_stopped_swap() {
    let f = Fixture::new();
    let meeting = f.plain();
    let root = f.root.path();
    let job = due_retry(&f, &meeting);
    let summary = || text(meeting.folder.join("english-summary.json"));
    let work = || {
        notes::queue::drain_fake_summary(root, &f.recordings(), &notes_settings()).unwrap();
    };
    stop_midway(&f, &meeting, &OLD.repeat(2));
    work();
    assert_eq!(summary(), SUMMARY);
    assert!(regenerate(&f, &meeting).is_err());
    work();
    assert_eq!(summary(), SUMMARY);

    f.restore(&meeting).unwrap();
    assert!(text(job).contains("backend_error"));
    work();
    assert!(summary().contains("Synthetic"), "the retry runs afterwards");
}

#[test]
fn a_failed_swap_keeps_a_waiting_notes_retry() {
    let f = Fixture::new();
    let meeting = f.plain();
    let job = due_retry(&f, &meeting);
    let recordings = f.recordings();
    let target = Target::open(f.root.path(), &recordings, &meeting)
        .ok()
        .unwrap();
    let current = target.read().unwrap();
    let mut broken = current.clone();
    broken.parts.push(PartFiles {
        id: "100-1/manifest.json".into(),
        live: Some("no folder to put this in".into()),
        ..PartFiles::default()
    });
    let labels = speaker_labels::lock(f.root.path(), &target.id).unwrap();
    assert!(
        target
            .replace(&current, &broken, "failed", &labels)
            .is_err()
    );
    drop(target);
    let after: serde_json::Value = serde_json::from_str(&text(job.clone())).unwrap();
    assert_eq!(after["state"], "backend_error");
    assert_eq!(after["next_try_ms"], 1);
    assert_eq!(after["replace_summary"], true);
    let revision = super::super::recording_source::revision::input(&meeting.folder).unwrap();
    assert_eq!(after["input_revision"], revision);

    assert_eq!(f.run(&meeting, "naye shabd"), Ok(true));
    assert!(text(job).contains("\"done\""), "a new transcript ends it");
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
    assert!(!after.lines.is_empty());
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
fn interrupted_audio_can_be_transcribed_without_changing_the_wav() {
    let f = Fixture::new();
    let meeting = f.plain();
    let wav = meeting.folder.join("system.wav");
    let original = fs::read(&wav).unwrap();
    fs::write(meeting.folder.join("manifest.json"), r#"{"status":"interrupted","duration_ms":1242079,"system":{"samples":320000,"sample_rate":16000}}"#).unwrap();
    let meeting = Meeting::load_pending(&meeting.folder).unwrap();
    assert_eq!(meeting.minutes, Some(0));
    assert_eq!(f.run(&meeting, "saved words"), Ok(true));
    assert!(text(meeting.folder.join(LIVE)).contains("saved words"));
    assert_eq!(fs::read(wav).unwrap(), original);
    assert_eq!(manifest_of(&meeting.folder)["status"], "interrupted");
    assert_eq!(
        Meeting::load_pending(&meeting.folder).unwrap().minutes,
        Some(0)
    );
}

#[test]
fn interrupted_notes_need_a_saved_transcript_and_a_request() {
    use crate::core::{export, recording_source::CompletedMeeting};
    for joined in [false, true] {
        let f = Fixture::new();
        let root = f.root.path();
        let id = "100-1";
        let part = f.part(id);
        fs::write(part.join("manifest.json"), r#"{"status":"interrupted","duration_ms":1242079,"system":{"samples":320000,"sample_rate":16000}}"#).unwrap();
        assert!(CompletedMeeting::capture(&f.recordings(), id).is_err());
        let folder = if joined {
            let mut meeting = meeting_parts::Meeting::begin(root, id, 100).unwrap();
            let (listed, errors) =
                crate::core::scan_catalog(root, &f.recordings(), &root.join("peers"));
            assert!(errors.is_empty(), "{errors:?}");
            assert!(listed.iter().any(|m| m.id == id && m.interrupted));
            let prepared = meeting
                .prepare_notes_leaving_out(root, &f.recordings(), true)
                .unwrap();
            assert!(prepared.left_out.is_empty());
            assert_eq!(manifest_of(&prepared.folder)["duration_ms"], 20_000);
            prepared.folder
        } else {
            part.clone()
        };
        let settings = notes_settings();
        let source = folder.parent().unwrap();
        notes::queue::enqueue_in(root, source, id, None, &settings).unwrap();
        assert!(!notes::queue::job_path(root, id).exists());
        notes::queue::enqueue_request(
            root,
            source,
            id,
            Some(notes::Request::TryAgain),
            &settings,
            false,
        )
        .unwrap();
        notes::queue::drain_fake_summary(root, &f.recordings(), &settings).unwrap();
        let shown = Meeting::load(&folder).unwrap();
        assert!(shown.summary_raw.contains("Synthetic"));
        assert!(!shown.summary_raw.contains(export::INTERRUPTED));
        assert!(export::notes_markdown(&shown).contains(export::INTERRUPTED));
        assert!(export::export_markdown(&shown).contains(export::INTERRUPTED));
        assert_eq!(manifest_of(&folder)["status"], "interrupted");
        assert_eq!(manifest_of(&part)["status"], "interrupted");
    }
}

/// A meeting of one interrupted part that was saved with `words`, or without a transcript.
fn interrupted_session(f: &Fixture, words: Option<&str>) -> (PathBuf, Meeting) {
    let part = f.part("100-1");
    fs::write(
        part.join("manifest.json"),
        r#"{"status":"interrupted","duration_ms":20000}"#,
    )
    .unwrap();
    put_text(&part.join(LIVE), words).unwrap();
    let mut session = meeting_parts::Meeting {
        id: "100-1".into(),
        parts: vec![Part {
            id: "100-1".into(),
            started_ms: 100,
            duration_ms: 20_000,
        }],
        phase: Phase::Ended,
        ..Default::default()
    };
    session.save(f.root.path()).unwrap();
    session
        .prepare_retranscribed(f.root.path(), &f.recordings())
        .unwrap();
    let view = meeting_parts::inputs(f.root.path()).join("100-1");
    (part, Meeting::load_pending(&view).unwrap())
}

#[test]
fn an_interrupted_meeting_gets_its_empty_transcript_back() {
    for words in [Some(""), None] {
        let f = Fixture::new();
        let (part, meeting) = interrupted_session(&f, words);
        let live = || read_text(&part.join(LIVE)).unwrap();
        assert_eq!(f.run(&meeting, "naye shabd"), Ok(true));
        let shown = live();
        assert!(shown.as_ref().unwrap().contains("naye shabd"));
        assert_eq!(manifest_of(&meeting.folder)["status"], "interrupted");
        f.restore(&meeting).unwrap();
        assert_eq!(live().as_deref(), words);
        assert_eq!(text(meeting.folder.join(LIVE)), "");
        assert_eq!(manifest_of(&meeting.folder)["status"], "interrupted");
        assert!(!swap_pending(&meeting.folder));
        f.restore(&meeting).unwrap();
        assert_eq!(live(), shown);
    }
}

#[test]
fn a_failed_save_over_an_empty_interrupted_transcript_is_undone() {
    for words in [Some(""), None] {
        let f = Fixture::new();
        let (part, meeting) = interrupted_session(&f, words);
        let recordings = f.recordings();
        let target = Target::open(f.root.path(), &recordings, &meeting)
            .ok()
            .unwrap();
        let current = target.read().unwrap();
        let mut broken = current.clone();
        broken.parts[0].live = Some(OLD.into());
        broken.parts.push(PartFiles {
            id: "100-1/manifest.json".into(),
            live: Some("no folder to put this in".into()),
            ..PartFiles::default()
        });
        let labels = speaker_labels::lock(f.root.path(), &target.id).unwrap();
        assert_eq!(
            target.replace(&current, &broken, "failed", &labels),
            Err("failed".into())
        );
        drop(target);
        assert_eq!(read_text(&part.join(LIVE)).unwrap().as_deref(), words);
        assert!(!swap_pending(&meeting.folder));
        assert_eq!(f.run(&meeting, "naye shabd"), Ok(true));
        assert!(text(part.join(LIVE)).contains("naye shabd"));
    }
}

#[test]
fn missing_words_or_audio_and_unfinished_statuses_create_no_job() {
    use crate::core::export;
    let f = Fixture::new();
    let meeting = f.plain();
    let folder = &meeting.folder;
    assert!(!export::export_markdown(&meeting).contains(export::INTERRUPTED));
    let job = notes::queue::job_path(f.root.path(), &meeting.id);
    for status in ["recording", "starting", "transcribing", "failed"] {
        fs::write(
            folder.join("manifest.json"),
            serde_json::json!({"status":status}).to_string(),
        )
        .unwrap();
        assert!(regenerate(&f, &meeting).is_err());
        assert!(!job.exists());
    }
    fs::write(folder.join("manifest.json"), r#"{"status":"interrupted"}"#).unwrap();
    fs::write(folder.join(LIVE), r#"{"text":"   "}"#).unwrap();
    assert_eq!(
        regenerate(&f, &meeting).unwrap_err().to_string(),
        notes::queue::MISSING_TEXT
    );
    assert!(!job.exists());
    fs::remove_file(folder.join("system.wav")).unwrap();
    fs::remove_file(folder.join(LIVE)).unwrap();
    assert_eq!(
        regenerate(&f, &meeting).unwrap_err().to_string(),
        notes::queue::MISSING_AUDIO
    );
    assert!(!job.exists());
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
fn a_part_that_loses_its_words_keeps_the_old_ones() {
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
    let meeting = Meeting::load(&view).unwrap();
    let parts = std::cell::Cell::new(0);
    let made = run_in(
        f.root.path(),
        &f.recordings(),
        &meeting,
        "hi",
        &Handle::default(),
        &|| {
            parts.set(parts.get() + 1);
            let words = if parts.get() == 1 { "naye shabd" } else { "" };
            Box::new(move || Ok(Box::new(Speaks(words))))
        },
    );
    assert_eq!(made, Ok(false), "the user is told some audio was missed");
    assert!(text(first.join(LIVE)).contains("naye shabd"));
    assert_eq!(text(second.join(LIVE)), OLD);
    let joined = text(view.join(READABLE));
    assert!(joined.contains("naye shabd") && joined.contains("Old words"));
}

#[test]
fn a_copy_too_long_once_the_parts_are_joined_undoes_the_swap() {
    const WORDS: &str = "naye shabd jo purane shabdon se kahin zyada lambe hain";
    let f = Fixture::new();
    let parts = [f.part("100-1"), f.part("200-2")];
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
    let meeting = Meeting::load(&view).unwrap();
    let joined = text(view.join(READABLE));
    assert_eq!(f.run(&meeting, WORDS), Ok(true));
    let recordings = f.recordings();
    let target = Target::open(f.root.path(), &recordings, &meeting)
        .ok()
        .unwrap();
    let long = snapshot(&target.read().unwrap()).unwrap().len() as u64;
    drop(target);
    f.restore(&meeting).unwrap();

    TEST_MAX.set(long - 1);
    assert_eq!(f.run(&meeting, WORDS), Err(TOO_LONG.into()));
    assert!(parts.iter().all(|part| text(part.join(LIVE)) == OLD));
    assert_eq!(text(view.join(READABLE)), joined);
    assert!(!swap_pending(&view));

    TEST_MAX.set(long);
    assert_eq!(f.run(&meeting, WORDS), Ok(true));
    f.restore(&meeting).unwrap();
    assert_eq!(text(view.join(READABLE)), joined);
}

/// A process being started holds copies of every open file until it execs.
#[cfg(unix)]
#[test]
fn a_finished_run_frees_the_lock_while_a_process_is_starting() {
    use std::{
        io::{Read, Write},
        os::unix::{net::UnixStream, process::CommandExt},
        process::Command,
    };
    let root = tempfile::tempdir().unwrap();
    let run = exclusive(root.path()).ok().unwrap();
    let (mut forked, child_forked) = UnixStream::pair().unwrap();
    let (mut finish, child_finish) = UnixStream::pair().unwrap();
    let starting = std::thread::spawn(move || {
        let mut command = Command::new("true");
        // SAFETY: the closure only reads and writes sockets opened before the fork.
        unsafe {
            command.pre_exec(move || {
                (&child_forked).write_all(&[1])?;
                (&child_finish).read_exact(&mut [0])
            });
        }
        command.status().unwrap()
    });
    forked.read_exact(&mut [0]).unwrap();
    let held = exclusive(root.path()).is_err();
    drop(run);
    let next = exclusive(root.path()).map(drop);
    finish.write_all(&[1]).unwrap();
    assert!(starting.join().unwrap().success());
    assert!(held);
    assert_eq!(next, Ok(()));
}

/// A speech worker that answers with `replies` and nothing more. `up` appears once it has.
struct StuckWorker {
    folder: tempfile::TempDir,
    exe: PathBuf,
}

impl StuckWorker {
    fn new(replies: &[Response]) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let mut sent = Vec::new();
        for reply in replies {
            protocol::write_frame(&mut sent, reply, &[]).unwrap();
        }
        fs::write(folder.path().join("replies"), sent).unwrap();
        fs::write(folder.path().join("model.gguf"), []).unwrap();
        let exe = Self::script(folder.path());
        Self { folder, exe }
    }

    /// `exec` keeps the shell's process id, which `up` holds. Another shell writes the script:
    /// a process some other test is starting would hold a copy of a file opened here, and a
    /// file open for writing can't be run.
    #[cfg(unix)]
    fn script(folder: &Path) -> PathBuf {
        let exe = folder.join("worker");
        let lines = [
            "#!/bin/sh",
            "cd \"${0%/*}\"",
            "cat replies",
            "echo $$ > pid",
            "mv pid up",
            "exec sleep 600",
        ];
        let written = std::process::Command::new("/bin/sh")
            .args(["-c", "printf %s \"$1\" > \"$2\" && chmod 700 \"$2\"", "sh"])
            .arg(lines.join("\n"))
            .arg(&exe)
            .status()
            .unwrap();
        assert!(written.success());
        exe
    }

    /// The batch file keeps `up` open for as long as it runs.
    #[cfg(windows)]
    fn script(folder: &Path) -> PathBuf {
        let exe = folder.join("worker.cmd");
        let lines = [
            "@echo off",
            "cd /d \"%~dp0\"",
            "type replies",
            "call :wait 3>up",
            ":wait",
            "set /p line=",
            "goto wait",
        ];
        fs::write(&exe, lines.join("\r\n")).unwrap();
        exe
    }

    fn wait_until_up(&self) {
        let started = Instant::now();
        while !self.folder.path().join("up").exists() {
            assert!(started.elapsed() < Duration::from_secs(25), "no worker");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[cfg(unix)]
    fn running(&self) -> bool {
        let pid = text(self.folder.path().join("up"));
        // SAFETY: signal 0 only asks whether the process exists.
        unsafe { libc::kill(pid.trim().parse().unwrap(), 0) == 0 }
    }

    /// Windows does not delete a file that a process has open.
    #[cfg(windows)]
    fn running(&self) -> bool {
        fs::remove_file(self.folder.path().join("up")).is_err()
    }
}

/// Without the cancel, the shortest of these waits is 60 s.
#[test]
fn cancel_ends_a_wait_for_the_speech_worker_and_the_worker() {
    let ready = || Response::Ready {
        version: protocol::PROTOCOL_VERSION,
        backends: vec!["cpu".into()],
    };
    let loaded = Response::Loaded {
        kind: protocol::ModelKind::Whisper,
        backend: "cpu".into(),
    };
    for (replies, waiting_for) in [
        (vec![ready()], "the model to load"),
        (vec![ready(), loaded], "a chunk's words"),
    ] {
        let f = Fixture::new();
        let meeting = f.plain();
        let worker = StuckWorker::new(&replies);
        let model = worker.folder.path().join("model.gguf");
        let handle = Handle::default();
        let factory = || {
            let (exe, model, cancel) = (worker.exe.clone(), model.clone(), handle.cancel.clone());
            recorder::saved_audio_transcriber(exe, model, "whisper", cancel)
        };
        let (result, took, running) = std::thread::scope(|scope| {
            let run = scope.spawn(|| {
                let (state, recordings) = (f.root.path(), f.recordings());
                let result = run_in(state, &recordings, &meeting, "hi", &handle, &factory);
                (result, worker.running())
            });
            worker.wait_until_up();
            assert!(worker.running());
            let pressed = Instant::now();
            handle.cancel();
            let (result, running) = run.join().unwrap();
            (result, pressed.elapsed(), running)
        });
        assert_eq!(result, Err(Failure::Cancelled), "{waiting_for}");
        assert!(took < Duration::from_secs(20), "{waiting_for}: {took:?}");
        assert!(!running, "{waiting_for}: the worker outlived the run");
        assert_eq!(text(meeting.folder.join(LIVE)), OLD);
        assert_eq!(text(meeting.folder.join(READABLE)), OLD_READABLE);
        assert!(!has_previous(&meeting));
        assert_eq!(f.run(&meeting, "naye shabd"), Ok(true), "the lock is free");
    }
}

/// A meeting the router takes, with routing on for `languages`.
fn routable(f: &Fixture, languages: &[&str], mode: &str) -> Meeting {
    let (root, meeting) = (f.root.path(), f.plain());
    let mut config = crate::core::Config::default();
    config.features.indic_engine = true;
    config.labs.after_stop_language_routing = false;
    config.pipeline.profile = "experimental".into();
    config.pipeline.language_mode = mode.into();
    store_io::write(&root.join("config.json"), &config).unwrap();
    let languages: Vec<_> = languages.iter().map(|l| (*l).to_owned()).collect();
    model_catalog::save_meeting_languages(root, &languages).unwrap();
    recording_guard::keep_in(root, &meeting.id).unwrap();
    meeting
}

/// How many meetings the router started a worker for.
fn drain_router(f: &Fixture) -> usize {
    let mut started = 0;
    meeting_router::jobs::drain_fake_route(f.root.path(), &f.recordings(), |_, _| {
        started += 1;
        Ok(std::process::Command::new("false"))
    })
    .unwrap();
    started
}

#[test]
fn routing_asked_for_before_a_restore_leaves_the_restored_reading() {
    use meeting_router::jobs;
    let f = Fixture::new();
    let meeting = routable(&f, &["en"], "auto");
    let (root, id) = (f.root.path(), meeting.id.as_str());
    let routed = jobs::destination(root, id);
    fs::create_dir_all(routed.parent().unwrap()).unwrap();
    fs::write(&routed, "routed").unwrap();
    assert_eq!(f.run(&meeting, "naye shabd"), Ok(true));
    jobs::enqueue_in(root, &f.recordings(), id).unwrap();
    assert!(jobs::waiting(root, id));
    f.restore(&meeting).unwrap();
    drain_router(&f);
    assert_eq!(text(routed.clone()), "routed");

    jobs::enqueue_automatic_in(root, &f.recordings(), id).unwrap();
    drain_router(&f);
    assert_eq!(text(routed), "routed", "finding the files again");

    f.restore(&meeting).unwrap();
    assert!(jobs::waiting(root, id), "the new transcript still waits");
}

#[test]
fn a_new_transcript_is_routed_after_the_old_one_was_tracked() {
    use meeting_router::jobs;
    for original in [false, true] {
        let f = Fixture::new();
        let meeting = routable(&f, &["hi"], "forced:hi");
        let (root, id) = (f.root.path(), meeting.id.as_str());
        if original {
            let path = meeting.folder.join(ORIGINAL);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, OLD).unwrap();
        }
        let sweep = || notes::source::sweep_meeting(root, &f.recordings(), id).unwrap();
        sweep();
        let tracked = text(notes::source::path(root, id));
        assert_eq!(f.run(&meeting, "naye shabd"), Ok(true));
        sweep();
        sweep();
        jobs::enqueue_in(root, &f.recordings(), id).unwrap();
        assert_eq!(drain_router(&f), 1, "original: {original}");
        f.restore(&meeting).unwrap();
        assert_eq!(text(notes::source::path(root, id)), tracked);
    }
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
    let labels = speaker_labels::lock(f.root.path(), &target.id).unwrap();
    assert_eq!(
        target.replace(&current, &broken, "failed", &labels),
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
    notes::queue::put_back(root, &meeting.folder, &meeting.id, None, true).unwrap();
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
fn an_empty_list_of_languages_has_a_reason() {
    assert_eq!(languages_of(&[], false), Err(NoLanguages::NoModel));
    assert_eq!(languages_of(&[], true), Err(NoLanguages::Unknown));
    let model = SpeechModel {
        id: "whisper",
        languages: &["hi"],
        path: PathBuf::new(),
    };
    for unchecked in [false, true] {
        let found = languages_of(std::slice::from_ref(&model), unchecked).unwrap();
        assert_eq!(found.len(), 1, "a model that was found is still offered");
        assert_eq!(found[0].code, "hi");
    }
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

#[test]
fn retranscribe_drops_mismatched_cluster_person_links_and_restore_recovers_them() {
    let f = Fixture::new();
    let meeting = f.plain();
    let folder = meeting.folder.clone();
    let live = concat!(
        r#"{"source":"system","start_ms":2000,"end_ms":3000,"text":"Hello","speaker":"s1"}"#,
        "\n",
        r#"{"source":"system","start_ms":5000,"end_ms":6000,"text":"World","speaker":"s2"}"#,
        "\n",
    );
    let readable = "[00:00:02.000] s1 (English): Hello\n[00:00:05.000] s2 (English): World\n";
    fs::write(folder.join(LIVE), live).unwrap();
    fs::write(folder.join(READABLE), readable).unwrap();
    let schema2 = serde_json::json!({
        "schema": 2,
        "names": { "s1": "Priya", "s2": "Ravi", "Them": "Fallback" },
        "lines": {},
        "words_fingerprint": speaker_labels::Words::of(readable).hex(),
        "diarization_fingerprint": speaker_labels::Diarization::of(readable).hex(),
        "people": {
            "s1": "person-priya",
            "s2": "person-ravi",
            "Them": "person-fallback"
        }
    });
    let saved_labels = serde_json::to_string_pretty(&schema2).unwrap();
    fs::write(folder.join(speaker_labels::FILE), &saved_labels).unwrap();

    assert_eq!(f.run(&meeting, "naye shabd"), Ok(true));
    let after_labels = read_text(&folder.join(speaker_labels::FILE))
        .unwrap()
        .unwrap_or_default();
    assert!(!after_labels.contains("person-priya"));
    assert!(!after_labels.contains("person-ravi"));
    assert!(!after_labels.contains("person-fallback"));
    assert_eq!(
        speaker_labels::person_id(&folder, None, Some("s1"), "Them"),
        None
    );
    let after = Meeting::load(&folder).unwrap();
    assert!(after.lines.iter().all(|line| line.who == "Them"));

    f.restore(&after).unwrap();
    assert_eq!(text(folder.join(speaker_labels::FILE)), saved_labels);
    assert_eq!(text(folder.join(READABLE)), readable);
    assert_eq!(
        speaker_labels::person_id(&folder, None, Some("s1"), "Them").as_deref(),
        Some("person-priya")
    );
    let restored = Meeting::load(&folder).unwrap();
    let who: Vec<_> = restored.lines.iter().map(|l| l.who.as_str()).collect();
    assert_eq!(who, ["Priya", "Ravi"]);
}

#[test]
fn retranscribe_keeps_matching_undiarized_person_id_and_drops_line_links() {
    let f = Fixture::new();
    let meeting = f.plain();
    let folder = meeting.folder.clone();
    let schema2 = serde_json::json!({
        "schema": 2,
        "names": { "Them": "Asha" },
        "lines": { "0": { "Them": "Ravi" } },
        "people": { "Them": "person-asha" },
        "line_people": { "0": { "Them": "person-ravi" } }
    });
    let saved_labels = serde_json::to_string_pretty(&schema2).unwrap();
    fs::write(folder.join(speaker_labels::FILE), &saved_labels).unwrap();

    assert_eq!(f.run(&meeting, "naye shabd"), Ok(true));
    assert_eq!(
        speaker_labels::person_id(&folder, None, None, "Them").as_deref(),
        Some("person-asha")
    );
    let after_labels = read_text(&folder.join(speaker_labels::FILE))
        .unwrap()
        .unwrap_or_default();
    assert!(!after_labels.contains("person-ravi"));
    let after = Meeting::load(&folder).unwrap();
    assert!(after.lines.iter().all(|line| line.who == "Asha"));

    f.restore(&after).unwrap();
    assert_eq!(text(folder.join(speaker_labels::FILE)), saved_labels);
}

#[test]
fn retranscribe_aborts_on_future_speaker_labels_schema_without_clearing_file() {
    let f = Fixture::new();
    let meeting = f.plain();
    let folder = meeting.folder.clone();
    let future = r#"{"schema":99,"names":[]}"#;
    fs::write(folder.join(speaker_labels::FILE), future).unwrap();
    let err = f.run(&meeting, "naye shabd").unwrap_err();
    assert!(matches!(err, Failure::Failed(ref m) if m.contains("Update Sidenote")));
    assert_eq!(text(folder.join(speaker_labels::FILE)), future);
    assert_eq!(text(folder.join(READABLE)), OLD_READABLE);

    let corrupt = "{not-json";
    fs::write(folder.join(speaker_labels::FILE), corrupt).unwrap();
    assert!(f.run(&meeting, "naye shabd").is_err());
    assert_eq!(text(folder.join(speaker_labels::FILE)), corrupt);
    assert_eq!(text(folder.join(READABLE)), OLD_READABLE);
}

type Spoken = (u64, u64, &'static str, Option<usize>);

/// Three remote turns and one of the user's: two voices, then a turn no voice was found for.
const SPOKEN: [Spoken; 4] = [
    (0, 900, "Hello", Some(0)),
    (2_000, 2_900, "World", Some(1)),
    (3_500, 4_000, "mine", None),
    (5_000, 5_900, "Bye", None),
];
/// The first voice also says what the second one did, so "s1" starts where it did before.
const OTHER_VOICES: [Spoken; 3] = [
    (0, 900, "new one", Some(0)),
    (2_000, 2_900, "new two", Some(0)),
    (8_000, 8_900, "new three", Some(1)),
];
const NO_VOICES: [Spoken; 2] = [(0, 900, "new one", None), (8_000, 8_900, "new two", None)];
const GIVEN: [&str; 3] = ["Priya", "Ravi", "Asha"];

fn made(spoken: &[Spoken]) -> NumberedTranscript {
    let entries = spoken.iter().map(|(start_ms, end_ms, text, _)| {
        let source = if *text == "mine" {
            sidenote_recorder::Source::Microphone
        } else {
            sidenote_recorder::Source::System
        };
        TranscriptEntry {
            source,
            start_ms: *start_ms,
            end_ms: *end_ms,
            text: (*text).into(),
        }
    });
    let voices: Vec<_> = spoken.iter().map(|spoken| spoken.3).collect();
    sidenote_recorder::folder::number_transcript(entries, &voices)
}

fn lines_of(made: &NumberedTranscript) -> String {
    let line = |row| serde_json::to_string(row).unwrap() + "\n";
    made.rows.iter().map(line).collect()
}

fn manifest_of(folder: &Path) -> Value {
    serde_json::from_str(&text(folder.join("manifest.json"))).unwrap()
}

/// [`SPOKEN`] as the recorder saves it, with a name on every remote voice.
fn numbered(f: &Fixture) -> Meeting {
    let folder = f.plain().folder;
    let saved = made(&SPOKEN);
    let manifest = serde_json::json!({"status": "complete", "duration_ms": 20_000,
        "app": "Synthetic", "speakers": saved.speakers});
    fs::write(folder.join("manifest.json"), manifest.to_string()).unwrap();
    let live = lines_of(&saved);
    let readable = notes::render_joined_transcript(&live);
    let labels = serde_json::json!({
        "schema": 2,
        "names": {"s1": "Priya", "Speaker 2": "Ravi", "Them": "Asha"},
        "lines": {},
        "words_fingerprint": speaker_labels::Words::of(&readable).hex(),
        "diarization_fingerprint": speaker_labels::Diarization::of(&readable).hex(),
        "people": {"s1": "person-priya"},
    });
    fs::write(folder.join(LIVE), live).unwrap();
    fs::write(folder.join(READABLE), readable).unwrap();
    fs::write(folder.join(speaker_labels::FILE), labels.to_string()).unwrap();
    let meeting = Meeting::load(&folder).unwrap();
    assert_eq!(who(&folder), ["Priya", "Ravi", "You", "Asha"]);
    meeting
}

fn who(folder: &Path) -> Vec<String> {
    let meeting = Meeting::load(folder).unwrap();
    meeting.lines.iter().map(|line| line.who.clone()).collect()
}

/// As a run whose speaker pass answered `spoken` would.
fn rerun_as(f: &Fixture, meeting: &Meeting, spoken: &[Spoken]) -> Result<(), Failure> {
    let recordings = f.recordings();
    let target = Target::open(f.root.path(), &recordings, meeting)?;
    let current = target.read().unwrap();
    let parts = vec![remade(&target, &current.parts[0], made(spoken)).unwrap()];
    let next = Saved {
        labels: next_labels(&target, &current, &parts)?,
        parts,
        ..Saved::default()
    };
    let labels = speaker_labels::lock(f.root.path(), &target.id).unwrap();
    target.replace(&current, &next, SAVE_FAILED, &labels)
}

/// Everything a swap changes for the reader.
fn shown_files(folder: &Path) -> (Value, [Option<String>; 3]) {
    let files = [LIVE, READABLE, speaker_labels::FILE];
    let files = files.map(|name| read_text(&folder.join(name)).unwrap());
    (manifest_of(folder), files)
}

#[test]
fn a_transcript_without_voice_numbers_removes_their_table_until_a_restore() {
    let f = Fixture::new();
    let meeting = numbered(&f);
    let folder = &meeting.folder;
    let old = shown_files(folder);
    assert_eq!(f.run(&meeting, "naye shabd"), Ok(true));
    let new = shown_files(folder);
    assert_eq!(
        new.0,
        serde_json::json!({"status": "complete", "duration_ms": 20_000, "app": "Synthetic"})
    );
    assert!(!text(folder.join(LIVE)).contains("speaker"));
    assert_eq!(new.1[2], None);
    assert!(who(folder).iter().all(|who| who == "Them"));
    for _ in 0..2 {
        f.restore(&meeting).unwrap();
        assert_eq!(shown_files(folder), old);
        assert_eq!(who(folder), ["Priya", "Ravi", "You", "Asha"]);
        f.restore(&meeting).unwrap();
        assert_eq!(shown_files(folder), new);
    }
}

#[test]
fn a_name_stays_only_on_a_voice_that_kept_all_its_lines() {
    let f = Fixture::new();
    let meeting = numbered(&f);
    let folder = &meeting.folder;
    let old = shown_files(folder);
    let mut reworded = SPOKEN;
    reworded[0].2 = "Namaste";
    reworded[1].2 = "Duniya";
    rerun_as(&f, &meeting, &reworded).unwrap();
    assert_eq!(who(folder), ["Priya", "Ravi", "You", "Asha"]);
    let person = || speaker_labels::person_id(folder, None, Some("s1"), "Speaker 1");
    assert_eq!(person().as_deref(), Some("person-priya"));
    f.restore(&meeting).unwrap();
    assert_eq!(shown_files(folder), old);

    rerun_as(&f, &meeting, &OTHER_VOICES).unwrap();
    assert_eq!(who(folder), ["Speaker 1", "Speaker 2"]);
    assert_eq!(person(), None);
    f.restore(&meeting).unwrap();
    assert_eq!(shown_files(folder), old);
    assert_eq!(person().as_deref(), Some("person-priya"));
}

#[test]
fn restoring_a_transcript_from_before_the_numbers_removes_their_table() {
    let f = Fixture::new();
    let meeting = f.plain();
    let folder = &meeting.folder;
    let labels = r#"{"schema":1,"names":{"Them":"Asha"}}"#;
    fs::write(folder.join(speaker_labels::FILE), labels).unwrap();
    let old = shown_files(folder);
    rerun_as(&f, &meeting, &SPOKEN).unwrap();
    assert_eq!(who(folder), ["Speaker 1", "Speaker 2", "You", "Them"]);
    f.restore(&meeting).unwrap();
    assert_eq!(shown_files(folder), old);
}

/// An older Sidenote kept the table in the manifest and did not say so in its copy.
#[test]
fn a_copy_from_an_older_sidenote_leaves_the_table_alone() {
    let f = Fixture::new();
    let meeting = numbered(&f);
    let folder = &meeting.folder;
    let old = shown_files(folder);
    rerun_as(&f, &meeting, &NO_VOICES).unwrap();
    let mut copy: Value = serde_json::from_str(&text(folder.join(PREVIOUS))).unwrap();
    let part = copy["parts"][0].as_object_mut().unwrap();
    assert!(part.remove("speakers").is_some());
    fs::write(folder.join(PREVIOUS), copy.to_string()).unwrap();
    fs::write(folder.join("manifest.json"), old.0.to_string()).unwrap();
    f.restore(&meeting).unwrap();
    assert_eq!(shown_files(folder), old);
    assert_eq!(who(folder), ["Priya", "Ravi", "You", "Asha"]);
}

#[test]
fn a_table_from_somewhere_else_is_never_changed() {
    for from in ["call_app", "calendar", "user"] {
        let f = Fixture::new();
        let meeting = f.plain();
        let folder = &meeting.folder;
        let manifest = serde_json::json!({"status": "complete", "duration_ms": 20_000,
        "speakers": [
            {"id": "s1", "name": "Mira", "from": from},
            {"id": "s2", "name": "Speaker 2", "from": "diarization"},
        ]})
        .to_string();
        fs::write(folder.join("manifest.json"), &manifest).unwrap();
        let live = lines_of(&made(&SPOKEN));
        fs::write(folder.join(LIVE), &live).unwrap();
        rerun_as(&f, &meeting, &OTHER_VOICES).unwrap();
        assert!(!text(folder.join(LIVE)).contains("speaker"), "{from}");
        assert_eq!(text(folder.join("manifest.json")), manifest);
        f.restore(&meeting).unwrap();
        assert_eq!(text(folder.join(LIVE)), live);
        assert_eq!(text(folder.join("manifest.json")), manifest);
    }
}

#[test]
fn a_meeting_without_voice_numbers_keeps_its_manifest_and_kind_of_copy() {
    let f = Fixture::new();
    let meeting = f.plain();
    let folder = &meeting.folder;
    let manifest = "{ \"status\":\"complete\",\n\"duration_ms\":20000 }";
    fs::write(folder.join("manifest.json"), manifest).unwrap();
    let labels = r#"{"schema":1,"names":{"Them":"Asha"}}"#;
    fs::write(folder.join(speaker_labels::FILE), labels).unwrap();
    let unchanged = || {
        assert_eq!(text(folder.join("manifest.json")), manifest);
        assert!(!text(folder.join(PREVIOUS)).contains("speakers"));
        assert!(who(folder).iter().all(|who| who == "Asha"));
    };
    assert_eq!(f.run(&meeting, "naye shabd"), Ok(true));
    unchanged();
    f.restore(&meeting).unwrap();
    unchanged();
    assert_eq!(text(folder.join(LIVE)), OLD);
    assert_eq!(text(folder.join(READABLE)), OLD_READABLE);
    assert_eq!(text(folder.join(speaker_labels::FILE)), labels);
}

/// Runs `change` again and again, stopped one write later each time, until it finishes.
fn stop_at_every_write(
    start: impl Fn(&Fixture) -> Meeting,
    change: impl Fn(&Fixture, &Meeting) -> Result<(), Failure>,
) {
    for writes in 0.. {
        let f = Fixture::new();
        let meeting = start(&f);
        let folder = &meeting.folder;
        let old = shown_files(folder);
        TEST_WRITES.set(writes);
        let result = change(&f, &meeting);
        TEST_WRITES.set(usize::MAX);
        if result.is_ok() {
            assert!(writes > 8, "only {writes} writes");
            assert_ne!(shown_files(folder), old);
            assert!(!swap_pending(folder));
            return;
        }
        for line in Meeting::load(folder).unwrap().lines.iter() {
            assert!(
                !line.text.starts_with("new") || !GIVEN.contains(&line.who.as_str()),
                "stopped at write {writes}: {} said {}",
                line.who,
                line.text
            );
        }
        if swap_pending(folder) {
            f.restore(&meeting).unwrap();
        }
        assert!(!swap_pending(folder));
        assert_eq!(shown_files(folder), old, "stopped at write {writes}");
    }
}

#[test]
fn a_stop_at_any_write_leaves_one_complete_version() {
    for spoken in [&OTHER_VOICES[..], &NO_VOICES[..]] {
        stop_at_every_write(numbered, |f, meeting| rerun_as(f, meeting, spoken));
        let replaced = |f: &Fixture| {
            let meeting = numbered(f);
            rerun_as(f, &meeting, spoken).unwrap();
            meeting
        };
        stop_at_every_write(replaced, |f, meeting| f.restore(meeting));
    }
}

#[test]
fn a_part_with_voice_numbers_loses_and_regains_its_own_table() {
    let f = Fixture::new();
    let parts = [f.part("100-1"), f.part("200-2")];
    let saved = made(&SPOKEN);
    let manifest = serde_json::json!({"status": "complete", "duration_ms": 20_000,
        "speakers": saved.speakers});
    fs::write(parts[1].join("manifest.json"), manifest.to_string()).unwrap();
    fs::write(parts[1].join(LIVE), lines_of(&saved)).unwrap();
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
    let meeting = Meeting::load(&view).unwrap();
    let first = text(parts[0].join("manifest.json"));
    assert_eq!(f.run(&meeting, "naye shabd"), Ok(true));
    assert!(manifest_of(&parts[1]).get("speakers").is_none());
    f.restore(&meeting).unwrap();
    assert_eq!(manifest_of(&parts[1]), manifest);
    assert_eq!(text(parts[1].join(LIVE)), lines_of(&saved));
    assert_eq!(text(parts[0].join("manifest.json")), first);
}

#[test]
fn restoring_a_snapshot_without_warnings_preserves_the_manifest_warning() {
    let f = Fixture::new();
    let meeting = f.plain();
    let folder = &meeting.folder;
    assert_eq!(f.run(&meeting, "new words"), Ok(true));
    let mut copy: Value = serde_json::from_str(&text(folder.join(PREVIOUS))).unwrap();
    let part = copy["parts"][0].as_object_mut().unwrap();
    assert_eq!(part.remove("warnings"), Some(serde_json::json!([])));
    fs::write(folder.join(PREVIOUS), copy.to_string()).unwrap();
    let mut manifest = read_manifest(folder).unwrap();
    manifest[WARNINGS] = serde_json::json!(["Skipped damaged track system.wav."]);
    fs::write(folder.join("manifest.json"), manifest.to_string()).unwrap();
    f.restore(&meeting).unwrap();
    assert_eq!(read_manifest(folder).unwrap()[WARNINGS], manifest[WARNINGS]);
}

#[test]
fn replacement_saves_its_own_warnings_and_restore_brings_them_back() {
    let f = Fixture::new();
    let meeting = f.plain();
    let folder = &meeting.folder;
    let path = folder.join("manifest.json");
    let mut manifest = read_manifest(folder).unwrap();
    manifest["sidenote_damaged_tracks"] = serde_json::json!(["microphone.wav"]);
    fs::write(&path, manifest.to_string()).unwrap();
    assert_eq!(f.run(&meeting, "first words"), Ok(false));
    let mut manifest = read_manifest(folder).unwrap();
    let warnings = serde_json::json!(["Skipped damaged track microphone.wav."]);
    assert_eq!(manifest[WARNINGS], warnings);
    manifest
        .as_object_mut()
        .unwrap()
        .remove("sidenote_damaged_tracks");
    fs::write(path, manifest.to_string()).unwrap();
    assert_eq!(f.run(&meeting, "new words"), Ok(true));
    assert!(read_manifest(folder).unwrap().get(WARNINGS).is_none());
    f.restore(&meeting).unwrap();
    assert_eq!(read_manifest(folder).unwrap()[WARNINGS], warnings);
}

#[test]
fn multi_part_retranscribe_with_labels_succeeds_undoes_and_recovers() {
    let f = Fixture::new();
    let parts = [f.part("100-1"), f.part("200-2")];
    let manifest = serde_json::json!({
        "status": "complete",
        "duration_ms": 20_000
    });
    fs::write(parts[1].join("manifest.json"), manifest.to_string()).unwrap();
    let first_live = text(parts[0].join(LIVE));
    fs::write(parts[1].join(LIVE), &first_live).unwrap();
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
    let label_bytes = r#"{"schema":2,"names":{"Them":"Old"},"lines":{}}"#;
    fs::write(view.join(speaker_labels::FILE), label_bytes).unwrap();
    let meeting = Meeting::load(&view).unwrap();
    let before_view = text(view.join(READABLE));

    let recordings = f.recordings();
    let target = Target::open(f.root.path(), &recordings, &meeting)
        .ok()
        .unwrap();
    let current = target.read().unwrap();
    let mut broken = current.clone();
    broken.parts.push(PartFiles {
        id: "100-1/manifest.json".into(),
        live: Some("unwritable".into()),
        ..PartFiles::default()
    });
    let labels = speaker_labels::lock(f.root.path(), &target.id).unwrap();
    assert_eq!(
        target.replace(&current, &broken, "failed", &labels),
        Err("failed".into())
    );
    drop(labels);
    drop(target);
    assert_eq!(text(parts[0].join(LIVE)), first_live);
    assert_eq!(text(view.join(READABLE)), before_view);
    assert_eq!(text(view.join(speaker_labels::FILE)), label_bytes);
    assert!(!swap_pending(&view));

    assert_eq!(f.run(&meeting, "naye shabd"), Ok(true));
    assert!(text(parts[0].join(LIVE)).contains("naye shabd"));
    let after: Value = serde_json::from_str(&text(view.join(speaker_labels::FILE))).unwrap();
    assert_eq!(after["names"]["Them"], "Old");

    fs::rename(view.join(PREVIOUS), view.join(SWAPPING)).unwrap();
    f.restore(&meeting).unwrap();
    assert!(!swap_pending(&view));
    assert_eq!(text(parts[0].join(LIVE)), first_live);
    assert_eq!(text(view.join(READABLE)), before_view);
    assert_eq!(text(view.join(speaker_labels::FILE)), label_bytes);
}
