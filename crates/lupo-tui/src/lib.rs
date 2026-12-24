//! Terminal UI for Lupo.
//!
//! [`run`] drives an interactive session: it renders the transcript, reads
//! terminal events (keys and mouse) on a background thread, forwards submitted
//! messages on a channel, and folds [`AgentEvent`]s from another channel into
//! the view.

mod app;
mod entry;
mod markdown;
mod wrap;

pub use app::App;
pub use entry::Entry;

/// A slash command contributed by a plugin.
#[derive(Debug, Clone)]
pub struct CommandInfo {
    /// Command name, typed after `/`.
    pub name: String,
    /// Short description shown in completion.
    pub description: String,
    /// Argument hint such as `[focus]`.
    pub argument_hint: Option<String>,
    /// The prompt template; `$ARGUMENTS` is replaced by the typed arguments.
    pub body: String,
}

use std::time::Duration;

use color_eyre::eyre::Result;
use lupo_agent::{AgentEvent, Approval, ApprovalRequest};
use lupo_core::Message;
use ratatui::crossterm::event::{self, DisableMouseCapture, EnableMouseCapture};
use ratatui::crossterm::execute;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::sync::oneshot;

/// Run the interactive UI until the user quits.
///
/// Submitted messages are sent on `input`; agent events are read from `events`;
/// `model` is shown in the status bar; `history` seeds the transcript (for
/// example when a session is resumed); `commands` are the available slash
/// commands.
pub async fn run(
    input: UnboundedSender<String>,
    mut events: UnboundedReceiver<AgentEvent>,
    mut approvals: UnboundedReceiver<(ApprovalRequest, oneshot::Sender<Approval>)>,
    model: Option<String>,
    history: Vec<Message>,
    commands: Vec<CommandInfo>,
) -> Result<()> {
    let mut app = App::new().with_commands(commands);
    if let Some(model) = model {
        app = app.with_model(model);
    }
    app.load_history(&history);

    // Crossterm's `event::read` is blocking, so read events on a dedicated
    // thread and forward them to the async loop.
    let (event_tx, mut event_rx) = tokio::sync::mpsc::unbounded_channel();
    std::thread::spawn(move || {
        while let Ok(event) = event::read() {
            if event_tx.send(event).is_err() {
                break;
            }
        }
    });

    let mut terminal = ratatui::init();
    let _ = terminal.show_cursor();
    let _ = execute!(std::io::stdout(), EnableMouseCapture);
    let mut tick = tokio::time::interval(Duration::from_millis(50));

    let result = loop {
        terminal.draw(|frame| app.draw(frame))?;

        tokio::select! {
            Some(event) = event_rx.recv() => {
                if let Some(text) = app.handle_event(event) {
                    let _ = input.send(text);
                }
            }
            Some(event) = events.recv() => app.apply(event),
            Some((request, respond)) = approvals.recv() => app.set_pending(request, respond),
            _ = tick.tick() => {}
        }

        if app.is_exit() {
            break Ok(());
        }
    };

    let _ = execute!(std::io::stdout(), DisableMouseCapture);
    ratatui::restore();
    result
}
