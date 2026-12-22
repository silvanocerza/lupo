//! The TUI application state and rendering.

use std::cmp;

use lupo_agent::AgentEvent;
use ratatui::Frame;
use ratatui::layout::Constraint::{Fill, Length};
use ratatui::layout::Layout;
use ratatui::style::Style;
use ratatui::symbols;
use ratatui::widgets::{Block, Borders, Widget};
use ratatui_textarea::{Input, Key, TextArea};

use crate::entry::Entry;

/// The interactive application.
pub struct App {
    exit: bool,
    busy: bool,
    transcript: Vec<Entry>,
    input: TextArea<'static>,
}

impl Default for App {
    fn default() -> Self {
        Self::new()
    }
}

impl App {
    /// Create an app with an empty transcript.
    pub fn new() -> Self {
        let mut input = TextArea::default();
        input.set_wrap_mode(ratatui_textarea::WrapMode::WordOrGlyph);
        input.set_block(input_block(false));
        Self {
            exit: false,
            busy: false,
            transcript: Vec::new(),
            input,
        }
    }

    /// Whether the user asked to quit.
    pub fn is_exit(&self) -> bool {
        self.exit
    }

    /// Whether the agent is currently running.
    pub fn busy(&self) -> bool {
        self.busy
    }

    /// The transcript so far.
    pub fn transcript(&self) -> &[Entry] {
        &self.transcript
    }

    /// Handle a key input. Returns the submitted text, if the user pressed Enter.
    pub fn handle_input(&mut self, input: Input) -> Option<String> {
        match input {
            Input { key: Key::Esc, .. } => {
                self.exit = true;
                None
            }
            Input {
                key: Key::Enter,
                shift: true,
                ..
            } => {
                self.input.input(Input {
                    shift: false,
                    ..input
                });
                None
            }
            Input {
                key: Key::Enter,
                ctrl: false,
                alt: false,
                shift: false,
            } => self.submit(),
            input => {
                self.input.input(input);
                None
            }
        }
    }

    fn submit(&mut self) -> Option<String> {
        if self.input.is_empty() {
            return None;
        }
        self.input.select_all();
        self.input.cut();
        let text = self.input.yank_text();
        if text.trim().is_empty() {
            return None;
        }
        self.transcript.push(Entry::User(text.clone()));
        self.busy = true;
        Some(text)
    }

    /// Fold an agent event into the transcript.
    pub fn apply(&mut self, event: AgentEvent) {
        match event {
            AgentEvent::TurnStart => self.busy = true,
            AgentEvent::TextDelta(delta) => self.append_assistant(&delta),
            AgentEvent::ThinkingDelta(delta) => self.append_thinking(&delta),
            AgentEvent::ToolCallStarted {
                id,
                name,
                arguments,
                ..
            } => self.transcript.push(Entry::Tool {
                id,
                name,
                arguments: arguments.to_string(),
                result: None,
                is_error: false,
            }),
            AgentEvent::ToolCallFinished {
                id,
                content,
                is_error,
                ..
            } => {
                let text = content
                    .iter()
                    .filter_map(|block| block.as_text())
                    .collect::<Vec<_>>()
                    .join("");
                if let Some(Entry::Tool {
                    result,
                    is_error: flag,
                    ..
                }) = self.transcript.iter_mut().rev().find(
                    |entry| matches!(entry, Entry::Tool { id: entry_id, .. } if entry_id == &id),
                ) {
                    *result = Some(text);
                    *flag = is_error;
                }
            }
            AgentEvent::MessageEnd(_) | AgentEvent::Usage(_) => {}
            AgentEvent::Error(message) => {
                self.transcript
                    .push(Entry::Notice(format!("error: {message}")));
                self.busy = false;
            }
            AgentEvent::Aborted => {
                self.transcript.push(Entry::Notice("aborted".into()));
                self.busy = false;
            }
            AgentEvent::Done => self.busy = false,
        }
    }

    fn append_assistant(&mut self, delta: &str) {
        match self.transcript.last_mut() {
            Some(Entry::Assistant(text)) => text.push_str(delta),
            _ => self.transcript.push(Entry::Assistant(delta.to_string())),
        }
    }

    fn append_thinking(&mut self, delta: &str) {
        match self.transcript.last_mut() {
            Some(Entry::Thinking(text)) => text.push_str(delta),
            _ => self.transcript.push(Entry::Thinking(delta.to_string())),
        }
    }

    /// Render the app into the frame.
    pub fn draw(&mut self, frame: &mut Frame) {
        let input_height = cmp::max(3, self.input.lines().len()) as u16 + 2;
        let [discussion, input_area] = frame
            .area()
            .layout(&Layout::vertical([Fill(1), Length(input_height)]));

        let mut constraints: Vec<_> = self
            .transcript
            .iter()
            .map(|entry| Length(entry.height()))
            .collect();
        constraints.push(Fill(1));
        let rows = discussion.layout_vec(&Layout::vertical(constraints));

        for (entry, area) in self.transcript.iter().zip(rows) {
            entry.render(area, frame.buffer_mut());
        }

        self.input.set_block(input_block(self.busy));
        self.input.render(input_area, frame.buffer_mut());
    }
}

fn input_block(busy: bool) -> Block<'static> {
    let title = if busy { "Working…" } else { "Message" };
    Block::new()
        .border_style(Style::new().blue())
        .border_set(symbols::border::LIGHT_DOUBLE_DASHED)
        .borders(Borders::ALL)
        .title(title)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lupo_core::ContentBlock;

    fn key(key: Key) -> Input {
        Input {
            key,
            ctrl: false,
            alt: false,
            shift: false,
        }
    }

    fn type_text(app: &mut App, text: &str) {
        for ch in text.chars() {
            app.handle_input(Input {
                key: Key::Char(ch),
                ctrl: false,
                alt: false,
                shift: false,
            });
        }
    }

    #[test]
    fn submitting_returns_text_and_records_it() {
        let mut app = App::new();
        type_text(&mut app, "hello");
        let submitted = app.handle_input(key(Key::Enter));
        assert_eq!(submitted.as_deref(), Some("hello"));
        assert_eq!(app.transcript(), &[Entry::User("hello".into())]);
        assert!(app.busy());
    }

    #[test]
    fn esc_requests_exit() {
        let mut app = App::new();
        app.handle_input(key(Key::Esc));
        assert!(app.is_exit());
    }

    #[test]
    fn text_deltas_accumulate_into_one_entry() {
        let mut app = App::new();
        app.apply(AgentEvent::TextDelta("Hel".into()));
        app.apply(AgentEvent::TextDelta("lo".into()));
        assert_eq!(app.transcript(), &[Entry::Assistant("Hello".into())]);
    }

    #[test]
    fn tool_result_attaches_to_its_call() {
        let mut app = App::new();
        app.apply(AgentEvent::ToolCallStarted {
            id: "c1".into(),
            name: "read".into(),
            arguments: serde_json::json!({ "path": "a" }),
        });
        app.apply(AgentEvent::ToolCallFinished {
            id: "c1".into(),
            name: "read".into(),
            is_error: false,
            content: vec![ContentBlock::text("contents")],
        });
        match &app.transcript()[0] {
            Entry::Tool { result, .. } => assert_eq!(result.as_deref(), Some("contents")),
            other => panic!("expected tool entry, got {other:?}"),
        }
    }

    #[test]
    fn done_clears_busy() {
        let mut app = App::new();
        app.apply(AgentEvent::TurnStart);
        assert!(app.busy());
        app.apply(AgentEvent::Done);
        assert!(!app.busy());
    }
}
