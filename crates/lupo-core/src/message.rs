//! Conversation messages.
//!
//! Serialized with an internal `role` tag in camelCase, e.g.
//! `{"role":"user","content":[...]}`.

use serde::{Deserialize, Serialize};

use crate::content::ContentBlock;
use crate::usage::Usage;

/// A message in a conversation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "camelCase")]
pub enum Message {
    System(SystemMessage),
    User(UserMessage),
    Assistant(AssistantMessage),
    ToolResult(ToolResultMessage),
}

impl Message {
    /// The role name, matching the serialized tag.
    pub fn role(&self) -> &'static str {
        match self {
            Message::System(_) => "system",
            Message::User(_) => "user",
            Message::Assistant(_) => "assistant",
            Message::ToolResult(_) => "toolResult",
        }
    }

    /// The content blocks, for the variants that have them.
    pub fn content(&self) -> &[ContentBlock] {
        match self {
            Message::System(message) => &message.content,
            Message::User(message) => &message.content,
            Message::Assistant(message) => &message.content,
            Message::ToolResult(message) => &message.content,
        }
    }

    /// The message timestamp in Unix milliseconds.
    pub fn timestamp(&self) -> u64 {
        match self {
            Message::System(message) => message.timestamp,
            Message::User(message) => message.timestamp,
            Message::Assistant(message) => message.timestamp,
            Message::ToolResult(message) => message.timestamp,
        }
    }
}

/// The system prompt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemMessage {
    pub content: Vec<ContentBlock>,
    pub timestamp: u64,
}

/// A user turn.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserMessage {
    pub content: Vec<ContentBlock>,
    pub timestamp: u64,
}

/// An assistant turn, including any tool calls.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssistantMessage {
    pub content: Vec<ContentBlock>,
    pub provider: String,
    pub model: String,
    pub stop_reason: StopReason,
    pub usage: Usage,
    pub timestamp: u64,
}

/// The result of executing a tool call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolResultMessage {
    pub tool_call_id: String,
    pub tool_name: String,
    pub content: Vec<ContentBlock>,
    pub is_error: bool,
    pub timestamp: u64,
}

/// Why an assistant turn ended.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StopReason {
    /// A partial response that is still streaming.
    #[default]
    Pending,
    /// The model finished naturally.
    Stop,
    /// The model hit the output length limit.
    Length,
    /// The model requested tool calls.
    ToolUse,
    /// The request failed.
    Error,
    /// The request was aborted.
    Aborted,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn user(text: &str, timestamp: u64) -> Message {
        Message::User(UserMessage {
            content: vec![ContentBlock::text(text)],
            timestamp,
        })
    }

    #[test]
    fn user_message_round_trips_with_role_tag() {
        let message = user("hi", 1);
        let value = serde_json::to_value(&message).unwrap();
        assert_eq!(value["role"], "user");
        assert_eq!(value["content"][0]["type"], "text");
        let back: Message = serde_json::from_value(value).unwrap();
        assert_eq!(back, message);
    }

    #[test]
    fn assistant_round_trips_with_tool_call() {
        let message = Message::Assistant(AssistantMessage {
            content: vec![ContentBlock::tool_call(
                "c1",
                "read",
                json!({ "path": "a" }),
            )],
            provider: "openai".into(),
            model: "gpt-4o".into(),
            stop_reason: StopReason::ToolUse,
            usage: Usage::default(),
            timestamp: 2,
        });
        let value = serde_json::to_value(&message).unwrap();
        assert_eq!(value["role"], "assistant");
        assert_eq!(value["stopReason"], "toolUse");
        let back: Message = serde_json::from_value(value).unwrap();
        assert_eq!(back, message);
    }

    #[test]
    fn helpers_read_role_and_timestamp() {
        let message = user("hi", 7);
        assert_eq!(message.role(), "user");
        assert_eq!(message.timestamp(), 7);
        assert_eq!(message.content()[0].as_text(), Some("hi"));
    }
}
