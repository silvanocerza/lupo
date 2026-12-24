# MCP (Model Context Protocol)

`builtin:mcp` connects Lupo to [MCP](https://modelcontextprotocol.io) servers and
exposes their tools to the model. It is a built-in plugin, so it can be disabled
like any other (see [plugin-system.md](plugin-system.md)).

## Configure a server

Servers live in `settings.toml` under `[mcp.servers.<name>]`.

**Stdio** — a local process:

```toml
[mcp.servers.filesystem]
command = "npx"
args = ["-y", "@modelcontextprotocol/server-filesystem", "/tmp"]
exposure = "direct"
```

**Streamable HTTP** — a remote endpoint:

```toml
[mcp.servers.remote]
url = "https://example.com/mcp"
headers = { Authorization = "Bearer ${TOKEN}" }
```

`${VAR}` is expanded from the environment in `url`, `env`, and header values.
Only the braced form is expanded, so a literal `$` in a command or argument is
left alone; an unset variable is left as written and logged as a warning.

`command` and `url` are mutually exclusive. A server with neither, with both, or
with `enabled = false` is skipped with a warning. Stdio servers run in the
session's working directory.

## Tools

Each remote tool is registered as **`mcp__<server>__<tool>`** (Claude Code's
naming). Characters outside `[A-Za-z0-9_-]` become `_`, and a name longer than 64
characters is truncated and given a short digest, because providers cap tool
names at 64 characters.

Only `exposure = "direct"` tools are declared to the model today. `deferred`,
`codemode`, and `hidden` register the tool but nothing loads it yet, so leave the
default until those surfaces exist.

MCP tools follow the normal permission rules (`builtin:permissions`); under the
default mode they ask before running.

## Protocol

Lupo is a **dual-era** client:

- **Modern** (`2026-07-28`): there is no handshake. Every request carries its
  version in `_meta["io.modelcontextprotocol/protocolVersion"]`, alongside
  `clientInfo` and `clientCapabilities`, and HTTP adds a matching
  `MCP-Protocol-Version` header.
- **Legacy** (`2025-11-25` and earlier): the `initialize` handshake; Lupo sends
  `2025-06-18`.

Lupo probes with `server/discover` first:

| Probe result | Era |
|---|---|
| a `DiscoverResult` listing `2026-07-28` | modern |
| `UnsupportedProtocolVersionError` (`-32022`) | modern — reported, **no** fallback |
| any other error, or a 10-second timeout | legacy — run `initialize` |

The fallback is never keyed to one error code, per the specification.

## Troubleshooting

A server that fails to connect, or to list its tools, is skipped with a warning
rather than failing startup. Warnings go to the rolling log file (see
`Paths::log_file`); set `RUST_LOG=debug` for more detail.

## Not implemented

MCP `resources`, `prompts`, notifications, reconnection, and OAuth are not
handled yet.
