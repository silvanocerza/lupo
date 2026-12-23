//! Plugin discovery.
//!
//! Plugins are found in the user config directory (`<config>/plugins`), in a
//! trusted project (`.lupo/plugins`), and in the extra paths listed in
//! `settings.plugins.paths`. Each location is scanned for plugin roots: a
//! directory holding a `lupo-plugin.toml`, or a directory of such directories
//! (one level deep).
//!
//! A later source overrides an earlier one with the same plugin name, so a
//! project plugin replaces a user plugin of the same name. Invalid manifests are
//! skipped with a warning.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use lupo_core::{Paths, Settings};

use crate::manifest::{MANIFEST_FILE, Manifest};

/// Where a plugin was discovered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginSource {
    /// The user config directory.
    User,
    /// A trusted project's `.lupo/plugins`.
    Project,
    /// An extra path from settings.
    Configured,
}

/// A plugin found on disk.
#[derive(Debug, Clone)]
pub struct DiscoveredPlugin {
    /// The plugin name from its manifest.
    pub name: String,
    /// The plugin root directory.
    pub root: PathBuf,
    /// The parsed manifest.
    pub manifest: Manifest,
    /// Where it was found.
    pub source: PluginSource,
}

/// Discovers plugins from the standard locations.
pub struct Discovery {
    user_dir: PathBuf,
    project_dir: Option<PathBuf>,
    extra_paths: Vec<PathBuf>,
}

impl Discovery {
    /// Build a discovery plan. Project plugins are included only when
    /// `project_trusted` is true.
    pub fn new(
        paths: &Paths,
        project_root: Option<&Path>,
        settings: &Settings,
        project_trusted: bool,
    ) -> Self {
        Self {
            user_dir: paths.config_dir.join("plugins"),
            project_dir: project_root
                .filter(|_| project_trusted)
                .map(|root| root.join(".lupo").join("plugins")),
            extra_paths: settings.plugins.paths.iter().map(PathBuf::from).collect(),
        }
    }

    /// Discover plugins, in load order.
    pub fn discover(&self) -> Vec<DiscoveredPlugin> {
        let mut order: Vec<String> = Vec::new();
        let mut found: BTreeMap<String, DiscoveredPlugin> = BTreeMap::new();

        self.collect(&self.user_dir, PluginSource::User, &mut order, &mut found);
        if let Some(dir) = &self.project_dir {
            self.collect(dir, PluginSource::Project, &mut order, &mut found);
        }
        for path in &self.extra_paths {
            self.collect(path, PluginSource::Configured, &mut order, &mut found);
        }

        order
            .into_iter()
            .filter_map(|name| found.remove(&name))
            .collect()
    }

    fn collect(
        &self,
        path: &Path,
        source: PluginSource,
        order: &mut Vec<String>,
        found: &mut BTreeMap<String, DiscoveredPlugin>,
    ) {
        for root in plugin_roots(path) {
            let manifest_path = root.join(MANIFEST_FILE);
            match Manifest::from_path(&manifest_path) {
                Ok(manifest) => {
                    let name = manifest.name.clone();
                    if !found.contains_key(&name) {
                        order.push(name.clone());
                    }
                    found.insert(
                        name.clone(),
                        DiscoveredPlugin {
                            name,
                            root,
                            manifest,
                            source,
                        },
                    );
                }
                Err(err) => {
                    tracing::warn!(
                        path = %manifest_path.display(),
                        error = %err,
                        "skipping invalid plugin manifest"
                    );
                }
            }
        }
    }
}

/// Find plugin roots under `path`: a manifest file, a plugin directory, or a
/// directory of plugin directories.
fn plugin_roots(path: &Path) -> Vec<PathBuf> {
    if path.is_file() {
        return match path.file_name().and_then(|name| name.to_str()) {
            Some(MANIFEST_FILE) => path.parent().map(Path::to_path_buf).into_iter().collect(),
            _ => Vec::new(),
        };
    }
    if !path.is_dir() {
        return Vec::new();
    }
    if path.join(MANIFEST_FILE).is_file() {
        return vec![path.to_path_buf()];
    }

    let mut roots: Vec<PathBuf> = std::fs::read_dir(path)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|child| child.is_dir() && child.join(MANIFEST_FILE).is_file())
        .collect();
    roots.sort();
    roots
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_plugin(root: &Path, name: &str) {
        std::fs::create_dir_all(root).unwrap();
        std::fs::write(root.join(MANIFEST_FILE), format!("name = \"{name}\"")).unwrap();
    }

    fn layout() -> (tempfile::TempDir, Paths, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config");
        let paths = Paths::with_roots(
            &config,
            dir.path().join("data"),
            dir.path().join("cache"),
            dir.path().join("state"),
        );
        let project = dir.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        (dir, paths, project)
    }

    #[test]
    fn finds_user_plugins() {
        let (dir, paths, project) = layout();
        write_plugin(&dir.path().join("config/plugins/alpha"), "alpha");

        let discovery = Discovery::new(&paths, Some(&project), &Settings::default(), false);
        let found = discovery.discover();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "alpha");
        assert_eq!(found[0].source, PluginSource::User);
    }

    #[test]
    fn project_plugins_load_only_when_trusted() {
        let (_dir, paths, project) = layout();
        write_plugin(&project.join(".lupo/plugins/beta"), "beta");

        let untrusted = Discovery::new(&paths, Some(&project), &Settings::default(), false);
        assert!(untrusted.discover().is_empty());

        let trusted = Discovery::new(&paths, Some(&project), &Settings::default(), true);
        let found = trusted.discover();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].source, PluginSource::Project);
    }

    #[test]
    fn project_overrides_user_with_the_same_name() {
        let (dir, paths, project) = layout();
        write_plugin(&dir.path().join("config/plugins/same"), "same");
        write_plugin(&project.join(".lupo/plugins/same"), "same");

        let discovery = Discovery::new(&paths, Some(&project), &Settings::default(), true);
        let found = discovery.discover();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].source, PluginSource::Project);
    }

    #[test]
    fn configured_paths_and_manifest_files_are_scanned() {
        let (dir, paths, project) = layout();
        let extra = dir.path().join("extra");
        write_plugin(&extra, "direct");
        let nested = dir.path().join("nested");
        write_plugin(&nested.join("child"), "child");

        let mut settings = Settings::default();
        settings.plugins.paths = vec![
            extra.to_string_lossy().into_owned(),
            nested.to_string_lossy().into_owned(),
        ];

        let discovery = Discovery::new(&paths, Some(&project), &settings, false);
        let mut names: Vec<_> = discovery.discover().into_iter().map(|p| p.name).collect();
        names.sort();
        assert_eq!(names, ["child", "direct"]);
    }

    #[test]
    fn invalid_manifests_are_skipped() {
        let (dir, paths, project) = layout();
        let plugins = dir.path().join("config/plugins");
        write_plugin(&plugins.join("good"), "good");
        std::fs::create_dir_all(plugins.join("bad")).unwrap();
        std::fs::write(plugins.join("bad").join(MANIFEST_FILE), "name = \"Bad\"").unwrap();

        let discovery = Discovery::new(&paths, Some(&project), &Settings::default(), false);
        let found = discovery.discover();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "good");
    }
}
