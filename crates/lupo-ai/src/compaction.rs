//! Context compaction: the core decides *when*, a plugin decides *how*.
//!
//! When a session's history grows past a threshold the agent hands it to a
//! [`Compactor`], which returns a shorter history — typically a summary of the
//! older turns followed by the recent tail. The trait lives here because
//! summarizing needs a [`Provider`].

use async_trait::async_trait;
use lupo_core::{Message, Model};

use crate::Provider;

/// What the core hands a compactor.
pub struct CompactContext<'a> {
    /// The provider to summarize with.
    pub provider: &'a dyn Provider,
    /// The model to summarize with.
    pub model: Model,
    /// How many recent messages to leave untouched.
    pub keep_recent: usize,
}

/// Errors from compaction.
#[derive(Debug, thiserror::Error)]
pub enum CompactionError {
    /// Compaction failed; the history is left as it was.
    #[error("compaction failed: {0}")]
    Failed(String),
}

/// The result of compaction: a summary of the older turns, plus the recent ones
/// to keep.
#[derive(Debug, Clone, PartialEq)]
pub struct Compacted {
    /// The summary that replaces the older messages.
    pub summary: String,
    /// The recent messages kept after the summary.
    pub kept: Vec<Message>,
}

/// Replaces older messages with a summary.
#[async_trait]
pub trait Compactor: Send + Sync {
    /// Return a summary of the older history and the recent messages to keep.
    async fn compact(
        &self,
        history: Vec<Message>,
        context: CompactContext<'_>,
    ) -> Result<Compacted, CompactionError>;
}
