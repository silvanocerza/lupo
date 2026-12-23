//! Session records and the entry tree walk.

use std::collections::HashMap;

use crate::{Store, StoreError, new_id, now_iso};

/// One row of the `entries` tree, without its type-specific detail.
#[derive(Debug, Clone, sqlx::FromRow)]
pub(crate) struct EntryRow {
    pub id: String,
    pub parent_id: Option<String>,
    pub kind: String,
    pub seq: i64,
}

/// A stored session.
#[derive(Debug, Clone, PartialEq)]
pub struct Session {
    /// Session identifier.
    pub id: String,
    /// Optional display name.
    pub name: Option<String>,
    /// Working directory the session was started in.
    pub cwd: String,
    /// The session this one was forked from, if any.
    pub parent_session_id: Option<String>,
    /// The entry the active branch currently ends at.
    pub active_leaf_id: Option<String>,
    /// Creation time (RFC 3339).
    pub created_at: String,
    /// Last-update time (RFC 3339).
    pub updated_at: String,
}

#[derive(sqlx::FromRow)]
struct SessionRow {
    id: String,
    name: Option<String>,
    cwd: String,
    parent_session_id: Option<String>,
    active_leaf_id: Option<String>,
    created_at: String,
    updated_at: String,
}

impl From<SessionRow> for Session {
    fn from(row: SessionRow) -> Self {
        Self {
            id: row.id,
            name: row.name,
            cwd: row.cwd,
            parent_session_id: row.parent_session_id,
            active_leaf_id: row.active_leaf_id,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

impl Store {
    /// Create a session rooted at `cwd`.
    pub async fn create_session(
        &self,
        cwd: &str,
        parent_session_id: Option<&str>,
    ) -> Result<Session, StoreError> {
        let id = new_id();
        let now = now_iso();
        sqlx::query(
            "INSERT INTO sessions (id, cwd, parent_session_id, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(cwd)
        .bind(parent_session_id)
        .bind(&now)
        .bind(&now)
        .execute(self.pool())
        .await?;
        self.get_session(&id).await?.ok_or(StoreError::Missing)
    }

    /// Load a session by id.
    pub async fn get_session(&self, id: &str) -> Result<Option<Session>, StoreError> {
        let row = sqlx::query_as::<_, SessionRow>(
            "SELECT id, name, cwd, parent_session_id, active_leaf_id, created_at, updated_at \
             FROM sessions WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(self.pool())
        .await?;
        Ok(row.map(Session::from))
    }

    /// Set (or clear) a session's display name.
    pub async fn set_session_name(&self, id: &str, name: Option<&str>) -> Result<(), StoreError> {
        sqlx::query("UPDATE sessions SET name = ?, updated_at = ? WHERE id = ?")
            .bind(name)
            .bind(now_iso())
            .bind(id)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    /// Move the active leaf of a session.
    pub async fn set_active_leaf(
        &self,
        session: &str,
        entry: Option<&str>,
    ) -> Result<(), StoreError> {
        sqlx::query("UPDATE sessions SET active_leaf_id = ?, updated_at = ? WHERE id = ?")
            .bind(entry)
            .bind(now_iso())
            .bind(session)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    /// The next per-session sequence number.
    pub(crate) async fn next_seq(&self, session: &str) -> Result<i64, StoreError> {
        let seq = sqlx::query_scalar(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM entries WHERE session_id = ?",
        )
        .bind(session)
        .fetch_one(self.pool())
        .await?;
        Ok(seq)
    }

    /// The entries on the active branch, from root to the active leaf.
    pub(crate) async fn branch_entries(&self, session: &str) -> Result<Vec<EntryRow>, StoreError> {
        let Some(session) = self.get_session(session).await? else {
            return Err(StoreError::Missing);
        };
        let Some(leaf) = session.active_leaf_id else {
            return Ok(Vec::new());
        };

        let entries = sqlx::query_as::<_, EntryRow>(
            "SELECT id, parent_id, kind, seq FROM entries WHERE session_id = ?",
        )
        .bind(&session.id)
        .fetch_all(self.pool())
        .await?;
        let entries: HashMap<String, EntryRow> = entries
            .into_iter()
            .map(|entry| (entry.id.clone(), entry))
            .collect();

        let mut path = Vec::new();
        let mut current = Some(leaf);
        while let Some(id) = current {
            let Some(entry) = entries.get(&id) else {
                break;
            };
            current = entry.parent_id.clone();
            path.push(entry.clone());
        }
        path.reverse();
        Ok(path)
    }

    /// List sessions, most recently updated first.
    pub async fn list_sessions(&self) -> Result<Vec<Session>, StoreError> {
        let rows = sqlx::query_as::<_, SessionRow>(
            "SELECT id, name, cwd, parent_session_id, active_leaf_id, created_at, updated_at \
             FROM sessions ORDER BY updated_at DESC",
        )
        .fetch_all(self.pool())
        .await?;
        Ok(rows.into_iter().map(Session::from).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn creates_and_reads_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("sessions.db")).await.unwrap();

        let session = store.create_session("/work", None).await.unwrap();
        assert_eq!(session.cwd, "/work");
        assert!(session.active_leaf_id.is_none());

        assert_eq!(
            store.get_session(&session.id).await.unwrap(),
            Some(session.clone())
        );

        store
            .set_session_name(&session.id, Some("demo"))
            .await
            .unwrap();
        store
            .set_active_leaf(&session.id, Some("leaf"))
            .await
            .unwrap();
        let reloaded = store.get_session(&session.id).await.unwrap().unwrap();
        assert_eq!(reloaded.name.as_deref(), Some("demo"));
        assert_eq!(reloaded.active_leaf_id.as_deref(), Some("leaf"));

        assert_eq!(store.list_sessions().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn missing_session_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("sessions.db")).await.unwrap();
        assert!(store.get_session("nope").await.unwrap().is_none());
    }
}
