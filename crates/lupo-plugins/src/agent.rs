//! Agents: subagent definitions loaded from Markdown.
//!
//! An agent is a `.md` file whose frontmatter names it, describes when to
//! delegate to it, and optionally restricts its tools and model. The body is the
//! subagent's system prompt.

use std::path::{Path, PathBuf};

use crate::frontmatter::{Frontmatter, FrontmatterError};

/// A subagent definition.
#[derive(Debug, Clone, PartialEq)]
pub struct Agent {
    /// Agent name.
    pub name: String,
    /// Description the model uses to decide when to delegate.
    pub description: String,
    /// Tools the subagent may use, if restricted.
    pub tools: Vec<String>,
    /// Model override, if any.
    pub model: Option<String>,
    /// The subagent's system prompt.
    pub body: String,
    /// The source file.
    pub path: PathBuf,
}

/// Load one agent file.
pub fn load_agent_file(path: &Path) -> Result<Agent, AgentError> {
    let contents = std::fs::read_to_string(path)?;
    let frontmatter = Frontmatter::parse(&contents)?;

    let name = frontmatter
        .get("name")
        .map(str::to_string)
        .or_else(|| {
            path.file_stem()
                .and_then(|stem| stem.to_str())
                .map(str::to_string)
        })
        .ok_or(AgentError::MissingName)?;
    let description = frontmatter
        .get("description")
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| AgentError::MissingDescription(name.clone()))?
        .to_string();

    Ok(Agent {
        name,
        description,
        tools: split_list(frontmatter.get("tools")),
        model: frontmatter.get("model").map(str::to_string),
        body: frontmatter.body,
        path: path.to_path_buf(),
    })
}

/// Load every `.md` file directly inside `dir`.
pub fn load_agents(dir: &Path) -> Vec<Agent> {
    let mut agents = Vec::new();
    for path in markdown_files(dir) {
        match load_agent_file(&path) {
            Ok(agent) => agents.push(agent),
            Err(err) => {
                tracing::warn!(path = %path.display(), error = %err, "skipping invalid agent");
            }
        }
    }
    agents
}

fn markdown_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("md"))
        .collect();
    files.sort();
    files
}

/// Split a comma- or space-separated list into trimmed, non-empty items.
fn split_list(value: Option<&str>) -> Vec<String> {
    value
        .unwrap_or_default()
        .split([',', ' '])
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_string)
        .collect()
}

/// Errors loading an agent.
#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    /// The file could not be read.
    #[error("failed to read agent: {0}")]
    Io(#[from] std::io::Error),
    /// The frontmatter could not be parsed.
    #[error("invalid agent frontmatter: {0}")]
    Frontmatter(#[from] FrontmatterError),
    /// The file has no usable name.
    #[error("agent file has no name")]
    MissingName,
    /// The `description` is missing or empty.
    #[error("agent `{0}` has no description")]
    MissingDescription(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_agent_with_tools_and_model() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("reviewer.md"),
            "---\nname: reviewer\ndescription: Reviews code.\ntools: Read, Grep\nmodel: haiku\n---\nYou review code.",
        )
        .unwrap();

        let agents = load_agents(dir.path());
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0].name, "reviewer");
        assert_eq!(agents[0].tools, ["Read", "Grep"]);
        assert_eq!(agents[0].model.as_deref(), Some("haiku"));
    }

    #[test]
    fn agents_without_description_are_skipped() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("bad.md"), "---\nname: bad\n---\nBody").unwrap();
        assert!(load_agents(dir.path()).is_empty());
    }
}
