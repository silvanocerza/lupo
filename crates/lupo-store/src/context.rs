//! Building model context from the active branch.
//!
//! The context honors compaction (a compaction entry replaces the entries
//! before its `first_kept_entry_id` with a summary) and context edits (the
//! latest edit on the branch for a target replaces or omits it).

use std::collections::HashMap;

use lupo_core::{ContentBlock, Message, SystemMessage};
use serde_json::Value;

use crate::Store;
use crate::session::EntryRow;
use crate::{StoreError, new_id, now_iso};

impl Store {
    /// The model-visible messages for a session's active branch.
    pub async fn context(&self, session: &str) -> Result<Vec<Message>, StoreError> {
        let entries = self.branch_entries(session).await?;
        if entries.is_empty() {
            return Ok(Vec::new());
        }

        let edits = self.latest_edits(&entries).await?;
        let mut messages = Vec::new();

        match entries.iter().rposition(|entry| entry.kind == "compaction") {
            Some(compaction) => {
                let (summary, first_kept) = self.load_compaction(&entries[compaction].id).await?;
                messages.push(Message::System(SystemMessage {
                    content: vec![ContentBlock::text(summary)],
                    timestamp: 0,
                }));

                let kept_start = first_kept
                    .as_ref()
                    .and_then(|id| entries.iter().position(|entry| &entry.id == id))
                    .unwrap_or(compaction);
                for entry in &entries[kept_start..compaction] {
                    if let Some(message) = self.entry_message(entry, &edits).await?
                        && message.role() != "system"
                    {
                        messages.push(message);
                    }
                }
                for entry in &entries[compaction + 1..] {
                    if let Some(message) = self.entry_message(entry, &edits).await? {
                        messages.push(message);
                    }
                }
            }
            None => {
                for entry in &entries {
                    if let Some(message) = self.entry_message(entry, &edits).await? {
                        messages.push(message);
                    }
                }
            }
        }

        Ok(messages)
    }

    /// Load an entry's message, applying its context edit if any.
    async fn entry_message(
        &self,
        entry: &EntryRow,
        edits: &HashMap<String, Option<Value>>,
    ) -> Result<Option<Message>, StoreError> {
        if entry.kind != "message" {
            return Ok(None);
        }
        match edits.get(&entry.id) {
            Some(None) => Ok(None),
            Some(Some(replacement)) => {
                let Some(mut message) = self.load_message(&entry.id).await? else {
                    return Ok(None);
                };
                replace_content(&mut message, replacement)?;
                Ok(Some(message))
            }
            None => self.load_message(&entry.id).await,
        }
    }

    /// The latest context edit for each target on the branch.
    async fn latest_edits(
        &self,
        entries: &[EntryRow],
    ) -> Result<HashMap<String, Option<Value>>, StoreError> {
        let mut edits: HashMap<String, (i64, Option<Value>)> = HashMap::new();
        for entry in entries {
            if entry.kind != "context_edit" {
                continue;
            }
            if let Some((target, replacement)) = self.load_context_edit(&entry.id).await? {
                let slot = edits.entry(target).or_insert((i64::MIN, None));
                if entry.seq >= slot.0 {
                    *slot = (entry.seq, replacement);
                }
            }
        }
        Ok(edits
            .into_iter()
            .map(|(target, (_, replacement))| (target, replacement))
            .collect())
    }

    /// Append a compaction entry that keeps the last `keep_recent` message
    /// entries, summarizing everything before them.
    pub async fn compact(
        &self,
        session: &str,
        summary: &str,
        keep_recent: usize,
    ) -> Result<String, StoreError> {
        let entries = self.branch_entries(session).await?;
        let messages: Vec<&str> = entries
            .iter()
            .filter(|entry| entry.kind == "message")
            .map(|entry| entry.id.as_str())
            .collect();
        let first_kept = messages
            .len()
            .checked_sub(keep_recent)
            .map(|index| messages[index].to_string());
        self.add_compaction(session, summary, first_kept.as_deref(), None)
            .await
    }

    /// Append a compaction entry summarizing earlier context.
    pub async fn add_compaction(
        &self,
        session: &str,
        summary: &str,
        first_kept_entry_id: Option<&str>,
        checkpoint: Option<&str>,
    ) -> Result<String, StoreError> {
        let parent = self
            .get_session(session)
            .await?
            .ok_or(StoreError::Missing)?
            .active_leaf_id;
        let id = new_id();
        let seq = self.next_seq(session).await?;
        sqlx::query(
            "INSERT INTO entries (id, session_id, parent_id, kind, created_at, seq) \
             VALUES (?, ?, ?, 'compaction', ?, ?)",
        )
        .bind(&id)
        .bind(session)
        .bind(&parent)
        .bind(now_iso())
        .bind(seq)
        .execute(self.pool())
        .await?;
        sqlx::query(
            "INSERT INTO summaries (entry_id, kind, summary, first_kept_entry_id, checkpoint) \
             VALUES (?, 'compaction', ?, ?, ?)",
        )
        .bind(&id)
        .bind(summary)
        .bind(first_kept_entry_id)
        .bind(checkpoint)
        .execute(self.pool())
        .await?;
        self.set_active_leaf(session, Some(&id)).await?;
        Ok(id)
    }

    /// Append a context edit for a target entry. `replacement` of `None` omits
    /// the target from model context.
    pub async fn add_context_edit(
        &self,
        session: &str,
        target_id: &str,
        replacement: Option<&Value>,
    ) -> Result<String, StoreError> {
        let parent = self
            .get_session(session)
            .await?
            .ok_or(StoreError::Missing)?
            .active_leaf_id;
        let id = new_id();
        let seq = self.next_seq(session).await?;
        sqlx::query(
            "INSERT INTO entries (id, session_id, parent_id, kind, created_at, seq) \
             VALUES (?, ?, ?, 'context_edit', ?, ?)",
        )
        .bind(&id)
        .bind(session)
        .bind(&parent)
        .bind(now_iso())
        .bind(seq)
        .execute(self.pool())
        .await?;
        sqlx::query(
            "INSERT INTO context_edits (entry_id, target_id, replacement) VALUES (?, ?, ?)",
        )
        .bind(&id)
        .bind(target_id)
        .bind(replacement.map(Value::to_string))
        .execute(self.pool())
        .await?;
        self.set_active_leaf(session, Some(&id)).await?;
        Ok(id)
    }

    async fn load_compaction(&self, entry: &str) -> Result<(String, Option<String>), StoreError> {
        let row = sqlx::query_as::<_, (String, Option<String>)>(
            "SELECT summary, first_kept_entry_id FROM summaries WHERE entry_id = ?",
        )
        .bind(entry)
        .fetch_one(self.pool())
        .await?;
        Ok(row)
    }

    async fn load_context_edit(
        &self,
        entry: &str,
    ) -> Result<Option<(String, Option<Value>)>, StoreError> {
        let row = sqlx::query_as::<_, (String, Option<String>)>(
            "SELECT target_id, replacement FROM context_edits WHERE entry_id = ?",
        )
        .bind(entry)
        .fetch_optional(self.pool())
        .await?;
        Ok(row.map(|(target, replacement)| {
            let value = replacement.and_then(|text| serde_json::from_str(&text).ok());
            (target, value)
        }))
    }
}

/// Replace a message's content from a context edit (a string or block array).
fn replace_content(message: &mut Message, value: &Value) -> Result<(), StoreError> {
    let blocks = match value {
        Value::String(text) => vec![ContentBlock::text(text.clone())],
        Value::Array(_) => serde_json::from_value(value.clone())
            .map_err(|err| StoreError::Decode(err.to_string()))?,
        Value::Null => Vec::new(),
        _ => {
            return Err(StoreError::Decode(
                "context edit replacement must be a string or content array".into(),
            ));
        }
    };
    match message {
        Message::System(message) => message.content = blocks,
        Message::User(message) => message.content = blocks,
        Message::Assistant(message) => message.content = blocks,
        Message::ToolResult(message) => message.content = blocks,
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::StoredMessage;
    use crate::session::Session;
    use lupo_core::{AssistantMessage, StopReason, Usage, UserMessage};

    fn user(text: &str) -> Message {
        Message::User(UserMessage {
            content: vec![ContentBlock::text(text)],
            timestamp: 1,
        })
    }

    fn assistant(text: &str) -> Message {
        Message::Assistant(AssistantMessage {
            content: vec![ContentBlock::text(text)],
            provider: "openai".into(),
            model: "gpt-4o".into(),
            stop_reason: StopReason::Stop,
            usage: Usage::default(),
            timestamp: 2,
        })
    }

    async fn setup() -> (tempfile::TempDir, Store, Session) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("sessions.db")).await.unwrap();
        let session = store.create_session("/w", None).await.unwrap();
        // one, two, three
        let one = store
            .append_message(&session.id, None, &user("one"))
            .await
            .unwrap();
        let two = store
            .append_message(&session.id, Some(&one), &assistant("two"))
            .await
            .unwrap();
        let _three = store
            .append_message(&session.id, Some(&two), &user("three"))
            .await
            .unwrap();
        (dir, store, session)
    }

    fn texts(messages: &[Message]) -> Vec<String> {
        messages
            .iter()
            .map(|message| {
                message
                    .content()
                    .first()
                    .and_then(ContentBlock::as_text)
                    .unwrap_or_default()
                    .to_string()
            })
            .collect()
    }

    #[tokio::test]
    async fn context_is_the_branch() {
        let (_dir, store, session) = setup().await;
        let messages = store.context(&session.id).await.unwrap();
        assert_eq!(texts(&messages), ["one", "two", "three"]);
    }

    #[tokio::test]
    async fn context_edit_omits_and_replaces() {
        let (_dir, store, session) = setup().await;

        // Omit the second message by editing it to nothing.
        let branch: Vec<StoredMessage> = store.branch(&session.id).await.unwrap();
        let second = branch[1].entry_id.clone();
        store
            .add_context_edit(&session.id, &second, None)
            .await
            .unwrap();
        assert_eq!(
            texts(&store.context(&session.id).await.unwrap()),
            ["one", "three"]
        );

        // Replace the first message with new text.
        let first = branch[0].entry_id.clone();
        store
            .add_context_edit(&session.id, &first, Some(&Value::String("ONE".into())))
            .await
            .unwrap();
        assert_eq!(
            texts(&store.context(&session.id).await.unwrap()),
            ["ONE", "three"]
        );
    }

    #[tokio::test]
    async fn compaction_replaces_earlier_entries() {
        let (_dir, store, session) = setup().await;
        let branch = store.branch(&session.id).await.unwrap();

        // Keep only the third message; summarize the rest.
        let kept = branch[2].entry_id.clone();
        store
            .add_compaction(&session.id, "earlier context", Some(&kept), None)
            .await
            .unwrap();

        let messages = store.context(&session.id).await.unwrap();
        assert_eq!(messages[0].role(), "system");
        assert_eq!(texts(&messages)[0], "earlier context");
        assert_eq!(texts(&messages)[1..], ["three"]);
    }

    #[tokio::test]
    async fn compact_keeps_the_recent_messages() {
        let (_dir, store, session) = setup().await;
        store.compact(&session.id, "summary", 1).await.unwrap();

        let messages = store.context(&session.id).await.unwrap();
        assert_eq!(messages[0].role(), "system");
        assert_eq!(texts(&messages)[0], "summary");
        assert_eq!(texts(&messages)[1..], ["three"]);
    }

    #[tokio::test]
    async fn appending_after_compaction_keeps_the_summary() {
        let (_dir, store, session) = setup().await;

        // Chain the next message from the compaction entry, as the worker does.
        // Forking from the pre-compaction leaf instead would put the compaction
        // entry off the branch, dropping the summary.
        let entry = store.compact(&session.id, "summary", 1).await.unwrap();
        store
            .append_message(&session.id, Some(&entry), &user("four"))
            .await
            .unwrap();

        let messages = store.context(&session.id).await.unwrap();
        assert_eq!(messages[0].role(), "system");
        assert_eq!(texts(&messages), ["summary", "three", "four"]);
    }
}
