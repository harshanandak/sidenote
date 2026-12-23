use meetings_tools::{Access, BackendResponse, Capability, ToolBackend, ToolRequest, ToolScope};
use serde_json::{Value, json};
use sidenote::core::agent_tools;
use sidenote::mcp::cli::call_json;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

mod common;
use common::Scoped;

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn data(result: &Value) -> &Value {
    &result["data"]
}

fn item_rows(result: &Value) -> Vec<(String, String)> {
    data(result)["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| {
            (
                item["id"].as_str().unwrap().to_owned(),
                item["title"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

fn meeting(
    folder: &Path,
    title: &str,
    people: &[&str],
    context: &str,
    tasks: &[(&str, &str, &str)],
    transcript: &str,
    created_at_ms: i64,
) {
    fs::create_dir_all(folder).unwrap();
    write(
        &folder.join("manifest.json"),
        &json!({"status":"complete","created_at_ms":created_at_ms,"ended_at_ms":created_at_ms+3_600_000})
            .to_string(),
    );
    let todo: Vec<Value> = tasks
        .iter()
        .map(|(id, task, description)| {
            json!({"id":id,"task":task,"title":task,"description":description,"status":"todo","at":["00:02"]})
        })
        .collect();
    write(
        &folder.join("english-summary.json"),
        &json!({"title":title,"people":people,"context":[context],"topics":[],"todo":todo})
            .to_string(),
    );
    write(&folder.join("english-transcript.md"), transcript);
    write(&folder.join("notes.md"), "Synthetic typed notes\n");
}

/// Edits raise one process-wide counter that makes every index reload, so tests take turns.
static SERIAL: Mutex<()> = Mutex::new(());

fn fixture() -> (Scoped, MutexGuard<'static, ()>) {
    let serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let scoped = common::scoped();
    let state = sidenote::core::state_dir();
    let meetings = sidenote::core::meetings_dir();
    meeting(
        &meetings.join("100-1"),
        "Canary release",
        &["canary person"],
        "CANARY_ALPHA",
        &[
            ("first", "x9 release", "CANARY_TASK"),
            ("second", "plain followup", "no bird"),
        ],
        "[00:01:00.000] Mira_Fennick (English): transcriptonly belongs here.\n",
        1767229200000,
    );
    meeting(
        &meetings.join("200-1"),
        "लॉन्च समीक्षा",
        &["Canary Person"],
        "CANARY_INDIC",
        &[],
        "[00:01:00.000] Maya (English): ordinary peer-free words.\n",
        1767225600000,
    );
    meeting(
        &sidenote::core::peers_dir().join("peer-device/300-1"),
        "Peer review",
        &["Maya"],
        "CANARY_PEER",
        &[],
        "[00:01:00.000] Maya (English): ordinary peer words.\n",
        1767227400000,
    );
    write(
        &state.join("task-overrides.json"),
        &json!({"tasks":{"100-1":{
            "0":{"project":"Canary x9 Project"},
            "1":{"project":"Canary x9 Project"}
        }}})
        .to_string(),
    );
    sidenote::core::TaskStore::new(state.clone())
        .update_org("org-1", |org| {
            org.name = "Canary Org".into();
            org.domains = vec!["canary.example".into()];
            org.notes = "CANARY_ORG".into();
        })
        .unwrap();
    write(
        &state.join("companies.json"),
        &json!({"catalog":{"records":{"org-1":{"id":"org-1","name":"Canary Org","domain":"canary.example","aliases":[],"notes":"CANARY_ORG"}},"people":{},"migrated":true},"undo":null}).to_string(),
    );
    write(
        &state.join("config.json"),
        r#"{"version":1,"features":{"memory":true,"daily_check":true,"people":true,"projects":true,"tasks":true},"notes":{}}"#,
    );
    (scoped, serial)
}

fn x9_task_id() -> String {
    format!("100-1/{}/0", blake3::hash("x9 release".as_bytes()).to_hex())
}

#[test]
fn indexed_search_matches_fixed_catalog_expectations() {
    let _tmp = fixture();
    let result = agent_tools::call("search", json!({"query":"canary"})).unwrap();
    let task_id = x9_task_id();
    assert_eq!(
        item_rows(&result),
        vec![
            ("meeting:100-1".to_string(), "Canary release".to_string()),
            ("meeting:200-1".to_string(), "लॉन्च समीक्षा".to_string()),
            ("meeting:300-1".to_string(), "Peer review".to_string()),
            ("organization:org-1".to_string(), "Canary Org".to_string()),
            (
                "person:canary person".to_string(),
                "Canary Person".to_string()
            ),
            (
                "project:Canary x9 Project".to_string(),
                "Canary x9 Project".to_string()
            ),
            (format!("task:{task_id}"), "x9 release".to_string()),
        ]
    );
    for kind in ["meeting", "person", "organization", "project", "task"] {
        let one = agent_tools::call("search", json!({"query":"canary","kinds":[kind]})).unwrap();
        assert!(
            data(&one)["nextSince"].is_string(),
            "{kind} has no watermark: {one}"
        );
    }
    let stamp = data(&result)["nextSince"].as_str().unwrap().to_owned();
    let empty = agent_tools::call("search", json!({"query":"canary","since":stamp})).unwrap();
    assert_eq!(data(&empty)["items"], json!([]));
    assert_eq!(data(&empty)["nextSince"], json!(stamp));

    let indic = agent_tools::call("search", json!({"query":"लॉन्च"})).unwrap();
    assert_eq!(
        item_rows(&indic),
        vec![("meeting:200-1".to_string(), "लॉन्च समीक्षा".to_string())]
    );
    let short = agent_tools::call("search", json!({"query":"x9","kinds":["task"]})).unwrap();
    assert_eq!(
        item_rows(&short),
        vec![(format!("task:{task_id}"), "x9 release".to_string())]
    );
}

/// Reads twice: the first read migrates the fixture's old-format stores, which makes the index
/// stale once.
fn warm_index() {
    for _ in 0..2 {
        agent_tools::call("search", json!({"query":"canary"})).unwrap();
    }
}

#[test]
fn warm_indexed_search_and_fetch_do_not_load_catalog() {
    let _tmp = fixture();
    warm_index();
    for (tool, args) in [
        ("search", json!({"query":"canary"})),
        ("search", json!({"query":"canary","kinds":["meeting"]})),
        ("search", json!({"query":"canary","kinds":["person"]})),
        ("search", json!({"query":"canary","kinds":["organization"]})),
        ("search", json!({"query":"Canary x9","kinds":["project"]})),
        ("search", json!({"query":"x9","kinds":["task"]})),
        ("fetch", json!({"id":"meeting:100-1"})),
    ] {
        let before = agent_tools::catalog_loads();
        agent_tools::call(tool, args).unwrap();
        assert_eq!(agent_tools::catalog_loads(), before, "{tool} reloaded");
    }
}

#[test]
fn indexed_search_sees_catalog_edits_ticks_and_deletes() {
    let _tmp = fixture();
    agent_tools::call("search", json!({"query":"canary"})).unwrap();

    let summary_path = sidenote::core::meetings_dir().join("100-1/english-summary.json");
    let mut summary: Value =
        serde_json::from_str(&fs::read_to_string(&summary_path).unwrap()).unwrap();
    summary["context"]
        .as_array_mut()
        .unwrap()
        .push(json!("afteredit"));
    write(&summary_path, &summary.to_string());
    let edited =
        agent_tools::call("search", json!({"query":"afteredit","kinds":["meeting"]})).unwrap();
    assert_eq!(
        item_rows(&edited),
        vec![("meeting:100-1".to_string(), "Canary release".to_string())]
    );

    let since = chrono::Utc::now().to_rfc3339();
    sidenote::core::StateStore::default()
        .set_tick("100-1", "x9 release", true)
        .unwrap();
    let ticked = agent_tools::call(
        "search",
        json!({"query":"x9","kinds":["task"],"since":since}),
    )
    .unwrap();
    assert_eq!(item_rows(&ticked).len(), 1, "{ticked}");

    write(
        &sidenote::core::state_dir().join("local/deleted-meeting-ids.json"),
        r#"{"300-1":"test"}"#,
    );
    let after_delete =
        agent_tools::call("search", json!({"query":"canary","kinds":["meeting"]})).unwrap();
    let ids: Vec<String> = item_rows(&after_delete)
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    assert!(ids.contains(&"meeting:100-1".to_string()), "{ids:?}");
    assert!(ids.contains(&"meeting:200-1".to_string()), "{ids:?}");
    assert!(!ids.contains(&"meeting:300-1".to_string()), "{ids:?}");
}

#[test]
fn transcript_capability_filters_indexed_search_and_fetch() {
    let _tmp = fixture();
    let access = Access::local_all().with_capabilities(BTreeSet::from([Capability::MeetingsRead]));
    let backend = agent_tools::LocalBackend;
    let search = |query: &str| {
        ToolRequest::Search(meetings_tools::Search {
            query: query.into(),
            kinds: Some(vec!["meeting".into()]),
            ..Default::default()
        })
    };
    for query in ["transcriptonly", "Mira Fennick"] {
        let unrestricted = backend
            .execute(search(query), &Access::local_all())
            .unwrap();
        let BackendResponse::Rows { rows, .. } = unrestricted else {
            panic!("search returned data")
        };
        assert_eq!(rows.len(), 1, "{query}: transcript search found no hit");

        let restricted = backend.execute(search(query), &access).unwrap();
        let BackendResponse::Rows { rows, .. } = restricted else {
            panic!("search returned data")
        };
        assert!(rows.is_empty(), "{query}: transcript hit escaped: {rows:?}");
    }

    let fetched = backend
        .execute(
            ToolRequest::Fetch(meetings_tools::Fetch {
                id: "meeting:100-1".into(),
                if_revision: None,
            }),
            &access,
        )
        .unwrap();
    let BackendResponse::Data { data, .. } = fetched else {
        panic!("fetch returned rows")
    };
    let text = data["text"].as_str().unwrap();
    assert!(!text.contains("transcriptonly"), "{text}");
    assert!(text.contains("Canary release"), "{text}");
}

#[test]
fn scoped_search_and_fetch_keep_catalog_results_after_index_warmup() {
    let _tmp = fixture();
    let scoped = Access::scoped(ToolScope::Meeting("100-1".into()));
    let search_args = json!({"query":"canary"});
    let fetch_args = json!({"id":"meeting:100-1"});
    let before_search = call_json("search", search_args.clone(), &scoped).unwrap();
    let before_fetch = call_json("fetch", fetch_args.clone(), &scoped).unwrap();

    agent_tools::call("search", json!({"query":"canary"})).unwrap();
    let loads = agent_tools::catalog_loads();
    let after_search = call_json("search", search_args, &scoped).unwrap();
    assert_eq!(agent_tools::catalog_loads() - loads, 1);
    assert_eq!(after_search, before_search);

    let loads = agent_tools::catalog_loads();
    let after_fetch = call_json("fetch", fetch_args, &scoped).unwrap();
    assert_eq!(agent_tools::catalog_loads() - loads, 1);
    assert_eq!(after_fetch, before_fetch);
}

#[test]
fn feature_switches_gate_indexed_search_kinds() {
    let _tmp = fixture();
    write(
        &sidenote::core::state_dir().join("config.json"),
        r#"{"version":1,"features":{"memory":true,"daily_check":true,"people":false,"projects":false,"tasks":false},"notes":{}}"#,
    );
    let result = agent_tools::call("search", json!({"query":"canary"})).unwrap();
    assert_eq!(
        item_rows(&result),
        vec![
            ("meeting:100-1".to_string(), "Canary release".to_string()),
            ("meeting:200-1".to_string(), "लॉन्च समीक्षा".to_string()),
            ("meeting:300-1".to_string(), "Peer review".to_string()),
        ]
    );
}
