-- Normalized session store.
--
-- A session is a tree of typed entries linked by id/parent_id; each entry's
-- type-specific fields live in a dedicated table keyed by entry_id. Only
-- inherently schemaless payloads (tool arguments, extension data, tool details)
-- are stored as JSON text.

CREATE TABLE sessions (
    id                TEXT PRIMARY KEY,
    name              TEXT,
    cwd               TEXT NOT NULL,
    parent_session_id TEXT REFERENCES sessions(id),
    active_leaf_id    TEXT,
    version           INTEGER NOT NULL DEFAULT 1,
    created_at        TEXT NOT NULL,
    updated_at        TEXT NOT NULL
);

CREATE TABLE entries (
    id         TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    parent_id  TEXT REFERENCES entries(id),
    kind       TEXT NOT NULL,
    created_at TEXT NOT NULL,
    seq        INTEGER NOT NULL
);
CREATE INDEX entries_session_parent ON entries(session_id, parent_id);
CREATE INDEX entries_session_seq ON entries(session_id, seq);
CREATE INDEX entries_kind ON entries(kind);

CREATE TABLE messages (
    entry_id     TEXT PRIMARY KEY REFERENCES entries(id) ON DELETE CASCADE,
    role         TEXT NOT NULL,
    timestamp_ms INTEGER NOT NULL
);

CREATE TABLE assistant_meta (
    entry_id                TEXT PRIMARY KEY REFERENCES entries(id) ON DELETE CASCADE,
    api                     TEXT,
    provider                TEXT,
    model                   TEXT,
    response_model          TEXT,
    response_id             TEXT,
    provider_thinking_level TEXT,
    thinking_level          TEXT,
    stop_reason             TEXT,
    error_message           TEXT,
    raw_stop_reason         TEXT,
    end_turn                INTEGER
);

CREATE TABLE tool_results (
    entry_id     TEXT PRIMARY KEY REFERENCES entries(id) ON DELETE CASCADE,
    tool_call_id TEXT NOT NULL,
    tool_name    TEXT NOT NULL,
    is_error     INTEGER NOT NULL,
    usage_id     TEXT REFERENCES usage(id),
    nested_calls TEXT
);
CREATE INDEX tool_results_call ON tool_results(tool_call_id);

CREATE TABLE bash_executions (
    entry_id            TEXT PRIMARY KEY REFERENCES entries(id) ON DELETE CASCADE,
    command             TEXT NOT NULL,
    output              TEXT NOT NULL,
    exit_code           INTEGER,
    cancelled           INTEGER NOT NULL,
    truncated           INTEGER NOT NULL,
    full_output_path    TEXT,
    full_output_error   TEXT,
    exclude_from_context INTEGER
);

CREATE TABLE custom_messages (
    entry_id    TEXT PRIMARY KEY REFERENCES entries(id) ON DELETE CASCADE,
    custom_type TEXT NOT NULL,
    display     INTEGER NOT NULL,
    details     TEXT
);

CREATE TABLE summaries (
    entry_id            TEXT PRIMARY KEY REFERENCES entries(id) ON DELETE CASCADE,
    kind                TEXT NOT NULL,
    summary             TEXT NOT NULL,
    from_id             TEXT,
    tokens_before       INTEGER,
    first_kept_entry_id TEXT,
    checkpoint          TEXT,
    details             TEXT,
    from_hook           INTEGER
);

CREATE TABLE content_blocks (
    id                INTEGER PRIMARY KEY AUTOINCREMENT,
    entry_id          TEXT NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
    position          INTEGER NOT NULL,
    block_type        TEXT NOT NULL,
    text              TEXT,
    image_data        TEXT,
    mime_type         TEXT,
    thinking          TEXT,
    thinking_signature TEXT,
    redacted          INTEGER,
    tool_call_id      TEXT,
    tool_name         TEXT,
    tool_arguments    TEXT,
    thought_signature TEXT,
    namespace         TEXT
);
CREATE INDEX content_blocks_entry ON content_blocks(entry_id, position);

CREATE TABLE model_changes (
    entry_id TEXT PRIMARY KEY REFERENCES entries(id) ON DELETE CASCADE,
    provider TEXT NOT NULL,
    model_id TEXT NOT NULL
);

CREATE TABLE thinking_level_changes (
    entry_id       TEXT PRIMARY KEY REFERENCES entries(id) ON DELETE CASCADE,
    thinking_level TEXT NOT NULL
);

CREATE TABLE context_edits (
    entry_id    TEXT PRIMARY KEY REFERENCES entries(id) ON DELETE CASCADE,
    target_id   TEXT NOT NULL,
    replacement TEXT
);

CREATE TABLE custom_entries (
    entry_id    TEXT PRIMARY KEY REFERENCES entries(id) ON DELETE CASCADE,
    custom_type TEXT NOT NULL,
    data        TEXT
);

CREATE TABLE labels (
    entry_id  TEXT PRIMARY KEY REFERENCES entries(id) ON DELETE CASCADE,
    target_id TEXT NOT NULL,
    label     TEXT
);

CREATE TABLE session_infos (
    entry_id TEXT PRIMARY KEY REFERENCES entries(id) ON DELETE CASCADE,
    name     TEXT
);

CREATE TABLE prompt_sections (
    entry_id TEXT NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
    name     TEXT NOT NULL,
    content  TEXT,
    PRIMARY KEY (entry_id, name)
);

CREATE TABLE entry_tools (
    entry_id    TEXT NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
    direction   TEXT NOT NULL,
    name        TEXT NOT NULL,
    description TEXT,
    parameters  TEXT,
    PRIMARY KEY (entry_id, direction, name)
);

CREATE TABLE usage (
    id              TEXT PRIMARY KEY,
    session_id      TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    entry_id        TEXT REFERENCES entries(id),
    kind            TEXT NOT NULL,
    note            TEXT,
    provider        TEXT,
    model           TEXT,
    input_tokens    INTEGER NOT NULL DEFAULT 0,
    output_tokens   INTEGER NOT NULL DEFAULT 0,
    cache_read      INTEGER NOT NULL DEFAULT 0,
    cache_write     INTEGER NOT NULL DEFAULT 0,
    cache_write_1h  INTEGER,
    reasoning       INTEGER,
    total_tokens    INTEGER NOT NULL DEFAULT 0,
    cost_input      REAL NOT NULL DEFAULT 0,
    cost_output     REAL NOT NULL DEFAULT 0,
    cost_cache_read REAL NOT NULL DEFAULT 0,
    cost_cache_write REAL NOT NULL DEFAULT 0,
    cost_total      REAL NOT NULL DEFAULT 0,
    created_at      TEXT NOT NULL
);
CREATE INDEX usage_session ON usage(session_id);
