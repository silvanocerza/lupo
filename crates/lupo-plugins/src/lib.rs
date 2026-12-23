//! Plugin runtime: manifests, discovery, registry, and the event bus.
//!
//! Phase 2.1 provides the [`Manifest`] (`lupo-plugin.toml`) schema. Discovery,
//! the registry, the event bus, and the in-process/out-of-process hosts follow.

mod manifest;

pub use manifest::{CommandSpec, MANIFEST_FILE, Manifest, ManifestError, Resources};
