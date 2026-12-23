//! Plugin runtime: manifests, discovery, registry, and the event bus.
//!
//! Phase 2.1 provides the [`Manifest`] (`lupo-plugin.toml`) schema and Phase 2.2
//! the [`EventBus`]. Discovery, the registry, and the in-process/out-of-process
//! hosts follow.

pub mod bus;
mod discovery;
pub mod event;
mod manifest;
mod plugin;
mod registry;
mod trust;

pub use bus::{Decision, EventBus, EventHandler};
pub use discovery::{DiscoveredPlugin, Discovery, PluginSource};
pub use event::{CustomEvent, Event, EventError};
pub use manifest::{CommandSpec, MANIFEST_FILE, Manifest, ManifestError, Resources};
pub use plugin::{Plugin, PluginApi, PluginError};
pub use registry::PluginRegistry;
pub use trust::{TrustError, TrustStore};
