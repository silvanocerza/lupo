//! First-party tool plugins for Lupo.
//!
//! Phase 3.1 provides the tool abstraction ([`Tool`], [`ToolRegistry`],
//! [`Exposure`]) and Phase 3.2 argument validation ([`schema`]). Phase 3.3 adds
//! the filesystem tools in [`tools`] (read, write, edit, ls); grep/glob/find and
//! bash follow.

mod registry;
pub mod schema;
mod tool;
pub mod tools;

pub use registry::ToolRegistry;
pub use schema::ValidationError;
pub use tool::{Exposure, Tool, ToolContext, ToolResult};
