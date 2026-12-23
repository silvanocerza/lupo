//! Plugin runtime: manifests, discovery, registry, and the event bus.
//!
//! Phase 2.1 provides the [`Manifest`] (`lupo-plugin.toml`) schema and Phase 2.2
//! the [`EventBus`]. Discovery, the registry, and the in-process/out-of-process
//! hosts follow.

pub mod bus;
pub mod event;
mod manifest;

pub use bus::{Decision, EventBus, EventHandler};
pub use event::{CustomEvent, Event, EventError};
pub use manifest::{CommandSpec, MANIFEST_FILE, Manifest, ManifestError, Resources};
