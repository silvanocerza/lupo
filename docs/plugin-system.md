# Plugin system

A plugin extends Lupo with resources, event handlers, tools, providers, or UI
(in-process only). Plugins come in three shapes:

1. **Declarative** — a directory of skills/commands/agents, MCP config, themes.
2. **In-process (built-in)** — Rust code implementing the `Plugin` trait,
   compiled into the binary, named `builtin:<name>`, disableable.
3. **Out-of-process** — a subprocess speaking JSON-RPC 2.0 over stdio.

## Manifest — `lupo-plugin.toml`

```toml
name = "deploy-tools"          # required; lowercase letters/digits/hyphens
version = "1.2.0"
description = "Deployment helpers"
author = "Example"
license = "MIT"
keywords = ["deploy"]

# At most one entry point (neither = declarative-only):
native = "tools"               # a compiled-in plugin id

[command]                      # or launch a subprocess
program = "node"
args = ["server.js"]
env = { LOG = "debug" }

[resources]                    # paths/globs relative to the plugin root
skills = ["skills"]
commands = ["commands/*.md"]
agents = ["agents/*.md"]
themes = ["themes/*.json"]

mcp = "mcp.json"               # path to an MCP config file

[providers.local]
base_url = "http://localhost:11434/v1"
api_key = "$LOCAL_KEY"
```

Validation (strict — unknown fields are rejected):

- **name** matches the Agent Skills rules (≤64 chars, lowercase/digits/hyphens,
  no leading/trailing/consecutive hyphens);
- **at most one** of `native`/`command`;
- resource and `mcp` paths must be relative and stay inside the plugin root.

Types: `lupo_plugins::{Manifest, Resources, CommandSpec, ManifestError}`.

## Discovery and trust

`Discovery::new(paths, project_root, settings, project_trusted)` scans, in
order:

1. `<config>/plugins` (user),
2. `<project>/.lupo/plugins` (project — only when trusted),
3. `settings.plugins.paths`.

Each location is scanned for plugin roots: a directory holding
`lupo-plugin.toml`, or a directory of such directories (one level). A later
source overrides an earlier one with the same plugin name. Invalid manifests are
skipped with a warning.

`TrustStore::load(paths.trust_file())` remembers trusted project roots
(`trust.toml`). **There is no interactive trust prompt yet**, so project plugins
load only when the root is already trusted.

`settings.plugins.enabled` (when non-empty) acts as an allowlist;
`settings.plugins.disabled` always wins. Names are qualified: `builtin:tools`.

## Resources

`lupo_plugins` loads declarative resources (`skill.rs`, `command.rs`,
`agent.rs`, plus a small `frontmatter.rs` parser):

- **Skills** — `SKILL.md` folders (Agent Skills). `name` falls back to the
  directory; `description` is required; `license`, `compatibility`,
  `disable-model-invocation` are parsed. Discovered recursively.
- **Commands** — `*.md` prompt templates; name is the file stem; `description`
  (or first line) and `argument-hint` come from frontmatter.
- **Agents** — subagent definitions: `name`, `description` (required), `tools`,
  `model`, and a body system prompt.

Invalid resources are skipped with a warning. Themes and glob expansion of
manifest paths are not implemented yet.

## Events

`lupo_plugins::Event` is a **closed** set of lifecycle events:

`SessionStart`, `SessionEnd`, `UserPromptSubmit`, `BeforeAgentStart`,
`TurnStart`, `TurnEnd`, `BeforeToolCall`, `AfterToolCall`, `Context`,
`MessageStart`, `MessageUpdate`, `MessageEnd`, `BeforeCompact`, `AfterCompact`,
`ModelSwitch`, `Notification`.

Plugins may also emit **custom events**: `Event::Custom(CustomEvent { name,
payload })`, with `name` enforced as `<namespace>:<event>` (e.g.
`git-guard:pre-commit`). Custom events serialize identically and cross the
JSON-RPC boundary.

### Handlers and composition

```rust
#[async_trait]
pub trait EventHandler: Send + Sync {
    fn accepts(&self, event: &Event) -> bool { true }   // narrow delivery
    async fn handle(&self, event: &mut Event) -> Decision;
}
```

- Handlers run in subscription order; `accepts` skips those not interested.
- Handlers mutate the event in place, so transforms compose.
- `Decision` is `Continue`, `Block { reason }`, or `Cancel { reason }`; a
  non-`Continue` decision stops dispatch and becomes the bus result.

`EventBus::dispatch(&mut Event) -> Decision`; `EventBus::emit_custom(name,
payload) -> Result<Decision, EventError>`.

### What the agent dispatches

`Agent::with_events(bus)` enables dispatch. The agent emits `UserPromptSubmit`
(a block aborts the run), `BeforeAgentStart` (carries the **built** system prompt
and the messages; mutations apply, so appending does not replace the base — see
[decisions.md](decisions.md#id-19-plugins-contribute-to-the-system-prompt-via-beforeagentstart)),
`Context` (per-turn history rewrite), `TurnStart`/`TurnEnd`, `MessageEnd`, and
`BeforeToolCall`/`AfterToolCall` (a block skips execution; a result can be
rewritten).

## In-process plugins

```rust
#[async_trait]
pub trait Plugin: Send + Sync {
    fn name(&self) -> &str;
    async fn init(&self, api: &mut PluginApi) -> PluginResult;
}
```

`PluginApi` currently offers `on(handler)`, `register_provider(provider)`,
`register_tool(tool)`, and `register_command(command)`. (UI contributions are not
implemented — see [tui.md](tui.md#ui-extensibility).)

`PluginRegistry::register(plugin, builtin)` initializes the plugin and stores its
contributions; `disable`/`enable`/`is_enabled` (by qualified name);
`event_handlers()`, `providers()`, `tools()`, `commands()`, `build_bus()`.

## Out-of-process plugins (JSON-RPC over stdio)

`RemotePlugin::spawn(name, &CommandSpec)` launches the process and handshakes:

```
host → plugin:  { "jsonrpc":"2.0", "id":1, "method":"initialize",
                  "params": { "protocol":1, "name":"deploy-tools" } }
plugin → host:  { "jsonrpc":"2.0", "id":1,
                  "result": { "name":"...", "version":"...",
                              "events": ["beforeToolCall", "custom:ping"] } }
```

For each subscribed event the host calls:

```
host → plugin:  { "jsonrpc":"2.0", "id":N, "method":"event",
                  "params": { "event": { ... } } }
plugin → host:  { "jsonrpc":"2.0", "id":N,
                  "result": { "decision": { "decision":"continue" },
                              "event": { ... } } }   # event optional (transform)
```

Framing is newline-delimited JSON. Calls are bounded by a 30s timeout; a
dropped connection fails in-flight calls. **A plugin that fails blocks the
operation (fail closed).** Plugin stderr is logged.

## External hooks — `builtin:hooks`

Hooks are declared in settings and run on lifecycle events:

```toml
[[hooks]]
event = "beforeToolCall"
matcher = "bash"               # tool name, for tool events
command = ["/path/to/hook.sh"] # JSON on stdin
# or: url = "https://..."      # JSON as POST body
timeout_secs = 30
```

A hook replies with `{ "decision": { ... }, "event"?: { ... } }`. Errors,
timeouts, non-zero exits, and non-2xx responses **block** the operation.

## Built-in plugins today

| Plugin | Provides |
|---|---|
| `builtin:tools` | read, write, edit, ls, grep, find, bash |
| `builtin:memory` | `AGENTS.md` context files appended to the system prompt |
| `builtin:commands` | Markdown prompt templates as `/slash` commands (project + user); `$ARGUMENTS`/`$N`/`$name` substitution |
| `builtin:skills` | `SKILL.md` skills: system-prompt listing, a `skill` tool, and `/skill:<name>` |
| `builtin:mcp` | MCP servers (stdio + streamable HTTP) exposed as `mcp__<server>__<tool>` tools — see [mcp.md](mcp.md) |
| `builtin:web` | `web_fetch` and (when configured) `web_search` |
| `builtin:claude-compat` | **disabled by default**: reads Claude's `.claude/` layout and hands each piece to the matching built-in plugin |
| `builtin:compaction` | the default `Compactor`: summarizes the older turns once the history passes the threshold |
| `builtin:permissions` | allow/ask/deny rules + mode over `beforeToolCall`; `ask` prompts in the TUI |
| `builtin:hooks` | external command/HTTP hooks from settings |

Everything else in the D10 list is still to come (see [roadmap.md](roadmap.md)).

## Not yet implemented

- UI contributions (message/entry/tool renderers, status items).
- `native` manifests (compiled-in plugins referenced by a manifest).
- MCP servers (`builtin:mcp`) and the exposure model.
- Tool/command registration from declarative plugins at load time.
- `builtin:claude-compat`.
- Interactive project-trust prompt.
