mod logging;

use color_eyre::eyre::Result;

fn main() -> Result<()> {
    color_eyre::install()?;

    let paths = lupo_core::Paths::discover();

    // Logging is best-effort: a bad log path must not prevent the app from
    // starting. Without a logger, `tracing` calls become no-ops.
    let _logging = match logging::init(&paths.log_file()) {
        Ok(guard) => Some(guard),
        Err(err) => {
            eprintln!("lupo: logging disabled: {err}");
            None
        }
    };
    tracing::info!(config_dir = %paths.config_dir.display(), "lupo starting");

    lupo_tui::run()
}
