//! Model providers, streaming, and the model registry.
//!
//! The [`Provider`] trait turns a [`ChatRequest`] into a stream of
//! [`ProviderEvent`]s. [`OpenAiProvider`] is the default OpenAI-compatible
//! implementation, and [`ProviderRegistry`] holds the providers available to a
//! session.

pub mod compaction;
mod config;
mod credentials;
pub mod openai;
mod provider;
mod registry;

pub use compaction::{CompactContext, Compacted, CompactionError, Compactor};
pub use config::{DEFAULT_BASE_URL, openai_from_config, registry_from_settings};
pub use credentials::{CredentialError, resolve_api_key};
pub use openai::OpenAiProvider;
pub use provider::{
    AssistantAccumulator, ChatRequest, EventStream, Provider, ProviderError, ProviderEvent,
    collect_assistant_message,
};
pub use registry::ProviderRegistry;
