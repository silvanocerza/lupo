# Sessions

Sessions are stored in SQLite via `sqlx` (`lupo-store`). The database lives at
`<data>/lupo/sessions.db` (`$XDG_DATA_HOME`, else the OS standard directory).

## Model

A session is a **tree of typed entries**. Each entry has an `id`, a `parent_id`,
a `kind`, and a per-session `seq`. The session records its `active_leaf_id`; the
path from that leaf to the root is the **active branch**, which supplies history
for the next model request.

## Schema (`migrations/0001_init.sql`)

Fully normalized: a base `entries` table plus one detail table per kind, keyed by
`entry_id`. Only inherently schemaless payloads (tool arguments, extension data)
are JSON text.

| Table | Holds |
|---|---|
| `sessions` | id, name, cwd, parent_session_id, active_leaf_id, version, timestamps |
| `entries` | the tree: id, session_id, parent_id, kind, created_at, seq |
| `messages` | role + timestamp for message entries |
| `assistant_meta` | provider, model, stop_reason, … |
| `tool_results` | tool_call_id, tool_name, is_error, usage_id |
| `bash_executions` | command, output, exit_code, … (not written yet) |
| `custom_messages` | extension messages (custom_type, display, details) |
| `summaries` | branch_summary / compaction: summary, tokens_before, first_kept_entry_id, checkpoint |
| `content_blocks` | text/image/thinking/toolCall blocks, ordered by position |
| `model_changes`, `thinking_level_changes` | session settings changes |
| `context_edits` | target_id + replacement (nullable) |
| `custom_entries` | opaque extension state and preserved imports |
| `labels`, `session_infos` | bookmarks, session name |
| `prompt_sections`, `entry_tools` | prompt/tool checkpoints (not written yet) |
| `usage` | per-entry token/cost accounting |

`entries.kind` values: `message`, `model_change`, `thinking_level_change`,
`usage`, `compaction`, `context_edit`, `branch_summary`, `custom`,
`custom_message`, `label`, `session_info`.

## API (`Store`)

| Method | Purpose |
|---|---|
| `open(path)` | create/open the DB and run migrations |
| `create_session(cwd, parent)` | new session |
| `get_session(id)` / `list_sessions()` | read sessions |
| `set_session_name(id, name)` | set/clear the display name |
| `set_active_leaf(session, entry)` | move the branch tip |
| `append_message(session, parent, &Message)` | store a message (and role detail + usage), advance the leaf |
| `session_usage(session)` | token/cost totals recorded for the session (all branches) |
| `last_context_tokens(session)` | the prompt size of the most recent request on the active branch |
| `load_message(entry_id)` | reconstruct a `Message` |
| `branch(session)` | the active branch's messages (`StoredMessage`) |
| `context(session)` | the **model-visible** messages (compaction/edit aware) |
| `add_compaction(...)` / `add_context_edit(...)` | write those entries |
| `delete_session(id)` | delete a session and its entries (refuses a session with forks) |
| `import_pi_session(path)` | import a Pi JSONL session |

## Context building

`Store::context(session)` walks the active branch and:

- **Compaction**: if a `compaction` entry is on the branch, the result starts
  with a `system` message holding the summary; then it keeps message entries from
  `first_kept_entry_id` up to the compaction (dropping system messages, which the
  summary folds in) and everything after.
- **Context edits**: the latest `context_edit` per target (by `seq`) wins — a
  `NULL` replacement omits the target, a string or content array replaces it.
- Non-message entries produce nothing.

Entry kinds `bash_execution` and prompt/tool checkpoints are in the schema but
not yet written by the current code.

## Pi importer

`Store::import_pi_session(path)` reads a Pi JSONL file:

- the `type: "session"` header becomes a `sessions` row; re-importing the same
  id replaces it (idempotent);
- entries keep their Pi `id`/`parentId`/`timestamp`/`type`; the active leaf is
  the last entry;
- **messages** are decoded into core messages (string `content` is normalized to
  a text block); unknown roles are preserved as custom data;
- modeled kinds map to their tables; anything else is preserved as custom data
  with `custom_type = "pi.<kind>"`.

## CLI

```sh
lupo                          # new session for the cwd
lupo --continue               # resume the most recent session for the cwd
lupo --resume <id>            # resume a session by id
lupo --sessions               # list sessions and exit
lupo --delete <id>            # delete a session and exit
lupo --import-pi <path>       # import a .jsonl file or a directory of them
lupo --import-pi ~/.pi/agent/sessions
```

When resuming, the TUI is seeded with `Store::context(session)` (see
[tui.md](tui.md#resuming)) and the agent continues from that history. Each turn's
new messages are persisted after the run.

Compaction is persisted, not just in memory: the worker calls `Store::compact`
(see `add_compaction`), which appends a `compaction` entry whose `summaries` row
records the summary and the first kept entry. `context()` already applies it, and
the original entries are left in place.

## Not yet implemented

- Branch navigation (`/tree`, fork/clone) and `bash_execution` entries.
- Token/cost totals surfaced in the UI — the status bar now shows them, so this
  is done; the remaining gap is that nothing shows the *session's* id or name in
  the UI.
- Deleting from the TUI: `--delete` is CLI-only, since the UI has no session
  picker (it knows nothing about other sessions).
