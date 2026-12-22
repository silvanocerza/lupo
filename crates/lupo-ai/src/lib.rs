//! Model providers, streaming, and the model registry.
//!
//! The [`Provider`] trait turns a [`ChatRequest`] into a stream of
//! [`ProviderEvent`]s. [`OpenAiProvider`] is the default OpenAI-compatible
//! implementation.

pub mod openai;
mod provider;

pub use openai::OpenAiProvider;
pub use provider::{
    AssistantAccumulator, ChatRequest, EventStream, Provider, ProviderError, ProviderEvent,
    collect_assistant_message,
};
