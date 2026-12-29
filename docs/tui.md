# Terminal UI

`lupo-tui` renders the interactive session with ratatui. `lupo_tui::run(input,
events, approvals, context, history, commands)` drives it.

## Modules

| Module | Contents |
|---|---|
| `lib.rs` | `run`, `Input`, `Context`, `CommandInfo`, `detect_branch` |
| `app.rs` | the `App` state, key handling, layout, and the draw loop |
| `entry.rs` | transcript entries and their line rendering |
| `status.rs` | the two-row status bar |
| `selection.rs` | transcript selection and the OSC 52 clipboard |
| `format.rs` | shared helpers: `justify`, `compact`, `elapsed`, session ids |
| `markdown.rs`, `wrap.rs` | light Markdown, and unicode-width-aware wrapping |

## Layout

```
┌──────────────────────────────────────────────┐
│  › user message                              │
│                                              │  transcript (fills)
│  assistant text (light Markdown)             │
│  ✓ read {"path":"a.txt"}                     │
│     <tool result when expanded>              │  scrollbar drawn over the
│                                              │  right edge when overflowing
├──────────────────────────────────────────────┤
│           ↓ Jump to new messages (Click)     │  jump button (only when
│                                              │  scrolled away from the bottom)
├──────────────────────────────────────────────┤
│  type a message…                             │  input box: top and bottom
│                                              │  borders only, one row tall
│                                              │  and growing with the text
├──────────────────────────────────────────────┤
│ Lupo  ~/work/lupo (main) 2bad794e            │  status bar, row 1: where
│             deepseek/v4 • high               │    (left) and which model
│ ↑7.1M ↓1.2M R3.5M CH49.3% $7.113 6.1%/1.0M   │  status bar, row 2: usage and
│              (auto)              working… 12s│    window (left), state (right)
└──────────────────────────────────────────────┘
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

### Following output

The view **follows new output while it is at the bottom, and stops following the
moment you scroll up**. Scrolling back to the bottom resumes following. This is
what Pi and Claude do, and it is what makes a running turn readable: you can scroll
back through earlier output while the model is still streaming.

Follow was previously re-engaged on *every* agent event, so each streamed delta
pulled the view back down and scrolling during a run was impossible. Follow is now
only set when you do something that expects it: submitting a message, answering a
permission prompt, running a local command, or the history being replaced
wholesale by `load_history`.

While the view is scrolled away, a **button** is shown on its own row directly
above the input, centered, as Claude does. Its wording depends on whether anything
is waiting:

| State | Label |
|---|---|
| nothing arrived | `↓ Jump to bottom (Click)` |
| one message arrived | `↓ Jump to new message (Click)` |
| several arrived | `↓ Jump to new messages (Click)` |

**Click** the button, or press **End**, to jump to the bottom and resume
following. The button is shown for a plain scroll too, not only when messages
arrive — the way back down should not require new output to appear.

Two details worth knowing:

- the resumed-follow check compares against the **new** bottom, so if content
  shrank (a tool block collapsing above you), still being at the maximum scroll
  counts as being at the bottom;
- a **selection** is anchored to absolute transcript rows, so it moves with the
  content instead of blocking it.

## Input and keys

| Key | Action |
|---|---|
| Enter | submit |
| Shift+Enter | newline |
| Up / Down | recall history (when the input is empty) |
| PageUp / PageDown | scroll the transcript |
| End | jump to the newest output (resumes following) |
| Click the jump button | jump to the newest output |
| Mouse wheel | scroll |
| Drag across the transcript | select text |
| Ctrl+C / Ctrl+Shift+C | copy the selection to the clipboard |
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

## Selecting and copying

Mouse capture is on — it is what makes wheel scrolling and click-to-collapse work
— so the terminal cannot run its own selection. Selecting therefore happens in the
app: **drag** across the transcript to select, and **Ctrl+C** (or Ctrl+Shift+C, in
terminals that intercept the former) copies it. A press with no drag is still a
click, so tool blocks keep toggling as before.

The copy goes over **OSC 52**, not an OS clipboard library: it needs no
dependency, works over SSH, and is understood by every current terminal. The
sequence is written after the draw rather than during it, so it never interleaves
with the renderer.

Note this means the terminal's own `Shift`+drag (or `Alt`+drag, depending on the
emulator) is still the way to copy output the app does not show — such as the
final screen after Lupo exits.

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

Two rows; each row has a left and a right half, pushed apart by a gap that is
dropped when the row is too narrow.

**Row 1** — *Lupo*, the **working directory** (home abbreviated to `~`), the
**git branch** in parentheses, a **non-default permission mode**, and the short
**session id**; on the right, `provider/model` and, when reasoning is on, the
**thinking level**.

The branch is read from `.git/HEAD` — one file read, no git process — and is
omitted outside a checkout or on a detached HEAD. `default` is the norm so it
stays silent.

**Row 2** — cumulative usage and the context gauge, then run state on the right:

| Field | Meaning |
|---|---|
| `↑in` `↓out` | cumulative prompt and completion tokens |
| `R` | tokens served from the prompt cache (`cache_read`) |
| `CH` | cache hit rate, `cache_read / input` — a high rate is cheap |
| `$` | cumulative cost |
| `6.1%/1.0M` | the **last request's** prompt tokens against the model's context window, turning yellow as the compaction threshold approaches |
| `(auto)` | the next compaction is automatic; `(manual)` past the threshold, where only `/compact` will do it |
| `working… 12s` | the running turn and its elapsed time |

On resume the bar is seeded from the store rather than starting at zero:
`Store::session_usage` supplies the token and cost totals, and
`Store::last_context_tokens` the gauge. The two are deliberately different
figures — the totals accumulate over every request, while the gauge reads the
most recent one, since *that* is how full the window is. Usage totals cover the
whole session, not just the active branch, because it is spend already incurred.

`lupo_tui::Context` carries these session facts from the CLI; the usage half
accumulates from `AgentEvent::Usage` as the session runs.

## UI extensibility

Planned but **not implemented**: a `lupo-ui` crate defining renderer traits
(`MessageRenderer`, `EntryRenderer`, `ToolRenderer`, `MarkdownTransformer`,
`StatusItem`), registered via `PluginApi::register_*` and consumed by the TUI
with built-in defaults. This works for **in-process plugins only** — out-of-process
plugins cannot draw UI (there is no widget protocol); themes cover the rest.
Decided against for now; revisit later.

## Limitations / parked polish

- Per-entry mouse collapse works for tool blocks only.
- The status bar does not show which tool is running or how far into a turn the
  agent is; the turn counter the agent already tracks is dropped before it
  reaches the UI (`AgentEvent::TurnStart` carries no number).
- Structure is not yet plugin-extensible (see above).
