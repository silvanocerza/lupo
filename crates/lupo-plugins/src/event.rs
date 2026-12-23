//! Lifecycle events dispatched on the event bus.
//!
//! The core lifecycle events are a closed set: plugins cannot add variants. They
//! can, however, define their own [`CustomEvent`]s on the same bus, which carry a
//! name and a JSON payload and therefore work identically in-process and across
//! the JSON-RPC boundary.
//!
//! Custom event names are namespaced as `<namespace>:<event>` (for example
//! `git-guard:pre-commit`). The namespace must match the plugin naming rules;
//! names without a `:` are rejected.
//!
//! Handlers receive a mutable event, so they can observe it, mutate it in place
//! (chained transformations compose naturally: each handler sees the changes of
//! the previous one), and return a [`Decision`](crate::Decision) to gate the
//! operation.

use std::path::PathBuf;

use lupo_core::{ContentBlock, Message};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A lifecycle event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "camelCase")]
pub enum Event {
    /// A session is starting or resuming.
    SessionStart(SessionStart),
    /// A session is ending.
    SessionEnd(SessionEnd),
    /// A user prompt was submitted, before it reaches the agent.
    UserPromptSubmit(UserPromptSubmit),
    /// An agent run is about to start.
    BeforeAgentStart(BeforeAgentStart),
    /// A turn is about to start.
    TurnStart(TurnStart),
    /// A turn finished.
    TurnEnd(TurnEnd),
    /// A tool call is about to execute; may be blocked or have its arguments
    /// changed.
    BeforeToolCall(BeforeToolCall),
    /// A tool call finished; its result may be changed.
    AfterToolCall(AfterToolCall),
    /// Conversation history is being assembled for a request.
    Context(Context),
    /// An assistant message started streaming.
    MessageStart(MessageStart),
    /// A chunk of an assistant message arrived.
    MessageUpdate(MessageUpdate),
    /// An assistant message finished.
    MessageEnd(MessageEnd),
    /// Compaction is about to run.
    BeforeCompact(BeforeCompact),
    /// Compaction finished.
    AfterCompact(AfterCompact),
    /// The model changed.
    ModelSwitch(ModelSwitch),
    /// The harness wants to notify the user.
    Notification(Notification),
    /// A plugin-defined event.
    Custom(CustomEvent),
}

impl Event {
    /// The event name. For [`Event::Custom`] this is the custom name.
    pub fn name(&self) -> &str {
        match self {
            Event::SessionStart(_) => "sessionStart",
            Event::SessionEnd(_) => "sessionEnd",
            Event::UserPromptSubmit(_) => "userPromptSubmit",
            Event::BeforeAgentStart(_) => "beforeAgentStart",
            Event::TurnStart(_) => "turnStart",
            Event::TurnEnd(_) => "turnEnd",
            Event::BeforeToolCall(_) => "beforeToolCall",
            Event::AfterToolCall(_) => "afterToolCall",
            Event::Context(_) => "context",
            Event::MessageStart(_) => "messageStart",
            Event::MessageUpdate(_) => "messageUpdate",
            Event::MessageEnd(_) => "messageEnd",
            Event::BeforeCompact(_) => "beforeCompact",
            Event::AfterCompact(_) => "afterCompact",
            Event::ModelSwitch(_) => "modelSwitch",
            Event::Notification(_) => "notification",
            Event::Custom(custom) => &custom.name,
        }
    }

    /// Whether `other` is the same variant (used when a plugin returns a
    /// modified event to apply).
    pub fn is_same_kind(&self, other: &Event) -> bool {
        std::mem::discriminant(self) == std::mem::discriminant(other)
    }

    /// Validate the event, e.g. after deserializing from the wire.
    pub fn validate(&self) -> Result<(), EventError> {
        match self {
            Event::Custom(custom) if !valid_custom_name(&custom.name) => {
                Err(EventError::InvalidCustomName(custom.name.clone()))
            }
            _ => Ok(()),
        }
    }
}

/// A plugin-defined event: a namespaced `name` and a JSON `payload`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomEvent {
    /// The namespaced event name, `<namespace>:<event>`.
    pub name: String,
    /// Event-specific data.
    pub payload: Value,
}

impl CustomEvent {
    /// Build a custom event, rejecting names that are not namespaced.
    pub fn new(name: impl Into<String>, payload: Value) -> Result<Self, EventError> {
        let name = name.into();
        if !valid_custom_name(&name) {
            return Err(EventError::InvalidCustomName(name));
        }
        Ok(Self { name, payload })
    }
}

/// Errors constructing events.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EventError {
    /// A custom event name did not follow `<namespace>:<event>`.
    #[error("invalid custom event name `{0}`: expected `<namespace>:<event>`")]
    InvalidCustomName(String),
}

/// Custom names are `<namespace>:<event>`, where the namespace follows the
/// plugin naming rules and the event part is non-empty and contains no
/// whitespace or further colons.
fn valid_custom_name(name: &str) -> bool {
    let Some((namespace, event)) = name.split_once(':') else {
        return false;
    };
    !namespace.is_empty()
        && namespace.len() <= 64
        && namespace
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !namespace.starts_with('-')
        && !namespace.ends_with('-')
        && !namespace.contains("--")
        && !event.is_empty()
        && event.chars().all(|c| !c.is_whitespace() && c != ':')
}

/// Why a session started.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SessionReason {
    Startup,
    Reload,
    New,
    Resume,
}

/// Why a session ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SessionEndReason {
    Quit,
    Reload,
    New,
    Resume,
}

/// Why compaction ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CompactReason {
    Manual,
    Threshold,
    Overflow,
}

/// Notification severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NotifyLevel {
    Info,
    Warning,
    Error,
}

/// A session is starting.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionStart {
    pub cwd: PathBuf,
    pub reason: SessionReason,
}

/// A session is ending.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionEnd {
    pub reason: SessionEndReason,
}

/// A user prompt was submitted; handlers may rewrite `text`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserPromptSubmit {
    pub text: String,
}

/// An agent run is about to start.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BeforeAgentStart {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system: Option<String>,
    pub messages: Vec<Message>,
}

/// A turn is about to start.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnStart {
    pub turn: u32,
}

/// A turn finished.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnEnd {
    pub turn: u32,
}

/// A tool call is about to execute.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BeforeToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

/// A tool call finished.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AfterToolCall {
    pub id: String,
    pub name: String,
    pub is_error: bool,
    pub content: Vec<ContentBlock>,
}

/// Conversation history for a request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Context {
    pub messages: Vec<Message>,
}

/// An assistant message started streaming.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageStart {
    pub provider: String,
    pub model: String,
}

/// A chunk of an assistant message arrived.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageUpdate {
    pub delta: String,
}

/// An assistant message finished.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageEnd {
    pub message: Message,
}

/// Compaction is about to run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BeforeCompact {
    pub reason: CompactReason,
}

/// Compaction finished.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AfterCompact {
    pub summary: String,
    pub tokens_before: u64,
}

/// The model changed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelSwitch {
    pub provider: String,
    pub model: String,
}

/// A user-facing notification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Notification {
    pub level: NotifyLevel,
    pub message: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn serializes_with_event_tag() {
        let event = Event::UserPromptSubmit(UserPromptSubmit {
            text: "hello".into(),
        });
        let value = serde_json::to_value(&event).unwrap();
        assert_eq!(value["event"], "userPromptSubmit");
        assert_eq!(value["text"], "hello");
        assert_eq!(event.name(), "userPromptSubmit");
    }

    #[test]
    fn round_trips() {
        let event = Event::BeforeToolCall(BeforeToolCall {
            id: "c1".into(),
            name: "read".into(),
            arguments: json!({ "path": "a" }),
        });
        let text = serde_json::to_string(&event).unwrap();
        let back: Event = serde_json::from_str(&text).unwrap();
        assert_eq!(back, event);
    }

    #[test]
    fn custom_event_round_trips_and_names_itself() {
        let event =
            Event::Custom(CustomEvent::new("git-guard:pre-commit", json!({ "x": 1 })).unwrap());
        let value = serde_json::to_value(&event).unwrap();
        assert_eq!(value["event"], "custom");
        assert_eq!(value["name"], "git-guard:pre-commit");
        assert_eq!(event.name(), "git-guard:pre-commit");
        let back: Event = serde_json::from_value(value).unwrap();
        assert_eq!(back, event);
        assert!(back.validate().is_ok());
    }

    #[test]
    fn rejects_unnamespaced_custom_names() {
        for name in [
            "no-colon",
            ":event",
            "ns:",
            "Bad:event",
            "a:b:c",
            "ns:has space",
        ] {
            assert!(
                CustomEvent::new(name, json!(null)).is_err(),
                "expected `{name}` to be rejected"
            );
        }
        assert!(CustomEvent::new("ok:fine", json!(null)).is_ok());
    }

    #[test]
    fn validate_flags_a_deserialized_bad_custom_name() {
        let event: Event =
            serde_json::from_value(json!({ "event": "custom", "name": "oops", "payload": null }))
                .unwrap();
        assert!(matches!(
            event.validate(),
            Err(EventError::InvalidCustomName(_))
        ));
    }
}
