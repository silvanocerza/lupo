# Lupo documentation

Living documentation for Lupo: what it is, the decisions behind it, and what
still needs doing. Update these as the code changes.

| Document | Contents |
|---|---|
| [architecture.md](architecture.md) | Crate map, data flow, core concepts, layering |
| [decisions.md](decisions.md) | Decision register: every product and implementation choice, with rationale |
| [plugin-system.md](plugin-system.md) | Manifest, discovery/trust, events, in-process and JSON-RPC hosts, hooks |
| [sessions.md](sessions.md) | SQLite schema, entry kinds, context building, Pi importer |
| [tools.md](tools.md) | Tool abstraction, registry, validation, built-in tools |
| [mcp.md](mcp.md) | MCP: server configuration, tool naming, dual-era protocol |
| [tui.md](tui.md) | Layout, keys, rendering, caching, limitations |
| [roadmap.md](roadmap.md) | Phase-by-phase status and remaining work |

## Current status

Phases 0–4 are implemented: workspace, core types, an OpenAI-compatible
streaming provider, the agent loop, tools, the plugin runtime, a TUI, and
SQLite-backed sessions with a Pi importer. Phase 5 (Claude-shaped defaults as
plugins) and Phase 6 (interfaces and distribution) are not started. See
[roadmap.md](roadmap.md).

## Building and running

```sh
cargo build --workspace
cargo test --workspace
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings

cargo run -p lupo-cli -- --help      # usage
cargo run -p lupo-cli                # interactive
```

A `settings.toml` with a provider and a `model` is required to talk to a model;
see the [README](../README.md#configuration).
