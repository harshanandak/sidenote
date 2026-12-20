use super::Meetings;
use rmcp::{ServiceExt, model::RequestMetaObject, service::QuitReason};
use serde_json::{Value, json};
use std::{fs, time::Duration};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};

const MODERN: &str = "2026-07-28";
const LEGACY: &str = "2025-11-25";
const FUTURE: &str = "2099-01-01";
const CAPS: &str = "io.modelcontextprotocol/clientCapabilities";

fn metadata(version: &str) -> Value {
    json!({
        "io.modelcontextprotocol/protocolVersion": version,
        "io.modelcontextprotocol/clientInfo": {"name":"fixture","version":"1"},
        (CAPS): {}
    })
}

struct Client {
    wire: BufReader<DuplexStream>,
    id: u32,
}

impl Client {
    async fn send(&mut self, message: Value) {
        let mut bytes = serde_json::to_vec(&message).unwrap();
        bytes.push(b'\n');
        self.wire.get_mut().write_all(&bytes).await.unwrap();
    }

    async fn request(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        self.send(json!({"jsonrpc":"2.0","id":self.id,"method":method,"params":params}))
            .await;
        let mut line = String::new();
        assert_ne!(self.wire.read_line(&mut line).await.unwrap(), 0, "{method}");
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(reply["jsonrpc"], "2.0");
        assert_eq!(reply["id"], self.id);
        reply
    }

    async fn result(&mut self, method: &str, params: Value) -> Value {
        let reply = self.request(method, params).await;
        assert!(reply.get("error").is_none(), "{method}: {reply}");
        assert!(reply["result"].is_object(), "{method}: {reply}");
        reply["result"].clone()
    }
}

fn session<F: Future<Output = ()>>(exercise: impl FnOnce(Client) -> F) {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("state");
    let meetings = root.path().join("meetings");
    let peers = root.path().join("peers");
    let folder = meetings.join("100-1");
    for dir in [&state, &folder, &peers] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(
        folder.join("manifest.json"),
        r#"{"status":"complete","created_at_ms":1767225600000,"ended_at_ms":1767229200000}"#,
    )
    .unwrap();
    fs::write(
        folder.join("english-summary.json"),
        r#"{"title":"Synthetic workshop","context":["Planning"]}"#,
    )
    .unwrap();
    let paths = (Some(state), Some(meetings), Some(peers));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .on_thread_start(move || {
            let _ = crate::core::set_test_scoped_paths(paths.clone());
        })
        .build()
        .unwrap();
    runtime.block_on(async {
        let (server, client) = tokio::io::duplex(4096);
        let serve = async {
            let running = Meetings { remote: false }.serve(server).await.unwrap();
            assert!(matches!(
                running.waiting().await.unwrap(),
                QuitReason::Closed
            ));
        };
        let exchange = exercise(Client {
            wire: BufReader::new(client),
            id: 0,
        });
        tokio::time::timeout(Duration::from_secs(30), async {
            tokio::join!(serve, exchange);
        })
        .await
        .expect("MCP request or shutdown stalled");
    });
}

fn assert_private(result: &Value) {
    assert_eq!(result["resultType"], "complete");
    assert_eq!(result["cacheScope"], "private");
    assert_eq!(result["ttlMs"], 0);
}

fn assert_legacy(result: &Value) {
    for field in ["resultType", "cacheScope", "ttlMs"] {
        assert!(result.get(field).is_none(), "unexpected {field}: {result}");
    }
}

fn assert_versions(versions: &Value) {
    let versions = versions.as_array().unwrap();
    for version in [MODERN, LEGACY] {
        assert!(versions.iter().any(|v| v == version));
    }
    assert!(!versions.iter().any(|v| v == FUTURE));
}

fn assert_catalog(result: &Value) {
    let tools = result["tools"].as_array().unwrap();
    assert!(tools.iter().any(|tool| tool["name"] == "get_meeting"));
}

#[test]
fn direct_tools_list_validates_metadata_on_every_request() {
    session(|mut client| async move {
        let mut meta = metadata(MODERN);
        meta[CAPS] = json!({"fixture.example/newCapability":{"enabled":true}});
        let typed: RequestMetaObject = serde_json::from_value(meta.clone()).unwrap();
        assert_eq!(json!(typed.client_capabilities().unwrap()), meta[CAPS]);
        let list = client.result("tools/list", json!({"_meta":meta})).await;
        assert_catalog(&list);
        assert_private(&list);

        let mut malformed = metadata(MODERN);
        malformed[CAPS] = Value::Null;
        for params in [json!({}), json!({"_meta":malformed})] {
            let reply = client.request("tools/list", params).await;
            assert_eq!(reply["error"]["code"], -32602);
            assert!(reply["error"]["message"].as_str().unwrap().contains(CAPS));
        }
        let reply = client
            .request("tools/list", json!({"_meta":metadata(FUTURE)}))
            .await;
        assert_eq!(reply["error"]["code"], -32022);
        assert_eq!(reply["error"]["data"]["requested"], FUTURE);
        assert_versions(&reply["error"]["data"]["supported"]);

        let older = client
            .result("tools/list", json!({"_meta":metadata(LEGACY)}))
            .await;
        assert_legacy(&older);
        assert_catalog(&older);

        let list = client
            .result("tools/list", json!({"_meta":metadata(MODERN)}))
            .await;
        assert_private(&list);
        assert_catalog(&list);
    });
}

#[test]
fn discovery_allows_modern_private_reads_without_initialize() {
    session(|mut client| async move {
        let discovery = client
            .result("server/discover", json!({"_meta":metadata(MODERN)}))
            .await;
        assert_versions(&discovery["supportedVersions"]);
        assert_private(&discovery);
        assert_eq!(
            discovery["_meta"]["io.modelcontextprotocol/serverInfo"]["name"],
            "sidenote"
        );
        for capability in ["tools", "resources"] {
            assert!(discovery["capabilities"][capability].is_object());
        }
        let resource = client
            .result(
                "resources/read",
                json!({
                    "_meta": metadata(MODERN), "uri":"meeting://100-1"
                }),
            )
            .await;
        assert_private(&resource);
        assert_meeting(&resource);
    });
}

fn assert_meeting(resource: &Value) {
    let item = &resource["contents"][0];
    assert_eq!(item["uri"], "meeting://100-1");
    let body: Value = serde_json::from_str(item["text"].as_str().unwrap()).unwrap();
    assert_eq!(body["data"]["id"], "100-1");
    assert_eq!(body["data"]["summary"]["title"], "Synthetic workshop");
}

#[test]
fn discovery_does_not_prevent_legacy_initialize_tools_and_resources() {
    session(|mut client| async move {
        let discovery = client
            .result("server/discover", json!({"_meta":metadata(MODERN)}))
            .await;
        assert_versions(&discovery["supportedVersions"]);
        let init = client.result("initialize", json!({
            "protocolVersion":LEGACY, "capabilities":{}, "clientInfo":{"name":"legacy","version":"1"}
        })).await;
        assert_eq!(init["protocolVersion"], LEGACY);
        assert_eq!(init["serverInfo"]["name"], "sidenote");
        client
            .send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .await;
        let list = client.result("tools/list", json!({})).await;
        assert_legacy(&list);
        assert_catalog(&list);
        let call = client
            .result(
                "tools/call",
                json!({
                    "name":"get_meeting", "arguments":{"id":"100-1","parts":["summary"]}
                }),
            )
            .await;
        assert_legacy(&call);
        assert_eq!(
            call["structuredContent"]["data"]["summary"]["title"],
            "Synthetic workshop"
        );
        let resource = client
            .result("resources/read", json!({"uri":"meeting://100-1"}))
            .await;
        assert_legacy(&resource);
        assert_meeting(&resource);
    });
}
