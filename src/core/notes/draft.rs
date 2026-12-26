//! English-only previews never enter final-summary publication or its downstream stores.
use super::{
    Engine, Helper, NotesSettings,
    helper::{self, Failure, Run},
    prompt, schema, transcript,
};
use crate::core::{self, agent_instructions::Agent, file_reads, store_io};
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

fn path(root: &Path, id: &str) -> PathBuf {
    root.join("local/draft-summaries")
        .join(format!("{id}.json"))
}

pub fn discard_final(root: &Path, folder: &Path, id: &str) {
    if !super::queue::valid_id(id) || core::paths::read_only() {
        return;
    }
    let draft = path(root, id);
    if !draft.try_exists().unwrap_or(true) {
        return;
    }
    if let Ok(Some(_claim)) = core::meeting_delete::claim_write(root, id)
        && folder.join("english-summary.json").is_file()
    {
        let _ = fs::remove_file(draft);
    }
}

pub(crate) fn read(root: &Path, folder: &Path, id: &str) -> io::Result<String> {
    if !super::queue::valid_id(id) {
        return Err(store_io::invalid("Invalid meeting id"));
    }
    if file_reads::refreshing() {
        let expected = format!("{id}.json");
        if let Ok(entries) = file_reads::entries(&root.join("local/draft-summaries"))
            && !entries
                .iter()
                .any(|entry| entry.file_name() == expected.as_str())
        {
            return Ok(String::new());
        }
    }
    let path = path(root, id);
    if folder.join("english-summary.json").is_file() {
        // A locked preview must not hide the final; the next scan retries cleanup.
        discard_final(root, folder, id);
        return Ok(String::new());
    }
    match file_reads::text(&path, file_reads::SUMMARY_MAX) {
        Ok(raw) => Ok(raw),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e),
    }
}

pub fn start(root: PathBuf, meetings: PathBuf, id: String, settings: NotesSettings) {
    if !super::queue::valid_id(&id) {
        return;
    }
    std::thread::spawn(move || run_claimed(root, meetings, id, settings));
}

fn run_claimed(root: PathBuf, meetings: PathBuf, id: String, settings: NotesSettings) {
    let mut run = DraftCli { root: root.clone() };
    let _ = run_with(&root, &meetings, &id, &settings, &mut run);
}

fn run_with(
    root: &Path,
    meetings: &Path,
    id: &str,
    settings: &NotesSettings,
    run: &mut impl Run,
) -> io::Result<Outcome> {
    let Ok(Some(claim)) = core::meeting_delete::claim_write(root, id) else {
        return Ok(Outcome::Skipped);
    };
    let mut claim = Some(claim);
    let started = Instant::now();
    let result = generate_with_claim(root, meetings, id, settings, run, &mut claim);
    let outcome = match &result {
        Ok(Outcome::Skipped) => "skipped",
        Ok(Outcome::Written) => "written",
        Ok(Outcome::NoHelper) => "skipped helper unavailable",
        Err(_) => "skipped helper or local data unavailable",
    };
    if let Some(_claim) = claim {
        let _ = store_io::write(
            &root.join("local/draft-outcomes").join(format!("{id}.json")),
            &if outcome == "written" {
                "written"
            } else {
                "deferred"
            },
        );
    }
    crate::listener::log(&format!(
        "draft {id} duration={:.1}s {outcome}",
        started.elapsed().as_secs_f64()
    ));
    result
}

struct DraftCli {
    root: PathBuf,
}
impl Run for DraftCli {
    fn installed(&self, helper: Helper) -> bool {
        helper::Cli::new(Some(self.root.clone())).installed(helper)
    }
    fn glossary(&self) -> Vec<String> {
        helper::Cli::new(Some(self.root.clone())).glossary()
    }
    fn run(
        &mut self,
        helper: Helper,
        model: &str,
        prompt: String,
        timeout: Duration,
    ) -> Result<String, Failure> {
        let settings = core::Config::load_in(&self.root)
            .map_err(|error| {
                if error.kind() == std::io::ErrorKind::WouldBlock {
                    Failure::Busy
                } else {
                    Failure::Consent
                }
            })?
            .notes;
        if !settings.is_some_and(|s| {
            matches!(s.engine(), Engine::Scripts(_)) && s.effective_helper() == Some(helper)
        }) {
            return Err(Failure::Consent);
        }
        helper::Cli::new(None).run(helper, model, prompt, timeout)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    Skipped,
    Written,
    NoHelper,
}

#[cfg(test)]
pub(super) fn generate(
    root: &Path,
    meetings: &Path,
    id: &str,
    settings: &NotesSettings,
    run: &mut impl Run,
) -> io::Result<Outcome> {
    generate_with_claim(root, meetings, id, settings, run, &mut None)
}

fn generate_with_claim(
    root: &Path,
    meetings: &Path,
    id: &str,
    settings: &NotesSettings,
    run: &mut impl Run,
    claim: &mut Option<core::meeting_delete::MeetingClaim>,
) -> io::Result<Outcome> {
    if !super::queue::valid_id(id) {
        return Err(store_io::invalid("Invalid meeting id"));
    }
    if !matches!(settings.engine(), Engine::Scripts(_))
        || core::recording_guard::eligibility(root, meetings, id)?
            != core::recording_guard::Eligibility::Eligible
    {
        return Ok(Outcome::Skipped);
    }
    let folder = meetings.join(id);
    store_io::reject_reparse(&folder)?;
    if folder.join("english-summary.json").is_file() || path(root, id).is_file() {
        return Ok(Outcome::Skipped);
    }
    let _lock = match store_io::lock(&path(root, id).with_extension("lock")) {
        Ok(lock) => lock,
        Err(e)
            if (cfg!(windows) && matches!(e.raw_os_error(), Some(32 | 33)))
                || (cfg!(unix) && e.kind() == io::ErrorKind::WouldBlock) =>
        {
            return Ok(Outcome::Skipped);
        }
        Err(e) => return Err(e),
    };
    if folder.join("english-summary.json").is_file() || path(root, id).is_file() {
        return Ok(Outcome::Skipped);
    }
    let manifest = super::queue::manifest(&folder)?;
    if manifest["status"] != "complete" {
        return Ok(Outcome::Skipped);
    }
    let Some(helper) = settings.effective_helper().filter(|h| run.installed(*h)) else {
        return Ok(Outcome::NoHelper);
    };
    let transcript = core::speaker_labels::Labels::load(&folder).render(
        core::speakers::SpeakerNames::from_manifest(&manifest, false)
            .render_saved(transcript::read(&folder)?),
    );
    if transcript.is_empty() || transcript.chars().count() > prompt::TRANSCRIPT_CAP {
        return Ok(Outcome::Skipped);
    }
    let typed = match file_reads::text(&folder.join("notes.md"), file_reads::JOURNAL_MAX) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    let glossary = run.glossary();
    if !prompt::bounded_inputs(&typed, &glossary) {
        return Ok(Outcome::Skipped);
    }
    let started = manifest["created_at_ms"]
        .as_i64()
        .or_else(|| id.split('-').next()?.parse().ok())
        .ok_or_else(|| store_io::invalid("Missing meeting date"))?;
    let date = chrono::DateTime::from_timestamp_millis(started)
        .ok_or_else(|| store_io::invalid("Invalid meeting date"))?
        .with_timezone(&chrono::Local)
        .date_naive();
    let teams = super::queue::teams(root)?;
    let material = prompt::material(
        prompt::Details {
            title: manifest["title"].as_str().unwrap_or("not provided"),
            started_ms: started,
            minutes: manifest["duration_ms"]
                .as_f64()
                .map_or(0, |d| (d / 60_000.0).ceil() as u64),
            your_name: &settings.your_name,
        },
        &typed,
        &transcript,
        &teams,
        &glossary,
    );
    let model = if settings.model.trim().is_empty() {
        helper.default_model()
    } else {
        &settings.model
    };
    let call = prompt::Call {
        source: None,
        root,
        helper,
        model,
        timeout: helper::NOTES_TIMEOUT,
        partial: None,
        base_override: None,
    };
    let had_claim = claim.take().is_some();
    let answer = call.ladder(run, Agent::Notes, &material, |raw| {
        schema::parse(raw, id, date, &transcript, &teams)
    });
    if had_claim {
        let Ok(Some(reclaimed)) = core::meeting_delete::claim_write(root, id) else {
            return Ok(Outcome::Skipped);
        };
        *claim = Some(reclaimed);
    }
    let answer = answer.map_err(|_| store_io::invalid("Draft helper failed"))?;
    let mut summary = answer.value;
    summary.todo.clear();
    summary.made_by = Some(prompt::provenance(
        helper,
        model,
        answer.custom,
        answer.fallback,
    ));
    // The final script can finish during the helper call; never resurrect its draft.
    if store_io::reject_reparse(&folder).is_err()
        || !folder.is_dir()
        || folder.join("english-summary.json").is_file()
        || path(root, id).is_file()
    {
        return Ok(Outcome::Skipped);
    }
    store_io::write(&path(root, id), &summary)?;
    let _ = read(root, &folder, id)?;
    Ok(Outcome::Written)
}

#[cfg(test)]
mod recycle_tests {
    use super::*;
    use crate::core::meeting_delete::{Eligibility, Storage};

    #[test]
    fn recycled_draft_does_not_publish_an_outcome() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("meetings");
        let root = temp.path().join("state");
        let meeting = source.join("100-1");
        fs::create_dir_all(&meeting).unwrap();
        fs::create_dir_all(root.join("local/draft-outcomes")).unwrap();
        fs::write(meeting.join("manifest.json"), b"{}").unwrap();
        let outcome = root.join("local/draft-outcomes/100-1.json");
        fs::write(&outcome, b"original").unwrap();
        let storage = Storage::new(&source, &root).unwrap();
        let id = storage
            .delete(
                "100-1",
                "Synthetic".into(),
                1,
                |_| Ok(Eligibility::Ready),
                |_| Ok(()),
            )
            .unwrap();
        run_claimed(
            root.clone(),
            source,
            "100-1".into(),
            NotesSettings::default(),
        );
        assert!(!outcome.exists());
        storage.restore(&id).unwrap();
        assert_eq!(fs::read(outcome).unwrap(), b"original");
    }

    #[test]
    fn discard_final_skips_delete_claim_when_no_draft_exists() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("state");
        let folder = dir.path().join("meetings/100-1");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("english-summary.json"), r#"{"title":"Done"}"#).unwrap();
        discard_final(&root, &folder, "100-1");
        assert!(!root.join("local/delete-claims").exists());
    }
}

#[cfg(test)]
mod draft_claim_tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    };

    const ID: &str = "100-1";

    struct GateRunner {
        started: Option<mpsc::Sender<()>>,
        release: Option<mpsc::Receiver<()>>,
        called: Arc<AtomicBool>,
    }

    impl Run for GateRunner {
        fn installed(&self, _: Helper) -> bool {
            true
        }
        fn run(&mut self, _: Helper, _: &str, _: String, _: Duration) -> Result<String, Failure> {
            self.called.store(true, Ordering::SeqCst);
            if let Some(tx) = self.started.take() {
                let _ = tx.send(());
            }
            if let Some(rx) = self.release.take() {
                let _ = rx.recv();
            }
            Ok(summary_json())
        }
    }

    fn summary_json() -> String {
        serde_json::json!({
            "title": "Plan the delivery",
            "context": [],
            "topics": [],
            "todo": [{"ref": "t1", "title": "Send report", "description": "Share figures.", "owner": "You", "at": ["00:00:01"]}],
            "to_settle": []
        })
        .to_string()
    }

    fn setup() -> (tempfile::TempDir, PathBuf, PathBuf, NotesSettings) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("state");
        let meetings = dir.path().join("meetings");
        let folder = meetings.join(ID);
        fs::create_dir_all(&folder).unwrap();
        fs::create_dir_all(&root).unwrap();
        fs::write(
            folder.join("manifest.json"),
            serde_json::json!({
                "status": "complete",
                "title": "Delivery planning",
                "created_at_ms": 1_793_946_600_000_i64,
                "duration_ms": 300_000
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            folder.join("transcript.ndjson"),
            serde_json::json!({
                "start_ms": 1000,
                "end_ms": 2000,
                "source": "microphone",
                "text": format!("hello world {}", vec!["synthetic"; 25].join(" "))
            })
            .to_string(),
        )
        .unwrap();
        fs::write(folder.join("notes.md"), "original notes").unwrap();
        let settings = NotesSettings {
            engine: "scripts".into(),
            script: Some(PathBuf::from("C:/synthetic.ps1")),
            helper: Some(Helper::Claude),
            enabled_at_ms: Some(1),
            ..Default::default()
        };
        store_io::write(
            &root.join("config.json"),
            &serde_json::json!({ "notes": settings }),
        )
        .unwrap();
        (dir, root, meetings, settings)
    }

    fn run_once(
        root: &Path,
        meetings: &Path,
        settings: &NotesSettings,
        runner: &mut impl Run,
    ) -> io::Result<Outcome> {
        run_with(root, meetings, ID, settings, runner)
    }

    fn folder_bytes(folder: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
        let mut files = std::collections::BTreeMap::new();
        for entry in fs::read_dir(folder).unwrap() {
            let entry = entry.unwrap();
            files.insert(
                entry.file_name().to_string_lossy().into_owned(),
                fs::read(entry.path()).unwrap(),
            );
        }
        files
    }

    #[test]
    fn d1_delete_succeeds_during_helper_and_finished_helper_writes_nothing() {
        let (_dir, root, meetings, settings) = setup();
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let called = Arc::new(AtomicBool::new(false));
        let (called_c, root_c, meetings_c, settings_c) = (
            called.clone(),
            root.clone(),
            meetings.clone(),
            settings.clone(),
        );
        let worker = std::thread::spawn(move || {
            let mut runner = GateRunner {
                started: Some(started_tx),
                release: Some(release_rx),
                called: called_c,
            };
            run_once(&root_c, &meetings_c, &settings_c, &mut runner)
        });
        started_rx.recv_timeout(Duration::from_secs(30)).unwrap();
        let notes_lock = std::sync::Mutex::new(());
        let mut refusal = None;
        let deleted = core::recycle_meeting_in_for_test(
            &root,
            &meetings,
            (ID, "Active".into()),
            false,
            &notes_lock,
            || Some(serde_json::json!({"protocol":6,"meeting_state":"idle"})),
            &mut refusal,
        );
        let _ = release_tx.send(());
        let res = worker.join().unwrap();
        assert!(deleted.is_ok(), "delete refused: {deleted:?} {refusal:?}");
        assert_eq!(refusal, None);
        assert!(called.load(Ordering::SeqCst));
        assert_eq!(res.unwrap(), Outcome::Skipped);
        assert!(!path(&root, ID).exists());
        assert!(
            !root
                .join(format!("local/draft-outcomes/{ID}.json"))
                .exists()
        );
        assert!(!root.join("local/draft-outcomes").exists());
        assert!(
            core::meeting_delete::suppressed_ids(&root)
                .unwrap()
                .contains(ID)
        );
    }

    #[test]
    fn d2_delete_then_undo_during_helper_writes_draft_and_keeps_restored_files() {
        let (_dir, root, meetings, settings) = setup();
        let before = folder_bytes(&meetings.join(ID));
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let called = Arc::new(AtomicBool::new(false));
        let (called_c, root_c, meetings_c, settings_c) = (
            called.clone(),
            root.clone(),
            meetings.clone(),
            settings.clone(),
        );
        let worker = std::thread::spawn(move || {
            let mut runner = GateRunner {
                started: Some(started_tx),
                release: Some(release_rx),
                called: called_c,
            };
            run_once(&root_c, &meetings_c, &settings_c, &mut runner)
        });
        started_rx.recv_timeout(Duration::from_secs(30)).unwrap();
        let notes_lock = std::sync::Mutex::new(());
        let mut refusal = None;
        let txn = core::recycle_meeting_in_for_test(
            &root,
            &meetings,
            (ID, "Active".into()),
            false,
            &notes_lock,
            || Some(serde_json::json!({"protocol":6,"meeting_state":"idle"})),
            &mut refusal,
        )
        .expect("delete should succeed while helper runs");
        core::meeting_delete::Storage::new(&meetings, &root)
            .unwrap()
            .restore(&txn)
            .unwrap();
        let _ = release_tx.send(());
        let res = worker.join().unwrap();
        assert!(called.load(Ordering::SeqCst));
        assert_eq!(res.unwrap(), Outcome::Written);
        assert_eq!(folder_bytes(&meetings.join(ID)), before);
        assert!(path(&root, ID).is_file());
        assert_eq!(
            fs::read_to_string(root.join(format!("local/draft-outcomes/{ID}.json"))).unwrap(),
            "\"written\""
        );
    }

    #[test]
    fn d3_normal_path_writes_draft_and_outcome() {
        let (_dir, root, meetings, settings) = setup();
        let called = Arc::new(AtomicBool::new(false));
        let mut runner = GateRunner {
            started: None,
            release: None,
            called: called.clone(),
        };
        let res = run_once(&root, &meetings, &settings, &mut runner);
        assert!(called.load(Ordering::SeqCst));
        assert_eq!(res.unwrap(), Outcome::Written);
        assert!(path(&root, ID).is_file());
        assert_eq!(
            fs::read_to_string(root.join(format!("local/draft-outcomes/{ID}.json"))).unwrap(),
            "\"written\""
        );
    }

    #[test]
    fn d4_final_summary_arriving_during_helper_wins() {
        let (_dir, root, meetings, settings) = setup();
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let called = Arc::new(AtomicBool::new(false));
        let (called_c, root_c, meetings_c, settings_c) = (
            called.clone(),
            root.clone(),
            meetings.clone(),
            settings.clone(),
        );
        let worker = std::thread::spawn(move || {
            let mut runner = GateRunner {
                started: Some(started_tx),
                release: Some(release_rx),
                called: called_c,
            };
            run_once(&root_c, &meetings_c, &settings_c, &mut runner)
        });
        started_rx.recv_timeout(Duration::from_secs(30)).unwrap();
        let final_path = meetings.join(ID).join("english-summary.json");
        fs::write(&final_path, r#"{"title":"Final"}"#).unwrap();
        let _ = release_tx.send(());
        let res = worker.join().unwrap();
        assert!(called.load(Ordering::SeqCst));
        assert_eq!(res.unwrap(), Outcome::Skipped);
        assert!(!path(&root, ID).exists());
        assert_eq!(
            fs::read_to_string(&final_path).unwrap(),
            r#"{"title":"Final"}"#
        );
        assert_eq!(
            fs::read_to_string(root.join(format!("local/draft-outcomes/{ID}.json"))).unwrap(),
            "\"deferred\""
        );
    }

    #[test]
    fn d5_second_preview_is_skipped_while_first_runs() {
        let (_dir, root, meetings, settings) = setup();
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let called = Arc::new(AtomicBool::new(false));
        let (called_c, root_c, meetings_c, settings_c) = (
            called.clone(),
            root.clone(),
            meetings.clone(),
            settings.clone(),
        );
        let worker = std::thread::spawn(move || {
            let mut runner = GateRunner {
                started: Some(started_tx),
                release: Some(release_rx),
                called: called_c,
            };
            run_once(&root_c, &meetings_c, &settings_c, &mut runner)
        });
        started_rx.recv_timeout(Duration::from_secs(30)).unwrap();
        let second_called = Arc::new(AtomicBool::new(false));
        let mut second = GateRunner {
            started: None,
            release: None,
            called: second_called.clone(),
        };
        let second_res = run_with(&root, &meetings, ID, &settings, &mut second);
        let _ = release_tx.send(());
        let first_res = worker.join().unwrap();
        assert!(!second_called.load(Ordering::SeqCst));
        assert_eq!(second_res.unwrap(), Outcome::Skipped);
        assert!(called.load(Ordering::SeqCst));
        assert_eq!(first_res.unwrap(), Outcome::Written);
        assert!(path(&root, ID).is_file());
    }

    #[test]
    fn d6_notes_edit_and_unrelated_delete_do_not_drop_draft() {
        let (_dir, root, meetings, settings) = setup();
        let other = meetings.join("200-1");
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join("manifest.json"), b"{}").unwrap();
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let called = Arc::new(AtomicBool::new(false));
        let (called_c, root_c, meetings_c, settings_c) = (
            called.clone(),
            root.clone(),
            meetings.clone(),
            settings.clone(),
        );
        let worker = std::thread::spawn(move || {
            let mut runner = GateRunner {
                started: Some(started_tx),
                release: Some(release_rx),
                called: called_c,
            };
            run_once(&root_c, &meetings_c, &settings_c, &mut runner)
        });
        started_rx.recv_timeout(Duration::from_secs(30)).unwrap();
        fs::write(meetings.join(ID).join("notes.md"), "edited notes").unwrap();
        let notes_lock = std::sync::Mutex::new(());
        let mut refusal = None;
        core::recycle_meeting_in_for_test(
            &root,
            &meetings,
            ("200-1", "Other".into()),
            false,
            &notes_lock,
            || Some(serde_json::json!({"protocol":6,"meeting_state":"idle"})),
            &mut refusal,
        )
        .expect("unrelated delete should succeed");
        let _ = release_tx.send(());
        let res = worker.join().unwrap();
        assert!(called.load(Ordering::SeqCst));
        assert_eq!(res.unwrap(), Outcome::Written);
        assert!(path(&root, ID).is_file());
        assert_eq!(
            fs::read_to_string(root.join(format!("local/draft-outcomes/{ID}.json"))).unwrap(),
            "\"written\""
        );
    }
}
