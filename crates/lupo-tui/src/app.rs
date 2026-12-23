//! The TUI application state and rendering.

use std::cmp;
use std::ops::Range;

use lupo_agent::AgentEvent;
use lupo_core::Usage;
use ratatui::Frame;
use ratatui::crossterm::event::{
    Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
};
use ratatui::layout::Constraint::{Fill, Length};
use ratatui::layout::{Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::symbols;
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{
    Block, Borders, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState, Widget,
};
use ratatui_textarea::{Input, Key, TextArea};

use crate::entry::Entry;

/// The wrapped transcript: lines, per-entry row ranges, and the total height.
type TranscriptLayout = (Vec<Line<'static>>, Vec<(Range<usize>, usize)>, usize);

/// Rows scrolled per mouse wheel notch.
const SCROLL_STEP: u16 = 3;
/// Rows scrolled per PageUp/PageDown.
const SCROLL_PAGE: u16 = 10;

/// The interactive application.
pub struct App {
    exit: bool,
    busy: bool,
    transcript: Vec<Entry>,
    input: TextArea<'static>,
    scroll: u16,
    stick_to_bottom: bool,
    /// Transcript row ranges per entry, for click hit-testing.
    hits: Vec<(Range<usize>, usize)>,
    /// The transcript viewport from the last draw.
    transcript_area: Rect,
    model: String,
    usage: Usage,
    history: Vec<String>,
    history_index: Option<usize>,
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
            scroll: 0,
            stick_to_bottom: true,
            hits: Vec::new(),
            transcript_area: Rect::default(),
            model: String::new(),
            usage: Usage::default(),
            history: Vec::new(),
            history_index: None,
        }
    }

    /// Set the model label shown in the status bar.
    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model = model.into();
        self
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
                    self.toggle_all_tools();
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
                    MouseEventKind::Down(MouseButton::Left) => {
                        self.handle_click(mouse.column, mouse.row)
                    }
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
            Input {
                key: Key::Up,
                ctrl: false,
                alt: false,
                shift: false,
            } if self.input.is_empty() || self.history_index.is_some() => {
                self.history_prev();
                None
            }
            Input {
                key: Key::Down,
                ctrl: false,
                alt: false,
                shift: false,
            } if self.history_index.is_some() => {
                self.history_next();
                None
            }
            input => {
                self.history_index = None;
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
        self.history.push(text.clone());
        self.history_index = None;
        self.busy = true;
        self.stick_to_bottom = true;
        Some(text)
    }

    /// Recall the previous submitted message.
    fn history_prev(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let index = match self.history_index {
            Some(index) => index.saturating_sub(1),
            None => self.history.len() - 1,
        };
        self.history_index = Some(index);
        let text = self.history[index].clone();
        self.set_input(&text);
    }

    /// Move forward through history, clearing past the end.
    fn history_next(&mut self) {
        let Some(index) = self.history_index else {
            return;
        };
        if index + 1 >= self.history.len() {
            self.history_index = None;
            self.set_input("");
        } else {
            let next = index + 1;
            self.history_index = Some(next);
            let text = self.history[next].clone();
            self.set_input(&text);
        }
    }

    fn set_input(&mut self, text: &str) {
        self.input.select_all();
        self.input.cut();
        if !text.is_empty() {
            self.input.insert_str(text);
        }
    }

    fn add_usage(&mut self, usage: &Usage) {
        self.usage.input += usage.input;
        self.usage.output += usage.output;
        self.usage.total_tokens += usage.total_tokens;
        self.usage.cost.total += usage.cost.total;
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
                expanded: false,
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
            AgentEvent::Usage(usage) => self.add_usage(&usage),
            AgentEvent::MessageEnd(_) => {}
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

    /// Expand all tool output if any is collapsed, otherwise collapse all.
    fn toggle_all_tools(&mut self) {
        let expand = self.transcript.iter().any(|entry| {
            matches!(
                entry,
                Entry::Tool {
                    expanded: false,
                    ..
                }
            )
        });
        for entry in &mut self.transcript {
            if let Entry::Tool { expanded, .. } = entry {
                *expanded = expand;
            }
        }
    }

    /// Toggle the tool entry under the pointer, if any.
    fn handle_click(&mut self, column: u16, row: u16) {
        let area = self.transcript_area;
        if !area.contains(Position::new(column, row)) {
            return;
        }
        let content_y = self.scroll as usize + (row - area.y) as usize;
        let index = self
            .hits
            .iter()
            .find(|(range, _)| range.contains(&content_y))
            .map(|(_, index)| *index);
        if let Some(index) = index
            && let Some(Entry::Tool { expanded, .. }) = self.transcript.get_mut(index)
        {
            *expanded = !*expanded;
        }
    }

    /// Build the wrapped transcript lines, per-entry row ranges, and the total
    /// height. The renderer draws a slice of these lines, so the count is exact.
    fn transcript_layout(&self, width: u16) -> TranscriptLayout {
        let width = width.max(1) as usize;
        let mut lines: Vec<Line<'static>> = Vec::new();
        let mut hits = Vec::new();
        let mut y = 0usize;
        for (index, entry) in self.transcript.iter().enumerate() {
            if index > 0 {
                lines.push(Line::default());
                y += 1;
            }
            let entry_lines = crate::wrap::wrap_lines(&entry.lines(), width);
            let height = entry_lines.len().max(1);
            hits.push((y..y + height, index));
            y += height;
            lines.extend(entry_lines);
        }
        (lines, hits, y)
    }

    /// Render the app into the frame.
    pub fn draw(&mut self, frame: &mut Frame) {
        let input_height = cmp::max(3, self.input.lines().len()) as u16 + 2;
        let [status_area, transcript_area, input_area] = frame.area().layout(&Layout::vertical([
            Length(1),
            Fill(1),
            Length(input_height),
        ]));

        let status = status_line(self.busy, &self.model, &self.usage);
        frame.render_widget(Paragraph::new(status), status_area);

        let viewport = transcript_area.height as usize;
        let (mut lines, mut hits, mut total) = self.transcript_layout(transcript_area.width);
        let mut text_area = transcript_area;
        let mut scroll_area = None;
        // Reserve the right column for a scrollbar when the transcript overflows.
        if total > viewport {
            let [text_rect, scrollbar_rect] =
                transcript_area.layout(&Layout::horizontal([Fill(1), Length(1)]));
            text_area = text_rect;
            scroll_area = Some(scrollbar_rect);
            (lines, hits, total) = self.transcript_layout(text_area.width);
        }

        let max_scroll = total.saturating_sub(viewport) as u16;
        if self.stick_to_bottom {
            self.scroll = max_scroll;
        }
        self.scroll = self.scroll.min(max_scroll);
        self.hits = hits;
        self.transcript_area = text_area;

        // Render exactly the visible window; do not rely on Paragraph scrolling.
        let start = (self.scroll as usize).min(lines.len());
        let end = (start + viewport).min(lines.len());
        let visible = lines[start..end].to_vec();
        frame.render_widget(Paragraph::new(Text::from(visible)), text_area);

        if let Some(area) = scroll_area {
            // `content_length` is the number of scroll positions, so the thumb
            // reaches the bottom at the maximum offset (not the line count).
            let mut state = ScrollbarState::new(max_scroll as usize + 1)
                .position(self.scroll as usize)
                .viewport_content_length(viewport);
            frame.render_stateful_widget(
                Scrollbar::new(ScrollbarOrientation::VerticalRight),
                area,
                &mut state,
            );
        }

        self.input.set_block(input_block(self.busy));
        self.input.render(input_area, frame.buffer_mut());
    }
}

fn status_line(busy: bool, model: &str, usage: &Usage) -> Line<'static> {
    let mut spans = vec![
        Span::styled(
            " Lupo ",
            Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
    ];
    if !model.is_empty() {
        spans.push(Span::styled(
            model.to_string(),
            Style::new().fg(Color::DarkGray),
        ));
        spans.push(Span::raw("  "));
    }
    spans.push(if busy {
        Span::styled("working…", Style::new().fg(Color::Yellow))
    } else {
        Span::styled("idle", Style::new().fg(Color::DarkGray))
    });
    if usage.total_tokens > 0 {
        spans.push(Span::raw("  "));
        spans.push(Span::styled(
            format!("↑{} ↓{}", usage.input, usage.output),
            Style::new().fg(Color::DarkGray),
        ));
    }
    Line::from(spans)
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
    fn history_recalls_previous_messages() {
        let mut app = App::new();
        type_text(&mut app, "first");
        app.handle_input(key(Key::Enter));
        type_text(&mut app, "second");
        app.handle_input(key(Key::Enter));

        app.handle_input(key(Key::Up));
        assert_eq!(app.input.lines().join("\n"), "second");
        app.handle_input(key(Key::Up));
        assert_eq!(app.input.lines().join("\n"), "first");
        app.handle_input(key(Key::Down));
        assert_eq!(app.input.lines().join("\n"), "second");
        app.handle_input(key(Key::Down));
        assert!(app.input.is_empty());
    }

    #[test]
    fn accumulates_usage() {
        let mut app = App::new();
        app.apply(AgentEvent::Usage(Usage {
            input: 10,
            output: 5,
            total_tokens: 15,
            ..Usage::default()
        }));
        assert_eq!(app.usage.input, 10);
        assert_eq!(app.usage.total_tokens, 15);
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
    fn ctrl_o_toggles_all_tool_output() {
        let mut app = App::new();
        app.apply(AgentEvent::ToolCallStarted {
            id: "c1".into(),
            name: "read".into(),
            arguments: serde_json::json!({}),
        });
        assert!(matches!(
            app.transcript()[0],
            Entry::Tool {
                expanded: false,
                ..
            }
        ));

        app.handle_event(Event::Key(ratatui::crossterm::event::KeyEvent::new(
            KeyCode::Char('o'),
            KeyModifiers::CONTROL,
        )));
        assert!(matches!(
            app.transcript()[0],
            Entry::Tool { expanded: true, .. }
        ));
    }
}
