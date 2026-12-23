//! The TUI application state and rendering.

use std::cmp;

use lupo_agent::AgentEvent;
use ratatui::Frame;
use ratatui::crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, MouseEventKind};
use ratatui::layout::Constraint::{Fill, Length};
use ratatui::layout::Layout;
use ratatui::style::{Color, Modifier, Style};
use ratatui::symbols;
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, Borders, Paragraph, Widget, Wrap};
use ratatui_textarea::{Input, Key, TextArea};

use crate::entry::Entry;

/// Rows scrolled per mouse wheel notch.
const SCROLL_STEP: u16 = 3;
/// Rows scrolled per PageUp/PageDown.
const SCROLL_PAGE: u16 = 10;

/// The interactive application.
pub struct App {
    exit: bool,
    busy: bool,
    expand_tools: bool,
    transcript: Vec<Entry>,
    input: TextArea<'static>,
    scroll: u16,
    stick_to_bottom: bool,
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
            expand_tools: false,
            transcript: Vec::new(),
            input,
            scroll: 0,
            stick_to_bottom: true,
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

    /// Handle a terminal event. Returns submitted text on Enter.
    pub fn handle_event(&mut self, event: Event) -> Option<String> {
        match event {
            Event::Key(key) if key.kind == KeyEventKind::Press => {
                if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('o') {
                    self.expand_tools = !self.expand_tools;
                    return None;
                }
                match key.code {
                    KeyCode::PageUp => {
                        self.scroll_up(SCROLL_PAGE);
                        None
                    }
                    KeyCode::PageDown => {
                        self.scroll_down(SCROLL_PAGE);
                        None
                    }
                    _ => self.handle_input(Event::Key(key).into()),
                }
            }
            Event::Mouse(mouse) => {
                match mouse.kind {
                    MouseEventKind::ScrollUp => self.scroll_up(SCROLL_STEP),
                    MouseEventKind::ScrollDown => self.scroll_down(SCROLL_STEP),
                    _ => {}
                }
                None
            }
            _ => None,
        }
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
        self.stick_to_bottom = true;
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
        // Keep the newest content in view.
        self.stick_to_bottom = true;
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

    fn scroll_up(&mut self, amount: u16) {
        self.stick_to_bottom = false;
        self.scroll = self.scroll.saturating_sub(amount);
    }

    fn scroll_down(&mut self, amount: u16) {
        self.stick_to_bottom = false;
        self.scroll = self.scroll.saturating_add(amount);
    }

    fn transcript_text(&self) -> Text<'static> {
        let mut lines: Vec<Line<'static>> = Vec::new();
        for (index, entry) in self.transcript.iter().enumerate() {
            if index > 0 {
                lines.push(Line::default());
            }
            lines.extend(entry.lines(self.expand_tools));
        }
        Text::from(lines)
    }

    /// Render the app into the frame.
    pub fn draw(&mut self, frame: &mut Frame) {
        let input_height = cmp::max(3, self.input.lines().len()) as u16 + 2;
        let [status_area, transcript_area, input_area] = frame.area().layout(&Layout::vertical([
            Length(1),
            Fill(1),
            Length(input_height),
        ]));

        frame.render_widget(Paragraph::new(status_line(self.busy)), status_area);

        let text = self.transcript_text();
        let total = Paragraph::new(text.clone())
            .wrap(Wrap { trim: false })
            .line_count(transcript_area.width);
        let viewport = transcript_area.height as usize;
        let max_scroll = total.saturating_sub(viewport) as u16;
        if self.stick_to_bottom {
            self.scroll = max_scroll;
        }
        self.scroll = self.scroll.min(max_scroll);
        frame.render_widget(
            Paragraph::new(text)
                .wrap(Wrap { trim: false })
                .scroll((self.scroll, 0)),
            transcript_area,
        );

        self.input.set_block(input_block(self.busy));
        self.input.render(input_area, frame.buffer_mut());
    }
}

fn status_line(busy: bool) -> Line<'static> {
    let state = if busy {
        Span::styled("working…", Style::new().fg(Color::Yellow))
    } else {
        Span::styled("idle", Style::new().fg(Color::DarkGray))
    };
    Line::from(vec![
        Span::styled(
            " Lupo ",
            Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        state,
        Span::styled("  (ctrl+o: tool output)", Style::new().fg(Color::DarkGray)),
    ])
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

    #[test]
    fn ctrl_o_toggles_tool_expansion() {
        let mut app = App::new();
        assert!(!app.expand_tools);
        app.handle_event(Event::Key(ratatui::crossterm::event::KeyEvent::new(
            KeyCode::Char('o'),
            KeyModifiers::CONTROL,
        )));
        assert!(app.expand_tools);
    }
}
