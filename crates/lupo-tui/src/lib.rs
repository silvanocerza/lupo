//! Terminal UI for Lupo.
//!
//! [`run`] drives an interactive session: it renders the transcript, reads
//! keyboard input on a background thread, forwards submitted messages on a
//! channel, and folds [`AgentEvent`]s from another channel into the view.

mod app;
mod entry;

pub use app::App;
pub use entry::Entry;

use std::time::Duration;

use color_eyre::eyre::Result;
use lupo_agent::AgentEvent;
use ratatui::crossterm::event;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

/// Run the interactive UI until the user quits.
///
/// Submitted messages are sent on `input`; agent events are read from `events`.
pub async fn run(
    input: UnboundedSender<String>,
    mut events: UnboundedReceiver<AgentEvent>,
) -> Result<()> {
    let mut app = App::new();

    // Crossterm's `event::read` is blocking, so read keys on a dedicated thread
    // and forward them to the async loop.
    let (key_tx, mut key_rx) = tokio::sync::mpsc::unbounded_channel();
    std::thread::spawn(move || {
        while let Ok(event) = event::read() {
            if key_tx.send(event).is_err() {
                break;
            }
        }
    });

    let mut terminal = ratatui::init();
    let _ = terminal.show_cursor();
    let mut tick = tokio::time::interval(Duration::from_millis(50));

    let result = loop {
        terminal.draw(|frame| app.draw(frame))?;

        tokio::select! {
            Some(key) = key_rx.recv() => {
                if let Some(text) = app.handle_input(key.into()) {
                    let _ = input.send(text);
                }
            }
            Some(event) = events.recv() => app.apply(event),
            _ = tick.tick() => {}
        }

        if app.is_exit() {
            break Ok(());
        }
    };

    ratatui::restore();
    result
}
