//! The `edit` tool: exact string replacement in an existing file.

use async_trait::async_trait;
use lupo_core::ToolDefinition;
use serde_json::{Value, json};

use super::resolve;
use crate::tool::{Tool, ToolContext, ToolResult};

/// Edits files by replacing an exact string.
pub struct EditTool;

#[async_trait]
impl Tool for EditTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            "edit",
            "Replace an exact string in a file. `old_string` must appear exactly once \
             unless `replace_all` is true.",
            json!({
                "type": "object",
                "required": ["path", "old_string", "new_string"],
                "properties": {
                    "path": { "type": "string", "description": "File to edit." },
                    "old_string": { "type": "string", "description": "Exact text to replace." },
                    "new_string": { "type": "string", "description": "Replacement text." },
                    "replace_all": { "type": "boolean", "description": "Replace every occurrence." }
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
        let old_string = arguments
            .get("old_string")
            .and_then(Value::as_str)
            .unwrap_or("");
        let new_string = arguments
            .get("new_string")
            .and_then(Value::as_str)
            .unwrap_or("");
        let replace_all = arguments
            .get("replace_all")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        if old_string.is_empty() {
            return ToolResult::error("old_string must not be empty");
        }

        let contents = match std::fs::read_to_string(&path) {
            Ok(contents) => contents,
            Err(err) => {
                return ToolResult::error(format!("failed to read {}: {err}", path.display()));
            }
        };

        let count = contents.matches(old_string).count();
        if count == 0 {
            return ToolResult::error("old_string was not found");
        }
        if count > 1 && !replace_all {
            return ToolResult::error(format!(
                "old_string is not unique ({count} matches); pass replace_all to change all"
            ));
        }

        let updated = if replace_all {
            contents.replace(old_string, new_string)
        } else {
            contents.replacen(old_string, new_string, 1)
        };
        match std::fs::write(&path, updated) {
            Ok(()) => ToolResult::text(format!(
                "edited {} ({count} replacement(s))",
                path.display()
            )),
            Err(err) => ToolResult::error(format!("failed to write {}: {err}", path.display())),
        }
    }
}
