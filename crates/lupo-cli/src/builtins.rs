//! Built-in plugins and the tool-executor adapter for the CLI.

use std::path::PathBuf;
use std::sync::Arc;

use lupo_agent::{Approval, ApprovalRequest, Approver, ToolExecutor, ToolOutcome};
use lupo_plugins::{Plugin, PluginApi, PluginResult};
use lupo_tools::{ToolContext, ToolRegistry};
use tokio::sync::{mpsc, oneshot};

/// Forwards approval requests to the TUI and awaits the answer.
pub struct ChannelApprover {
    requests: mpsc::UnboundedSender<(ApprovalRequest, oneshot::Sender<Approval>)>,
}

impl ChannelApprover {
    /// Build an approver that sends requests on `requests`.
    pub fn new(
        requests: mpsc::UnboundedSender<(ApprovalRequest, oneshot::Sender<Approval>)>,
    ) -> Self {
        Self { requests }
    }
}

#[async_trait::async_trait]
impl Approver for ChannelApprover {
    async fn approve(&self, request: ApprovalRequest) -> Approval {
        let (respond, answer) = oneshot::channel();
        if self.requests.send((request, respond)).is_err() {
            // No UI to answer: fail closed.
            return Approval::Deny;
        }
        answer.await.unwrap_or(Approval::Deny)
    }
}

/// `builtin:tools` registers the first-party filesystem and shell tools.
pub struct ToolsPlugin;

#[async_trait::async_trait]
impl Plugin for ToolsPlugin {
    fn name(&self) -> &str {
        "tools"
    }

    async fn init(&self, api: &mut PluginApi) -> PluginResult {
        for tool in lupo_tools::tools::builtin_tools() {
            api.register_tool(tool);
        }
        Ok(())
    }
}

/// Executes agent tool calls through a [`ToolRegistry`].
pub struct RegistryExecutor {
    /// The registered tools.
    pub registry: Arc<ToolRegistry>,
    /// The working directory tools resolve relative paths against.
    pub cwd: PathBuf,
}

#[async_trait::async_trait]
impl ToolExecutor for RegistryExecutor {
    async fn execute(
        &self,
        name: &str,
        arguments: &serde_json::Value,
        _call_id: &str,
        cancel: tokio_util::sync::CancellationToken,
    ) -> ToolOutcome {
        let context = ToolContext::new(&self.cwd).with_cancel(cancel);
        let result = self.registry.execute(name, arguments, &context).await;
        ToolOutcome {
            content: result.content,
            is_error: result.is_error,
        }
    }
}
