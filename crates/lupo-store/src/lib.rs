//! The SQLite session store.
//!
//! [`Store`] owns a connection pool and runs the embedded migrations on open.
//! The schema is normalized: sessions and their entries, with one detail table
//! per entry kind.

mod context;
mod importer;
mod message;
mod session;

pub use importer::{ImportError, ImportOutcome};
pub use message::StoredMessage;
pub use session::Session;

use std::path::Path;

use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

/// A handle to the session database.
pub struct Store {
    pool: SqlitePool,
}

impl Store {
    /// Open (creating if needed) the database at `path` and run migrations.
    pub async fn open(path: &Path) -> Result<Self, StoreError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .foreign_keys(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await?;
        sqlx::migrate!().run(&pool).await?;
        Ok(Self { pool })
    }

    /// The underlying connection pool.
    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }
}

/// A fresh entry/session identifier.
pub(crate) fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

/// The current time as an RFC 3339 string.
pub(crate) fn now_iso() -> String {
    time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}

/// Errors from the store.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// A database operation failed.
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    /// A migration failed.
    #[error("migration error: {0}")]
    Migrate(#[from] sqlx::migrate::MigrateError),
    /// A filesystem operation failed.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    /// A referenced session or entry does not exist.
    #[error("session not found")]
    Missing,
    /// A session cannot be deleted because others forked from it.
    #[error("session has {} child session(s): {}", .0.len(), .0.join(", "))]
    HasChildren(Vec<String>),
    /// Stored data could not be interpreted.
    #[error("invalid stored data: {0}")]
    Decode(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn table_exists(store: &Store, name: &str) -> bool {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?",
        )
        .bind(name)
        .fetch_one(store.pool())
        .await
        .unwrap();
        count == 1
    }

    #[tokio::test]
    async fn opens_and_migrates() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("nested/sessions.db"))
            .await
            .unwrap();

        for table in [
            "sessions",
            "entries",
            "content_blocks",
            "usage",
            "tool_results",
        ] {
            assert!(table_exists(&store, table).await, "missing table {table}");
        }
    }

    #[tokio::test]
    async fn reopening_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        Store::open(&path).await.unwrap();
        Store::open(&path).await.unwrap();
    }
}
