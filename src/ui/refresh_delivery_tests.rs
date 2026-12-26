use super::*;
use crate::ui::{Event, State, home, list, theme};
use rune::{Env, Runtime, TextEdit, row};
use serde_json::json;
use std::fs;

#[test]
fn fast_walk_checks_eight_recent_folders_plus_the_watched_folders() {
    let root = tempfile::tempdir().unwrap();
    let names: Vec<_> = (0..RECENT_MEETINGS + 2).map(|i| i.to_string()).collect();
    for name in &names {
        let folder = root.path().join(name);
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("manifest.json"), "{}").unwrap();
    }
    let mut limited = Metadata::default();
    walk(root.path(), &mut limited, Some(&Watched::default()));
    let mut omitted = names.iter().filter(|name| {
        let marker = root.path().join(name).join("manifest.json");
        !limited.files.iter().any(|(path, _, _)| *path == marker)
    });
    let watched = [omitted.next().cloned(), omitted.next().cloned()];
    assert!(watched.iter().all(Option::is_some));
    assert!(omitted.next().is_none());
    let mut open = Metadata::default();
    walk(root.path(), &mut open, Some(&watched));
    assert_eq!(open.files.len(), names.len() * 2);
}

fn snapshot(handle: &Handle, wake: &mpsc::Receiver<()>) -> Result {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        wake.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("no automatic data snapshot within two seconds");
        if let Some(result) = handle.take().filter(|result| result.data.is_some()) {
            return result;
        }
    }
}

fn assert_views(state: State, title: &str) -> State {
    let mut page = Runtime::new(state, crate::ui::view, (1280.0, 900.0), Env::default());
    page.settle_all();
    page.frame(0.0);
    assert!(
        page.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some(title))
    );

    let mut catalog = Runtime::new(
        page.state,
        |s: &State, _| {
            let p = theme::palette(false);
            let k = theme::kit(&p);
            row()
                .child(
                    list::home(s, &k, p, false, &mut Vec::new())
                        .key("test-list")
                        .w(640.0),
                )
                .child(
                    home::pane(s, &k, p, false, &mut Vec::new())
                        .key("test-home")
                        .w(640.0),
                )
        },
        (1280.0, 900.0),
        Env::default(),
    );
    catalog.settle_all();
    catalog.frame(0.0);
    let items = catalog.elements();
    for parent in ["test-list", "test-home"] {
        let root = items
            .iter()
            .find(|e| e.key.as_deref() == Some(parent))
            .unwrap();
        assert!(
            items
                .iter()
                .any(|e| { e.path.starts_with(&root.path) && e.text.as_deref() == Some(title) }),
            "missing {title} in {parent}"
        );
    }
    catalog.state
}

#[test]
fn multipart_publication_reaches_open_meeting_list_and_home() {
    const CHILD: &str = "SIDENOTE_REFRESH_DELIVERY_TEST";
    if std::env::var_os(CHILD).is_none() {
        let storage = Path::new(env!("CARGO_MANIFEST_DIR")).join("target");
        fs::create_dir_all(&storage).unwrap();
        let root = tempfile::tempdir_in(storage).unwrap();
        let thread = std::thread::current();
        let test = thread.name().unwrap();
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", test])
            .env(CHILD, "1")
            .env("SIDENOTE_DATA_DIR", root.path().join("state"))
            .env("SIDENOTE_HEX_DIR", root.path().join("meetings"))
            .env("SIDENOTE_PEERS_DIR", root.path().join("peers"));
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut command, 0x08000000);
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }

    crate::test_paths::isolate();
    let root = core::state_dir();
    let started_ms = chrono::Utc::now().timestamp_millis();
    let id = format!("{started_ms}-1");
    let mut session = core::meeting_parts::Meeting {
        id: id.clone(),
        phase: core::meeting_parts::Phase::Ended,
        parts: vec![core::meeting_parts::Part {
            id: format!("{started_ms}-2"),
            started_ms,
            duration_ms: 65_000,
        }],
        ..Default::default()
    };
    session.save(&root).unwrap();
    session.write_view(&root).unwrap();
    let input = core::meeting_parts::inputs(&root).join(&id);
    let title = input.join("quick-title.json");
    fs::write(&title, br#"{"title":"First draft title"}"#).unwrap();

    let mut state = State::new();
    state.selected = Some(id.clone());
    state.project_input = TextEdit::new("Keep the unsaved project name");
    state.project_input.focused = true;
    state.config.features.people = false;
    state.config.features.memory = false;
    state.config.features.daily_check = false;
    let options = state.refresh_options();
    let (send, wake) = mpsc::channel();
    let handle = start_when(
        Arc::new(move || {
            let _ = send.send(());
        }),
        options,
        || true,
    );
    state.scan_tx = Some(handle.clone());
    let poll = || snapshot(&handle, &wake);
    state.apply_event(Event::Refreshed(poll()));
    let before = meeting_metadata(&Watched::default());
    fs::create_dir_all(root.join("memory")).unwrap();
    fs::write(root.join("memory/test-change.json"), "{}").unwrap();
    assert!(
        before == meeting_metadata(&Watched::default()),
        "a background store changed the meeting fingerprint"
    );

    fs::write(&title, br#"{"title":"Updated multipart title"}"#).unwrap();
    let mut stale = poll();
    stale.generation = stale.generation.wrapping_sub(1);
    state.apply_event(Event::Refreshed(stale));
    assert_eq!(state.current().unwrap().title, "First draft title");
    state.apply_event(Event::Refreshed(poll()));
    state = assert_views(state, "Updated multipart title");

    session.parts[0].duration_ms = 130_000;
    fs::write(
        root.join(format!("local/meeting-parts/{id}.json")),
        serde_json::to_vec(&session).unwrap(),
    )
    .unwrap();
    state.apply_event(Event::Refreshed(poll()));
    assert_eq!(state.current().unwrap().minutes, Some(3));

    let summary = input.join("english-summary.json");
    fs::write(
        &summary,
        json!({
            "title": "Finished multipart notes",
            "topics": [{"title": "Review", "points": [{"type": "decided", "text": "Approve the synthetic release."}]}],
        })
        .to_string(),
    )
    .unwrap();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&summary)
            .unwrap();
        let busy = poll();
        assert!(busy.data.as_ref().unwrap().temporary);
        state.apply_event(Event::Refreshed(busy));
        assert_eq!(state.current().unwrap().title, "Updated multipart title");
        drop(held);
        handle.invalidate();
    }
    state.apply_event(Event::Refreshed(poll()));
    assert!(state.current().unwrap().has_summary());
    state = assert_views(state, "Finished multipart notes");
    assert_eq!(state.selected.as_deref(), Some(id.as_str()));
    assert_eq!(state.project_input.text, "Keep the unsaved project name");
    assert!(state.project_input.focused);

    fs::write(
        root.join("local/deleted-meeting-ids.json"),
        json!({(id.clone()): "synthetic receipt"}).to_string(),
    )
    .unwrap();
    state.apply_event(Event::Refreshed(poll()));
    assert!(state.selected.is_none());
    assert!(state.meetings.iter().all(|m| m.id != id));
    assert!(summary.is_file());
}

#[test]
fn refreshed_handler_defers_relay_reads_and_applies_worker_snapshot() {
    if super::super::isolated_process::run(
        "SIDENOTE_REFRESH_RELAY_WORKER_TEST",
        std::thread::current().name().unwrap(),
        |_| {},
    ) {
        return;
    }
    crate::test_paths::isolate();
    let mut state = State::new();
    state.config.features.people = false;
    state.config.features.memory = false;
    state.config.features.daily_check = false;
    let options = state.refresh_options();
    let data = Data::read(options);
    state
        .relay_ui
        .peers
        .push(sidenote::core::relay_preview::pairing::PairedDevice {
            token: "synthetic-peer".into(),
            tag: "peer".into(),
            name: "Stale peer".into(),
            local: false,
            unconfirmed: false,
            presence: sidenote::core::relay_preview::Presence::Online,
        });
    let generation = core::mutation_generation();
    let relay_reads = crate::ui::relay::relay_refresh_calls();
    state.apply_event(Event::Refreshed(Result {
        generation,
        transcript: None,
        options,
        data: Some(Box::new(data)),
    }));
    assert_eq!(
        crate::ui::relay::relay_refresh_calls(),
        relay_reads,
        "the Refreshed handler re-read relay state on the UI thread"
    );
    assert_eq!(
        state.relay_ui.peers.len(),
        1,
        "the scan handler should not apply relay state"
    );
    let relay_result = || RelayResult {
        generation,
        options,
        read: RelayRead {
            enabled: false,
            settings: Some(core::relay_preview::Settings::default()),
            ..RelayRead::default()
        },
        affiliations: None,
    };
    assert!(state.apply_relay_result(relay_result()));
    assert!(
        state.relay_ui.peers.is_empty(),
        "the worker relay snapshot was not applied"
    );
    assert!(
        !state.apply_relay_result(relay_result()),
        "an unchanged worker relay snapshot rebuilt the UI"
    );

    state.config.features.memory = true;
    let memory_options = state.refresh_options();
    let store = core::memory::MemoryStore::new(core::state_dir());
    let view = crate::ui::memory::MemoryView::read(&store).unwrap();
    state.memory.refresh_pending = true;
    assert!(!state.apply_memory_result(MemoryResult {
        generation,
        options: memory_options,
        shared: None,
        view: Some(view),
        error: None,
    }));
    assert_eq!(
        state.memory.queued_refresh(),
        None,
        "an unchanged worker Memory snapshot queued another refresh"
    );
    super::super::isolated_process::acknowledge_pass();
}

#[test]
fn startup_refresh_applies_when_options_change_mid_scan() {
    if super::super::isolated_process::run(
        "SIDENOTE_REFRESH_OPTIONS_LOOP_TEST",
        std::thread::current().name().unwrap(),
        |_| {},
    ) {
        return;
    }
    crate::test_paths::isolate();
    let root = core::state_dir();
    let started_ms = chrono::Utc::now().timestamp_millis();
    let id = format!("{started_ms}-1");
    let session = core::meeting_parts::Meeting {
        id: id.clone(),
        phase: core::meeting_parts::Phase::Ended,
        parts: vec![core::meeting_parts::Part {
            id: format!("{started_ms}-2"),
            started_ms,
            duration_ms: 65_000,
        }],
        ..Default::default()
    };
    session.save(&root).unwrap();
    session.write_view(&root).unwrap();
    let input = core::meeting_parts::inputs(&root).join(&id);
    fs::write(
        input.join("quick-title.json"),
        br#"{"title":"First draft title"}"#,
    )
    .unwrap();

    let mut state = State::new();
    state.selected = Some(id.clone());
    state.config.features.people = false;
    state.config.features.memory = false;
    state.config.features.daily_check = false;
    let stale_options = state.refresh_options();
    let (send, wake) = mpsc::channel();
    let handle = start_when(
        Arc::new(move || {
            let _ = send.send(());
        }),
        stale_options,
        || true,
    );
    state.scan_tx = Some(handle.clone());
    state.hex.shell.relay.enabled = true;
    let current_options = state.refresh_options();
    assert!(stale_options != current_options);

    let mut applied = false;
    for _ in 0..5 {
        let result = snapshot(&handle, &wake);
        let matches = result.options == current_options;
        state.apply_event(Event::Refreshed(result));
        if matches {
            applied = state
                .current()
                .is_some_and(|meeting| meeting.title == "First draft title");
            break;
        }
    }
    assert!(
        applied,
        "catalog was not applied within five scans after the refresh options changed mid-scan"
    );

    state.hex.shell.relay.enabled = false;
    let relay_options = state.refresh_options();
    assert!(!state.apply_relay_result(RelayResult {
        generation: core::mutation_generation(),
        options: current_options,
        read: RelayRead::default(),
        affiliations: None,
    }));
    let mut relay_applied = false;
    for _ in 0..5 {
        let result = snapshot(&handle, &wake);
        let matches = result.options == relay_options;
        state.apply_event(Event::Refreshed(result));
        if matches {
            relay_applied = true;
            break;
        }
    }
    assert!(
        relay_applied,
        "a stale relay result did not push the current options to the worker within five scans"
    );

    state.config.features.people = true;
    let memory_options = state.refresh_options();
    assert!(!state.apply_memory_result(MemoryResult {
        generation: core::mutation_generation(),
        options: relay_options,
        shared: None,
        view: None,
        error: None,
    }));
    let mut memory_applied = false;
    for _ in 0..5 {
        let result = snapshot(&handle, &wake);
        let matches = result.options == memory_options;
        state.apply_event(Event::Refreshed(result));
        if matches {
            memory_applied = true;
            break;
        }
    }
    assert!(
        memory_applied,
        "a stale memory result did not push the current options to the worker within five scans"
    );
    super::super::isolated_process::acknowledge_pass();
}

#[test]
fn startup_first_refresh_snapshot_applies_on_first_scan() {
    if super::super::isolated_process::run(
        "SIDENOTE_REFRESH_STARTUP_FIRST_SNAPSHOT_TEST",
        std::thread::current().name().unwrap(),
        |_| {},
    ) {
        return;
    }
    crate::test_paths::isolate();
    let root = core::state_dir();
    let started_ms = chrono::Utc::now().timestamp_millis();
    let id = format!("{started_ms}-1");
    let session = core::meeting_parts::Meeting {
        id: id.clone(),
        phase: core::meeting_parts::Phase::Ended,
        parts: vec![core::meeting_parts::Part {
            id: format!("{started_ms}-2"),
            started_ms,
            duration_ms: 65_000,
        }],
        ..Default::default()
    };
    session.save(&root).unwrap();
    session.write_view(&root).unwrap();
    let input = core::meeting_parts::inputs(&root).join(&id);
    fs::write(
        input.join("quick-title.json"),
        br#"{"title":"Constructor title"}"#,
    )
    .unwrap();
    let check_date = chrono::NaiveDate::from_ymd_opt(2026, 12, 1).unwrap();
    use sidenote::core::daily_check::{CheckContent, DailyCheck, KbSnapshot};
    let report = DailyCheck {
        schema_version: 2,
        date: check_date,
        runner: "Synthetic fixture".into(),
        prompt_bytes: 0,
        elapsed_seconds: 0.0,
        meeting_count: 1,
        task_count: 0,
        kb: KbSnapshot {
            revision: "synthetic".into(),
            captured_at: String::new(),
            path: Default::default(),
            stale: false,
        },
        warnings: Vec::new(),
        memory_updated: false,
        content: CheckContent::default(),
    };
    fs::create_dir_all(root.join("checks")).unwrap();
    fs::write(
        root.join(format!("checks/{check_date}.json")),
        serde_json::to_vec(&report).unwrap(),
    )
    .unwrap();
    let store = core::memory::MemoryStore::new(root.clone());
    store.stage_proposals(&[]).unwrap();

    let mut state = State::new();
    state.selected = Some(id.clone());
    state.config.features.people = false;
    state.config.features.memory = true;
    state.config.features.daily_check = true;
    fs::write(
        input.join("quick-title.json"),
        br#"{"title":"Startup snapshot title"}"#,
    )
    .unwrap();
    state.check.date = None;
    state.check.report = None;
    let worker_options = state.refresh_options();
    assert_eq!(worker_options.check_date, None);
    let (send, wake) = mpsc::channel();
    let handle = start_when(
        Arc::new(move || {
            let _ = send.send(());
        }),
        worker_options,
        || true,
    );
    state.scan_tx = Some(handle.clone());
    state.check.refresh();
    assert_eq!(state.check.date, Some(check_date));

    let result = snapshot(&handle, &wake);
    store.stage_proposals(&[]).unwrap();
    state.apply_event(Event::Refreshed(result));
    assert_eq!(
        state.current().unwrap().title,
        "Startup snapshot title",
        "the first startup snapshot was rejected instead of applied"
    );
    super::super::isolated_process::acknowledge_pass();
}

#[test]
fn unchanged_refresh_keeps_catalog_without_raw_comparisons() {
    if super::super::isolated_process::run(
        "SIDENOTE_REFRESH_STAMPS_TEST",
        std::thread::current().name().unwrap(),
        |_| {},
    ) {
        return;
    }
    crate::test_paths::isolate();
    let folder = core::meetings_dir().join("1800000000000-1");
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("english-summary.json"),
        r#"{"title":"Workshop"}"#,
    )
    .unwrap();
    fs::write(
        folder.join("english-transcript.md"),
        "Workshop notes".repeat(1024),
    )
    .unwrap();
    let mut state = State::new();
    let options = state.refresh_options();
    let scan = || Result {
        transcript: None,
        generation: core::mutation_generation(),
        options,
        data: Some(Box::new(Data::read(options))),
    };
    state.apply_event(Event::Refreshed(scan()));
    let transcript = state.meetings[0].transcript_raw.as_ptr();
    assert!(!state.meetings[0].transcript_raw.is_empty());
    RAW_COMPARISONS.with(|count| count.set(0));
    state.apply_event(Event::Refreshed(scan()));
    assert_eq!(RAW_COMPARISONS.with(std::cell::Cell::get), 0);
    assert_eq!(state.meetings[0].transcript_raw.as_ptr(), transcript);
    state.meetings[0].lines = core::parse_transcript("Local edit").into();
    state.meetings[0].transcript_raw = "Local edit".into();
    state.apply_event(Event::Refreshed(scan()));
    assert_eq!(RAW_COMPARISONS.with(std::cell::Cell::get), 1);
    assert_ne!(state.meetings[0].transcript_raw, "Local edit");
    fs::write(
        folder.join("english-transcript.md"),
        "Revised workshop notes",
    )
    .unwrap();
    state.apply_event(Event::Refreshed(scan()));
    assert!(
        state.meetings[0]
            .transcript_raw
            .contains("Revised workshop notes")
    );
    super::super::isolated_process::acknowledge_pass();
}

#[test]
fn transcript_refresh_rejects_old_recordings_and_closes_during_read() {
    if super::super::isolated_process::run(
        "SIDENOTE_TRANSCRIPT_REFRESH_TEST",
        std::thread::current().name().unwrap(),
        |_| {},
    ) {
        return;
    }
    crate::test_paths::isolate();
    let id = "1700000000000-1";
    let folder = core::meetings_dir().join(id);
    fs::create_dir_all(&folder).unwrap();
    let manifest = folder.join("manifest.json");
    fs::write(&manifest, b"{").unwrap();
    let mut state = State::new();
    state.meetings = vec![super::super::perf_meeting(
        id.into(),
        "Orchid".into(),
        chrono::Local::now(),
        Default::default(),
    )];
    state.selected = Some(id.into());
    let options = state.refresh_options();
    let (start, started) = mpsc::channel();
    let (enter, entered) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let (send, wake) = mpsc::channel();
    let timeout = Duration::from_secs(2);
    let handle = start_worker_with_reader(
        Arc::new(move || {
            let _ = send.send(());
        }),
        options,
        || true,
        watch::Roots::current(),
        WatcherSource::Native,
        move || started.recv_timeout(timeout).unwrap(),
        move |meeting| {
            let status = core::retranscribe::recording_status(meeting);
            if enter.send(()).is_ok() {
                released.recv_timeout(timeout).unwrap();
            }
            status
        },
    );
    state.scan_tx = Some(handle.clone());
    handle.watch([Some(id), None]);
    start.send(()).unwrap();
    entered.recv_timeout(timeout).unwrap();
    fs::write(
        &manifest,
        br#"{"sidenote_live_only":true,"status":"interrupted"}"#,
    )
    .unwrap();
    release.send(()).unwrap();
    let slot = handle.slot.clone();
    let delivered = || {
        let deadline = Instant::now() + timeout;
        loop {
            wake.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap();
            if let Some(result) = slot.lock().unwrap().take() {
                return result;
            }
        }
    };
    let mut failed = delivered();
    failed.data = None;
    state.apply_event(Event::Refreshed(failed));
    assert_eq!(
        state.transcribe.status,
        Some((id.into(), Default::default()))
    );
    handle.invalidate();
    handle.request(options);
    entered.recv_timeout(timeout).unwrap();
    handle.watch([Some(id), Some("1700000000000-2")]);
    handle.watch([Some(id), None]);
    release.send(()).unwrap();
    let mut stale = delivered();
    assert_eq!(
        stale.transcript.as_ref().unwrap().status.live_only,
        Some(false)
    );
    assert_eq!(
        stale.transcript.as_ref().unwrap().status.interruption,
        Some(core::notes::queue::MISSING_AUDIO)
    );
    stale.data = None;
    state.apply_event(Event::Refreshed(stale));
    assert_eq!(
        state.transcribe.status,
        Some((id.into(), Default::default()))
    );
    handle.invalidate();
    handle.request(options);
    entered.recv_timeout(timeout).unwrap();
    drop(handle);
    drop(state);
    release.send(()).unwrap();
    assert_eq!(delivered().transcript.unwrap().meeting, id);
    super::super::isolated_process::acknowledge_pass();
}
