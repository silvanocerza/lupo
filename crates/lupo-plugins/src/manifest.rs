//! The plugin manifest, `lupo-plugin.toml`.
//!
//! A manifest names a plugin and declares what it contributes: declarative
//! resources (skills, commands, agents, themes), MCP and provider configuration,
//! and an optional executable entry point — either a compiled-in plugin
//! (`native`) or an out-of-process one launched by `command`.
//!
//! Parsing is strict: unknown fields are rejected so typos surface early.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use lupo_core::ProviderConfig;
use serde::{Deserialize, Serialize};

/// The manifest file name.
pub const MANIFEST_FILE: &str = "lupo-plugin.toml";

/// A parsed and validated plugin manifest.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Manifest {
    /// Plugin identifier: lowercase letters, digits, and hyphens.
    pub name: String,
    /// Version string (not interpreted).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Short description.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Author name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// SPDX license identifier.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    /// Discovery tags.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub keywords: Vec<String>,
    /// Identifier of a compiled-in plugin, e.g. `"builtin:tools"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native: Option<String>,
    /// Launcher for an out-of-process plugin.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<CommandSpec>,
    /// Declarative resources contributed by the plugin.
    #[serde(skip_serializing_if = "Resources::is_empty")]
    pub resources: Resources,
    /// Path to an MCP server configuration file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp: Option<String>,
    /// Providers contributed by the plugin.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub providers: BTreeMap<String, ProviderConfig>,
}

impl Manifest {
    /// Parse a manifest from a TOML string and validate it.
    pub fn from_toml_str(contents: &str) -> Result<Self, ManifestError> {
        let manifest: Manifest = toml::from_str(contents)?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Read and validate a manifest file.
    pub fn from_path(path: &Path) -> Result<Self, ManifestError> {
        let contents = std::fs::read_to_string(path)?;
        Self::from_toml_str(&contents)
    }

    /// Check the manifest for structural problems.
    pub fn validate(&self) -> Result<(), ManifestError> {
        if self.name.trim().is_empty() {
            return Err(ManifestError::MissingName);
        }
        if !valid_name(&self.name) {
            return Err(ManifestError::InvalidName(self.name.clone()));
        }
        if self.native.is_some() && self.command.is_some() {
            return Err(ManifestError::ConflictingEntryPoints(self.name.clone()));
        }
        if let Some(native) = &self.native
            && native.trim().is_empty()
        {
            return Err(ManifestError::EmptyNative(self.name.clone()));
        }
        for path in self.resources.paths() {
            self.check_path(path)?;
        }
        if let Some(mcp) = &self.mcp {
            self.check_path(mcp)?;
        }
        Ok(())
    }

    /// Whether the plugin has an executable entry point.
    pub fn is_executable(&self) -> bool {
        self.native.is_some() || self.command.is_some()
    }

    fn check_path(&self, path: &str) -> Result<(), ManifestError> {
        if safe_relative_path(path) {
            Ok(())
        } else {
            Err(ManifestError::UnsafePath {
                plugin: self.name.clone(),
                path: path.to_string(),
            })
        }
    }
}

/// Declarative resources, as paths relative to the plugin root.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Resources {
    /// Directories or globs of skills (`SKILL.md` folders).
    pub skills: Vec<String>,
    /// Prompt-template command files or globs.
    pub commands: Vec<String>,
    /// Subagent definition files or globs.
    pub agents: Vec<String>,
    /// Theme files or globs.
    pub themes: Vec<String>,
}

impl Resources {
    /// Whether no resources are declared.
    pub fn is_empty(&self) -> bool {
        self.skills.is_empty()
            && self.commands.is_empty()
            && self.agents.is_empty()
            && self.themes.is_empty()
    }

    fn paths(&self) -> impl Iterator<Item = &String> {
        self.skills
            .iter()
            .chain(&self.commands)
            .chain(&self.agents)
            .chain(&self.themes)
    }
}

/// How to launch an out-of-process plugin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandSpec {
    /// Executable to run.
    pub program: String,
    /// Arguments passed to the executable.
    #[serde(default)]
    pub args: Vec<String>,
    /// Extra environment variables.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// Working directory for the process.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<PathBuf>,
}

/// Errors from reading or validating a manifest.
#[derive(Debug, thiserror::Error)]
pub enum ManifestError {
    /// The manifest file could not be read.
    #[error("failed to read manifest: {0}")]
    Io(#[from] std::io::Error),
    /// The manifest is not valid TOML or has unknown/mistyped fields.
    #[error("failed to parse manifest: {0}")]
    Parse(#[from] toml::de::Error),
    /// No `name` was given.
    #[error("manifest is missing a `name`")]
    MissingName,
    /// The name does not follow the naming rules.
    #[error("invalid plugin name `{0}`: use lowercase letters, digits, and hyphens")]
    InvalidName(String),
    /// Both `native` and `command` were set.
    #[error("plugin `{0}` sets both `native` and `command`; choose one")]
    ConflictingEntryPoints(String),
    /// `native` was set but empty.
    #[error("plugin `{0}` has an empty `native` id")]
    EmptyNative(String),
    /// A resource or config path is absolute or escapes the plugin root.
    #[error("plugin `{plugin}` has an unsafe path `{path}`")]
    UnsafePath { plugin: String, path: String },
}

/// Plugin names are lowercase letters, digits, and hyphens, up to 64 chars,
/// with no leading, trailing, or consecutive hyphens.
pub(crate) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !name.starts_with('-')
        && !name.ends_with('-')
        && !name.contains("--")
}

/// A path must be relative and stay within the plugin root.
fn safe_relative_path(path: &str) -> bool {
    if path.is_empty() {
        return false;
    }
    let path = Path::new(path);
    path.is_relative()
        && path
            .components()
            .all(|component| matches!(component, Component::Normal(_) | Component::CurDir))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_minimal_manifest() {
        let manifest = Manifest::from_toml_str("name = \"hello\"").unwrap();
        assert_eq!(manifest.name, "hello");
        assert!(!manifest.is_executable());
        assert!(manifest.resources.is_empty());
    }

    #[test]
    fn parses_full_manifest() {
        let manifest = Manifest::from_toml_str(
            r#"
            name = "deploy-tools"
            version = "1.2.0"
            description = "Deployment helpers"
            keywords = ["deploy"]

            [resources]
            skills = ["skills"]
            commands = ["commands/*.md"]

            [command]
            program = "node"
            args = ["server.js"]
            env = { LOG = "debug" }

            [providers.local]
            base_url = "http://localhost:11434/v1"
            api_key = "$LOCAL_KEY"
            "#,
        )
        .unwrap();

        assert!(manifest.is_executable());
        assert_eq!(manifest.command.unwrap().program, "node");
        assert_eq!(manifest.resources.commands, ["commands/*.md"]);
        assert_eq!(
            manifest.providers["local"].base_url.as_deref(),
            Some("http://localhost:11434/v1")
        );
    }

    #[test]
    fn rejects_invalid_names() {
        for name in ["", "Bad", "-lead", "trail-", "a--b", "with space"] {
            let toml = format!("name = \"{name}\"");
            assert!(
                Manifest::from_toml_str(&toml).is_err(),
                "expected `{name}` to be rejected"
            );
        }
    }

    #[test]
    fn rejects_conflicting_entry_points() {
        let toml = r#"
            name = "both"
            native = "builtin:tools"
            [command]
            program = "node"
        "#;
        assert!(matches!(
            Manifest::from_toml_str(toml).unwrap_err(),
            ManifestError::ConflictingEntryPoints(_)
        ));
    }

    #[test]
    fn rejects_unsafe_paths() {
        for path in ["/etc/passwd", "../outside"] {
            let toml = format!("name = \"p\"\n[resources]\nskills = [\"{path}\"]");
            assert!(
                matches!(
                    Manifest::from_toml_str(&toml).unwrap_err(),
                    ManifestError::UnsafePath { .. }
                ),
                "expected `{path}` to be rejected"
            );
        }
    }

    #[test]
    fn rejects_unknown_fields() {
        let err = Manifest::from_toml_str("name = \"p\"\nunknown = 1").unwrap_err();
        assert!(matches!(err, ManifestError::Parse(_)));
    }

    #[test]
    fn loads_from_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(MANIFEST_FILE);
        std::fs::write(&path, "name = \"from-file\"").unwrap();
        assert_eq!(Manifest::from_path(&path).unwrap().name, "from-file");
    }

    #[test]
    fn round_trips_through_toml() {
        let manifest = Manifest::from_toml_str(
            r#"
            name = "rt"
            version = "0.1.0"
            [resources]
            skills = ["skills"]
            "#,
        )
        .unwrap();
        let text = toml::to_string(&manifest).unwrap();
        assert_eq!(Manifest::from_toml_str(&text).unwrap(), manifest);
    }
}
