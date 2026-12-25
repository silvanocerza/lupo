//! The plugin registry: holds initialized plugins and their contributions.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use lupo_ai::{Compactor, Provider};
use lupo_tools::ToolRegistry;

use crate::bus::{EventBus, EventHandler};
use crate::command::Command;
use crate::manifest::valid_name;
use crate::plugin::{Plugin, PluginApi, PluginError};

/// One initialized plugin and what it contributed.
struct Entry {
    name: String,
    builtin: bool,
    handlers: Vec<Arc<dyn EventHandler>>,
    providers: Vec<Arc<dyn Provider>>,
    commands: Vec<Command>,
}

impl Entry {
    /// The registry-wide name, `builtin:<name>` for built-ins.
    fn qualified_name(&self) -> String {
        if self.builtin {
            format!("builtin:{}", self.name)
        } else {
            self.name.clone()
        }
    }
}

/// Holds plugins in load order and resolves which contributions are active.
pub struct PluginRegistry {
    entries: Vec<Entry>,
    disabled: BTreeSet<String>,
    /// The session's live tool registry; every plugin registers into it.
    tools: Arc<ToolRegistry>,
    /// Compactors contributed by plugins, if any.
    compactors: Arc<Mutex<Vec<Arc<dyn Compactor>>>>,
}

impl Default for PluginRegistry {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            disabled: BTreeSet::new(),
            tools: Arc::new(ToolRegistry::new()),
            compactors: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

impl PluginRegistry {
    /// An empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Initialize and register a plugin.
    ///
    /// Built-in plugins are named `builtin:<name>`. The plugin name must be
    /// valid and unique among registered plugins.
    pub async fn register(
        &mut self,
        plugin: Arc<dyn Plugin>,
        builtin: bool,
    ) -> Result<(), PluginError> {
        let name = plugin.name().to_string();
        if !valid_name(&name) {
            return Err(PluginError::InvalidName(name));
        }
        let qualified = if builtin {
            format!("builtin:{name}")
        } else {
            name.clone()
        };
        if self
            .entries
            .iter()
            .any(|entry| entry.qualified_name() == qualified)
        {
            return Err(PluginError::Duplicate(qualified));
        }

        let mut api = PluginApi::new(
            &name,
            qualified.clone(),
            self.tools.clone(),
            self.compactors.clone(),
        );
        plugin
            .init(&mut api)
            .await
            .map_err(|err| PluginError::Init {
                name: qualified.clone(),
                message: err.to_string(),
            })?;
        let (handlers, providers, commands) = api.into_parts();
        self.entries.push(Entry {
            name,
            builtin,
            handlers,
            providers,
            commands,
        });
        Ok(())
    }

    /// Disable a plugin by its qualified name. Its tools are hidden but kept.
    pub fn disable(&mut self, name: &str) {
        self.disabled.insert(name.to_string());
        self.tools.set_owner_enabled(name, false);
    }

    /// Re-enable a disabled plugin.
    pub fn enable(&mut self, name: &str) {
        self.disabled.remove(name);
        self.tools.set_owner_enabled(name, true);
    }

    /// Whether a registered plugin exists and is enabled.
    pub fn is_enabled(&self, name: &str) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.qualified_name() == name)
            && !self.disabled.contains(name)
    }

    /// The registered qualified names, in load order.
    pub fn names(&self) -> impl Iterator<Item = String> + '_ {
        self.entries.iter().map(Entry::qualified_name)
    }

    /// Event handlers from enabled plugins, in load order.
    pub fn event_handlers(&self) -> impl Iterator<Item = &Arc<dyn EventHandler>> {
        self.enabled_entries()
            .flat_map(|entry| entry.handlers.iter())
    }

    /// Providers from enabled plugins, in load order.
    pub fn providers(&self) -> impl Iterator<Item = &Arc<dyn Provider>> {
        self.enabled_entries()
            .flat_map(|entry| entry.providers.iter())
    }

    /// The session's live tool registry.
    pub fn tools(&self) -> Arc<ToolRegistry> {
        self.tools.clone()
    }

    /// The contributed context compactor, if any.
    pub fn compactor(&self) -> Option<Arc<dyn Compactor>> {
        self.compactors.lock().ok()?.first().cloned()
    }

    /// Slash commands from enabled plugins, in load order.
    pub fn commands(&self) -> impl Iterator<Item = &Command> {
        self.enabled_entries()
            .flat_map(|entry| entry.commands.iter())
    }

    /// Build an event bus subscribed with every enabled plugin's handlers.
    pub fn build_bus(&self) -> EventBus {
        let mut bus = EventBus::new();
        for handler in self.event_handlers() {
            bus.subscribe(handler.clone());
        }
        bus
    }

    /// Whether no plugins are registered.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The number of registered plugins.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    fn enabled_entries(&self) -> impl Iterator<Item = &Entry> {
        self.entries
            .iter()
            .filter(|entry| !self.disabled.contains(&entry.qualified_name()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::Decision;
    use crate::event::{Event, UserPromptSubmit};
    use crate::plugin::PluginResult;
    use lupo_ai::OpenAiProvider;
    use std::sync::Mutex;

    struct RecordingHandler {
        seen: Arc<Mutex<Vec<String>>>,
    }

    #[async_trait::async_trait]
    impl EventHandler for RecordingHandler {
        async fn handle(&self, event: &mut Event) -> Decision {
            self.seen.lock().unwrap().push(event.name().to_string());
            Decision::Continue
        }
    }

    /// Records every event it sees; optionally fails to initialize.
    struct TestPlugin {
        name: &'static str,
        fail: bool,
        seen: Arc<Mutex<Vec<String>>>,
    }

    #[async_trait::async_trait]
    impl Plugin for TestPlugin {
        fn name(&self) -> &str {
            self.name
        }

        async fn init(&self, api: &mut PluginApi) -> PluginResult {
            if self.fail {
                return Err("boom".into());
            }
            api.on(Arc::new(RecordingHandler {
                seen: self.seen.clone(),
            }));
            api.register_provider(Arc::new(OpenAiProvider::new(
                self.name,
                "https://example.test/v1",
                "sk-x",
            )));
            Ok(())
        }
    }

    fn plugin(name: &'static str) -> (Arc<TestPlugin>, Arc<Mutex<Vec<String>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        (
            Arc::new(TestPlugin {
                name,
                fail: false,
                seen: seen.clone(),
            }),
            seen,
        )
    }

    fn prompt() -> Event {
        Event::UserPromptSubmit(UserPromptSubmit { text: "hi".into() })
    }

    #[tokio::test]
    async fn registers_contributions_and_serves_them() {
        let (test, seen) = plugin("tools");
        let mut registry = PluginRegistry::new();
        registry.register(test, true).await.unwrap();

        assert_eq!(registry.names().collect::<Vec<_>>(), ["builtin:tools"]);
        assert_eq!(registry.providers().count(), 1);

        let bus = registry.build_bus();
        bus.dispatch(&mut prompt()).await;
        assert_eq!(*seen.lock().unwrap(), ["userPromptSubmit"]);
    }

    #[tokio::test]
    async fn disabled_plugins_are_not_exposed() {
        let (test, seen) = plugin("tools");
        let mut registry = PluginRegistry::new();
        registry.register(test, true).await.unwrap();

        registry.disable("builtin:tools");
        assert!(!registry.is_enabled("builtin:tools"));
        assert_eq!(registry.event_handlers().count(), 0);
        assert_eq!(registry.providers().count(), 0);

        registry.build_bus().dispatch(&mut prompt()).await;
        assert!(seen.lock().unwrap().is_empty());

        registry.enable("builtin:tools");
        assert!(registry.is_enabled("builtin:tools"));
    }

    #[tokio::test]
    async fn rejects_duplicate_and_invalid_names() {
        let mut registry = PluginRegistry::new();
        let (first, _) = plugin("tools");
        registry.register(first, true).await.unwrap();

        let (second, _) = plugin("tools");
        assert!(matches!(
            registry.register(second, true).await.unwrap_err(),
            PluginError::Duplicate(_)
        ));

        let (bad, _) = plugin("Bad Name");
        assert!(matches!(
            registry.register(bad, false).await.unwrap_err(),
            PluginError::InvalidName(_)
        ));
    }

    #[tokio::test]
    async fn init_failure_is_wrapped() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let failing = Arc::new(TestPlugin {
            name: "broken",
            fail: true,
            seen,
        });
        let mut registry = PluginRegistry::new();
        let err = registry.register(failing, false).await.unwrap_err();
        assert!(matches!(err, PluginError::Init { .. }));
        assert!(registry.is_empty());
    }
}
