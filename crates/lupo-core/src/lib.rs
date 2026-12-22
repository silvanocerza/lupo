//! Core types shared across Lupo.
//!
//! Currently holds the configuration model (settings + XDG-aware paths).
//! Message/content/usage/model types land here in Phase 1.

pub mod paths;
pub mod settings;

pub use paths::Paths;
pub use settings::{Plugins, ProviderConfig, Settings, SettingsError};

/// The version of Lupo this crate was built as part of.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
