//! Plugin runtime: manifests, discovery, registry, resources, and the event bus.
//!
//! - Phase 2.1: the [`Manifest`] (`lupo-plugin.toml`) schema.
//! - Phase 2.2: the [`EventBus`] and lifecycle/custom [`Event`]s.
//! - Phase 2.3: the [`Plugin`] trait and [`PluginRegistry`].
//! - Phase 2.4: [`Discovery`] and [`TrustStore`].
//! - Phase 2.5: declarative resources — [`Skill`]s, [`Command`]s, and [`Agent`]s.

mod agent;
pub mod bus;
mod claude_compat;
mod command;
mod commands;
mod compaction;
mod discovery;
pub mod event;
mod frontmatter;
mod hooks;
pub mod jsonrpc;
mod manifest;
mod mcp;
mod mcp_oauth;
mod memory;
mod permissions;
mod plugin;
mod registry;
mod remote;
mod rpc;
mod skill;
mod skills;
mod trust;
mod web;

pub use agent::{Agent, AgentError, load_agent_file, load_agents};
pub use bus::{Decision, EventBus, EventHandler};
pub use claude_compat::ClaudeCompatPlugin;
pub use command::{Command, CommandError, load_command_file, load_commands};
pub use commands::CommandsPlugin;
pub use compaction::CompactionPlugin;
pub use discovery::{DiscoveredPlugin, Discovery, PluginSource};
pub use event::{CustomEvent, Event, EventError};
pub use frontmatter::{Frontmatter, FrontmatterError};
pub use hooks::{HookError, HooksPlugin};
pub use jsonrpc::{Message, Notification, Request, Response, RpcError, decode, encode};
pub use manifest::{CommandSpec, MANIFEST_FILE, Manifest, ManifestError, Resources};
pub use mcp::{McpError, McpPlugin};
pub use memory::MemoryPlugin;
pub use permissions::PermissionsPlugin;
pub use plugin::{Plugin, PluginApi, PluginError, PluginResult};
pub use registry::PluginRegistry;
pub use remote::{RemoteError, RemoteEventHandler, RemoteInfo, RemotePlugin};
pub use rpc::{Connection, Incoming};
pub use skill::{SKILL_FILE, Skill, SkillError, load_skill_file, load_skills};
pub use skills::SkillsPlugin;
pub use trust::{TrustError, TrustStore};
pub use web::WebPlugin;
