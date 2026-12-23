//! The `find` tool: locate files and directories by glob pattern.

use async_trait::async_trait;
use lupo_core::ToolDefinition;
use serde_json::{Value, json};

use super::{relative, resolve};
use crate::tool::{Tool, ToolContext, ToolResult};

/// The default maximum number of paths returned.
const DEFAULT_MAX_RESULTS: usize = 200;

/// Finds paths matching a glob.
pub struct FindTool;

#[async_trait]
impl Tool for FindTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            "find",
            "Find files and directories by glob pattern (for example `**/*.rs` or `src/*.md`).",
            json!({
                "type": "object",
                "required": ["pattern"],
                "properties": {
                    "pattern": { "type": "string", "description": "Glob pattern, relative to `path`." },
                    "path": { "type": "string", "description": "Directory to search (default the working directory)." },
                    "max_results": { "type": "integer", "minimum": 1, "description": "Cap on returned paths." }
                },
                "additionalProperties": false
            }),
        )
    }

    async fn execute(&self, arguments: &Value, context: &ToolContext) -> ToolResult {
        let pattern = arguments
            .get("pattern")
            .and_then(Value::as_str)
            .unwrap_or("");
        let max_results = arguments
            .get("max_results")
            .and_then(Value::as_u64)
            .unwrap_or(DEFAULT_MAX_RESULTS as u64) as usize;

        let root = resolve(
            &context.cwd,
            arguments.get("path").and_then(Value::as_str).unwrap_or("."),
        );
        let spec = root.join(pattern).to_string_lossy().into_owned();

        let paths = match glob::glob(&spec) {
            Ok(paths) => paths,
            Err(err) => return ToolResult::error(format!("invalid pattern: {err}")),
        };

        let mut matches: Vec<String> = paths
            .flatten()
            .map(|path| relative(&context.cwd, &path))
            .collect();
        matches.sort();
        matches.truncate(max_results);

        if matches.is_empty() {
            ToolResult::text("no matches")
        } else {
            ToolResult::text(matches.join("\n"))
        }
    }
}
