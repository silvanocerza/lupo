//! Core types shared across Lupo.

pub mod content;
pub mod message;
pub mod model;
pub mod paths;
pub mod settings;
pub mod substitution;
pub mod tool;
pub mod usage;

pub use content::{ContentBlock, ImageContent, TextContent, ThinkingContent, ToolCall};
pub use message::{
    AssistantMessage, Message, StopReason, SystemMessage, ToolResultMessage, UserMessage,
};
pub use model::{Model, ThinkingLevel};
pub use paths::{Paths, abbreviate_home};
pub use settings::{
    Compaction, HookConfig, Mcp, McpAuth, McpExposure, McpServer, ModelConfig, PermissionMode,
    Permissions, Plugins, ProviderConfig, Settings, SettingsError, Web, WebProvider, WebSearch,
};
pub use substitution::{split_arguments, substitute};
pub use tool::ToolDefinition;
pub use usage::{Cost, Usage};

/// The version of Lupo this crate was built as part of.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The current time in Unix milliseconds.
pub fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}
