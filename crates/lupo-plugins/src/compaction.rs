//! `builtin:compaction`: the default [`Compactor`].
//!
//! When the agent's history passes its threshold it calls this compactor, which
//! asks the model to summarize the older turns and keeps a summary plus the
//! most recent messages.

use std::sync::Arc;

use async_trait::async_trait;
use futures::StreamExt;
use lupo_ai::{ChatRequest, CompactContext, Compacted, CompactionError, Compactor, ProviderEvent};
use lupo_core::{Compaction, Message, ThinkingLevel};

use crate::plugin::{Plugin, PluginApi, PluginResult};

/// The `builtin:compaction` plugin.
pub struct CompactionPlugin {
    config: Compaction,
}

impl CompactionPlugin {
    /// Contribute the default compactor when enabled.
    pub fn new(config: Compaction) -> Self {
        Self { config }
    }
}

#[async_trait]
impl Plugin for CompactionPlugin {
    fn name(&self) -> &str {
        "compaction"
    }

    async fn init(&self, api: &mut PluginApi) -> PluginResult {
        if self.config.enabled() {
            api.register_compactor(Arc::new(SummarizingCompactor));
        }
        Ok(())
    }
}

/// How the summary is requested.
const PROMPT: &str = "Summarize the conversation so far so it can continue without the \
full history. Keep decisions, file paths, commands, and open questions. Reply \
with the summary only.";

/// Summarizes the older messages with the session's own model.
struct SummarizingCompactor;

#[async_trait]
impl Compactor for SummarizingCompactor {
    async fn compact(
        &self,
        history: Vec<Message>,
        context: CompactContext<'_>,
    ) -> Result<Compacted, CompactionError> {
        let keep = context.keep_recent.min(history.len());
        let split = history.len() - keep;
        if split == 0 {
            return Err(CompactionError::Failed("the history is short".into()));
        }
        let older = history[..split].to_vec();
        let kept = history[split..].to_vec();

        let request = ChatRequest {
            model: context.model.clone(),
            system: Some(PROMPT.to_string()),
            messages: older,
            tools: Vec::new(),
            thinking_level: ThinkingLevel::default(),
            max_tokens: Some(2_000),
            temperature: None,
        };
        let mut stream = context
            .provider
            .stream(request)
            .await
            .map_err(|err| CompactionError::Failed(err.to_string()))?;

        let mut summary = String::new();
        while let Some(Ok(event)) = stream.next().await {
            if let ProviderEvent::TextDelta(delta) = event {
                summary.push_str(&delta);
            }
        }
        if summary.trim().is_empty() {
            return Err(CompactionError::Failed(
                "the model returned no summary".into(),
            ));
        }

        Ok(Compacted {
            summary: summary.trim().to_string(),
            kept,
        })
    }
}
