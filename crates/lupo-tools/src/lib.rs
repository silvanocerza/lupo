//! First-party tool plugins for Lupo.
//!
//! Phase 3.1 provides the tool abstraction ([`Tool`], [`ToolRegistry`],
//! [`Exposure`]) and Phase 3.2 argument validation ([`schema`]). Concrete tools
//! (read, write, edit, glob, grep, ls, bash) follow.

mod registry;
pub mod schema;
mod tool;

pub use registry::ToolRegistry;
pub use schema::ValidationError;
pub use tool::{Exposure, Tool, ToolContext, ToolResult};
