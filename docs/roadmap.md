# Roadmap

Phase status for the port. **Done** = implemented and committed; **Partial** =
some of it exists; **Not started**.

## Phase 0 — Scaffolding — Done

Workspace with crate skeletons, CI (fmt/clippy/test, official actions only),
error strategy, OS/XDG-aware paths, `settings.toml` load/merge, rolling file
logging, README/AGENTS/license (AGPL-3.0-or-later).

## Phase 1 — Core types, provider, agent loop — Done

`lupo-core` message/content/usage/model/tool types; `lupo-ai` `Provider` trait +
OpenAI-compatible streaming provider + provider registry/credentials; `lupo-agent`
turn loop with steering/follow-up and cancellation; streamed output in the TUI;
system-prompt assembly.

## Phase 2 — Plugin runtime — Done

Manifest, event bus (typed + custom), `Plugin` trait + registry, discovery +
trust, resource loaders (skills/commands/agents), stdio JSON-RPC host,
`builtin:hooks`. See [plugin-system.md](plugin-system.md).

## Phase 3 — Tools — Done

Tool trait/registry/exposure, JSON-Schema validation, `builtin:tools`
(read/write/edit/ls/grep/find/bash), tool cancellation, wiring into CLI, and TUI
rendering (Markdown, collapsible tool blocks). See [tools.md](tools.md).

## Phase 4 — Sessions — Done

SQLite schema + migrations, session/entry model + tree ops, compaction-aware
context building, Pi importer, CLI persistence + resume/continue, TUI history
restore. See [sessions.md](sessions.md).

## Phase 5 — Claude-shaped defaults (as plugins) — In progress

**This phase is the Claude Code familiarity goal.** Lupo should feel like Claude
Code (and Pi) to someone who uses both; each default below ships as a plugin so
it can be turned off. The layout reader in 5.10 is a separate, optional nicety —
not the definition of compatibility.

Each is a disableable plugin. Ordered as I would build them:

| Step | Plugin | Notes |
|---|---|---|
| 5.1 | **done** `builtin:permissions` | allow/ask/deny rules + modes; gates `beforeToolCall`; interactive `ask` approval in the TUI. |
| 5.2 | **done** `builtin:memory` | `AGENTS.md` context files appended to the system prompt (`CLAUDE.md` is left to `builtin:claude-compat`) |
| 5.3 | **done** `builtin:commands` | Markdown prompt templates as `/slash` commands; completion popup + `$ARGUMENTS` expansion in the TUI |
| 5.4 | **done** `builtin:skills` | `SKILL.md` skills advertised in the system prompt, loaded on demand via the `skill` tool, plus `/skill:<name>` |
| 5.5 | `builtin:todo` | a task-list tool; **deferred** — only worth shipping once the list has a persistent UI surface (see [decisions.md](decisions.md#id-24-the-todo-list-is-deferred-until-it-can-be-shown)) |
| 5.6 | `builtin:subagents` | `Task` tool + agent definitions; child sessions; **deferred** until the TUI-extensibility work (a subagent needs a visible run) |
| 5.7 | `builtin:plan` | plan mode + `ExitPlanMode`; **deferred** until the TUI-extensibility work (plan mode needs an approval/plan surface) |
| 5.8 | **done** `builtin:mcp` | stdio + streamable HTTP; dual-era (`2026-07-28` + legacy `initialize`); tools, resource/prompt facades, subscriptions, reconnection, and OAuth — see [mcp.md](mcp.md) |
| 5.9 | **done** `builtin:web` | `web_fetch` (HTML→text) and `web_search` (Brave or SearXNG, when configured) |
| 5.10 | **done** `builtin:claude-compat` | **opt-in** (disabled unless named in `plugins.enabled`): a Claude **layout reader** — `CLAUDE.md`, `.claude/commands`, `.claude/skills`, `.claude/settings.json` hooks, and `.mcp.json`; `.claude/agents` recognized but deferred |
| 5.11 | **done** `builtin:compaction` | the agent compacts past a token threshold, and `/compact` does it on demand; the default `Compactor` summarizes the older turns |

## Known issues

- **A turn is persisted only once it completes.** The worker stores a turn's
  messages after `agent.run` returns, so an interrupted or crashed turn is lost
  (the user's message included). Esc now interrupts rather than quits (see
  [decisions.md](decisions.md#id-30-interrupting-a-turn-is-separate-from-quitting)),
  which makes this a visible "the interrupted turn is gone" rather than silent
  data loss, but the turn is still not durable. The fix is to append each message
  as it is produced.
- **`--continue` can pick a nearly empty session.** It selects the session with
  the newest `updated_at` for the working directory, and any write bumps that
  timestamp — including a plain start that created an empty session and was then
  quit. The TUI does not show the session id, so a wrong pick is invisible.
- **No model catalog.** A model's context window comes from `[models.<id>]`,
  falling back to `128_000`/`16_384`; a catalog (models.dev-style) would fill it
  in.
- **Compaction has no reactive trigger.** It runs only on the token threshold.
  A provider *context-length* error — e.g. one oversized tool result the
  threshold cannot see coming — fails the turn instead of compacting and
  retrying. The backstop is **deferred**: it needs (a) a typed provider error,
  since the codes/messages are provider-specific and can arrive mid-stream after
  a `200`, and (b) the worker to roll the failed turn back, compact, and retry
  once (never looping). A single oversized message may not even be compactable.
- **MCP OAuth blocks startup.** Connecting to an HTTP server that needs
  authorization runs the whole browser flow *during plugin init*, so the session
  cannot start until the user finishes it. It should be deferred: start the
  session, then authorize lazily when a call first returns `401` (or run it in
  the background) with the TUI showing progress. Deferred to a future iteration.

## Phase 6 — Interfaces and distribution — Not started

- Print mode and JSON mode.
- RPC mode (JSONL over stdio) and a library API.
- Themes (resource loader + `PluginApi`/settings).
- Packages / marketplace (install from a source, reconcile, enable/disable).

## Cross-cutting / parked

- **Reloadable declarative resources**: re-read skills, commands, and context
  files per turn (or on mtime change) and add a `/reload`, so a new `SKILL.md` or
  command appears without a restart. This is the useful part of "self-modification"
  — compiled-in plugins cannot be hot-swapped, and the tool registry is already
  live. See [decisions.md](decisions.md#id-31-self-modification-is-the-slow-loop-declarative-resources-are-reloadable).
- **UI extensibility**: `lupo-ui` renderer traits + `PluginApi::register_*`
  (in-process only). See [tui.md](tui.md#ui-extensibility).
- **Layering**: consider moving the event bus out of `lupo-plugins` so
  `lupo-agent` need not depend on it ([decisions.md](decisions.md#id-3-agent-depends-on-lupo-plugins)).
- **Structured tool details** (diffs, nested calls), enabling diff rendering.
- **Interactive project-trust prompt** (project plugins currently only load when
  already trusted).
- **Native manifests** (compiled-in plugins referenced by `lupo-plugin.toml`).
- **Interactive trust / argument completion / command completion** in the TUI.
