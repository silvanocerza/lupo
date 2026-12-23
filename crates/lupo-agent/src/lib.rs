//! Agent loop, context assembly, and tool dispatch.
//!
//! The [`Agent`] drives a conversation: it streams a model response, executes
//! tool calls, and repeats until settled. It depends only on the
//! [`Provider`](lupo_ai::Provider) and [`ToolExecutor`] traits.

mod agent;
mod event;
mod executor;
pub mod prompt;

pub use agent::{Agent, AgentError};
pub use event::AgentEvent;
pub use executor::{NoTools, ToolExecutor, ToolOutcome};
