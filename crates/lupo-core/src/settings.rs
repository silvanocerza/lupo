//! Lupo settings (`settings.toml`).
//!
//! User settings live in the config directory; a project can override them with
//! `.lupo/settings.toml`. Sources are deep-merged: nested tables merge key by
//! key, while scalars and arrays from the project replace the user value.
//! Unknown keys are ignored so newer configuration stays loadable.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::paths::Paths;

/// The effective settings for a run.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Default model, e.g. `"openai/gpt-4o"`.
    pub model: Option<String>,
    /// Default thinking/reasoning level.
    pub thinking_level: Option<String>,
    /// Replaces the base system-prompt instructions when set.
    pub system_prompt: Option<String>,
    /// Appended to the system prompt when set.
    pub append_system_prompt: Option<String>,
    /// Default tool selection (allowlist or `+name`/`-name` deltas).
    pub tools: Vec<String>,
    /// Plugin configuration.
    pub plugins: Plugins,
    /// Provider configuration keyed by provider name.
    pub providers: BTreeMap<String, ProviderConfig>,
    /// External hooks run on lifecycle events.
    pub hooks: Vec<HookConfig>,
    /// Permission rules and mode.
    pub permissions: Permissions,
    /// MCP servers exposed through `builtin:mcp`.
    pub mcp: Mcp,
    /// Web fetch/search configuration for `builtin:web`.
    pub web: Web,
    /// Context compaction for `builtin:compaction`.
    pub compaction: Compaction,
    /// Per-model overrides, keyed by model id (the part after `provider/`).
    pub models: BTreeMap<String, ModelConfig>,
}

/// Per-model overrides.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ModelConfig {
    /// Context window in tokens.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    /// Output token cap.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u64>,
    /// Whether the model supports reasoning.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<bool>,
}

/// Context compaction settings.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Compaction {
    /// Set `false` to disable `builtin:compaction` (default true).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Token threshold override; by default the worker uses the model's context
    /// window minus its output reserve.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub threshold_tokens: Option<u64>,
    /// Recent messages to keep (default 6).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keep_recent: Option<usize>,
}

impl Compaction {
    /// Whether the default compactor is contributed (default true).
    pub fn enabled(&self) -> bool {
        self.enabled.unwrap_or(true)
    }

    /// The configured threshold, overriding the model-derived default.
    pub fn threshold_override(&self) -> Option<u64> {
        self.threshold_tokens
    }

    /// How many recent messages to keep.
    pub fn keep_recent(&self) -> usize {
        self.keep_recent.unwrap_or(6)
    }
}

/// Web access for `builtin:web`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Web {
    /// Set `false` to disable `web_fetch` (default true).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Search configuration; absent disables `web_search`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub search: Option<WebSearch>,
}

impl Web {
    /// Whether `web_fetch` is enabled (default true).
    pub fn fetch_enabled(&self) -> bool {
        self.enabled.unwrap_or(true)
    }
}

/// `web_search` configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebSearch {
    /// The search provider.
    pub provider: WebProvider,
    /// Override the provider's default endpoint.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    /// API key, literal or `$VAR`/`${VAR}`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    /// Results to request (default 5).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub results: Option<u32>,
}

impl WebSearch {
    /// The search endpoint: `endpoint` when set, else the provider's default.
    pub fn endpoint_for(&self) -> String {
        self.endpoint.clone().unwrap_or_else(|| {
            match self.provider {
                WebProvider::Brave => "https://api.search.brave.com/res/v1/web/search",
                WebProvider::Searxng => "http://localhost:8080/search",
            }
            .to_string()
        })
    }
}

/// A supported search provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WebProvider {
    /// The Brave Search API.
    Brave,
    /// A SearXNG instance exposing the JSON API.
    Searxng,
}

/// MCP (Model Context Protocol) servers.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Mcp {
    /// Servers keyed by name.
    pub servers: BTreeMap<String, McpServer>,
}

/// One MCP server: stdio when `command` is set, HTTP when `url` is set.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct McpServer {
    /// Executable to run (stdio transport).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// Arguments for `command`.
    pub args: Vec<String>,
    /// Extra environment variables for `command`.
    pub env: BTreeMap<String, String>,
    /// Server URL (HTTP transport).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Extra HTTP headers.
    pub headers: BTreeMap<String, String>,
    /// How the server's tools are exposed to the model.
    pub exposure: McpExposure,
    /// Whether to connect at startup (default true).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// OAuth client id, when the server is pre-registered.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    /// OAuth scopes to request (blank = the challenge or `scopes_supported`).
    pub scopes: Vec<String>,
    /// Authorization behaviour for an HTTP server.
    pub auth: McpAuth,
}

/// How `builtin:mcp` authorizes an HTTP server.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum McpAuth {
    /// Authorize automatically when the server answers `401`.
    #[default]
    Auto,
    /// Always authorize before the first request.
    Oauth,
    /// Never authorize.
    None,
}

impl McpServer {
    /// Whether the server is enabled and exactly one transport is configured.
    pub fn is_enabled(&self) -> bool {
        self.enabled.unwrap_or(true) && self.command.is_some() != self.url.is_some()
    }
}

/// How an MCP server's tools reach the model.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum McpExposure {
    /// Declared to the model and directly callable.
    #[default]
    Direct,
    /// Hidden until a search tool loads it.
    Deferred,
    /// Callable only from codemode scripts.
    Codemode,
    /// Registered but unreachable.
    Hidden,
}

/// How tool calls are permitted when no rule matches.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PermissionMode {
    /// Read-only tools are allowed; other tools need approval.
    #[default]
    Default,
    /// Like `Default`, but file edits are allowed.
    AcceptEdits,
    /// Read-only tools are allowed; mutating tools are denied.
    Plan,
    /// Every tool call is allowed.
    Bypass,
}

impl std::fmt::Display for PermissionMode {
    /// The name as written in `settings.toml`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = match self {
            Self::Default => "default",
            Self::AcceptEdits => "acceptEdits",
            Self::Plan => "plan",
            Self::Bypass => "bypass",
        };
        f.write_str(name)
    }
}

/// Permission configuration for the `builtin:permissions` plugin.
///
/// Rules are `Tool` or `Tool(specifier)` (for example `Bash(npm run *)` or
/// `read(src/*)`). `deny` beats `allow` beats `ask`; an unmatched call falls
/// back to the mode.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Permissions {
    /// The active mode.
    pub mode: PermissionMode,
    /// Rules that allow a call without asking.
    pub allow: Vec<String>,
    /// Rules that require approval.
    pub ask: Vec<String>,
    /// Rules that block a call.
    pub deny: Vec<String>,
}

/// An external hook: a command or HTTP endpoint run when an event fires.
///
/// Exactly one of `command` or `url` must be set. The event is passed as JSON on
/// stdin (command) or as the POST body (url); the hook replies with
/// `{ "decision": ..., "event"?: ... }`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HookConfig {
    /// Event name, e.g. `beforeToolCall` or a custom `namespace:event`.
    pub event: String,
    /// Optional matcher: the tool name for tool events.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matcher: Option<String>,
    /// Command and arguments to run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<Vec<String>>,
    /// URL to POST the event to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Timeout in seconds (default 30).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
}

impl HookConfig {
    /// Whether exactly one target is set and the event is named.
    pub fn is_valid(&self) -> bool {
        !self.event.trim().is_empty() && self.command.is_some() != self.url.is_some()
    }
}

/// Plugin discovery and enablement.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Plugins {
    /// Extra plugin files or directories to load.
    pub paths: Vec<String>,
    /// Plugins to enable, e.g. `"builtin:tools"`.
    pub enabled: Vec<String>,
    /// Plugins to disable.
    pub disabled: Vec<String>,
}

/// Configuration for a single provider.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProviderConfig {
    /// API base URL.
    pub base_url: Option<String>,
    /// API key literal, `$ENV_VAR` reference, or `!command`.
    pub api_key: Option<String>,
    /// Model IDs to expose for this provider.
    pub models: Vec<String>,
}

impl Settings {
    /// Parse settings from a TOML string, applying defaults for missing fields.
    pub fn from_toml_str(contents: &str) -> Result<Self, SettingsError> {
        Ok(toml::from_str(contents)?)
    }

    /// Load and merge user settings with optional project settings.
    pub fn load(paths: &Paths, project_root: Option<&Path>) -> Result<Self, SettingsError> {
        let mut merged = toml::Table::new();
        merge_file(&mut merged, &paths.settings_file())?;
        if let Some(root) = project_root {
            merge_file(&mut merged, &Paths::project_settings_file(root))?;
        }
        Ok(toml::Value::Table(merged).try_into()?)
    }
}

fn merge_file(base: &mut toml::Table, path: &Path) -> Result<(), SettingsError> {
    let contents = match std::fs::read_to_string(path) {
        Ok(contents) => contents,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err.into()),
    };
    let table: toml::Table = toml::from_str(&contents)?;
    merge_tables(base, table);
    Ok(())
}

fn merge_tables(base: &mut toml::Table, other: toml::Table) {
    for (key, value) in other {
        match (base.get_mut(&key), value) {
            (Some(toml::Value::Table(base_table)), toml::Value::Table(other_table)) => {
                merge_tables(base_table, other_table);
            }
            (_, value) => {
                base.insert(key, value);
            }
        }
    }
}

/// Errors that can occur while loading settings.
#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    #[error("failed to read settings file: {0}")]
    Io(#[from] std::io::Error),
    #[error("failed to parse settings: {0}")]
    Parse(#[from] toml::de::Error),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_partial_settings_with_defaults() {
        let settings = Settings::from_toml_str("model = \"openai/gpt-4o\"\n").unwrap();
        assert_eq!(settings.model.as_deref(), Some("openai/gpt-4o"));
        assert!(settings.tools.is_empty());
        assert!(settings.plugins.enabled.is_empty());
    }

    #[test]
    fn ignores_unknown_fields() {
        let settings = Settings::from_toml_str("future_key = 1\n").unwrap();
        assert_eq!(settings, Settings::default());
    }

    #[test]
    fn parses_a_searxng_instance_endpoint() {
        let settings = Settings::from_toml_str(
            "[web.search]\nprovider = \"searxng\"\nendpoint = \"https://searx.example/search\"\n",
        )
        .unwrap();
        let search = settings.web.search.unwrap();
        assert_eq!(search.endpoint_for(), "https://searx.example/search");
    }

    #[test]
    fn search_endpoints_default_per_provider() {
        let searxng = Settings::from_toml_str("[web.search]\nprovider = \"searxng\"\n")
            .unwrap()
            .web
            .search
            .unwrap();
        assert_eq!(searxng.endpoint_for(), "http://localhost:8080/search");

        let brave = Settings::from_toml_str("[web.search]\nprovider = \"brave\"\n")
            .unwrap()
            .web
            .search
            .unwrap();
        assert_eq!(
            brave.endpoint_for(),
            "https://api.search.brave.com/res/v1/web/search"
        );
    }

    #[test]
    fn parses_mcp_servers() {
        let settings = Settings::from_toml_str(
            "[mcp.servers.files]\ncommand = \"npx\"\nargs = [\"-y\", \"srv\"]\nexposure = \"deferred\"\n\n[mcp.servers.remote]\nurl = \"https://example.com/mcp\"\n",
        )
        .unwrap();
        let files = &settings.mcp.servers["files"];
        assert!(files.is_enabled());
        assert_eq!(files.args.len(), 2);
        assert_eq!(files.exposure, McpExposure::Deferred);
        assert!(settings.mcp.servers["remote"].is_enabled());
    }

    #[test]
    fn mcp_servers_need_exactly_one_transport() {
        let settings = Settings::from_toml_str("[mcp.servers.bad]\nargs = []\n").unwrap();
        assert!(!settings.mcp.servers["bad"].is_enabled());
    }

    #[test]
    fn merge_tables_deep_merges_and_replaces() {
        let mut base: toml::Table = toml::from_str(
            r#"
            model = "user-model"
            tools = ["read", "bash"]
            [plugins]
            enabled = ["builtin:tools"]
            [providers.openai]
            base_url = "https://user"
            "#,
        )
        .unwrap();
        let project: toml::Table = toml::from_str(
            r#"
            model = "project-model"
            [plugins]
            disabled = ["builtin:web"]
            [providers.openai]
            base_url = "https://project"
            "#,
        )
        .unwrap();

        merge_tables(&mut base, project);
        let settings: Settings = toml::Value::Table(base).try_into().unwrap();

        assert_eq!(settings.model.as_deref(), Some("project-model"));
        assert_eq!(settings.tools, ["read", "bash"]);
        assert_eq!(settings.plugins.enabled, ["builtin:tools"]);
        assert_eq!(settings.plugins.disabled, ["builtin:web"]);
        assert_eq!(
            settings.providers["openai"].base_url.as_deref(),
            Some("https://project")
        );
    }

    #[test]
    fn load_merges_project_over_user() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(
            config.join("settings.toml"),
            "model = \"user\"\ntools = [\"read\"]\n",
        )
        .unwrap();

        let project = dir.path().join("repo");
        std::fs::create_dir_all(project.join(".lupo")).unwrap();
        std::fs::write(project.join(".lupo/settings.toml"), "model = \"project\"\n").unwrap();

        let paths = Paths::with_roots(
            &config,
            dir.path().join("data"),
            dir.path().join("cache"),
            dir.path().join("state"),
        );
        let settings = Settings::load(&paths, Some(&project)).unwrap();

        assert_eq!(settings.model.as_deref(), Some("project"));
        assert_eq!(settings.tools, ["read"]);
    }

    #[test]
    fn load_without_files_is_default() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::with_roots(
            dir.path().join("config"),
            dir.path().join("data"),
            dir.path().join("cache"),
            dir.path().join("state"),
        );
        assert_eq!(Settings::load(&paths, None).unwrap(), Settings::default());
    }
}
