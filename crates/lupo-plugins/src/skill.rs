//! Skills: `SKILL.md` instructions loaded on demand.
//!
//! A skill is a directory containing `SKILL.md`, following the Agent Skills
//! specification. The `description` decides when the model should load it; the
//! full instructions live in the file body and are read only when needed.

use std::path::{Path, PathBuf};

use crate::frontmatter::{Frontmatter, FrontmatterError};
use crate::manifest::valid_name;

/// The skill definition file name.
pub const SKILL_FILE: &str = "SKILL.md";

/// A discovered skill.
#[derive(Debug, Clone, PartialEq)]
pub struct Skill {
    /// Command and display name.
    pub name: String,
    /// Routing description shown to the model.
    pub description: String,
    /// The skill directory (for resolving relative paths).
    pub dir: PathBuf,
    /// The `SKILL.md` path.
    pub path: PathBuf,
    /// License name or bundled license file.
    pub license: Option<String>,
    /// Environment requirements.
    pub compatibility: Option<String>,
    /// When true, the skill is hidden from automatic model selection.
    pub disable_model_invocation: bool,
    /// Named arguments declared in frontmatter, in positional order.
    pub arguments: Vec<String>,
}

/// Load one `SKILL.md` file.
pub fn load_skill_file(path: &Path) -> Result<Skill, SkillError> {
    let contents = std::fs::read_to_string(path)?;
    let frontmatter = Frontmatter::parse(&contents)?;

    let dir = path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    let name = frontmatter
        .get("name")
        .map(str::to_string)
        .or_else(|| dir.file_name().and_then(|n| n.to_str()).map(str::to_string))
        .ok_or(SkillError::MissingName)?;
    if !valid_name(&name) {
        return Err(SkillError::InvalidName(name));
    }
    let description = frontmatter
        .get("description")
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| SkillError::MissingDescription(name.clone()))?
        .to_string();

    Ok(Skill {
        name,
        description,
        dir,
        path: path.to_path_buf(),
        license: frontmatter.get("license").map(str::to_string),
        compatibility: frontmatter.get("compatibility").map(str::to_string),
        disable_model_invocation: frontmatter.flag("disable-model-invocation"),
        arguments: frontmatter.list("arguments"),
    })
}

/// Recursively find and load every `SKILL.md` under `root`.
///
/// Invalid skills are skipped with a warning.
pub fn load_skills(root: &Path) -> Vec<Skill> {
    let mut skills = Vec::new();
    for path in find_files(root, SKILL_FILE) {
        match load_skill_file(&path) {
            Ok(skill) => skills.push(skill),
            Err(err) => {
                tracing::warn!(path = %path.display(), error = %err, "skipping invalid skill");
            }
        }
    }
    skills
}

/// Collect files named `file_name` under `root`, sorted for stable ordering.
fn find_files(root: &Path, file_name: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.file_name().and_then(|name| name.to_str()) == Some(file_name) {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

/// Errors loading a skill.
#[derive(Debug, thiserror::Error)]
pub enum SkillError {
    /// The file could not be read.
    #[error("failed to read skill: {0}")]
    Io(#[from] std::io::Error),
    /// The frontmatter could not be parsed.
    #[error("invalid skill frontmatter: {0}")]
    Frontmatter(#[from] FrontmatterError),
    /// No `name` and no usable directory name.
    #[error("skill has no name")]
    MissingName,
    /// The name does not follow the naming rules.
    #[error("skill name `{0}` is invalid")]
    InvalidName(String),
    /// The `description` is missing or empty.
    #[error("skill `{0}` has no description")]
    MissingDescription(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_skill(root: &Path, dir: &str, contents: &str) {
        let path = root.join(dir);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join(SKILL_FILE), contents).unwrap();
    }

    #[test]
    fn loads_a_skill() {
        let dir = tempfile::tempdir().unwrap();
        write_skill(
            dir.path(),
            "pdf-tools",
            "---\nname: pdf-tools\ndescription: Extract PDF text.\nlicense: MIT\n---\nInstructions.",
        );
        let skills = load_skills(dir.path());
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].name, "pdf-tools");
        assert_eq!(skills[0].description, "Extract PDF text.");
        assert_eq!(skills[0].license.as_deref(), Some("MIT"));
    }

    #[test]
    fn parses_declared_arguments() {
        let dir = tempfile::tempdir().unwrap();
        write_skill(
            dir.path(),
            "fix",
            "---\nname: fix\ndescription: Fix\narguments: issue branch\n---\nFix $issue.",
        );
        assert_eq!(load_skills(dir.path())[0].arguments, ["issue", "branch"]);
    }

    #[test]
    fn name_falls_back_to_directory() {
        let dir = tempfile::tempdir().unwrap();
        write_skill(
            dir.path(),
            "my-skill",
            "---\ndescription: Does a thing.\n---\nBody",
        );
        assert_eq!(load_skills(dir.path())[0].name, "my-skill");
    }

    #[test]
    fn finds_nested_skills() {
        let dir = tempfile::tempdir().unwrap();
        write_skill(
            dir.path(),
            "a/one",
            "---\nname: one\ndescription: One.\n---\n",
        );
        write_skill(
            dir.path(),
            "b/two",
            "---\nname: two\ndescription: Two.\n---\n",
        );
        assert_eq!(load_skills(dir.path()).len(), 2);
    }

    #[test]
    fn skills_without_description_are_skipped() {
        let dir = tempfile::tempdir().unwrap();
        write_skill(dir.path(), "ok", "---\nname: ok\ndescription: Fine.\n---\n");
        write_skill(dir.path(), "bad", "---\nname: bad\n---\n");
        let skills = load_skills(dir.path());
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].name, "ok");
    }
}
