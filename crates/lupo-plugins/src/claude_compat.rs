//! `builtin:claude-compat`: read Claude Code's configuration layout.
//!
//! Loads the parts of a Claude Code setup Lupo can use: `CLAUDE.md` context,
//! `.claude/commands`, `.claude/skills`, `.claude/settings.json` hooks, and
//! `.mcp.json` servers. Each is handed to the built-in plugin that already owns
//! that subsystem (`builtin:skills`, `builtin:mcp`, `builtin:hooks`). Subagents
//! (`.claude/agents`) are recognized but not usable until 5.6 lands.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use lupo_core::{HookConfig, Mcp, McpAuth, McpExposure, McpServer};
use serde_json::Value;

use crate::bus::{Decision, EventHandler};
use crate::command::{Command, load_command_file};
use crate::event::Event;
use crate::hooks::HooksPlugin;
use crate::mcp::McpPlugin;
use crate::plugin::{Plugin, PluginApi, PluginResult};
use crate::skills::SkillsPlugin;

/// The `builtin:claude-compat` plugin.
pub struct ClaudeCompatPlugin {
    cwd: PathBuf,
    claude_dir: PathBuf,
    config_dir: PathBuf,
}

impl ClaudeCompatPlugin {
    /// Read Claude configuration rooted at `cwd` and `~/.claude`.
    pub fn new(
        cwd: impl Into<PathBuf>,
        claude_dir: impl Into<PathBuf>,
        config_dir: impl Into<PathBuf>,
    ) -> Self {
        Self {
            cwd: cwd.into(),
            claude_dir: claude_dir.into(),
            config_dir: config_dir.into(),
        }
    }
}

#[async_trait]
impl Plugin for ClaudeCompatPlugin {
    fn name(&self) -> &str {
        "claude-compat"
    }

    async fn init(&self, api: &mut PluginApi) -> PluginResult {
        api.on(Arc::new(ClaudeMemory {
            cwd: self.cwd.clone(),
            user_dir: self.claude_dir.clone(),
        }));

        for command in load_claude_commands(&self.cwd.join(".claude").join("commands")) {
            api.register_command(command);
        }

        let skill_roots = vec![
            self.claude_dir.join("skills"),
            self.cwd.join(".claude").join("skills"),
        ];
        SkillsPlugin::new(skill_roots).init(api).await?;

        if let Some(mcp) = load_mcp_json(&self.cwd.join(".mcp.json")) {
            McpPlugin::new(mcp, self.cwd.clone(), self.config_dir.clone())
                .init(api)
                .await?;
        }

        let hooks = load_claude_hooks(&self.cwd.join(".claude").join("settings.json"));
        if !hooks.is_empty() {
            HooksPlugin::new(hooks).init(api).await?;
        }

        let agents = crate::load_agents(&self.cwd.join(".claude").join("agents"));
        if !agents.is_empty() {
            tracing::info!(
                count = agents.len(),
                "claude-compat: .claude/agents recognized, but subagents are deferred"
            );
        }
        Ok(())
    }
}

/// Append `CLAUDE.md` context to the system prompt.
struct ClaudeMemory {
    cwd: PathBuf,
    user_dir: PathBuf,
}

#[async_trait]
impl EventHandler for ClaudeMemory {
    fn accepts(&self, event: &Event) -> bool {
        matches!(event, Event::BeforeAgentStart(_))
    }

    async fn handle(&self, event: &mut Event) -> Decision {
        let Event::BeforeAgentStart(start) = event else {
            return Decision::Continue;
        };
        let context = load_claude_memory(&self.cwd, &self.user_dir);
        if context.is_empty() {
            return Decision::Continue;
        }
        let mut system = start.system.take().unwrap_or_default();
        system.push_str("\n\n");
        system.push_str(&context);
        start.system = Some(system);
        Decision::Continue
    }
}

/// The user's `~/.claude/CLAUDE.md`, then each ancestor's `CLAUDE.md`,
/// `CLAUDE.local.md`, and `.claude/CLAUDE.md`, outermost first.
fn load_claude_memory(cwd: &Path, user_dir: &Path) -> String {
    let mut sections = Vec::new();
    push_memory(&mut sections, &user_dir.join("CLAUDE.md"));
    let mut dirs: Vec<PathBuf> = cwd.ancestors().map(Path::to_path_buf).collect();
    dirs.reverse();
    for dir in dirs {
        push_memory(&mut sections, &dir.join(".claude").join("CLAUDE.md"));
        push_memory(&mut sections, &dir.join("CLAUDE.md"));
        push_memory(&mut sections, &dir.join("CLAUDE.local.md"));
    }
    sections.join("\n\n")
}

fn push_memory(sections: &mut Vec<String>, path: &Path) {
    if let Ok(content) = std::fs::read_to_string(path)
        && !content.trim().is_empty()
    {
        sections.push(format!(
            "<context-file path=\"{}\">\n{}\n</context-file>",
            path.display(),
            content.trim_end()
        ));
    }
}

/// `.claude/commands`, recursively; a subdirectory becomes a `:`-separated
/// prefix (`.claude/commands/web/build.md` → `/web:build`).
fn load_claude_commands(root: &Path) -> Vec<Command> {
    let mut commands = Vec::new();
    walk_commands(root, root, &mut commands);
    commands
}

fn walk_commands(root: &Path, dir: &Path, out: &mut Vec<Command>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk_commands(root, &path, out);
            continue;
        }
        if path.extension().and_then(|ext| ext.to_str()) != Some("md") {
            continue;
        }
        let Ok(mut command) = load_command_file(&path) else {
            continue;
        };
        if let Ok(relative) = path.strip_prefix(root) {
            let mut parts: Vec<String> = relative
                .components()
                .filter_map(|part| part.as_os_str().to_str().map(str::to_string))
                .collect();
            if let Some(last) = parts.last_mut() {
                *last = last.trim_end_matches(".md").to_string();
            }
            command.name = parts.join(":");
        }
        out.push(command);
    }
}

/// `.mcp.json` (`{ "mcpServers": { … } }`) as [`Mcp`] settings.
fn load_mcp_json(path: &Path) -> Option<Mcp> {
    let text = std::fs::read_to_string(path).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    let servers = value.get("mcpServers")?.as_object()?;
    let mut result = BTreeMap::new();
    for (name, spec) in servers {
        let server = McpServer {
            command: spec
                .get("command")
                .and_then(Value::as_str)
                .map(str::to_string),
            args: strings(spec.get("args")),
            env: map(spec.get("env")),
            url: spec.get("url").and_then(Value::as_str).map(str::to_string),
            headers: map(spec.get("headers")),
            exposure: McpExposure::Direct,
            enabled: None,
            client_id: None,
            scopes: Vec::new(),
            auth: McpAuth::Auto,
        };
        result.insert(name.clone(), server);
    }
    (!result.is_empty()).then_some(Mcp { servers: result })
}

fn strings(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn map(value: Option<&Value>) -> BTreeMap<String, String> {
    value
        .and_then(Value::as_object)
        .map(|object| {
            object
                .iter()
                .filter_map(|(key, value)| value.as_str().map(|v| (key.clone(), v.to_string())))
                .collect()
        })
        .unwrap_or_default()
}

/// `.claude/settings.json` hooks translated to Lupo hook configs.
fn load_claude_hooks(path: &Path) -> Vec<HookConfig> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    let Some(hooks) = value.get("hooks").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut configs = Vec::new();
    for (event, entries) in hooks {
        let Some(event) = claude_event(event) else {
            continue;
        };
        for entry in entries.as_array().into_iter().flatten() {
            let matcher = entry
                .get("matcher")
                .and_then(Value::as_str)
                .map(str::to_string);
            for hook in entry
                .get("hooks")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if hook.get("type").and_then(Value::as_str) != Some("command") {
                    continue;
                }
                let Some(command) = hook.get("command").and_then(Value::as_str) else {
                    continue;
                };
                configs.push(HookConfig {
                    event: event.to_string(),
                    matcher: matcher.clone(),
                    command: Some(shell(command)),
                    url: None,
                    timeout_secs: None,
                });
            }
        }
    }
    configs.into_iter().filter(HookConfig::is_valid).collect()
}

/// Map a Claude hook event onto a Lupo event name.
fn claude_event(event: &str) -> Option<&'static str> {
    match event {
        "PreToolUse" => Some("beforeToolCall"),
        "PostToolUse" => Some("afterToolCall"),
        "UserPromptSubmit" => Some("userPromptSubmit"),
        _ => None,
    }
}

/// Wrap a shell command for the platform.
fn shell(command: &str) -> Vec<String> {
    if cfg!(windows) {
        vec!["cmd".into(), "/C".into(), command.into()]
    } else {
        vec!["sh".into(), "-c".into(), command.into()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_claude_events() {
        assert_eq!(claude_event("PreToolUse"), Some("beforeToolCall"));
        assert_eq!(claude_event("PostToolUse"), Some("afterToolCall"));
        assert_eq!(claude_event("Notification"), None);
    }

    #[test]
    fn loads_mcp_servers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".mcp.json");
        std::fs::write(
            &path,
            r#"{"mcpServers":{"fs":{"command":"npx","args":["-y","srv"],"env":{"A":"1"}}}}"#,
        )
        .unwrap();
        let mcp = load_mcp_json(&path).unwrap();
        let server = &mcp.servers["fs"];
        assert_eq!(server.command.as_deref(), Some("npx"));
        assert_eq!(server.args, ["-y", "srv"]);
        assert_eq!(server.env["A"], "1");
        assert!(server.is_enabled());
    }

    #[test]
    fn loads_claude_hooks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(
            &path,
            r#"{"hooks":{"PreToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"guard.sh"}]}]}}"#,
        )
        .unwrap();
        let hooks = load_claude_hooks(&path);
        assert_eq!(hooks.len(), 1);
        assert_eq!(hooks[0].event, "beforeToolCall");
        assert_eq!(hooks[0].matcher.as_deref(), Some("Bash"));
        assert!(hooks[0].is_valid());
    }

    #[test]
    fn loads_nested_commands_with_a_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("web");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(dir.path().join("review.md"), "Review").unwrap();
        std::fs::write(nested.join("build.md"), "Build").unwrap();
        let mut names: Vec<String> = load_claude_commands(dir.path())
            .into_iter()
            .map(|command| command.name)
            .collect();
        names.sort();
        assert_eq!(names, ["review", "web:build"]);
    }
}
