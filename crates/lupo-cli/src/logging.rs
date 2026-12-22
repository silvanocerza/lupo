//! Logging setup for the `lupo` binary.
//!
//! Logs go to a rolling file (never stdout or stderr) so the interactive TUI is
//! not corrupted. The `RUST_LOG` environment variable overrides the default
//! filter.

use std::path::Path;

use color_eyre::eyre::{Result, WrapErr, eyre};
use tracing_subscriber::EnvFilter;

/// Number of rotated log files to keep.
const MAX_LOG_FILES: usize = 7;

/// Keeps the non-blocking writer's worker thread alive. Dropping it flushes and
/// stops logging, so it must live for the duration of the program.
#[must_use = "dropping the guard stops logging"]
pub struct LoggingGuard {
    _guard: tracing_appender::non_blocking::WorkerGuard,
}

/// Install the global logger, writing to a daily-rolling file named after
/// `log_file` (e.g. `lupo.log.2025-12-22`).
///
/// Creates parent directories as needed and keeps the last [`MAX_LOG_FILES`]
/// files. Fails if the log directory cannot be prepared or a logger is already
/// installed.
pub fn init(log_file: &Path) -> Result<LoggingGuard> {
    let directory = log_file.parent().unwrap_or_else(|| Path::new("."));
    let prefix = log_file
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("lupo.log");

    std::fs::create_dir_all(directory)
        .wrap_err_with(|| format!("creating log directory {}", directory.display()))?;

    let appender = tracing_appender::rolling::RollingFileAppender::builder()
        .rotation(tracing_appender::rolling::Rotation::DAILY)
        .filename_prefix(prefix)
        .max_log_files(MAX_LOG_FILES)
        .build(directory)
        .wrap_err_with(|| format!("opening rolling log in {}", directory.display()))?;

    let (writer, guard) = tracing_appender::non_blocking(appender);
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));

    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(writer)
        .with_ansi(false)
        .try_init()
        .map_err(|err| eyre!("installing logger failed: {err}"))?;

    Ok(LoggingGuard { _guard: guard })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_to_rolling_log_file() {
        let dir = tempfile::tempdir().unwrap();
        let log_dir = dir.path().join("nested");
        let log_file = log_dir.join("lupo.log");

        let guard = init(&log_file).expect("init logging");
        tracing::info!("hello from the test");
        drop(guard); // flush the non-blocking writer

        let contents = std::fs::read_dir(&log_dir)
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .find(|path| {
                path.file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with("lupo.log"))
            })
            .map(|path| std::fs::read_to_string(path).unwrap());

        let contents = contents.expect("a log file was created");
        assert!(
            contents.contains("hello from the test"),
            "log contents: {contents:?}"
        );
    }
}
