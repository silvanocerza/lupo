# Tools

Tools are callable by the model. The abstraction lives in `lupo-tools`; the
first-party tools ship as the `builtin:tools` plugin.

## Abstraction

```rust
#[async_trait]
pub trait Tool: Send + Sync {
    fn definition(&self) -> ToolDefinition;     // name, description, JSON Schema
    fn exposure(&self) -> Exposure { Exposure::Direct }
    async fn execute(&self, arguments: &Value, context: &ToolContext) -> ToolResult;
}
```

- `Exposure`: `Direct` (declared to the model), `Deferred`, `Codemode`, `Hidden`.
  Only `Direct` tools appear in the model's tool list today.
- `ToolContext { cwd, cancel }`: the working directory and a `CancellationToken`.
- `ToolResult { content: Vec<ContentBlock>, is_error: bool }`.

## Registry and validation

`ToolRegistry` stores tools by name, exposes `definitions()` (direct tools only),
and runs `execute(name, args, ctx)`. Before executing, `schema::validate`
checks the arguments against the tool's JSON Schema and returns an error result
on failure:

- supported keywords: `type` (string or list), `enum`, `required`, `properties`,
  `additionalProperties: false`, `items`, `minItems`/`maxItems`,
  `minLength`/`maxLength`, `minimum`/`maximum`, `$ref` into `$defs`;
- unknown keywords are ignored;
- failures render like `limit: missing` or `paths[1]: expected string, got
  integer`.

The agent reaches tools through `lupo_agent::ToolExecutor`. The CLI adapts a
`ToolRegistry` with `builtins::RegistryExecutor`, which builds the `ToolContext`
(cwd + cancel token) and maps `ToolResult` to `ToolOutcome`.

## Built-in tools

Paths resolve against `ToolContext.cwd` (relative → cwd, absolute → as-is). All
schemas are strict (`additionalProperties: false`).

| Tool | Arguments | Notes |
|---|---|---|
| `read` | `path`, `offset?`, `limit?` | text files; optional line slice |
| `write` | `path`, `content` | creates parent directories |
| `edit` | `path`, `old_string`, `new_string`, `replace_all?` | exact replacement; rejects empty/missing/ambiguous matches |
| `ls` | `path?` | sorted; directories end in `/`; files show size in bytes |
| `grep` | `pattern`, `path?`, `glob?`, `ignore_case?`, `max_results?` | regex; `path:line: text`; skips hidden dirs and `node_modules`/`target`; cap 200 |
| `find` | `pattern`, `path?`, `max_results?` | glob (`**/*.rs`); sorted relative paths; cap 200 |
| `bash` | `command`, `timeout_secs?` | `bash -c` / `cmd /C`; combined output; 64 KiB truncation; cancel-aware |
| `skill` | `name`, `arguments?` | loads a `SKILL.md` body (see `builtin:skills`); read-only |
| `web_fetch` | `url`, `raw?` | fetches a URL; HTML becomes text; 200 KiB cap (see `builtin:web`) |
| `web_search` | `query`, `count?` | Brave or SearXNG; registered only when `[web.search]` is set; `endpoint` overrides the default URL (a SearXNG instance's address); `count` is applied client-side for SearXNG, which has no request-level limit |

`find` folds glob search (there is no separate `glob` tool — see
[decisions.md](decisions.md#id-15-built-in-find-folds-glob)).

## Adding a tool

1. Implement `Tool` (a `ToolDefinition` with a JSON Schema, and `execute`).
2. Register it: either in `tools::builtin_tools()` (first-party) or from a
   plugin via `PluginApi::register_tool`.

## Permissions

`builtin:permissions` gates every tool call through `beforeToolCall`. Rules are
`Tool` or `Tool(specifier)` (tool names compare case-insensitively, so `Bash`
matches `bash`); `deny` beats `allow` beats `ask`, and an unmatched call falls
back to the mode. An `ask` verdict prompts for approval in the TUI (and blocks
when no approver is present). See [plugin-system.md](plugin-system.md) and
[decisions.md](decisions.md#id-18-interactive-approval-flows-through-the-agent).

## Not yet implemented

- Deferred/codemode exposure and a `tool_search`/`codemode` tool.
- Editing tools do not return structured diffs (see
  [decisions.md](decisions.md#id-6-diff-rendering-comes-from-structured-tool-details)).
- `read` size caps, binary detection, and image support.
- `.gitignore`-aware search.
