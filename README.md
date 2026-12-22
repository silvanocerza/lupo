# Lupo

A Rust coding-agent harness — a ground-up port of [Pi](https://pi.dev) with
Lupo's own internals, and a first-class plugin system for skills, MCP servers,
hooks, tools, commands, agents, providers, and themes.

> **Status: early.** The project is being built in phases. Right now it is a
> Cargo workspace with crate skeletons and the original single-screen ratatui
> chat shell.

## Goals

- A Pi-shaped harness: agent loop, sessions, tools, providers, resources.
- **Plugins as the core abstraction.** Built-in features (Claude-Code-shaped:
  tools, todo, subagents, permissions, plan mode, memory, MCP, …) ship as
  plugins that can be disabled (`builtin:<name>`).
- Plugins are both **compiled-in Rust** (bundle a custom binary) and
  **out-of-process** over JSON-RPC on stdio. No JavaScript engine.
- Cheap compatibility where it makes sense: Agent Skills spec, MCP config, and a
  Pi session importer. Everything else is Lupo's own.

## Build and run

Requires a recent stable Rust toolchain (edition 2024).

```sh
cargo build --workspace
cargo run -p lupo-cli        # the `lupo` binary
```

Quality gates:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## Workspace

```
crates/
  lupo-core/                # message/content/usage/session types, IDs, errors, config
  lupo-ai/                  # providers, streaming, model registry, auth
  lupo-agent/               # agent loop, context assembly, compaction, tool dispatch
  lupo-tools/               # first-party tool plugins
  lupo-plugins/             # plugin runtime: manifest, discovery, registry, event bus
  lupo-store/               # sqlx SQLite session store + Pi importer
  lupo-tui/                 # ratatui UI
  lupo-cli/                 # the `lupo` binary
```

## Roadmap

- **Phase 0 — Scaffolding.** Workspace, CI, error strategy, XDG-aware paths,
  `settings.toml` load/merge.
- **Phase 1 — Core types + provider + agent loop.** Messages/content/usage,
  OpenAI-compatible streaming provider, turn loop, streamed TUI output.
- **Phase 2 — Plugin runtime.** Manifest + discovery, `Plugin` trait + registry,
  in-process + stdio JSON-RPC hosts, typed event bus, resource loaders,
  enable/disable, `builtin:hooks`.
- **Phase 3 — Tools.** Tool trait/registry/exposure, `builtin:tools`,
  collapsible tool-call rendering, permission-gate events.
- **Phase 4 — Sessions.** sqlx/SQLite schema + migrations, tree ops, context
  building, compaction, Pi importer.
- **Phase 5 — Claude-shaped defaults.** todo, subagents, plan mode, permissions,
  memory, commands, skills, mcp, web, and `builtin:claude-compat`.
- **Phase 6 — Interfaces + distribution.** print/JSON/RPC modes, library API,
  packages/marketplace, themes.

## License

GNU Affero General Public License v3.0 (or later) — see [LICENSE.txt](LICENSE.txt).
