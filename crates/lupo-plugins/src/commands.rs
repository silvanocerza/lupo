//! `builtin:commands`: Markdown prompt templates exposed as slash commands.
//!
//! Commands are collected from the given roots; when two roots define the same
//! name, the later root wins (so the project can override the user). Results are
//! sorted by name.

use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::command::{Command, load_commands};
use crate::plugin::{Plugin, PluginApi, PluginResult};

/// The `builtin:commands` plugin.
pub struct CommandsPlugin {
    roots: Vec<PathBuf>,
}

impl CommandsPlugin {
    /// Load commands from `roots`; later roots override earlier ones by name.
    pub fn new(roots: Vec<PathBuf>) -> Self {
        Self { roots }
    }

    fn load(&self) -> Vec<Command> {
        let mut by_name: BTreeMap<String, Command> = BTreeMap::new();
        for root in &self.roots {
            for command in load_commands(root) {
                by_name.insert(command.name.clone(), command);
            }
        }
        by_name.into_values().collect()
    }
}

#[async_trait::async_trait]
impl Plugin for CommandsPlugin {
    fn name(&self) -> &str {
        "commands"
    }

    async fn init(&self, api: &mut PluginApi) -> PluginResult {
        for command in self.load() {
            api.register_command(command);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn later_roots_override_and_sort() {
        let dir = tempfile::tempdir().unwrap();
        let user = dir.path().join("user");
        let project = dir.path().join("project");
        std::fs::create_dir_all(&user).unwrap();
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(user.join("review.md"), "user review").unwrap();
        std::fs::write(project.join("review.md"), "project review").unwrap();
        std::fs::write(project.join("test.md"), "run the tests").unwrap();

        let mut api = PluginApi::new(
            "commands",
            "builtin:commands",
            std::sync::Arc::new(lupo_tools::ToolRegistry::new()),
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
        );
        CommandsPlugin::new(vec![user, project])
            .init(&mut api)
            .await
            .unwrap();

        let (_, _, commands) = api.into_parts();
        let names: Vec<&str> = commands
            .iter()
            .map(|command| command.name.as_str())
            .collect();
        assert_eq!(names, ["review", "test"]);
        assert_eq!(commands[0].body.trim(), "project review");
    }

    #[tokio::test]
    async fn missing_roots_are_ignored() {
        let mut api = PluginApi::new(
            "commands",
            "builtin:commands",
            std::sync::Arc::new(lupo_tools::ToolRegistry::new()),
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
        );
        CommandsPlugin::new(vec![PathBuf::from("/does/not/exist")])
            .init(&mut api)
            .await
            .unwrap();
        let (_, _, commands) = api.into_parts();
        assert!(commands.is_empty());
    }
}
