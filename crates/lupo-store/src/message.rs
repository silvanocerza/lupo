//! Message entries: writing and reading conversation messages.

use lupo_core::{
    AssistantMessage, ContentBlock, Message, StopReason, SystemMessage, ToolResultMessage, Usage,
    UserMessage,
};

use crate::{Store, StoreError, new_id, now_iso};

/// A message together with the id of the entry that holds it.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredMessage {
    /// The entry id.
    pub entry_id: String,
    /// The message.
    pub message: Message,
}

#[derive(sqlx::FromRow)]
struct MessageRow {
    role: String,
    timestamp_ms: i64,
}

#[derive(sqlx::FromRow)]
struct AssistantRow {
    provider: Option<String>,
    model: Option<String>,
    stop_reason: Option<String>,
}

#[derive(sqlx::FromRow)]
struct ToolResultRow {
    tool_call_id: String,
    tool_name: String,
    is_error: i64,
}

#[derive(sqlx::FromRow, Default)]
struct UsageRow {
    input_tokens: i64,
    output_tokens: i64,
    cache_read: i64,
    cache_write: i64,
    cache_write_1h: Option<i64>,
    reasoning: Option<i64>,
    total_tokens: i64,
    cost_input: f64,
    cost_output: f64,
    cost_cache_read: f64,
    cost_cache_write: f64,
    cost_total: f64,
}

#[derive(sqlx::FromRow)]
struct BlockRow {
    block_type: String,
    text: Option<String>,
    image_data: Option<String>,
    mime_type: Option<String>,
    thinking: Option<String>,
    thinking_signature: Option<String>,
    redacted: Option<i64>,
    tool_call_id: Option<String>,
    tool_name: Option<String>,
    tool_arguments: Option<String>,
    thought_signature: Option<String>,
    namespace: Option<String>,
}

impl Store {
    /// Append a message as a new entry on top of `parent`, and make it the
    /// session's active leaf. Returns the new entry id.
    pub async fn append_message(
        &self,
        session: &str,
        parent: Option<&str>,
        message: &Message,
    ) -> Result<String, StoreError> {
        let id = new_id();
        let seq = self.next_seq(session).await?;

        sqlx::query(
            "INSERT INTO entries (id, session_id, parent_id, kind, created_at, seq) \
             VALUES (?, ?, ?, 'message', ?, ?)",
        )
        .bind(&id)
        .bind(session)
        .bind(parent)
        .bind(now_iso())
        .bind(seq)
        .execute(self.pool())
        .await?;

        self.insert_message_rows(session, &id, message).await?;
        self.set_active_leaf(session, Some(&id)).await?;
        Ok(id)
    }

    /// Insert the `messages`, `content_blocks`, and role-specific rows for an
    /// already-created entry.
    pub(crate) async fn insert_message_rows(
        &self,
        session: &str,
        entry: &str,
        message: &Message,
    ) -> Result<(), StoreError> {
        sqlx::query("INSERT INTO messages (entry_id, role, timestamp_ms) VALUES (?, ?, ?)")
            .bind(entry)
            .bind(message.role())
            .bind(message.timestamp() as i64)
            .execute(self.pool())
            .await?;

        for (position, block) in message.content().iter().enumerate() {
            self.insert_block(entry, position as i64, block).await?;
        }

        match message {
            Message::Assistant(assistant) => {
                self.insert_assistant(session, entry, assistant).await?;
            }
            Message::ToolResult(result) => {
                self.insert_tool_result(entry, result).await?;
            }
            _ => {}
        }
        Ok(())
    }

    /// Load a message by its entry id.
    pub async fn load_message(&self, entry_id: &str) -> Result<Option<Message>, StoreError> {
        let Some(row) = sqlx::query_as::<_, MessageRow>(
            "SELECT role, timestamp_ms FROM messages WHERE entry_id = ?",
        )
        .bind(entry_id)
        .fetch_optional(self.pool())
        .await?
        else {
            return Ok(None);
        };

        let content = self.load_blocks(entry_id).await?;
        let timestamp = row.timestamp_ms as u64;

        let message = match row.role.as_str() {
            "system" => Message::System(SystemMessage { content, timestamp }),
            "user" => Message::User(UserMessage { content, timestamp }),
            "assistant" => {
                let meta = sqlx::query_as::<_, AssistantRow>(
                    "SELECT provider, model, stop_reason FROM assistant_meta WHERE entry_id = ?",
                )
                .bind(entry_id)
                .fetch_optional(self.pool())
                .await?;
                let (provider, model, stop_reason) = match meta {
                    Some(meta) => (
                        meta.provider.unwrap_or_default(),
                        meta.model.unwrap_or_default(),
                        meta.stop_reason,
                    ),
                    None => Default::default(),
                };
                let usage = self.load_usage(entry_id).await?;
                Message::Assistant(AssistantMessage {
                    content,
                    provider,
                    model,
                    stop_reason: stop_reason_from(stop_reason.as_deref()),
                    usage,
                    timestamp,
                })
            }
            "toolResult" => {
                let meta = sqlx::query_as::<_, ToolResultRow>(
                    "SELECT tool_call_id, tool_name, is_error FROM tool_results WHERE entry_id = ?",
                )
                .bind(entry_id)
                .fetch_optional(self.pool())
                .await?;
                let (tool_call_id, tool_name, is_error) = match meta {
                    Some(meta) => (meta.tool_call_id, meta.tool_name, meta.is_error != 0),
                    None => Default::default(),
                };
                Message::ToolResult(ToolResultMessage {
                    tool_call_id,
                    tool_name,
                    content,
                    is_error,
                    timestamp,
                })
            }
            other => {
                return Err(StoreError::Decode(format!(
                    "unknown message role `{other}`"
                )));
            }
        };
        Ok(Some(message))
    }

    /// The messages on the active branch, from root to the active leaf.
    pub async fn branch(&self, session: &str) -> Result<Vec<StoredMessage>, StoreError> {
        let mut messages = Vec::new();
        for entry in self.branch_entries(session).await? {
            if entry.kind == "message"
                && let Some(message) = self.load_message(&entry.id).await?
            {
                messages.push(StoredMessage {
                    entry_id: entry.id,
                    message,
                });
            }
        }
        Ok(messages)
    }

    pub(crate) async fn insert_block(
        &self,
        entry: &str,
        position: i64,
        block: &ContentBlock,
    ) -> Result<(), StoreError> {
        match block {
            ContentBlock::Text(text) => {
                sqlx::query(
                    "INSERT INTO content_blocks (entry_id, position, block_type, text) \
                     VALUES (?, ?, 'text', ?)",
                )
                .bind(entry)
                .bind(position)
                .bind(&text.text)
                .execute(self.pool())
                .await?;
            }
            ContentBlock::Image(image) => {
                sqlx::query(
                    "INSERT INTO content_blocks (entry_id, position, block_type, image_data, mime_type) \
                     VALUES (?, ?, 'image', ?, ?)",
                )
                .bind(entry)
                .bind(position)
                .bind(&image.data)
                .bind(&image.mime_type)
                .execute(self.pool())
                .await?;
            }
            ContentBlock::Thinking(thinking) => {
                sqlx::query(
                    "INSERT INTO content_blocks \
                     (entry_id, position, block_type, thinking, thinking_signature, redacted) \
                     VALUES (?, ?, 'thinking', ?, ?, ?)",
                )
                .bind(entry)
                .bind(position)
                .bind(&thinking.thinking)
                .bind(&thinking.signature)
                .bind(thinking.redacted as i64)
                .execute(self.pool())
                .await?;
            }
            ContentBlock::ToolCall(call) => {
                sqlx::query(
                    "INSERT INTO content_blocks \
                     (entry_id, position, block_type, tool_call_id, tool_name, tool_arguments, \
                      thought_signature, namespace) \
                     VALUES (?, ?, 'toolCall', ?, ?, ?, ?, ?)",
                )
                .bind(entry)
                .bind(position)
                .bind(&call.id)
                .bind(&call.name)
                .bind(call.arguments.to_string())
                .bind(&call.thought_signature)
                .bind(&call.namespace)
                .execute(self.pool())
                .await?;
            }
        }
        Ok(())
    }

    async fn load_blocks(&self, entry: &str) -> Result<Vec<ContentBlock>, StoreError> {
        let rows = sqlx::query_as::<_, BlockRow>(
            "SELECT block_type, text, image_data, mime_type, thinking, thinking_signature, \
             redacted, tool_call_id, tool_name, tool_arguments, thought_signature, namespace \
             FROM content_blocks WHERE entry_id = ? ORDER BY position",
        )
        .bind(entry)
        .fetch_all(self.pool())
        .await?;

        rows.into_iter().map(block_from).collect()
    }

    async fn insert_assistant(
        &self,
        session: &str,
        entry: &str,
        assistant: &AssistantMessage,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO assistant_meta (entry_id, provider, model, stop_reason) VALUES (?, ?, ?, ?)",
        )
        .bind(entry)
        .bind(&assistant.provider)
        .bind(&assistant.model)
        .bind(stop_reason_str(assistant.stop_reason))
        .execute(self.pool())
        .await?;

        let usage = &assistant.usage;
        sqlx::query(
            "INSERT INTO usage (id, session_id, entry_id, kind, provider, model, input_tokens, \
             output_tokens, cache_read, cache_write, cache_write_1h, reasoning, total_tokens, \
             cost_input, cost_output, cost_cache_read, cost_cache_write, cost_total, created_at) \
             VALUES (?, ?, ?, 'assistant', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(new_id())
        .bind(session)
        .bind(entry)
        .bind(&assistant.provider)
        .bind(&assistant.model)
        .bind(usage.input as i64)
        .bind(usage.output as i64)
        .bind(usage.cache_read as i64)
        .bind(usage.cache_write as i64)
        .bind(usage.cache_write_1h.map(|value| value as i64))
        .bind(usage.reasoning.map(|value| value as i64))
        .bind(usage.total_tokens as i64)
        .bind(usage.cost.input)
        .bind(usage.cost.output)
        .bind(usage.cost.cache_read)
        .bind(usage.cost.cache_write)
        .bind(usage.cost.total)
        .bind(now_iso())
        .execute(self.pool())
        .await?;
        Ok(())
    }

    async fn insert_tool_result(
        &self,
        entry: &str,
        result: &ToolResultMessage,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO tool_results (entry_id, tool_call_id, tool_name, is_error) \
             VALUES (?, ?, ?, ?)",
        )
        .bind(entry)
        .bind(&result.tool_call_id)
        .bind(&result.tool_name)
        .bind(result.is_error as i64)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    async fn load_usage(&self, entry: &str) -> Result<Usage, StoreError> {
        let row = sqlx::query_as::<_, UsageRow>(
            "SELECT input_tokens, output_tokens, cache_read, cache_write, cache_write_1h, \
             reasoning, total_tokens, cost_input, cost_output, cost_cache_read, cost_cache_write, \
             cost_total FROM usage WHERE entry_id = ? AND kind = 'assistant' LIMIT 1",
        )
        .bind(entry)
        .fetch_optional(self.pool())
        .await?;
        Ok(row.map(Into::into).unwrap_or_default())
    }

    /// The token and cost totals recorded for a session.
    ///
    /// This is what a resumed session starts its status bar from, so the figures
    /// carry over a restart instead of resetting to zero. It sums the whole
    /// session rather than the active branch: usage is historical spend, which
    /// does not stop being spent when a branch is abandoned.
    pub async fn session_usage(&self, session: &str) -> Result<Usage, StoreError> {
        let row = sqlx::query_as::<_, SessionUsageRow>(
            "SELECT COALESCE(sum(input_tokens), 0) AS input_tokens, \
             COALESCE(sum(output_tokens), 0) AS output_tokens, \
             COALESCE(sum(cache_read), 0) AS cache_read, \
             COALESCE(sum(cache_write), 0) AS cache_write, \
             sum(cache_write_1h) AS cache_write_1h, \
             sum(reasoning) AS reasoning, \
             COALESCE(sum(total_tokens), 0) AS total_tokens, \
             COALESCE(sum(cost_input), 0.0) AS cost_input, \
             COALESCE(sum(cost_output), 0.0) AS cost_output, \
             COALESCE(sum(cost_cache_read), 0.0) AS cost_cache_read, \
             COALESCE(sum(cost_cache_write), 0.0) AS cost_cache_write, \
             COALESCE(sum(cost_total), 0.0) AS cost_total \
             FROM usage WHERE session_id = ?",
        )
        .bind(session)
        .fetch_one(self.pool())
        .await?;
        Ok(row.into())
    }

    /// The prompt size of the most recent request on the active branch.
    ///
    /// This is what the context gauge shows: how full the window is *now*. It is
    /// deliberately not [`Store::session_usage`]'s `input`, which sums every
    /// request and so grows without bound.
    pub async fn last_context_tokens(&self, session: &str) -> Result<u64, StoreError> {
        for entry in self.branch_entries(session).await?.iter().rev() {
            if entry.kind != "message" {
                continue;
            }
            let usage = self.load_usage(&entry.id).await?;
            if usage.input > 0 {
                return Ok(usage.input);
            }
        }
        Ok(0)
    }
}

/// Aggregated usage for a session.
///
/// [`UsageRow`] maps a single row; its `i64`/`f64` columns cannot be reused for
/// a `sum`, which SQLite returns as `NULL` when every row is `NULL` (so the
/// optionals need `sum` to stay `NULL` rather than becoming `0`).
#[derive(sqlx::FromRow)]
struct SessionUsageRow {
    input_tokens: i64,
    output_tokens: i64,
    cache_read: i64,
    cache_write: i64,
    cache_write_1h: Option<i64>,
    reasoning: Option<i64>,
    total_tokens: i64,
    cost_input: f64,
    cost_output: f64,
    cost_cache_read: f64,
    cost_cache_write: f64,
    cost_total: f64,
}

impl From<SessionUsageRow> for Usage {
    fn from(row: SessionUsageRow) -> Self {
        Usage {
            input: row.input_tokens as u64,
            output: row.output_tokens as u64,
            cache_read: row.cache_read as u64,
            cache_write: row.cache_write as u64,
            cache_write_1h: row.cache_write_1h.map(|value| value as u64),
            reasoning: row.reasoning.map(|value| value as u64),
            total_tokens: row.total_tokens as u64,
            cost: lupo_core::Cost {
                input: row.cost_input,
                output: row.cost_output,
                cache_read: row.cost_cache_read,
                cache_write: row.cost_cache_write,
                total: row.cost_total,
            },
        }
    }
}

fn block_from(row: BlockRow) -> Result<ContentBlock, StoreError> {
    Ok(match row.block_type.as_str() {
        "text" => ContentBlock::Text(lupo_core::TextContent {
            text: row.text.unwrap_or_default(),
            signature: None,
        }),
        "image" => ContentBlock::Image(lupo_core::ImageContent {
            data: row.image_data.unwrap_or_default(),
            mime_type: row.mime_type.unwrap_or_default(),
        }),
        "thinking" => ContentBlock::Thinking(lupo_core::ThinkingContent {
            thinking: row.thinking.unwrap_or_default(),
            signature: row.thinking_signature,
            redacted: row.redacted.unwrap_or(0) != 0,
        }),
        "toolCall" => {
            let arguments = row
                .tool_arguments
                .as_deref()
                .and_then(|text| serde_json::from_str(text).ok())
                .unwrap_or(serde_json::Value::Null);
            ContentBlock::ToolCall(lupo_core::ToolCall {
                id: row.tool_call_id.unwrap_or_default(),
                name: row.tool_name.unwrap_or_default(),
                arguments,
                thought_signature: row.thought_signature,
                namespace: row.namespace,
            })
        }
        other => return Err(StoreError::Decode(format!("unknown block type `{other}`"))),
    })
}

impl From<UsageRow> for Usage {
    fn from(row: UsageRow) -> Self {
        Usage {
            input: row.input_tokens as u64,
            output: row.output_tokens as u64,
            cache_read: row.cache_read as u64,
            cache_write: row.cache_write as u64,
            cache_write_1h: row.cache_write_1h.map(|value| value as u64),
            reasoning: row.reasoning.map(|value| value as u64),
            total_tokens: row.total_tokens as u64,
            cost: lupo_core::Cost {
                input: row.cost_input,
                output: row.cost_output,
                cache_read: row.cost_cache_read,
                cache_write: row.cost_cache_write,
                total: row.cost_total,
            },
        }
    }
}

fn stop_reason_str(reason: StopReason) -> &'static str {
    match reason {
        StopReason::Pending => "pending",
        StopReason::Stop => "stop",
        StopReason::Length => "length",
        StopReason::ToolUse => "toolUse",
        StopReason::Error => "error",
        StopReason::Aborted => "aborted",
    }
}

fn stop_reason_from(value: Option<&str>) -> StopReason {
    match value {
        Some("stop") => StopReason::Stop,
        Some("length") => StopReason::Length,
        Some("toolUse") => StopReason::ToolUse,
        Some("error") => StopReason::Error,
        Some("aborted") => StopReason::Aborted,
        _ => StopReason::Pending,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn user(text: &str) -> Message {
        Message::User(UserMessage {
            content: vec![ContentBlock::text(text)],
            timestamp: 1,
        })
    }

    fn assistant(text: &str, stop: StopReason) -> Message {
        Message::Assistant(AssistantMessage {
            content: vec![ContentBlock::thinking("hmm"), ContentBlock::text(text)],
            provider: "openai".into(),
            model: "gpt-4o".into(),
            stop_reason: stop,
            usage: Usage {
                input: 10,
                output: 4,
                total_tokens: 14,
                ..Usage::default()
            },
            timestamp: 2,
        })
    }

    fn tool_call() -> Message {
        Message::Assistant(AssistantMessage {
            content: vec![ContentBlock::tool_call(
                "c1",
                "read",
                json!({ "path": "a" }),
            )],
            provider: "openai".into(),
            model: "gpt-4o".into(),
            stop_reason: StopReason::ToolUse,
            usage: Usage::default(),
            timestamp: 3,
        })
    }

    async fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("sessions.db")).await.unwrap();
        (dir, store)
    }

    #[tokio::test]
    async fn round_trips_messages() {
        let (_dir, store) = store().await;
        let session = store.create_session("/w", None).await.unwrap();

        for message in [
            user("hi"),
            assistant("hello", StopReason::Stop),
            tool_call(),
        ] {
            let id = store
                .append_message(&session.id, None, &message)
                .await
                .unwrap();
            let loaded = store.load_message(&id).await.unwrap().unwrap();
            assert_eq!(loaded, message);
        }
    }

    #[tokio::test]
    async fn branch_follows_the_active_leaf() {
        let (_dir, store) = store().await;
        let session = store.create_session("/w", None).await.unwrap();

        let first = store
            .append_message(&session.id, None, &user("one"))
            .await
            .unwrap();
        let second = store
            .append_message(
                &session.id,
                Some(&first),
                &assistant("two", StopReason::Stop),
            )
            .await
            .unwrap();

        let branch = store.branch(&session.id).await.unwrap();
        assert_eq!(branch.len(), 2);
        assert_eq!(branch[0].entry_id, first);
        assert_eq!(branch[1].entry_id, second);
        assert_eq!(branch[1].message.content()[1].as_text(), Some("two"));

        // Attribute usage from the assistant message to the session.
        let total: i64 = sqlx::query_scalar(
            "SELECT COALESCE(sum(total_tokens), 0) FROM usage WHERE session_id = ?",
        )
        .bind(&session.id)
        .fetch_one(store.pool())
        .await
        .unwrap();
        assert_eq!(total, 14);
    }

    #[tokio::test]
    async fn session_usage_sums_every_assistant_turn() {
        let (_dir, store) = store().await;
        let session = store.create_session("/work", None).await.unwrap();
        let mut parent = None;
        for _ in 0..3 {
            parent = Some(
                store
                    .append_message(&session.id, parent.as_deref(), &user("hi"))
                    .await
                    .unwrap(),
            );
            parent = Some(
                store
                    .append_message(
                        &session.id,
                        parent.as_deref(),
                        &assistant("ok", StopReason::Stop),
                    )
                    .await
                    .unwrap(),
            );
        }

        let usage = store.session_usage(&session.id).await.unwrap();
        assert_eq!(usage.input, 30);
        assert_eq!(usage.output, 12);
        assert_eq!(usage.total_tokens, 42);
    }

    /// A session with no usage rows must report zeroes, not fail or return nulls.
    #[tokio::test]
    async fn session_usage_of_an_empty_session_is_zero() {
        let (_dir, store) = store().await;
        let session = store.create_session("/work", None).await.unwrap();
        let usage = store.session_usage(&session.id).await.unwrap();
        assert_eq!(usage, Usage::default());
    }

    /// Cache and reasoning columns are nullable, and `sum` over an all-NULL
    /// column stays NULL; that must surface as `None`, not `Some(0)`.
    #[tokio::test]
    async fn session_usage_keeps_unreported_optionals_absent() {
        let (_dir, store) = store().await;
        let session = store.create_session("/work", None).await.unwrap();
        store
            .append_message(&session.id, None, &assistant("ok", StopReason::Stop))
            .await
            .unwrap();

        let usage = store.session_usage(&session.id).await.unwrap();
        assert_eq!(usage.cache_write_1h, None);
        // `reasoning` is likewise not reported by this fixture.
        assert_eq!(usage.reasoning, None);
        assert_eq!(usage.input, 10);
    }

    /// Usage is historical spend, so it covers the whole session rather than the
    /// active branch.
    #[tokio::test]
    async fn session_usage_is_not_limited_to_the_active_branch() {
        let (_dir, store) = store().await;
        let session = store.create_session("/work", None).await.unwrap();
        let first = store
            .append_message(&session.id, None, &assistant("one", StopReason::Stop))
            .await
            .unwrap();
        let second = store
            .append_message(
                &session.id,
                Some(&first),
                &assistant("two", StopReason::Stop),
            )
            .await
            .unwrap();
        let _ = second;

        // Move the branch back to the first entry, abandoning the second.
        store
            .set_active_leaf(&session.id, Some(&first))
            .await
            .unwrap();

        let usage = store.session_usage(&session.id).await.unwrap();
        assert_eq!(usage.input, 20, "both turns were still paid for");
    }

    /// The gauge wants the *last* request's prompt size, not the running sum.
    #[tokio::test]
    async fn last_context_tokens_is_the_most_recent_request() {
        let (_dir, store) = store().await;
        let session = store.create_session("/work", None).await.unwrap();
        let mut parent = None;
        for _ in 0..3 {
            parent = Some(
                store
                    .append_message(&session.id, parent.as_deref(), &user("hi"))
                    .await
                    .unwrap(),
            );
            parent = Some(
                store
                    .append_message(
                        &session.id,
                        parent.as_deref(),
                        &assistant("ok", StopReason::Stop),
                    )
                    .await
                    .unwrap(),
            );
        }

        // Each assistant turn reports input 10; the sum is 30 but the gauge
        // must read 10.
        assert_eq!(store.last_context_tokens(&session.id).await.unwrap(), 10);
        assert_eq!(store.session_usage(&session.id).await.unwrap().input, 30);
    }

    #[tokio::test]
    async fn last_context_tokens_of_an_empty_session_is_zero() {
        let (_dir, store) = store().await;
        let session = store.create_session("/work", None).await.unwrap();
        assert_eq!(store.last_context_tokens(&session.id).await.unwrap(), 0);
    }
}
