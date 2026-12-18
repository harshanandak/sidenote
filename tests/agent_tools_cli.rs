use meetings_tools::Access;
use serde_json::{Value, json};
use sidenote::core::{agent_tools, configure_paths};
use std::fs;
use std::path::Path;

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn fixture() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path().join("state");
    let meetings = tmp.path().join("meetings");
    let peers = tmp.path().join("peers");
    let folder = meetings.join("100-1");
    fs::create_dir_all(&folder).unwrap();
    write(
        &folder.join("manifest.json"),
        r#"{"status":"complete","created_at_ms":1767225600000,"ended_at_ms":1767229200000}"#,
    );
    write(
        &folder.join("english-summary.json"),
        r#"{"title":"Synthetic workshop","people":["Alex Chen"],"context":["Release planning"],"topics":[{"title":"Decisions","points":[{"type":"decided","text":"Ship the beta","who":"Alex Chen","at":["00:01"]}]}],"todo":[{"id":"first","task":"Send release","title":"Send release","description":"Include changelog","owner":"A C","status":"todo","at":["00:02"]}]}"#,
    );
    write(
        &folder.join("english-transcript.md"),
        "[00:01:00.000] Alex Chen (English): We should ship the beta.\n[00:02:00.000] Maya (English): I will send the release.\n",
    );
    write(&folder.join("notes.md"), "Synthetic typed notes\n");
    write(
        &folder.join("tasks.json"),
        r#"{"meeting_project":"Launch","tasks":[{"i":0,"project":"Launch","mine":true}]}"#,
    );
    write(
        &state.join("projects.json"),
        r#"{"projects":["Launch"],"meeting_projects":{"100-1":"Launch"}}"#,
    );
    write(
        &state.join("teams.json"),
        r#"{"teams":[{"name":"Design","members":["Alex Chen"],"aliases":{"A C":"Alex Chen"}}]}"#,
    );
    write(
        &state.join("memory/records.json"),
        r#"{"schema_version":1,"records":[{"id":"synthetic-memory","type":"story","text":"Synthetic initial memory","project":"Launch","people":[],"sources":[{"type":"meeting","reference":"[[100-1]]"}],"first_seen":null,"last_confirmed":null,"status":"active","basis":"owner_confirmed","supersedes":null,"updated_at":"2030-01-01T00:00:00Z","source_fingerprint":"synthetic","source_fingerprints":[]}],"proposals":[],"events":[],"migration":{"version":1,"source_path":"memory/company.md","fingerprint":"synthetic","accepted_at":"2030-01-01T00:00:00Z"}}"#,
    );
    write(
        &state.join("checks/2026-11-13.json"),
        r#"{"date":"2026-11-13","runner":"synthetic","prompt_bytes":0,"elapsed_seconds":0,"meeting_count":1,"task_count":1,"kb":{"revision":"synthetic","captured_at":"synthetic","path":"synthetic","stale":false},"warnings":[],"memory_updated":false,"findings":[],"memory_proposals":[]}"#,
    );
    write(
        &state.join("config.json"),
        r#"{"version":1,"features":{"memory":true,"daily_check":true,"people":true,"projects":true,"tasks":true},"notes":{}}"#,
    );
    fs::create_dir_all(&peers).unwrap();
    configure_paths(&[
        "--data-dir".into(),
        state.into_os_string(),
        "--meetings-dir".into(),
        meetings.into_os_string(),
        "--peers-dir".into(),
        peers.into_os_string(),
    ])
    .unwrap();
    tmp
}

#[test]
fn all_legacy_tools_return_identical_json_through_mcp_and_cli_paths() {
    let _tmp = fixture();
    fn snapshot(root: &Path) -> std::collections::BTreeMap<std::path::PathBuf, Vec<u8>> {
        let mut files = std::collections::BTreeMap::new();
        for entry in fs::read_dir(root).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                files.extend(snapshot(&path));
                files.insert(path, vec![]);
            } else {
                files.insert(path.clone(), fs::read(path).unwrap());
            }
        }
        files
    }
    let state = _tmp.path().join("state");
    let before = snapshot(&state);
    sidenote::mcp::cli::call_json(
        "get_memory",
        json!({"scope":"proposals"}),
        &Access::local_all(),
    )
    .unwrap();
    assert_eq!(before, snapshot(&state));
    let cases: [(&str, Value); 9] = [
        ("list_meetings", json!({})),
        ("search_meetings", json!({"query":"beta"})),
        ("get_meeting", json!({"id":"100-1"})),
        ("list_tasks", json!({})),
        ("list_teams", json!({})),
        ("get_memory", json!({"scope":"records"})),
        ("list_projects", json!({})),
        ("get_daily_check", json!({"date":"2026-11-13"})),
        (
            "propose_memory",
            json!({"text":"Synthetic proposal","source_meeting_id":"100-1","reason":"Synthetic review"}),
        ),
    ];
    for (name, arguments) in cases {
        let mcp = agent_tools::call(name, arguments.clone()).unwrap();
        let cli = sidenote::mcp::cli::call_json(name, arguments, &Access::local_all()).unwrap();
        assert_eq!(mcp, cli, "{name}");
    }

    let arguments = json!({"unknown": true});
    let mcp_error = agent_tools::call("list_meetings", arguments.clone()).unwrap_err();
    let cli_error = sidenote::mcp::cli::call_json("list_meetings", arguments, &Access::local_all())
        .unwrap_err();
    assert_eq!(mcp_error, cli_error);
    assert!(mcp_error.contains("Invalid arguments"), "{mcp_error}");
}

#[test]
fn folder_overrides_and_read_only_discovery() {
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path().join("state");
    let meetings = tmp.path().join("meetings");
    let peers = tmp.path().join("peers");
    write(
        &meetings.join("100-1/english-summary.json"),
        r#"{"title":"Override fixture"}"#,
    );
    for args in [
        vec!["tools", "--json"],
        vec!["tool", "list_meetings", "--schema"],
        vec!["tool", "list_meetings", "--json"],
    ] {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_sidenote"))
            .arg("--data-dir")
            .arg(&state)
            .args(&args)
            .arg("--meetings-dir")
            .arg(&meetings)
            .arg("--peers-dir")
            .arg(&peers)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        if args.last() == Some(&"--json") && args[0] == "tool" {
            assert!(value.to_string().contains("Override fixture"), "{value}");
        }
        assert!(!state.join("config.json").exists());
    }
}
