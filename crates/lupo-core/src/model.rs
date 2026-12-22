//! Model identity and thinking levels.

use serde::{Deserialize, Serialize};

/// A selectable model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Model {
    /// Provider name, e.g. `"openai"`.
    pub provider: String,
    /// Model ID sent to the provider, e.g. `"gpt-4o"`.
    pub id: String,
    /// Human-readable name for the UI.
    pub name: String,
    /// Maximum context window in tokens.
    pub context_window: u64,
    /// Maximum output tokens.
    pub max_tokens: u64,
    /// Whether the model supports reasoning/thinking.
    pub reasoning: bool,
}

impl Model {
    /// The `"provider/id"` reference used in settings and session entries.
    pub fn reference(&self) -> String {
        format!("{}/{}", self.provider, self.id)
    }
}

/// Reasoning effort requested for a model call.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThinkingLevel {
    #[default]
    Off,
    Minimal,
    Low,
    Medium,
    High,
    XHigh,
    Max,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_reference_is_provider_slash_id() {
        let model = Model {
            provider: "openai".into(),
            id: "gpt-4o".into(),
            name: "GPT-4o".into(),
            context_window: 128_000,
            max_tokens: 16_384,
            reasoning: false,
        };
        assert_eq!(model.reference(), "openai/gpt-4o");
    }

    #[test]
    fn thinking_level_defaults_off_and_serializes_lowercase() {
        assert_eq!(ThinkingLevel::default(), ThinkingLevel::Off);
        assert_eq!(serde_json::to_value(ThinkingLevel::XHigh).unwrap(), "xhigh");
    }
}
