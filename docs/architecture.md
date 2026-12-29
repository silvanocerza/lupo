# Architecture

Lupo is a Rust coding-agent harness: it drives a conversation with a model,
executes tools, exposes a plugin system, and persists sessions. It is *shaped*
like Pi but with its own internals, and its built-in features are meant to feel
like Claude Code while shipping as disableable plugins.

## Crates

| Crate | Responsibility | Depends on |
|---|---|---|
| `lupo-core` | Message/content/usage/model/tool types, settings model, OS/XDG paths | — |
| `lupo-ai` | `Provider` trait, streaming events, OpenAI-compatible provider, provider registry, credentials | core |
| `lupo-tools` | `Tool` trait, `ToolRegistry`, JSON-Schema validation, built-in tools | core |
| `lupo-agent` | Agent turn loop, tool dispatch, event dispatch, system-prompt assembly | core, ai, plugins |
| `lupo-plugins` | Manifest, discovery, trust, event bus, registry, resources, JSON-RPC host, hooks | core, ai, tools |
| `lupo-store` | SQLite session store, context building, Pi importer | core |
| `lupo-tui` | ratatui UI: transcript, input, status bar, rendering | core, agent |
| `lupo-cli` | `lupo` binary: wiring, CLI flags, plugin loading, worker | all |

Dependencies flow downward (the CLI sits on top). One deliberate exception is
noted in [decisions.md](decisions.md#id-3-agent-depends-on-lupo-plugins).

## Data flow

```
main (lupo-cli)
  ├─ Paths::discover()             OS/XDG directories
  ├─ Settings::load()              user settings.toml + project .lupo/settings.toml
  ├─ registry_from_settings()      OpenAI-compatible providers from settings
  ├─ load_plugins()                builtin:tools, builtin:hooks, discovered plugins
  │     └─ PluginRegistry ──► EventBus, providers, tools
  ├─ Store::open()                 SQLite; runs migrations
  ├─ session = new | resume | continue
  │     └─ Store::context(session)  model-visible history (compaction-aware)
  ├─ Agent::new(model, provider, executor)
  │     .with_events(bus) .with_tools(defs) .with_cwd() .with_messages(history)
  ├─ spawn run_agent(agent, store, session, input_rx, event_tx)
  └─ lupo_tui::run(input_tx, event_rx, model, history)
```

The **worker** (`run_agent`) owns the `Agent`. Each submitted message runs one
turn-loop pass; afterwards it persists the messages the turn produced
(`user`, `assistant`, `toolResult`) into the store, tracking the parent entry.

The **TUI** and the worker communicate over two channels: submitted text flows
in, `AgentEvent`s flow out. The TUI is a pure view over those events plus an
initial history snapshot.

## Core concepts

- **Messages** (`lupo_core::Message`): `system`, `user`, `assistant`,
  `toolResult`, carrying content blocks (`text`, `image`, `thinking`,
  `toolCall`). Serialized with a `role`/`type` tag in camelCase.
- **Provider events** (`lupo_ai::ProviderEvent`): incremental stream from a
  provider — `TextDelta`, `ThinkingDelta`, `ToolCallDelta`, `Usage`, `Done`.
  The `AssistantAccumulator` folds them into an `AssistantMessage`.
- **Agent events** (`lupo_agent::AgentEvent`): what the UI renders — turns,
  deltas, tool call start/finish, message end, usage, errors, abort, done.
- **Lifecycle events** (`lupo_plugins::Event`): a closed, typed set the agent
  dispatches to plugins (plus namespaced custom events). See
  [plugin-system.md](plugin-system.md#events).
- **Sessions**: a tree of typed entries in SQLite. See
  [sessions.md](sessions.md).

## Layering rules

- `lupo-core` has no dependencies on other Lupo crates.
- Provider/tool/plugin traits live in their own crates; the agent depends on
  the traits, not concrete implementations.
- The CLI is the only place that wires everything together.

## Non-goals

- No long-term-support or 1:1 Pi parity promise.
- No JavaScript engine: Pi/Claude TypeScript extensions are not run.
- Out-of-process plugins exist, but UI contributions are in-process only.
