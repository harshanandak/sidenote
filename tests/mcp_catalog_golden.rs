use serde_json::Value;
use sidenote::core::configure_paths;
use std::fs;
use std::sync::OnceLock;

/// Catalog serialization with every feature on. configure_paths is process-wide,
/// so both tests share one configured fixture root kept alive for the process.
fn catalog_tools() -> Value {
    static CATALOG: OnceLock<Value> = OnceLock::new();
    CATALOG.get_or_init(|| {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/test-storage/golden");
        let _ = fs::remove_dir_all(&root);
        let state = root.join("state");
        let meetings = root.join("meetings");
        let peers = root.join("peers");
        fs::create_dir_all(&state).unwrap();
        fs::create_dir_all(&meetings).unwrap();
        fs::create_dir_all(&peers).unwrap();
        fs::write(
            state.join("config.json"),
            r#"{"version":1,"features":{"memory":true,"daily_check":true,"people":true,"projects":true,"tasks":true},"notes":{}}"#,
        )
        .unwrap();
        configure_paths(&[
            "--data-dir".into(),
            state.into_os_string(),
            "--meetings-dir".into(),
            meetings.into_os_string(),
            "--peers-dir".into(),
            peers.into_os_string(),
            "--mcp".into(),
        ])
        .unwrap();
        serde_json::to_value(sidenote::mcp::tools()).unwrap()
    }).clone()
}

#[test]
fn mcp_tool_catalog_matches_golden() {
    let actual = catalog_tools();
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mcp-tools-v2.json");
    if std::env::var_os("UPDATE_MCP_TOOLS_GOLDEN").is_some() {
        fs::write(&path, serde_json::to_string_pretty(&actual).unwrap() + "\n").unwrap();
    }
    let expected: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(actual, expected);
}

/// Compare every legacy field after applying the conditional read and summary version contracts.
#[test]
fn legacy_entries_match_except_for_conditional_reads() {
    let actual = catalog_tools();
    let v1 =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mcp-tools-v1.json");
    let legacy: Value = serde_json::from_str(&fs::read_to_string(v1).unwrap()).unwrap();
    let current: Vec<Value> = actual.as_array().unwrap().clone();
    let legacy = legacy.as_array().unwrap();
    assert_eq!(legacy.len(), 9);
    assert!(current.len() > legacy.len());
    for (frozen, now) in legacy.iter().zip(current.iter()) {
        let mut expected = frozen.clone();
        if matches!(
            frozen["name"].as_str(),
            Some("list_meetings" | "search_meetings" | "get_meeting")
        ) {
            let description = frozen["description"].as_str().unwrap();
            let label = " Meeting results include summary_version (ai_original or user_edited). summary_out_of_date is true only for summaries known to be out of date and otherwise omitted.";
            expected["description"] = format!("{description}{label}").into();
            if frozen["name"] == "get_meeting" {
                expected["outputSchema"]["properties"]["data"]["properties"]["summary_out_of_date"] =
                    serde_json::json!({"type":"boolean"});
                expected["outputSchema"]["properties"]["data"]["properties"]["summary_version"] =
                    serde_json::json!({"type":"string","enum":["ai_original","user_edited"]});
            }
        }
        if frozen["name"] != "propose_memory" {
            let props = &mut expected["inputSchema"]["properties"];
            props["if_revision"] = serde_json::json!({"type":"string","description":"Conditional retrieval token from an earlier identical call; returns notModified when unchanged."});
            match frozen["name"].as_str().unwrap() {
                "list_meetings" | "search_meetings" | "list_tasks" | "list_teams"
                | "get_memory" | "list_projects" => {
                    props["since"] = serde_json::json!({"type":"string","description":"RFC 3339 watermark; only items changed after it are returned."})
                }
                "get_meeting" | "get_daily_check" => (),
                other => panic!("unexpected legacy read {other}"),
            }
            let data = &mut expected["outputSchema"]["properties"]["data"];
            if frozen["name"] == "get_daily_check" {
                data["properties"]["revision"] = serde_json::json!({"type":"string"});
            }
            *data = serde_json::json!({"anyOf":[data, {
                "type":"object","additionalProperties":false,
                "properties":{"notModified":{"const":true},"revision":{"type":"string"}},
                "required":["notModified","revision"]
            }]});
        }
        assert_eq!(
            serde_json::to_string(now).unwrap(),
            serde_json::to_string(&expected).unwrap(),
            "legacy tool {} changed",
            frozen["name"].as_str().unwrap_or("?")
        );
    }
}
