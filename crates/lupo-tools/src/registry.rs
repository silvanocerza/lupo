//! The tool registry.

use std::collections::BTreeMap;
use std::sync::Arc;

use lupo_core::ToolDefinition;
use serde_json::Value;

use crate::tool::{Exposure, Tool, ToolContext, ToolResult};

/// Holds the available tools and executes them by name.
#[derive(Default)]
pub struct ToolRegistry {
    tools: BTreeMap<String, Arc<dyn Tool>>,
}

impl ToolRegistry {
    /// An empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a tool under its definition name, replacing any existing tool
    /// with the same name.
    pub fn register(&mut self, tool: Arc<dyn Tool>) {
        self.tools.insert(tool.definition().name, tool);
    }

    /// Look up a tool by name.
    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.tools.get(name).cloned()
    }

    /// The registered tool names, sorted.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.tools.keys().map(String::as_str)
    }

    /// The number of registered tools.
    pub fn len(&self) -> usize {
        self.tools.len()
    }

    /// Whether no tools are registered.
    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }

    /// Definitions of the tools declared to the model (direct exposure).
    pub fn definitions(&self) -> Vec<ToolDefinition> {
        self.tools
            .values()
            .filter(|tool| tool.exposure() == Exposure::Direct)
            .map(|tool| tool.definition())
            .collect()
    }

    /// Execute a tool by name. Unknown tools produce an error result, and
    /// arguments that fail the tool's schema are rejected before execution.
    pub async fn execute(
        &self,
        name: &str,
        arguments: &Value,
        context: &ToolContext,
    ) -> ToolResult {
        let Some(tool) = self.tools.get(name) else {
            return ToolResult::error(format!("unknown tool `{name}`"));
        };
        if let Err(err) = crate::schema::validate(&tool.definition().parameters, arguments) {
            return ToolResult::error(err.to_string());
        }
        tool.execute(arguments, context).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct FakeTool {
        name: &'static str,
        exposure: Exposure,
    }

    #[async_trait::async_trait]
    impl Tool for FakeTool {
        fn definition(&self) -> ToolDefinition {
            ToolDefinition::new(self.name, "a fake", json!({ "type": "object" }))
        }

        fn exposure(&self) -> Exposure {
            self.exposure
        }

        async fn execute(&self, _arguments: &Value, _context: &ToolContext) -> ToolResult {
            ToolResult::text(format!("ran {}", self.name))
        }
    }

    fn context() -> ToolContext {
        ToolContext::new(".")
    }

    #[tokio::test]
    async fn registers_and_executes() {
        let mut registry = ToolRegistry::new();
        registry.register(Arc::new(FakeTool {
            name: "read",
            exposure: Exposure::Direct,
        }));

        assert_eq!(registry.names().collect::<Vec<_>>(), ["read"]);
        let result = registry.execute("read", &json!({}), &context()).await;
        assert_eq!(result, ToolResult::text("ran read"));
    }

    struct StrictTool;

    #[async_trait::async_trait]
    impl Tool for StrictTool {
        fn definition(&self) -> ToolDefinition {
            ToolDefinition::new(
                "strict",
                "requires a path",
                json!({
                    "type": "object",
                    "required": ["path"],
                    "properties": { "path": { "type": "string" } }
                }),
            )
        }

        async fn execute(&self, _arguments: &Value, _context: &ToolContext) -> ToolResult {
            ToolResult::text("ran")
        }
    }

    #[tokio::test]
    async fn rejects_arguments_that_fail_the_schema() {
        let mut registry = ToolRegistry::new();
        registry.register(Arc::new(StrictTool));

        let result = registry.execute("strict", &json!({}), &context()).await;
        assert!(result.is_error);
        assert_eq!(result.content[0].as_text(), Some("path: missing"));

        let ok = registry
            .execute("strict", &json!({ "path": "a" }), &context())
            .await;
        assert_eq!(ok, ToolResult::text("ran"));
    }

    #[tokio::test]
    async fn unknown_tool_is_an_error() {
        let registry = ToolRegistry::new();
        let result = registry.execute("nope", &json!({}), &context()).await;
        assert!(result.is_error);
    }

    #[test]
    fn definitions_only_include_direct_tools() {
        let mut registry = ToolRegistry::new();
        registry.register(Arc::new(FakeTool {
            name: "direct",
            exposure: Exposure::Direct,
        }));
        registry.register(Arc::new(FakeTool {
            name: "hidden",
            exposure: Exposure::Hidden,
        }));
        registry.register(Arc::new(FakeTool {
            name: "deferred",
            exposure: Exposure::Deferred,
        }));

        let names: Vec<_> = registry
            .definitions()
            .into_iter()
            .map(|definition| definition.name)
            .collect();
        assert_eq!(names, ["direct"]);
    }
}
