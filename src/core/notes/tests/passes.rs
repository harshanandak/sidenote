//! The language-passes word in `english-summary.json`, through enqueue and drain. Not Windows-only.
use super::*;
use crate::core::meeting_router::{
    batches::{self, EnglishBridge, NativeLanguage, NativeLoader, Range, Recognizer},
    jobs::handoff::{self, BatchOutput},
    pieces::{Piece, PieceManifest, TrackManifest},
    ranges::AsrRange,
    revision,
};
use crate::core::{meeting_parts::Meeting, notes::Language};
type Done<T> = crate::core::asr::Result<T>;

struct Reading;
impl Recognizer for Reading {
    fn recognize(&mut self, r: &Range) -> Done<serde_json::Value> {
        Ok(serde_json::json!({"text":r.piece}))
    }
}
impl NativeLoader for Reading {
    fn load(&mut self, _: NativeLanguage, _: &Range) -> Done<Box<dyn Recognizer>> {
        Ok(Box::new(Reading))
    }
}
impl EnglishBridge for Reading {
    fn transcribe(&mut self, r: &Range) -> Done<serde_json::Value> {
        self.recognize(r)
    }
}

fn setup() -> (Temp, PathBuf, NotesSettings) {
    let root = Temp::new();
    let folder = meeting(&root.0, PRIVATE);
    let settings = settings_fixture();
    let mut config = crate::core::Config::default();
    config.notes = Some(settings.clone());
    config.pipeline.profile = "experimental".into();
    config.labs.after_stop_language_routing = true;
    config.features.indic_engine = true;
    config.engine_settings.stages.routing_deadline_seconds = 360;
    let json = serde_json::to_vec(&config).unwrap();
    fs::write(root.0.join("config.json"), json).unwrap();
    set_ended(&folder, chrono::Utc::now().timestamp_millis());
    (root, folder, settings)
}
fn set_ended(folder: &Path, ms: i64) {
    let path = folder.join("manifest.json");
    let mut m: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    m["ended_at_ms"] = ms.into();
    fs::write(path, m.to_string()).unwrap();
}
fn labs_off(root: &Path) {
    let path = root.join("config.json");
    let mut config: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    config["labs"]["after_stop_language_routing"] = false.into();
    fs::write(path, serde_json::to_vec(&config).unwrap()).unwrap();
}
fn dir(root: &Path) -> PathBuf {
    root.join("local/transcripts").join(ID)
}
/// The pending-language record the router leaves behind, so the notes job can see the generation.
fn pending(root: &Path) {
    let queue = root.join("local/router-queue");
    fs::create_dir_all(&queue).unwrap();
    fs::write(
        queue.join(format!("{ID}.json")),
        format!(r#"{{"id":"{ID}","generation":7}}"#),
    )
    .unwrap();
}
/// Builds a released revision through the real hand-off. `corrupt` damages the range receipt, so
/// assembly fills the range from the captured baseline and records no typed reason.
pub(super) fn release(root: &Path, folder: &Path, language: &str, corrupt: bool) -> String {
    let first = transcript::chosen(root, ID, folder, None, 0, 1 << 60)
        .unwrap()
        .unwrap();
    let (_, data) = revision::load(&dir(root), Some(&first.revision))
        .unwrap()
        .unwrap();
    let baseline = data.transcript.baseline;
    pending(root);
    revision::begin(&dir(root), 7).unwrap();
    let work = root.join("local/router-work").join(ID).join("batches");
    fs::create_dir_all(&work).unwrap();
    let b = &baseline[0];
    let (start, end) = (
        (b.start * 16000.0).round() as u64,
        (b.end * 16000.0).round() as u64,
    );
    let wav = work.join("clip.wav");
    crate::core::asr::write_wav(&wav, &vec![0.0; (end - start) as usize]).unwrap();
    let text = if language == "te" {
        "తెలుగు selected revision"
    } else {
        "हिंदी selected revision"
    };
    let plan = batches::spool(
        &work,
        vec![Range {
            track: b.track.clone(),
            piece: text.into(),
            wav,
            range: AsrRange {
                context: (start, end),
                members: vec![(0, (start, end))],
                language: Some(language.into()),
            },
            model_id: format!("fake-{language}"),
            model_sha256: "a".repeat(64),
        }],
    )
    .unwrap();
    let manifest = PieceManifest {
        source_revision: "capture".into(),
        config_checksum: "config".into(),
        tracks: vec![TrackManifest {
            track: b.track.clone(),
            origin_sample: 0,
            sample_count: end,
            pieces: vec![Piece {
                id: text.into(),
                start_sample: 0,
                end_sample: end,
            }],
        }],
    };
    let output = BatchOutput {
        generation: "7".into(),
        source_revision: "fixture-input".into(),
        plan,
        manifest,
        fallbacks: vec![],
        english_transport: serde_json::Value::Null,
    };
    store_io::write(&work.join("output.json"), &output).unwrap();
    #[cfg(windows)]
    batches::run(&work, &output.plan, &mut Reading, &mut Reading).unwrap();
    #[cfg(not(windows))]
    batches::run_host(
        &work,
        &output.plan,
        &mut Reading,
        Duration::from_secs(60),
        &mut |_, _, _| Ok(()),
    )
    .unwrap();
    if corrupt {
        for entry in fs::read_dir(&work).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "receipt") {
                fs::write(path, b"corrupt receipt").unwrap();
            }
        }
    }
    handoff::commit_batches(root, ID, 7, "fixture-input", &baseline).unwrap()
}
fn write_notes(root: &Path, settings: &NotesSettings, request: Option<Request>) -> Fake {
    enqueue(root, settings, request);
    let mut fake = Fake::new(vec![Ok(summary()), Ok(sorted())]);
    drain(root, settings, &mut fake);
    fake
}
pub(super) fn made_by(folder: &Path) -> serde_json::Value {
    let raw = fs::read(folder.join("english-summary.json")).unwrap();
    serde_json::from_slice::<serde_json::Value>(&raw).unwrap()["made_by"].clone()
}

#[test]
fn routed_summary_records_routed_and_the_revision_it_was_built_from() {
    for language in ["te", "hi"] {
        let (root, folder, s) = setup();
        let revision = release(&root.0, &folder, language, false);
        write_notes(&root.0, &s, None);
        let by = made_by(&folder);
        assert_eq!(by["language_passes"], "routed");
        assert_eq!(by["transcript_revision"], revision.as_str());
    }
}
#[test]
fn missed_deadline_records_english_only() {
    let (root, folder, s) = setup();
    set_ended(&folder, 1000);
    pending(&root.0);
    revision::begin(&dir(&root.0), 7).unwrap();
    write_notes(&root.0, &s, None);
    let by = made_by(&folder);
    assert_eq!(by["language_passes"], "english_only");
    assert!(by["transcript_revision"].is_string());
}
#[test]
fn labs_off_records_english_only_without_a_revision() {
    let (root, folder, s) = setup();
    labs_off(&root.0);
    write_notes(&root.0, &s, None);
    let by = made_by(&folder);
    assert_eq!(by["language_passes"], "english_only");
    assert!(by.get("transcript_revision").is_none());
}
#[test]
fn task_retry_with_labs_off_leaves_the_routed_word_alone() {
    let (root, folder, s) = setup();
    release(&root.0, &folder, "te", false);
    write_notes(&root.0, &s, None);
    assert_eq!(made_by(&folder)["language_passes"], "routed");
    labs_off(&root.0);
    let redo = write_notes(&root.0, &s, Some(Request::RedoTasks));
    assert_eq!(redo.calls.len(), 2, "the task retry did run");
    assert_eq!(made_by(&folder)["language_passes"], "routed");
}
#[test]
fn range_filled_from_the_baseline_without_a_typed_reason_records_english_only() {
    let (root, folder, s) = setup();
    release(&root.0, &folder, "hi", true);
    write_notes(&root.0, &s, None);
    assert_eq!(made_by(&folder)["language_passes"], "english_only");
}

/// A two-part meeting. Only the first part (`ID`) can have been routed before this is called.
fn two_parts(root: &Path, first: &Path) -> (PathBuf, PathBuf) {
    let hex = root.join("meetings");
    let second = hex.join("1793947600000-456");
    fs::create_dir_all(&second).unwrap();
    for name in ["manifest.json", "transcript.ndjson"] {
        fs::copy(first.join(name), second.join(name)).unwrap();
    }
    let mut meeting = Meeting::begin(root, ID, 1793946600000).unwrap();
    meeting
        .resume(root, "1793947600000-456", 1793947600000)
        .unwrap();
    let folder = meeting.prepare_notes(root, &hex).unwrap();
    (hex, folder)
}
/// What the notes job would stamp for the joined meeting: read from the pinned stored reading.
fn joined_word(root: &Path, hex: &Path, folder: &Path) -> Option<Language> {
    let now = chrono::Utc::now().timestamp_millis() + 1000;
    let (pin, ..) = super::super::joined::chosen(root, hex, ID, folder, None, 0, now)
        .unwrap()
        .unwrap();
    let pinned = transcript::chosen(root, ID, folder, Some(&pin), 0, now).unwrap();
    pinned.unwrap().language
}

#[test]
fn joined_notes_resolve_speakers_without_part_spans() {
    for old_pin in [false, true] {
        let (temp, first, settings) = setup();
        let root = &temp.0;
        if !old_pin {
            labs_off(root);
        }
        let second = "1793947600000-456";
        let row = serde_json::json!({"start_ms":1000,"end_ms":2000,"source":"system",
            "speaker":"s1","text":vec!["synthetic"; 25].join(" ")});
        fs::write(first.join("transcript.ndjson"), row.to_string()).unwrap();
        let (hex, folder) = two_parts(root, &first);
        for (part, name) in [(ID, "Alice"), (second, "Bob")] {
            let path = hex.join(part).join("manifest.json");
            let mut manifest: serde_json::Value = store_io::read(&path).unwrap();
            manifest["speakers"] = serde_json::json!([{"id":"s1","name":name,"from":"call_app"}]);
            store_io::write(&path, &manifest).unwrap();
        }
        let title = "quick-title.json";
        fs::copy(first.join(title), folder.join(title)).unwrap();
        let inputs = folder.parent().unwrap();
        let request = Some(Request::TryAgain);
        queue::enqueue_in(root, inputs, ID, request, &settings).unwrap();
        if old_pin {
            let old = serde_json::json!({"text":transcript::read(&folder).unwrap(),"reasons":[],
                "parts":[[ID,"first"],[second,"second"]]})
            .to_string();
            let pin = blake3::hash(old.as_bytes()).to_hex().to_string();
            let path = root.join(format!("local/joined-transcripts/{ID}/{pin}.json"));
            store_io::atomic_write(&path, old.as_bytes()).unwrap();
            let mut job = queue::read(root, ID).unwrap().unwrap();
            job.transcript_revision = Some(pin);
            store_io::write(&root.join(format!("local/notes-jobs/{ID}.json")), &job).unwrap();
        }
        let mut helper = Fake::new(vec![Ok(summary()), Ok(sorted())]);
        drain(root, &settings, &mut helper);
        let job = queue::read(root, ID).unwrap().unwrap();
        assert_eq!(job.transcript_revision.is_some(), old_pin);
        let prompt = &helper.calls[0].0;
        assert!(prompt.contains("[00:00:01.000] Alice (English):"));
        assert!(prompt.contains("[00:05:01.000] Bob (English):"));
    }
}

#[test]
fn a_pinned_reading_drops_numbers_only_when_parts_can_share_them() {
    use crate::core::{
        meeting_parts::{self, Part, Phase},
        meetings, restore_test_scoped_paths, set_test_scoped_paths,
    };
    let second = "1793947600000-456";
    let cases: [(&[&str], &[&str]); 2] = [
        (
            &[ID, second],
            &["Them", "Mira Fennick", "Them", "Rowan Clarke"],
        ),
        (&[ID], &["Speaker 1", "Mira Fennick"]),
    ];
    for (parts, expected) in cases {
        let temp = Temp::new();
        let root = &temp.0;
        let hex = root.join("meetings");
        for (part, name) in [(ID, "Mira Fennick"), (second, "Rowan Clarke")] {
            let manifest = serde_json::json!({"status":"complete","speakers":[
                {"id":"s1","name":"Speaker 1","from":"diarization"},
                {"id":"s2","name":name,"from":"call_app"}]});
            store_io::write(&hex.join(part).join("manifest.json"), &manifest).unwrap();
        }
        let text = |labels: &[&str]| -> String {
            let line = |(i, label): (usize, &&str)| {
                let label = label.replace(' ', "_");
                format!("[00:00:0{i}.000] {label} (English): Synthetic line {i}\n")
            };
            labels.iter().enumerate().map(line).collect()
        };
        let raw = text(&["s1", "s2", "s1", "s2"][..expected.len()]);
        let part_bytes = text(&["s1", "s2"]).len();
        let part_ends: Vec<_> = (1..=parts.len()).map(|n| n * part_bytes).collect();
        let revisions: Vec<_> = parts.iter().map(|id| (id, "synthetic")).collect();
        let reading = serde_json::json!({"text":raw,"reasons":[],"parts":revisions,
            "part_ends":part_ends})
        .to_string();
        let pin = blake3::hash(reading.as_bytes()).to_hex().to_string();
        let stored = root.join(format!("local/joined-transcripts/{ID}/{pin}.json"));
        store_io::atomic_write(&stored, reading.as_bytes()).unwrap();
        let job = serde_json::json!({"state":"queued","attempts":0,"model":"","instructions":"",
            "updated_at":0,"message":"","transcript_revision":pin});
        store_io::write(&queue::job_path(root, ID), &job).unwrap();
        let part = |id: &&str| Part {
            id: (*id).into(),
            started_ms: 0,
            duration_ms: 4000,
        };
        let session = Meeting {
            id: ID.into(),
            parts: parts.iter().map(part).collect(),
            phase: Phase::Ended,
            requested_parts: parts.len(),
            ..Default::default()
        };
        let record = root.join(format!("local/meeting-parts/{ID}.json"));
        store_io::write(&record, &session).unwrap();
        let folder = meeting_parts::inputs(root).join(ID);
        let complete = serde_json::json!({"status":"complete"});
        store_io::write(&folder.join("manifest.json"), &complete).unwrap();
        store_io::write(&folder.join("english-summary.json"), &serde_json::json!({})).unwrap();
        store_io::atomic_write(&folder.join("english-transcript.md"), raw.as_bytes()).unwrap();

        let (revision, _, recorded) = session.pinned_speakers(root, &hex, &raw).unwrap();
        assert_eq!(revision, pin);
        assert_eq!(recorded, text(expected));
        let prompt = super::super::resolve_for_prompt(root, &hex, ID, &folder, None, raw.clone());
        assert_eq!(prompt, text(expected));

        let scoped = (Some(root.clone()), Some(hex.clone()), None);
        let previous = set_test_scoped_paths(scoped);
        let (views, _) = meetings::scan_catalog(root, &hex, &root.join("peers"));
        restore_test_scoped_paths(previous);
        let view = views.iter().find(|m| m.id == ID).unwrap();
        let who: Vec<_> = view.lines.iter().map(|line| line.who.as_str()).collect();
        assert_eq!(who, expected);
    }
}

#[test]
fn joined_meeting_is_routed_when_one_part_has_hindi_or_telugu_text() {
    let (root, first, _) = setup();
    release(&root.0, &first, "te", false);
    let (hex, folder) = two_parts(&root.0, &first);
    assert_eq!(joined_word(&root.0, &hex, &folder), Some(Language::Routed));
}
#[test]
fn unknown_multipart_redo_republishes_owned_joined_text() {
    let (root, first, settings) = setup();
    let root = &root.0;
    let (hex, folder) = two_parts(root, &first);
    let after_deadline = chrono::Utc::now().timestamp_millis() + 400_000;
    let (pin, expected, ..) =
        super::super::joined::chosen(root, &hex, ID, &folder, None, 0, after_deadline)
            .unwrap()
            .unwrap();
    fs::write(folder.join("english-summary.json"), summary()).unwrap();
    let inputs = folder.parent().unwrap();
    queue::enqueue_in(root, inputs, ID, Some(Request::RedoTasks), &settings).unwrap();
    let mut job = queue::read(root, ID).unwrap().unwrap();
    job.transcript_revision = Some(pin);
    let jobs = root.join("local/notes-jobs");
    store_io::write(&jobs.join(format!("{ID}.json")), &job).unwrap();
    fs::write(folder.join("audio-evidence.json"), "{broken").unwrap();
    let export = folder.join("english-transcript.md");
    fs::remove_file(&export).unwrap();
    let mut helper = Fake::new(vec![Ok(summary()), Ok(sorted())]);
    drain(root, &settings, &mut helper);
    assert!(matches!(state(root), JobState::Done { .. }));
    assert_eq!(fs::read(export).unwrap(), expected.as_bytes());
}

/// Replaces the released Telugu reading with a clean all-English one: language ID was sure.
fn clean_english(root: &Path, folder: &Path) {
    let id = release(root, folder, "te", false);
    let (_, mut data) = revision::load(&dir(root), Some(&id)).unwrap().unwrap();
    let segment = &mut data.transcript.segments[0];
    (segment.lang, segment.route, segment.status) =
        ("en".into(), "en".into(), "segment-level".into());
    segment.text_original = PRIVATE.into();
    data.provenance = serde_json::Value::Null;
    let id = revision::commit(&dir(root), &data).unwrap();
    let released = serde_json::json!({"generation": "7", "revision": id,
        "source_revision": "fixture-input", "completed_ms": chrono::Utc::now().timestamp_millis()});
    let work = root.join("local/router-work").join(ID);
    fs::write(work.join("released.json"), released.to_string()).unwrap();
}
#[test]
fn a_sure_english_part_cannot_hide_a_part_that_fell_back() {
    let (root, first, _) = setup();
    clean_english(&root.0, &first);
    let now = chrono::Utc::now().timestamp_millis();
    let part = transcript::chosen(&root.0, ID, &first, None, now, now + 1000);
    assert_eq!(part.unwrap().unwrap().language, Some(Language::Routed));
    let (hex, folder) = two_parts(&root.0, &first);
    assert_eq!(
        joined_word(&root.0, &hex, &folder),
        Some(Language::EnglishOnly)
    );
}
#[test]
fn joined_meeting_is_english_only_when_every_part_fell_back() {
    let (root, first, _) = setup();
    let (hex, folder) = two_parts(&root.0, &first);
    assert_eq!(
        joined_word(&root.0, &hex, &folder),
        Some(Language::EnglishOnly)
    );
}
#[test]
fn an_older_stored_joined_reading_has_no_word() {
    let (root, first, _) = setup();
    let (_, folder) = two_parts(&root.0, &first);
    let old = br#"{"text":"[00:00:01.000] You (English): old","reasons":[],"parts":[]}"#;
    let pin = blake3::hash(old).to_hex().to_string();
    let stored = root.0.join("local/joined-transcripts").join(ID);
    fs::create_dir_all(&stored).unwrap();
    fs::write(stored.join(format!("{pin}.json")), old).unwrap();
    let selection = transcript::chosen(&root.0, ID, &folder, Some(&pin), 0, 0).unwrap();
    assert_eq!(selection.unwrap().language, None);
}
