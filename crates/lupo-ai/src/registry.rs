//! A registry of the providers available in a session, keyed by name.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::provider::Provider;

/// Providers available to the agent and the UI.
#[derive(Default)]
pub struct ProviderRegistry {
    providers: BTreeMap<String, Arc<dyn Provider>>,
}

impl ProviderRegistry {
    /// An empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a provider under its [`Provider::name`], replacing any existing
    /// provider with the same name.
    pub fn register(&mut self, provider: Arc<dyn Provider>) {
        self.providers.insert(provider.name().to_string(), provider);
    }

    /// Look up a provider by name.
    pub fn get(&self, name: &str) -> Option<Arc<dyn Provider>> {
        self.providers.get(name).cloned()
    }

    /// The registered provider names, in sorted order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.providers.keys().map(String::as_str)
    }

    /// Whether any provider is registered.
    pub fn is_empty(&self) -> bool {
        self.providers.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openai::OpenAiProvider;

    #[test]
    fn registers_and_looks_up_by_name() {
        let mut registry = ProviderRegistry::new();
        assert!(registry.is_empty());

        registry.register(Arc::new(OpenAiProvider::new(
            "openai",
            "https://api.openai.com/v1",
            "sk-x",
        )));

        assert!(!registry.is_empty());
        assert!(registry.get("openai").is_some());
        assert!(registry.get("missing").is_none());
        assert_eq!(registry.names().collect::<Vec<_>>(), ["openai"]);
    }
}
