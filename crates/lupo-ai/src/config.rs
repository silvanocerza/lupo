//! Build providers from settings.
//!
//! Every configured provider is currently built as an OpenAI-compatible
//! [`OpenAiProvider`]. Richer provider types will come from plugins.

use std::sync::Arc;

use lupo_core::{ProviderConfig, Settings};

use crate::credentials::resolve_api_key;
use crate::openai::OpenAiProvider;
use crate::provider::ProviderError;
use crate::registry::ProviderRegistry;

/// Default endpoint used when a provider does not set `base_url`.
pub const DEFAULT_BASE_URL: &str = "https://api.openai.com/v1";

/// Build an OpenAI-compatible provider from its configuration.
pub fn openai_from_config(
    name: &str,
    config: &ProviderConfig,
) -> Result<OpenAiProvider, ProviderError> {
    let base_url = config
        .base_url
        .clone()
        .unwrap_or_else(|| DEFAULT_BASE_URL.to_string());

    let raw_key = config
        .api_key
        .as_deref()
        .ok_or_else(|| ProviderError::Config(format!("provider `{name}` has no api_key")))?;
    let api_key = resolve_api_key(raw_key)
        .map_err(|err| ProviderError::Config(format!("provider `{name}`: {err}")))?;

    Ok(OpenAiProvider::new(name, base_url, api_key))
}

/// Build a registry from every provider in `settings`.
pub fn registry_from_settings(settings: &Settings) -> Result<ProviderRegistry, ProviderError> {
    let mut registry = ProviderRegistry::new();
    for (name, config) in &settings.providers {
        registry.register(Arc::new(openai_from_config(name, config)?));
    }
    Ok(registry)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::Provider;
    use std::collections::BTreeMap;

    fn settings_with(config: ProviderConfig) -> Settings {
        Settings {
            providers: BTreeMap::from([("local".to_string(), config)]),
            ..Settings::default()
        }
    }

    #[test]
    fn builds_provider_with_default_base_url() {
        let config = ProviderConfig {
            base_url: None,
            api_key: Some("sk-literal".into()),
            models: vec![],
        };
        let provider = openai_from_config("local", &config).unwrap();
        assert_eq!(provider.name(), "local");
    }

    #[test]
    fn resolves_api_key_from_environment() {
        let config = ProviderConfig {
            base_url: Some("http://localhost:11434/v1".into()),
            api_key: Some("$HOME".into()),
            models: vec![],
        };
        let registry = registry_from_settings(&settings_with(config)).unwrap();
        assert_eq!(registry.names().collect::<Vec<_>>(), ["local"]);
    }

    #[test]
    fn missing_api_key_is_an_error() {
        let config = ProviderConfig::default();
        let err = openai_from_config("local", &config).unwrap_err();
        assert!(matches!(err, ProviderError::Config(_)));
    }
}
