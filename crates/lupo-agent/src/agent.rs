//! The agent turn loop.
//!
//! [`Agent::run`] sends the conversation to the provider, streams the assistant
//! response, executes any tool calls, appends the results, and repeats until the
//! model stops asking for tools. Steering messages are delivered between turns;
//! follow-up messages start another run once the current work settles.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;

use futures::StreamExt;
use lupo_ai::{AssistantAccumulator, ChatRequest, Provider, ProviderError, ProviderEvent};
use lupo_core::{
    AssistantMessage, ContentBlock, Message, Model, ThinkingLevel, ToolCall, ToolDefinition,
    ToolResultMessage, now_millis,
};
use lupo_tools::ToolRegistry;
use tokio_util::sync::CancellationToken;

use lupo_plugins::event::{
    AfterToolCall, BeforeAgentStart, BeforeToolCall, Context, MessageEnd as EventMessageEnd,
    TurnEnd, TurnStart, UserPromptSubmit,
};
use lupo_plugins::{Decision, Event, EventBus};

use crate::approval::{Approval, ApprovalRequest, Approver};
use crate::event::AgentEvent;
use crate::executor::{ToolExecutor, ToolOutcome};
use crate::prompt;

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
    append_system: Option<String>,
    /// The effective system prompt for the current run, as finalized by
    /// `beforeAgentStart` handlers.
    effective_system: Option<String>,
    cwd: PathBuf,
    tools: Vec<ToolDefinition>,
    catalog: Option<Arc<ToolRegistry>>,
    messages: Vec<Message>,
    steering: VecDeque<Message>,
    follow_up: VecDeque<Message>,
    thinking_level: ThinkingLevel,
    max_tokens: Option<u64>,
    temperature: Option<f32>,
    cancel: CancellationToken,
    events: Option<Arc<EventBus>>,
    approver: Option<Arc<dyn Approver>>,
}

impl Agent {
    /// Create an agent for `model` backed by `provider` and `executor`.
    pub fn new(model: Model, provider: Arc<dyn Provider>, executor: Arc<dyn ToolExecutor>) -> Self {
        Self {
            model,
            provider,
            executor,
            system: None,
            append_system: None,
            effective_system: None,
            cwd: std::env::current_dir().unwrap_or_default(),
            tools: Vec::new(),
            catalog: None,
            messages: Vec::new(),
            steering: VecDeque::new(),
            follow_up: VecDeque::new(),
            thinking_level: ThinkingLevel::default(),
            max_tokens: None,
            temperature: None,
            cancel: CancellationToken::new(),
            events: None,
            approver: None,
        }
    }

    /// Replace the base instructions of the system prompt.
    pub fn with_system(mut self, system: impl Into<String>) -> Self {
        self.system = Some(system.into());
        self
    }

    /// Append a block to the system prompt.
    pub fn with_append_system(mut self, append: impl Into<String>) -> Self {
        self.append_system = Some(append.into());
        self
    }

    /// Set the working directory used in the system prompt and tool context.
    pub fn with_cwd(mut self, cwd: impl Into<PathBuf>) -> Self {
        self.cwd = cwd.into();
        self
    }

    /// Seed the conversation history (for example when resuming a session).
    pub fn with_messages(mut self, messages: Vec<Message>) -> Self {
        self.messages = messages;
        self
    }

    /// Set the tools advertised to the model.
    pub fn with_tools(mut self, tools: Vec<ToolDefinition>) -> Self {
        self.tools = tools;
        self
    }

    /// Advertise tools from a live registry, re-read on every turn.
    pub fn with_registry(mut self, registry: Arc<ToolRegistry>) -> Self {
        self.catalog = Some(registry);
        self
    }

    /// The tool definitions to advertise right now.
    fn definitions(&self) -> Vec<ToolDefinition> {
        match &self.catalog {
            Some(registry) => registry.definitions(),
            None => self.tools.clone(),
        }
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

    /// Replace the conversation history (for example after compaction).
    pub fn set_messages(&mut self, messages: Vec<Message>) {
        self.messages = messages;
    }

    /// A token that cancels the active run when cancelled.
    pub fn cancel_token(&self) -> CancellationToken {
        self.cancel.clone()
    }

    /// Replace the cancellation token, arming the next run with a fresh one.
    pub fn set_cancel_token(&mut self, cancel: CancellationToken) {
        self.cancel = cancel;
    }

    /// Queue a message for delivery after the current assistant turn.
    pub fn steer(&mut self, message: Message) {
        self.steering.push_back(message);
    }

    /// Queue a message for delivery after the agent settles.
    pub fn follow_up(&mut self, message: Message) {
        self.follow_up.push_back(message);
    }

    /// Dispatch lifecycle events to an event bus.
    pub fn with_events(mut self, bus: Arc<EventBus>) -> Self {
        self.events = Some(bus);
        self
    }

    /// Resolve `Decision::Ask` through an interactive approver.
    pub fn with_approver(mut self, approver: Arc<dyn Approver>) -> Self {
        self.approver = Some(approver);
        self
    }

    /// Resolve a gate decision, asking the approver on `Ask`.
    async fn resolve_permission(
        &self,
        decision: Decision,
        tool: &str,
        arguments: &serde_json::Value,
    ) -> Option<String> {
        match decision {
            Decision::Continue => None,
            Decision::Block { reason } | Decision::Cancel { reason } => Some(reason),
            Decision::Ask { reason } => match &self.approver {
                Some(approver) => {
                    let request = ApprovalRequest {
                        tool: tool.to_string(),
                        arguments: arguments.clone(),
                        reason: reason.clone(),
                    };
                    match approver.approve(request).await {
                        Approval::Allow => None,
                        Approval::Deny => Some(format!("denied by user: {reason}")),
                    }
                }
                None => Some(format!("requires approval: {reason}")),
            },
        }
    }

    async fn dispatch(&self, event: &mut Event) -> Decision {
        match &self.events {
            Some(bus) => bus.dispatch(event).await,
            None => Decision::Continue,
        }
    }

    /// Run the loop with `input` as the next user message, emitting events.
    pub async fn run(
        &mut self,
        input: Message,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<(), AgentError> {
        if let Message::User(user) = &input {
            let text = user
                .content
                .iter()
                .filter_map(ContentBlock::as_text)
                .collect::<Vec<_>>()
                .join("");
            let mut event = Event::UserPromptSubmit(UserPromptSubmit { text });
            let decision = self.dispatch(&mut event).await;
            if decision.is_stop() {
                on_event(AgentEvent::Error(decision_reason(&decision)));
                on_event(AgentEvent::Done);
                return Ok(());
            }
        }

        self.messages.push(input);

        {
            // Build the prompt, then let handlers append to (or rewrite) it.
            let tools = self.definitions();
            let built = prompt::build(&prompt::PromptContext {
                cwd: &self.cwd,
                tools: &tools,
                custom: self.system.as_deref(),
                append: self.append_system.as_deref(),
            });
            let mut event = Event::BeforeAgentStart(BeforeAgentStart {
                system: Some(built),
                messages: self.messages.clone(),
            });
            self.dispatch(&mut event).await;
            if let Event::BeforeAgentStart(start) = event {
                self.effective_system = start.system;
                self.messages = start.messages;
            }
        }

        let mut turn = 0u32;
        loop {
            on_event(AgentEvent::TurnStart);
            turn += 1;
            let mut turn_start = Event::TurnStart(TurnStart { turn });
            self.dispatch(&mut turn_start).await;

            let mut context = Event::Context(Context {
                messages: self.messages.clone(),
            });
            self.dispatch(&mut context).await;
            let messages = match context {
                Event::Context(context) => context.messages,
                _ => self.messages.clone(),
            };

            let mut accumulator =
                AssistantAccumulator::new(self.provider.name(), self.model.id.clone());
            let mut stream = self.provider.stream(self.request(messages)).await?;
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
            let mut message_end = Event::MessageEnd(EventMessageEnd {
                message: Message::Assistant(assistant.clone()),
            });
            self.dispatch(&mut message_end).await;
            on_event(AgentEvent::MessageEnd(assistant.clone()));
            self.messages.push(Message::Assistant(assistant));

            for call in &tool_calls {
                let mut before = Event::BeforeToolCall(BeforeToolCall {
                    id: call.id.clone(),
                    name: call.name.clone(),
                    arguments: call.arguments.clone(),
                });
                let decision = self.dispatch(&mut before).await;
                let (name, arguments) = match before {
                    Event::BeforeToolCall(call) => (call.name, call.arguments),
                    _ => (call.name.clone(), call.arguments.clone()),
                };
                let blocked = self.resolve_permission(decision, &name, &arguments).await;

                on_event(AgentEvent::ToolCallStarted {
                    id: call.id.clone(),
                    name: name.clone(),
                    arguments: arguments.clone(),
                });
                let outcome = match blocked {
                    Some(reason) => ToolOutcome::error(format!("blocked: {reason}")),
                    None => {
                        let cancel = self.cancel.clone();
                        tokio::select! {
                            biased;
                            () = cancel.cancelled() => ToolOutcome::error("cancelled"),
                            outcome = self
                                .executor
                                .execute(&name, &arguments, &call.id, cancel.clone()) => outcome,
                        }
                    }
                };

                let mut after = Event::AfterToolCall(AfterToolCall {
                    id: call.id.clone(),
                    name: name.clone(),
                    is_error: outcome.is_error,
                    content: outcome.content.clone(),
                });
                self.dispatch(&mut after).await;
                let outcome = match after {
                    Event::AfterToolCall(call) => ToolOutcome {
                        content: call.content,
                        is_error: call.is_error,
                    },
                    _ => outcome,
                };

                on_event(AgentEvent::ToolCallFinished {
                    id: call.id.clone(),
                    name: name.clone(),
                    is_error: outcome.is_error,
                    content: outcome.content.clone(),
                });
                self.messages.push(Message::ToolResult(ToolResultMessage {
                    tool_call_id: call.id.clone(),
                    tool_name: name,
                    content: outcome.content,
                    is_error: outcome.is_error,
                    timestamp: now_millis(),
                }));
            }

            let mut turn_end = Event::TurnEnd(TurnEnd { turn });
            self.dispatch(&mut turn_end).await;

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

    fn request(&self, messages: Vec<Message>) -> ChatRequest {
        let tools = self.definitions();
        let system = self.effective_system.clone().unwrap_or_else(|| {
            prompt::build(&prompt::PromptContext {
                cwd: &self.cwd,
                tools: &tools,
                custom: self.system.as_deref(),
                append: self.append_system.as_deref(),
            })
        });
        ChatRequest {
            model: self.model.clone(),
            system: Some(system),
            messages,
            tools,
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

fn decision_reason(decision: &Decision) -> String {
    match decision {
        Decision::Ask { reason } | Decision::Block { reason } | Decision::Cancel { reason } => {
            reason.clone()
        }
        Decision::Continue => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::ToolOutcome;
    use lupo_ai::EventStream;
    use lupo_plugins::EventHandler;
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
            _cancel: CancellationToken,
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

    #[tokio::test]
    async fn a_fresh_token_rearms_the_agent_after_a_cancel() {
        let mut agent = agent(vec![
            vec![ProviderEvent::Done(lupo_core::StopReason::Stop)],
            vec![ProviderEvent::Done(lupo_core::StopReason::Stop)],
        ]);
        agent.cancel_token().cancel();

        let mut aborted = Vec::new();
        agent
            .run(user("first"), &mut |event| aborted.push(event))
            .await
            .unwrap();
        assert!(aborted.contains(&AgentEvent::Aborted));

        // Arming a fresh token lets the next turn run to completion.
        agent.set_cancel_token(CancellationToken::new());
        let mut second = Vec::new();
        agent
            .run(user("second"), &mut |event| second.push(event))
            .await
            .unwrap();

        assert!(!second.contains(&AgentEvent::Aborted));
        assert_eq!(second.last(), Some(&AgentEvent::Done));
        assert_eq!(agent.messages().len(), 3);
    }

    /// Waits until cancelled, then reports it.
    struct SlowExecutor;
    #[async_trait::async_trait]
    impl ToolExecutor for SlowExecutor {
        async fn execute(
            &self,
            _name: &str,
            _arguments: &serde_json::Value,
            _call_id: &str,
            cancel: CancellationToken,
        ) -> ToolOutcome {
            cancel.cancelled().await;
            ToolOutcome::error("cancelled")
        }
    }

    #[tokio::test]
    async fn cancellation_interrupts_a_running_tool() {
        let mut agent = Agent::new(
            model(),
            Arc::new(ScriptedProvider {
                scripts: Mutex::new(VecDeque::from([vec![
                    ProviderEvent::ToolCallDelta {
                        index: 0,
                        id: Some("c1".into()),
                        name: Some("slow".into()),
                        arguments: "{}".into(),
                    },
                    ProviderEvent::Done(lupo_core::StopReason::ToolUse),
                ]])),
            }),
            Arc::new(SlowExecutor),
        );
        let token = agent.cancel_token();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            token.cancel();
        });

        let mut events = Vec::new();
        agent
            .run(user("hi"), &mut |event| events.push(event))
            .await
            .unwrap();

        assert!(
            events
                .iter()
                .any(|event| matches!(event, AgentEvent::ToolCallFinished { is_error: true, .. })),
            "expected the tool call to be cancelled: {events:?}"
        );
    }

    struct BlockPrompts;

    #[async_trait::async_trait]
    impl EventHandler for BlockPrompts {
        async fn handle(&self, event: &mut Event) -> Decision {
            if matches!(event, Event::UserPromptSubmit(_)) {
                return Decision::Block {
                    reason: "no prompts".into(),
                };
            }
            Decision::Continue
        }
    }

    #[tokio::test]
    async fn blocks_a_prompt_via_events() {
        let mut bus = EventBus::new();
        bus.subscribe(Arc::new(BlockPrompts));
        let mut agent = agent(vec![vec![ProviderEvent::Done(lupo_core::StopReason::Stop)]])
            .with_events(Arc::new(bus));

        let mut events = Vec::new();
        agent
            .run(user("hi"), &mut |event| events.push(event))
            .await
            .unwrap();

        assert!(events.iter().any(|e| matches!(e, AgentEvent::Error(_))));
        assert!(agent.messages().is_empty());
    }

    struct AskGate;

    #[async_trait::async_trait]
    impl EventHandler for AskGate {
        fn accepts(&self, event: &Event) -> bool {
            matches!(event, Event::BeforeToolCall(_))
        }

        async fn handle(&self, _event: &mut Event) -> Decision {
            Decision::Ask {
                reason: "confirm".into(),
            }
        }
    }

    struct FixedApprover(Approval);

    #[async_trait::async_trait]
    impl Approver for FixedApprover {
        async fn approve(&self, _request: ApprovalRequest) -> Approval {
            self.0
        }
    }

    async fn run_with_ask(approver: Option<Approval>) -> Vec<AgentEvent> {
        let mut bus = EventBus::new();
        bus.subscribe(Arc::new(AskGate));
        let mut agent = agent(vec![
            vec![
                ProviderEvent::ToolCallDelta {
                    index: 0,
                    id: Some("c1".into()),
                    name: Some("read".into()),
                    arguments: "{}".into(),
                },
                ProviderEvent::Done(lupo_core::StopReason::ToolUse),
            ],
            vec![ProviderEvent::Done(lupo_core::StopReason::Stop)],
        ])
        .with_events(Arc::new(bus));
        if let Some(approval) = approver {
            agent = agent.with_approver(Arc::new(FixedApprover(approval)));
        }

        let mut events = Vec::new();
        agent
            .run(user("hi"), &mut |event| events.push(event))
            .await
            .unwrap();
        events
    }

    #[tokio::test]
    async fn approval_allows_the_tool() {
        let events = run_with_ask(Some(Approval::Allow)).await;
        assert!(events.iter().any(|event| matches!(
            event,
            AgentEvent::ToolCallFinished {
                is_error: false,
                ..
            }
        )));
    }

    #[tokio::test]
    async fn approval_denies_the_tool() {
        let events = run_with_ask(Some(Approval::Deny)).await;
        assert!(
            events
                .iter()
                .any(|event| matches!(event, AgentEvent::ToolCallFinished { is_error: true, .. }))
        );
    }

    #[tokio::test]
    async fn approval_without_approver_blocks() {
        let events = run_with_ask(None).await;
        assert!(
            events
                .iter()
                .any(|event| matches!(event, AgentEvent::ToolCallFinished { is_error: true, .. }))
        );
    }
}
