//! Project trust: which project roots may load project-local plugins.
//!
//! Project-local plugins run code and can instruct the model, so they load only
//! after the project is trusted. Trusted roots are remembered in the state
//! directory so the decision is not asked again.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Serialize, Deserialize)]
struct TrustFile {
    #[serde(default)]
    trusted: Vec<String>,
}

/// Remembers which project roots the user has trusted.
pub struct TrustStore {
    path: PathBuf,
    trusted: BTreeSet<PathBuf>,
}

impl TrustStore {
    /// Load the store from `path`, or start empty if it does not exist.
    pub fn load(path: impl Into<PathBuf>) -> Result<Self, TrustError> {
        let path = path.into();
        let trusted = match std::fs::read_to_string(&path) {
            Ok(contents) => {
                let file: TrustFile = toml::from_str(&contents)?;
                file.trusted.into_iter().map(PathBuf::from).collect()
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => BTreeSet::new(),
            Err(err) => return Err(err.into()),
        };
        Ok(Self { path, trusted })
    }

    /// Whether `root` is trusted.
    pub fn is_trusted(&self, root: &Path) -> bool {
        self.trusted.contains(&normalize(root))
    }

    /// Trust `root` and persist the decision.
    pub fn trust(&mut self, root: &Path) -> Result<(), TrustError> {
        self.trusted.insert(normalize(root));
        self.save()
    }

    /// Forget `root` and persist the decision.
    pub fn untrust(&mut self, root: &Path) -> Result<(), TrustError> {
        self.trusted.remove(&normalize(root));
        self.save()
    }

    /// The trusted roots.
    pub fn roots(&self) -> impl Iterator<Item = &PathBuf> {
        self.trusted.iter()
    }

    fn save(&self) -> Result<(), TrustError> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = TrustFile {
            trusted: self
                .trusted
                .iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect(),
        };
        std::fs::write(&self.path, toml::to_string(&file)?)?;
        Ok(())
    }
}

/// Canonicalize when possible so equivalent paths compare equal.
fn normalize(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Errors from the trust store.
#[derive(Debug, thiserror::Error)]
pub enum TrustError {
    /// The trust file could not be read or written.
    #[error("trust store I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// The trust file could not be parsed.
    #[error("failed to parse trust store: {0}")]
    Parse(#[from] toml::de::Error),
    /// The trust file could not be serialized.
    #[error("failed to serialize trust store: {0}")]
    Serialize(#[from] toml::ser::Error),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trusts_and_persists() {
        let dir = tempfile::tempdir().unwrap();
        let store_path = dir.path().join("state").join("trust.toml");
        let project = dir.path().join("project");
        std::fs::create_dir_all(&project).unwrap();

        let mut store = TrustStore::load(&store_path).unwrap();
        assert!(!store.is_trusted(&project));
        store.trust(&project).unwrap();
        assert!(store.is_trusted(&project));

        // A fresh load sees the persisted decision.
        let reloaded = TrustStore::load(&store_path).unwrap();
        assert!(reloaded.is_trusted(&project));
    }

    #[test]
    fn untrust_removes() {
        let dir = tempfile::tempdir().unwrap();
        let store_path = dir.path().join("trust.toml");
        let mut store = TrustStore::load(&store_path).unwrap();
        store.trust(dir.path()).unwrap();
        assert!(store.is_trusted(dir.path()));
        store.untrust(dir.path()).unwrap();
        assert!(!store.is_trusted(dir.path()));
    }
}
