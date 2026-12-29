# Decision register

Every significant choice made while building Lupo, with the reasoning, so the
direction is easy to revisit. **Status** is one of: *implemented*, *decided*
(agreed but not built yet), or *deferred* (explicitly postponed).

## Product decisions

These were settled up front.

### D1 — Scope: Pi-compatible where cheap, own internals
No long-term-support or 1:1 parity promise. Reuse where it is cheap (Agent
Skills spec, MCP config shape, a Pi session importer); everything else is
Lupo's own. **Status:** implemented (the importer and Agent Skills loader exist).

### D2 — Cargo workspace
A virtual workspace with one crate per concern (see
[architecture.md](architecture.md#crates)). **Status:** implemented.

### D3 — Async runtime: tokio
**Status:** implemented.

### D4 — Lupo-native manifest and discovery
`lupo-plugin.toml`, discovered from Lupo's own directories. No Pi/Claude *config*
compatibility. **Status:** implemented.

### D5 — Dual plugin execution; no JS engine
Plugins are either **compiled-in Rust** (bundled into a custom binary) or
**out-of-process over JSON-RPC on stdio**. Pi/Claude TypeScript extensions are
not run. **Status:** implemented (manifest, in-process registry, JSON-RPC host).

### D6 — One event bus: typed lifecycle + external hooks
In-process typed events are primary; external command/HTTP hooks are the
`builtin:hooks` plugin on the same bus. All lifecycle events are covered.
**Status:** implemented (bus, events, hooks).

### D6a — Out-of-process transport: JSON-RPC 2.0 over stdio
Newline-delimited JSON. **Status:** implemented.

### D7 — Providers are plugins; OpenAI-compatible default
The default provider speaks OpenAI-compatible `/chat/completions` over
`reqwest` + SSE. Richer providers will come from plugins. **Status:**
implemented (`OpenAiProvider`, provider registry, credentials).

### D8 — Sessions: SQLite (sqlx), fully normalized
One row per entry kind, plus a `usage` table. A Pi JSONL importer ships with it.
**Status:** implemented (schema, CRUD/tree ops, context, importer).

### D9 — Interfaces: ratatui TUI first
Messages and tool I/O are printed by default; blocks are collapsible.
**Status:** part implemented — the TUI prints messages and tool I/O and
collapses tool blocks; "configurable what to show" is deferred.

### D9a — Collapse interaction: mouse click + keyboard
**Status:** part implemented — tool blocks toggle by **click** and Ctrl+O
bulk-toggles; per-entry mouse behavior for non-tool entries is deferred.

### D10 — v1 built-ins, all as disableable plugins
tools, todo, subagents, permissions, plan mode, memory, commands, skills, hooks,
mcp, web, claude-compat. **Status:** only `builtin:tools` and `builtin:hooks`
exist so far; the rest are Phase 5.

### D11 — Permissions: Claude-like, as an optional plugin
allow/ask/deny rules plus modes (default, accept-edits, plan, bypass), shipped
as `builtin:permissions`. Core provides the *gate* (the `beforeToolCall` event);
the policy ships as a plugin. Rules are `Tool` or `Tool(specifier)`; `deny`
beats `allow` beats `ask`. **Status:** implemented, including interactive
approval (see [ID-18](#id-18-interactive-approval-flows-through-the-agent)).
Mode defaults: `default` allows read-only tools and asks otherwise;
`acceptEdits` also allows edits; `plan` allows read-only and denies the rest;
`bypass` allows everything.

### D12 — Lupo's own naming and paths
Respect `XDG_*` when set, else OS standard (macOS `~/Library`, Windows
`%APPDATA%`/`%LOCALAPPDATA%`, Unix `~/.config` etc.). Config `settings.toml`;
manifest `lupo-plugin.toml`; project config `.lupo/`. **Status:** implemented.

## Implementation decisions

Made while building; recorded so they can be revisited.

### ID-1: Compaction: core decides *when*, a plugin decides *how*
Core owns the threshold/overflow triggers; a plugin-provided `Compactor`
(strategy) owns the summary. The default ships as `builtin:compaction` and can
be replaced or disabled. The `beforeCompact`/`afterCompact` events are for
observation either way. **Rationale:** one plugin model for everything
user-facing while keeping the loop's coupling thin. **Status:** decided — not
implemented (there is no `Compactor` trait yet; nothing compacts automatically).

### ID-2: Events: closed typed set + namespaced custom events
Core lifecycle events are a closed `enum` (type safety, stable wire format).
Plugins emit custom events `Event::Custom { name, payload }` on the same bus.
Names are **enforced** as `<namespace>:<event>` (namespace follows the plugin
naming rules). **Status:** implemented.

### ID-3: Agent depends on `lupo-plugins`
The agent dispatches lifecycle events, so it depends on the bus types. **Note:**
this couples the core loop to the plugin runtime. The clean alternative is to
move events/bus into a lower crate (or `lupo-core`). **Status:** implemented,
flagged as revisitable.

### ID-4: Event composition is mutation-based
Handlers receive `&mut Event` and return a `Decision` (`Continue`/`Block`/
`Cancel`). Transforms compose by mutation; last-write-wins gives last-override
semantics. **Rationale:** one uniform model instead of per-event return types.
**Status:** implemented.

### ID-5: Fail closed for gating plugins and hooks
A remote plugin or external hook that errors, times out, or exits non-zero
returns `Decision::Block`. Calls are bounded by a 30s timeout; a dropped
connection fails in-flight calls immediately. **Rationale:** a gate that cannot
answer must not silently allow. **Status:** implemented. Consequence: a dead
gating plugin blocks its events until removed/restarted.

### ID-6: Diff rendering comes from structured tool details
The TUI must **not** infer diffs from `+`/`-` prefixes (it miscolours ordinary
output such as Markdown lists). Diffs belong in a tool result's structured
`details`, rendered by the UI — the way Pi (`ToolResultMessage.details`) and
Claude do it. **Status:** deferred — `ToolResult`/`ToolOutcome`/`AgentEvent` do
not carry `details` yet, and the prefix heuristic was removed.

### ID-7: TUI wraps text itself
The transcript wraps lines in `lupo-tui::wrap` and renders the exact visible
slice, rather than relying on `Paragraph::scroll` + `line_count` (an unstable
ratatui API that did not match the render). It is unicode-width aware.
**Status:** implemented. Also removes an unstable-feature dependency.

### ID-8: TUI caches the layout per entry
Each entry's wrapped lines are cached and recomputed only when that entry or the
width changes; the scrollbar draws over the right edge so the width stays
stable. **Rationale:** a full re-parse/re-wrap every frame made long sessions
crawl. **Status:** implemented.

### ID-9: Manifest parsing is strict
`lupo-plugin.toml` rejects unknown fields so typos surface early, validates
names against the Agent Skills rules, requires at most one entry point, and
rejects resource paths that escape the plugin root. **Status:** implemented.

### ID-10: Sessions use runtime sqlx queries, not compile-time macros
`query`/`query_as`/`query_scalar` instead of `query!`. **Rationale:** CI needs
no live database or `.sqlx` offline cache. **Status:** implemented; can adopt
`cargo sqlx prepare` later.

### ID-11: Hand-rolled frontmatter parser
Resources parse `---` frontmatter with a small dependency-free parser (scalars,
quotes, `|`/`>` blocks). **Rationale:** avoid an archived/heavy YAML dependency.
**Status:** implemented. Limitation: nested maps/lists are skipped, not parsed.

### ID-12: Discovery order and trust
Sources load user → project → configured; a later source overrides an earlier
one with the same name (project overrides user). Project plugins load only when
the project is already in the trust store. **Status:** implemented. The
interactive trust *prompt* does not exist yet.

### ID-13: Credentials: literal or `$ENV`
An API key is a literal or a `$VAR`/`${VAR}` reference resolved at build time.
No implicit per-provider env lookup; `!command` is not supported.
**Status:** implemented.

### ID-14: Providers are selected by `provider/model`
`settings.model = "provider/model"`; the provider name is the part before the
**first** slash (so OpenRouter ids like `anthropic/claude-3.5-sonnet` work).
**Status:** implemented.

### ID-15: Built-in `find` folds `glob`
There is no separate `glob` tool; `find` does glob search, matching Pi's naming.
**Status:** implemented.

### ID-16: CLI arguments are hand-parsed
No argument-parsing dependency; a small loop handles `--continue`,
`--resume`, `--sessions`, `--import-pi`, `--help`. **Status:** implemented.

### ID-17: Cancellation reaches tools
`ToolExecutor::execute` takes a `CancellationToken`; the agent stops a running
tool via a biased select and `ToolContext` carries the token. **Status:**
implemented.

### ID-18: Interactive approval flows through the agent
A plugin cannot reach the UI, so approval is a first-class decision: a
`beforeToolCall` handler returns `Decision::Ask { reason }`, and the agent
resolves it through its `Approver` trait (`lupo_agent::Approver`). The CLI
implements the approver by forwarding the request to the TUI over a channel and
awaiting a oneshot answer; the TUI shows a "Permission required" prompt (y/Enter
allow, n/Esc deny). **Without an approver, an `ask` blocks (fail closed).**
**Status:** implemented.

### ID-19: Plugins contribute to the system prompt via `beforeAgentStart`
The agent builds the prompt (base/custom + tools + environment) and hands the
**built** prompt to `beforeAgentStart`; whatever a handler returns becomes the
effective prompt for the run. Appending to `system` therefore does not replace
the base instructions. **Rationale:** `builtin:memory` (and skills later) must
add context without displacing the base. **Status:** implemented.

### ID-20: Slash commands are prompt templates expanded in the TUI
A command is a Markdown file loaded from `<config>/commands/*.md` and
`<project>/.lupo/commands/*.md` (the project winning on a name clash).
`builtin:commands` registers them with the runtime; the TUI expands `/name args`
into the body with the shared substitution engine (see
[ID-23](#id-23-argument-substitution-follows-claude-code)) before sending, while
the transcript keeps the typed text. **Rationale:** expansion lives in the UI, so
the worker is unchanged and the model just sees a prompt. **Status:**
implemented.

### ID-21: Skills are model-facing and distinct from commands
A skill is a directory with `SKILL.md` (Agent Skills spec); a command is a flat
Markdown prompt template. Skills are advertised to the **model** (name plus
description, in the system prompt) and loaded on demand through the `skill`
tool; commands are invoked by the **user** (`/name`). `builtin:skills` also
registers `/skill:<name>` so the user can load a skill explicitly, and skills
with `disable-model-invocation` stay out of the model's listing but keep their
command. **Rationale:** keep the two audiences (user macros vs model
capabilities) separate. **Status:** implemented.

### ID-22: Local commands run in the UI without a model call
A command is either a **prompt** (expanded into a message and sent) or
**local** (handled by the UI). `/quit` and `/compact` are local: the TUI
always provides them and returns nothing to the worker. Plugin commands are
prompt templates, appended after the local ones, so a plugin cannot take over a
reserved name. **Rationale:** some commands must not spend a turn, and the UI
already owns the transcript. **Status:** implemented; `/compact` asks the worker
to compact the history (see [ID-29](#id-29-compaction--the-core-decides-when-the-plugin-decides-how)).

### ID-23: Argument substitution follows Claude Code
Commands and skills share one substitution engine
(`lupo_core::substitution`): `$ARGUMENTS` (the arguments as typed),
`$ARGUMENTS[N]`, `$N` (0-based), and `$name` declared in the frontmatter
`arguments` list. An indexed placeholder with no argument stays literal; a named
one expands to an empty string; inserted values are not re-scanned; `\` escapes
a placeholder; and `ARGUMENTS: <input>` is appended when no placeholder received
the arguments. Arguments split shell-like: whitespace separates them, and a
quote at the start of an argument groups the rest. **Rationale:** match Claude
Code's documented behavior for both `/name` and `/skill:name`; Pi *appends*
arguments to skills instead, a genuine divergence we do not follow.
**Status:** implemented; `${CLAUDE_*}` variables, `` !`<command>` `` injection,
and `@file` references are not yet supported.

### ID-24: The todo list is deferred until it can be shown
A task-list tool is worth having for multi-step work, but only if the list is
**visible** and **stateful**; a tool that returns a checklist into a collapsed
tool result adds schema tokens and a tool slot for no user-visible gain. So
`builtin:todo` is **not shipped**. The design to keep when it returns:

- **A persistent UI surface.** The list belongs in its own region (a panel or a
  status-bar section), not in a collapsed `Entry::Tool` result. This needs a UI
  contribution path (see [tui.md](tui.md#ui-extensibility)); until that exists
  the tool has no payoff.
- **State that outlives the call.** The model sends the whole list each time
  (Claude Code's `TodoWrite` shape). Re-inject the current list into context on
  each turn — or after N tool calls without an update — so the model actually
  tracks it instead of fire-and-forget.
- **`activeForm` is load-bearing, or it goes.** Claude's schema carries a
  present-continuous form per task; a real implementation must *use* it (render
  it for the in-progress line) rather than declare it and drop it.
- **Guidance is not duplicated.** The steering paragraph ("send the full list on
  every change…") overlaps `builtin:memory`'s context files; ship it once.

**Rationale:** ship the feature when it is useful, not merely when it is
possible. **Status:** deferred — nothing is registered.

### ID-25: MCP servers are tool sources, and Lupo is a dual-era client
`builtin:mcp` connects to each server under `[mcp.servers.<name>]` — stdio via
`command`/`args`/`env`, or streamable HTTP via `url`/`headers` — and registers
one tool per remote tool, named `mcp__<server>__<tool>` (Claude Code's
convention). A server's `exposure` maps onto the tool `Exposure`
(`direct`/`deferred`/`codemode`/`hidden`).

Lupo speaks the **modern** protocol (`2026-07-28`). There is no handshake: every
request carries `_meta["io.modelcontextprotocol/protocolVersion"]` plus
`clientInfo`/`clientCapabilities`, and HTTP sets the matching
`MCP-Protocol-Version` header. Lupo probes with `server/discover` first and falls
back to the legacy `initialize` handshake (version `2025-06-18`) when the server
is not modern. Per the spec an `UnsupportedProtocolVersionError` (`-32022`) does
**not** trigger that fallback, and the fallback is never keyed to one error code.
A server that fails to connect or list its tools is skipped with a warning
instead of failing startup. **Rationale:** MCP is a tool source, so the plugin
system is the right host; dual-era support keeps Lupo working with today's
mostly-legacy servers. **Status:** implemented. Resources, prompts,
subscriptions, reconnection, and OAuth are covered by ID-26.

### ID-26: MCP resources, prompts, subscriptions, reconnection, and OAuth
Four capabilities sit on top of ID-25:

- **Resources and prompts** are application-driven, and Lupo has no UI
  contribution path, so each server gets two facade tools
  (`mcp__<server>__resources`, `mcp__<server>__prompts`) with an `action`
  parameter. Reads are cached and subscribe on demand. A resource picker and
  prompt slash commands wait for UI extensibility (as with ID-24).
- **Subscriptions**: Lupo opens `subscriptions/listen` (the 2026-07-28
  replacement for `resources/subscribe`) and reacts to `tools/list_changed`
  (reconciling the live registry, per ID-25's live registry), the prompts and
  resources list changes, and `resources/updated`. Notifications are correlated
  by `_meta[io.modelcontextprotocol/subscriptionId]`.
- **Reconnection** is lazy: a dropped transport is retried with exponential
  backoff (1s…32s, giving up after five failures); tools hold a `Weak<Server>`
  so they always use the current connection.
- **OAuth 2.1**: a `401` triggers protected-resource metadata (RFC 9728) →
  authorization-server metadata (RFC 8414 or OIDC) → client registration
  (configured `client_id`, else Dynamic Client Registration) → PKCE S256 with a
  loopback redirect → token exchange, with refresh and `403 insufficient_scope`
  step-up. Tokens live at `<config>/mcp-oauth/<server>.json` (0600).

**Rationale:** a client that only does tools is not usable against real servers.
**Status:** implemented. **Known limitation:** authorization runs during plugin
init, so it blocks session startup; deferring it is tracked in
[roadmap.md](roadmap.md). Client ID Metadata Documents are not supported (they
need a hosted client-id URL), so dynamic registration is used instead.

### ID-27: Web tools are fetch-first, search when configured
`builtin:web` contributes two tools. `web_fetch` always ships (unless
`[web].enabled = false`): it fetches an http(s) URL, converts HTML to plain text
and caps the result, which is enough for reading docs. `web_search` has no
built-in provider, so it is only registered when `[web.search]` names one
(Brave or a SearXNG instance) — a tool that always fails is worse than no tool.
Both are treated as read-only by `builtin:permissions`. **Rationale:** searching
needs a keyed third-party API, but fetching does not, so fetch works out of the
box. **Status:** implemented.

### ID-28: claude-compat is a Claude layout reader, disabled by default
`builtin:claude-compat` reads Claude Code's layout and hands each piece to the
plugin that already owns that subsystem rather than reimplementing it: commands
from `.claude/commands` (recursively, `sub:name`), skills from `.claude/skills`
via `builtin:skills`, MCP servers from `.mcp.json` via `builtin:mcp`, and hooks
from `.claude/settings.json` via `builtin:hooks`. `CLAUDE.md` (the user's, then
each ancestor's `CLAUDE.md`, `CLAUDE.local.md`, and `.claude/CLAUDE.md`) is
appended to the system prompt, which is why `builtin:memory` deliberately
ignores it. Hook translation maps `PreToolUse`/`PostToolUse`/`UserPromptSubmit`
and runs the command through a shell; Claude's exit-code protocol is not
emulated. `.claude/agents` is loaded but does nothing until subagents land.
**Rationale:** one implementation per subsystem — compat is a reader, not a fork.
It is **disabled by default** (opt in with `plugins.enabled = [
"builtin:claude-compat"]`), because reading another tool's configuration layout
should never happen unless asked. **Status:** implemented.

: between turns, when the estimated history size
passes the threshold, it hands the history to a `Compactor` (defined in
`lupo-ai`, because summarizing needs a provider). The threshold defaults to the
model's `context_window` minus its output reserve (`max_tokens`); both come from
`[models.<id>]` when set, and `[compaction].threshold_tokens` overrides the
threshold. The size is the provider-reported `prompt_tokens` of the last request
(usage is requested on every call), falling back to an estimate only when a
server omits it. `builtin:compaction`
is the default `Compactor`: it asks the session's own model to summarize the
older turns, returning the summary and the `keep_recent` messages to keep.
Plugins contribute a compactor with `PluginApi::register_compactor`. `/compact`
compacts on demand:
the UI sends an `Input::Compact`, the worker summarizes the history, **persists a
compaction entry** (`Store::compact` → the `summaries` table, which `context()`
already honours), and reloads the messages from the store; the agent's history is
replaced (`Agent::set_messages`). The original entries are **not deleted**, so the
pre-compaction history is retained. The worker also compacts between turns once
the estimated history passes the threshold. **Rationale:** the core alone can see
the budget; a plugin alone knows the summarization strategy, and the store is the
source of truth. **Status:** implemented; a provider context-length error is **not** yet a second
trigger (deferred — see [roadmap](roadmap.md#known-issues)), and nothing yet
prunes old entries.

### ID-30: Interrupting a turn is separate from quitting
Esc while the agent is running **interrupts** the turn; it does not quit. Quitting
mid-turn discards the turn: the worker persists a turn only after `run` returns, so
a process exit in the middle of a tool-using exchange loses the whole exchange —
the user's message included — and a restart shows nothing new. Interrupt is a
third UI input alongside `Message` and `Compact`: the UI sends `Input::Interrupt`
(Esc while busy, or `/stop`), the worker cancels the agent's token, and the agent
stops at the next step and emits `Aborted`. The UI keeps an `interrupting` flag so
a held key sends one interrupt rather than a stream of them, and clears it when the
turn ends; Esc quits again once the agent is idle.

The worker arms **each turn with a fresh `CancellationToken`**
(`Agent::set_cancel_token`). A token is one-shot, so reusing it would leave every
later turn pre-cancelled; a new token per turn confines an interrupt to the turn in
flight. **Rationale:** the capability already existed in the agent (`steer`,
`follow_up`, `cancel_token` are implemented and tested) but was unreachable from the
UI, so the only way to stop a runaway turn was to kill the process — which also
threw the turn away. **Status:** implemented. The interrupted turn is **still
discarded**; persisting turns incrementally is a separate change (see
[roadmap](roadmap.md#known-issues)).

### ID-31: Self-modification is the slow loop; declarative resources are reloadable
Lupo cannot hot-reload its own code, and this is a consequence of D5 rather than a
missing feature. Two hard limits:

- **Compiled-in plugins cannot be unregistered.** `PluginApi::register_*` pushes
  `Arc<dyn Trait>` into a `Vec`; `Arc<dyn Tool>` carries a vtable, and Rust has no
  hot-swap or dylib-reload mechanism. Swapping a built-in's implementation under a
  running process is not possible.
- **Authoring is not executing.** The agent can already write Lupo's own source
  (it has `edit`/`write`), so the missing piece is never the patch — it is making
  the running process run it.

What is **already** live without a restart: the **tool registry**, because `Agent`
holds an `Arc<ToolRegistry>` and re-derives `definitions()` on every turn, so
`register`/`remove`/`remove_owned`/`set_owner_enabled` take effect immediately
(`builtin:mcp` relies on this to reconcile `tools/list_changed` mid-session); and
the **system prompt**, because `BeforeAgentStart` is dispatched per run, so
handlers re-read whatever they like each turn.

What is **frozen at startup**: skills and commands (loaded once into an
`Arc<Vec<_>>` in `init`), plugins, providers, compactors, and the settings/plugin
graph built by `Discovery`.

The reframe: what self-modification buys is **iteration speed**, and a restart is
only expensive if it loses state. Lupo's sessions are durable and its transcript is
replayable, so `cargo build && lupo --continue` already closes most of the gap. The
target is therefore **reloadable declarative resources** — re-read skills, commands,
and context files per turn (or on mtime change), plus a `/reload` — not
self-modifying code. That is small, stays inside D5, and covers the parts actually
worth changing mid-session (prompts, skills, commands) rather than Rust traits.
Moving the tool boundary to JSON-RPC entirely would make built-ins swappable, but
costs a process boundary on every tool call; not worth it without a concrete use
case.

**Status:** decided, not implemented — tracked in
[roadmap](roadmap.md#cross-cutting--parked).

### ID-32: The status bar mirrors Pi's two rows
One row was not enough: cwd, branch, session, model, permission mode, usage, the
context gauge, and run state cannot share 80 columns. The bar is therefore **two
rows**, each split into a left and a right half pushed apart by a gap that is
dropped when the row is too narrow — the shape Pi uses, so the same facts land in
the same places.

The bar sits **below the input box**, at the very bottom, so the input stays put
as the transcript scrolls and the eye returns to a fixed place for the figures.

The **input box** carries top and bottom borders only (no sides, no title — the
running state lives in the bar), and is **one row of text when empty**, growing
with the content up to `MAX_INPUT_ROWS`. Its height is computed by wrapping the
textarea's lines directly with the transcript's own wrapper, because the textarea
word-wraps internally and does not expose its wrapped row count, so a single long
line would be counted as one row and overflow the box. The lines are passed as a
slice, never joined and split again: `str::lines` drops a trailing empty line, so
the box would not grow when Shift+Enter appends one. The cursor line is **not**
underlined — `ratatui-textarea` does that by default, which makes ordinary text
hard to read while typing; the reversed cursor already marks the position.

- **Row 1:** cwd (home abreviated to `~`), git branch, non-default permission
  mode, short session id — then `provider/model` and the thinking level.
- **Row 2:** `↑in ↓out`, `R` (cache reads), `CH` (cache hit rate, `cache_read /
  input`), `$cost`, `percent/window`, and `(auto)`/`(manual)` for the next
  compaction — then the run state and elapsed turn time.

The branch comes from reading `.git/HEAD` and walking up, not a git subprocess,
so it costs one small file read at startup. The context gauge turns yellow as the
compaction threshold approaches, which is the only way to see a compaction coming.
`Context` grew to carry these facts; the model label moved out of `App` into it.

**Rationale:** most of this was already known to the system and simply not shown —
the session id, the mode, the cost, the token counts. **Status:** implemented.

### ID-33: `thinking_level` was parsed and silently ignored
`Settings::thinking_level` was read from `settings.toml`, validated by nothing,
and never applied: `Agent::with_thinking_level` existed and was tested, but no
caller called it, so a configured level had no effect — a silent no-op rather than
an error. The CLI now parses it through `ThinkingLevel::parse`, applies it, warns
on an unrecognized value, and reports the level in the status bar. Found while
building ID-32 and fixed there rather than recorded as a separate change.
**Status:** implemented.

### ID-34: Selection is in-app, and the clipboard is OSC 52
Mouse capture is enabled for wheel scrolling and click-to-collapse, which is
exactly what stops the terminal doing its own text selection — so with capture on,
output could not be copied at all. Turning capture off would fix the copy and
break scrolling, so selection instead lives in the app over the **wrapped
transcript rows** it already caches.

- A selection is an anchor and a cursor in `(row, col)`, where `row` is absolute
  (so it survives scrolling) and `col` is a character offset in that row.
- A **drag** selects; a press with no movement is still a click, so tool blocks
  keep toggling. Dragging past an edge clamps to that edge rather than being
  ignored, so a selection can run to the end of the visible area.
- **Ctrl+C** copies, and **Ctrl+Shift+C** is accepted too because some terminals
  take Ctrl+C for SIGINT before the app sees it.
- The copy is written as an **OSC 52** escape (`ESC ] 52 ; c ; <base64> BEL`)
  rather than through an OS clipboard library: no dependency, works over SSH, and
  every current terminal understands it. The sequence is queued during event
  handling and flushed after the draw, never interleaved with the renderer.
- Selected cells are **restyled, not rewritten**: the selection style is patched
  onto each cell's existing style, so the text keeps its own colours and the
  copied text is the text, not a rendering of it.

**Rationale:** the missing capability was a real gap — output you cannot extract
is half-useless — and the in-app route keeps scrolling intact, whereas the
alternative (drop mouse capture) is a trade, not a fix. The residual limitation is
that the terminal's native Shift+drag is still needed for anything the app does not
draw. **Status:** implemented.

### ID-35: Follow new output, but never steal a scrolled view
The transcript re-engaged auto-scroll on **every** agent event, so each streamed
delta pulled the view back to the bottom and scrolling back through output during a
run was impossible — the one moment you most want to look at what came before.

Follow is now a real mode:

- scrolling up (wheel, PageUp) **disengages** it, and nothing streamed will move
  the view;
- scrolling back to the bottom **re-engages** it, because the user has chosen to
  see the newest output again;
- it is set explicitly only by actions that expect it: submitting a message,
  answering a permission prompt, running a local command, and `load_history`
  replacing the transcript wholesale.

`reconcile_follow(max_scroll)` owns the decision and runs during draw, where the
content height is known. It compares against the **new** bottom, so if content
shrank under the view (a tool block collapsing above), still being at the maximum
counts as being at the bottom rather than silently disabling follow.

**Rationale:** the alternative — following unconditionally — makes a running turn
unreadable, since you cannot hold your place while text arrives. This matches Pi
and Claude. **Status:** implemented.

### ID-36: A jump button above the input, not an overlay hint
ID-35 stopped streaming from stealing a scrolled view, which left a gap: scrolled
away, there was **no way back and no signal** that anything was waiting. The first
attempt drew an overlay hint over the transcript's last row; that was wrong on both
counts — it covered content and it could not be clicked.

The button is now a **real row directly above the input**, centered, as Claude has
it:

| State | Label |
|---|---|
| nothing arrived | `↓ Jump to bottom (Click)` |
| one message | `↓ Jump to new message (Click)` |
| several | `↓ Jump to new messages (Click)` |

- It is shown whenever the view is **off the bottom**, not only when messages
  arrive: the way back down should not depend on new output showing up.
- **Clicking** it jumps to the bottom and resumes following; **End** does the same,
  accepted alongside Pi/Claude's `Ctrl+End` because the plain key is the shorter
  habit.
- The count is of **messages**, so a streamed reply growing the entry already on
  screen shows "new messages" rather than inventing one. The entry-count baseline
  is recorded when the user leaves the bottom, so it holds whichever path added the
  entries.

The row is always laid out (height 0 when hidden), so the button's position is
stable and hit-testing does not have to guess.

**Rationale:** an affordance you can click, that does not cover the content it is
about, and that tells you what is waiting. **Status:** implemented.
