//! First-party tool plugins for Lupo.
//!
//! Phase 3.1 provides the tool abstraction: the [`Tool`] trait, its
//! [`Exposure`], [`ToolContext`]/[`ToolResult`], and the [`ToolRegistry`].
//! Concrete tools (read, write, edit, glob, grep, ls, bash) follow.

mod registry;
mod tool;

pub use registry::ToolRegistry;
pub use tool::{Exposure, Tool, ToolContext, ToolResult};
