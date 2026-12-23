//! System-prompt assembly.
//!
//! The default prompt tells the model it is a coding agent and how to use its
//! tools. It is composed from the base instructions (or a custom override), the
//! tool list, an environment block, and an optional appended block.

use std::path::Path;

use lupo_core::ToolDefinition;

/// The default instructions.
pub const BASE_PROMPT: &str = "\
You are Lupo, a coding agent running in the user's terminal.

Work directly in the workspace:
- Use the available tools to read, search, and change files. Never guess at file contents.
- Read a file before editing it, and prefer small, focused changes.
- Use bash for builds, tests, and git, and check the results; fix what fails.
- When a task is done, briefly state what changed. Do not narrate your reasoning.

Keep responses concise.";

/// Inputs for building the system prompt.
pub struct PromptContext<'a> {
    /// The working directory.
    pub cwd: &'a Path,
    /// The tools available to the model.
    pub tools: &'a [ToolDefinition],
    /// Replaces the base instructions when set.
    pub custom: Option<&'a str>,
    /// Appended after everything else when set.
    pub append: Option<&'a str>,
}

/// Build the system prompt.
pub fn build(context: &PromptContext) -> String {
    let mut parts = vec![
        context
            .custom
            .filter(|text| !text.trim().is_empty())
            .unwrap_or(BASE_PROMPT)
            .trim()
            .to_string(),
    ];

    if !context.tools.is_empty() {
        let mut tools = String::from("<tools>\n");
        for tool in context.tools {
            tools.push_str(&format!("- {}: {}\n", tool.name, tool.description));
        }
        tools.push_str("</tools>");
        parts.push(tools);
    }

    parts.push(format!(
        "<environment>\nworking directory: {}\nplatform: {}\n</environment>",
        context.cwd.display(),
        std::env::consts::OS
    ));

    if let Some(append) = context.append.filter(|text| !text.trim().is_empty()) {
        parts.push(append.trim().to_string());
    }

    parts.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tools() -> Vec<ToolDefinition> {
        vec![ToolDefinition::new(
            "read",
            "Read a text file.",
            json!({ "type": "object" }),
        )]
    }

    #[test]
    fn includes_base_tools_and_environment() {
        let tools = tools();
        let prompt = build(&PromptContext {
            cwd: Path::new("/work"),
            tools: &tools,
            custom: None,
            append: None,
        });
        assert!(prompt.contains("You are Lupo"));
        assert!(prompt.contains("- read: Read a text file."));
        assert!(prompt.contains("working directory: /work"));
    }

    #[test]
    fn custom_replaces_the_base_and_append_is_added() {
        let prompt = build(&PromptContext {
            cwd: Path::new("/work"),
            tools: &[],
            custom: Some("Be terse."),
            append: Some("Always answer in haiku."),
        });
        assert!(!prompt.contains("You are Lupo"));
        assert!(prompt.contains("Be terse."));
        assert!(prompt.ends_with("Always answer in haiku."));
        assert!(!prompt.contains("<tools>"));
    }
}
