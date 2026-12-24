//! `builtin:mcp`: Model Context Protocol servers exposed as tools.
//!
//! Connects to each configured server (stdio or streamable HTTP), selects a
//! protocol version, lists the server's tools, and registers one [`Tool`] per
//! remote tool, named `mcp__<server>__<tool>`.
//!
//! Lupo is a **dual-era** client. It probes with `server/discover` (the modern,
//! handshake-free protocol: every request carries its version in `_meta`) and
//! falls back to the legacy `initialize` handshake when the server is not
//! modern, as the 2026-07-28 specification prescribes.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use lupo_core::{Mcp, McpExposure, McpServer, ToolDefinition};
use lupo_tools::{Exposure, Tool, ToolContext, ToolResult};
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::jsonrpc::RpcError;
use crate::manifest::CommandSpec;
use crate::plugin::{Plugin, PluginApi, PluginResult};
use crate::rpc::Connection;

/// The modern (handshake-free) protocol version Lupo prefers.
const MODERN_VERSION: &str = "2026-07-28";
/// The legacy protocol version used for the `initialize` handshake.
const LEGACY_VERSION: &str = "2025-06-18";
/// JSON-RPC code for `UnsupportedProtocolVersionError`.
const UNSUPPORTED_VERSION: i64 = -32022;
/// How long the `server/discover` probe waits before assuming a legacy server.
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
/// Longest tool name providers accept (OpenAI-compatible).
const MAX_TOOL_NAME: usize = 64;

/// Errors from an MCP server.
#[derive(Debug, thiserror::Error)]
pub enum McpError {
    /// The server is misconfigured.
    #[error("mcp config: {0}")]
    Config(String),
    /// The transport failed.
    #[error("mcp transport: {0}")]
    Transport(String),
    /// The server returned a JSON-RPC error.
    #[error("mcp error {code}: {message}")]
    Server {
        /// The error code.
        code: i64,
        /// The error message.
        message: String,
        /// Optional structured error data.
        data: Option<Value>,
    },
}

/// The `builtin:mcp` plugin.
pub struct McpPlugin {
    config: Mcp,
    cwd: PathBuf,
}

impl McpPlugin {
    /// Connect to the configured servers, running stdio servers in `cwd`.
    pub fn new(config: Mcp, cwd: impl Into<PathBuf>) -> Self {
        Self {
            config,
            cwd: cwd.into(),
        }
    }
}

#[async_trait]
impl Plugin for McpPlugin {
    fn name(&self) -> &str {
        "mcp"
    }

    async fn init(&self, api: &mut PluginApi) -> PluginResult {
        for (name, server) in &self.config.servers {
            if !server.is_enabled() {
                tracing::warn!(server = %name, "skipping MCP server: disabled or misconfigured");
                continue;
            }
            let client = match connect(server, &self.cwd).await {
                Ok(client) => client,
                Err(err) => {
                    tracing::warn!(server = %name, error = %err, "failed to connect to MCP server");
                    continue;
                }
            };
            let tools = match list_tools(&client).await {
                Ok(tools) => tools,
                Err(err) => {
                    tracing::warn!(server = %name, error = %err, "failed to list MCP tools");
                    continue;
                }
            };
            let client = Arc::new(client);
            for tool in tools {
                api.register_tool(Arc::new(McpTool {
                    definition: ToolDefinition::new(
                        exposed_tool_name(name, &tool.name),
                        tool.description,
                        tool.schema,
                    ),
                    server: name.clone(),
                    remote: tool.name,
                    exposure: exposure(server.exposure),
                    client: client.clone(),
                }));
            }
        }
        Ok(())
    }
}

/// Map the settings exposure onto the tool exposure.
fn exposure(exposure: McpExposure) -> Exposure {
    match exposure {
        McpExposure::Direct => Exposure::Direct,
        McpExposure::Deferred => Exposure::Deferred,
        McpExposure::Codemode => Exposure::Codemode,
        McpExposure::Hidden => Exposure::Hidden,
    }
}

/// A tool reported by an MCP server.
struct RemoteTool {
    name: String,
    description: String,
    schema: Value,
}

/// Which protocol revision a server speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Era {
    /// Handshake-free, versioned per request via `_meta`.
    Modern,
    /// The `initialize` handshake.
    Legacy,
}

impl Era {
    /// The protocol version string for this era.
    fn version(self) -> &'static str {
        match self {
            Self::Modern => MODERN_VERSION,
            Self::Legacy => LEGACY_VERSION,
        }
    }
}

/// A connected MCP server.
struct Client {
    transport: Transport,
    era: Era,
}

impl Client {
    /// Call a method, adding the modern `_meta` block when needed.
    async fn call(&self, method: &str, params: Value) -> Result<Value, McpError> {
        let params = match self.era {
            Era::Modern => modern_params(params),
            Era::Legacy => params,
        };
        self.transport
            .call(method, Some(params), Some(self.era.version()))
            .await
    }
}

/// A connection to one MCP server.
enum Transport {
    /// A subprocess speaking JSON-RPC over stdio.
    Stdio(Connection),
    /// A streamable-HTTP endpoint.
    Http(HttpTransport),
}

impl Transport {
    async fn call(
        &self,
        method: &str,
        params: Option<Value>,
        version: Option<&str>,
    ) -> Result<Value, McpError> {
        match self {
            Self::Stdio(connection) => connection.call(method, params).await.map_err(server_error),
            Self::Http(http) => http.call(method, params, version).await,
        }
    }

    async fn call_with_timeout(
        &self,
        method: &str,
        params: Option<Value>,
        version: Option<&str>,
        timeout: Duration,
    ) -> Result<Value, McpError> {
        match self {
            Self::Stdio(connection) => connection
                .call_with_timeout(method, params, timeout)
                .await
                .map_err(server_error),
            Self::Http(http) => tokio::time::timeout(timeout, http.call(method, params, version))
                .await
                .map_err(|_| McpError::Transport(format!("`{method}` timed out")))?,
        }
    }

    async fn notify(
        &self,
        method: &str,
        params: Option<Value>,
        version: Option<&str>,
    ) -> Result<(), McpError> {
        match self {
            Self::Stdio(connection) => connection.notify(method, params).map_err(server_error),
            Self::Http(http) => http.notify(method, params, version).await,
        }
    }
}

/// Map a transport JSON-RPC error onto [`McpError`].
fn server_error(error: RpcError) -> McpError {
    McpError::Server {
        code: error.code,
        message: error.message,
        data: error.data,
    }
}

/// Connect to a server and select a protocol era.
async fn connect(server: &McpServer, cwd: &Path) -> Result<Client, McpError> {
    let transport = if let Some(command) = &server.command {
        let spec = CommandSpec {
            program: command.clone(),
            args: server.args.clone(),
            env: expand_map(&server.env),
            cwd: Some(cwd.to_path_buf()),
        };
        Transport::Stdio(
            Connection::spawn(&spec).map_err(|err| McpError::Transport(err.to_string()))?,
        )
    } else if let Some(url) = &server.url {
        Transport::Http(HttpTransport::new(
            expand_env(url),
            expand_map(&server.headers),
        ))
    } else {
        return Err(McpError::Config("no command or url".into()));
    };

    let era = negotiate(&transport).await?;
    Ok(Client { transport, era })
}

/// Probe with `server/discover`, falling back to the legacy handshake.
async fn negotiate(transport: &Transport) -> Result<Era, McpError> {
    let probe = transport
        .call_with_timeout(
            "server/discover",
            Some(modern_params(json!({}))),
            Some(MODERN_VERSION),
            PROBE_TIMEOUT,
        )
        .await;

    match probe {
        Ok(result) => {
            let supported = supported_versions(&result);
            if supported.iter().any(|version| version == MODERN_VERSION) {
                Ok(Era::Modern)
            } else {
                Err(McpError::Config(format!(
                    "server does not support {MODERN_VERSION} (supports: {})",
                    supported.join(", ")
                )))
            }
        }
        // The server is modern but rejects our version; do not fall back.
        Err(McpError::Server {
            code: UNSUPPORTED_VERSION,
            data,
            ..
        }) => {
            let supported = data
                .as_ref()
                .and_then(|data| data.get("supported"))
                .and_then(Value::as_array)
                .map(|versions| {
                    versions
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            Err(McpError::Config(format!(
                "server rejected {MODERN_VERSION} (supports: {supported})"
            )))
        }
        // Any other error (or a timeout) means a legacy server.
        Err(_) => {
            initialize_legacy(transport).await?;
            Ok(Era::Legacy)
        }
    }
}

/// Run the legacy `initialize` handshake.
async fn initialize_legacy(transport: &Transport) -> Result<(), McpError> {
    transport
        .call(
            "initialize",
            Some(json!({
                "protocolVersion": LEGACY_VERSION,
                "capabilities": {},
                "clientInfo": client_info()
            })),
            Some(LEGACY_VERSION),
        )
        .await?;
    let _ = transport
        .notify("notifications/initialized", None, Some(LEGACY_VERSION))
        .await;
    Ok(())
}

/// List a server's tools.
async fn list_tools(client: &Client) -> Result<Vec<RemoteTool>, McpError> {
    let result = client.call("tools/list", json!({})).await?;
    let tools = result
        .get("tools")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    Ok(tools
        .into_iter()
        .filter_map(|tool| {
            let name = tool.get("name").and_then(Value::as_str)?.to_string();
            let description = tool
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let schema = tool
                .get("inputSchema")
                .cloned()
                .unwrap_or_else(|| json!({ "type": "object" }));
            Some(RemoteTool {
                name,
                description,
                schema,
            })
        })
        .collect())
}

/// Call a remote tool and map its content.
async fn call_tool(client: &Client, name: &str, arguments: &Value) -> ToolResult {
    let params = json!({ "name": name, "arguments": arguments });
    match client.call("tools/call", params).await {
        Ok(result) => tool_result(result),
        Err(err) => ToolResult::error(format!("mcp `{name}`: {err}")),
    }
}

/// Map an MCP `tools/call` result onto a [`ToolResult`].
fn tool_result(result: Value) -> ToolResult {
    let is_error = result
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut content = Vec::new();
    for block in result
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        match block.get("type").and_then(Value::as_str) {
            Some("text") => content.push(lupo_core::ContentBlock::text(
                block.get("text").and_then(Value::as_str).unwrap_or(""),
            )),
            Some(kind) => content.push(lupo_core::ContentBlock::text(format!("[{kind} content]"))),
            None => {}
        }
    }
    if content.is_empty() {
        content.push(lupo_core::ContentBlock::text(""));
    }
    ToolResult { content, is_error }
}

/// A provider-safe tool name: `mcp__<server>__<tool>`, sanitized and bounded.
fn exposed_tool_name(server: &str, tool: &str) -> String {
    let mut name: String = format!("mcp__{server}__{tool}")
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
                ch
            } else {
                '_'
            }
        })
        .collect();
    if name.len() > MAX_TOOL_NAME {
        let digest = short_hash(&format!("{server}\0{tool}"));
        name.truncate(MAX_TOOL_NAME - digest.len() - 1);
        name.push('_');
        name.push_str(&digest);
    }
    name
}

/// A short hex digest, used to keep truncated tool names distinct.
fn short_hash(value: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in value.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{:08x}", (hash >> 32) as u32)
}

/// Expand `${VAR}` references in every value of a map.
fn expand_map(values: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    values
        .iter()
        .map(|(key, value)| (key.clone(), expand_env(value)))
        .collect()
}

/// Expand `${VAR}` references using the environment.
///
/// Only the braced form is expanded, so command arguments containing a literal
/// `$` are left alone. An unset variable is left as written and warned about.
fn expand_env(value: &str) -> String {
    expand_env_with(value, |name| std::env::var(name).ok())
}

/// [`expand_env`] with an injectable lookup, for tests.
fn expand_env_with(value: &str, lookup: impl Fn(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find('}') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let name = &after[..end];
        match lookup(name) {
            Some(resolved) => out.push_str(&resolved),
            None => {
                tracing::warn!(variable = %name, "unset variable in MCP config");
                out.push_str(&rest[start..start + 2 + end + 1]);
            }
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// The client's identity, reported to the server.
fn client_info() -> Value {
    json!({ "name": "lupo", "version": env!("CARGO_PKG_VERSION") })
}

/// Build params with the modern `_meta` block merged in.
fn modern_params(params: Value) -> Value {
    let mut object = match params {
        Value::Object(map) => map,
        _ => serde_json::Map::new(),
    };
    object.insert(
        "_meta".into(),
        json!({
            "io.modelcontextprotocol/protocolVersion": MODERN_VERSION,
            "io.modelcontextprotocol/clientInfo": client_info(),
            "io.modelcontextprotocol/clientCapabilities": {}
        }),
    );
    Value::Object(object)
}

/// The versions listed in a `DiscoverResult`.
fn supported_versions(result: &Value) -> Vec<String> {
    result
        .get("supportedVersions")
        .and_then(Value::as_array)
        .map(|versions| {
            versions
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// A tool backed by an MCP server.
struct McpTool {
    definition: ToolDefinition,
    server: String,
    remote: String,
    exposure: Exposure,
    client: Arc<Client>,
}

#[async_trait]
impl Tool for McpTool {
    fn definition(&self) -> ToolDefinition {
        self.definition.clone()
    }

    fn exposure(&self) -> Exposure {
        self.exposure
    }

    async fn execute(&self, arguments: &Value, _context: &ToolContext) -> ToolResult {
        let mut result = call_tool(&self.client, &self.remote, arguments).await;
        if result.is_error
            && let Some(lupo_core::ContentBlock::Text(text)) = result.content.first_mut()
            && !text.text.starts_with("mcp ")
        {
            text.text = format!("mcp `{}`: {}", self.server, text.text);
        }
        result
    }
}

/// A streamable-HTTP MCP transport.
struct HttpTransport {
    client: reqwest::Client,
    url: String,
    headers: BTreeMap<String, String>,
    session: Mutex<Option<String>>,
    next_id: AtomicU64,
}

impl HttpTransport {
    fn new(url: String, headers: BTreeMap<String, String>) -> Self {
        Self {
            client: reqwest::Client::new(),
            url,
            headers,
            session: Mutex::new(None),
            next_id: AtomicU64::new(1),
        }
    }

    /// POST a JSON-RPC message, returning the parsed response body if any.
    async fn send(&self, body: Value, version: Option<&str>) -> Result<Option<Value>, McpError> {
        let mut request = self
            .client
            .post(&self.url)
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .json(&body);
        if let Some(version) = version {
            request = request.header("mcp-protocol-version", version);
        }
        for (key, value) in &self.headers {
            request = request.header(key, value);
        }
        if let Some(session) = self.session.lock().await.clone() {
            request = request.header("mcp-session-id", session);
        }

        let response = request
            .send()
            .await
            .map_err(|err| McpError::Transport(err.to_string()))?;
        if let Some(session) = response.headers().get("mcp-session-id")
            && let Ok(session) = session.to_str()
        {
            *self.session.lock().await = Some(session.to_string());
        }
        let status = response.status();
        let event_stream = response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.contains("text/event-stream"));
        let text = response
            .text()
            .await
            .map_err(|err| McpError::Transport(err.to_string()))?;

        if text.trim().is_empty() {
            if status.is_success() {
                return Ok(None);
            }
            return Err(McpError::Transport(format!("HTTP {status}")));
        }
        let value = if event_stream {
            first_sse_json(&text).ok_or_else(|| McpError::Transport("empty SSE stream".into()))?
        } else {
            serde_json::from_str(&text).map_err(|err| McpError::Transport(err.to_string()))?
        };
        // A JSON-RPC error body is returned even on a 4xx status.
        if value.get("error").is_some() {
            return Ok(Some(value));
        }
        if !status.is_success() {
            return Err(McpError::Transport(format!("HTTP {status}")));
        }
        Ok(Some(value))
    }

    async fn call(
        &self,
        method: &str,
        params: Option<Value>,
        version: Option<&str>,
    ) -> Result<Value, McpError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let body = message(Some(id), method, params);
        let response = self
            .send(body, version)
            .await?
            .ok_or_else(|| McpError::Transport(format!("no response to `{method}`")))?;
        parse_response(response)
    }

    async fn notify(
        &self,
        method: &str,
        params: Option<Value>,
        version: Option<&str>,
    ) -> Result<(), McpError> {
        self.send(message(None, method, params), version).await?;
        Ok(())
    }
}

/// Build a JSON-RPC request (`id` some) or notification (`id` none).
fn message(id: Option<u64>, method: &str, params: Option<Value>) -> Value {
    let mut object = serde_json::Map::new();
    object.insert("jsonrpc".into(), json!("2.0"));
    if let Some(id) = id {
        object.insert("id".into(), json!(id));
    }
    object.insert("method".into(), json!(method));
    if let Some(params) = params {
        object.insert("params".into(), params);
    }
    Value::Object(object)
}

/// Extract the result from a JSON-RPC response, or surface its error.
fn parse_response(value: Value) -> Result<Value, McpError> {
    if let Some(error) = value.get("error") {
        return Err(McpError::Server {
            code: error.get("code").and_then(Value::as_i64).unwrap_or(0),
            message: error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("unknown error")
                .to_string(),
            data: error.get("data").cloned(),
        });
    }
    Ok(value.get("result").cloned().unwrap_or(Value::Null))
}

/// The first JSON payload in an SSE body.
fn first_sse_json(text: &str) -> Option<Value> {
    for line in text.lines() {
        let Some(data) = line.strip_prefix("data:") else {
            continue;
        };
        if let Ok(value) = serde_json::from_str::<Value>(data.trim()) {
            return Some(value);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_text_content_and_error_flag() {
        let result = tool_result(json!({
            "content": [{ "type": "text", "text": "hi" }],
            "isError": true
        }));
        assert!(result.is_error);
        assert_eq!(result.content[0].as_text().unwrap(), "hi");
    }

    #[test]
    fn replaces_non_text_content() {
        let result = tool_result(json!({ "content": [{ "type": "image" }] }));
        assert_eq!(result.content[0].as_text().unwrap(), "[image content]");
    }

    #[test]
    fn parses_the_first_sse_payload() {
        let body =
            "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"ok\":true}}\n\n";
        assert_eq!(first_sse_json(body).unwrap()["result"]["ok"], json!(true));
        assert!(first_sse_json("no data here").is_none());
    }

    #[test]
    fn reports_server_errors_with_data() {
        let error = parse_response(json!({
            "error": { "code": -32022, "message": "nope", "data": { "supported": ["2025-11-25"] } }
        }));
        match error {
            Err(McpError::Server { code, data, .. }) => {
                assert_eq!(code, -32022);
                assert_eq!(data.unwrap()["supported"][0], json!("2025-11-25"));
            }
            other => panic!("expected a server error, got {other:?}"),
        }
    }

    #[test]
    fn sanitizes_and_bounds_tool_names() {
        assert_eq!(exposed_tool_name("files", "read"), "mcp__files__read");
        assert_eq!(
            exposed_tool_name("files", "read.file/v2"),
            "mcp__files__read_file_v2"
        );

        let long = exposed_tool_name("server", &"tool".repeat(40));
        assert!(long.len() <= MAX_TOOL_NAME, "{}", long.len());
        assert_ne!(
            long,
            exposed_tool_name("server", &format!("{}x", "tool".repeat(40)))
        );
    }

    #[test]
    fn expands_environment_variables() {
        let env = |name: &str| match name {
            "TOKEN" => Some("secret".to_string()),
            _ => None,
        };
        assert_eq!(expand_env_with("Bearer ${TOKEN}", env), "Bearer secret");
        assert_eq!(expand_env_with("${MISSING}", env), "${MISSING}");
        assert_eq!(expand_env_with("$1 and ${TOKEN}", env), "$1 and secret");
    }

    #[test]
    fn modern_params_carry_the_version() {
        let params = modern_params(json!({ "name": "x" }));
        assert_eq!(params["name"], json!("x"));
        assert_eq!(
            params["_meta"]["io.modelcontextprotocol/protocolVersion"],
            json!(MODERN_VERSION)
        );
    }

    /// A fake server that answers the given era's methods over a duplex.
    fn fake_server(raw: &Value) -> (Transport, tokio::task::JoinHandle<()>) {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let (client_read, server_write) = tokio::io::duplex(8192);
        let (server_read, client_write) = tokio::io::duplex(8192);
        let template = raw.clone();
        let handle = tokio::spawn(async move {
            let mut lines = BufReader::new(server_read).lines();
            let mut out = server_write;
            while let Ok(Some(line)) = lines.next_line().await {
                let request: Value = serde_json::from_str(&line).unwrap();
                let method = request.get("method").and_then(Value::as_str).unwrap_or("");
                let Some(id) = request.get("id").cloned() else {
                    continue;
                };
                let reply = template.get(method).cloned().unwrap_or_else(
                    || json!({ "error": { "code": -32601, "message": "method not found" } }),
                );
                let body = match reply.get("error") {
                    Some(error) => json!({ "jsonrpc": "2.0", "id": id, "error": error }),
                    None => json!({ "jsonrpc": "2.0", "id": id, "result": reply }),
                };
                out.write_all(format!("{body}\n").as_bytes()).await.unwrap();
                out.flush().await.unwrap();
            }
        });
        (
            Transport::Stdio(Connection::duplex(client_read, client_write)),
            handle,
        )
    }

    #[tokio::test]
    async fn speaks_the_modern_protocol() {
        let replies = json!({
            "server/discover": {
                "resultType": "complete",
                "supportedVersions": [MODERN_VERSION],
                "capabilities": { "tools": {} }
            },
            "tools/list": {
                "tools": [{ "name": "ping", "description": "Ping", "inputSchema": { "type": "object" } }]
            },
            "tools/call": { "content": [{ "type": "text", "text": "pong" }] }
        });
        let (transport, server) = fake_server(&replies);
        let era = negotiate(&transport).await.unwrap();
        assert_eq!(era, Era::Modern);

        let client = Client { transport, era };
        let tools = list_tools(&client).await.unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "ping");

        let result = call_tool(&client, "ping", &json!({})).await;
        assert!(!result.is_error);
        assert_eq!(result.content[0].as_text().unwrap(), "pong");
        server.abort();
    }

    #[tokio::test]
    async fn falls_back_to_the_legacy_handshake() {
        let replies = json!({
            "initialize": { "protocolVersion": LEGACY_VERSION },
            "tools/list": { "tools": [{ "name": "ping", "description": "", "inputSchema": {} }] }
        });
        let (transport, server) = fake_server(&replies);
        let era = negotiate(&transport).await.unwrap();
        assert_eq!(era, Era::Legacy);

        let client = Client { transport, era };
        let tools = list_tools(&client).await.unwrap();
        assert_eq!(tools[0].name, "ping");
        server.abort();
    }

    /// End-to-end over a real subprocess, exercising `Connection::spawn`.
    #[cfg(unix)]
    #[tokio::test]
    async fn connects_to_a_real_stdio_server() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("server.sh");
        std::fs::write(
            &script,
            r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  [ -z "$id" ] && continue
  case "$line" in
    *server/discover*) result='{"supportedVersions":["2026-07-28"],"capabilities":{"tools":{}}}' ;;
    *tools/list*) result='{"tools":[{"name":"ping","description":"Ping","inputSchema":{"type":"object"}}]}' ;;
    *tools/call*) result='{"content":[{"type":"text","text":"pong"}]}' ;;
    *) result='{}' ;;
  esac
  printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$result"
done
"#,
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let server = McpServer {
            command: Some(script.to_string_lossy().into_owned()),
            ..McpServer::default()
        };
        let client = connect(&server, dir.path()).await.unwrap();
        assert_eq!(client.era, Era::Modern);

        let tools = list_tools(&client).await.unwrap();
        assert_eq!(tools[0].name, "ping");
        let result = call_tool(&client, "ping", &json!({})).await;
        assert_eq!(result.content[0].as_text().unwrap(), "pong");
    }

    #[tokio::test]
    async fn rejects_a_modern_server_without_our_version() {
        let replies = json!({
            "server/discover": {
                "error": { "code": UNSUPPORTED_VERSION, "message": "nope", "data": { "supported": ["2025-11-25"] } }
            }
        });
        let (transport, server) = fake_server(&replies);
        let error = negotiate(&transport).await.unwrap_err();
        assert!(matches!(error, McpError::Config(_)));
        server.abort();
    }
}
