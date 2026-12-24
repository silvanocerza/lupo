//! Commands: Markdown prompt templates exposed as slash commands.
//!
//! A command is a `.md` file; its filename (without extension) is the command
//! name and its body is the prompt text.

use std::path::{Path, PathBuf};

use crate::frontmatter::{Frontmatter, FrontmatterError};

/// A prompt-template command.
#[derive(Debug, Clone, PartialEq)]
pub struct Command {
    /// Command name (the file stem).
    pub name: String,
    /// Description shown in command completion.
    pub description: String,
    /// Argument hint such as `[focus]`.
    pub argument_hint: Option<String>,
    /// Named arguments declared in frontmatter, in positional order.
    pub arguments: Vec<String>,
    /// The prompt body.
    pub body: String,
    /// The source file.
    pub path: PathBuf,
}

/// Load one command file.
pub fn load_command_file(path: &Path) -> Result<Command, CommandError> {
    let contents = std::fs::read_to_string(path)?;
    let frontmatter = Frontmatter::parse(&contents)?;

    let name = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .ok_or(CommandError::MissingName)?
        .to_string();
    let description = frontmatter
        .get("description")
        .map(str::to_string)
        .or_else(|| first_non_empty_line(&frontmatter.body))
        .unwrap_or_default();

    Ok(Command {
        name,
        description,
        argument_hint: frontmatter.get("argument-hint").map(str::to_string),
        arguments: frontmatter.list("arguments"),
        body: frontmatter.body,
        path: path.to_path_buf(),
    })
}

/// Load every `.md` file directly inside `dir`.
pub fn load_commands(dir: &Path) -> Vec<Command> {
    let mut commands = Vec::new();
    for path in markdown_files(dir) {
        match load_command_file(&path) {
            Ok(command) => commands.push(command),
            Err(err) => {
                tracing::warn!(path = %path.display(), error = %err, "skipping invalid command");
            }
        }
    }
    commands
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

fn first_non_empty_line(body: &str) -> Option<String> {
    body.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_string)
}

/// Errors loading a command.
#[derive(Debug, thiserror::Error)]
pub enum CommandError {
    /// The file could not be read.
    #[error("failed to read command: {0}")]
    Io(#[from] std::io::Error),
    /// The frontmatter could not be parsed.
    #[error("invalid command frontmatter: {0}")]
    Frontmatter(#[from] FrontmatterError),
    /// The file has no usable name.
    #[error("command file has no name")]
    MissingName,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_commands_with_metadata() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("review.md"),
            "---\ndescription: Review staged changes\nargument-hint: \"[focus]\"\n---\nReview ${1:-everything}.",
        )
        .unwrap();
        std::fs::write(dir.path().join("notes.txt"), "ignored").unwrap();

        let commands = load_commands(dir.path());
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0].name, "review");
        assert_eq!(commands[0].description, "Review staged changes");
        assert_eq!(commands[0].argument_hint.as_deref(), Some("[focus]"));
        assert!(commands[0].body.contains("Review"));
    }

    #[test]
    fn description_falls_back_to_first_line() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("hello.md"), "\nHello there\nmore").unwrap();
        assert_eq!(load_commands(dir.path())[0].description, "Hello there");
    }

    #[test]
    fn parses_declared_arguments() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("fix.md"),
            "---\ndescription: Fix\narguments: [issue, branch]\n---\nFix $issue on $branch.",
        )
        .unwrap();
        assert_eq!(load_commands(dir.path())[0].arguments, ["issue", "branch"]);
    }
}
