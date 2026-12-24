//! The tool registry.
//!
//! The registry is the single, live source of tools for a session. A plugin
//! registers its tools through [`crate::Tool`] values and can add or remove them
//! at any time (an MCP server's `notifications/tools/list_changed`), and a
//! plugin's tools can be hidden without being discarded (`disable`/`enable`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, RwLock};

use lupo_core::ToolDefinition;
use serde_json::Value;

use crate::tool::{Exposure, Tool, ToolContext, ToolResult};

/// A registered tool and who contributed it.
struct Entry {
    tool: Arc<dyn Tool>,
    /// The owning plugin's qualified name, if any.
    owner: Option<String>,
}

/// Holds every available tool and executes them by name.
#[derive(Default)]
pub struct ToolRegistry {
    tools: RwLock<BTreeMap<String, Entry>>,
    disabled: RwLock<BTreeSet<String>>,
}

impl ToolRegistry {
    /// An empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a tool with no owner.
    pub fn register(&self, tool: Arc<dyn Tool>) {
        self.insert(None, tool);
    }

    /// Register a tool owned by `owner` (a plugin's qualified name).
    pub fn register_owned(&self, owner: &str, tool: Arc<dyn Tool>) {
        self.insert(Some(owner.to_string()), tool);
    }

    fn insert(&self, owner: Option<String>, tool: Arc<dyn Tool>) {
        self.tools
            .write()
            .expect("tool registry poisoned")
            .insert(tool.definition().name, Entry { tool, owner });
    }

    /// Remove a tool by name. Returns whether it was present.
    pub fn remove(&self, name: &str) -> bool {
        self.tools
            .write()
            .expect("tool registry poisoned")
            .remove(name)
            .is_some()
    }

    /// Remove a tool only if it is owned by `owner`.
    pub fn remove_owned(&self, owner: &str, name: &str) -> bool {
        let mut tools = self.tools.write().expect("tool registry poisoned");
        if tools.get(name).and_then(|entry| entry.owner.as_deref()) == Some(owner) {
            return tools.remove(name).is_some();
        }
        false
    }

    /// Hide or show every tool owned by `owner`.
    pub fn set_owner_enabled(&self, owner: &str, enabled: bool) {
        let mut disabled = self.disabled.write().expect("tool registry poisoned");
        if enabled {
            disabled.remove(owner);
        } else {
            disabled.insert(owner.to_string());
        }
    }

    /// Remove every tool owned by `owner`.
    pub fn remove_owner(&self, owner: &str) {
        self.tools
            .write()
            .expect("tool registry poisoned")
            .retain(|_, entry| entry.owner.as_deref() != Some(owner));
        self.disabled
            .write()
            .expect("tool registry poisoned")
            .remove(owner);
    }

    /// The disabled owners, cloned so a snapshot does not hold both locks.
    fn disabled_owners(&self) -> BTreeSet<String> {
        self.disabled
            .read()
            .expect("tool registry poisoned")
            .clone()
    }

    /// Every visible tool, sorted by name.
    pub fn snapshot(&self) -> Vec<Arc<dyn Tool>> {
        let disabled = self.disabled_owners();
        self.tools
            .read()
            .expect("tool registry poisoned")
            .values()
            .filter(|entry| match &entry.owner {
                Some(owner) => !disabled.contains(owner),
                None => true,
            })
            .map(|entry| entry.tool.clone())
            .collect()
    }

    /// Look up a visible tool by name.
    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        let disabled = self.disabled_owners();
        let tools = self.tools.read().expect("tool registry poisoned");
        let entry = tools.get(name)?;
        if let Some(owner) = &entry.owner
            && disabled.contains(owner)
        {
            return None;
        }
        Some(entry.tool.clone())
    }

    /// The visible tool names, sorted.
    pub fn names(&self) -> Vec<String> {
        let disabled = self.disabled_owners();
        self.tools
            .read()
            .expect("tool registry poisoned")
            .iter()
            .filter(|(_, entry)| match &entry.owner {
                Some(owner) => !disabled.contains(owner),
                None => true,
            })
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// The number of visible tools.
    pub fn len(&self) -> usize {
        self.names().len()
    }

    /// Whether no tools are visible.
    pub fn is_empty(&self) -> bool {
        self.names().is_empty()
    }

    /// Definitions of the tools declared to the model (direct exposure).
    pub fn definitions(&self) -> Vec<ToolDefinition> {
        self.snapshot()
            .into_iter()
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
        let Some(tool) = self.get(name) else {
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
        let registry = ToolRegistry::new();
        registry.register(Arc::new(FakeTool {
            name: "read",
            exposure: Exposure::Direct,
        }));

        assert_eq!(registry.names(), ["read"]);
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
        let registry = ToolRegistry::new();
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
        let registry = ToolRegistry::new();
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

    #[test]
    fn tools_registered_later_are_visible_immediately() {
        let registry = ToolRegistry::new();
        assert!(registry.is_empty());

        registry.register_owned(
            "builtin:mcp",
            Arc::new(FakeTool {
                name: "mcp__files__read",
                exposure: Exposure::Direct,
            }),
        );
        assert_eq!(registry.names(), ["mcp__files__read"]);
    }

    #[tokio::test]
    async fn disabling_an_owner_hides_but_keeps_its_tools() {
        let registry = ToolRegistry::new();
        registry.register_owned(
            "builtin:mcp",
            Arc::new(FakeTool {
                name: "mcp__files__read",
                exposure: Exposure::Direct,
            }),
        );

        registry.set_owner_enabled("builtin:mcp", false);
        assert!(registry.is_empty());
        assert!(registry.get("mcp__files__read").is_none());
        assert!(
            registry
                .execute("mcp__files__read", &json!({}), &context())
                .await
                .is_error
        );

        registry.set_owner_enabled("builtin:mcp", true);
        assert_eq!(registry.names(), ["mcp__files__read"]);
    }

    #[test]
    fn removing_an_owner_removes_its_tools() {
        let registry = ToolRegistry::new();
        registry.register_owned(
            "builtin:mcp",
            Arc::new(FakeTool {
                name: "mcp__files__read",
                exposure: Exposure::Direct,
            }),
        );
        registry.register(Arc::new(FakeTool {
            name: "read",
            exposure: Exposure::Direct,
        }));

        registry.remove_owner("builtin:mcp");
        assert_eq!(registry.names(), ["read"]);
    }
}
