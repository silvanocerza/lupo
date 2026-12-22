//! The provider abstraction: turn a chat request into a stream of events.
//!
//! A [`Provider`] speaks to one model backend. The default implementation is the
//! OpenAI-compatible [`OpenAiProvider`](crate::OpenAiProvider), which covers many
//! endpoints. Providers are async and stream incremental [`ProviderEvent`]s.

use std::collections::BTreeMap;
use std::pin::Pin;

use futures::Stream;
use lupo_core::{
    AssistantMessage, ContentBlock, Message, Model, StopReason, ThinkingLevel, ToolDefinition,
    Usage,
};

/// A boxed stream of provider events.
pub type EventStream = Pin<Box<dyn Stream<Item = Result<ProviderEvent, ProviderError>> + Send>>;

/// Everything needed to ask a model for a response.
#[derive(Debug, Clone)]
pub struct ChatRequest {
    /// The model to use.
    pub model: Model,
    /// System prompt, when any.
    pub system: Option<String>,
    /// Conversation history, oldest first.
    pub messages: Vec<Message>,
    /// Tools the model may call.
    pub tools: Vec<ToolDefinition>,
    /// Reasoning effort.
    pub thinking_level: ThinkingLevel,
    /// Output token cap.
    pub max_tokens: Option<u64>,
    /// Sampling temperature.
    pub temperature: Option<f32>,
}

impl ChatRequest {
    /// A request for `model` with the given history and defaults for the rest.
    pub fn new(model: Model, messages: Vec<Message>) -> Self {
        Self {
            model,
            system: None,
            messages,
            tools: Vec::new(),
            thinking_level: ThinkingLevel::default(),
            max_tokens: None,
            temperature: None,
        }
    }
}

/// An incremental event from a streaming model response.
#[derive(Debug, Clone, PartialEq)]
pub enum ProviderEvent {
    /// The response started, naming the model that answered.
    Start { model: String },
    /// A chunk of assistant text.
    TextDelta(String),
    /// A chunk of reasoning/thinking text.
    ThinkingDelta(String),
    /// A chunk of a tool call. `id` and `name` appear on the first chunk only.
    ToolCallDelta {
        index: usize,
        id: Option<String>,
        name: Option<String>,
        arguments: String,
    },
    /// Token usage reported by the provider.
    Usage(Usage),
    /// The response finished, with why.
    Done(StopReason),
}

/// Errors a provider can return.
#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    /// The request could not be sent or the response could not be read.
    #[error("transport error: {0}")]
    Transport(String),
    /// The provider returned a non-success HTTP status.
    #[error("provider returned status {status}: {body}")]
    Status { status: u16, body: String },
    /// A streaming payload could not be understood.
    #[error("invalid response: {0}")]
    Decode(String),
    /// The provider reported a logical error.
    #[error("provider error: {0}")]
    Api(String),
    /// The provider is misconfigured.
    #[error("configuration error: {0}")]
    Config(String),
}

/// A model backend.
#[async_trait::async_trait]
pub trait Provider: Send + Sync {
    /// The provider name, e.g. `"openai"`.
    fn name(&self) -> &str;

    /// Start a streaming completion.
    async fn stream(&self, request: ChatRequest) -> Result<EventStream, ProviderError>;
}

/// Accumulates [`ProviderEvent`]s into a complete [`AssistantMessage`].
#[derive(Debug)]
pub struct AssistantAccumulator {
    provider: String,
    model: String,
    text: String,
    thinking: String,
    tool_calls: BTreeMap<usize, PartialToolCall>,
    usage: Usage,
    stop_reason: StopReason,
}

#[derive(Debug, Default)]
struct PartialToolCall {
    id: Option<String>,
    name: Option<String>,
    arguments: String,
}

impl AssistantAccumulator {
    /// A new accumulator for a response attributed to `provider`/`model`.
    pub fn new(provider: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            provider: provider.into(),
            model: model.into(),
            text: String::new(),
            thinking: String::new(),
            tool_calls: BTreeMap::new(),
            usage: Usage::default(),
            stop_reason: StopReason::default(),
        }
    }

    /// Fold one event into the message being built.
    pub fn push(&mut self, event: ProviderEvent) {
        match event {
            ProviderEvent::Start { model } => self.model = model,
            ProviderEvent::TextDelta(delta) => self.text.push_str(&delta),
            ProviderEvent::ThinkingDelta(delta) => self.thinking.push_str(&delta),
            ProviderEvent::ToolCallDelta {
                index,
                id,
                name,
                arguments,
            } => {
                let call = self.tool_calls.entry(index).or_default();
                if id.is_some() {
                    call.id = id;
                }
                if name.is_some() {
                    call.name = name;
                }
                call.arguments.push_str(&arguments);
            }
            ProviderEvent::Usage(usage) => self.usage = usage,
            ProviderEvent::Done(stop_reason) => self.stop_reason = stop_reason,
        }
    }

    /// Finish the message.
    pub fn finish(self) -> AssistantMessage {
        let mut content = Vec::new();
        if !self.thinking.is_empty() {
            content.push(ContentBlock::thinking(self.thinking));
        }
        if !self.text.is_empty() {
            content.push(ContentBlock::text(self.text));
        }
        for call in self.tool_calls.into_values() {
            let arguments = serde_json::from_str(&call.arguments)
                .unwrap_or(serde_json::Value::String(call.arguments));
            content.push(ContentBlock::tool_call(
                call.id.unwrap_or_default(),
                call.name.unwrap_or_default(),
                arguments,
            ));
        }

        AssistantMessage {
            content,
            provider: self.provider,
            model: self.model,
            stop_reason: self.stop_reason,
            usage: self.usage,
            timestamp: lupo_core::now_millis(),
        }
    }
}

/// Drain a stream into a complete assistant message.
pub async fn collect_assistant_message(
    stream: EventStream,
    provider: impl Into<String>,
    model: impl Into<String>,
) -> Result<AssistantMessage, ProviderError> {
    use futures::StreamExt;

    let mut accumulator = AssistantAccumulator::new(provider, model);
    let mut stream = stream;
    while let Some(event) = stream.next().await {
        accumulator.push(event?);
    }
    Ok(accumulator.finish())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn accumulator_assembles_text_thinking_and_tool_calls() {
        let mut accumulator = AssistantAccumulator::new("openai", "gpt-4o");
        accumulator.push(ProviderEvent::ThinkingDelta("think ".into()));
        accumulator.push(ProviderEvent::ThinkingDelta("more".into()));
        accumulator.push(ProviderEvent::TextDelta("he".into()));
        accumulator.push(ProviderEvent::TextDelta("llo".into()));
        accumulator.push(ProviderEvent::ToolCallDelta {
            index: 0,
            id: Some("call_1".into()),
            name: Some("read".into()),
            arguments: "{\"path\":".into(),
        });
        accumulator.push(ProviderEvent::ToolCallDelta {
            index: 0,
            id: None,
            name: None,
            arguments: "\"a.txt\"}".into(),
        });
        accumulator.push(ProviderEvent::Done(StopReason::ToolUse));

        let message = accumulator.finish();
        assert_eq!(message.content[0], ContentBlock::thinking("think more"));
        assert_eq!(message.content[1], ContentBlock::text("hello"));
        assert_eq!(
            message.content[2],
            ContentBlock::tool_call("call_1", "read", json!({ "path": "a.txt" }))
        );
        assert_eq!(message.stop_reason, StopReason::ToolUse);
    }
}
