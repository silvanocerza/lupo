//! The `ls` tool: list a directory.

use async_trait::async_trait;
use lupo_core::ToolDefinition;
use serde_json::{Value, json};

use super::resolve;
use crate::tool::{Tool, ToolContext, ToolResult};

/// Lists directory entries.
pub struct LsTool;

#[async_trait]
impl Tool for LsTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            "ls",
            "List the entries of a directory (defaults to the working directory). \
             Directories end with a slash; files show their size in bytes.",
            json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Directory to list." }
                },
                "additionalProperties": false
            }),
        )
    }

    async fn execute(&self, arguments: &Value, context: &ToolContext) -> ToolResult {
        let path = resolve(
            &context.cwd,
            arguments.get("path").and_then(Value::as_str).unwrap_or("."),
        );

        let entries = match std::fs::read_dir(&path) {
            Ok(entries) => entries,
            Err(err) => {
                return ToolResult::error(format!("failed to list {}: {err}", path.display()));
            }
        };

        let mut lines: Vec<String> = entries
            .flatten()
            .map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                match entry.metadata() {
                    Ok(meta) if meta.is_dir() => format!("{name}/"),
                    Ok(meta) => format!("{name}  {} B", meta.len()),
                    // Metadata can fail (permissions, races); show the name only.
                    Err(_) => name,
                }
            })
            .collect();
        lines.sort();

        if lines.is_empty() {
            ToolResult::text("(empty directory)")
        } else {
            ToolResult::text(lines.join("\n"))
        }
    }
}
