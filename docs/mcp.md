# MCP (Model Context Protocol)

`builtin:mcp` connects Lupo to [MCP](https://modelcontextprotocol.io) servers and
exposes their abilities to the model. It is a built-in plugin, so it can be
disabled like any other (see [plugin-system.md](plugin-system.md)).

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

## Resources and prompts

MCP resources and prompts are **application-driven**, and Lupo has no UI
contribution path yet, so each server also gets two facade tools:

- **`mcp__<server>__resources`** — `{ "action": "list" | "templates" | "read", "uri"? }`.
  A `read` is cached and subscribes to that URI for update notifications.
- **`mcp__<server>__prompts`** — `{ "action": "list" | "get", "name"?, "arguments"? }`.

A resource picker and prompt slash commands will replace these once the TUI can
host plugin contributions (see [roadmap.md](roadmap.md)).

## Subscriptions and notifications

After connecting, Lupo opens `subscriptions/listen` and reacts to what the server
pushes:

| Notification | Effect |
|---|---|
| `notifications/tools/list_changed` | re-lists the tools and reconciles the live registry |
| `notifications/prompts/list_changed` | drops the prompt caches |
| `notifications/resources/list_changed` | drops the resource lists |
| `notifications/resources/updated` | drops that resource's cached contents |

Notifications are correlated by `_meta["io.modelcontextprotocol/subscriptionId"]`.
Reading a resource widens the filter and re-opens the stream (the old one is
cancelled on stdio; on HTTP it may linger until the server closes it).

## Reconnection

If a transport drops, Lupo backs off (1s…32s), reconnects, re-negotiates, refreshes
the tools, and re-opens the subscription. After five consecutive failures it logs
and gives up; the affected tools then report that the server is not running.

## Authorization (HTTP)

An HTTP server that answers `401` is authorized with OAuth 2.1:

1. `WWW-Authenticate: Bearer` gives the protected-resource metadata URL
   (RFC 9728), which names the authorization server.
2. The authorization server's metadata is read from
   `/.well-known/oauth-authorization-server` (RFC 8414) or the OIDC
   `/.well-known/openid-configuration`.
3. A client is registered: a configured `client_id`, or **Dynamic Client
   Registration**. Client ID Metadata Documents are the spec's preferred
   mechanism but need a hosted client-id URL, which Lupo does not have.
4. The browser opens with a PKCE (S256) authorization request on a loopback
   redirect; `state` and `iss` are validated.
5. The code is exchanged for tokens, which are stored at
   `<config>/mcp-oauth/<server>.json` (mode `0600`). Token values are never
   logged.

Relevant settings:

```toml
[mcp.servers.remote]
url = "https://example.com/mcp"
auth = "auto"            # auto (default) | oauth | none
client_id = "…"          # skip dynamic registration
scopes = ["files:read"]  # blank = the challenge or scopes_supported
```

`auth = "auto"` authorizes on the first `401`; `"oauth"` authorizes before the
first request; `"none"` never authorizes. A `401` refreshes the token when a
refresh token exists, otherwise it runs the flow; a `403` with
`error="insufficient_scope"` re-authorizes asking for the challenged scopes plus
the ones already granted.

> **Known limitation:** authorization runs **during plugin init**, so a server
> that needs it blocks the session from starting until the browser flow
> completes. Deferring it (lazily on first `401`, or in the background) is tracked
> in [roadmap.md](roadmap.md).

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

Since Lupo declares no client capabilities, a server may not ask for input via
MRTR; an `input_required` result surfaces as an error.

## Troubleshooting

A server that fails to connect, or to list its tools, is skipped with a warning
rather than failing startup. Warnings go to the rolling log file (see
`Paths::log_file`); set `RUST_LOG=debug` for more detail.

## Not implemented

MCP `resources`/`prompts` have no UI surface (only the facade tools), `deferred`
and `codemode` exposures load nothing, and MCP `roots`/`sampling` are not offered
(both are deprecated in `2026-07-28`).
