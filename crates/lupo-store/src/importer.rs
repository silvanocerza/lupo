//! Import a Pi session JSONL file into the store.
//!
//! The first line is a session header; the rest are tree entries. Message
//! entries are decoded into core messages (string content is normalized to a
//! text block), the entry kinds we model are stored in their tables, and
//! anything else is preserved as opaque custom data so nothing is lost.

use std::path::Path;

use lupo_core::{ContentBlock, Message};
use serde_json::{Value, json};

use crate::{Store, StoreError, new_id, now_iso};

/// The result of an import.
#[derive(Debug, Clone, PartialEq)]
pub struct ImportOutcome {
    /// The imported session id (from the file header).
    pub session_id: String,
    /// The number of entries imported.
    pub entries: usize,
}

/// Errors from importing a session.
#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    /// The file could not be read.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    /// A line was not valid JSON.
    #[error("line {line}: {source}")]
    Json {
        line: usize,
        source: serde_json::Error,
    },
    /// A database operation failed.
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    /// The store rejected a write.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// The file had no header line.
    #[error("session file has no header line")]
    MissingHeader,
    /// The first line was not a session header.
    #[error("first line is not a session header")]
    NotASession,
}

impl Store {
    /// Import a Pi session file, replacing any existing session with that id.
    pub async fn import_pi_session(&self, path: &Path) -> Result<ImportOutcome, ImportError> {
        let contents = std::fs::read_to_string(path)?;
        let mut lines = contents
            .lines()
            .enumerate()
            .filter(|(_, line)| !line.trim().is_empty());

        let Some((_, header_line)) = lines.next() else {
            return Err(ImportError::MissingHeader);
        };
        let header: Value = serde_json::from_str(header_line)
            .map_err(|source| ImportError::Json { line: 1, source })?;
        if header.get("type").and_then(Value::as_str) != Some("session") {
            return Err(ImportError::NotASession);
        }

        let session_id = header
            .get("id")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(new_id);
        let cwd = header.get("cwd").and_then(Value::as_str).unwrap_or("");
        let parent = header.get("parentSession").and_then(Value::as_str);
        let created = header
            .get("timestamp")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(now_iso);
        let version = header.get("version").and_then(Value::as_i64).unwrap_or(3);

        // Re-import is idempotent: drop any previously imported session.
        sqlx::query("DELETE FROM sessions WHERE id = ?")
            .bind(&session_id)
            .execute(self.pool())
            .await?;
        sqlx::query(
            "INSERT INTO sessions (id, cwd, parent_session_id, version, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(&session_id)
        .bind(cwd)
        .bind(parent)
        .bind(version)
        .bind(&created)
        .bind(&created)
        .execute(self.pool())
        .await?;

        let mut seq = 0i64;
        let mut count = 0usize;
        let mut active_leaf: Option<String> = None;

        for (index, line) in lines {
            let number = index + 1;
            let value: Value = serde_json::from_str(line).map_err(|source| ImportError::Json {
                line: number,
                source,
            })?;
            let kind = value
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let id = value
                .get("id")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(new_id);
            let parent_id = value
                .get("parentId")
                .and_then(Value::as_str)
                .map(str::to_string);
            let created = value
                .get("timestamp")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(now_iso);

            let message = if kind == "message" {
                value
                    .get("message")
                    .cloned()
                    .map(normalize_message)
                    .and_then(|message| serde_json::from_value::<Message>(message).ok())
            } else {
                None
            };
            let stored_kind = if kind == "message" && message.is_none() {
                "custom"
            } else {
                kind
            };

            seq += 1;
            self.insert_entry_row(
                &session_id,
                &id,
                parent_id.as_deref(),
                stored_kind,
                &created,
                seq,
            )
            .await?;

            match (kind, message) {
                ("message", Some(message)) => {
                    self.insert_message_rows(&session_id, &id, &message).await?;
                }
                ("message", None) => {
                    let raw = value
                        .get("message")
                        .cloned()
                        .unwrap_or(Value::Null)
                        .to_string();
                    self.insert_custom_row(&id, "pi.message", &raw).await?;
                }
                _ => self.insert_detail(&session_id, &id, kind, &value).await?,
            }

            active_leaf = Some(id);
            count += 1;
        }

        if let Some(leaf) = active_leaf {
            self.set_active_leaf(&session_id, Some(&leaf)).await?;
        }
        Ok(ImportOutcome {
            session_id,
            entries: count,
        })
    }

    async fn insert_entry_row(
        &self,
        session: &str,
        id: &str,
        parent: Option<&str>,
        kind: &str,
        created: &str,
        seq: i64,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO entries (id, session_id, parent_id, kind, created_at, seq) \
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(id)
        .bind(session)
        .bind(parent)
        .bind(kind)
        .bind(created)
        .bind(seq)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    async fn insert_custom_row(
        &self,
        id: &str,
        custom_type: &str,
        data: &str,
    ) -> Result<(), StoreError> {
        sqlx::query("INSERT INTO custom_entries (entry_id, custom_type, data) VALUES (?, ?, ?)")
            .bind(id)
            .bind(custom_type)
            .bind(data)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    async fn insert_detail(
        &self,
        session: &str,
        id: &str,
        kind: &str,
        value: &Value,
    ) -> Result<(), ImportError> {
        match kind {
            "model_change" => {
                sqlx::query(
                    "INSERT INTO model_changes (entry_id, provider, model_id) VALUES (?, ?, ?)",
                )
                .bind(id)
                .bind(value.get("provider").and_then(Value::as_str).unwrap_or(""))
                .bind(value.get("modelId").and_then(Value::as_str).unwrap_or(""))
                .execute(self.pool())
                .await?;
            }
            "thinking_level_change" => {
                sqlx::query(
                    "INSERT INTO thinking_level_changes (entry_id, thinking_level) VALUES (?, ?)",
                )
                .bind(id)
                .bind(
                    value
                        .get("thinkingLevel")
                        .and_then(Value::as_str)
                        .unwrap_or(""),
                )
                .execute(self.pool())
                .await?;
            }
            "context_edit" => {
                let replacement = value
                    .get("replacement")
                    .filter(|replacement| !replacement.is_null())
                    .map(Value::to_string);
                sqlx::query(
                    "INSERT INTO context_edits (entry_id, target_id, replacement) VALUES (?, ?, ?)",
                )
                .bind(id)
                .bind(value.get("targetId").and_then(Value::as_str).unwrap_or(""))
                .bind(replacement)
                .execute(self.pool())
                .await?;
            }
            "compaction" | "branch_summary" => {
                sqlx::query(
                    "INSERT INTO summaries \
                     (entry_id, kind, summary, from_id, tokens_before, first_kept_entry_id, checkpoint) \
                     VALUES (?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(id)
                .bind(kind)
                .bind(value.get("summary").and_then(Value::as_str).unwrap_or(""))
                .bind(value.get("fromId").and_then(Value::as_str))
                .bind(value.get("tokensBefore").and_then(Value::as_i64))
                .bind(value.get("firstKeptEntryId").and_then(Value::as_str))
                .bind(
                    value
                        .get("systemMessage")
                        .filter(|message| !message.is_null())
                        .map(Value::to_string),
                )
                .execute(self.pool())
                .await?;
            }
            "custom" => {
                let custom_type = value
                    .get("customType")
                    .and_then(Value::as_str)
                    .unwrap_or("custom");
                let data = value.get("data").map(Value::to_string).unwrap_or_default();
                self.insert_custom_row(id, custom_type, &data).await?;
            }
            "custom_message" => {
                sqlx::query(
                    "INSERT INTO custom_messages (entry_id, custom_type, display, details) \
                     VALUES (?, ?, ?, ?)",
                )
                .bind(id)
                .bind(
                    value
                        .get("customType")
                        .and_then(Value::as_str)
                        .unwrap_or("custom"),
                )
                .bind(
                    value
                        .get("display")
                        .and_then(Value::as_bool)
                        .unwrap_or(true) as i64,
                )
                .bind(
                    value
                        .get("details")
                        .filter(|details| !details.is_null())
                        .map(Value::to_string),
                )
                .execute(self.pool())
                .await?;
                for (position, block) in
                    content_blocks(value.get("content")).into_iter().enumerate()
                {
                    self.insert_block(id, position as i64, &block).await?;
                }
            }
            "label" => {
                sqlx::query("INSERT INTO labels (entry_id, target_id, label) VALUES (?, ?, ?)")
                    .bind(id)
                    .bind(value.get("targetId").and_then(Value::as_str).unwrap_or(""))
                    .bind(value.get("label").and_then(Value::as_str))
                    .execute(self.pool())
                    .await?;
            }
            "session_info" => {
                sqlx::query("INSERT INTO session_infos (entry_id, name) VALUES (?, ?)")
                    .bind(id)
                    .bind(value.get("name").and_then(Value::as_str))
                    .execute(self.pool())
                    .await?;
            }
            "usage" => {
                self.insert_usage_value(session, id, value).await?;
            }
            other => {
                tracing::warn!(kind = other, "preserving unsupported entry as custom data");
                self.insert_custom_row(id, &format!("pi.{other}"), &value.to_string())
                    .await?;
            }
        }
        Ok(())
    }

    async fn insert_usage_value(
        &self,
        session: &str,
        id: &str,
        value: &Value,
    ) -> Result<(), StoreError> {
        let usage = value.get("usage").cloned().unwrap_or(Value::Null);
        let number = |key: &str| usage.get(key).and_then(Value::as_i64).unwrap_or(0);
        let cost = |key: &str| {
            usage
                .get("cost")
                .and_then(|cost| cost.get(key))
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
        };
        sqlx::query(
            "INSERT INTO usage (id, session_id, entry_id, kind, provider, model, input_tokens, \
             output_tokens, cache_read, cache_write, cache_write_1h, reasoning, total_tokens, \
             cost_input, cost_output, cost_cache_read, cost_cache_write, cost_total, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(new_id())
        .bind(session)
        .bind(id)
        .bind(value.get("kind").and_then(Value::as_str).unwrap_or("usage"))
        .bind(value.get("provider").and_then(Value::as_str))
        .bind(value.get("model").and_then(Value::as_str))
        .bind(number("input"))
        .bind(number("output"))
        .bind(number("cacheRead"))
        .bind(number("cacheWrite"))
        .bind(usage.get("cacheWrite1h").and_then(Value::as_i64))
        .bind(usage.get("reasoning").and_then(Value::as_i64))
        .bind(number("totalTokens"))
        .bind(cost("input"))
        .bind(cost("output"))
        .bind(cost("cacheRead"))
        .bind(cost("cacheWrite"))
        .bind(cost("total"))
        .bind(now_iso())
        .execute(self.pool())
        .await?;
        Ok(())
    }
}

/// Pi allows message content to be a bare string; normalize it to a text block.
fn normalize_message(mut value: Value) -> Value {
    if let Some(object) = value.as_object_mut()
        && let Some(Value::String(text)) = object.get("content").cloned()
    {
        object.insert("content".into(), json!([{ "type": "text", "text": text }]));
    }
    value
}

/// Parse a `content` field (a string or a block array) into content blocks.
fn content_blocks(content: Option<&Value>) -> Vec<ContentBlock> {
    match content {
        Some(Value::String(text)) => vec![ContentBlock::text(text.clone())],
        Some(array @ Value::Array(_)) => serde_json::from_value(array.clone()).unwrap_or_default(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SESSION: &str = r#"{"type":"session","version":3,"id":"sess-1","timestamp":"2024-12-03T14:00:00.000Z","cwd":"/work"}
{"type":"message","id":"e1","parentId":null,"timestamp":"2024-12-03T14:00:01.000Z","message":{"role":"user","content":"Hello","timestamp":1733234401000}}
{"type":"message","id":"e2","parentId":"e1","timestamp":"2024-12-03T14:00:02.000Z","message":{"role":"assistant","content":[{"type":"text","text":"Hi!"}],"api":"anthropic-messages","provider":"anthropic","model":"claude","usage":{"input":10,"output":2,"totalTokens":12},"stopReason":"stop","timestamp":1733234402000}}
{"type":"model_change","id":"e3","parentId":"e2","timestamp":"2024-12-03T14:00:03.000Z","provider":"openai","modelId":"gpt-4o"}
{"type":"custom","id":"e4","parentId":"e3","timestamp":"2024-12-03T14:00:04.000Z","customType":"note","data":{"x":1}}"#;

    #[tokio::test]
    async fn imports_a_pi_session() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        std::fs::write(&path, SESSION).unwrap();
        let store = Store::open(&dir.path().join("sessions.db")).await.unwrap();

        let outcome = store.import_pi_session(&path).await.unwrap();
        assert_eq!(outcome.session_id, "sess-1");
        assert_eq!(outcome.entries, 4);

        let session = store.get_session("sess-1").await.unwrap().unwrap();
        assert_eq!(session.cwd, "/work");
        assert_eq!(session.active_leaf_id.as_deref(), Some("e4"));

        // The two message entries make up the context.
        let messages = store.context("sess-1").await.unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].role(), "user");
        assert_eq!(messages[0].content()[0].as_text(), Some("Hello"));
        assert_eq!(messages[1].role(), "assistant");
        assert_eq!(messages[1].content()[0].as_text(), Some("Hi!"));

        // Custom data was preserved.
        let data: String =
            sqlx::query_scalar("SELECT data FROM custom_entries WHERE entry_id = 'e4'")
                .fetch_one(store.pool())
                .await
                .unwrap();
        assert!(data.contains("\"x\":1"));
    }

    #[tokio::test]
    async fn reimport_replaces_the_session() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        std::fs::write(&path, SESSION).unwrap();
        let store = Store::open(&dir.path().join("sessions.db")).await.unwrap();

        store.import_pi_session(&path).await.unwrap();
        store.import_pi_session(&path).await.unwrap();
        assert_eq!(store.list_sessions().await.unwrap().len(), 1);
        let count: i64 =
            sqlx::query_scalar("SELECT count(*) FROM entries WHERE session_id = 'sess-1'")
                .fetch_one(store.pool())
                .await
                .unwrap();
        assert_eq!(count, 4);
    }
}
