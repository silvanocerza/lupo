//! Interactive approval for tool calls that need it.
//!
//! When a `beforeToolCall` handler returns `Decision::Ask`, the agent resolves
//! it through its [`Approver`]. Without one, the call is blocked.

use async_trait::async_trait;
use serde_json::Value;

/// A tool call awaiting the user's decision.
#[derive(Debug, Clone)]
pub struct ApprovalRequest {
    /// The tool name.
    pub tool: String,
    /// The (possibly mutated) arguments.
    pub arguments: Value,
    /// Why approval is needed.
    pub reason: String,
}

/// The user's answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Approval {
    /// Proceed with the call.
    Allow,
    /// Do not run the call.
    Deny,
}

/// Asks the user whether a tool call may proceed.
#[async_trait]
pub trait Approver: Send + Sync {
    /// Resolve a request.
    async fn approve(&self, request: ApprovalRequest) -> Approval;
}
