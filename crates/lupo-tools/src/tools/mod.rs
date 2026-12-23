//! The first-party filesystem tools.

mod bash;
mod edit;
mod find;
mod grep;
mod ls;
mod read;
mod write;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::registry::ToolRegistry;

pub use bash::BashTool;
pub use edit::EditTool;
pub use find::FindTool;
pub use grep::GrepTool;
pub use ls::LsTool;
pub use read::ReadTool;
pub use write::WriteTool;

/// The built-in tools.
pub fn builtin_tools() -> Vec<Arc<dyn crate::tool::Tool>> {
    vec![
        Arc::new(ReadTool),
        Arc::new(WriteTool),
        Arc::new(EditTool),
        Arc::new(LsTool),
        Arc::new(GrepTool),
        Arc::new(FindTool),
        Arc::new(BashTool),
    ]
}

/// Register the built-in tools.
pub fn register(registry: &mut ToolRegistry) {
    for tool in builtin_tools() {
        registry.register(tool);
    }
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

/// A path relative to `cwd`, when it is inside it.
pub(crate) fn relative(cwd: &Path, path: &Path) -> String {
    path.strip_prefix(cwd)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}

/// Whether a file matches a glob, by file name or by relative path.
pub(crate) fn matches_filter(pattern: &glob::Pattern, cwd: &Path, path: &Path) -> bool {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    pattern.matches(name) || pattern.matches_path(Path::new(&relative(cwd, path)))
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

    #[tokio::test]
    async fn grep_finds_matches_case_insensitively() {
        let registry = registry();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "hello\nworld\n").unwrap();
        std::fs::write(dir.path().join("b.txt"), "HELLO again\n").unwrap();

        let result = registry
            .execute(
                "grep",
                &json!({ "pattern": "hello", "ignore_case": true }),
                &context(&dir),
            )
            .await;
        let text = result.content[0].as_text().unwrap();
        assert!(text.contains("a.txt:1: hello"), "got: {text}");
        assert!(text.contains("b.txt:1: HELLO again"), "got: {text}");
    }

    #[tokio::test]
    async fn grep_respects_the_glob_filter() {
        let registry = registry();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.rs"), "hit\n").unwrap();
        std::fs::write(dir.path().join("a.md"), "hit\n").unwrap();

        let result = registry
            .execute(
                "grep",
                &json!({ "pattern": "hit", "glob": "*.rs" }),
                &context(&dir),
            )
            .await;
        let text = result.content[0].as_text().unwrap();
        assert!(text.contains("a.rs"));
        assert!(!text.contains("a.md"));
    }

    #[tokio::test]
    async fn grep_reports_no_matches_and_bad_patterns() {
        let registry = registry();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "content\n").unwrap();

        let none = registry
            .execute("grep", &json!({ "pattern": "zzz" }), &context(&dir))
            .await;
        assert_eq!(none.content[0].as_text(), Some("no matches"));

        let bad = registry
            .execute("grep", &json!({ "pattern": "(" }), &context(&dir))
            .await;
        assert!(bad.is_error);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn bash_runs_a_command() {
        let registry = registry();
        let dir = tempfile::tempdir().unwrap();
        let result = registry
            .execute("bash", &json!({ "command": "echo hello" }), &context(&dir))
            .await;
        assert!(!result.is_error, "{result:?}");
        assert!(result.content[0].as_text().unwrap().contains("hello"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn bash_reports_failure_exit_codes() {
        let registry = registry();
        let dir = tempfile::tempdir().unwrap();
        let result = registry
            .execute("bash", &json!({ "command": "exit 3" }), &context(&dir))
            .await;
        assert!(result.is_error);
        assert!(result.content[0].as_text().unwrap().contains("exit code 3"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn bash_times_out() {
        let registry = registry();
        let dir = tempfile::tempdir().unwrap();
        let result = registry
            .execute(
                "bash",
                &json!({ "command": "sleep 5", "timeout_secs": 1 }),
                &context(&dir),
            )
            .await;
        assert!(result.is_error);
        assert!(result.content[0].as_text().unwrap().contains("timed out"));
    }

    #[tokio::test]
    async fn find_matches_glob_patterns() {
        let registry = registry();
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/a.rs"), "").unwrap();
        std::fs::write(dir.path().join("src/b.md"), "").unwrap();

        let result = registry
            .execute("find", &json!({ "pattern": "**/*.rs" }), &context(&dir))
            .await;
        let text = result.content[0].as_text().unwrap();
        assert!(text.contains("src/a.rs"), "got: {text}");
        assert!(!text.contains("b.md"));
    }
}
