//! `builtin:memory`: load context files into the system prompt.
//!
//! Context files (`AGENTS.md`, with `AGENTS.override.md` taking precedence in a
//! directory) are read from the user directory and from every ancestor of the
//! working directory down to it, outermost first, and appended to the system
//! prompt. `CLAUDE.md` is deliberately not read; that is Claude compatibility,
//! which lives in `builtin:claude-compat`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::bus::{Decision, EventHandler};
use crate::event::Event;
use crate::plugin::{Plugin, PluginApi, PluginResult};

/// Context file names, in precedence order within a directory.
const CONTEXT_FILES: &[&str] = &["AGENTS.override.md", "AGENTS.md", "AGENTS.MD"];

/// The `builtin:memory` plugin.
pub struct MemoryPlugin {
    cwd: PathBuf,
    user_dir: Option<PathBuf>,
}

impl MemoryPlugin {
    /// Load context files for `cwd`, plus an optional user-level directory.
    pub fn new(cwd: impl Into<PathBuf>, user_dir: Option<PathBuf>) -> Self {
        Self {
            cwd: cwd.into(),
            user_dir,
        }
    }
}

#[async_trait::async_trait]
impl Plugin for MemoryPlugin {
    fn name(&self) -> &str {
        "memory"
    }

    async fn init(&self, api: &mut PluginApi) -> PluginResult {
        api.on(Arc::new(MemoryHandler {
            cwd: self.cwd.clone(),
            user_dir: self.user_dir.clone(),
        }));
        Ok(())
    }
}

struct MemoryHandler {
    cwd: PathBuf,
    user_dir: Option<PathBuf>,
}

#[async_trait::async_trait]
impl EventHandler for MemoryHandler {
    fn accepts(&self, event: &Event) -> bool {
        matches!(event, Event::BeforeAgentStart(_))
    }

    async fn handle(&self, event: &mut Event) -> Decision {
        let Event::BeforeAgentStart(start) = event else {
            return Decision::Continue;
        };
        let context = load_context(&self.cwd, self.user_dir.as_deref());
        if context.is_empty() {
            return Decision::Continue;
        }
        let mut system = start.system.take().unwrap_or_default();
        system.push_str("\n\n");
        system.push_str(&context);
        start.system = Some(system);
        Decision::Continue
    }
}

/// Read and render the context files that apply to `cwd`.
fn load_context(cwd: &Path, user_dir: Option<&Path>) -> String {
    let mut sections = Vec::new();
    if let Some(user_dir) = user_dir {
        push_file(&mut sections, user_dir);
    }
    for dir in ancestors_from_root(cwd) {
        push_file(&mut sections, &dir);
    }
    sections.join("\n\n")
}

fn push_file(sections: &mut Vec<String>, dir: &Path) {
    let Some(path) = context_file(dir) else {
        return;
    };
    if let Ok(content) = std::fs::read_to_string(&path)
        && !content.trim().is_empty()
    {
        sections.push(format!(
            "<context-file path=\"{}\">\n{}\n</context-file>",
            path.display(),
            content.trim_end()
        ));
    }
}

/// The context file in a directory, the override winning.
fn context_file(dir: &Path) -> Option<PathBuf> {
    CONTEXT_FILES
        .iter()
        .map(|name| dir.join(name))
        .find(|path| path.is_file())
}

/// Directories from the filesystem root down to `cwd`.
fn ancestors_from_root(cwd: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = cwd.ancestors().map(Path::to_path_buf).collect();
    dirs.reverse();
    dirs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_user_and_ancestor_files_outermost_last() {
        let dir = tempfile::tempdir().unwrap();
        let user = dir.path().join("user");
        let project = dir.path().join("project");
        let nested = project.join("nested");
        std::fs::create_dir_all(&user).unwrap();
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(user.join("AGENTS.md"), "user rules").unwrap();
        std::fs::write(project.join("AGENTS.md"), "project rules").unwrap();
        std::fs::write(nested.join("AGENTS.md"), "nested rules").unwrap();

        let context = load_context(&nested, Some(&user));
        let user_at = context.find("user rules").unwrap();
        let project_at = context.find("project rules").unwrap();
        let nested_at = context.find("nested rules").unwrap();
        assert!(user_at < project_at && project_at < nested_at, "{context}");
    }

    #[test]
    fn override_wins_in_a_directory() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("AGENTS.md"), "base").unwrap();
        std::fs::write(dir.path().join("AGENTS.override.md"), "override").unwrap();
        let context = load_context(dir.path(), None);
        assert!(context.contains("override"));
        assert!(!context.contains("base"));
    }
}
