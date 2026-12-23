//! The `bash` tool: run a shell command.

use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use lupo_core::ToolDefinition;
use serde_json::{Value, json};
use tokio::process::Command;
use tokio::time::timeout;

use crate::tool::{Tool, ToolContext, ToolResult};

/// The default command timeout.
const DEFAULT_TIMEOUT_SECS: u64 = 120;

/// The maximum number of output bytes returned to the model.
const MAX_OUTPUT_BYTES: usize = 64 * 1024;

/// Runs shell commands.
pub struct BashTool;

#[async_trait]
impl Tool for BashTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            "bash",
            "Run a shell command in the working directory and return its combined \
             stdout and stderr. Output is truncated if it is very large.",
            json!({
                "type": "object",
                "required": ["command"],
                "properties": {
                    "command": { "type": "string", "description": "Shell command to run." },
                    "timeout_secs": { "type": "integer", "minimum": 1, "description": "Timeout in seconds (default 120)." }
                },
                "additionalProperties": false
            }),
        )
    }

    async fn execute(&self, arguments: &Value, context: &ToolContext) -> ToolResult {
        let command = arguments
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or("");
        let seconds = arguments
            .get("timeout_secs")
            .and_then(Value::as_u64)
            .unwrap_or(DEFAULT_TIMEOUT_SECS);

        let mut builder = shell_command(command);
        builder
            .current_dir(&context.cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let child = match builder.spawn() {
            Ok(child) => child,
            Err(err) => return ToolResult::error(format!("failed to run command: {err}")),
        };

        let waited = tokio::select! {
            biased;
            () = context.cancel.cancelled() => {
                return ToolResult::error("command cancelled");
            }
            result = timeout(Duration::from_secs(seconds), child.wait_with_output()) => result,
        };
        let output = match waited {
            Ok(Ok(output)) => output,
            Ok(Err(err)) => return ToolResult::error(format!("command failed: {err}")),
            Err(_) => return ToolResult::error(format!("command timed out after {seconds}s")),
        };

        let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr);
        if !stderr.is_empty() {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&stderr);
        }
        if text.trim().is_empty() {
            text.push_str("(no output)");
        }
        let (mut text, truncated) = truncate(&text, MAX_OUTPUT_BYTES);
        if truncated {
            text.push_str(&format!("\n… output truncated at {MAX_OUTPUT_BYTES} bytes"));
        }

        if output.status.success() {
            ToolResult::text(text)
        } else {
            let code = output
                .status
                .code()
                .map_or_else(|| "signal".to_string(), |code| code.to_string());
            ToolResult::error(format!("exit code {code}\n{text}"))
        }
    }
}

/// Build the platform shell command.
fn shell_command(command: &str) -> Command {
    #[cfg(windows)]
    {
        let mut builder = Command::new("cmd");
        builder.arg("/C").arg(command);
        builder
    }
    #[cfg(not(windows))]
    {
        let mut builder = Command::new("bash");
        builder.arg("-c").arg(command);
        builder
    }
}

/// Truncate `text` to at most `max` bytes on a character boundary.
fn truncate(text: &str, max: usize) -> (String, bool) {
    if text.len() <= max {
        return (text.to_string(), false);
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_string(), true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_respects_char_boundaries() {
        assert_eq!(truncate("hello", 10), ("hello".to_string(), false));

        // A multi-byte character straddling the limit is not split.
        let (text, truncated) = truncate("aé", 2);
        assert!(truncated);
        assert_eq!(text, "a");
    }
}
