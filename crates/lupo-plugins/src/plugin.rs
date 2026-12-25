//! The in-process plugin interface.
//!
//! A [`Plugin`] is initialized once, receiving a [`PluginApi`] on which it
//! registers its contributions: event handlers, model providers, tools, and
//! slash commands today, with resources added as those subsystems land.

use std::sync::{Arc, Mutex};

use lupo_ai::{Compactor, Provider};
use lupo_tools::{Tool, ToolRegistry};

use crate::bus::EventHandler;
use crate::command::Command;

/// The result of a plugin's [`Plugin::init`].
pub type PluginResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

/// Event handlers contributed by a plugin.
pub(crate) type EventHandlers = Vec<Arc<dyn EventHandler>>;

/// Providers contributed by a plugin.
pub(crate) type Providers = Vec<Arc<dyn Provider>>;

/// Slash commands contributed by a plugin.
pub(crate) type Commands = Vec<Command>;

/// Compactors contributed by a plugin (the last one wins).
pub(crate) type Compactors = Arc<Mutex<Vec<Arc<dyn Compactor>>>>;

/// A plugin loaded in-process.
#[async_trait::async_trait]
pub trait Plugin: Send + Sync {
    /// The plugin's unique, unqualified name (for example `"tools"`).
    fn name(&self) -> &str;

    /// Register contributions and event handlers.
    async fn init(&self, api: &mut PluginApi) -> PluginResult;
}

/// The registration surface handed to a [`Plugin`].
pub struct PluginApi {
    name: String,
    owner: String,
    tools: Arc<ToolRegistry>,
    compactors: Compactors,
    handlers: EventHandlers,
    providers: Providers,
    commands: Commands,
}

impl PluginApi {
    pub(crate) fn new(
        name: impl Into<String>,
        owner: impl Into<String>,
        tools: Arc<ToolRegistry>,
        compactors: Compactors,
    ) -> Self {
        Self {
            name: name.into(),
            owner: owner.into(),
            tools,
            compactors,
            handlers: Vec::new(),
            providers: Vec::new(),
            commands: Vec::new(),
        }
    }

    /// The plugin's unqualified name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The plugin's registry owner (its qualified name).
    pub fn owner(&self) -> &str {
        &self.owner
    }

    /// The session's live tool registry, for tools registered now or later.
    pub fn tools(&self) -> Arc<ToolRegistry> {
        self.tools.clone()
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
    ///
    /// The registry is live, so a plugin may call this at init **or** later —
    /// this is how an MCP server adds tools on `tools/list_changed`.
    pub fn register_tool(&mut self, tool: Arc<dyn Tool>) {
        self.tools.register_owned(&self.owner, tool);
    }

    /// Contribute a slash command.
    pub fn register_command(&mut self, command: Command) {
        self.commands.push(command);
    }

    /// Contribute a context compactor.
    pub fn register_compactor(&mut self, compactor: Arc<dyn Compactor>) {
        if let Ok(mut compactors) = self.compactors.lock() {
            compactors.push(compactor);
        }
    }

    pub(crate) fn into_parts(self) -> (EventHandlers, Providers, Commands) {
        (self.handlers, self.providers, self.commands)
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
