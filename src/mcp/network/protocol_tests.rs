use super::{Body, Request, Router, StatusCode, router};
use axum::body::{Bytes, to_bytes};
use axum::http::{HeaderValue, header::AUTHORIZATION};
use hyper::service::Service;
use hyper_util::service::TowerToHyperService;
use serde_json::{Value, json};
use std::{fs, path::PathBuf};

const MODERN: &str = "2026-07-28";
const LEGACY: &str = "2025-11-25";
const VERSION: &str = "mcp-protocol-version";
const METHOD: &str = "mcp-method";
const NAME: &str = "mcp-name";
const CAPS: &str = "io.modelcontextprotocol/clientCapabilities";

struct Client {
    router: Router,
    auth: HeaderValue,
    grants: PathBuf,
    state: PathBuf,
}

fn with_client<F: Future<Output = ()>>(exercise: impl FnOnce(Client) -> F) {
    with_capabilities(&["meetings:read"], exercise);
}

fn with_capabilities<F: Future<Output = ()>>(
    capabilities: &[&str],
    exercise: impl FnOnce(Client) -> F,
) {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("state");
    let meetings = root.path().join("meetings");
    let peers = root.path().join("peers");
    let folder = meetings.join("100-1");
    fs::create_dir_all(&folder).unwrap();
    fs::create_dir(&peers).unwrap();
    fs::write(
        state.join("config.json"),
        r#"{"version":1,"features":{"tasks":true}}"#,
    )
    .unwrap();
    fs::write(
        folder.join("manifest.json"),
        r#"{"status":"complete","created_at_ms":1767225600000,"ended_at_ms":1767229200000}"#,
    )
    .unwrap();
    fs::write(
        folder.join("english-summary.json"),
        r#"{"title":"Synthetic HTTP meeting"}"#,
    )
    .unwrap();
    fs::write(
        folder.join("english-transcript.md"),
        "[00:00:01] Speaker: Secret transcript canary phrase\n",
    )
    .unwrap();
    let grants = state.join("local/mcp/clients.json");
    let bearer = format!(
        "fixture.{}",
        hex::encode(sidenote_sync::identity::random32())
    );
    let revision = blake3::hash(bearer.as_bytes()).to_hex().to_string();
    let expires_at_ms = chrono::Utc::now().timestamp_millis() + 3_600_000;
    crate::core::store_io::write(
        &grants,
        &json!({"fixture":{
            "revision": revision,
            "scope": meetings_tools::ToolScope::AllMeetings,
            "capabilities": capabilities,
            "expires_at_ms": expires_at_ms
        }}),
    )
    .unwrap();
    let mut auth = HeaderValue::from_str(&format!("Bearer {bearer}")).unwrap();
    auth.set_sensitive(true);
    let client = Client {
        router: router(state.clone()),
        auth,
        grants,
        state: state.clone(),
    };
    let paths = (Some(state), Some(meetings), Some(peers));
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .on_thread_start(move || {
            let _ = crate::core::set_test_scoped_paths(paths.clone());
        })
        .build()
        .unwrap()
        .block_on(exercise(client));
}

impl Client {
    fn post(&self, method: &str, params: Value) -> Request<Body> {
        let body = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params});
        Request::post("/mcp")
            .header("host", "127.0.0.1:6791")
            .header("accept", "application/json, text/event-stream")
            .header("content-type", "application/json")
            .header(AUTHORIZATION, self.auth.clone())
            .body(Body::from(body.to_string()))
            .unwrap()
    }

    fn modern(&self, method: &str, mut params: Value) -> Request<Body> {
        params["_meta"]["io.modelcontextprotocol/protocolVersion"] = json!(MODERN);
        let mut request = self.post(method, params);
        request
            .headers_mut()
            .insert(VERSION, HeaderValue::from_static(MODERN));
        request
            .headers_mut()
            .insert(METHOD, HeaderValue::from_str(method).unwrap());
        request
    }

    async fn send(&self, request: Request<Body>, status: StatusCode) -> Bytes {
        let (parts, body) = TowerToHyperService::new(self.router.clone())
            .call(request)
            .await
            .unwrap()
            .into_parts();
        assert_eq!(parts.status, status);
        to_bytes(body, 1024 * 1024).await.unwrap()
    }

    async fn denied(&self, request: Request<Body>) {
        let body = self.send(request, StatusCode::UNAUTHORIZED).await;
        assert_eq!(&body[..], b"MCP_REQUEST_REJECTED");
    }

    async fn rpc(&self, request: Request<Body>, status: StatusCode) -> Value {
        let bytes = self.send(request, status).await;
        let reply: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(reply["jsonrpc"], "2.0");
        assert_eq!(reply["id"], 1);
        reply
    }

    async fn result(&self, request: Request<Body>) -> Value {
        let reply = self.rpc(request, StatusCode::OK).await;
        assert!(reply["result"].is_object(), "{reply}");
        reply["result"].clone()
    }

    async fn rejects(&self, request: Request<Body>, code: i32) {
        let response = self.rpc(request, StatusCode::BAD_REQUEST).await;
        assert_eq!(response["error"]["code"], code);
        assert!(response.get("result").is_none());
    }
}

fn params() -> Value {
    json!({"_meta":{(CAPS):{},"io.modelcontextprotocol/clientInfo":{"name":"http-test","version":"1"}}})
}

fn assert_private(result: &Value) {
    assert_eq!(result["resultType"], "complete");
    assert_eq!(result["ttlMs"], 0);
    assert_eq!(result["cacheScope"], "private");
}

#[test]
fn discovery_and_later_requests_each_require_a_current_grant() {
    with_client(|client| async move {
        for method in ["server/discover", "tools/list"] {
            let mut anonymous = client.modern(method, params());
            anonymous.headers_mut().remove(AUTHORIZATION);
            client.denied(anonymous).await;
            let result = client.result(client.modern(method, params())).await;
            assert_private(&result);
        }
        crate::core::store_io::write(&client.grants, &json!({})).unwrap();
        for method in ["tools/list", "server/discover"] {
            client.denied(client.modern(method, params())).await;
        }
    });
}

#[test]
fn routing_headers_must_match_the_method_version_and_resource_uri() {
    with_client(|client| async move {
        let list = || client.modern("tools/list", params());
        for header in [VERSION, METHOD] {
            let mut request = list();
            request.headers_mut().remove(header);
            client.rejects(request, -32020).await;
        }
        for (header, wrong) in [(VERSION, LEGACY), (METHOD, "resources/list")] {
            let mut request = list();
            request
                .headers_mut()
                .insert(header, HeaderValue::from_static(wrong));
            client.rejects(request, -32020).await;
        }
        let read = || {
            let mut body = params();
            body["uri"] = json!("meeting://100-1");
            client.modern("resources/read", body)
        };
        client.rejects(read(), -32020).await;
        let mut wrong = read();
        wrong
            .headers_mut()
            .insert(NAME, HeaderValue::from_static("meeting://other"));
        client.rejects(wrong, -32020).await;
        let mut valid = read();
        valid
            .headers_mut()
            .insert(NAME, HeaderValue::from_static("meeting://100-1"));
        let result = client.result(valid).await;
        assert_private(&result);
        let item = &result["contents"][0];
        assert_eq!(item["uri"], "meeting://100-1");
        let meeting: Value = serde_json::from_str(item["text"].as_str().unwrap()).unwrap();
        assert_eq!(
            meeting["data"]["summary"]["title"],
            "Synthetic HTTP meeting"
        );
    });
}

#[test]
fn modern_metadata_is_request_local_and_legacy_clients_can_still_initialize() {
    with_client(|client| async move {
        let mut first = params();
        first["_meta"][CAPS] = json!({"roots":{"listChanged":true}});
        assert_private(&client.result(client.modern("tools/list", first)).await);
        for missing in [json!({}), json!({"_meta":{(CAPS):null}})] {
            client
                .rejects(client.modern("tools/list", missing), -32602)
                .await;
        }
        let mut no_meta = client.post("tools/list", json!({}));
        no_meta
            .headers_mut()
            .insert(VERSION, HeaderValue::from_static(MODERN));
        no_meta
            .headers_mut()
            .insert(METHOD, HeaderValue::from_static("tools/list"));
        client.rejects(no_meta, -32602).await;

        let mut future = params();
        future["_meta"]["io.modelcontextprotocol/protocolVersion"] = json!("2099-01-01");
        let mut unsupported = client.post("tools/list", future);
        unsupported
            .headers_mut()
            .insert(VERSION, HeaderValue::from_static("2099-01-01"));
        unsupported
            .headers_mut()
            .insert(METHOD, HeaderValue::from_static("tools/list"));
        client.rejects(unsupported, -32022).await;

        let init = client.post("initialize", json!({
            "protocolVersion":LEGACY, "capabilities":{}, "clientInfo":{"name":"legacy","version":"1"}
        }));
        assert_eq!(client.result(init).await["protocolVersion"], LEGACY);
        let mut legacy = client.post("tools/list", json!({}));
        legacy
            .headers_mut()
            .insert(VERSION, HeaderValue::from_static(LEGACY));
        let list = client.result(legacy).await;
        assert!(
            list["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|tool| tool["name"] == "get_meeting")
        );
        for field in ["resultType", "cacheScope", "ttlMs"] {
            assert!(list.get(field).is_none(), "unexpected {field}");
        }
        assert_private(&client.result(client.modern("tools/list", params())).await);
    });
}

#[test]
fn authenticated_requests_still_obey_the_body_limit() {
    with_client(|client| async move {
        let mut body = params();
        body["_meta"]["padding"] = json!("a".repeat(64 * 1024));
        client
            .send(
                client.modern("tools/list", body),
                StatusCode::PAYLOAD_TOO_LARGE,
            )
            .await;
    });
}

#[test]
fn proposals_only_grant_denies_reads_and_queues_pending_task_proposal() {
    with_capabilities(&["tasks:propose"], |client| async move {
        let list = client.result(client.modern("tools/list", params())).await;
        let names: Vec<_> = list["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect();
        assert_eq!(names, vec!["propose_task"]);

        let mut call_body = params();
        call_body["name"] = json!("get_meeting");
        call_body["arguments"] = json!({"id": "100-1"});
        let denied = client.result(client.modern("tools/call", call_body)).await;
        assert_eq!(denied["isError"], true);

        let mut propose = params();
        propose["name"] = json!("propose_task");
        propose["arguments"] = json!({"title": "Send notes", "reason": "Action item"});
        let queued = client.result(client.modern("tools/call", propose)).await;
        assert_ne!(queued["isError"], true);
        let structured = &queued["structuredContent"]["data"];
        assert_eq!(structured["status"], "pending");
        assert_eq!(structured["reviewRequired"], true);
        let stored = crate::core::task_proposals::TaskProposalStore::new(client.state)
            .load()
            .unwrap();
        assert_eq!(stored.len(), 1);
    });
}

#[test]
fn meetings_read_without_transcripts_read_never_leaks_transcript() {
    with_capabilities(&["meetings:read"], |client| async move {
        let mut fetch_body = params();
        fetch_body["name"] = json!("fetch");
        fetch_body["arguments"] = json!({"id": "meeting:100-1"});
        let fetched = client.result(client.modern("tools/call", fetch_body)).await;
        assert!(
            !fetched
                .to_string()
                .contains("Secret transcript canary phrase")
        );

        let mut details_body = params();
        details_body["name"] = json!("get_meeting");
        details_body["arguments"] = json!({"id": "100-1", "parts": ["transcript"]});
        let details = client
            .result(client.modern("tools/call", details_body))
            .await;
        assert_eq!(details["isError"], true);

        let mut search_body = params();
        search_body["name"] = json!("search_meetings");
        search_body["arguments"] = json!({"query": "Secret transcript canary"});
        let searched = client
            .result(client.modern("tools/call", search_body))
            .await;
        assert_eq!(
            searched["structuredContent"]["data"]["items"]
                .as_array()
                .unwrap()
                .len(),
            0
        );

        let mut entity_search = params();
        entity_search["name"] = json!("search");
        entity_search["arguments"] = json!({"query": "Secret transcript canary"});
        let found = client
            .result(client.modern("tools/call", entity_search))
            .await;
        assert_eq!(
            found["structuredContent"]["data"]["items"]
                .as_array()
                .unwrap()
                .len(),
            0
        );

        let mut slice = params();
        slice["name"] = json!("transcript_slice");
        slice["arguments"] = json!({"id": "100-1", "from_ms": 0, "to_ms": 60000});
        let sliced = client.result(client.modern("tools/call", slice)).await;
        assert_eq!(sliced["isError"], true);
    });
}
