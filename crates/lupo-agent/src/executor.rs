//! Tool execution abstraction used by the agent loop.
//!
//! Concrete tools (read, write, bash, …) land in later phases; the loop only
//! depends on this trait so it can be tested with a fake [`ToolExecutor`]
//! implementation.

use async_trait::async_trait;
use lupo_core::ContentBlock;
use tokio_util::sync::CancellationToken;

/// The result of running a tool.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolOutcome {
    /// Content shown to the model.
    pub content: Vec<ContentBlock>,
    /// Whether the tool failed.
    pub is_error: bool,
}

impl ToolOutcome {
    /// A successful text result.
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            content: vec![ContentBlock::text(text)],
            is_error: false,
        }
    }

    /// A failed text result.
    pub fn error(text: impl Into<String>) -> Self {
        Self {
            content: vec![ContentBlock::text(text)],
            is_error: true,
        }
    }
}

/// Executes tool calls on behalf of the agent.
#[async_trait]
pub trait ToolExecutor: Send + Sync {
    /// Run the named tool with the given JSON arguments. `cancel` is signalled
    /// when the run is aborted.
    async fn execute(
        &self,
        name: &str,
        arguments: &serde_json::Value,
        call_id: &str,
        cancel: CancellationToken,
    ) -> ToolOutcome;
}

/// An executor that fails every call, used when no tools are configured.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoTools;

#[async_trait]
impl ToolExecutor for NoTools {
    async fn execute(
        &self,
        name: &str,
        _arguments: &serde_json::Value,
        _call_id: &str,
        _cancel: CancellationToken,
    ) -> ToolOutcome {
        ToolOutcome::error(format!("no tool executor is configured (called `{name}`)"))
    }
}
