//! The first-party filesystem tools.

mod edit;
mod ls;
mod read;
mod write;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::registry::ToolRegistry;

pub use edit::EditTool;
pub use ls::LsTool;
pub use read::ReadTool;
pub use write::WriteTool;

/// Register the built-in filesystem tools.
pub fn register(registry: &mut ToolRegistry) {
    registry.register(Arc::new(ReadTool));
    registry.register(Arc::new(WriteTool));
    registry.register(Arc::new(EditTool));
    registry.register(Arc::new(LsTool));
}

/// Resolve a tool path against the working directory.
pub(crate) fn resolve(cwd: &Path, path: &str) -> PathBuf {
    let path = Path::new(path);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool::ToolContext;
    use serde_json::json;

    fn registry() -> ToolRegistry {
        let mut registry = ToolRegistry::new();
        register(&mut registry);
        registry
    }

    fn context(dir: &tempfile::TempDir) -> ToolContext {
        ToolContext::new(dir.path())
    }

    #[tokio::test]
    async fn write_then_read_round_trips() {
        let registry = registry();
        let dir = tempfile::tempdir().unwrap();
        let context = context(&dir);

        let written = registry
            .execute(
                "write",
                &json!({ "path": "a.txt", "content": "one\ntwo\nthree" }),
                &context,
            )
            .await;
        assert!(!written.is_error, "{written:?}");

        let read = registry
            .execute("read", &json!({ "path": "a.txt" }), &context)
            .await;
        assert_eq!(read.content[0].as_text(), Some("one\ntwo\nthree"));
    }

    #[tokio::test]
    async fn read_supports_offset_and_limit() {
        let registry = registry();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "one\ntwo\nthree\nfour").unwrap();

        let read = registry
            .execute(
                "read",
                &json!({ "path": "a.txt", "offset": 1, "limit": 2 }),
                &context(&dir),
            )
            .await;
        assert_eq!(read.content[0].as_text(), Some("two\nthree"));
    }

    #[tokio::test]
    async fn write_creates_parent_directories() {
        let registry = registry();
        let dir = tempfile::tempdir().unwrap();
        let written = registry
            .execute(
                "write",
                &json!({ "path": "nested/deep/a.txt", "content": "hi" }),
                &context(&dir),
            )
            .await;
        assert!(!written.is_error, "{written:?}");
        assert!(dir.path().join("nested/deep/a.txt").is_file());
    }

    #[tokio::test]
    async fn edit_replaces_unique_text() {
        let registry = registry();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "hello world").unwrap();

        let edited = registry
            .execute(
                "edit",
                &json!({ "path": "a.txt", "old_string": "world", "new_string": "there" }),
                &context(&dir),
            )
            .await;
        assert!(!edited.is_error, "{edited:?}");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
            "hello there"
        );
    }

    #[tokio::test]
    async fn edit_rejects_ambiguous_text() {
        let registry = registry();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "x x").unwrap();

        let edited = registry
            .execute(
                "edit",
                &json!({ "path": "a.txt", "old_string": "x", "new_string": "y" }),
                &context(&dir),
            )
            .await;
        assert!(edited.is_error);
        assert!(edited.content[0].as_text().unwrap().contains("not unique"));
    }

    #[tokio::test]
    async fn ls_lists_entries_with_dir_marker() {
        let registry = registry();
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join("file.txt"), "data").unwrap();

        let listed = registry.execute("ls", &json!({}), &context(&dir)).await;
        let text = listed.content[0].as_text().unwrap();
        assert!(text.contains("file.txt  4 B"), "got: {text}");
        assert!(text.contains("sub/"));
    }

    #[tokio::test]
    async fn read_reports_a_missing_file() {
        let registry = registry();
        let dir = tempfile::tempdir().unwrap();
        let read = registry
            .execute("read", &json!({ "path": "nope.txt" }), &context(&dir))
            .await;
        assert!(read.is_error);
    }
}
