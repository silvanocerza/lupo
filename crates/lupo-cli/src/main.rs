use color_eyre::eyre::Result;

fn main() -> Result<()> {
    color_eyre::install()?;
    lupo_tui::run()
}
