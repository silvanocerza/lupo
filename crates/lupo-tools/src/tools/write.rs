//! The `write` tool: create or overwrite a file.

use async_trait::async_trait;
use lupo_core::ToolDefinition;
use serde_json::{Value, json};

use super::resolve;
use crate::tool::{Tool, ToolContext, ToolResult};

/// Writes files.
pub struct WriteTool;

#[async_trait]
impl Tool for WriteTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            "write",
            "Create or overwrite a file, creating parent directories as needed.",
            json!({
                "type": "object",
                "required": ["path", "content"],
                "properties": {
                    "path": { "type": "string", "description": "File to write." },
                    "content": { "type": "string", "description": "Full file contents." }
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
        let content = arguments
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or("");

        if let Some(parent) = path.parent()
            && let Err(err) = std::fs::create_dir_all(parent)
        {
            return ToolResult::error(format!("failed to create {}: {err}", parent.display()));
        }
        match std::fs::write(&path, content) {
            Ok(()) => ToolResult::text(format!(
                "wrote {} bytes to {}",
                content.len(),
                path.display()
            )),
            Err(err) => ToolResult::error(format!("failed to write {}: {err}", path.display())),
        }
    }
}
