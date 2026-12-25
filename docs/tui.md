# Terminal UI

`lupo-tui` renders the interactive session with ratatui. `lupo_tui::run(input,
events, model, history)` drives it.

## Layout

```
┌─────────────────────────────────────────────┐
│  Lupo  <model>  idle/working…  ↑in ↓out      │  status line (1 row)
├─────────────────────────────────────────────┤
│  › user message                              │
│                                              │  transcript (fills)
│  assistant text (light Markdown)             │
│  ✓ read {"path":"a.txt"}                     │
│     <tool result when expanded>              │  scrollbar drawn over the
│                                              │  right edge when overflowing
├─────────────────────────────────────────────┤
│  Message / Working…                          │  input box (grows)
└─────────────────────────────────────────────┘
```

## Transcript entries

`Entry` is the UI model: `User`, `Assistant`, `Thinking`, `Tool { id, name,
arguments, result, is_error, expanded }`, `Notice`. `Entry::lines()` renders each
to styled `Line`s; assistant text goes through a small Markdown renderer
(`markdown.rs`) handling fenced code, inline code, bold/italic, and headings.

## Rendering pipeline

1. `ensure_layout(width)` produces the wrapped lines. Lines are wrapped by
   `wrap.rs` (unicode-width aware; breaks at spaces, hard-breaks long tokens,
   preserves styles).
2. The wrapped lines are cached **per entry**; only an entry whose content
   changed (or a width change) is recomputed. A flat `Vec<Line>` and per-entry
   row ranges (for click hit-testing) are rebuilt only when needed.
3. `draw` renders exactly the visible slice `flat[start..end]`, where
   `end = start + viewport` and `scroll` is clamped to `total - viewport`.

The scrollbar draws over the rightmost column (rather than reserving it) so the
layout width stays stable — which is what makes the cache effective.

## Input and keys

| Key | Action |
|---|---|
| Enter | submit |
| Shift+Enter | newline |
| Up / Down | recall history (when the input is empty) |
| PageUp / PageDown | scroll the transcript |
| Mouse wheel | scroll |
| Click a tool line | toggle that tool block |
| Ctrl+O | expand all tool output (or collapse all) |
| Esc | interrupt the running turn; quit when idle |

While a **permission prompt** is showing (a tool call needs approval), the next
key answers it: **y / Enter** allow, **n / Esc** deny. The prompt shows the tool,
its arguments, and why approval is needed.

Typing `/` at the start of the input opens a **command completion** list of the
available slash commands; **Up/Down** move the selection, **Tab** completes the
name, and **Enter** runs it.

Commands come from two places: **local** ones the UI provides (`/quit`, `/stop`,
and `/compact` which asks the worker to compact the history) and **prompt** ones
contributed by plugins (`builtin:commands` Markdown templates, `/skill:<name>`)
which are expanded and submitted. See [plugin-system.md](plugin-system.md) and
[decisions.md](decisions.md#id-22-local-commands-run-in-the-ui-without-a-model-call).

## Interrupting a turn

**Esc** (or `/stop`) while the agent is running aborts the turn in flight instead
of quitting: the UI sends `Input::Interrupt`, the worker cancels the agent's
token, and the agent stops at the next step (mid-stream or mid-tool) and emits
`AgentEvent::Aborted`. Each turn is armed with a **fresh** token, so an interrupt
never affects the following turn. When the agent is idle, Esc quits as before.

The interrupted turn is **not** persisted — the worker only stores a turn once it
completes, so an interrupt discards it. Persisting turns incrementally is tracked
in [decisions.md](decisions.md#id-30-interrupting-a-turn-is-separate-from-quitting).

Mouse capture is enabled while running. Keys and mouse events are read on a
background thread and forwarded to the async loop.

## Resuming

`run` takes `history: Vec<Message>` and calls `App::load_history`, which rebuilds
the transcript from stored messages (user text, assistant blocks, tool calls with
their results attached by id). System messages are not shown. New turns append
live from `AgentEvent`s.

## Status bar

`Lupo`, the model label, busy/idle, and accumulated token usage (`↑in ↓out`),
tracked from `AgentEvent::Usage`.

## UI extensibility

Planned but **not implemented**: a `lupo-ui` crate defining renderer traits
(`MessageRenderer`, `EntryRenderer`, `ToolRenderer`, `MarkdownTransformer`,
`StatusItem`), registered via `PluginApi::register_*` and consumed by the TUI
with built-in defaults. This works for **in-process plugins only** — out-of-process
plugins cannot draw UI (there is no widget protocol); themes cover the rest.
Decided against for now; revisit later.

## Limitations / parked polish

- Per-entry mouse collapse works for tool blocks only.
- No selection/copy.
- The status bar does not show the session id or cost.
- No slash-command completion (commands are not wired yet).
- Structure is not yet plugin-extensible (see above).
