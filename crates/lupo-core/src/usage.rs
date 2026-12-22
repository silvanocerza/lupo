//! Token usage and cost accounting.

use serde::{Deserialize, Serialize};

/// Token usage for a model call.
///
/// When [`reasoning`](Self::reasoning) is present it is already included in
/// [`output`](Self::output); do not add it again.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    /// The subset of `cache_write` written with one-hour retention.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_write_1h: Option<u64>,
    pub reasoning: Option<u64>,
    pub total_tokens: u64,
    pub cost: Cost,
}

/// Monetary cost of a model call, in US dollars.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Cost {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    pub total: f64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_to_zero() {
        let usage = Usage::default();
        assert_eq!(usage.total_tokens, 0);
        assert_eq!(usage.cost.total, 0.0);
    }

    #[test]
    fn omits_absent_optionals() {
        let value = serde_json::to_value(Usage::default()).unwrap();
        assert!(value.get("cacheWrite1h").is_none());
        assert_eq!(value["input"], 0);
    }
}
