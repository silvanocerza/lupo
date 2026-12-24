//! The in-process plugin interface.
//!
//! A [`Plugin`] is initialized once, receiving a [`PluginApi`] on which it
//! registers its contributions: event handlers, model providers, tools, and
//! slash commands today, with resources added as those subsystems land.

use std::sync::Arc;

use lupo_ai::Provider;
use lupo_tools::Tool;

use crate::bus::EventHandler;
use crate::command::Command;

/// The result of a plugin's [`Plugin::init`].
pub type PluginResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

/// Event handlers contributed by a plugin.
pub(crate) type EventHandlers = Vec<Arc<dyn EventHandler>>;

/// Providers contributed by a plugin.
pub(crate) type Providers = Vec<Arc<dyn Provider>>;

/// Tools contributed by a plugin.
pub(crate) type Tools = Vec<Arc<dyn Tool>>;

/// Slash commands contributed by a plugin.
pub(crate) type Commands = Vec<Command>;

/// A plugin loaded in-process.
#[async_trait::async_trait]
pub trait Plugin: Send + Sync {
    /// The plugin's unique, unqualified name (for example `"tools"`).
    fn name(&self) -> &str;

    /// Register contributions and event handlers.
    async fn init(&self, api: &mut PluginApi) -> PluginResult;
}

/// The registration surface handed to a [`Plugin`].
#[derive(Default)]
pub struct PluginApi {
    name: String,
    handlers: EventHandlers,
    providers: Providers,
    tools: Tools,
    commands: Commands,
}

impl PluginApi {
    pub(crate) fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ..Self::default()
        }
    }

    /// The plugin's unqualified name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Subscribe to lifecycle and custom events.
    pub fn on(&mut self, handler: Arc<dyn EventHandler>) {
        self.handlers.push(handler);
    }

    /// Contribute a model provider.
    pub fn register_provider(&mut self, provider: Arc<dyn Provider>) {
        self.providers.push(provider);
    }

    /// Contribute a tool.
    pub fn register_tool(&mut self, tool: Arc<dyn Tool>) {
        self.tools.push(tool);
    }

    /// Contribute a slash command.
    pub fn register_command(&mut self, command: Command) {
        self.commands.push(command);
    }

    pub(crate) fn into_parts(self) -> (EventHandlers, Providers, Tools, Commands) {
        (self.handlers, self.providers, self.tools, self.commands)
    }
}

/// Errors from registering a plugin.
#[derive(Debug, thiserror::Error)]
pub enum PluginError {
    /// The plugin name does not follow the naming rules.
    #[error("invalid plugin name `{0}`")]
    InvalidName(String),
    /// A plugin with the same qualified name is already registered.
    #[error("a plugin named `{0}` is already registered")]
    Duplicate(String),
    /// The plugin's `init` returned an error.
    #[error("plugin `{name}` failed to initialize: {message}")]
    Init { name: String, message: String },
}
