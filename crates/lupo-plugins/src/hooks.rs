//! `builtin:hooks`: run external commands or HTTP endpoints on events.
//!
//! Hooks are declared in settings ([`HookConfig`]). When a matching event fires,
//! the event is sent as JSON to the hook (on stdin for a command, as the POST
//! body for a URL) and the hook replies with `{ "decision": ..., "event"?: ... }`.
//! A hook that fails, times out, or exits non-zero blocks the operation.

use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use lupo_core::HookConfig;
use serde_json::Value;
use tokio::io::AsyncWriteExt;

use crate::bus::{Decision, EventHandler};
use crate::event::Event;
use crate::plugin::{Plugin, PluginApi, PluginResult};

/// The default hook timeout.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// A plugin that registers one handler per configured hook.
pub struct HooksPlugin {
    hooks: Vec<HookConfig>,
}

impl HooksPlugin {
    /// Build the plugin from the configured hooks.
    pub fn new(hooks: Vec<HookConfig>) -> Self {
        Self { hooks }
    }
}

#[async_trait::async_trait]
impl Plugin for HooksPlugin {
    fn name(&self) -> &str {
        "hooks"
    }

    async fn init(&self, api: &mut PluginApi) -> PluginResult {
        for hook in &self.hooks {
            if !hook.is_valid() {
                tracing::warn!(event = %hook.event, "skipping invalid hook");
                continue;
            }
            api.on(Arc::new(HookHandler { hook: hook.clone() }));
        }
        Ok(())
    }
}

struct HookHandler {
    hook: HookConfig,
}

#[async_trait::async_trait]
impl EventHandler for HookHandler {
    fn accepts(&self, event: &Event) -> bool {
        if event.name() != self.hook.event {
            return false;
        }
        match self.hook.matcher.as_deref() {
            None => true,
            Some(matcher) => tool_name(event) == Some(matcher),
        }
    }

    async fn handle(&self, event: &mut Event) -> Decision {
        match run_hook(&self.hook, event).await {
            Ok(outcome) => {
                if let Some(updated) = outcome.event
                    && updated.is_same_kind(event)
                {
                    *event = updated;
                }
                outcome.decision
            }
            Err(err) => {
                tracing::error!(event = %event.name(), error = %err, "hook failed");
                Decision::Block {
                    reason: format!("hook error: {err}"),
                }
            }
        }
    }
}

/// The tool name for tool events.
fn tool_name(event: &Event) -> Option<&str> {
    match event {
        Event::BeforeToolCall(call) => Some(&call.name),
        Event::AfterToolCall(call) => Some(&call.name),
        _ => None,
    }
}

struct HookOutcome {
    decision: Decision,
    event: Option<Event>,
}

async fn run_hook(hook: &HookConfig, event: &Event) -> Result<HookOutcome, HookError> {
    let payload =
        serde_json::to_value(event).map_err(|err| HookError::Protocol(err.to_string()))?;
    let timeout = Duration::from_secs(hook.timeout_secs.unwrap_or(DEFAULT_TIMEOUT.as_secs()));

    if let Some(command) = &hook.command {
        run_command(command, &payload, timeout).await
    } else if let Some(url) = &hook.url {
        run_http(url, &payload, timeout).await
    } else {
        Err(HookError::Config(
            "hook has neither a command nor a url".into(),
        ))
    }
}

async fn run_command(
    command: &[String],
    payload: &Value,
    timeout: Duration,
) -> Result<HookOutcome, HookError> {
    let (program, args) = command
        .split_first()
        .ok_or_else(|| HookError::Config("empty command".into()))?;

    let mut child = tokio::process::Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;

    if let Some(mut stdin) = child.stdin.take() {
        let body =
            serde_json::to_vec(payload).map_err(|err| HookError::Protocol(err.to_string()))?;
        // Write on a task so a large payload cannot deadlock the wait below.
        tokio::spawn(async move {
            let _ = stdin.write_all(&body).await;
        });
    }

    let output = tokio::time::timeout(timeout, child.wait_with_output())
        .await
        .map_err(|_| HookError::Timeout)??;
    if !output.status.success() {
        return Err(HookError::Exit(output.status.code().unwrap_or(-1)));
    }
    parse_output(&output.stdout)
}

async fn run_http(url: &str, payload: &Value, timeout: Duration) -> Result<HookOutcome, HookError> {
    let response = reqwest::Client::new()
        .post(url)
        .json(payload)
        .timeout(timeout)
        .send()
        .await?;
    let status = response.status();
    let body = response.text().await?;
    if !status.is_success() {
        return Err(HookError::Http(status.as_u16()));
    }
    parse_output(body.as_bytes())
}

/// Parse a hook's JSON reply. Empty output means "no decision".
fn parse_output(output: &[u8]) -> Result<HookOutcome, HookError> {
    let text = String::from_utf8_lossy(output);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(HookOutcome {
            decision: Decision::Continue,
            event: None,
        });
    }
    let value: Value =
        serde_json::from_str(trimmed).map_err(|err| HookError::Protocol(err.to_string()))?;
    let decision = value
        .get("decision")
        .and_then(|decision| serde_json::from_value::<Decision>(decision.clone()).ok())
        .unwrap_or(Decision::Continue);
    let event = value
        .get("event")
        .and_then(|event| serde_json::from_value::<Event>(event.clone()).ok());
    Ok(HookOutcome { decision, event })
}

/// Errors from running a hook.
#[derive(Debug, thiserror::Error)]
pub enum HookError {
    /// The hook command could not be run.
    #[error("hook command I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// The hook did not finish in time.
    #[error("hook timed out")]
    Timeout,
    /// The hook exited non-zero.
    #[error("hook exited with status {0}")]
    Exit(i32),
    /// The hook returned a non-success HTTP status.
    #[error("hook returned HTTP status {0}")]
    Http(u16),
    /// The HTTP request failed.
    #[error("hook request failed: {0}")]
    Request(#[from] reqwest::Error),
    /// The hook's output was not valid.
    #[error("invalid hook output: {0}")]
    Protocol(String),
    /// The hook is misconfigured.
    #[error("invalid hook configuration: {0}")]
    Config(String),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::EventBus;
    use crate::event::{BeforeToolCall, UserPromptSubmit};
    use serde_json::json;

    #[test]
    fn parses_decisions_and_events() {
        let none = parse_output(b"").unwrap();
        assert_eq!(none.decision, Decision::Continue);

        let blocked = parse_output(br#"{"decision":{"decision":"block","reason":"no"}}"#).unwrap();
        assert!(matches!(blocked.decision, Decision::Block { .. }));

        let modified = parse_output(
            br#"{"decision":{"decision":"continue"},"event":{"event":"userPromptSubmit","text":"changed"}}"#,
        )
        .unwrap();
        assert!(matches!(
            modified.event,
            Some(Event::UserPromptSubmit(UserPromptSubmit { ref text })) if text == "changed"
        ));
    }

    #[test]
    fn matcher_filters_tool_events() {
        let handler = HookHandler {
            hook: HookConfig {
                event: "beforeToolCall".into(),
                matcher: Some("bash".into()),
                command: Some(vec!["true".into()]),
                ..HookConfig::default()
            },
        };
        let bash = Event::BeforeToolCall(BeforeToolCall {
            id: "1".into(),
            name: "bash".into(),
            arguments: json!({}),
        });
        let read = Event::BeforeToolCall(BeforeToolCall {
            id: "2".into(),
            name: "read".into(),
            arguments: json!({}),
        });
        assert!(handler.accepts(&bash));
        assert!(!handler.accepts(&read));
        assert!(!handler.accepts(&Event::UserPromptSubmit(UserPromptSubmit {
            text: "x".into()
        })));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn runs_a_command_hook_and_blocks() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("hook.sh");
        std::fs::write(
            &script,
            "#!/bin/sh\ncat >/dev/null\nprintf '%s' '{\"decision\":{\"decision\":\"block\",\"reason\":\"no\"}}'\n",
        )
        .unwrap();

        let handler = HookHandler {
            hook: HookConfig {
                event: "userPromptSubmit".into(),
                command: Some(vec!["sh".into(), script.to_string_lossy().into_owned()]),
                ..HookConfig::default()
            },
        };
        let mut bus = EventBus::new();
        bus.subscribe(Arc::new(handler));

        let decision = bus
            .dispatch(&mut Event::UserPromptSubmit(UserPromptSubmit {
                text: "hi".into(),
            }))
            .await;
        assert!(
            matches!(decision, Decision::Block { .. }),
            "got {decision:?}"
        );
    }
}
