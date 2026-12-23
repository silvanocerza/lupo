//! The tool abstraction.
//!
//! A [`Tool`] advertises a JSON-Schema [`ToolDefinition`] to the model and
//! executes calls against it. How a tool reaches the model is controlled by its
//! [`Exposure`].

use std::path::PathBuf;

use async_trait::async_trait;
use lupo_core::{ContentBlock, ToolDefinition};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

/// How a tool is exposed to the model.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Exposure {
    /// Declared to the model and directly callable.
    #[default]
    Direct,
    /// Hidden until a search tool loads it.
    Deferred,
    /// Callable only from codemode scripts.
    Codemode,
    /// Registered but unreachable.
    Hidden,
}

/// The context a tool runs in.
#[derive(Debug, Clone)]
pub struct ToolContext {
    /// The working directory.
    pub cwd: PathBuf,
    /// Signalled when the run is aborted; long-running tools should watch it.
    pub cancel: CancellationToken,
}

impl ToolContext {
    /// A context rooted at `cwd` with a fresh cancellation token.
    pub fn new(cwd: impl Into<PathBuf>) -> Self {
        Self {
            cwd: cwd.into(),
            cancel: CancellationToken::new(),
        }
    }

    /// Use an existing cancellation token.
    pub fn with_cancel(mut self, cancel: CancellationToken) -> Self {
        self.cancel = cancel;
        self
    }
}

/// The result of running a tool.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolResult {
    /// Content shown to the model.
    pub content: Vec<ContentBlock>,
    /// Whether the tool failed.
    pub is_error: bool,
}

impl ToolResult {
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

/// A tool the model can call.
#[async_trait]
pub trait Tool: Send + Sync {
    /// The definition advertised to the model.
    fn definition(&self) -> ToolDefinition;

    /// How the tool reaches the model. Defaults to [`Exposure::Direct`].
    fn exposure(&self) -> Exposure {
        Exposure::Direct
    }

    /// Execute the tool with the model-supplied JSON arguments.
    async fn execute(&self, arguments: &Value, context: &ToolContext) -> ToolResult;
}
