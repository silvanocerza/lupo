# Lupo

A Rust coding-agent harness — a ground-up port of [Pi](https://pi.dev) with
Lupo's own internals, and a first-class plugin system for skills, MCP servers,
hooks, tools, commands, agents, providers, and themes.

> **Status: Phases 0–4 are done and Phase 5 is in progress.** Lupo is a working
> single-session coding agent: it talks to an OpenAI-compatible provider, runs
> tools, loads plugins and hooks, and persists sessions to SQLite (with a Pi
> session importer). `builtin:permissions` (with interactive approval),
> `builtin:memory`, `builtin:commands`, and `builtin:skills` now ship. See
> [docs/roadmap.md](docs/roadmap.md).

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
cargo run -p lupo-cli             # the interactive TUI
cargo run -p lupo-cli -- --help   # usage
```

Quality gates:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## Configuration

Lupo reads `settings.toml` from its config directory (`$XDG_CONFIG_HOME/lupo`,
else the OS standard), with a project override at `.lupo/settings.toml`. A
provider and a `model` are required to talk to a model.

```toml
model = "openrouter/openai/gpt-4o-mini"

[providers.openrouter]
base_url = "https://openrouter.ai/api/v1"
api_key = "$OPENROUTER_API_KEY"     # literal or $ENV / ${ENV}

# Optional: pin the base instructions or append to the system prompt.
# system_prompt = "..."
# append_system_prompt = "..."

# Optional: reasoning effort — off | minimal | low | medium | high | xhigh | max.
# Shown in the status bar when on.
# thinking_level = "high"

# Optional: external hooks on lifecycle events.
# [[hooks]]
# event = "beforeToolCall"
# matcher = "bash"
# command = ["/path/to/guard.sh"]

# Optional: permissions. The default mode allows read-only tools and asks for
# the rest (a y/n prompt in the TUI); set mode = "bypass" to allow all.
# [permissions]
# mode = "default"                 # default | acceptEdits | plan | bypass
# allow = ["read", "Bash(npm run *)"]
# deny = ["Bash(rm *)"]

# Optional: MCP servers, exposed as `mcp__<server>__<tool>` tools.
# [mcp.servers.filesystem]        # stdio transport
# command = "npx"
# args = ["-y", "@modelcontextprotocol/server-filesystem", "/tmp"]
# exposure = "direct"            # direct | deferred | codemode | hidden
#
# [mcp.servers.remote]           # streamable HTTP transport
# url = "https://example.com/mcp"
# headers = { Authorization = "Bearer ${TOKEN}" }   # ${VAR} expands from the environment
# auth = "auto"                  # auto | oauth | none (OAuth on 401)
# client_id = "..."            # skip dynamic client registration
# scopes = ["files:read"]

# Optional: web tools. web_fetch is always on; web_search needs a provider.
# [web]
# enabled = true
# [web.search]
# provider = "searxng"           # brave | searxng
# endpoint = "https://searx.example/search"
#                                # SearXNG: required for anything but a local
#                                # instance (default http://localhost:8080/search).
#                                # Brave: defaults to the Brave Search API.
# api_key = "${BRAVE_API_KEY}"   # brave only
# results = 5

# Optional: per-model overrides, keyed by the id after `provider/`.
# [models.gpt-4o]
# context_window = 128000
# max_tokens = 16384
# reasoning = false

# Optional: compaction. The agent summarizes the older turns once the history
# passes the model's context window minus its output reserve.
# [compaction]
# enabled = true
# threshold_tokens = 100000      # optional override of the derived threshold
# keep_recent = 6
```

`model` is `provider/model`; the provider name is the part before the first
slash.

`builtin:memory` appends `AGENTS.md` (from the user config dir and every
ancestor of the working directory) to the system prompt. `builtin:commands`
turns Markdown prompt templates into `/slash` commands, loaded from
`<config>/commands/*.md` and `<project>/.lupo/commands/*.md`. `builtin:skills`
advertises `SKILL.md` skills (from `<config>/skills` and `<project>/.lupo/skills`)
to the model and exposes them as `/skill:<name>`. The TUI also has local
commands that never call the model: `/quit` and `/compact`. `builtin:mcp`
connects to the servers under `[mcp.servers.*]` (stdio or streamable HTTP) and
exposes each remote tool as `mcp__<server>__<tool>`. `builtin:claude-compat` is
opt-in (enable it in `plugins.enabled`): it reads Claude Code's `.claude/`
layout and hands each piece to the matching built-in plugin.

## Usage

```sh
lupo                          # new session in the current directory
lupo --continue               # resume the most recent session for this directory
lupo --resume <id>            # resume a session by id
lupo --sessions               # list stored sessions
lupo --delete <id>            # delete a stored session
lupo --import-pi <path>       # import a Pi .jsonl file (or a directory of them)
lupo --import-pi ~/.pi/agent/sessions
```

`lupo --help` lists everything. The TUI supports scrolling (PageUp/PageDown, mouse
wheel), collapsible tool output (click a tool line, or Ctrl+O), and input history
(Up/Down). See [docs/tui.md](docs/tui.md).

## Workspace

| Crate | Responsibility |
|---|---|
| `lupo-core` | message/content/usage/model/tool types, settings, OS/XDG paths |
| `lupo-ai` | `Provider` trait, streaming, OpenAI-compatible provider, registry, credentials |
| `lupo-agent` | agent turn loop, tool dispatch, event dispatch, system-prompt assembly |
| `lupo-tools` | tool abstraction, registry, JSON-Schema validation, built-in tools |
| `lupo-plugins` | manifest, discovery, trust, event bus, registry, resources, JSON-RPC host, hooks |
| `lupo-store` | SQLite session store, context building, Pi importer |
| `lupo-tui` | ratatui UI: transcript, input, Markdown, caching |
| `lupo-cli` | the `lupo` binary |

## Documentation

Full documentation lives in [docs/](docs/README.md):

- [architecture.md](docs/architecture.md)
- [decisions.md](docs/decisions.md) — every decision and its rationale
- [plugin-system.md](docs/plugin-system.md)
- [sessions.md](docs/sessions.md)
- [tools.md](docs/tools.md)
- [mcp.md](docs/mcp.md)
- [tui.md](docs/tui.md)
- [roadmap.md](docs/roadmap.md)

## Roadmap

- **Phases 0–4 — done.** Scaffolding, core types + provider + agent loop,
  plugin runtime, tools, sessions.
- **Phase 5 — Claude-shaped defaults (as plugins).** Permissions, memory,
  commands, skills, todo, subagents, plan mode, MCP, web, and Claude
  compatibility — each a disableable plugin.
- **Phase 6 — Interfaces and distribution.** Print/JSON/RPC modes, library API,
  themes, packages/marketplace.

See [docs/roadmap.md](docs/roadmap.md) for the detailed, current breakdown.

## License

GNU Affero General Public License v3.0 (or later) — see [LICENSE.txt](LICENSE.txt).
