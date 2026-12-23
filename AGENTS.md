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
cargo run -p lupo-cli        # the `lupo` binary (currently the TUI shell)
```

CI (`.github/workflows/ci.yml`) runs fmt, clippy, and test on `ubuntu-latest`
using only official GitHub actions and the preinstalled Rust.

## Layout

```
Cargo.toml                  # virtual workspace
crates/
  lupo-core/                # message/content/usage/session types, IDs, errors, config model
  lupo-ai/                  # providers, streaming, model registry, auth
  lupo-agent/               # agent loop, context assembly, compaction, tool dispatch
  lupo-tools/               # first-party tool plugins
  lupo-plugins/             # plugin runtime: manifest, discovery, registry, event bus,
                            #   in-process host + stdio JSON-RPC host
  lupo-store/               # sqlx SQLite session store + migrations + Pi importer
  lupo-tui/                 # ratatui UI: transcript, editor, dialogs, rendering
  lupo-cli/                 # binary entry (`lupo`)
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
- **Paths:** Lupo's own. Respect `XDG_*` env vars when present, else fall back to
  `~/.config`, `~/.local/share`, `~/.cache`, `~/.local/state`. Project-local
  config lives in `.lupo/`. Config file: `settings.toml`; plugin manifest:
  `lupo-plugin.toml`.
- **Permissions:** Claude-Code-like allow/ask/deny rules and modes, but shipped
  as an **optional plugin**.

## Status

Early scaffolding. Most crates are placeholders; see the roadmap in `README.md`.
