//! `builtin:web`: fetch and search the web.
//!
//! `web_fetch` retrieves a URL and converts HTML to text. `web_search` queries a
//! configured search provider (Brave or a SearXNG instance); it is only
//! registered when `[web.search]` is configured.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use lupo_core::{ToolDefinition, Web, WebProvider, WebSearch};
use lupo_tools::{Tool, ToolContext, ToolResult};
use serde_json::{Value, json};

use crate::plugin::{Plugin, PluginApi, PluginResult};

/// Most bytes returned from a fetch.
const MAX_FETCH_BYTES: usize = 200_000;
/// Request timeout.
const TIMEOUT: Duration = Duration::from_secs(30);

/// The `builtin:web` plugin.
pub struct WebPlugin {
    config: Web,
}

impl WebPlugin {
    /// Contribute `web_fetch`, and `web_search` when configured.
    pub fn new(config: Web) -> Self {
        Self { config }
    }
}

#[async_trait]
impl Plugin for WebPlugin {
    fn name(&self) -> &str {
        "web"
    }

    async fn init(&self, api: &mut PluginApi) -> PluginResult {
        if self.config.fetch_enabled() {
            api.register_tool(Arc::new(WebFetchTool));
        }
        if let Some(search) = &self.config.search {
            api.register_tool(Arc::new(WebSearchTool {
                search: search.clone(),
            }));
        }
        Ok(())
    }
}

/// The HTTP client used by both tools.
fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(concat!("Lupo/", env!("CARGO_PKG_VERSION")))
        .timeout(TIMEOUT)
        .build()
        .unwrap_or_default()
}

/// The `web_fetch` tool.
struct WebFetchTool;

#[async_trait]
impl Tool for WebFetchTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            "web_fetch",
            "Fetch a URL and return its text. HTML is converted to plain text.",
            json!({
                "type": "object",
                "required": ["url"],
                "properties": {
                    "url": { "type": "string", "description": "The http(s) URL to fetch." },
                    "raw": { "type": "boolean", "description": "Return the body verbatim (default false)." }
                },
                "additionalProperties": false
            }),
        )
    }

    async fn execute(&self, arguments: &Value, _context: &ToolContext) -> ToolResult {
        let url = arguments.get("url").and_then(Value::as_str).unwrap_or("");
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return ToolResult::error("`url` must be an http(s) URL");
        }
        let raw = arguments
            .get("raw")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let response = match client().get(url).send().await {
            Ok(response) => response,
            Err(err) => return ToolResult::error(format!("fetch failed: {err}")),
        };
        if !response.status().is_success() {
            return ToolResult::error(format!("HTTP {} for {url}", response.status()));
        }
        let is_html = response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.contains("html"));
        let bytes = match response.bytes().await {
            Ok(bytes) => bytes,
            Err(err) => return ToolResult::error(format!("fetch failed: {err}")),
        };
        let body = String::from_utf8_lossy(&bytes).into_owned();
        let text = if raw || !is_html {
            body
        } else {
            html_to_text(&body)
        };
        ToolResult::text(truncate(text))
    }
}

/// The `web_search` tool.
struct WebSearchTool {
    search: WebSearch,
}

#[async_trait]
impl Tool for WebSearchTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            "web_search",
            "Search the web and return result titles, URLs, and snippets.",
            json!({
                "type": "object",
                "required": ["query"],
                "properties": {
                    "query": { "type": "string" },
                    "count": { "type": "integer", "minimum": 1, "maximum": 20, "description": "Results to return (default 5)." }
                },
                "additionalProperties": false
            }),
        )
    }

    async fn execute(&self, arguments: &Value, _context: &ToolContext) -> ToolResult {
        let query = arguments
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if query.is_empty() {
            return ToolResult::error("`query` is required");
        }
        let count = arguments
            .get("count")
            .and_then(Value::as_u64)
            .unwrap_or(u64::from(self.search.results.unwrap_or(5)))
            .clamp(1, 20);
        match self.run(query, count).await {
            Ok(text) => ToolResult::text(text),
            Err(err) => ToolResult::error(err),
        }
    }
}

impl WebSearchTool {
    async fn run(&self, query: &str, count: u64) -> Result<String, String> {
        let endpoint = self.search.endpoint_for();

        let mut request = client().get(&endpoint).query(&[("q", query)]);
        match self.search.provider {
            WebProvider::Brave => {
                request = request
                    .query(&[("count", count.to_string())])
                    .header("accept", "application/json");
                if let Some(key) = self.search.api_key.as_deref().and_then(resolve_secret) {
                    request = request.header("x-subscription-token", key);
                }
            }
            WebProvider::Searxng => {
                // SearXNG has no request-level result limit (engine result caps
                // are server configuration), so `count` is applied client-side.
                request = request.query(&[("format", "json")]);
            }
        }

        let value: Value = request
            .send()
            .await
            .map_err(|err| format!("search failed: {err}"))?
            .error_for_status()
            .map_err(|err| format!("search failed: {err}"))?
            .json()
            .await
            .map_err(|err| format!("search failed: {err}"))?;
        Ok(render_results(&value, self.search.provider, count as usize))
    }
}

/// Render search results as a readable list, at most `count` of them.
fn render_results(value: &Value, provider: WebProvider, count: usize) -> String {
    let results = match provider {
        WebProvider::Brave => value.pointer("/web/results"),
        WebProvider::Searxng => value.get("results"),
    }
    .and_then(Value::as_array);
    let mut lines = Vec::new();
    for result in results.into_iter().flatten().take(count) {
        let title = result.get("title").and_then(Value::as_str).unwrap_or("");
        let url = result.get("url").and_then(Value::as_str).unwrap_or("");
        let snippet = result
            .get("description")
            .or_else(|| result.get("content"))
            .and_then(Value::as_str)
            .unwrap_or("");
        lines.push(format!("- {title}\n  {url}\n  {snippet}"));
    }
    if lines.is_empty() {
        "(no results)".to_string()
    } else {
        lines.join("\n")
    }
}

/// Resolve a secret: a literal, or `$VAR` / `${VAR}`.
fn resolve_secret(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let value = if let Some(name) = trimmed
        .strip_prefix("${")
        .and_then(|value| value.strip_suffix('}'))
    {
        std::env::var(name).ok()?
    } else if let Some(name) = trimmed.strip_prefix('$') {
        std::env::var(name).ok()?
    } else {
        trimmed.to_string()
    };
    (!value.is_empty()).then_some(value)
}

/// Convert HTML to readable plain text.
fn html_to_text(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let mut out = String::with_capacity(html.len());
    let mut index = 0;
    while index < html.len() {
        if html[index..].starts_with('<') {
            let Some(offset) = lower[index..].find('>') else {
                break;
            };
            let end = index + offset;
            let inner = &lower[index + 1..end];
            let tag = inner
                .trim_start_matches('/')
                .split_whitespace()
                .next()
                .unwrap_or("");
            match tag {
                "script" | "style" => {
                    let close = format!("</{tag}");
                    if let Some(offset) = lower[end + 1..].find(&close)
                        && let Some(gt) = lower[end + 1 + offset..].find('>')
                    {
                        index = end + 1 + offset + gt + 1;
                        continue;
                    }
                }
                "p" | "div" | "br" | "li" | "tr" | "section" | "article" | "h1" | "h2" | "h3"
                | "h4" | "h5" | "h6" => out.push('\n'),
                _ => out.push(' '),
            }
            index = end + 1;
        } else {
            let ch = html[index..].chars().next().unwrap_or(' ');
            out.push(ch);
            index += ch.len_utf8();
        }
    }
    collapse(&decode_entities(&out))
}

/// Decode the handful of named entities that show up in prose.
fn decode_entities(text: &str) -> String {
    let mut out = text.to_string();
    for (entity, value) in [
        ("&amp;", "&"),
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&quot;", "\""),
        ("&#39;", "'"),
        ("&apos;", "'"),
        ("&nbsp;", " "),
    ] {
        out = out.replace(entity, value);
    }
    out
}

/// Collapse runs of whitespace, dropping blank lines.
fn collapse(text: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    for line in text.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        if !words.is_empty() {
            lines.push(words.join(" "));
        }
    }
    lines.join("\n")
}

/// Truncate to [`MAX_FETCH_BYTES`] on a character boundary.
fn truncate(mut text: String) -> String {
    if text.len() <= MAX_FETCH_BYTES {
        return text;
    }
    let mut end = MAX_FETCH_BYTES;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text.push_str("\n\n[truncated]");
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_html_to_text() {
        let html = "<html><head><style>p{color:red}</style><script>alert(1)</script></head><body><h1>Title</h1><p>Hello&nbsp;&amp; welcome</p><ul><li>one</li><li>two</li></ul></body></html>";
        let text = html_to_text(html);
        assert!(text.contains("Title"));
        assert!(text.contains("Hello & welcome"));
        assert!(text.contains("one"));
        assert!(!text.contains("alert"));
        assert!(!text.contains("color:red"));
    }

    #[test]
    fn resolves_secrets() {
        assert_eq!(resolve_secret("literal").as_deref(), Some("literal"));
        assert_eq!(resolve_secret(""), None);
        assert!(resolve_secret("${LUPO_UNSET_VAR_FOR_TEST}").is_none());
    }

    #[test]
    fn renders_brave_results() {
        let value = json!({ "web": { "results": [ { "title": "T", "url": "https://e", "description": "D" } ] } });
        let rendered = render_results(&value, WebProvider::Brave, 20);
        assert!(rendered.contains("- T"));
        assert!(rendered.contains("https://e"));
    }

    #[test]
    fn renders_searxng_results() {
        // SearXNG sends `content`, not Brave's `description`.
        let value = json!({ "results": [ { "title": "T", "url": "https://e", "content": "C" } ] });
        let rendered = render_results(&value, WebProvider::Searxng, 20);
        assert!(rendered.contains("- T"));
        assert!(rendered.contains("C"));
    }

    #[test]
    fn render_results_honours_the_count() {
        let results: Vec<Value> = (0..5)
            .map(
                |index| json!({ "title": format!("T{index}"), "url": "https://e", "content": "C" }),
            )
            .collect();
        let value = json!({ "results": results });

        let rendered = render_results(&value, WebProvider::Searxng, 2);
        assert!(rendered.contains("- T0") && rendered.contains("- T1"));
        assert!(!rendered.contains("- T2"), "{rendered}");

        // Asking for more than the server returned is not an error.
        let rendered = render_results(&value, WebProvider::Searxng, 20);
        assert!(rendered.contains("- T4"));
    }
}
