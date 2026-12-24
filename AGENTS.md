# AGENTS.md

Guidance for coding agents working in this repository.

## What Lupo is

Lupo is a Rust coding-agent harness, intended as a ground-up port of
[Pi](https://pi.dev) — same *shape* (agent loop, sessions, tools, providers,
resources), but with Lupo's **own internals**. Pi compatibility is kept only where
it is cheap (Agent Skills spec, MCP config, a Pi session importer). It is **not**
a long-term-support project and does not aim for 1:1 parity.

A core goal is a **first-class plugin system** for skills, MCP servers, hooks,
tools, commands, agents/subagents, providers, and themes. The initial built-in
feature set should feel like **Claude Code**, but every built-in is a **plugin
that can be disabled with ease** (`builtin:<name>`).

## Working agreement

- **Do not push.** Never run `git push` unless explicitly asked.
- **Commit only when told.** Do not create commits on your own.
- **Keep changes atomic**, each with a clear goal, so the direction is easy to
  change and easy to revert.
- Prefer small, reviewable steps over large sweeping rewrites.

## Build and test

```sh
cargo build --workspace
cargo test --workspace
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo run -p lupo-cli -- --help   # usage: --continue, --resume <id>,
                                  #   --sessions, --import-pi
cargo run -p lupo-cli             # the interactive TUI
```

CI (`.github/workflows/ci.yml`) runs fmt, clippy, and test on `ubuntu-latest`
using only official GitHub actions and the preinstalled Rust.

## Documentation

Read [docs/](docs/README.md) before making non-trivial changes:

- [docs/architecture.md](docs/architecture.md) — crate map, data flow, layering
- [docs/decisions.md](docs/decisions.md) — every decision and its rationale
- [docs/plugin-system.md](docs/plugin-system.md) — manifest, events, hosts, hooks
- [docs/sessions.md](docs/sessions.md) — schema, context building, importer
- [docs/tools.md](docs/tools.md) — tool abstraction and built-in tools
- [docs/tui.md](docs/tui.md) — layout, keys, rendering, caching
- [docs/roadmap.md](docs/roadmap.md) — what is done and what remains

When you make a decision that changes the design, record it in
`docs/decisions.md`. Keep `docs/roadmap.md` current as phases progress.

## Layout

```
Cargo.toml                  # virtual workspace
crates/
  lupo-core/                # message/content/usage/model/tool types, settings, OS/XDG paths
  lupo-ai/                  # Provider trait, streaming, OpenAI-compatible provider, registry
  lupo-agent/               # agent turn loop, tool dispatch, event dispatch, system prompt
  lupo-tools/               # Tool trait, registry, JSON-Schema validation, built-in tools
  lupo-plugins/             # manifest, discovery, trust, event bus, registry, resources,
                            #   stdio JSON-RPC host, hooks
  lupo-store/               # sqlx SQLite session store, context building, Pi importer
  lupo-tui/                 # ratatui UI: transcript, input, Markdown, rendering + caching
  lupo-cli/                 # binary entry (`lupo`): wiring, CLI flags, plugin loading
```

## Architecture decisions

- **Runtime:** `tokio`. **TUI:** `ratatui`.
- **Plugins — dual execution:** compiled-in Rust trait plugins (bundle into a
  custom binary) **and** out-of-process plugins over **JSON-RPC 2.0 on stdio**.
  No JS engine; we do not run Pi/Claude TypeScript extensions.
- **Events:** one typed event bus (Pi-style in-process events) covering all
  lifecycle events, plus external command/HTTP hooks as the `builtin:hooks`
  plugin. Claude compatibility is a **separate** `builtin:claude-compat` plugin.
  Core lifecycle events are a closed set; plugins may also emit **custom events**
  namespaced as `<namespace>:<event>` on the same bus.
- **Compaction:** core owns *when* (threshold/overflow triggers); a
  plugin-provided `Compactor` owns *how* (the default ships as
  `builtin:compaction` and can be replaced or disabled).
- **Providers:** contributed by plugins; default is an OpenAI-compatible
  `reqwest` + SSE provider.
- **Sessions:** SQLite via **`sqlx`**, fully normalized schema, plus a Pi JSONL
  importer.
- **Paths:** Lupo's own. Respect `XDG_*` env vars when present, else the OS
  standard (macOS `~/Library`, Windows `%APPDATA%`/`%LOCALAPPDATA%`, Unix
  `~/.config` and friends). Project-local config lives in `.lupo/`. Config file:
  `settings.toml`; plugin manifest: `lupo-plugin.toml`.
- **Layering:** dependency flow points downward; the one exception is that
  `lupo-agent` depends on `lupo-plugins` for the event bus (see
  [docs/decisions.md](docs/decisions.md#id-3-agent-depends-on-lupo-plugins)).
- **Permissions:** Claude-Code-like allow/ask/deny rules and modes, but shipped
  as an **optional plugin**.

## Status

Phases 0–4 are implemented: workspace, core types, an OpenAI-compatible
streaming provider, the agent loop, tools, the plugin runtime, the TUI, and
SQLite-backed sessions with a Pi importer. Phase 5 (Claude-shaped defaults as
plugins) is in progress: `builtin:permissions` now gates tool calls (default
mode allows read-only tools and asks otherwise; an `ask` currently blocks until
interactive approval exists). Phase 6 (interfaces and distribution) is not
started. See [docs/roadmap.md](docs/roadmap.md).
