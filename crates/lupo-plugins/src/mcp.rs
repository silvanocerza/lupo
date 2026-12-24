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
//!
//! Each transport also exposes a **push** channel: notifications the server
//! sends (list changes, resource updates) are read on a background task and
//! queued, so no `Connection` buffer grows unbounded and the client can act on
//! them. `subscriptions/listen` opens a long-lived request whose id is the
//! subscription id those pushes are correlated by.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use lupo_core::{Mcp, McpAuth, McpExposure, McpServer, ToolDefinition};
use lupo_tools::{Exposure, Tool, ToolContext, ToolRegistry, ToolResult};
use serde_json::{Value, json};
use tokio::sync::{Mutex, mpsc, oneshot};

use crate::jsonrpc::RpcError;
use crate::manifest::CommandSpec;
use crate::mcp_oauth::{self, TokenStore, Tokens};
use crate::plugin::{Plugin, PluginApi, PluginResult};
use crate::rpc::{Connection, Incoming};

/// The modern (handshake-free) protocol version Lupo prefers.
const MODERN_VERSION: &str = "2026-07-28";
/// The legacy protocol version used for the `initialize` handshake.
const LEGACY_VERSION: &str = "2025-06-18";
/// JSON-RPC code for `UnsupportedProtocolVersionError`.
const UNSUPPORTED_VERSION: i64 = -32022;
/// How long the `server/discover` probe waits before assuming a legacy server.
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long an ordinary call waits for its result.
const CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// How many consecutive reconnect failures before giving up.
const RECONNECT_ATTEMPTS: u32 = 5;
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
    config_dir: PathBuf,
}

impl McpPlugin {
    /// Connect to the configured servers, running stdio servers in `cwd` and
    /// storing OAuth tokens under `config_dir`.
    pub fn new(config: Mcp, cwd: impl Into<PathBuf>, config_dir: impl Into<PathBuf>) -> Self {
        Self {
            config,
            cwd: cwd.into(),
            config_dir: config_dir.into(),
        }
    }
}

#[async_trait]
impl Plugin for McpPlugin {
    fn name(&self) -> &str {
        "mcp"
    }

    async fn init(&self, api: &mut PluginApi) -> PluginResult {
        let owner = api.owner().to_string();
        let registry = api.tools();
        for (name, server) in &self.config.servers {
            if !server.is_enabled() {
                tracing::warn!(server = %name, "skipping MCP server: disabled or misconfigured");
                continue;
            }
            if let Err(err) = Server::start(
                name,
                server,
                &self.cwd,
                &self.config_dir,
                registry.clone(),
                owner.clone(),
            )
            .await
            {
                tracing::warn!(server = %name, error = %err, "failed to start MCP server");
            }
        }
        Ok(())
    }
}

/// A running MCP server: its connection, caches, subscription, and the tools it
/// has contributed to the live registry.
struct Server {
    name: String,
    exposure: Exposure,
    /// The config, kept so the transport can be re-created on reconnect.
    config: McpServer,
    cwd: PathBuf,
    config_dir: PathBuf,
    /// The current connection; replaced on reconnect.
    client: Mutex<Arc<Client>>,
    registry: Arc<ToolRegistry>,
    owner: String,
    /// Remote tool name -> exposed name, so removed tools can be pruned.
    exposed: Mutex<BTreeMap<String, String>>,
    /// Resource URI -> rendered contents.
    resources: Mutex<BTreeMap<String, String>>,
    /// Cached `resources/list` and `resources/templates/list` renderings.
    resource_lists: Mutex<BTreeMap<&'static str, String>>,
    /// Cached `prompts/list` rendering and `prompts/get` results by name.
    prompt_list: Mutex<Option<String>>,
    prompts: Mutex<BTreeMap<String, String>>,
    /// URIs subscribed for update notifications.
    subscriptions: Mutex<BTreeSet<String>>,
    /// The current `subscriptions/listen` id.
    subscription: Mutex<Option<u64>>,
}

impl Server {
    /// Connect, register the server's tools and facades, and start listening.
    async fn start(
        name: &str,
        config: &McpServer,
        cwd: &Path,
        config_dir: &Path,
        registry: Arc<ToolRegistry>,
        owner: String,
    ) -> Result<Arc<Self>, McpError> {
        let client = Arc::new(connect(config, cwd, name, config_dir).await?);
        let server = Arc::new(Self {
            name: name.to_string(),
            exposure: exposure(config.exposure),
            config: config.clone(),
            cwd: cwd.to_path_buf(),
            config_dir: config_dir.to_path_buf(),
            client: Mutex::new(client),
            registry,
            owner,
            exposed: Mutex::new(BTreeMap::new()),
            resources: Mutex::new(BTreeMap::new()),
            resource_lists: Mutex::new(BTreeMap::new()),
            prompt_list: Mutex::new(None),
            prompts: Mutex::new(BTreeMap::new()),
            subscriptions: Mutex::new(BTreeSet::new()),
            subscription: Mutex::new(None),
        });
        server.register_facades();
        server.refresh_tools().await?;
        let running = server.clone();
        tokio::spawn(async move { running.run().await });
        Ok(server)
    }

    /// Contribute the `resources` and `prompts` facade tools.
    fn register_facades(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        self.registry.register_owned(
            &self.owner,
            Arc::new(FacadeTool {
                definition: ToolDefinition::new(
                    format!("mcp__{}__resources", self.name),
                    "List, read, or subscribe to this MCP server's resources.",
                    json!({
                        "type": "object",
                        "required": ["action"],
                        "properties": {
                            "action": { "type": "string", "enum": ["list", "templates", "read"] },
                            "uri": { "type": "string", "description": "Resource URI, for `read`." }
                        },
                        "additionalProperties": false
                    }),
                ),
                server: weak.clone(),
                kind: Facade::Resources,
            }),
        );
        self.registry.register_owned(
            &self.owner,
            Arc::new(FacadeTool {
                definition: ToolDefinition::new(
                    format!("mcp__{}__prompts", self.name),
                    "List this MCP server's prompts, or render one with arguments.",
                    json!({
                        "type": "object",
                        "required": ["action"],
                        "properties": {
                            "action": { "type": "string", "enum": ["list", "get"] },
                            "name": { "type": "string", "description": "Prompt name, for `get`." },
                            "arguments": { "type": "object", "description": "Prompt arguments, for `get`." }
                        },
                        "additionalProperties": false
                    }),
                ),
                server: weak,
                kind: Facade::Prompts,
            }),
        );
    }

    /// Re-list the server's tools and reconcile the live registry.
    /// The current connection (it is replaced on reconnect).
    async fn client(&self) -> Arc<Client> {
        self.client.lock().await.clone()
    }

    /// Re-list the server's tools and reconcile the live registry.
    async fn refresh_tools(self: &Arc<Self>) -> Result<(), McpError> {
        let client = self.client().await;
        let remote = list_tools(&client).await?;
        let mut exposed = self.exposed.lock().await;
        let mut keep = BTreeSet::new();
        for tool in remote {
            let name = exposed_tool_name(&self.name, &tool.name);
            keep.insert(name.clone());
            self.registry.register_owned(
                &self.owner,
                Arc::new(McpTool {
                    definition: ToolDefinition::new(name.clone(), tool.description, tool.schema),
                    server: Arc::downgrade(self),
                    remote: tool.name.clone(),
                    exposure: self.exposure,
                }),
            );
            exposed.insert(tool.name, name);
        }
        for name in exposed.values().filter(|name| !keep.contains(*name)) {
            self.registry.remove_owned(&self.owner, name);
        }
        exposed.retain(|_, name| keep.contains(name));
        Ok(())
    }

    /// Replace the transport, dropping every cache that may be stale.
    async fn reconnect(&self) -> Result<(), McpError> {
        let client =
            Arc::new(connect(&self.config, &self.cwd, &self.name, &self.config_dir).await?);
        *self.client.lock().await = client;
        self.resources.lock().await.clear();
        self.resource_lists.lock().await.clear();
        *self.prompt_list.lock().await = None;
        self.prompts.lock().await.clear();
        self.subscription.lock().await.take();
        Ok(())
    }

    /// Run the notification loop, reconnecting on a transport failure.
    async fn run(self: Arc<Self>) {
        let mut failures = 0u32;
        loop {
            self.subscribe().await;
            while let Some(push) = self.client().await.push().await {
                failures = 0;
                self.handle(push).await;
            }
            if failures >= RECONNECT_ATTEMPTS {
                tracing::warn!(server = %self.name, "giving up on the MCP connection");
                return;
            }
            let delay = Duration::from_secs(1 << failures.min(5));
            tracing::warn!(server = %self.name, ?delay, "MCP transport closed; reconnecting");
            tokio::time::sleep(delay).await;
            match self.reconnect().await {
                Ok(()) => {
                    failures = 0;
                    if let Err(err) = self.refresh_tools().await {
                        tracing::warn!(server = %self.name, error = %err, "failed to refresh MCP tools");
                    }
                }
                Err(err) => {
                    tracing::warn!(server = %self.name, error = %err, "MCP reconnect failed");
                    failures += 1;
                }
            }
        }
    }

    /// Open `subscriptions/listen` with the current filter.
    async fn subscribe(&self) {
        let resources: Vec<String> = self.subscriptions.lock().await.iter().cloned().collect();
        let filter = json!({
            "toolsListChanged": true,
            "promptsListChanged": true,
            "resourcesListChanged": true,
            "resourceSubscriptions": resources
        });
        match self.client().await.subscribe(filter).await {
            Ok(id) => *self.subscription.lock().await = Some(id),
            Err(err) => {
                tracing::debug!(server = %self.name, error = %err, "MCP subscriptions unavailable")
            }
        }
    }

    /// Subscribe to a resource the model just read.
    async fn subscribe_resource(&self, uri: &str) {
        if !self.subscriptions.lock().await.insert(uri.to_string()) {
            return;
        }
        // Cancel the old stream and re-open with the widened filter. On HTTP the
        // old SSE stream may linger until the server closes it.
        if let Some(id) = self.subscription.lock().await.take() {
            let _ = self
                .client()
                .await
                .notify("notifications/cancelled", json!({ "requestId": id }))
                .await;
        }
        self.subscribe().await;
    }

    /// React to a pushed notification.
    async fn handle(self: &Arc<Self>, push: Push) {
        match push.method.as_str() {
            "notifications/tools/list_changed" => {
                if let Err(err) = self.refresh_tools().await {
                    tracing::warn!(server = %self.name, error = %err, "failed to refresh MCP tools");
                }
            }
            "notifications/prompts/list_changed" => {
                *self.prompt_list.lock().await = None;
                self.prompts.lock().await.clear();
            }
            "notifications/resources/list_changed" => {
                self.resource_lists.lock().await.clear();
            }
            "notifications/resources/updated" => {
                if let Some(uri) = push.params.get("uri").and_then(Value::as_str) {
                    self.resources.lock().await.remove(uri);
                }
            }
            _ => {}
        }
    }

    /// Call a remote tool, mapping errors into a tool result.
    async fn call_tool(&self, remote: &str, arguments: &Value) -> ToolResult {
        let client = self.client().await;
        match call_tool_raw(&client, remote, arguments).await {
            Ok(result) => tool_result(result),
            Err(err) => self.error(err),
        }
    }

    /// The `resources` facade.
    async fn resources_tool(&self, arguments: &Value) -> ToolResult {
        match arguments.get("action").and_then(Value::as_str) {
            Some("list") => self.list_resources(false).await,
            Some("templates") => self.list_resources(true).await,
            Some("read") => {
                let Some(uri) = arguments.get("uri").and_then(Value::as_str) else {
                    return ToolResult::error("`uri` is required to read a resource");
                };
                match self.read_resource(uri).await {
                    Ok(text) => ToolResult::text(text),
                    Err(err) => self.error(err),
                }
            }
            other => ToolResult::error(format!("unknown resources action `{other:?}`")),
        }
    }

    async fn list_resources(&self, templates: bool) -> ToolResult {
        let key = if templates { "templates" } else { "list" };
        if let Some(cached) = self.resource_lists.lock().await.get(key) {
            return ToolResult::text(cached.clone());
        }
        let method = if templates {
            "resources/templates/list"
        } else {
            "resources/list"
        };
        let result = match self.client().await.call(method, json!({})).await {
            Ok(result) => result,
            Err(err) => return self.error(err),
        };
        let field = if templates {
            "resourceTemplates"
        } else {
            "resources"
        };
        let mut lines = Vec::new();
        for entry in result
            .get(field)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let uri = entry
                .get("uri")
                .or_else(|| entry.get("uriTemplate"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let name = entry.get("name").and_then(Value::as_str).unwrap_or("");
            let description = entry
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("");
            lines.push(format!("- {uri} ({name}): {description}"));
        }
        if lines.is_empty() {
            lines.push("(none)".to_string());
        }
        let text = lines.join("\n");
        self.resource_lists.lock().await.insert(key, text.clone());
        ToolResult::text(text)
    }

    async fn read_resource(&self, uri: &str) -> Result<String, McpError> {
        if let Some(cached) = self.resources.lock().await.get(uri) {
            return Ok(cached.clone());
        }
        let result = self
            .client()
            .await
            .call("resources/read", json!({ "uri": uri }))
            .await?;
        let text = render_contents(&result);
        self.resources
            .lock()
            .await
            .insert(uri.to_string(), text.clone());
        self.subscribe_resource(uri).await;
        Ok(text)
    }

    /// The `prompts` facade.
    async fn prompts_tool(&self, arguments: &Value) -> ToolResult {
        match arguments.get("action").and_then(Value::as_str) {
            Some("list") => self.list_prompts().await,
            Some("get") => {
                let Some(name) = arguments.get("name").and_then(Value::as_str) else {
                    return ToolResult::error("`name` is required to get a prompt");
                };
                let args = arguments
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let key = format!("{name}:{args}");
                if let Some(cached) = self.prompts.lock().await.get(&key) {
                    return ToolResult::text(cached.clone());
                }
                let result = match self
                    .client()
                    .await
                    .call("prompts/get", json!({ "name": name, "arguments": args }))
                    .await
                {
                    Ok(result) => result,
                    Err(err) => return self.error(err),
                };
                let text = render_prompt(&result);
                self.prompts.lock().await.insert(key, text.clone());
                ToolResult::text(text)
            }
            other => ToolResult::error(format!("unknown prompts action `{other:?}`")),
        }
    }

    async fn list_prompts(&self) -> ToolResult {
        if let Some(cached) = self.prompt_list.lock().await.clone() {
            return ToolResult::text(cached);
        }
        let result = match self.client().await.call("prompts/list", json!({})).await {
            Ok(result) => result,
            Err(err) => return self.error(err),
        };
        let mut lines = Vec::new();
        for prompt in result
            .get("prompts")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let name = prompt.get("name").and_then(Value::as_str).unwrap_or("");
            let description = prompt
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("");
            let args: Vec<&str> = prompt
                .get("arguments")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|arg| arg.get("name").and_then(Value::as_str))
                .collect();
            if args.is_empty() {
                lines.push(format!("- {name}: {description}"));
            } else {
                lines.push(format!("- {name}({}): {description}", args.join(", ")));
            }
        }
        if lines.is_empty() {
            lines.push("(none)".to_string());
        }
        let text = lines.join("\n");
        *self.prompt_list.lock().await = Some(text.clone());
        ToolResult::text(text)
    }

    /// A tool error prefixed with the server name.
    fn error(&self, err: McpError) -> ToolResult {
        ToolResult::error(format!("mcp `{}`: {err}", self.name))
    }
}

/// Render a `resources/read` result.
fn render_contents(result: &Value) -> String {
    let mut out = Vec::new();
    for block in result
        .get("contents")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let uri = block.get("uri").and_then(Value::as_str).unwrap_or("");
        if let Some(text) = block.get("text").and_then(Value::as_str) {
            out.push(format!("# {uri}\n{text}"));
        } else if let Some(blob) = block.get("blob").and_then(Value::as_str) {
            let mime = block
                .get("mimeType")
                .and_then(Value::as_str)
                .unwrap_or("application/octet-stream");
            out.push(format!("# {uri}\n[binary {mime}, {} bytes]", blob.len()));
        }
    }
    if out.is_empty() {
        out.push("(no contents)".to_string());
    }
    out.join("\n\n")
}

/// Render a `prompts/get` result as text.
fn render_prompt(result: &Value) -> String {
    let mut out = Vec::new();
    for message in result
        .get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let role = message
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("user");
        let text = message
            .get("content")
            .and_then(|content| content.get("text"))
            .and_then(Value::as_str)
            .unwrap_or("");
        out.push(format!("[{role}]\n{text}"));
    }
    if out.is_empty() {
        out.push("(no messages)".to_string());
    }
    out.join("\n\n")
}

/// Which facade a [`FacadeTool`] is.
#[derive(Clone, Copy)]
enum Facade {
    Resources,
    Prompts,
}

/// The `resources`/`prompts` tool for one server.
struct FacadeTool {
    definition: ToolDefinition,
    server: Weak<Server>,
    kind: Facade,
}

#[async_trait]
impl Tool for FacadeTool {
    fn definition(&self) -> ToolDefinition {
        self.definition.clone()
    }

    async fn execute(&self, arguments: &Value, _context: &ToolContext) -> ToolResult {
        let Some(server) = self.server.upgrade() else {
            return ToolResult::error("the MCP server is no longer running");
        };
        match self.kind {
            Facade::Resources => server.resources_tool(arguments).await,
            Facade::Prompts => server.prompts_tool(arguments).await,
        }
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
    transport: Arc<dyn Transport>,
    era: Era,
}

impl Client {
    /// Call a method, adding the modern `_meta` block when needed.
    async fn call(&self, method: &str, params: Value) -> Result<Value, McpError> {
        let params = match self.era {
            Era::Modern => modern_params(params),
            Era::Legacy => params,
        };
        let result = self
            .transport
            .call(method, params, self.era.version(), CALL_TIMEOUT)
            .await?;
        // MRTR: Lupo declares no client capabilities, so a server must not ask
        // for input. Surface it instead of hanging.
        if result.get("resultType").and_then(Value::as_str) == Some("input_required") {
            return Err(McpError::Config(format!(
                "`{method}` requires client input, which Lupo does not provide"
            )));
        }
        Ok(result)
    }

    /// Send a notification.
    async fn notify(&self, method: &str, params: Value) -> Result<(), McpError> {
        let params = match self.era {
            Era::Modern => modern_params(params),
            Era::Legacy => params,
        };
        self.transport
            .notify(method, params, self.era.version())
            .await
    }

    /// Open a long-lived subscription and return its id.
    async fn subscribe(&self, filter: Value) -> Result<u64, McpError> {
        let params = json!({ "notifications": filter });
        let params = match self.era {
            Era::Modern => modern_params(params),
            Era::Legacy => params,
        };
        self.transport
            .open_stream("subscriptions/listen", params, self.era.version())
            .await
    }

    /// The next message the server pushed (notification or request).
    async fn push(&self) -> Option<Push> {
        self.transport.push().await
    }
}

/// A message the server pushed to the client.
#[derive(Debug, Clone)]
struct Push {
    /// The JSON-RPC method (e.g. `notifications/tools/list_changed`).
    method: String,
    /// The notification parameters.
    params: Value,
}

/// A live connection to one MCP server.
#[async_trait]
trait Transport: Send + Sync {
    /// Send a request and await its result.
    async fn call(
        &self,
        method: &str,
        params: Value,
        version: &str,
        timeout: Duration,
    ) -> Result<Value, McpError>;

    /// Send a notification.
    async fn notify(&self, method: &str, params: Value, version: &str) -> Result<(), McpError>;

    /// Open a long-lived request (`subscriptions/listen`) and return its id.
    ///
    /// Pushed notifications arrive on [`Transport::push`].
    async fn open_stream(
        &self,
        method: &str,
        params: Value,
        version: &str,
    ) -> Result<u64, McpError>;

    /// The next pushed message, or `None` once the transport has closed.
    async fn push(&self) -> Option<Push>;
}

/// A stdio transport over the plugin JSON-RPC [`Connection`].
struct StdioTransport {
    connection: Arc<Connection>,
    pushes: Mutex<mpsc::UnboundedReceiver<Push>>,
}

impl StdioTransport {
    fn new(connection: Connection) -> Self {
        let connection = Arc::new(connection);
        let (tx, rx) = mpsc::unbounded_channel();
        let pump = connection.clone();
        tokio::spawn(async move {
            while let Some(incoming) = pump.next().await {
                let push = match incoming {
                    Incoming::Notification(notification) => Push {
                        method: notification.method,
                        params: notification.params.unwrap_or(Value::Null),
                    },
                    Incoming::Request(request) => Push {
                        method: request.method,
                        params: request.params.unwrap_or(Value::Null),
                    },
                };
                if tx.send(push).is_err() {
                    break;
                }
            }
        });
        Self {
            connection,
            pushes: Mutex::new(rx),
        }
    }
}

#[async_trait]
impl Transport for StdioTransport {
    async fn call(
        &self,
        method: &str,
        params: Value,
        _version: &str,
        timeout: Duration,
    ) -> Result<Value, McpError> {
        self.connection
            .call_with_timeout(method, Some(params), timeout)
            .await
            .map_err(server_error)
    }

    async fn notify(&self, method: &str, params: Value, _version: &str) -> Result<(), McpError> {
        self.connection
            .notify(method, Some(params))
            .map_err(server_error)
    }

    async fn open_stream(
        &self,
        method: &str,
        params: Value,
        _version: &str,
    ) -> Result<u64, McpError> {
        let (id, response) = self
            .connection
            .start(method, Some(params))
            .await
            .map_err(server_error)?;
        tokio::spawn(async move {
            // The response is the subscription's graceful closure, or a drop.
            if response.await.is_err() {}
        });
        Ok(id)
    }

    async fn push(&self) -> Option<Push> {
        self.pushes.lock().await.recv().await
    }
}

/// The outcome of a POST.
enum Posted {
    /// A single JSON response.
    Value(Value),
    /// An SSE stream; the receiver yields the final response.
    Stream(oneshot::Receiver<Result<Value, McpError>>),
}

/// A streamable-HTTP MCP transport.
/// OAuth state for an HTTP server.
struct Auth {
    server: String,
    config: McpServer,
    store: TokenStore,
    tokens: Mutex<Option<Tokens>>,
}

struct HttpTransport {
    client: reqwest::Client,
    url: String,
    headers: BTreeMap<String, String>,
    auth: Option<Arc<Auth>>,
    next_id: AtomicU64,
    sender: mpsc::UnboundedSender<Push>,
    pushes: Mutex<mpsc::UnboundedReceiver<Push>>,
}

impl HttpTransport {
    fn new(url: String, headers: BTreeMap<String, String>, auth: Option<Arc<Auth>>) -> Self {
        let (sender, pushes) = mpsc::unbounded_channel();
        Self {
            client: reqwest::Client::new(),
            url,
            headers,
            auth,
            next_id: AtomicU64::new(1),
            sender,
            pushes: Mutex::new(pushes),
        }
    }

    /// Build and send a POST, attaching the bearer token when one is known.
    async fn send(&self, body: &Value, version: &str) -> Result<reqwest::Response, McpError> {
        let mut request = self
            .client
            .post(&self.url)
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("mcp-protocol-version", version)
            .json(body);
        for (key, value) in &self.headers {
            request = request.header(key, value);
        }
        if let Some(auth) = &self.auth
            && let Some(token) = self.bearer(auth).await
        {
            request = request.header("authorization", format!("Bearer {token}"));
        }
        request
            .send()
            .await
            .map_err(|err| McpError::Transport(err.to_string()))
    }

    /// The cached bearer token, loading it from disk once.
    async fn bearer(&self, auth: &Auth) -> Option<String> {
        let mut cached = auth.tokens.lock().await;
        if cached.is_none() {
            *cached = auth.store.load();
        }
        let tokens = cached.as_ref()?;
        (!tokens.is_expired()).then(|| tokens.access_token.clone())
    }

    /// Obtain a token: refresh if possible, otherwise run the full flow.
    async fn authorize(
        &self,
        auth: &Auth,
        challenge: &mcp_oauth::Challenge,
        extra_scope: Option<&str>,
    ) -> Result<(), McpError> {
        let existing = {
            let mut cached = auth.tokens.lock().await;
            if cached.is_none() {
                *cached = auth.store.load();
            }
            cached.clone()
        };
        if extra_scope.is_none()
            && let Some(tokens) = &existing
            && tokens.refresh_token.is_some()
            && let Ok(refreshed) = mcp_oauth::refresh(tokens, &auth.config).await
        {
            let _ = auth.store.save(&refreshed);
            *auth.tokens.lock().await = Some(refreshed);
            return Ok(());
        }
        let tokens = mcp_oauth::authorize(
            &auth.server,
            &auth.config,
            &auth.store,
            challenge,
            extra_scope,
        )
        .await
        .map_err(|err| McpError::Transport(err.to_string()))?;
        *auth.tokens.lock().await = Some(tokens);
        Ok(())
    }

    /// POST a message, authorizing on `401`.
    ///
    /// Every POST carries `MCP-Protocol-Version`.
    async fn post(&self, body: &Value, version: &str) -> Result<Posted, McpError> {
        if let Some(auth) = &self.auth
            && auth.config.auth == McpAuth::Oauth
            && self.bearer(auth).await.is_none()
        {
            self.authorize(auth, &mcp_oauth::Challenge::default(), None)
                .await?;
        }

        let mut response = self.send(body, version).await?;
        let unauthorized = response.status() == reqwest::StatusCode::UNAUTHORIZED;
        let step_up = response.status() == reqwest::StatusCode::FORBIDDEN;
        if (unauthorized || step_up)
            && let Some(auth) = &self.auth
        {
            let challenge = mcp_oauth::parse_challenge(&www_authenticate(&response));
            if !step_up || challenge.error.as_deref() == Some("insufficient_scope") {
                let previous = auth
                    .tokens
                    .lock()
                    .await
                    .as_ref()
                    .and_then(|tokens| tokens.scope.clone());
                let extra = step_up.then(|| {
                    mcp_oauth::union_scope(challenge.scope.as_deref(), previous.as_deref())
                        .unwrap_or_default()
                });
                self.authorize(auth, &challenge, extra.as_deref()).await?;
                response = self.send(body, version).await?;
            }
        }
        let status = response.status();
        let event_stream = response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.contains("text/event-stream"));

        if event_stream {
            return Ok(Posted::Stream(self.read_stream(response)));
        }

        let text = response
            .text()
            .await
            .map_err(|err| McpError::Transport(err.to_string()))?;
        if text.trim().is_empty() {
            return if status.is_success() {
                Ok(Posted::Value(Value::Null))
            } else {
                Err(McpError::Transport(format!("HTTP {status}")))
            };
        }
        let value: Value =
            serde_json::from_str(&text).map_err(|err| McpError::Transport(err.to_string()))?;
        // A JSON-RPC error body arrives even on a 4xx status.
        if value.get("error").is_some() || status.is_success() {
            Ok(Posted::Value(value))
        } else {
            Err(McpError::Transport(format!("HTTP {status}")))
        }
    }

    /// Read an SSE response, queueing notifications and resolving the final
    /// JSON-RPC response. Resumability (`Last-Event-ID`) is not used.
    fn read_stream(
        &self,
        response: reqwest::Response,
    ) -> oneshot::Receiver<Result<Value, McpError>> {
        let (done_tx, done_rx) = oneshot::channel();
        let sender = self.sender.clone();
        tokio::spawn(async move {
            let mut done = Some(done_tx);
            let mut stream = response.bytes_stream();
            let mut buffer = String::new();
            'outer: while let Some(chunk) = stream.next().await {
                match chunk {
                    Ok(bytes) => {
                        buffer.push_str(&String::from_utf8_lossy(&bytes).replace("\r\n", "\n"));
                        while let Some(event) = take_sse_event(&mut buffer) {
                            for data in sse_data(&event) {
                                let Ok(value) = serde_json::from_str::<Value>(&data) else {
                                    continue;
                                };
                                if value.get("method").is_none() {
                                    // The final response terminates the stream.
                                    if let Some(done) = done.take() {
                                        let _ = done.send(parse_response(value));
                                    }
                                    break 'outer;
                                }
                                let method = value
                                    .get("method")
                                    .and_then(Value::as_str)
                                    .unwrap_or_default()
                                    .to_string();
                                let params = value.get("params").cloned().unwrap_or(Value::Null);
                                if sender.send(Push { method, params }).is_err() {
                                    break 'outer;
                                }
                            }
                        }
                    }
                    Err(err) => {
                        tracing::debug!(error = %err, "MCP SSE stream ended");
                        break;
                    }
                }
            }
            if let Some(done) = done.take() {
                let _ = done.send(Ok(Value::Null));
            }
        });
        done_rx
    }
}

#[async_trait]
impl Transport for HttpTransport {
    async fn call(
        &self,
        method: &str,
        params: Value,
        version: &str,
        timeout: Duration,
    ) -> Result<Value, McpError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let body = message(Some(id), method, Some(params));
        match self.post(&body, version).await? {
            Posted::Value(value) => parse_response(value),
            Posted::Stream(response) => {
                let result = tokio::time::timeout(timeout, response)
                    .await
                    .map_err(|_| McpError::Transport(format!("`{method}` timed out")))?;
                result.map_err(|_| McpError::Transport("stream closed".into()))?
            }
        }
    }

    async fn notify(&self, method: &str, params: Value, version: &str) -> Result<(), McpError> {
        self.post(&message(None, method, Some(params)), version)
            .await?;
        Ok(())
    }

    async fn open_stream(
        &self,
        method: &str,
        params: Value,
        version: &str,
    ) -> Result<u64, McpError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let body = message(Some(id), method, Some(params));
        if let Posted::Value(value) = self.post(&body, version).await? {
            // A non-streaming server closed the subscription immediately.
            let _ = parse_response(value);
        }
        Ok(id)
    }

    async fn push(&self) -> Option<Push> {
        self.pushes.lock().await.recv().await
    }
}

/// Split one complete SSE event (terminated by a blank line) off `buffer`.
fn take_sse_event(buffer: &mut String) -> Option<String> {
    let end = buffer.find("\n\n")?;
    let event = buffer[..end].to_string();
    buffer.drain(..end + 2);
    Some(event)
}

/// The `data:` payloads of an SSE event, ignoring comments and other fields.
fn sse_data(event: &str) -> Vec<String> {
    event
        .lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .map(|data| data.trim().to_string())
        .filter(|data| !data.is_empty())
        .collect()
}

/// Connect to a server and select a protocol era.
async fn connect(
    server: &McpServer,
    cwd: &Path,
    name: &str,
    config_dir: &Path,
) -> Result<Client, McpError> {
    let transport: Arc<dyn Transport> = if let Some(command) = &server.command {
        let spec = CommandSpec {
            program: command.clone(),
            args: server.args.clone(),
            env: expand_map(&server.env),
            cwd: Some(cwd.to_path_buf()),
        };
        Arc::new(StdioTransport::new(
            Connection::spawn(&spec).map_err(|err| McpError::Transport(err.to_string()))?,
        ))
    } else if let Some(url) = &server.url {
        let auth = (server.auth != McpAuth::None).then(|| {
            Arc::new(Auth {
                server: name.to_string(),
                config: server.clone(),
                store: TokenStore::new(config_dir, name),
                tokens: Mutex::new(None),
            })
        });
        Arc::new(HttpTransport::new(
            expand_env(url),
            expand_map(&server.headers),
            auth,
        ))
    } else {
        return Err(McpError::Config("no command or url".into()));
    };

    let era = negotiate(&transport).await?;
    Ok(Client { transport, era })
}

/// Probe with `server/discover`, falling back to the legacy handshake.
async fn negotiate(transport: &Arc<dyn Transport>) -> Result<Era, McpError> {
    let probe = transport
        .call(
            "server/discover",
            modern_params(json!({})),
            MODERN_VERSION,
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
async fn initialize_legacy(transport: &Arc<dyn Transport>) -> Result<(), McpError> {
    transport
        .call(
            "initialize",
            json!({
                "protocolVersion": LEGACY_VERSION,
                "capabilities": {},
                "clientInfo": client_info()
            }),
            LEGACY_VERSION,
            PROBE_TIMEOUT,
        )
        .await?;
    let _ = transport
        .notify("notifications/initialized", Value::Null, LEGACY_VERSION)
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

/// Call a remote tool.
async fn call_tool_raw(client: &Client, name: &str, arguments: &Value) -> Result<Value, McpError> {
    client
        .call(
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        )
        .await
}

#[cfg(test)]
/// Call a remote tool and map its content, for tests.
async fn call_tool(client: &Client, name: &str, arguments: &Value) -> ToolResult {
    match call_tool_raw(client, name, arguments).await {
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
    server: Weak<Server>,
    remote: String,
    exposure: Exposure,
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
        let Some(server) = self.server.upgrade() else {
            return ToolResult::error("the MCP server is no longer running");
        };
        server.call_tool(&self.remote, arguments).await
    }
}

/// The `WWW-Authenticate` header of a response, if any.
fn www_authenticate(response: &reqwest::Response) -> String {
    response
        .headers()
        .get("www-authenticate")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_string()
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

/// Map a transport JSON-RPC error onto [`McpError`].
fn server_error(error: RpcError) -> McpError {
    McpError::Server {
        code: error.code,
        message: error.message,
        data: error.data,
    }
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
    fn parses_sse_events_and_data() {
        let mut buffer = String::from("data: {\"a\":1}\n\ndata: 2\n\n");
        let first = take_sse_event(&mut buffer).unwrap();
        assert_eq!(sse_data(&first), ["{\"a\":1}"]);
        let second = take_sse_event(&mut buffer).unwrap();
        assert_eq!(sse_data(&second), ["2"]);
        assert_eq!(sse_data(": keep-alive"), Vec::<String>::new());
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
        assert!(long.len() <= MAX_TOOL_NAME, "{long}");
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

    /// A fake server that answers the methods in `raw` over a duplex.
    fn fake_server(raw: &Value) -> (Arc<dyn Transport>, tokio::task::JoinHandle<()>) {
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
            Arc::new(StdioTransport::new(Connection::duplex(
                client_read,
                client_write,
            ))),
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

    #[tokio::test]
    async fn pushes_server_notifications() {
        use tokio::io::AsyncWriteExt;

        let (client_read, server_write) = tokio::io::duplex(4096);
        let (_server_read, client_write) = tokio::io::duplex(4096);
        let mut out = server_write;
        out.write_all(
            b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/tools/list_changed\",\"params\":{\"_meta\":{\"io.modelcontextprotocol/subscriptionId\":1}}}\n",
        )
        .await
        .unwrap();
        out.flush().await.unwrap();

        let transport = StdioTransport::new(Connection::duplex(client_read, client_write));
        let push = transport.push().await.unwrap();
        assert_eq!(push.method, "notifications/tools/list_changed");
        assert_eq!(
            push.params["_meta"]["io.modelcontextprotocol/subscriptionId"],
            json!(1)
        );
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
    *resources/list*) result='{"resources":[{"uri":"file:///a.txt","name":"a","description":"A file"}]}' ;;
    *resources/read*) result='{"contents":[{"uri":"file:///a.txt","mimeType":"text/plain","text":"hello"}]}' ;;
    *prompts/list*) result='{"prompts":[{"name":"review","description":"Review","arguments":[{"name":"code"}]}]}' ;;
    *prompts/get*) result='{"description":"d","messages":[{"role":"user","content":{"type":"text","text":"Review please"}}]}' ;;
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
        let client = connect(&server, dir.path(), "files", dir.path())
            .await
            .unwrap();
        assert_eq!(client.era, Era::Modern);

        let tools = list_tools(&client).await.unwrap();
        assert_eq!(tools[0].name, "ping");
        let result = call_tool(&client, "ping", &json!({})).await;
        assert_eq!(result.content[0].as_text().unwrap(), "pong");

        // The full server registers facade tools and answers resource/prompt
        // requests through them.
        let registry = Arc::new(ToolRegistry::new());
        Server::start(
            "files",
            &server,
            dir.path(),
            dir.path(),
            registry.clone(),
            "builtin:mcp".to_string(),
        )
        .await
        .unwrap();

        let resources = registry.get("mcp__files__resources").unwrap();
        let listed = resources
            .execute(&json!({ "action": "list" }), &ToolContext::new("."))
            .await;
        assert!(
            listed.content[0]
                .as_text()
                .unwrap()
                .contains("file:///a.txt")
        );
        let read = resources
            .execute(
                &json!({ "action": "read", "uri": "file:///a.txt" }),
                &ToolContext::new("."),
            )
            .await;
        assert!(read.content[0].as_text().unwrap().contains("hello"));

        let prompts = registry.get("mcp__files__prompts").unwrap();
        let listed = prompts
            .execute(&json!({ "action": "list" }), &ToolContext::new("."))
            .await;
        assert!(
            listed.content[0]
                .as_text()
                .unwrap()
                .contains("review(code)")
        );
        let got = prompts
            .execute(
                &json!({ "action": "get", "name": "review", "arguments": { "code": "x" } }),
                &ToolContext::new("."),
            )
            .await;
        assert!(got.content[0].as_text().unwrap().contains("Review please"));
    }
}
