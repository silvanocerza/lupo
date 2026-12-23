//! The `read` tool: read a text file, optionally a line range.

use async_trait::async_trait;
use lupo_core::ToolDefinition;
use serde_json::{Value, json};

use super::resolve;
use crate::tool::{Tool, ToolContext, ToolResult};

/// Reads text files.
pub struct ReadTool;

#[async_trait]
impl Tool for ReadTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            "read",
            "Read a text file. Optionally read a slice of lines.",
            json!({
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string", "description": "File to read." },
                    "offset": { "type": "integer", "minimum": 0, "description": "First line to read (0-based)." },
                    "limit": { "type": "integer", "minimum": 1, "description": "Number of lines to read." }
                },
                "additionalProperties": false
            }),
        )
    }

    async fn execute(&self, arguments: &Value, context: &ToolContext) -> ToolResult {
        let path = resolve(
            &context.cwd,
            arguments.get("path").and_then(Value::as_str).unwrap_or(""),
        );
        let contents = match std::fs::read_to_string(&path) {
            Ok(contents) => contents,
            Err(err) => {
                return ToolResult::error(format!("failed to read {}: {err}", path.display()));
            }
        };

        let offset = arguments.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
        let limit = arguments
            .get("limit")
            .and_then(Value::as_u64)
            .map(|n| n as usize);
        ToolResult::text(slice_lines(&contents, offset, limit))
    }
}

/// Return lines from `offset` for `limit` lines (or to the end).
fn slice_lines(contents: &str, offset: usize, limit: Option<usize>) -> String {
    let lines: Vec<&str> = contents.lines().collect();
    if offset >= lines.len() {
        return String::new();
    }
    let end = limit.map_or(lines.len(), |limit| offset.saturating_add(limit));
    lines[offset..end.min(lines.len())].join("\n")
}
