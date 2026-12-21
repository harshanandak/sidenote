use meetings_tools::{Access, ToolScope};
use serde_json::{Value, json};
use sidenote::core::{agent_tools, areas};
use sidenote::mcp::cli::call_json;
use std::fs;
use std::path::Path;

mod common;
use common::Scoped;

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn meeting(folder: &Path, title: &str, canary: &str) {
    fs::create_dir_all(folder).unwrap();
    write(
        &folder.join("manifest.json"),
        r#"{"status":"complete","created_at_ms":1767225600000,"ended_at_ms":1767229200000}"#,
    );
    write(
        &folder.join("english-summary.json"),
        &json!({"title":title,"context":[canary]}).to_string(),
    );
    write(
        &folder.join("english-transcript.md"),
        &format!("[00:01:00.000] Alex (English): {canary}\n"),
    );
}

fn fixture() -> (Scoped, String, String) {
    fixture_with_alpha_status("active")
}

fn fixture_with_alpha_status(alpha_status: &str) -> (Scoped, String, String) {
    let scoped = common::scoped();
    let state = sidenote::core::state_dir();
    let meetings = sidenote::core::meetings_dir();
    meeting(&meetings.join("100-1"), "Alpha review", "CANARY_ALPHA");
    meeting(&meetings.join("200-1"), "Beta review", "CANARY_BETA");
    let alpha = areas::project_id("Alpha");
    let beta = areas::project_id("Beta");
    let project = |id: &str, name: &str, status: &str| json!({"schema_version":1,"id":id,"name":name,"area_id":null,"status":status,"converted_to":null});
    write(
        &state.join("projects.json"),
        &json!({
            "projects":["Alpha","Beta"],
            "meeting_projects":{"100-1":"Alpha","200-1":"Beta"},
            format!("area-project:{alpha}"): project(&alpha, "Alpha", alpha_status),
            format!("area-project:{beta}"): project(&beta, "Beta", "active"),
        })
        .to_string(),
    );
    let record = |id: &str, project: &str, source: &str, text: &str| {
        json!({"id":id,"type":"story","text":text,"project":project,"people":[],
            "sources":[{"type":"meeting","reference":source}],
            "first_seen":null,"last_confirmed":null,"status":"active","basis":"owner_confirmed",
            "supersedes":null,"updated_at":"2030-01-01T00:00:00Z","source_fingerprint":"synthetic",
            "source_fingerprints":[]})
    };
    write(
        &state.join("memory/records.json"),
        &json!({"schema_version":1,"records":[
            record("mem-alpha","Alpha","[[100-1]]","CANARY_MEM_ALPHA"),
            record("mem-beta","Beta","[[200-1]]","CANARY_MEM_BETA"),
        ],"proposals":[],"events":[],"migration":{"version":1,"source_path":"memory/company.md","fingerprint":"synthetic","accepted_at":"2030-01-01T00:00:00Z"}}).to_string(),
    );
    write(
        &state.join("config.json"),
        r#"{"version":1,"features":{"memory":true,"daily_check":true,"people":true,"projects":true,"tasks":true},"notes":{}}"#,
    );
    (scoped, alpha, beta)
}

fn scoped(project: &str) -> Access {
    Access::scoped(ToolScope::Project(project.into()))
}

fn items(result: &Value) -> usize {
    result["data"]["items"].as_array().map_or(0, |i| i.len())
}

#[test]
fn project_scope_hides_other_projects_through_mcp_and_cli_paths() {
    let (_tmp, alpha, beta) = fixture();
    for (name, run) in [
        (
            "mcp",
            Box::new(|tool: &str, args: Value, access: &Access| {
                agent_tools::call_with_access(tool, args, access)
            }) as Box<dyn Fn(&str, Value, &Access) -> Result<Value, String>>,
        ),
        (
            "cli",
            Box::new(|tool: &str, args: Value, access: &Access| call_json(tool, args, access))
                as Box<dyn Fn(&str, Value, &Access) -> Result<Value, String>>,
        ),
    ] {
        let access = scoped(&alpha);
        let listed = run("list_meetings", json!({}), &access).unwrap();
        assert_eq!(items(&listed), 1, "{name}");
        assert!(
            listed["data"]["items"][0]["title"]
                .as_str()
                .unwrap()
                .contains("Alpha"),
            "{name}: {listed}"
        );
        let searched = run("search_meetings", json!({"query":"CANARY"}), &access).unwrap();
        assert_eq!(items(&searched), 1, "{name}");
        assert!(
            items(&run("search_meetings", json!({"query":"CANARY_BETA"}), &access).unwrap()) == 0,
            "{name}"
        );
        assert!(
            run("get_meeting", json!({"id":"200-1"}), &access).is_err(),
            "{name}: out-of-scope meeting must share the not-found error"
        );
        assert!(
            run("get_meeting", json!({"id":"missing"}), &access).is_err(),
            "{name}"
        );
        assert!(
            run("get_meeting", json!({"id":"100-1"}), &access).is_ok(),
            "{name}"
        );
        let other = run("get_meeting", json!({"id":"200-1"}), &access).unwrap_err();
        let missing = run("get_meeting", json!({"id":"missing"}), &access).unwrap_err();
        assert_eq!(other, missing, "{name}: errors must be indistinguishable");
        let projects = run("list_projects", json!({}), &access).unwrap();
        let text = projects.to_string();
        assert!(
            text.contains("Alpha") && !text.contains("Beta"),
            "{name}: {text}"
        );
        let memory = run("get_memory", json!({"scope":"records"}), &access).unwrap();
        let text = memory.to_string();
        assert!(
            text.contains("CANARY_MEM_ALPHA") && !text.contains("CANARY_MEM_BETA"),
            "{name}: {text}"
        );
        let wrong_beta = scoped(&beta);
        let beta_listed = run("list_meetings", json!({}), &wrong_beta).unwrap();
        assert_eq!(items(&beta_listed), 1, "{name}");
        assert!(
            beta_listed["data"]["items"][0]["title"]
                .as_str()
                .unwrap()
                .contains("Beta"),
            "{name}"
        );
    }
}

#[test]
fn scoped_proposals_require_an_in_scope_source_meeting() {
    let (_tmp, alpha, _beta) = fixture();
    let access = scoped(&alpha);
    for path in [
        (|access: &Access| {
            agent_tools::call_with_access(
                "propose_memory",
                json!({"text":"synthetic scoped proposal","reason":"synthetic","source_meeting_id":"200-1"}),
                access,
            )
        }) as fn(&Access) -> Result<Value, String>,
        (|access: &Access| {
            call_json(
                "propose_memory",
                json!({"text":"synthetic scoped proposal","reason":"synthetic","source_meeting_id":"200-1"}),
                access,
            )
        }) as fn(&Access) -> Result<Value, String>,
    ] {
        let error = path(&access).unwrap_err();
        assert!(
            error.contains("Source meeting not found"),
            "out-of-scope sources must fail like missing ones: {error}"
        );
    }
}

#[test]
fn cursors_are_bound_to_scope_and_revision() {
    let (_tmp, alpha, beta) = fixture();
    let first = agent_tools::call_with_access("list_meetings", json!({"limit":1}), &scoped(&alpha))
        .unwrap();
    let cursor = first["data"]["nextCursor"].as_str();
    if let Some(cursor) = cursor {
        for access in [scoped(&beta), Access::local_all()] {
            let error = agent_tools::call_with_access(
                "list_meetings",
                json!({"limit":1,"cursor":cursor}),
                &access,
            )
            .unwrap_err();
            assert!(
                error.contains("Cursor filters differ"),
                "scope change must invalidate the cursor: {error}"
            );
        }
    }
    let unscoped = agent_tools::call("list_meetings", json!({"limit":1})).unwrap();
    if let Some(cursor) = unscoped["data"]["nextCursor"].as_str() {
        let error = agent_tools::call_with_access(
            "list_meetings",
            json!({"limit":1,"cursor":cursor}),
            &scoped(&alpha),
        )
        .unwrap_err();
        assert!(
            error.contains("Cursor filters differ"),
            "scoped reuse of an unscoped cursor must fail: {error}"
        );
    }
}

#[test]
fn deleted_unresolved_and_foreign_scopes_fail_closed() {
    let (_tmp, alpha, _beta) = fixture();
    for access in [
        Access::scoped(ToolScope::Project("project-missing".into())),
        Access::scoped(ToolScope::Meeting("404-1".into())),
        Access::scoped(ToolScope::None),
        Access {
            workspace: meetings_domain::ids::Id::<meetings_domain::entity::Workspace>::from_key(
                b"synthetic-foreign-workspace",
            ),
            scope: ToolScope::Project(alpha.clone()),
            grant_revision: None,
            capabilities: None,
        },
    ] {
        for tool in ["list_meetings", "list_tasks"] {
            assert!(
                agent_tools::call_with_access(tool, json!({}), &access).is_err(),
                "{tool} must fail closed for {access:?}"
            );
        }
    }
}

#[test]
fn retired_project_scope_fails_closed() {
    let (_tmp, alpha, _beta) = fixture_with_alpha_status("retired");
    let access = Access::scoped(ToolScope::Project(alpha));
    assert!(
        agent_tools::call_with_access("list_meetings", json!({}), &access).is_err(),
        "a retired project scope must fail closed"
    );
}

#[test]
fn all_meetings_access_is_unchanged() {
    let (_tmp, _alpha, _beta) = fixture();
    let access = Access::local_all();
    let listed = agent_tools::call_with_access("list_meetings", json!({}), &access).unwrap();
    assert_eq!(items(&listed), 2);
    assert_eq!(
        items(&agent_tools::call("list_meetings", json!({})).unwrap()),
        2
    );
    assert!(agent_tools::call_with_access("get_meeting", json!({"id":"200-1"}), &access).is_ok());
    let memory = agent_tools::call_with_access("get_memory", json!({"scope":"records"}), &access)
        .unwrap()
        .to_string();
    assert!(memory.contains("CANARY_MEM_ALPHA") && memory.contains("CANARY_MEM_BETA"));
    let projects = agent_tools::call_with_access("list_projects", json!({}), &access)
        .unwrap()
        .to_string();
    assert!(projects.contains("Alpha") && projects.contains("Beta"));
}

#[test]
fn scoped_memory_and_tasks_hide_out_of_scope_rows() {
    let (_tmp, alpha, _beta) = fixture();
    let access = scoped(&alpha);
    let tasks = agent_tools::call_with_access("list_tasks", json!({"status":"all"}), &access);
    if let Ok(tasks) = tasks {
        let text = tasks.to_string();
        assert!(
            !text.contains("200-1"),
            "task rows must not name scoped-out meetings: {text}"
        );
    }
    for memory_scope in ["company", "proposals"] {
        let result =
            agent_tools::call_with_access("get_memory", json!({"scope":memory_scope}), &access);
        if let Ok(result) = result {
            assert!(
                !result.to_string().contains("CANARY_MEM_BETA"),
                "{memory_scope} must not leak out-of-scope memory"
            );
        }
    }
}

#[test]
fn fractional_slice_bounds() {
    let _tmp = fixture();
    write(
        &sidenote::core::meetings_dir().join("100-1/english-transcript.md"),
        "[00:00:01.500] Maya (English): Hello.\n",
    );
    let slice = |from, to| {
        agent_tools::call(
            "transcript_slice",
            json!({"id":"100-1","from_ms":from,"to_ms":to}),
        )
        .unwrap()
    };
    assert_eq!(slice(1200, 1800)["data"]["lines"][0]["at_ms"], 1500);
    assert_eq!(slice(0, 1000)["data"]["lines"], json!([]));
}

#[test]
fn warm_knowledge_index_respects_meeting_grant() {
    let (_tmp, _, _) = fixture();
    let access = Access::scoped(ToolScope::Meeting("100-1".into()));
    for (tool, args) in [
        ("list_meetings", json!({})),
        ("search_meetings", json!({"query":"CANARY"})),
    ] {
        assert_eq!(items(&agent_tools::call(tool, args.clone()).unwrap()), 2);
        let result = agent_tools::call_with_access(tool, args, &access).unwrap();
        assert_eq!(items(&result), 1);
        assert_eq!(result["data"]["items"][0]["id"], "100-1");
        assert!(!result.to_string().contains("200-1"));
        assert!(!result.to_string().contains("CANARY_BETA"));
    }
    assert!(agent_tools::call_with_access("get_meeting", json!({"id":"200-1"}), &access).is_err());
}
