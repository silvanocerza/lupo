//! The agent turn loop.
//!
//! [`Agent::run`] sends the conversation to the provider, streams the assistant
//! response, executes any tool calls, appends the results, and repeats until the
//! model stops asking for tools. Steering messages are delivered between turns;
//! follow-up messages start another run once the current work settles.

use std::collections::VecDeque;
use std::sync::Arc;

use futures::StreamExt;
use lupo_ai::{AssistantAccumulator, ChatRequest, Provider, ProviderError, ProviderEvent};
use lupo_core::{
    AssistantMessage, ContentBlock, Message, Model, ThinkingLevel, ToolCall, ToolDefinition,
    ToolResultMessage, now_millis,
};
use tokio_util::sync::CancellationToken;

use crate::event::AgentEvent;
use crate::executor::ToolExecutor;

/// Errors from an agent run.
#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    /// The underlying provider failed.
    #[error(transparent)]
    Provider(#[from] ProviderError),
}

/// Drives a conversation with a provider and a tool executor.
pub struct Agent {
    model: Model,
    provider: Arc<dyn Provider>,
    executor: Arc<dyn ToolExecutor>,
    system: Option<String>,
    tools: Vec<ToolDefinition>,
    messages: Vec<Message>,
    steering: VecDeque<Message>,
    follow_up: VecDeque<Message>,
    thinking_level: ThinkingLevel,
    max_tokens: Option<u64>,
    temperature: Option<f32>,
    cancel: CancellationToken,
}

impl Agent {
    /// Create an agent for `model` backed by `provider` and `executor`.
    pub fn new(model: Model, provider: Arc<dyn Provider>, executor: Arc<dyn ToolExecutor>) -> Self {
        Self {
            model,
            provider,
            executor,
            system: None,
            tools: Vec::new(),
            messages: Vec::new(),
            steering: VecDeque::new(),
            follow_up: VecDeque::new(),
            thinking_level: ThinkingLevel::default(),
            max_tokens: None,
            temperature: None,
            cancel: CancellationToken::new(),
        }
    }

    /// Set the system prompt.
    pub fn with_system(mut self, system: impl Into<String>) -> Self {
        self.system = Some(system.into());
        self
    }

    /// Set the tools advertised to the model.
    pub fn with_tools(mut self, tools: Vec<ToolDefinition>) -> Self {
        self.tools = tools;
        self
    }

    /// Set the reasoning effort.
    pub fn with_thinking_level(mut self, level: ThinkingLevel) -> Self {
        self.thinking_level = level;
        self
    }

    /// Cap output tokens.
    pub fn with_max_tokens(mut self, max_tokens: u64) -> Self {
        self.max_tokens = Some(max_tokens);
        self
    }

    /// Set the sampling temperature.
    pub fn with_temperature(mut self, temperature: f32) -> Self {
        self.temperature = Some(temperature);
        self
    }

    /// The conversation so far.
    pub fn messages(&self) -> &[Message] {
        &self.messages
    }

    /// A token that cancels the active run when cancelled.
    pub fn cancel_token(&self) -> CancellationToken {
        self.cancel.clone()
    }

    /// Queue a message for delivery after the current assistant turn.
    pub fn steer(&mut self, message: Message) {
        self.steering.push_back(message);
    }

    /// Queue a message for delivery after the agent settles.
    pub fn follow_up(&mut self, message: Message) {
        self.follow_up.push_back(message);
    }

    /// Run the loop with `input` as the next user message, emitting events.
    pub async fn run(
        &mut self,
        input: Message,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<(), AgentError> {
        self.messages.push(input);

        loop {
            on_event(AgentEvent::TurnStart);

            let mut accumulator =
                AssistantAccumulator::new(self.provider.name(), self.model.id.clone());
            let mut stream = self.provider.stream(self.request()).await?;
            let mut aborted = false;

            loop {
                let item = tokio::select! {
                    biased;
                    () = self.cancel.cancelled() => {
                        aborted = true;
                        None
                    }
                    item = stream.next() => item,
                };
                match item {
                    Some(Ok(event)) => {
                        match &event {
                            ProviderEvent::TextDelta(delta) => {
                                on_event(AgentEvent::TextDelta(delta.clone()));
                            }
                            ProviderEvent::ThinkingDelta(delta) => {
                                on_event(AgentEvent::ThinkingDelta(delta.clone()));
                            }
                            ProviderEvent::Usage(usage) => on_event(AgentEvent::Usage(*usage)),
                            _ => {}
                        }
                        accumulator.push(event);
                    }
                    Some(Err(err)) => return Err(err.into()),
                    None => break,
                }
            }

            if aborted {
                on_event(AgentEvent::Aborted);
                break;
            }

            let assistant = accumulator.finish();
            let tool_calls = tool_calls_of(&assistant);
            on_event(AgentEvent::MessageEnd(assistant.clone()));
            self.messages.push(Message::Assistant(assistant));

            for call in &tool_calls {
                on_event(AgentEvent::ToolCallStarted {
                    id: call.id.clone(),
                    name: call.name.clone(),
                    arguments: call.arguments.clone(),
                });
                let outcome = self
                    .executor
                    .execute(&call.name, &call.arguments, &call.id)
                    .await;
                on_event(AgentEvent::ToolCallFinished {
                    id: call.id.clone(),
                    name: call.name.clone(),
                    is_error: outcome.is_error,
                    content: outcome.content.clone(),
                });
                self.messages.push(Message::ToolResult(ToolResultMessage {
                    tool_call_id: call.id.clone(),
                    tool_name: call.name.clone(),
                    content: outcome.content,
                    is_error: outcome.is_error,
                    timestamp: now_millis(),
                }));
            }

            let had_steering = !self.steering.is_empty();
            while let Some(message) = self.steering.pop_front() {
                self.messages.push(message);
            }

            if !tool_calls.is_empty() || had_steering {
                continue;
            }
            if let Some(message) = self.follow_up.pop_front() {
                self.messages.push(message);
                continue;
            }
            break;
        }

        on_event(AgentEvent::Done);
        Ok(())
    }

    fn request(&self) -> ChatRequest {
        ChatRequest {
            model: self.model.clone(),
            system: self.system.clone(),
            messages: self.messages.clone(),
            tools: self.tools.clone(),
            thinking_level: self.thinking_level,
            max_tokens: self.max_tokens,
            temperature: self.temperature,
        }
    }
}

fn tool_calls_of(message: &AssistantMessage) -> Vec<ToolCall> {
    message
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::ToolCall(call) => Some(call.clone()),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::ToolOutcome;
    use lupo_ai::EventStream;
    use std::collections::VecDeque;
    use std::sync::Mutex;

    fn model() -> Model {
        Model {
            provider: "mock".into(),
            id: "mock-model".into(),
            name: "Mock".into(),
            context_window: 1000,
            max_tokens: 100,
            reasoning: false,
        }
    }

    fn user(text: &str) -> Message {
        Message::User(lupo_core::UserMessage {
            content: vec![ContentBlock::text(text)],
            timestamp: now_millis(),
        })
    }

    struct ScriptedProvider {
        scripts: Mutex<VecDeque<Vec<ProviderEvent>>>,
    }

    #[async_trait::async_trait]
    impl Provider for ScriptedProvider {
        fn name(&self) -> &str {
            "mock"
        }

        async fn stream(&self, _request: ChatRequest) -> Result<EventStream, ProviderError> {
            let events = self.scripts.lock().unwrap().pop_front().unwrap_or_default();
            Ok(Box::pin(futures::stream::iter(events.into_iter().map(Ok))))
        }
    }

    struct EchoExecutor;

    #[async_trait::async_trait]
    impl ToolExecutor for EchoExecutor {
        async fn execute(
            &self,
            name: &str,
            _arguments: &serde_json::Value,
            _call_id: &str,
        ) -> ToolOutcome {
            ToolOutcome::text(format!("ran {name}"))
        }
    }

    fn agent(scripts: Vec<Vec<ProviderEvent>>) -> Agent {
        Agent::new(
            model(),
            Arc::new(ScriptedProvider {
                scripts: Mutex::new(scripts.into()),
            }),
            Arc::new(EchoExecutor),
        )
    }

    #[tokio::test]
    async fn runs_a_tool_then_finishes() {
        let mut agent = agent(vec![
            vec![
                ProviderEvent::TextDelta("checking".into()),
                ProviderEvent::ToolCallDelta {
                    index: 0,
                    id: Some("call_1".into()),
                    name: Some("read".into()),
                    arguments: "{}".into(),
                },
                ProviderEvent::Done(lupo_core::StopReason::ToolUse),
            ],
            vec![
                ProviderEvent::TextDelta("all done".into()),
                ProviderEvent::Done(lupo_core::StopReason::Stop),
            ],
        ]);

        let mut events = Vec::new();
        agent
            .run(user("hi"), &mut |event| events.push(event))
            .await
            .unwrap();

        assert_eq!(
            events
                .iter()
                .filter(|e| **e == AgentEvent::TurnStart)
                .count(),
            2
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, AgentEvent::ToolCallStarted { name, .. } if name == "read"))
        );
        assert_eq!(events.last(), Some(&AgentEvent::Done));

        // user, assistant(tool call), tool result, assistant(text)
        assert_eq!(agent.messages().len(), 4);
        assert!(matches!(agent.messages()[2], Message::ToolResult(_)));
        assert_eq!(agent.messages()[3].content()[0].as_text(), Some("all done"));
    }

    #[tokio::test]
    async fn delivers_steering_between_turns() {
        let mut agent = agent(vec![
            vec![ProviderEvent::Done(lupo_core::StopReason::Stop)],
            vec![ProviderEvent::Done(lupo_core::StopReason::Stop)],
        ]);
        agent.steer(user("steer me"));

        let mut events = Vec::new();
        agent
            .run(user("hi"), &mut |event| events.push(event))
            .await
            .unwrap();

        // Steering forces a second turn.
        assert_eq!(
            events
                .iter()
                .filter(|e| **e == AgentEvent::TurnStart)
                .count(),
            2
        );
    }

    #[tokio::test]
    async fn aborts_when_cancelled() {
        let mut agent = agent(vec![vec![ProviderEvent::Done(lupo_core::StopReason::Stop)]]);
        agent.cancel_token().cancel();

        let mut events = Vec::new();
        agent
            .run(user("hi"), &mut |event| events.push(event))
            .await
            .unwrap();

        assert!(events.contains(&AgentEvent::Aborted));
        assert_eq!(events.last(), Some(&AgentEvent::Done));
        // Only the user message was recorded; no assistant turn was completed.
        assert_eq!(agent.messages().len(), 1);
    }
}
