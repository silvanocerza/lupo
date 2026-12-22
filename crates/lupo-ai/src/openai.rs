//! An OpenAI-compatible chat-completions provider (`reqwest` + SSE).
//!
//! The default backend for Lupo. It speaks the widely supported
//! `/chat/completions` streaming API, so it works against OpenAI itself and the
//! many gateways and local servers that implement the same shape.

use futures::{StreamExt, stream};
use lupo_core::{ContentBlock, Message, StopReason, ThinkingLevel, Usage};
use serde::Serialize;
use serde_json::{Value, json};

use crate::provider::{ChatRequest, EventStream, Provider, ProviderError};

/// A provider for OpenAI-compatible `/chat/completions` endpoints.
#[derive(Debug, Clone)]
pub struct OpenAiProvider {
    client: reqwest::Client,
    name: String,
    base_url: String,
    api_key: String,
}

impl OpenAiProvider {
    /// Build a provider named `name` for `base_url` (e.g.
    /// `https://api.openai.com/v1`).
    pub fn new(
        name: impl Into<String>,
        base_url: impl Into<String>,
        api_key: impl Into<String>,
    ) -> Self {
        Self {
            client: reqwest::Client::new(),
            name: name.into(),
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key: api_key.into(),
        }
    }

    /// Override the HTTP client (for timeouts, proxies, or tests).
    pub fn with_client(mut self, client: reqwest::Client) -> Self {
        self.client = client;
        self
    }
}

#[async_trait::async_trait]
impl Provider for OpenAiProvider {
    fn name(&self) -> &str {
        &self.name
    }

    async fn stream(&self, request: ChatRequest) -> Result<EventStream, ProviderError> {
        let url = format!("{}/chat/completions", self.base_url);
        let body = build_body(&request);

        let response = self
            .client
            .post(&url)
            .bearer_auth(&self.api_key)
            .json(&body)
            .send()
            .await
            .map_err(|err| ProviderError::Transport(err.to_string()))?;

        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(ProviderError::Status {
                status: status.as_u16(),
                body,
            });
        }

        let start = stream::once({
            let model = request.model.id.clone();
            async move { Ok(ProviderEvent::Start { model }) }
        });

        let events = response
            .bytes_stream()
            .eventsource()
            .flat_map(|event| match event {
                Ok(event) => stream::iter(parse_data(&event.data)),
                Err(err) => stream::iter(vec![Err(ProviderError::Decode(err.to_string()))]),
            });

        Ok(Box::pin(start.chain(events)))
    }
}

use crate::provider::ProviderEvent;
use eventsource_stream::Eventsource;

/// Parse one SSE `data:` payload into zero or more provider events.
fn parse_data(data: &str) -> Vec<Result<ProviderEvent, ProviderError>> {
    if data.trim() == "[DONE]" {
        return Vec::new();
    }
    match serde_json::from_str::<ChatChunk>(data) {
        Ok(chunk) => chunk.into_events(),
        Err(err) => vec![Err(ProviderError::Decode(format!("{err}: {data}")))],
    }
}

fn stop_reason(value: &str) -> StopReason {
    match value {
        "stop" => StopReason::Stop,
        "length" => StopReason::Length,
        "tool_calls" | "function_call" => StopReason::ToolUse,
        _ => StopReason::Stop,
    }
}

#[derive(serde::Deserialize)]
struct ChatChunk {
    #[serde(default)]
    choices: Vec<ChunkChoice>,
    #[serde(default)]
    usage: Option<OpenAiUsage>,
}

#[derive(serde::Deserialize, Default)]
struct ChunkChoice {
    #[serde(default)]
    delta: ChunkDelta,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(serde::Deserialize, Default)]
struct ChunkDelta {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    reasoning_content: Option<String>,
    #[serde(default)]
    reasoning: Option<String>,
    #[serde(default)]
    tool_calls: Option<Vec<ChunkToolCall>>,
}

#[derive(serde::Deserialize)]
struct ChunkToolCall {
    index: usize,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    function: Option<ChunkFunction>,
}

#[derive(serde::Deserialize, Default)]
struct ChunkFunction {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
}

#[derive(serde::Deserialize, Default)]
struct OpenAiUsage {
    #[serde(default)]
    prompt_tokens: u64,
    #[serde(default)]
    completion_tokens: u64,
    #[serde(default)]
    total_tokens: u64,
    #[serde(default)]
    prompt_tokens_details: Option<PromptTokensDetails>,
    #[serde(default)]
    completion_tokens_details: Option<CompletionTokensDetails>,
}

#[derive(serde::Deserialize, Default)]
struct PromptTokensDetails {
    #[serde(default)]
    cached_tokens: u64,
}

#[derive(serde::Deserialize, Default)]
struct CompletionTokensDetails {
    #[serde(default)]
    reasoning_tokens: u64,
}

impl OpenAiUsage {
    fn into_usage(self) -> Usage {
        let cache_read = self
            .prompt_tokens_details
            .map(|details| details.cached_tokens)
            .unwrap_or(0);
        let reasoning = self
            .completion_tokens_details
            .filter(|details| details.reasoning_tokens > 0)
            .map(|details| details.reasoning_tokens);
        Usage {
            input: self.prompt_tokens,
            output: self.completion_tokens,
            cache_read,
            total_tokens: self.total_tokens,
            reasoning,
            ..Usage::default()
        }
    }
}

impl ChatChunk {
    fn into_events(self) -> Vec<Result<ProviderEvent, ProviderError>> {
        let mut events = Vec::new();
        for choice in self.choices {
            let delta = choice.delta;
            if let Some(content) = delta.content.filter(|text| !text.is_empty()) {
                events.push(Ok(ProviderEvent::TextDelta(content)));
            }
            for thinking in [delta.reasoning_content, delta.reasoning]
                .into_iter()
                .flatten()
                .filter(|text| !text.is_empty())
            {
                events.push(Ok(ProviderEvent::ThinkingDelta(thinking)));
            }
            for call in delta.tool_calls.into_iter().flatten() {
                let function = call.function.unwrap_or_default();
                events.push(Ok(ProviderEvent::ToolCallDelta {
                    index: call.index,
                    id: call.id,
                    name: function.name,
                    arguments: function.arguments.unwrap_or_default(),
                }));
            }
            if let Some(reason) = choice.finish_reason {
                events.push(Ok(ProviderEvent::Done(stop_reason(&reason))));
            }
        }
        if let Some(usage) = self.usage {
            events.push(Ok(ProviderEvent::Usage(usage.into_usage())));
        }
        events
    }
}

/// Build the JSON request body for a chat completion.
fn build_body(request: &ChatRequest) -> Value {
    let mut messages = Vec::new();
    if let Some(system) = &request.system {
        messages.push(OpenAiMessage::system(system));
    }
    messages.extend(request.messages.iter().map(OpenAiMessage::from_message));

    let tools: Vec<OpenAiTool> = request
        .tools
        .iter()
        .map(|tool| OpenAiTool {
            kind: "function",
            function: OpenAiToolFunction {
                name: tool.name.clone(),
                description: tool.description.clone(),
                parameters: tool.parameters.clone(),
            },
        })
        .collect();

    let mut body = json!({
        "model": request.model.id,
        "messages": messages,
        "stream": true,
        "stream_options": { "include_usage": true },
    });
    let object = body.as_object_mut().expect("json! built an object");

    if !tools.is_empty() {
        object.insert("tools".into(), json!(tools));
    }
    if let Some(max_tokens) = request.max_tokens {
        object.insert("max_tokens".into(), json!(max_tokens));
    }
    if let Some(temperature) = request.temperature {
        object.insert("temperature".into(), json!(temperature));
    }
    if let Some(effort) = reasoning_effort(request.thinking_level) {
        object.insert("reasoning_effort".into(), json!(effort));
    }
    body
}

fn reasoning_effort(level: ThinkingLevel) -> Option<&'static str> {
    match level {
        ThinkingLevel::Off => None,
        ThinkingLevel::Minimal => Some("minimal"),
        ThinkingLevel::Low => Some("low"),
        ThinkingLevel::Medium => Some("medium"),
        ThinkingLevel::High | ThinkingLevel::XHigh | ThinkingLevel::Max => Some("high"),
    }
}

#[derive(Serialize)]
struct OpenAiMessage {
    role: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    content: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_calls: Option<Vec<OpenAiToolCall>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_call_id: Option<String>,
}

impl OpenAiMessage {
    fn system(text: &str) -> Self {
        Self {
            role: "system",
            content: Some(json!(text)),
            tool_calls: None,
            tool_call_id: None,
        }
    }

    fn from_message(message: &Message) -> Self {
        match message {
            Message::System(message) => Self {
                role: "system",
                content: Some(json!(text_of(&message.content))),
                tool_calls: None,
                tool_call_id: None,
            },
            Message::User(message) => Self {
                role: "user",
                content: Some(user_content(&message.content)),
                tool_calls: None,
                tool_call_id: None,
            },
            Message::Assistant(message) => {
                let tool_calls: Vec<OpenAiToolCall> = message
                    .content
                    .iter()
                    .filter_map(|block| match block {
                        ContentBlock::ToolCall(call) => Some(OpenAiToolCall {
                            id: call.id.clone(),
                            kind: "function",
                            function: OpenAiFunction {
                                name: call.name.clone(),
                                arguments: call.arguments.to_string(),
                            },
                        }),
                        _ => None,
                    })
                    .collect();
                let text = text_of(&message.content);
                Self {
                    role: "assistant",
                    content: (!text.is_empty()).then(|| json!(text)),
                    tool_calls: (!tool_calls.is_empty()).then_some(tool_calls),
                    tool_call_id: None,
                }
            }
            Message::ToolResult(message) => Self {
                role: "tool",
                content: Some(json!(text_of(&message.content))),
                tool_calls: None,
                tool_call_id: Some(message.tool_call_id.clone()),
            },
        }
    }
}

#[derive(Serialize)]
struct OpenAiToolCall {
    id: String,
    #[serde(rename = "type")]
    kind: &'static str,
    function: OpenAiFunction,
}

#[derive(Serialize)]
struct OpenAiFunction {
    name: String,
    arguments: String,
}

#[derive(Serialize)]
struct OpenAiTool {
    #[serde(rename = "type")]
    kind: &'static str,
    function: OpenAiToolFunction,
}

#[derive(Serialize)]
struct OpenAiToolFunction {
    name: String,
    description: String,
    parameters: Value,
}

/// Concatenate the text blocks of a message.
fn text_of(blocks: &[ContentBlock]) -> String {
    blocks
        .iter()
        .filter_map(ContentBlock::as_text)
        .collect::<Vec<_>>()
        .join("")
}

/// Build user content as a string, or as parts when images are present.
fn user_content(blocks: &[ContentBlock]) -> Value {
    if blocks
        .iter()
        .all(|block| matches!(block, ContentBlock::Text(_)))
    {
        return json!(text_of(blocks));
    }
    let parts: Vec<Value> = blocks
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text(text) => Some(json!({ "type": "text", "text": text.text })),
            ContentBlock::Image(image) => Some(json!({
                "type": "image_url",
                "image_url": { "url": format!("data:{};base64,{}", image.mime_type, image.data) },
            })),
            _ => None,
        })
        .collect();
    json!(parts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lupo_core::{Model, ToolDefinition, UserMessage};

    fn model() -> Model {
        Model {
            provider: "openai".into(),
            id: "gpt-4o".into(),
            name: "GPT-4o".into(),
            context_window: 128_000,
            max_tokens: 16_384,
            reasoning: false,
        }
    }

    fn events(data: &str) -> Vec<ProviderEvent> {
        parse_data(data)
            .into_iter()
            .map(|event| event.expect("event parses"))
            .collect()
    }

    #[test]
    fn parses_text_delta() {
        let chunk = r#"{"choices":[{"delta":{"content":"Hel"},"finish_reason":null}]}"#;
        assert_eq!(events(chunk), [ProviderEvent::TextDelta("Hel".into())]);
    }

    #[test]
    fn parses_finish_reason_and_usage() {
        let chunk = r#"{"choices":[{"delta":{},"finish_reason":"tool_calls"}],
            "usage":{"prompt_tokens":10,"completion_tokens":5,"total_tokens":15,
            "prompt_tokens_details":{"cached_tokens":3}}}"#;
        let parsed = events(chunk);
        assert_eq!(parsed[0], ProviderEvent::Done(StopReason::ToolUse));
        match &parsed[1] {
            ProviderEvent::Usage(usage) => {
                assert_eq!(usage.input, 10);
                assert_eq!(usage.output, 5);
                assert_eq!(usage.total_tokens, 15);
                assert_eq!(usage.cache_read, 3);
            }
            other => panic!("expected usage, got {other:?}"),
        }
    }

    #[test]
    fn parses_tool_call_delta() {
        let chunk = r#"{"choices":[{"delta":{"tool_calls":[
            {"index":0,"id":"call_1","function":{"name":"read","arguments":"{\"path\":"}}]}}]}"#;
        assert_eq!(
            events(chunk),
            [ProviderEvent::ToolCallDelta {
                index: 0,
                id: Some("call_1".into()),
                name: Some("read".into()),
                arguments: "{\"path\":".into(),
            }]
        );
    }

    #[test]
    fn ignores_done_marker_and_bad_payload_is_an_error() {
        assert!(events("[DONE]").is_empty());
        let error = parse_data("{ not json }");
        assert!(matches!(error.as_slice(), [Err(ProviderError::Decode(_))]));
    }

    #[test]
    fn builds_request_body_with_system_tools_and_reasoning() {
        let request = ChatRequest {
            model: model(),
            system: Some("be terse".into()),
            messages: vec![Message::User(UserMessage {
                content: vec![ContentBlock::text("hi")],
                timestamp: 1,
            })],
            tools: vec![ToolDefinition::new(
                "read",
                "Read a file",
                json!({ "type": "object" }),
            )],
            thinking_level: ThinkingLevel::High,
            max_tokens: Some(100),
            temperature: None,
        };
        let body = build_body(&request);
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(body["messages"][1]["content"], "hi");
        assert_eq!(body["tools"][0]["function"]["name"], "read");
        assert_eq!(body["reasoning_effort"], "high");
        assert_eq!(body["max_tokens"], 100);
        assert_eq!(body["stream"], true);
    }

    #[test]
    fn maps_assistant_tool_calls_and_tool_results() {
        let assistant = Message::Assistant(lupo_core::AssistantMessage {
            content: vec![ContentBlock::tool_call(
                "c1",
                "read",
                json!({ "path": "a" }),
            )],
            provider: "openai".into(),
            model: "gpt-4o".into(),
            stop_reason: StopReason::ToolUse,
            usage: Usage::default(),
            timestamp: 1,
        });
        let result = Message::ToolResult(lupo_core::ToolResultMessage {
            tool_call_id: "c1".into(),
            tool_name: "read".into(),
            content: vec![ContentBlock::text("contents")],
            is_error: false,
            timestamp: 2,
        });
        let messages: Vec<OpenAiMessage> = [assistant, result]
            .iter()
            .map(OpenAiMessage::from_message)
            .collect();
        let value = serde_json::to_value(&messages).unwrap();
        assert_eq!(value[0]["tool_calls"][0]["function"]["name"], "read");
        assert_eq!(
            value[0]["tool_calls"][0]["function"]["arguments"],
            "{\"path\":\"a\"}"
        );
        assert_eq!(value[1]["role"], "tool");
        assert_eq!(value[1]["tool_call_id"], "c1");
        assert_eq!(value[1]["content"], "contents");
    }
}
