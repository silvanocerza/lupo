//! `builtin:permissions`: allow/ask/deny rules and a mode over `beforeToolCall`.
//!
//! The core owns the *gate* (the `beforeToolCall` event); this plugin owns the
//! *policy*. A rule is `Tool` or `Tool(specifier)`; `deny` beats `allow` beats
//! `ask`, and an unmatched call falls back to the mode.
//!
//! An `ask` verdict returns [`Decision::Ask`], which the agent resolves through
//! its approver (an interactive prompt in the TUI); without an approver it
//! blocks.

use std::sync::Arc;

use lupo_core::{PermissionMode, Permissions};
use serde_json::Value;

use crate::bus::{Decision, EventHandler};
use crate::event::Event;
use crate::plugin::{Plugin, PluginApi, PluginResult};

/// The `builtin:permissions` plugin.
pub struct PermissionsPlugin {
    config: Permissions,
}

impl PermissionsPlugin {
    /// Build the plugin from permission configuration.
    pub fn new(config: Permissions) -> Self {
        Self { config }
    }
}

#[async_trait::async_trait]
impl Plugin for PermissionsPlugin {
    fn name(&self) -> &str {
        "permissions"
    }

    async fn init(&self, api: &mut PluginApi) -> PluginResult {
        api.on(Arc::new(PermissionHandler {
            config: self.config.clone(),
        }));
        Ok(())
    }
}

struct PermissionHandler {
    config: Permissions,
}

#[async_trait::async_trait]
impl EventHandler for PermissionHandler {
    fn accepts(&self, event: &Event) -> bool {
        matches!(event, Event::BeforeToolCall(_))
    }

    async fn handle(&self, event: &mut Event) -> Decision {
        let Event::BeforeToolCall(call) = event else {
            return Decision::Continue;
        };
        match decide(&self.config, &call.name, &call.arguments) {
            Verdict::Allow => Decision::Continue,
            Verdict::Deny => Decision::Block {
                reason: format!("`{}` is denied by permissions", call.name),
            },
            Verdict::Ask => Decision::Ask {
                reason: format!("`{}` needs approval", call.name),
            },
        }
    }
}

/// What the rules and mode decide for a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    Allow,
    Ask,
    Deny,
}

fn decide(config: &Permissions, tool: &str, arguments: &Value) -> Verdict {
    if config
        .deny
        .iter()
        .any(|rule| rule_matches(rule, tool, arguments))
    {
        return Verdict::Deny;
    }
    if config
        .allow
        .iter()
        .any(|rule| rule_matches(rule, tool, arguments))
    {
        return Verdict::Allow;
    }
    if config
        .ask
        .iter()
        .any(|rule| rule_matches(rule, tool, arguments))
    {
        return Verdict::Ask;
    }
    mode_default(config.mode, tool)
}

fn mode_default(mode: PermissionMode, tool: &str) -> Verdict {
    let read_only = matches!(
        tool,
        "read" | "ls" | "grep" | "find" | "skill" | "web_fetch" | "web_search"
    );
    let edits = matches!(tool, "write" | "edit");
    match mode {
        PermissionMode::Bypass => Verdict::Allow,
        PermissionMode::Plan => {
            if read_only {
                Verdict::Allow
            } else {
                Verdict::Deny
            }
        }
        PermissionMode::AcceptEdits => {
            if read_only || edits {
                Verdict::Allow
            } else {
                Verdict::Ask
            }
        }
        PermissionMode::Default => {
            if read_only {
                Verdict::Allow
            } else {
                Verdict::Ask
            }
        }
    }
}

/// Match a `Tool` or `Tool(specifier)` rule against a call.
fn rule_matches(rule: &str, tool: &str, arguments: &Value) -> bool {
    let rule = rule.trim();
    match rule.split_once('(') {
        // Tool names compare case-insensitively, so `Bash` matches `bash`.
        None => rule.eq_ignore_ascii_case(tool),
        Some((name, rest)) => {
            let specifier = rest.strip_suffix(')').unwrap_or(rest).trim();
            name.trim().eq_ignore_ascii_case(tool)
                && wildcard_match(specifier, target(tool, arguments))
        }
    }
}

/// The argument a specifier is matched against.
fn target<'a>(tool: &str, arguments: &'a Value) -> &'a str {
    let key = if tool == "bash" { "command" } else { "path" };
    arguments.get(key).and_then(Value::as_str).unwrap_or("")
}

/// Glob match supporting `*` (any run) and `?` (one character).
fn wildcard_match(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star = None;
    let mut mark = 0usize;

    while ti < text.len() {
        if pi < pattern.len() && (pattern[pi] == '?' || pattern[pi] == text[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < pattern.len() && pattern[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(star) = star {
            pi = star + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < pattern.len() && pattern[pi] == '*' {
        pi += 1;
    }
    pi == pattern.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn config(mode: PermissionMode, allow: &[&str], ask: &[&str], deny: &[&str]) -> Permissions {
        Permissions {
            mode,
            allow: allow.iter().map(|s| s.to_string()).collect(),
            ask: ask.iter().map(|s| s.to_string()).collect(),
            deny: deny.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn wildcard_matching() {
        assert!(wildcard_match("npm run *", "npm run build"));
        assert!(wildcard_match("rm ?", "rm x"));
        assert!(!wildcard_match("rm ?", "rm xy"));
        assert!(wildcard_match("src/*", "src/main.rs"));
        assert!(!wildcard_match("src/*", "tests/main.rs"));
    }

    #[test]
    fn rules_and_precedence() {
        let permissions = config(
            PermissionMode::Default,
            &["read", "Bash(npm run *)"],
            &[],
            &["Bash(rm *)"],
        );
        assert_eq!(
            decide(&permissions, "read", &json!({"path": "a"})),
            Verdict::Allow
        );
        assert_eq!(
            decide(&permissions, "bash", &json!({"command": "npm run build"})),
            Verdict::Allow
        );
        assert_eq!(
            decide(&permissions, "bash", &json!({"command": "rm -rf /"})),
            Verdict::Deny
        );
    }

    #[test]
    fn deny_beats_allow() {
        let permissions = config(PermissionMode::Default, &["bash"], &[], &["bash"]);
        assert_eq!(
            decide(&permissions, "bash", &json!({"command": "ls"})),
            Verdict::Deny
        );
    }

    #[test]
    fn mode_defaults() {
        let empty = Permissions::default();
        assert_eq!(decide(&empty, "read", &json!({})), Verdict::Allow);
        assert_eq!(
            decide(&empty, "bash", &json!({"command": "ls"})),
            Verdict::Ask
        );
        assert_eq!(decide(&empty, "write", &json!({"path": "a"})), Verdict::Ask);

        let plan = config(PermissionMode::Plan, &[], &[], &[]);
        assert_eq!(decide(&plan, "read", &json!({})), Verdict::Allow);
        assert_eq!(decide(&plan, "write", &json!({"path": "a"})), Verdict::Deny);

        let bypass = config(PermissionMode::Bypass, &[], &[], &[]);
        assert_eq!(
            decide(&bypass, "bash", &json!({"command": "rm -rf /"})),
            Verdict::Allow
        );

        let edits = config(PermissionMode::AcceptEdits, &[], &[], &[]);
        assert_eq!(
            decide(&edits, "edit", &json!({"path": "a"})),
            Verdict::Allow
        );
        assert_eq!(
            decide(&edits, "bash", &json!({"command": "ls"})),
            Verdict::Ask
        );
    }

    #[tokio::test]
    async fn asks_for_an_unmatched_call() {
        let mut api = PluginApi::new(
            "permissions",
            "builtin:permissions",
            std::sync::Arc::new(lupo_tools::ToolRegistry::new()),
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
        );
        PermissionsPlugin::new(Permissions::default())
            .init(&mut api)
            .await
            .unwrap();
        let (handlers, _, _) = api.into_parts();
        let handler = handlers.into_iter().next().unwrap();

        let mut event = Event::BeforeToolCall(crate::event::BeforeToolCall {
            id: "1".into(),
            name: "bash".into(),
            arguments: json!({ "command": "ls" }),
        });
        assert!(matches!(
            handler.handle(&mut event).await,
            Decision::Ask { .. }
        ));
    }

    #[tokio::test]
    async fn blocks_a_denied_call() {
        let mut api = PluginApi::new(
            "permissions",
            "builtin:permissions",
            std::sync::Arc::new(lupo_tools::ToolRegistry::new()),
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
        );
        PermissionsPlugin::new(config(PermissionMode::Bypass, &[], &[], &["bash"]))
            .init(&mut api)
            .await
            .unwrap();
        let (handlers, _, _) = api.into_parts();
        let handler = handlers.into_iter().next().unwrap();

        let mut event = Event::BeforeToolCall(crate::event::BeforeToolCall {
            id: "1".into(),
            name: "bash".into(),
            arguments: json!({ "command": "ls" }),
        });
        assert!(matches!(
            handler.handle(&mut event).await,
            Decision::Block { .. }
        ));
    }
}
