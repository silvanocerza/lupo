//! Tool definitions advertised to the model.

use serde::{Deserialize, Serialize};

/// A tool the model may call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDefinition {
    /// Unique tool name.
    pub name: String,
    /// What the tool does, shown to the model.
    pub description: String,
    /// JSON Schema for the tool arguments.
    pub parameters: serde_json::Value,
}

impl ToolDefinition {
    /// Build a definition with a JSON Schema for its parameters.
    pub fn new(
        name: impl Into<String>,
        description: impl Into<String>,
        parameters: serde_json::Value,
    ) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            parameters,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn round_trips() {
        let tool = ToolDefinition::new(
            "read",
            "Read a file",
            json!({ "type": "object", "properties": { "path": { "type": "string" } } }),
        );
        let value = serde_json::to_value(&tool).unwrap();
        assert_eq!(value["name"], "read");
        let back: ToolDefinition = serde_json::from_value(value).unwrap();
        assert_eq!(back, tool);
    }
}
