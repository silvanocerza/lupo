//! The `grep` tool: search file contents with a regular expression.

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use lupo_core::ToolDefinition;
use regex::RegexBuilder;
use serde_json::{Value, json};

use super::{matches_filter, relative, resolve};
use crate::tool::{Tool, ToolContext, ToolResult};

/// The default maximum number of matches returned.
const DEFAULT_MAX_RESULTS: usize = 200;

/// Searches file contents.
pub struct GrepTool;

#[async_trait]
impl Tool for GrepTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            "grep",
            "Search file contents with a regular expression, recursively from a path. \
             Hidden directories (dotfiles) and node_modules/target are skipped. \
             Results are `path:line: text`.",
            json!({
                "type": "object",
                "required": ["pattern"],
                "properties": {
                    "pattern": { "type": "string", "description": "Regular expression to search for." },
                    "path": { "type": "string", "description": "File or directory to search (default the working directory)." },
                    "glob": { "type": "string", "description": "Only search files matching this glob." },
                    "ignore_case": { "type": "boolean", "description": "Case-insensitive search." },
                    "max_results": { "type": "integer", "minimum": 1, "description": "Cap on returned matches." }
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
        let ignore_case = arguments
            .get("ignore_case")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let max_results = arguments
            .get("max_results")
            .and_then(Value::as_u64)
            .unwrap_or(DEFAULT_MAX_RESULTS as u64) as usize;

        let regex = match RegexBuilder::new(pattern)
            .case_insensitive(ignore_case)
            .build()
        {
            Ok(regex) => regex,
            Err(err) => return ToolResult::error(format!("invalid pattern: {err}")),
        };

        let filter = match arguments.get("glob").and_then(Value::as_str) {
            Some(glob) => match glob::Pattern::new(glob) {
                Ok(pattern) => Some(pattern),
                Err(err) => return ToolResult::error(format!("invalid glob: {err}")),
            },
            None => None,
        };

        let root = resolve(
            &context.cwd,
            arguments.get("path").and_then(Value::as_str).unwrap_or("."),
        );
        let files = if root.is_file() {
            vec![root]
        } else {
            walk(&root)
        };

        let mut results = Vec::new();
        'files: for file in files {
            if let Some(filter) = &filter
                && !matches_filter(filter, &context.cwd, &file)
            {
                continue;
            }
            let Ok(contents) = std::fs::read_to_string(&file) else {
                continue;
            };
            for (index, line) in contents.lines().enumerate() {
                if regex.is_match(line) {
                    results.push(format!(
                        "{}:{}: {}",
                        relative(&context.cwd, &file),
                        index + 1,
                        line.trim_end()
                    ));
                    if results.len() >= max_results {
                        break 'files;
                    }
                }
            }
        }

        if results.is_empty() {
            ToolResult::text("no matches")
        } else {
            ToolResult::text(results.join("\n"))
        }
    }
}

/// Collect files under `root`, skipping hidden entries and `node_modules`/`target`.
fn walk(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') {
                continue;
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if file_type.is_dir() {
                if name == "node_modules" || name == "target" {
                    continue;
                }
                stack.push(path);
            } else if file_type.is_file() {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}
