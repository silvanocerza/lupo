//! Terminal UI for Lupo.
//!
//! [`run`] drives an interactive session: it renders the transcript, reads
//! terminal events (keys and mouse) on a background thread, forwards submitted
//! messages on a channel, and folds [`AgentEvent`]s from another channel into
//! the view.

mod app;
mod entry;
mod format;
mod markdown;
mod selection;
mod status;
mod wrap;

pub use app::App;
pub use entry::Entry;
/// The git branch for `dir`, if it is inside a checkout.
///
/// Reads `.git/HEAD` directly, walking up the tree, so it costs one small file
/// read and needs no git process. Worktrees and submodules (where `.git` is a
/// file pointing elsewhere) report `None` rather than a wrong answer.
pub fn detect_branch(dir: &Path) -> Option<String> {
    for ancestor in dir.ancestors() {
        let head = ancestor.join(".git").join("HEAD");
        let Ok(contents) = std::fs::read_to_string(&head) else {
            continue;
        };
        let reference = contents.trim().strip_prefix("ref: ")?;
        // Branch names may contain slashes (`feat/x`), so strip the known
        // prefix rather than taking the last path component.
        let branch = reference
            .strip_prefix("refs/heads/")
            .unwrap_or_else(|| reference.rsplit('/').next().unwrap_or(reference));
        if !branch.is_empty() {
            return Some(branch.to_string());
        }
    }
    None
}

/// What the UI sends to the worker.
#[derive(Debug, Clone, PartialEq)]
pub enum Input {
    /// A submitted message.
    Message(String),
    /// Compact the history now (`/compact`).
    Compact,
    /// Abort the turn that is currently running.
    Interrupt,
}

impl Input {
    /// The submitted text, for a message.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Message(text) => Some(text),
            Self::Compact | Self::Interrupt => None,
        }
    }
}

/// Ambient facts about the session, shown in the status bar.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Context {
    /// The working directory (already home-abbreviated).
    pub cwd: Option<String>,
    /// The current git branch, when the working directory is a checkout.
    pub branch: Option<String>,
    /// The session id.
    pub session: Option<String>,
    /// The active permission mode.
    pub permission_mode: Option<String>,
    /// `provider/model`, shown top-right.
    pub model: Option<String>,
    /// The reasoning effort in force, when reasoning is on.
    pub thinking_level: Option<String>,
    /// The model's context window, for the context gauge.
    pub context_window: Option<u64>,
    /// The token count at which the agent compacts.
    pub compaction_threshold: Option<u64>,
    /// Usage recorded for this session before the UI started, so a resumed
    /// session shows its totals instead of starting from zero.
    pub usage: Option<lupo_core::Usage>,
    /// The last request's prompt tokens, for the context gauge.
    pub context_tokens: u64,
}

/// A slash command available in the input.
#[derive(Debug, Clone)]
pub struct CommandInfo {
    /// Command name, typed after `/`.
    pub name: String,
    /// Short description shown in completion and help.
    pub description: String,
    /// Argument hint such as `[focus]`.
    pub argument_hint: Option<String>,
    /// Named arguments declared in frontmatter, in positional order.
    pub arguments: Vec<String>,
    /// What running the command does.
    pub kind: CommandKind,
}

/// What a command does when it runs.
#[derive(Debug, Clone)]
pub enum CommandKind {
    /// Expanded into a submitted message and sent to the model.
    Prompt {
        /// The template; `$ARGUMENTS` is replaced by the typed arguments.
        body: String,
    },
    /// Handled by the UI, with no model call.
    Local(LocalAction),
}

/// A command the UI handles itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalAction {
    /// Exit.
    Quit,
    /// Compact the conversation.
    Compact,
    /// Abort the turn that is currently running.
    Interrupt,
}

use std::io::Write;
use std::path::Path;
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
    input: UnboundedSender<Input>,
    mut events: UnboundedReceiver<AgentEvent>,
    mut approvals: UnboundedReceiver<(ApprovalRequest, oneshot::Sender<Approval>)>,
    context: Context,
    history: Vec<Message>,
    commands: Vec<CommandInfo>,
) -> Result<()> {
    let mut app = App::new().with_commands(commands).with_context(context);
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
                if let Some(action) = app.handle_event(event) {
                    let _ = input.send(action);
                }
            }
            Some(event) = events.recv() => app.apply(event),
            Some((request, respond)) = approvals.recv() => app.set_pending(request, respond),
            _ = tick.tick() => {}
        }

        // A copy is queued during event handling and written here, so the
        // sequence never interleaves with a draw.
        if let Some(sequence) = app.take_clipboard() {
            let mut out = std::io::stdout();
            let _ = out.write_all(sequence.as_bytes());
            let _ = out.flush();
        }

        if app.is_exit() {
            break Ok(());
        }
    };

    let _ = execute!(std::io::stdout(), DisableMouseCapture);
    ratatui::restore();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_the_branch_of_a_checkout() {
        let dir = tempfile::tempdir().unwrap();
        let git = dir.path().join(".git");
        std::fs::create_dir_all(&git).unwrap();
        std::fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();

        assert_eq!(detect_branch(dir.path()).as_deref(), Some("main"));
    }

    #[test]
    fn detects_the_branch_from_a_nested_directory() {
        let dir = tempfile::tempdir().unwrap();
        let git = dir.path().join(".git");
        std::fs::create_dir_all(&git).unwrap();
        std::fs::write(git.join("HEAD"), "ref: refs/heads/feat/x\n").unwrap();
        let nested = dir.path().join("a/b");
        std::fs::create_dir_all(&nested).unwrap();

        assert_eq!(detect_branch(&nested).as_deref(), Some("feat/x"));
    }

    #[test]
    fn a_detached_head_has_no_branch() {
        let dir = tempfile::tempdir().unwrap();
        let git = dir.path().join(".git");
        std::fs::create_dir_all(&git).unwrap();
        std::fs::write(git.join("HEAD"), "2bad794e73bb4a6ba4efd85aa272b461\n").unwrap();

        assert_eq!(detect_branch(dir.path()), None);
    }

    #[test]
    fn outside_a_checkout_there_is_no_branch() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(detect_branch(dir.path()), None);
    }
}
