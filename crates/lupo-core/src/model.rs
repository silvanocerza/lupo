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

impl ThinkingLevel {
    /// Parse a level as written in `settings.toml`. Accepts case-insensitively
    /// and treats the empty string as `Off`.
    pub fn parse(value: &str) -> Option<Self> {
        let value = value.trim().to_ascii_lowercase();
        if value.is_empty() {
            return Some(Self::Off);
        }
        Some(match value.as_str() {
            "off" | "none" => Self::Off,
            "minimal" => Self::Minimal,
            "low" => Self::Low,
            "medium" => Self::Medium,
            "high" => Self::High,
            "xhigh" | "x-high" => Self::XHigh,
            "max" => Self::Max,
            _ => return None,
        })
    }

    /// The name as written in `settings.toml`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::XHigh => "xhigh",
            Self::Max => "max",
        }
    }

    /// Whether reasoning is requested at all.
    pub fn is_on(self) -> bool {
        self != Self::Off
    }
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
    fn parses_thinking_levels_as_written_in_settings() {
        assert_eq!(ThinkingLevel::parse("high"), Some(ThinkingLevel::High));
        assert_eq!(ThinkingLevel::parse("High"), Some(ThinkingLevel::High));
        assert_eq!(ThinkingLevel::parse("xhigh"), Some(ThinkingLevel::XHigh));
        assert_eq!(ThinkingLevel::parse(""), Some(ThinkingLevel::Off));
        assert_eq!(ThinkingLevel::parse("nonsense"), None);
    }

    #[test]
    fn thinking_level_names_round_trip() {
        for level in [
            ThinkingLevel::Off,
            ThinkingLevel::Minimal,
            ThinkingLevel::Low,
            ThinkingLevel::Medium,
            ThinkingLevel::High,
            ThinkingLevel::XHigh,
            ThinkingLevel::Max,
        ] {
            assert_eq!(ThinkingLevel::parse(level.name()), Some(level));
        }
        assert!(!ThinkingLevel::Off.is_on());
        assert!(ThinkingLevel::High.is_on());
    }

    #[test]
    fn thinking_level_defaults_off_and_serializes_lowercase() {
        assert_eq!(ThinkingLevel::default(), ThinkingLevel::Off);
        assert_eq!(serde_json::to_value(ThinkingLevel::XHigh).unwrap(), "xhigh");
    }
}
