//! Events emitted while the agent runs, for a UI to render.

use lupo_core::{AssistantMessage, ContentBlock, Message, Usage};

/// A step observed during [`Agent::run`](crate::Agent::run).
#[derive(Debug, Clone, PartialEq)]
pub enum AgentEvent {
    /// A model request is about to start.
    TurnStart,
    /// A chunk of assistant text.
    TextDelta(String),
    /// A chunk of reasoning/thinking text.
    ThinkingDelta(String),
    /// A tool call is about to execute.
    ToolCallStarted {
        id: String,
        name: String,
        arguments: serde_json::Value,
    },
    /// A tool call finished.
    ToolCallFinished {
        id: String,
        name: String,
        is_error: bool,
        content: Vec<ContentBlock>,
    },
    /// A complete assistant message was added to the conversation.
    MessageEnd(AssistantMessage),
    /// Token usage for a model request.
    Usage(Usage),
    /// The run failed.
    Error(String),
    /// The run was cancelled.
    Aborted,
    /// The conversation history was replaced (for example by compaction).
    History(Vec<Message>),
    /// The run has settled and will not continue on its own.
    Done,
}
