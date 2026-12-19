//! MCP wire adapter. Business operations live in core::agent_tools for other transports.
use crate::core::agent_tools;
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt, model::*, service::RequestContext};
use serde_json::{Value, json};
use std::sync::OnceLock;
#[cfg(target_os = "linux")]
pub mod access;
pub mod cli;
#[cfg(target_os = "linux")]
pub(crate) mod network;

fn rmcp_tool(spec: meetings_tools::ToolSpec) -> Tool {
    serde_json::from_value(spec.wire()).expect("Static MCP tool definition")
}

fn static_tools() -> &'static [(Option<crate::core::Feature>, Tool)] {
    static TOOLS: OnceLock<Vec<(Option<crate::core::Feature>, Tool)>> = OnceLock::new();
    TOOLS.get_or_init(|| {
        meetings_tools::catalog()
            .into_iter()
            .map(|spec| {
                let feature = crate::core::Feature::for_tool(&spec.name);
                (feature, rmcp_tool(spec))
            })
            .collect()
    })
}

pub fn tools() -> Vec<Tool> {
    let config = crate::core::Config::load();
    static_tools()
        .iter()
        .filter(|(feature, _)| {
            feature.is_none_or(|feature| config.as_ref().is_ok_and(|c| c.features.enabled(feature)))
        })
        .map(|(_, tool)| tool.clone())
        .collect()
}

pub fn tool_enabled(name: &str) -> bool {
    let Some((feature, _)) = static_tools().iter().find(|(_, tool)| tool.name == name) else {
        return false;
    };
    feature.is_none_or(|feature| {
        crate::core::Config::load().is_ok_and(|config| config.features.enabled(feature))
    })
}

#[cfg(test)]
#[test]
fn cached_tool_catalog_matches_tool_enabled_and_reuses_definitions() {
    assert!(std::ptr::eq(static_tools(), static_tools()));
    let advertised = tools();
    for spec in meetings_tools::catalog() {
        let listed = advertised.iter().any(|tool| tool.name == spec.name);
        assert_eq!(tool_enabled(&spec.name), listed, "{}", spec.name);
    }
    assert!(!tool_enabled("unknown_tool_name"));
}

#[derive(Clone)]
struct Meetings {
    remote: bool,
}
fn owner_backend() -> bool {
    cfg!(target_os = "linux") && crate::service::role() != crate::service::DeviceRole::Full
}
#[cfg(target_os = "linux")]
fn owner_payload(
    method: &str,
    params: Value,
    grant: Option<Value>,
    access: Option<meetings_tools::Access>,
) -> Value {
    let mut payload = json!({"op":"mcp","method":method,"params":params,"grant":grant});
    if let Some(access) = access.filter(|a| *a != meetings_tools::Access::local_all()) {
        payload["access"] = json!(access);
    }
    payload
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn unscoped_owner_payload_omits_access() {
    use meetings_tools::{Access, ToolScope};
    for access in [None, Some(Access::local_all())] {
        assert!(
            owner_payload("tools/list", Value::Null, None, access)
                .get("access")
                .is_none()
        );
    }
    let scoped = Access::scoped(ToolScope::Project("alpha".into()));
    assert_eq!(
        owner_payload("tools/list", Value::Null, None, Some(scoped.clone()))["access"],
        json!(scoped)
    );
}

fn owner_request(method: &str, params: Value, grant: Option<Value>) -> Result<Value, String> {
    #[cfg(target_os = "linux")]
    {
        let access = if grant.is_some() {
            None
        } else {
            Some(agent_tools::process_access())
        };
        crate::sync_owner::local_request(&owner_payload(method, params, grant, access))
            .map_err(|_| "MCP_OWNER_UNAVAILABLE".into())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (method, params, grant);
        Err("MCP_OWNER_UNAVAILABLE".into())
    }
}
/// Revalidate the authenticated snapshot immediately before each direct read.
#[cfg(target_os = "linux")]
fn direct_read<T>(
    root: &std::path::Path,
    grant: &Value,
    read: impl FnOnce(&meetings_tools::Access) -> Result<T, String>,
) -> Result<T, String> {
    let grant: access::Grant =
        serde_json::from_value(grant.clone()).map_err(|_| "MCP_ACCESS_DENIED")?;
    access::check(root, &grant).map_err(|_| "MCP_ACCESS_DENIED")?;
    let access = grant.access().ok_or("MCP_ACCESS_DENIED")?;
    read(&access)
}
fn catalog(grant: Option<Value>) -> Result<Vec<Tool>, String> {
    if owner_backend() {
        serde_json::from_value(owner_request("tools", json!({}), grant)?)
            .map_err(|_| "MCP_OWNER_UNAVAILABLE".into())
    } else {
        Ok(tools())
    }
}
fn call(name: &str, arguments: Value, grant: Option<Value>) -> Result<Value, String> {
    if owner_backend() {
        owner_request("call", json!({"name":name,"arguments":arguments}), grant)
    } else {
        #[cfg(target_os = "linux")]
        if let Some(grant) = &grant {
            return direct_read(&crate::core::state_dir(), grant, |access| {
                agent_tools::call_with_access(name, arguments, access)
            });
        }
        agent_tools::call(name, arguments)
    }
}
fn resource(uri: &str, grant: Option<Value>) -> Result<String, String> {
    if owner_backend() {
        owner_request("resource", json!({"uri":uri}), grant)?
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| "MCP_OWNER_UNAVAILABLE".into())
    } else {
        #[cfg(target_os = "linux")]
        if let Some(grant) = &grant {
            return direct_read(&crate::core::state_dir(), grant, |access| {
                agent_tools::meeting_resource_with_access(uri, access)
            });
        }
        agent_tools::meeting_resource(uri)
    }
}
fn grant(context: &RequestContext<RoleServer>) -> Option<Value> {
    #[cfg(target_os = "linux")]
    {
        context
            .extensions
            .get::<axum::http::request::Parts>()
            .and_then(|parts| parts.extensions.get::<access::Grant>())
            .and_then(|grant| serde_json::to_value(grant).ok())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = context;
        None
    }
}
impl Meetings {
    fn checked_grant(
        &self,
        context: &RequestContext<RoleServer>,
    ) -> Result<Option<Value>, ErrorData> {
        let grant = grant(context);
        if self.remote {
            let Some(grant) = &grant else {
                return Err(ErrorData::invalid_request("MCP_ACCESS_DENIED", None));
            };
            if grant.get("scope").is_none() {
                return Err(ErrorData::invalid_request("MCP_ACCESS_DENIED", None));
            }
        }
        Ok(grant)
    }
}
impl ServerHandler for Meetings {
    async fn ping(&self, context: RequestContext<RoleServer>) -> Result<(), ErrorData> {
        self.checked_grant(&context)?;
        Ok(())
    }
    async fn initialize(
        &self,
        request: InitializeRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<InitializeResult, ErrorData> {
        self.checked_grant(&context)?;
        context.peer.set_peer_info(request.clone());
        self.negotiate_initialize(&request)
    }
    async fn discover(
        &self,
        context: RequestContext<RoleServer>,
    ) -> Result<DiscoverResult, ErrorData> {
        self.checked_grant(&context)?;
        Ok(DiscoverResult::from_server_info(
            self.supported_protocol_versions().into_owned(),
            self.get_info(),
        ))
    }
    async fn complete(
        &self,
        _: CompleteRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CompleteResult, ErrorData> {
        self.checked_grant(&context)?;
        Ok(CompleteResult::default())
    }
    async fn list_prompts(
        &self,
        _: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, ErrorData> {
        self.checked_grant(&context)?;
        Ok(ListPromptsResult::default())
    }
    async fn list_resources(
        &self,
        _: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        self.checked_grant(&context)?;
        Ok(ListResourcesResult::default())
    }
    fn get_info(&self) -> ServerConfig {
        let capabilities = ServerCapabilities::builder()
            .enable_tools()
            .enable_resources()
            .build();
        ServerConfig::new(capabilities)
            .with_server_info(Implementation::new("sidenote", env!("CARGO_PKG_VERSION")))
            .with_instructions(agent_tools::INSTRUCTIONS)
    }
    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let grant = self.checked_grant(&context)?;
        let tools = tokio::task::spawn_blocking(move || catalog(grant))
            .await
            .map_err(|_| ErrorData::internal_error("MCP_OWNER_UNAVAILABLE", None))?
            .map_err(|_| ErrorData::internal_error("MCP_OWNER_UNAVAILABLE", None))?;
        Ok(ListToolsResult::with_all_items(tools))
    }
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let arguments = Value::Object(request.arguments.unwrap_or_default());
        let grant = self.checked_grant(&context)?;
        let result =
            tokio::task::spawn_blocking(move || call(&request.name, arguments, grant)).await;
        let result = match result {
            Ok(Ok(value)) => {
                let summary = if let Some(items) = value["data"]["items"].as_array() {
                    format!(
                        "Returned {} items. More: {}. Truncated: {}.",
                        items.len(),
                        value["data"]["hasMore"],
                        value["truncated"]
                    )
                } else {
                    format!("Meeting data returned. Truncated: {}.", value["truncated"])
                };
                let mut result = CallToolResult::success(vec![ContentBlock::text(format!(
                    "{summary}\n{value}"
                ))]);
                if let Some(items) = value["data"]["items"].as_array() {
                    for item in items.iter().take(5) {
                        if let (Some(uri), Some(title)) =
                            (item["uri"].as_str(), item["title"].as_str())
                            && uri.starts_with("meeting://")
                        {
                            let resource = Resource::new(uri, title);
                            result.content.push(ContentBlock::resource_link(resource));
                        }
                    }
                }
                result.structured_content = Some(value);
                result
            }
            Ok(Err(message)) => CallToolResult::error(vec![ContentBlock::text(message)]),
            Err(_) => CallToolResult::error(vec![ContentBlock::text(
                "Local data worker failed. Retry the request; inspect stderr if it persists.",
            )]),
        };
        Ok(result.into())
    }
    async fn list_resource_templates(
        &self,
        _: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListResourceTemplatesResult, ErrorData> {
        self.checked_grant(&context)?;
        Ok(ListResourceTemplatesResult::with_all_items(vec![
            ResourceTemplate::new("meeting://{id}", "Meeting summary"),
        ]))
    }
    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        let uri = request.uri;
        let lookup = uri.clone();
        let grant = self.checked_grant(&context)?;
        let text = tokio::task::spawn_blocking(move || resource(&lookup, grant))
            .await
            .map_err(|_| ErrorData::internal_error("Local resource reader failed; retry", None))?
            .map_err(|message| ErrorData::resource_not_found(message, None))?;
        Ok(ReadResourceResult::new(vec![ResourceContents::text(text, uri)]).into())
    }
}

/// Early CLI path. No Rune, Hex API, window guard, listener, or GPU initialization.
pub fn run() -> i32 {
    if matches!(crate::core::CHANNEL, crate::core::Channel::Stable) {
        eprintln!("External MCP is unavailable in Sidenote Stable.");
        return 2;
    }
    let args: Vec<_> = std::env::args_os().collect();
    if let Some(index) = args.iter().position(|a| a == "--scope") {
        let scope = args
            .get(index + 1)
            .and_then(|v| v.to_str())
            .map(meetings_tools::ToolScope::parse);
        match scope {
            Some(Ok(scope)) => agent_tools::set_process_scope(scope),
            _ => {
                eprintln!(
                    "Invalid scope. Use all, none, meeting:<id>, project:<id>, team:<id>, organization:<id>, or person:<id>."
                );
                return 2;
            }
        }
    }
    let result = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "Could not start MCP runtime")
        .and_then(|runtime| {
            runtime.block_on(async {
                let service = Meetings { remote: false }
                    .serve(rmcp::transport::stdio())
                    .await
                    .map_err(|_| "MCP connection failed")?;
                service
                    .waiting()
                    .await
                    .map_err(|_| "MCP connection ended unexpectedly")?;
                Ok(())
            })
        });
    match result {
        Ok(()) => 0,
        Err(message) => {
            eprintln!("{message}");
            1
        }
    }
}
