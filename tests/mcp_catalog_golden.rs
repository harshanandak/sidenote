use serde_json::Value;
use sidenote::core::configure_paths;
use std::fs;

#[test]
fn mcp_tool_catalog_matches_golden() {
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path().join("state");
    let meetings = tmp.path().join("meetings");
    let peers = tmp.path().join("peers");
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
    let actual = serde_json::to_value(sidenote::mcp::tools()).unwrap();
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mcp-tools-v1.json");
    if std::env::var_os("UPDATE_MCP_TOOLS_GOLDEN").is_some() {
        fs::write(&path, serde_json::to_string_pretty(&actual).unwrap() + "\n").unwrap();
    }
    let expected: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(actual, expected);
}
