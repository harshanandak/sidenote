use meetings_tools::{Access, ToolScope};
use serde_json::{Value, json};
use sidenote::core::agent_tools;
use sidenote::mcp::cli::call_json;
use std::fs;
use std::path::Path;

mod common;
use common::Scoped;

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn meeting(folder: &Path, title: &str, canary: &str, project: Option<&str>) {
    fs::create_dir_all(folder).unwrap();
    write(
        &folder.join("manifest.json"),
        r#"{"status":"complete","created_at_ms":1767225600000,"ended_at_ms":1767229200000}"#,
    );
    write(
        &folder.join("english-summary.json"),
        &json!({"title":title,"people":["Alex Chen"],"context":[canary],
            "topics":[{"title":"Decisions","points":[{"type":"decided","text":"Ship the beta","who":"Alex Chen","at":["00:01"]}]}],
            "todo":[{"id":"first","task":"Send release","title":"Send release","description":"Include changelog","owner":"A C","status":"todo","at":["00:02"]}]})
        .to_string(),
    );
    write(
        &folder.join("english-transcript.md"),
        "[00:01:00.000] Alex_Chen (English): We should ship the beta.\n[00:02:00.000] Maya (English): I will send the release.\n",
    );
    write(&folder.join("notes.md"), "Synthetic typed notes\n");
    if let Some(project) = project {
        write(
            &folder.join("tasks.json"),
            &json!({"meeting_project":project,"tasks":[{"i":0,"project":project,"mine":true}]})
                .to_string(),
        );
    }
}

fn fixture() -> Scoped {
    let scoped = common::scoped();
    let state = sidenote::core::state_dir();
    let meetings = sidenote::core::meetings_dir();
    meeting(
        &meetings.join("100-1"),
        "Alpha review",
        "CANARY_ALPHA",
        Some("Launch"),
    );
    meeting(&meetings.join("200-1"), "Beta review", "CANARY_BETA", None);
    write(
        &state.join("projects.json"),
        r#"{"projects":["Launch"],"meeting_projects":{"100-1":"Launch"}}"#,
    );
    write(
        &state.join("teams.json"),
        r#"{"teams":[{"name":"Design","members":["Alex Chen"],"aliases":{"A C":"Alex Chen"}}]}"#,
    );
    sidenote::core::TaskStore::new(state.clone())
        .update_org("org-1", |org| {
            org.name = "Acme".into();
            org.domains = vec!["acme.example".into()];
            org.notes = "CANARY_ORG".into();
        })
        .unwrap();
    let alex_key = sidenote::core::people::key("Alex Chen");
    write(
        &state.join("companies.json"),
        &json!({"catalog":{"records":{"org-1":{"id":"org-1","name":"Acme","domain":"acme.example","aliases":[],"notes":"CANARY_ORG"}},"people":{alex_key:{"company_id":"org-1","email":"alex@acme.example"}},"migrated":true},"undo":null}).to_string(),
    );
    write(
        &state.join("config.json"),
        r#"{"version":1,"features":{"memory":true,"daily_check":true,"people":true,"projects":true,"tasks":true},"notes":{}}"#,
    );
    scoped
}

fn data(result: &Value) -> &Value {
    &result["data"]
}

#[test]
fn transcript_slice_returns_timed_lines_with_citations_and_loads_one_transcript() {
    let _tmp = fixture();
    let before = agent_tools::transcript_slice_loads();
    let result = agent_tools::call(
        "transcript_slice",
        json!({"id":"100-1","from_ms":0,"to_ms":90000}),
    )
    .unwrap();
    let lines = data(&result)["lines"].as_array().unwrap();
    assert_eq!(lines.len(), 1, "{result}");
    assert_eq!(lines[0]["at_ms"], 60000);
    assert_eq!(lines[0]["speaker"], "Alex Chen");
    assert!(lines[0]["text"].as_str().unwrap().contains("ship the beta"));
    assert_eq!(lines[0]["citation"], "[[100-1@00:01:00]]");
    assert_eq!(
        agent_tools::transcript_slice_loads() - before,
        1,
        "exactly one transcript load"
    );

    let speaker = agent_tools::call(
        "transcript_slice",
        json!({"id":"100-1","from_ms":0,"to_ms":200000,"speaker":"maya"}),
    )
    .unwrap();
    let lines = data(&speaker)["lines"].as_array().unwrap();
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0]["speaker"], "Maya");
    assert_eq!(lines[0]["at_ms"], 120000);

    assert!(
        agent_tools::call(
            "transcript_slice",
            json!({"id":"100-1","from_ms":200000,"to_ms":100})
        )
        .is_err(),
        "inverted range is rejected"
    );
    assert!(
        agent_tools::call(
            "transcript_slice",
            json!({"id":"missing","from_ms":0,"to_ms":100})
        )
        .unwrap_err()
        .contains("Meeting not found")
    );
}

/// Project scope includes fixture 100-1 in Launch and excludes fixture 200-1. A
/// meeting-scoped client cannot read another meeting. Under a matching meeting scope no
/// catalog scan is needed and exactly one transcript loads.
#[test]
fn transcript_slice_is_scoped_fail_closed() {
    let _tmp = fixture();
    let alpha = sidenote::core::areas::project_id("Launch");
    let scoped = Access::scoped(ToolScope::Project(alpha));
    let inside = call_json(
        "transcript_slice",
        json!({"id":"100-1","from_ms":0,"to_ms":200000}),
        &scoped,
    )
    .unwrap();
    assert_eq!(data(&inside)["lines"].as_array().unwrap().len(), 2);
    let outside = call_json(
        "transcript_slice",
        json!({"id":"200-1","from_ms":0,"to_ms":200000}),
        &scoped,
    )
    .unwrap_err();
    assert!(outside.contains("Meeting not found"), "{outside}");
    let meeting_scope = Access::scoped(ToolScope::Meeting("100-1".into()));
    assert!(
        call_json(
            "transcript_slice",
            json!({"id":"200-1","from_ms":0,"to_ms":10}),
            &meeting_scope
        )
        .is_err()
    );
    let before = agent_tools::transcript_slice_loads();
    call_json(
        "transcript_slice",
        json!({"id":"100-1","from_ms":0,"to_ms":200000}),
        &meeting_scope,
    )
    .unwrap();
    assert_eq!(agent_tools::transcript_slice_loads() - before, 1);
}

#[test]
fn scoped_get_meeting_loads_one_meeting_and_matches_the_catalog_result() {
    let _tmp = fixture();
    let access = Access::scoped(ToolScope::Project(sidenote::core::areas::project_id(
        "Launch",
    )));
    let args = json!({"id":"100-1"});
    let parts = sidenote::core::state_dir().join("local/meeting-parts/100-1.json");
    write(&parts, "{");
    let cataloged = call_json("get_meeting", args.clone(), &access).unwrap();
    fs::remove_file(&parts).unwrap();
    let meetings_before = agent_tools::get_meeting_loads();
    let catalogs_before = agent_tools::catalog_loads();
    let direct = call_json("get_meeting", args, &access).unwrap();
    assert_eq!(agent_tools::get_meeting_loads() - meetings_before, 1);
    assert_eq!(agent_tools::catalog_loads() - catalogs_before, 0);
    assert_eq!(direct, cataloged);
}

#[test]
fn scoped_get_meeting_out_of_scope_and_unknown_ids_are_indistinguishable() {
    let _tmp = fixture();
    let access = Access::scoped(ToolScope::Project(sidenote::core::areas::project_id(
        "Launch",
    )));
    let missing = "Meeting not found. Use search_meetings or list_meetings to obtain an id.";
    for id in ["200-1", "missing"] {
        let error = call_json("get_meeting", json!({"id":id}), &access).unwrap_err();
        assert_eq!(error, missing);
    }
}

#[test]
fn scoped_get_meeting_deleted_meeting_keeps_not_found_and_scope_errors() {
    let _tmp = fixture();
    write(
        &sidenote::core::state_dir().join("local/deleted-meeting-ids.json"),
        r#"{"100-1":"test"}"#,
    );
    let other = Access::scoped(ToolScope::Meeting("200-1".into()));
    let missing = "Meeting not found. Use search_meetings or list_meetings to obtain an id.";
    for id in ["100-1", "missing"] {
        let error = call_json("get_meeting", json!({"id":id}), &other).unwrap_err();
        assert_eq!(error, missing);
    }
    let own = Access::scoped(ToolScope::Meeting("100-1".into()));
    let error = call_json("get_meeting", json!({"id":"100-1"}), &own).unwrap_err();
    assert_eq!(error, "That scope could not be found.");
}

#[test]
fn scoped_get_meeting_merged_meeting_keeps_the_catalog_result() {
    let _tmp = fixture();
    let state = sidenote::core::state_dir();
    let folder = state.join("local/meeting-inputs/300-1");
    meeting(&folder, "Split", "split", None);
    write(&state.join("local/meeting-parts/300-1.json"),&json!({"id":"300-1","parts":[{"id":"100-1","started_ms":1767225600000_i64,"duration_ms":180000}]}).to_string());
    let access = Access::scoped(ToolScope::Meeting("300-1".into()));
    let meetings_before = agent_tools::get_meeting_loads();
    let catalogs_before = agent_tools::catalog_loads();
    let result = call_json("get_meeting", json!({"id":"300-1"}), &access).unwrap();
    assert_eq!(data(&result)["id"], "300-1");
    assert_eq!(data(&result)["summary"]["title"], "Split");
    assert_eq!(agent_tools::get_meeting_loads() - meetings_before, 0);
    assert_eq!(agent_tools::catalog_loads() - catalogs_before, 1);
}

#[test]
fn scoped_get_meeting_peer_meeting_loads_it_with_peer_metadata() {
    let _tmp = fixture();
    meeting(
        &sidenote::core::peers_dir().join("peer-device/400-1"),
        "Peer review",
        "CANARY_PEER",
        None,
    );
    let access = Access::scoped(ToolScope::Meeting("400-1".into()));
    let args = json!({"id":"400-1"});
    let parts = sidenote::core::state_dir().join("local/meeting-parts/400-1.json");
    write(&parts, "{");
    let cataloged = call_json("get_meeting", args.clone(), &access).unwrap();
    fs::remove_file(&parts).unwrap();
    let meetings_before = agent_tools::get_meeting_loads();
    let catalogs_before = agent_tools::catalog_loads();
    let result = call_json("get_meeting", args, &access).unwrap();
    assert_eq!(data(&result)["metadata"]["peer"], true);
    assert_eq!(data(&result)["metadata"]["device"], "peer-device");
    assert_eq!(agent_tools::get_meeting_loads() - meetings_before, 1);
    assert_eq!(agent_tools::catalog_loads() - catalogs_before, 0);
    assert_eq!(result, cataloged);
}

/// Bare meeting ids fetch as meetings.
#[test]
fn search_and_fetch_roundtrip_across_kinds() {
    let _tmp = fixture();
    let result = agent_tools::call("search", json!({"query":"alpha"})).unwrap();
    let items = data(&result)["items"].as_array().unwrap();
    assert!(
        items
            .iter()
            .any(|item| item["kind"] == "meeting" && item["id"] == "meeting:100-1"),
        "{result}"
    );
    assert!(data(&result)["nextSince"].is_string());
    assert!(data(&result)["revision"].is_string());

    let people = agent_tools::call("search", json!({"query":"alex","kinds":["person"]})).unwrap();
    let items = data(&people)["items"].as_array().unwrap();
    assert!(
        items.iter().any(|item| item["id"].as_str().unwrap()
            == format!("person:{}", sidenote::core::people::key("Alex Chen"))),
        "{people}"
    );

    let orgs =
        agent_tools::call("search", json!({"query":"acme","kinds":["organization"]})).unwrap();
    let items = data(&orgs)["items"].as_array().unwrap();
    assert!(
        items.iter().any(|item| item["id"] == "organization:org-1"),
        "{orgs}"
    );

    let projects =
        agent_tools::call("search", json!({"query":"launch","kinds":["project"]})).unwrap();
    assert!(
        data(&projects)["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == "project:Launch"),
        "{projects}"
    );

    let tasks = agent_tools::call("search", json!({"query":"release","kinds":["task"]})).unwrap();
    let items = data(&tasks)["items"].as_array().unwrap();
    let task = items
        .iter()
        .find(|item| item["kind"] == "task")
        .unwrap_or_else(|| panic!("{tasks}"));
    let fetched = agent_tools::call("fetch", json!({"id": task["id"].as_str().unwrap()})).unwrap();
    assert_eq!(data(&fetched)["kind"], "task", "{fetched}");

    let meeting = agent_tools::call("fetch", json!({"id":"meeting:100-1"})).unwrap();
    let text = data(&meeting)["text"].as_str().unwrap();
    assert!(text.contains("ship the beta"), "{meeting}");
    assert!(text.contains("Alpha review"));
    let bare = agent_tools::call("fetch", json!({"id":"100-1"})).unwrap();
    assert_eq!(data(&bare)["kind"], "meeting");
    assert!(data(&meeting)["revision"].is_string());
}

#[test]
fn search_is_scoped() {
    let _tmp = fixture();
    let alpha = sidenote::core::areas::project_id("Launch");
    let scoped = Access::scoped(ToolScope::Project(alpha));
    let result = call_json("search", json!({"query":"canary"}), &scoped).unwrap();
    let items = data(&result)["items"].as_array().unwrap();
    assert!(
        items.iter().any(|item| item["id"] == "meeting:100-1"),
        "{result}"
    );
    assert!(
        !items.iter().any(|item| item["id"] == "meeting:200-1"),
        "out-of-scope meeting must not appear: {result}"
    );
    let fetched = call_json("fetch", json!({"id":"meeting:200-1"}), &scoped).unwrap_err();
    assert!(fetched.contains("Meeting not found"), "{fetched}");
}

#[test]
fn people_off_hides_search_and_denies_card_and_fetch() {
    let _tmp = fixture();
    let path = sidenote::core::state_dir().join("config.json");
    let mut config: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    config["features"]["people"] = json!(false);
    write(&path, &config.to_string());
    let results = agent_tools::call("search", json!({"query":"alex","kinds":["person"]})).unwrap();
    assert_eq!(data(&results)["items"], json!([]));
    let id = format!("person:{}", sidenote::core::people::key("Alex Chen"));
    let error = agent_tools::call("list_teams", json!({})).unwrap_err();
    assert!(error.contains("People is off"));
    assert_eq!(
        agent_tools::call("card", json!({"kind":"person","id":id})).unwrap_err(),
        error
    );
    assert_eq!(
        agent_tools::call("fetch", json!({"id":id})).unwrap_err(),
        error
    );
}

#[test]
fn cards_cover_all_kinds() {
    let _tmp = fixture();
    let meeting = agent_tools::call("card", json!({"kind":"meeting","id":"100-1"})).unwrap();
    let card = data(&meeting);
    assert_eq!(card["title"], "Alpha review", "{meeting}");
    assert_eq!(card["counts"]["decisions"], 1);
    assert_eq!(card["counts"]["participants"], 1);
    assert_eq!(card["project"], "Launch");
    assert_eq!(card["citations"][0], "[[100-1]]");

    let person = agent_tools::call(
        "card",
        json!({"kind":"person","id":sidenote::core::people::key("Alex Chen")}),
    )
    .unwrap();
    let card = data(&person);
    assert_eq!(card["name"], "Alex Chen", "{person}");
    assert_eq!(card["organization"], "Acme");
    assert_eq!(card["email"], "alex@acme.example");
    assert!(card["counts"]["meetings"].as_u64().unwrap() >= 2);

    let org = agent_tools::call("card", json!({"kind":"organization","id":"org-1"})).unwrap();
    let card = data(&org);
    assert_eq!(card["name"], "Acme", "{org}");
    assert_eq!(card["domain"], "acme.example");
    assert_eq!(card["counts"]["people"], 1);

    let project = agent_tools::call("card", json!({"kind":"project","id":"Launch"})).unwrap();
    let card = data(&project);
    assert_eq!(card["counts"]["meetings"], 1, "{project}");
    assert_eq!(card["counts"]["openTasks"], 1);

    let tasks = agent_tools::call("list_tasks", json!({})).unwrap();
    let id = data(&tasks)["items"][0]["id"].as_str().unwrap().to_owned();
    let task = agent_tools::call("card", json!({"kind":"task","id":id})).unwrap();
    assert_eq!(data(&task)["title"], "Send release", "{task}");
    assert_eq!(data(&task)["meeting"]["id"], "100-1");

    let tools = serde_json::to_value(sidenote::mcp::tools()).unwrap();
    let tool = tools
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "card")
        .unwrap();
    let schema = &tool["outputSchema"]["properties"]["data"]["anyOf"][0];
    for result in [&meeting, &person, &org, &project, &task] {
        for key in data(result).as_object().unwrap().keys() {
            assert!(
                schema["properties"].get(key).is_some() || schema["additionalProperties"] == true,
                "undeclared {key} in {result}"
            );
        }
    }

    assert!(agent_tools::call("card", json!({"kind":"meeting","id":"missing"})).is_err());
    assert!(agent_tools::call("card", json!({"kind":"alien","id":"x"})).is_err());
}

/// Conditional retrieval is scope-sensitive and covers meetings and transcript slices.
///
/// A different scope yields a different revision, so a foreign token never matches.
/// `get_meeting` and the new reads carry revisions too. A future `since` hides every
/// meeting; a past one keeps them.
#[test]
fn conditional_reads_short_circuit_and_since_filters_lists() {
    let _tmp = fixture();
    let first = agent_tools::call("list_meetings", json!({})).unwrap();
    let revision = data(&first)["revision"].as_str().unwrap().to_owned();
    assert!(!revision.is_empty());
    assert!(data(&first)["nextSince"].is_string(), "{first}");

    let repeat = agent_tools::call("list_meetings", json!({"if_revision": revision})).unwrap();
    assert_eq!(data(&repeat)["notModified"], true, "{repeat}");
    assert_eq!(data(&repeat)["revision"], json!(revision));
    assert!(data(&repeat).get("items").is_none());

    let alpha = sidenote::core::areas::project_id("Launch");
    let scoped = Access::scoped(ToolScope::Project(alpha));
    let other = call_json("list_meetings", json!({}), &scoped).unwrap();
    assert_ne!(data(&other)["revision"].as_str().unwrap(), revision);
    let mismatched = call_json("list_meetings", json!({"if_revision": revision}), &scoped).unwrap();
    assert!(
        data(&mismatched).get("notModified").is_none(),
        "{mismatched}"
    );

    let meeting = agent_tools::call("get_meeting", json!({"id":"100-1"})).unwrap();
    let meeting_revision = data(&meeting)["revision"].as_str().unwrap().to_owned();
    let cached = agent_tools::call(
        "get_meeting",
        json!({"id":"100-1","if_revision":meeting_revision}),
    )
    .unwrap();
    assert_eq!(data(&cached)["notModified"], true);
    let slice = agent_tools::call(
        "transcript_slice",
        json!({"id":"100-1","from_ms":0,"to_ms":10}),
    )
    .unwrap();
    assert!(data(&slice)["revision"].is_string(), "{slice}");

    let empty =
        agent_tools::call("list_meetings", json!({"since":"2999-01-01T00:00:00Z"})).unwrap();
    assert_eq!(
        data(&empty)["items"].as_array().unwrap().len(),
        0,
        "{empty}"
    );
    assert_eq!(
        data(&empty)["nextSince"].as_str().unwrap(),
        "2999-01-01T00:00:00.000Z"
    );
    let full = agent_tools::call("list_meetings", json!({"since":"2000-01-01T00:00:00Z"})).unwrap();
    assert_eq!(data(&full)["items"].as_array().unwrap().len(), 2);
    assert!(agent_tools::call("list_meetings", json!({"since":"not a date"})).is_err());
}

#[test]
fn new_tools_return_identical_json_through_mcp_and_cli_paths() {
    let _tmp = fixture();
    for (name, arguments) in [
        (
            "transcript_slice",
            json!({"id":"100-1","from_ms":0,"to_ms":200000}),
        ),
        ("card", json!({"kind":"meeting","id":"100-1"})),
        ("search", json!({"query":"alpha"})),
        ("fetch", json!({"id":"meeting:100-1"})),
    ] {
        let mcp = agent_tools::call(name, arguments.clone()).unwrap();
        let cli = call_json(name, arguments, &Access::local_all()).unwrap();
        assert_eq!(mcp, cli, "{name}");
    }
}

#[test]
fn project_limits_directory_and_linked_people() {
    let _tmp = fixture();
    let state = sidenote::core::state_dir();
    let access = Access::scoped(ToolScope::Project(sidenote::core::areas::project_id(
        "Launch",
    )));
    let call = |tool, args| agent_tools::call_with_access(tool, args, &access).unwrap();
    let path = state.join("companies.json");
    let mut companies: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    sidenote::core::TaskStore::new(state.clone())
        .update_org("hidden", |org| org.name = "Hidden".into())
        .unwrap();
    companies["catalog"]["records"]["hidden"] =
        json!({"id":"hidden","name":"Hidden","notes":"private","aliases":[]});
    for (name, org) in [("Hidden Guest", "hidden"), ("Private Guest", "org-1")] {
        companies["catalog"]["people"][sidenote::core::people::key(name)] =
            json!({"company_id":org,"email":"private@example.org"});
    }
    write(&path, &companies.to_string());
    write(
        &state.join("projects.json"),
        r#"{"projects":["Launch","Secret"],"meeting_projects":{"100-1":"Launch","200-1":"Secret"}}"#,
    );
    write(
        &sidenote::core::meetings_dir().join("200-1/english-summary.json"),
        r#"{"title":"Beta","people":["Hidden Guest","Private Guest"]}"#,
    );
    let result = call(
        "search",
        json!({"query":"hidden","kinds":["organization","person"]}),
    );
    assert_eq!(data(&result)["items"], json!([]));
    let org = call("card", json!({"kind":"organization","id":"org-1"}));
    assert_eq!(data(&org)["counts"]["people"], 1);
    assert!(!org.to_string().contains("private"));
    for (kind, id) in [
        ("organization", "hidden"),
        ("person", &sidenote::core::people::key("Hidden Guest")),
        ("project", "Secret"),
    ] {
        for tool in ["card", "fetch"] {
            let args = |id: &str| {
                if tool == "card" {
                    json!({"kind":kind,"id":id})
                } else {
                    json!({"id":format!("{kind}:{id}")})
                }
            };
            agent_tools::call(tool, args(id)).unwrap();
            let error = |id| agent_tools::call_with_access(tool, args(id), &access).unwrap_err();
            assert_eq!(error(id), error("missing"));
        }
    }
}

#[test]
fn scoped_search_pages_keep_the_scope_and_full_row_key() {
    let _tmp = fixture();
    let access = Access::scoped(ToolScope::Meeting("100-1".into()));
    let args = json!({"query":"a","kinds":["person","organization","project"],"limit":1});
    let first = agent_tools::call_with_access("search", args.clone(), &access).unwrap();
    let mut page = first;
    let mut ids = std::collections::BTreeSet::new();
    loop {
        assert!(ids.insert(data(&page)["items"][0]["id"].as_str().unwrap().to_owned()));
        let Some(cursor) = data(&page)["nextCursor"].as_str() else {
            break;
        };
        let mut next = args.clone();
        next["cursor"] = json!(cursor);
        for other in [
            Access::scoped(ToolScope::Meeting("200-1".into())),
            Access::local_all(),
        ] {
            assert!(
                agent_tools::call_with_access("search", next.clone(), &other)
                    .unwrap_err()
                    .contains("Cursor filters differ")
            );
        }
        page = agent_tools::call_with_access("search", next, &access).unwrap();
    }
    assert_eq!(ids.len(), 3);
}

#[test]
fn task_override_advances_list_and_search() {
    let _tmp = fixture();
    let since = chrono::Utc::now();
    let path = sidenote::core::state_dir().join("task-overrides.json");
    write(
        &path,
        r#"{"tasks":{"100-1":{"0":{"title":"Revised release"}}}}"#,
    );
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(2))
        .unwrap();
    for (tool, args) in [
        ("list_tasks", json!({"since":since.to_rfc3339()})),
        (
            "search",
            json!({"query":"Revised","kinds":["task"],"since":since.to_rfc3339()}),
        ),
    ] {
        let result = agent_tools::call(tool, args).unwrap();
        assert!(
            data(&result)["items"]
                .to_string()
                .contains("Revised release"),
            "{result}"
        );
    }
}

#[test]
fn conditional_pages_preserve_cursor_identity() {
    let _tmp = fixture();
    let mut args = json!({"limit":1});
    for page in 0..2 {
        let result = agent_tools::call("list_meetings", args.clone()).unwrap();
        let mut repeat = args.clone();
        repeat["if_revision"] = data(&result)["revision"].clone();
        let cached = agent_tools::call("list_meetings", repeat).unwrap();
        assert_eq!(data(&cached)["notModified"], true, "{cached}");
        if page == 0 {
            args["cursor"] = json!(data(&result)["nextCursor"].as_str().unwrap());
        }
    }
}

#[test]
fn split_transcript_uses_linked_parts() {
    let _tmp = fixture();
    let state = sidenote::core::state_dir();
    let folder = state.join("local/meeting-inputs/300-1");
    meeting(&folder, "Split", "split", None);
    fs::remove_file(folder.join("english-transcript.md")).unwrap();
    write(&state.join("local/meeting-parts/300-1.json"),&json!({"id":"300-1","parts":[{"id":"100-1","started_ms":1767225600000_i64,"duration_ms":180000}]}).to_string());
    let args = json!({"id":"300-1","from_ms":0,"to_ms":90000});
    for access in [
        Access::local_all(),
        Access::scoped(ToolScope::Meeting("300-1".into())),
    ] {
        let result = call_json("transcript_slice", args.clone(), &access).unwrap();
        assert_eq!(
            data(&result)["lines"][0]["citation"],
            "[[300-1@00:01:00]]",
            "{result}"
        );
    }
    assert!(
        call_json(
            "transcript_slice",
            args,
            &Access::scoped(ToolScope::Meeting("200-1".into()))
        )
        .is_err()
    );
}

#[test]
fn proposal_decision_advances_since() {
    let _fixture = fixture();
    let staged = agent_tools::call(
        "propose_memory",
        json!({"text":"Remember launch","reason":"planning","source_meeting_id":"100-1"}),
    )
    .unwrap();
    let id = data(&staged)["id"].as_str().unwrap();
    let args = json!({"scope":"proposals","since":chrono::Utc::now().to_rfc3339()});
    let read = || agent_tools::call("get_memory", args.clone()).unwrap();
    assert_eq!(data(&read())["items"], json!([]));
    sidenote::core::memory::MemoryStore::default()
        .reject_proposal(id)
        .unwrap();
    assert_eq!(data(&read())["items"][0]["id"], id);
}

#[test]
fn catalog_outputs_validate_on_first_and_conditional_reads() {
    let _tmp = fixture();
    let state = sidenote::core::state_dir();
    write(
        &state.join("checks/2026-11-13.json"),
        r#"{"date":"2026-11-13","runner":"synthetic","prompt_bytes":0,"elapsed_seconds":0,"meeting_count":1,"task_count":1,"kb":{"revision":"synthetic","captured_at":"synthetic","path":"synthetic","stale":false},"warnings":[],"memory_updated":false,"findings":[],"memory_proposals":[]}"#,
    );

    let catalog = meetings_tools::catalog();
    let mut seen = std::collections::BTreeSet::new();
    let mut check = |name: &'static str, mut args: Value| {
        seen.insert(name);
        let spec = catalog.iter().find(|t| t.name == name).unwrap();
        let input = jsonschema::validator_for(&spec.input_schema).unwrap();
        if matches!(
            name,
            "list_meetings"
                | "search_meetings"
                | "list_tasks"
                | "list_teams"
                | "get_memory"
                | "list_projects"
                | "search"
        ) {
            args["since"] = json!("2000-01-01T00:00:00Z");
        }
        let validator = jsonschema::validator_for(&spec.output_schema).unwrap();
        let run = |args| {
            input
                .validate(&args)
                .unwrap_or_else(|e| panic!("{name}: {e} at {}", e.instance_path()));
            let result = agent_tools::call(name, args).unwrap_or_else(|e| panic!("{name}: {e:?}"));
            validator
                .validate(&result)
                .unwrap_or_else(|e| panic!("{name}: {e} at {}", e.instance_path()));
            result
        };
        let result = run(args.clone());
        if !matches!(name, "propose_memory" | "propose_task") {
            let revision = data(&result)["revision"].as_str().unwrap();
            args["if_revision"] = json!(revision);
            assert_eq!(
                data(&run(args)),
                &json!({"notModified":true,"revision":revision}),
                "{name}"
            );
        }
        result
    };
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

    for (name, args) in cases {
        check(name, args);
    }
    check(
        "propose_task",
        json!({"title":"Synthetic task","source_meeting_id":"100-1","reason":"Synthetic review"}),
    );
    check(
        "transcript_slice",
        json!({"id":"100-1","from_ms":0,"to_ms":200000}),
    );
    for (kind, query) in [
        ("meeting", "Alpha"),
        ("person", "Alex"),
        ("organization", "Acme"),
        ("project", "Launch"),
        ("task", "Send release"),
    ] {
        let hits = check("search", json!({"query":query,"kinds":[kind]}));
        let id = data(&hits)["items"][0]["id"].as_str().unwrap();
        let bare = id.strip_prefix(&format!("{kind}:")).unwrap();
        let card = check("card", json!({"kind":kind,"id":id}));
        assert_eq!(card, check("card", json!({"kind":kind,"id":bare})));
        let fetched = check("fetch", json!({"id":id}));
        if kind != "meeting" {
            assert!(data(&fetched)["card"].is_object());
        }
    }
    write(
        &state.join("config.json"),
        r#"{"version":1,"features":{"memory":true,"daily_check":true,"people":true,"projects":true,"tasks":true},"notes":{},"live_transcript_for_agents":true}"#,
    );
    let live = sidenote::core::meetings_dir().join("1800000000000-1");
    write(&live.join("manifest.json"), r#"{"status":"recording"}"#);
    write(
        &live.join("transcript.rolling.ndjson"),
        "{\"start_ms\":1000,\"text\":\"Synthetic live line\"}\n",
    );
    check("live_transcript", json!({"last_seconds":60}));
    assert_eq!(seen.len(), catalog.len());
    assert!(agent_tools::call("card", json!({"kind":"meeting","id":"person:100-1"})).is_err());
}

#[test]
fn organization_search_and_card_follow_store_edits() {
    let _tmp = fixture();
    let store = sidenote::core::TaskStore::new(sidenote::core::state_dir());
    store
        .update_org("org-1", |org| {
            org.name = "Renamed".into();
            org.domains = vec!["new.example".into(), "second.example".into()];
            org.aliases = vec!["Alternate".into()];
            org.notes = "Updated notes".into();
        })
        .unwrap();
    for query in ["Renamed", "second.example", "Alternate", "Updated notes"] {
        let hits =
            agent_tools::call("search", json!({"query":query,"kinds":["organization"]})).unwrap();
        assert_eq!(data(&hits)["items"][0]["title"], "Renamed", "{hits}");
    }
    let result = agent_tools::call("card", json!({"kind":"organization","id":"org-1"})).unwrap();
    let card = data(&result);
    assert_eq!(card["name"], "Renamed");
    assert_eq!(card["domains"], json!(["new.example", "second.example"]));
    assert_eq!(card["aliases"], json!(["Alternate"]));
    assert_eq!(card["notes"], "Updated notes");
}

#[test]
fn daily_check_withholds_missing_meeting_evidence() {
    let _tmp = fixture();
    let state = sidenote::core::state_dir();
    write(
        &state.join("checks/2026-11-13.json"),
        r#"{"date":"2026-11-13","runner":"synthetic","prompt_bytes":0,"elapsed_seconds":0,"meeting_count":1,"task_count":1,"kb":{"revision":"synthetic","captured_at":"synthetic","path":"synthetic","stale":false},"warnings":[],"memory_updated":false,"findings":[{"kind":"duplicate_task","severity":"low","title":"withheld task","subject_refs":["task:200-1:0"],"explanation":"test","evidence":["[[100-1]]"]},{"kind":"duplicate_task","severity":"low","title":"visible","subject_refs":["task:100-1:0"],"explanation":"test","evidence":["[[100-1]]"]},{"kind":"duplicate_task","severity":"low","title":"withheld","explanation":"test","evidence":["[[100-1]]","[[999-1]]"]}],"memory_proposals":[]}"#,
    );

    let access = Access::scoped(ToolScope::Meeting("100-1".into()));
    let report = call_json("get_daily_check", json!({"date":"2026-11-13"}), &access)
        .unwrap()
        .to_string();
    assert!(report.contains("visible"), "{report}");
    assert!(!report.contains("withheld"), "{report}");
}

#[test]
fn project_journal_advances_since() {
    let _tmp = fixture();
    let store = sidenote::core::TaskStore::new(sidenote::core::state_dir());
    for name in ["Added", "Renamed"] {
        let since = chrono::Utc::now().to_rfc3339();
        if name == "Added" {
            store.add_project(name).unwrap();
        } else {
            store.rename_project("Added", name).unwrap();
        }
        let result = agent_tools::call("list_projects", json!({"since":since})).unwrap();
        assert!(result.to_string().contains(name), "{result}");
    }
}

#[test]
fn direct_access_rejects_foreign_workspaces_and_hidden_recordings() {
    let _tmp = fixture();
    let args = json!({"id":"100-1","from_ms":0,"to_ms":90000});
    for mut access in [
        Access::local_all(),
        Access::scoped(ToolScope::Meeting("100-1".into())),
    ] {
        access.workspace = meetings_domain::ids::Id::from_key(b"foreign");
        assert!(call_json("list_meetings", json!({}), &access).is_err());
        assert!(call_json("transcript_slice", args.clone(), &access).is_err());
    }
    write(
        &sidenote::core::state_dir().join("local/recording-guard/100-1.json"),
        r#"{"short":true,"kept":false,"detected_at":1}"#,
    );
    let before = agent_tools::transcript_slice_loads();
    assert!(
        call_json(
            "transcript_slice",
            args,
            &Access::scoped(ToolScope::Meeting("100-1".into()))
        )
        .is_err()
    );
    assert_eq!(before, agent_tools::transcript_slice_loads());
}

#[test]
fn scoped_warnings_and_uncited_proposals_fail_closed() {
    let _tmp = fixture();
    write(
        &sidenote::core::meetings_dir().join("200-1/english-summary.json"),
        "{",
    );
    let list = |a| call_json("list_meetings", json!({}), &a).unwrap()["warnings"].to_string();
    assert!(list(Access::local_all()).contains("200-1"));
    assert!(!list(Access::scoped(ToolScope::Meeting("100-1".into()))).contains("200-1"));
    for scope in [ToolScope::None, ToolScope::Project("retired".into())] {
        assert!(
            call_json(
                "propose_memory",
                json!({"text":"Remember launch","reason":"planning"}),
                &Access::scoped(scope)
            )
            .is_err()
        );
    }
}

#[test]
fn scoped_daily_check_excludes_global_diagnostics_and_foreign_references() {
    let _tmp = fixture();
    let summary = sidenote::core::meetings_dir().join("200-1/english-summary.json");
    write(
        &summary,
        &fs::read_to_string(&summary)
            .unwrap()
            .replace("Send release", "Private task"),
    );
    let visible = json!({"kind":"duplicate_task","severity":"low","title":"visible",
        "explanation":"test","evidence":["[[100-1]]"],
        "action":{"kind":"mark_done","meeting_id":"100-1","todo_index":0,"expected_task":"Send release","value":true}});
    let mut findings = vec![visible.clone()];
    for patch in [
        json!({"action":{"kind":"mark_done","meeting_id":"200-1","todo_index":0,"expected_task":"Private task","value":true}}),
        json!({"subject_refs":["task:200-1:0"]}),
        json!({"subject_keys":["task:200-1:0@hash"]}),
        json!({"evidence_keys":["[[200-1]]"]}),
        json!({"material_state":"[[200-1]]"}),
        json!({"explanation":"[[200-1@00:01:00]]"}),
        json!({"title":"[[200-1]]"}),
        json!({"action":{"kind":"note","meeting_id":"100-1","todo_index":0,"expected_task":"Send release","value":"[[200-1]]"}}),
    ] {
        let mut finding = visible.clone();
        finding
            .as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        findings.push(finding);
    }
    let mut stale = visible.clone();
    stale["action"]["expected_task"] = json!("Old title");
    findings.push(stale.clone());
    stale["action"]["expected_task"] = json!("Old title [[200-1]]");
    findings.push(stale);
    let warnings = ["Could not read meeting 200-1"];
    let report = json!({"date":"2026-11-13","runner":"synthetic","prompt_bytes":123,"elapsed_seconds":1,
        "meeting_count":2,"task_count":2,"kb":{"revision":"synthetic","captured_at":"synthetic","path":"synthetic","stale":false},
        "warnings":warnings,"coverage":{"meeting_count":2,"task_count":2,"kb_revision":"x","kb_captured_at":"x","warnings":warnings},
        "memory_updated":false,"findings":findings,"summary":"Private task"});
    write(
        &sidenote::core::state_dir().join("checks/2026-11-13.json"),
        &report.to_string(),
    );
    let read_report = |access: Access| {
        let result = call_json("get_daily_check", json!({"date":"2026-11-13"}), &access).unwrap();
        serde_json::from_str::<Value>(data(&result)["report"]["text"].as_str().unwrap()).unwrap()
    };
    let owner = read_report(Access::local_all());
    assert_eq!(
        owner["findings"][1]["action"]["expected_task"],
        "Private task"
    );
    let scoped = read_report(Access::scoped(ToolScope::Meeting("100-1".into())));
    assert_eq!(scoped["findings"].as_array().unwrap().len(), 2);
    assert_eq!(scoped["findings"][0], owner["findings"][0]);
    assert_eq!(scoped["findings"][1]["title"], "visible");
    assert!(scoped["findings"][1]["action"].is_null());
    for section in [&scoped, &scoped["coverage"]] {
        assert_eq!(section["warnings"], json!([]));
        assert_eq!(section["meeting_count"], 0);
        assert_eq!(section["task_count"], 0);
    }
    for forbidden in ["200-1", "Private task"] {
        assert!(!scoped.to_string().contains(forbidden), "{scoped}");
    }
}

#[test]
fn stored_contact_discovery_respects_scope() {
    let _tmp = fixture();
    let path = sidenote::core::state_dir().join("companies.json");
    let mut companies: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let key = sidenote::core::people::key("Hidden Guest");
    companies["catalog"]["people"][&key] =
        json!({"company_id":"org-1","email":"private@example.org"});
    write(&path, &companies.to_string());
    let id = format!("person:{key}");
    let scoped = Access::scoped(ToolScope::Meeting("100-1".into()));
    let args = json!({"query":"hidden","kinds":["person"]});
    assert_eq!(
        data(&agent_tools::call("search", args.clone()).unwrap())["items"][0]["id"],
        id
    );
    assert_eq!(
        data(&call_json("search", args, &scoped).unwrap())["items"],
        json!([])
    );
    for (tool, args) in [
        ("card", json!({"kind":"person","id":id})),
        ("fetch", json!({"id":id})),
    ] {
        agent_tools::call(tool, args.clone()).unwrap();
        assert!(call_json(tool, args, &scoped).is_err());
    }
}

#[test]
fn blank_memory_query_returns_visible_proposals() {
    let _tmp = fixture();
    agent_tools::call(
        "propose_memory",
        json!({"text":"Remember launch","reason":"planning","source_meeting_id":"100-1"}),
    )
    .unwrap();
    let read = |args| data(&agent_tools::call("get_memory", args).unwrap())["items"].clone();
    let all = read(json!({"scope":"proposals"}));
    assert!(!all.as_array().unwrap().is_empty());
    assert_eq!(read(json!({"scope":"proposals","query":"  \t "})), all);
}

#[test]
fn checkpoint_is_fixed_until_the_last_page() {
    let _tmp = fixture();
    let first = agent_tools::call("list_meetings", json!({"limit":1})).unwrap();
    assert!(data(&first).get("nextSince").is_none());
    let before = chrono::Utc::now();
    std::thread::sleep(std::time::Duration::from_millis(15));
    for id in ["100-1", "200-1"] {
        write(
            &sidenote::core::meetings_dir().join(id).join("notes.md"),
            "later",
        );
    }
    let last = agent_tools::call(
        "list_meetings",
        json!({"limit":1,"cursor":data(&first)["nextCursor"]}),
    )
    .unwrap();
    let stamp = data(&last)["nextSince"].as_str().unwrap();
    assert!(chrono::DateTime::parse_from_rfc3339(stamp).unwrap() <= before);
    let delta = agent_tools::call("list_meetings", json!({"since":stamp})).unwrap();
    assert_eq!(data(&delta)["items"].as_array().unwrap().len(), 2);
}

#[test]
fn submillisecond_file_and_empty_checkpoint_round_trip() {
    let _tmp = fixture();
    let path = sidenote::core::meetings_dir().join("100-1/notes.md");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    let at = std::time::UNIX_EPOCH + std::time::Duration::new(now.as_secs() + 1, 123_456_700);
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(at)
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1150));
    let first = agent_tools::call("list_meetings", json!({})).unwrap();
    let stamp = &data(&first)["nextSince"];
    let empty = agent_tools::call("list_meetings", json!({"since":stamp})).unwrap();
    assert_eq!(data(&empty)["items"], json!([]));
    assert_eq!(&data(&empty)["nextSince"], stamp);
    let exact = "2999-01-01T00:00:00.123456789Z";
    let empty = agent_tools::call("list_meetings", json!({"since":exact})).unwrap();
    assert_eq!(data(&empty)["nextSince"], exact);
}

#[test]
fn search_only_returns_changed_entities() {
    let _tmp = fixture();
    for (kind, query) in [
        ("person", "Alex"),
        ("organization", "Acme"),
        ("project", "Launch"),
    ] {
        let search = |since: &str| {
            agent_tools::call(
                "search",
                json!({"query":query,"kinds":[kind],"since":since}),
            )
            .unwrap()
        };
        let first = search("2000-01-01T00:00:00Z");
        assert!(
            !data(&first)["items"].as_array().unwrap().is_empty(),
            "{first}"
        );
        assert_eq!(
            data(&search(data(&first)["nextSince"].as_str().unwrap()))["items"],
            json!([])
        );
    }
    let store = sidenote::core::TaskStore::default();
    let since = chrono::Utc::now().to_rfc3339();
    store
        .update_org("org-1", |org| org.name = "Changed org".into())
        .unwrap();
    store.add_project("Changed project").unwrap();
    for kind in ["organization", "project"] {
        let result = agent_tools::call(
            "search",
            json!({"query":"Changed","kinds":[kind],"since":since}),
        )
        .unwrap();
        assert_eq!(
            data(&result)["items"].as_array().unwrap().len(),
            1,
            "{result}"
        );
        assert_ne!(data(&result)["nextSince"], since);
    }
}

#[test]
fn ticking_a_task_advances_search_and_list() {
    let _tmp = fixture();
    let since = chrono::Utc::now().to_rfc3339();
    sidenote::core::StateStore::default()
        .set_tick("100-1", "Send release", true)
        .unwrap();
    for (tool, args) in [
        ("list_tasks", json!({"since":since,"status":"all"})),
        (
            "search",
            json!({"query":"Send release","kinds":["task"],"since":since}),
        ),
    ] {
        let result = agent_tools::call(tool, args).unwrap();
        assert!(
            data(&result)["items"].to_string().contains("Send release"),
            "{result}"
        );
        assert_ne!(data(&result)["nextSince"], since);
    }
}

#[test]
fn migrated_memory_uses_matched_record_and_proposal_times() {
    let _tmp = fixture();
    let store = sidenote::core::memory::MemoryStore::default();
    store
        .accept_migration(&store.preview_migration().unwrap().source_fingerprint)
        .unwrap();
    let staged = agent_tools::call(
        "propose_memory",
        json!({"text":"Remember launch","reason":"planning","source_meeting_id":"100-1"}),
    )
    .unwrap();
    let id = data(&staged)["id"].as_str().unwrap();
    let since = chrono::Utc::now().to_rfc3339();
    store.accept_proposal(id).unwrap();
    let proposals =
        agent_tools::call("get_memory", json!({"scope":"proposals","since":since})).unwrap();
    assert_eq!(data(&proposals)["items"][0]["id"], id);
    assert_ne!(data(&proposals)["nextSince"], since);
    let record = store
        .snapshot()
        .unwrap()
        .0
        .records
        .into_iter()
        .find(|r| r.text.as_deref() == Some("Remember launch"))
        .unwrap();
    let since = chrono::Utc::now().to_rfc3339();
    store.edit_record(&record.id, "Edited launch").unwrap();
    for scope in ["company", "records"] {
        let result = agent_tools::call(
            "get_memory",
            json!({"scope":scope,"query":"Edited launch","since":since}),
        )
        .unwrap();
        assert!(
            data(&result)["items"].to_string().contains("Edited launch"),
            "{result}"
        );
        assert_ne!(data(&result)["nextSince"], since);
    }
    let since = chrono::Utc::now().to_rfc3339();
    sidenote::core::TaskStore::default()
        .add_project("Memory project")
        .unwrap();
    let company =
        agent_tools::call("get_memory", json!({"scope":"company","since":since})).unwrap();
    assert!(
        !data(&company)["items"].as_array().unwrap().is_empty(),
        "{company}"
    );
}

#[test]
fn project_store_edits_resend_tasks_and_scoped_reads_ignore_outside_activity() {
    let _tmp = fixture();
    let since = chrono::Utc::now().to_rfc3339();
    sidenote::core::TaskStore::default()
        .add_project("Renamed later")
        .unwrap();
    let tasks = agent_tools::call("list_tasks", json!({"since":since,"status":"all"})).unwrap();
    assert!(
        !data(&tasks)["items"].as_array().unwrap().is_empty(),
        "{tasks}"
    );
    let scoped = Access::scoped(ToolScope::Meeting("100-1".into()));
    let future = "2999-01-01T00:00:00.000Z";
    let all = call_json("list_projects", json!({}), &scoped).unwrap();
    let later = call_json("list_projects", json!({"since":future}), &scoped).unwrap();
    assert_eq!(data(&later)["items"], data(&all)["items"]);
    assert_eq!(data(&later)["nextSince"], future);
}

#[test]
fn unticking_a_task_advances_since() {
    let _tmp = fixture();
    let store = sidenote::core::StateStore::default();
    store.set_tick("100-1", "Send release", true).unwrap();
    let args = |since: &str| json!({"since":since,"status":"all"});
    let first = agent_tools::call("list_tasks", args("2000-01-01T00:00:00Z")).unwrap();
    let checkpoint = data(&first)["nextSince"].as_str().unwrap().to_owned();
    std::thread::sleep(std::time::Duration::from_millis(15));
    store.set_tick("100-1", "Send release", false).unwrap();
    let reopened = agent_tools::call("list_tasks", args(checkpoint.as_str())).unwrap();
    assert!(
        data(&reopened)["items"]
            .to_string()
            .contains("Send release"),
        "{reopened}"
    );
}

#[test]
fn conflict_copy_of_projects_advances_since() {
    let _tmp = fixture();
    let since = chrono::Utc::now().to_rfc3339();
    std::thread::sleep(std::time::Duration::from_millis(15));
    write(
        &sidenote::core::state_dir().join("projects.sync-conflict-20261219-laptop.json"),
        r#"{"projects":["Sibling"],"meeting_projects":{}}"#,
    );
    let result = agent_tools::call("list_projects", json!({"since":since})).unwrap();
    assert!(
        data(&result)["items"].to_string().contains("Sibling"),
        "{result}"
    );
}

#[test]
fn undone_proposal_decision_advances_since() {
    let _tmp = fixture();
    let staged = agent_tools::call(
        "propose_memory",
        json!({"text":"Remember launch","reason":"planning","source_meeting_id":"100-1"}),
    )
    .unwrap();
    let id = data(&staged)["id"].as_str().unwrap().to_owned();
    let store = sidenote::core::memory::MemoryStore::default();
    let since = chrono::Utc::now().to_rfc3339();
    store.reject_proposal(&id).unwrap();
    let decided =
        agent_tools::call("get_memory", json!({"scope":"proposals","since":since})).unwrap();
    let checkpoint = data(&decided)["nextSince"].as_str().unwrap().to_owned();
    let read = || {
        agent_tools::call(
            "get_memory",
            json!({"scope":"proposals","since":checkpoint}),
        )
        .unwrap()
    };
    assert_eq!(data(&read())["items"], json!([]));
    let decision = store
        .snapshot()
        .unwrap()
        .0
        .events
        .into_iter()
        .rev()
        .find(|e| {
            e.proposal_id.as_deref() == Some(id.as_str())
                && e.undo.is_some()
                && e.undone_at.is_none()
        })
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(15));
    store.undo_event(&decision.record_id, &decision.at).unwrap();
    assert_eq!(data(&read())["items"][0]["id"], id);
}

fn meeting_with_people(folder: &Path, title: &str, people: &[&str]) {
    fs::create_dir_all(folder).unwrap();
    write(
        &folder.join("manifest.json"),
        r#"{"status":"complete","created_at_ms":1767225600000,"ended_at_ms":1767229200000}"#,
    );
    write(
        &folder.join("english-summary.json"),
        &json!({"title":title,"people":people,"context":[],"topics":[],"todo":[]}).to_string(),
    );
    write(&folder.join("english-transcript.md"), "");
    write(&folder.join("notes.md"), "Synthetic typed notes\n");
}

#[test]
fn person_card_resolves_local_teams_alias_company_email_and_meetings() {
    let _tmp = common::scoped();
    let state = sidenote::core::state_dir();
    let meetings = sidenote::core::meetings_dir();
    write(
        &state.join("config.json"),
        r#"{"version":1,"features":{"memory":false,"daily_check":true,"people":true,"projects":true,"tasks":true},"notes":{}}"#,
    );
    write(
        &state.join("teams.json"),
        r#"{"teams":[{"name":"Core","members":["Sam Knight"],"aliases":{"Sam K":"Sam Knight"}}]}"#,
    );
    meeting_with_people(&meetings.join("300-1"), "Alpha", &["Sam Knight"]);
    meeting_with_people(&meetings.join("400-1"), "Beta", &["Sam K"]);
    sidenote::core::TaskStore::new(state.clone())
        .update_org("org-1", |org| {
            org.name = "Acme".into();
        })
        .unwrap();
    let companies_path = state.join("companies.json");
    write(
        &companies_path,
        &json!({
            "catalog": {
                "records": {
                    "org-1": {"id":"org-1","name":"Acme","domain":null,"aliases":[],"notes":""}
                },
                "people": {
                    sidenote::core::people::key("Sam K"): {"company_id":"org-1","email":"sam@acme.example"}
                },
                "migrated": true
            },
            "undo": null
        })
        .to_string(),
    );
    let before_bytes = fs::read(&companies_path).unwrap();

    let knight = agent_tools::call(
        "card",
        json!({"kind":"person","id":sidenote::core::people::key("Sam Knight")}),
    )
    .unwrap();
    let card = data(&knight);
    assert_eq!(card["id"], "sam knight", "{knight}");
    assert_eq!(card["name"], "Sam Knight", "{knight}");
    assert_eq!(card["organization"], "Acme", "{knight}");
    assert_eq!(card["email"], "sam@acme.example", "{knight}");
    assert_eq!(card["counts"]["meetings"], 2, "{knight}");

    let alias = agent_tools::call(
        "card",
        json!({"kind":"person","id":sidenote::core::people::key("Sam K")}),
    )
    .unwrap();
    let alias_card = data(&alias);
    assert_eq!(alias_card["id"], "sam knight", "{alias}");
    assert_eq!(alias_card["name"], "Sam Knight", "{alias}");
    assert_eq!(alias_card["organization"], "Acme", "{alias}");
    assert_eq!(alias_card["email"], "sam@acme.example", "{alias}");
    assert_eq!(alias_card["counts"]["meetings"], 2, "{alias}");

    assert_eq!(fs::read(&companies_path).unwrap(), before_bytes);
}

#[test]
fn person_card_scoped_and_alias_only_round_trip() {
    let _tmp = common::scoped();
    let state = sidenote::core::state_dir();
    let meetings = sidenote::core::meetings_dir();
    write(
        &state.join("config.json"),
        r#"{"version":1,"features":{"memory":false,"daily_check":true,"people":true,"projects":true,"tasks":true},"notes":{}}"#,
    );
    write(
        &state.join("teams.json"),
        r#"{"teams":[{"name":"Core","members":["Sam Knight"],"aliases":{"Sam K":"Sam Knight"}}]}"#,
    );
    meeting_with_people(&meetings.join("300-1"), "Alpha", &["Sam K"]);
    sidenote::core::TaskStore::new(state.clone())
        .update_org("org-1", |org| {
            org.name = "Acme".into();
        })
        .unwrap();
    write(
        &state.join("companies.json"),
        &json!({
            "catalog": {
                "records": {
                    "org-1": {"id":"org-1","name":"Acme","domain":null,"aliases":[],"notes":""}
                },
                "people": {
                    sidenote::core::people::key("Sam K"): {"company_id":"org-1","email":"sam@acme.example"}
                },
                "migrated": true
            },
            "undo": null
        })
        .to_string(),
    );

    let by_alias = agent_tools::call("card", json!({"kind":"person","id":"sam k"})).unwrap();
    let returned_id = data(&by_alias)["id"].as_str().unwrap().to_owned();
    assert_eq!(returned_id, "sam knight", "{by_alias}");
    let by_returned_id =
        agent_tools::call("card", json!({"kind":"person","id":returned_id})).unwrap();
    assert_eq!(data(&by_returned_id), data(&by_alias));

    sidenote::core::TaskStore::new(state.clone())
        .update_org("org-2", |org| {
            org.name = "Beta".into();
        })
        .unwrap();
    write(
        &state.join("companies.json"),
        &json!({
            "catalog": {
                "records": {
                    "org-1": {"id":"org-1","name":"Acme","domain":null,"aliases":[],"notes":""},
                    "org-2": {"id":"org-2","name":"Beta","domain":null,"aliases":[],"notes":""}
                },
                "people": {
                    sidenote::core::people::key("Sam K"): {"company_id":"org-1","email":"sam@acme.example"},
                    sidenote::core::people::key("Sam Knight"): {"company_id":"org-2","email":"secret@beta.example"}
                },
                "migrated": true
            },
            "undo": null
        })
        .to_string(),
    );

    let scoped = Access::scoped(ToolScope::Meeting("300-1".into()));
    let hidden =
        agent_tools::call_with_access("card", json!({"kind":"person","id":"sam k"}), &scoped)
            .unwrap();
    assert_eq!(data(&hidden)["id"], "sam k", "{hidden}");
    assert_eq!(data(&hidden)["name"], "Sam K", "{hidden}");
    assert_eq!(data(&hidden)["organization"], "Acme", "{hidden}");
    assert_eq!(data(&hidden)["email"], "sam@acme.example", "{hidden}");
    let again =
        agent_tools::call_with_access("card", json!({"kind":"person","id":"sam k"}), &scoped)
            .unwrap();
    assert_eq!(data(&again), data(&hidden));
}
