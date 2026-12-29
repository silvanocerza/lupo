//! The TUI application state and rendering.

use std::ops::Range;
use std::time::Instant;

use lupo_agent::{AgentEvent, Approval, ApprovalRequest};
use lupo_core::{ContentBlock, Message, Usage};
use ratatui::Frame;
use ratatui::crossterm::event::{
    Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
};
use ratatui::layout::Constraint::{Fill, Length};
use ratatui::layout::{Alignment, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::symbols;
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{
    Block, Borders, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState, Widget, Wrap,
};
use ratatui_textarea::{Input, Key, TextArea};
use tokio::sync::oneshot;

use crate::entry::Entry;
use crate::selection::{self, Selection};
use crate::wrap;
use crate::{CommandInfo, CommandKind, Context, Input as UiInput, LocalAction};

/// Rows scrolled per mouse wheel notch.
const SCROLL_STEP: u16 = 3;
/// Rows scrolled per PageUp/PageDown.
const SCROLL_PAGE: u16 = 10;
/// Most command completions shown at once.
const MAX_COMPLETIONS: usize = 8;

/// The interactive application.
pub struct App {
    exit: bool,
    busy: bool,
    /// Ambient session facts shown in the status bar.
    context: Context,
    transcript: Vec<Entry>,
    input: TextArea<'static>,
    scroll: u16,
    stick_to_bottom: bool,
    /// Transcript row ranges per entry, for click hit-testing.
    hits: Vec<(Range<usize>, usize)>,
    /// The transcript viewport from the last draw.
    transcript_area: Rect,
    /// Per-entry wrapped lines, cached until the entry or width changes.
    rendered: Vec<Vec<Line<'static>>>,
    /// The width `rendered` was produced for.
    rendered_width: u16,
    /// Whether `flat`/`hits` must be rebuilt before the next draw.
    layout_dirty: bool,
    /// The wrapped transcript lines, concatenated across entries.
    flat: Vec<Line<'static>>,
    usage: Usage,
    /// The prompt tokens of the most recent request: how full the window is.
    context_tokens: u64,
    /// When the running turn started, for the elapsed-time display.
    turn_started: Option<Instant>,
    history: Vec<String>,
    history_index: Option<usize>,
    /// A permission request awaiting the user's answer.
    pending: Option<Pending>,
    /// Entries the transcript had when the view last sat at the bottom; the
    /// difference is how many *messages* arrived while scrolled away.
    seen_entries: usize,
    /// The maximum scroll of the last draw, so "am I at the bottom" is known
    /// outside the renderer.
    max_scroll: u16,
    /// The jump button's row from the last draw, for click hit-testing.
    button_area: Rect,
    /// The transcript selection, if the user is dragging one.
    selection: Option<Selection>,
    /// Whether the left button is down, so a drag extends the selection.
    dragging: bool,
    /// A clipboard escape sequence to write after the next draw.
    clipboard: Option<String>,
    /// Whether an interrupt is in flight, so Escape is not sent repeatedly.
    interrupting: bool,
    /// Slash commands available in this session.
    commands: Vec<CommandInfo>,
    /// The highlighted completion, if the user moved the selection.
    completion_index: Option<usize>,
}

/// A permission request and the channel to answer it.
struct Pending {
    request: ApprovalRequest,
    respond: oneshot::Sender<Approval>,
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
        // ratatui-textarea underlines the whole cursor line by default, which
        // makes ordinary text hard to read while typing. The cursor itself is
        // already shown (reversed), so drop the line style entirely.
        input.set_cursor_line_style(Style::default());
        input.set_block(input_block());
        Self {
            exit: false,
            busy: false,
            context: Context::default(),
            transcript: Vec::new(),
            input,
            scroll: 0,
            stick_to_bottom: true,
            hits: Vec::new(),
            transcript_area: Rect::default(),
            rendered: Vec::new(),
            rendered_width: 0,
            layout_dirty: true,
            flat: Vec::new(),
            usage: Usage::default(),
            context_tokens: 0,
            turn_started: None,
            history: Vec::new(),
            history_index: None,
            pending: None,
            seen_entries: 0,
            max_scroll: 0,
            button_area: Rect::default(),
            selection: None,
            dragging: false,
            clipboard: None,
            interrupting: false,
            commands: local_commands(),
            completion_index: None,
        }
    }

    /// Replace the transcript with a prior conversation (for example when a
    /// session is resumed). System messages are not shown.
    pub fn load_history(&mut self, messages: &[Message]) {
        self.transcript.clear();
        for message in messages {
            match message {
                Message::User(user) => {
                    let text = text_of(&user.content);
                    if !text.is_empty() {
                        self.transcript.push(Entry::User(text));
                    }
                }
                Message::Assistant(assistant) => {
                    for block in &assistant.content {
                        match block {
                            ContentBlock::Thinking(thinking) => {
                                self.transcript
                                    .push(Entry::Thinking(thinking.thinking.clone()));
                            }
                            ContentBlock::Text(text) if !text.text.is_empty() => {
                                self.transcript.push(Entry::Assistant(text.text.clone()));
                            }
                            ContentBlock::ToolCall(call) => self.transcript.push(Entry::Tool {
                                id: call.id.clone(),
                                name: call.name.clone(),
                                arguments: call.arguments.to_string(),
                                result: None,
                                is_error: false,
                                expanded: false,
                            }),
                            _ => {}
                        }
                    }
                }
                Message::ToolResult(result) => {
                    let text = text_of(&result.content);
                    match self.transcript.iter_mut().rev().find(
                        |entry| matches!(entry, Entry::Tool { id, .. } if id == &result.tool_call_id),
                    ) {
                        Some(Entry::Tool {
                            result: slot,
                            is_error,
                            ..
                        }) => {
                            *slot = Some(text);
                            *is_error = result.is_error;
                        }
                        _ => self.transcript.push(Entry::Notice(text)),
                    }
                }
                Message::System(_) => {}
            }
        }
        self.stick_to_bottom = true;
        self.mark_all_dirty();
    }

    /// Set the ambient context shown in the status bar.
    pub fn with_context(mut self, context: Context) -> Self {
        // A resumed session carries its recorded totals and context size, so the
        // bar opens where the last run left off rather than at zero.
        self.usage = context.usage.unwrap_or_default();
        self.context_tokens = context.context_tokens;
        self.context = context;
        self
    }

    /// Add plugin-provided slash commands (the UI ones are always present).
    pub fn with_commands(mut self, commands: Vec<CommandInfo>) -> Self {
        self.commands.extend(commands);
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

    /// Queue a permission request for the user to answer.
    pub fn set_pending(&mut self, request: ApprovalRequest, respond: oneshot::Sender<Approval>) {
        self.pending = Some(Pending { request, respond });
    }

    fn resolve_pending(&mut self, approval: Approval) {
        if let Some(pending) = self.pending.take() {
            let _ = pending.respond.send(approval);
        }
        self.stick_to_bottom = true;
    }

    /// Handle a terminal event. Returns submitted text on Enter.
    pub fn handle_event(&mut self, event: Event) -> Option<UiInput> {
        // A pending permission request swallows the next key(s).
        if self.pending.is_some() {
            if let Event::Key(key) = event
                && key.kind == KeyEventKind::Press
            {
                match key.code {
                    KeyCode::Char('y' | 'Y') | KeyCode::Enter => {
                        self.resolve_pending(Approval::Allow)
                    }
                    KeyCode::Char('n' | 'N') | KeyCode::Esc => self.resolve_pending(Approval::Deny),
                    _ => {}
                }
            }
            return None;
        }

        match event {
            Event::Key(key) if key.kind == KeyEventKind::Press => {
                if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('o') {
                    self.toggle_all_tools();
                    return None;
                }
                // Both spellings copy: Ctrl+Shift+C works in terminals that do
                // not intercept it, Ctrl+C in the rest.
                if key.modifiers.contains(KeyModifiers::CONTROL)
                    && matches!(key.code, KeyCode::Char('c' | 'C'))
                {
                    self.copy_selection();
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
                    // Ctrl+End is what Pi and Claude document; plain End is the
                    // shorter habit, so both jump to the newest output.
                    KeyCode::End => {
                        self.scroll_to_bottom();
                        None
                    }
                    _ => self.handle_input(Event::Key(key).into()),
                }
            }
            Event::Mouse(mouse) => {
                match mouse.kind {
                    MouseEventKind::ScrollUp => {
                        self.scroll_up(SCROLL_STEP);
                        None
                    }
                    MouseEventKind::ScrollDown => {
                        self.scroll_down(SCROLL_STEP);
                        None
                    }
                    MouseEventKind::Down(MouseButton::Left) => {
                        self.dragging = true;
                        self.selection = None;
                        self.drag_to(mouse.column, mouse.row);
                        None
                    }
                    MouseEventKind::Drag(MouseButton::Left) => {
                        self.drag_to(mouse.column, mouse.row);
                        None
                    }
                    MouseEventKind::Up(MouseButton::Left) => {
                        self.dragging = false;
                        // A press with no movement is a click.
                        let click = self.selection.is_none_or(|selection| selection.is_empty());
                        if click {
                            self.selection = None;
                            // The jump button first: it sits above the
                            // transcript, so it cannot collide with a row.
                            if self.shows_jump_button()
                                && self
                                    .button_area
                                    .contains(Position::new(mouse.column, mouse.row))
                            {
                                self.scroll_to_bottom();
                            } else {
                                self.handle_click(mouse.column, mouse.row);
                            }
                        }
                        None
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Handle a key input. Returns the submitted text, if the user pressed Enter.
    pub fn handle_input(&mut self, input: Input) -> Option<UiInput> {
        match input {
            // While the agent is running, Escape interrupts the turn instead of
            // quitting; quitting mid-turn would discard it.
            Input { key: Key::Esc, .. } => {
                if self.busy && !self.interrupting {
                    self.interrupting = true;
                    return Some(UiInput::Interrupt);
                }
                if self.busy {
                    return None;
                }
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
                key: Key::Tab,
                ctrl: false,
                alt: false,
                shift: false,
            } if !self.completions().is_empty() => {
                self.complete_selected();
                None
            }
            Input {
                key: Key::Up,
                ctrl: false,
                alt: false,
                shift: false,
            } if !self.completions().is_empty() => {
                self.move_completion(-1);
                None
            }
            Input {
                key: Key::Down,
                ctrl: false,
                alt: false,
                shift: false,
            } if !self.completions().is_empty() => {
                self.move_completion(1);
                None
            }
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
                self.completion_index = None;
                self.input.input(input);
                None
            }
        }
    }

    fn submit(&mut self) -> Option<UiInput> {
        if self.input.is_empty() {
            return None;
        }
        self.input.select_all();
        self.input.cut();
        let text = self.input.yank_text();
        if text.trim().is_empty() {
            return None;
        }
        self.history_index = None;
        self.completion_index = None;

        // A registered slash command either runs locally or expands to a prompt.
        if let Some((name, arguments)) = slash(&text)
            && let Some(command) = self
                .commands
                .iter()
                .find(|command| command.name == name)
                .cloned()
        {
            match &command.kind {
                CommandKind::Local(action) => return self.run_local(*action),
                CommandKind::Prompt { body } => {
                    let expanded = lupo_core::substitute(body, arguments, &command.arguments);
                    self.push_user(&text);
                    return Some(UiInput::Message(expanded));
                }
            }
        }

        self.push_user(&text);
        Some(UiInput::Message(text))
    }

    /// Record a submitted user message and mark the UI busy.
    fn push_user(&mut self, text: &str) {
        self.transcript.push(Entry::User(text.to_string()));
        self.history.push(text.to_string());
        self.busy = true;
        self.stick_to_bottom = true;
        self.layout_dirty = true;
    }

    /// Run a UI-handled command. Returns `None`: nothing is sent to the model.
    fn run_local(&mut self, action: LocalAction) -> Option<UiInput> {
        match action {
            LocalAction::Quit => self.exit = true,
            LocalAction::Compact => return Some(UiInput::Compact),
            LocalAction::Interrupt => {
                if self.busy && !self.interrupting {
                    self.interrupting = true;
                    return Some(UiInput::Interrupt);
                }
            }
        }
        self.stick_to_bottom = true;
        self.layout_dirty = true;
        None
    }

    /// The current input text.
    fn input_text(&self) -> String {
        self.input.lines().join("\n")
    }

    /// Indices into `commands` matching the partially typed slash command.
    fn completions(&self) -> Vec<usize> {
        let text = self.input_text();
        let Some(rest) = text.trim_start().strip_prefix('/') else {
            return Vec::new();
        };
        if rest.contains(char::is_whitespace) {
            return Vec::new();
        }
        let prefix = rest.to_lowercase();
        self.commands
            .iter()
            .enumerate()
            .filter(|(_, command)| command.name.to_lowercase().starts_with(&prefix))
            .map(|(index, _)| index)
            .collect()
    }

    /// The selected command index, defaulting to the first match.
    fn selected_command(&self) -> Option<usize> {
        let matches = self.completions();
        if matches.is_empty() {
            return None;
        }
        let selected = self.completion_index.unwrap_or(0).min(matches.len() - 1);
        matches.get(selected).copied()
    }

    /// Move the highlighted completion by `delta`, wrapping around.
    fn move_completion(&mut self, delta: isize) {
        let len = self.completions().len();
        if len == 0 {
            return;
        }
        let current = self.completion_index.unwrap_or(0) as isize;
        self.completion_index = Some((current + delta).rem_euclid(len as isize) as usize);
    }

    /// Replace the input with the selected command.
    fn complete_selected(&mut self) {
        if let Some(index) = self.selected_command() {
            let name = self.commands[index].name.clone();
            self.set_input(&format!("/{name} "));
        }
        self.completion_index = None;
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
        self.usage.cache_read += usage.cache_read;
        self.usage.cache_write += usage.cache_write;
        self.usage.total_tokens += usage.total_tokens;
        self.usage.cost.total += usage.cost.total;
        // Reasoning is a subset of output; accumulate the optionals so the
        // displayed totals match what the provider reported.
        match (&mut self.usage.reasoning, usage.reasoning) {
            (Some(total), Some(add)) => *total += add,
            (slot @ None, Some(add)) => *slot = Some(add),
            _ => {}
        }
        self.context_tokens = usage.input;
    }

    /// Fold an agent event into the transcript.
    pub fn apply(&mut self, event: AgentEvent) {
        match event {
            AgentEvent::TurnStart => {
                self.busy = true;
                self.turn_started = Some(Instant::now());
            }
            AgentEvent::TextDelta(delta) => self.append_assistant(&delta),
            AgentEvent::ThinkingDelta(delta) => self.append_thinking(&delta),
            AgentEvent::ToolCallStarted {
                id,
                name,
                arguments,
                ..
            } => {
                self.transcript.push(Entry::Tool {
                    id,
                    name,
                    arguments: arguments.to_string(),
                    result: None,
                    is_error: false,
                    expanded: false,
                });
                self.layout_dirty = true;
            }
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
                let index = self.transcript.iter().rposition(
                    |entry| matches!(entry, Entry::Tool { id: entry_id, .. } if entry_id == &id),
                );
                if let Some(index) = index {
                    if let Entry::Tool {
                        result,
                        is_error: flag,
                        ..
                    } = &mut self.transcript[index]
                    {
                        *result = Some(text);
                        *flag = is_error;
                    }
                    self.mark_entry_dirty(index);
                }
            }
            AgentEvent::Usage(usage) => self.add_usage(&usage),
            AgentEvent::MessageEnd(_) => {}
            AgentEvent::Error(message) => {
                self.transcript
                    .push(Entry::Notice(format!("error: {message}")));
                self.busy = false;
                self.interrupting = false;
                self.turn_started = None;
                self.layout_dirty = true;
            }
            AgentEvent::Aborted => {
                self.transcript.push(Entry::Notice("aborted".into()));
                self.busy = false;
                self.interrupting = false;
                self.turn_started = None;
                self.layout_dirty = true;
            }
            AgentEvent::Done => {
                self.busy = false;
                self.interrupting = false;
                self.turn_started = None;
            }
            AgentEvent::History(messages) => {
                self.load_history(&messages);
                self.transcript
                    .push(Entry::Notice("history compacted".into()));
                self.layout_dirty = true;
            }
        }
    }

    /// Whether the view is showing the newest row.
    pub fn at_bottom(&self) -> bool {
        self.stick_to_bottom || self.scroll >= self.max_scroll
    }

    /// Messages added since the view last sat at the bottom.
    pub fn new_messages(&self) -> usize {
        self.transcript.len().saturating_sub(self.seen_entries)
    }

    /// Whether the jump button is shown: the view is away from the bottom.
    ///
    /// Unlike the old hint, this does not require something to have arrived — the
    /// button is also the way back down from a plain scroll, which is why it reads
    /// "Jump to bottom" when nothing is waiting.
    pub fn shows_jump_button(&self) -> bool {
        !self.at_bottom()
    }

    /// Scroll to the bottom and follow new output again.
    pub fn scroll_to_bottom(&mut self) {
        self.stick_to_bottom = true;
        self.scroll = self.max_scroll;
        self.seen_entries = self.transcript.len();
    }

    fn append_assistant(&mut self, delta: &str) {
        match self.transcript.last_mut() {
            Some(Entry::Assistant(text)) => text.push_str(delta),
            _ => self.transcript.push(Entry::Assistant(delta.to_string())),
        }
        self.mark_entry_dirty(self.transcript.len() - 1);
    }

    fn append_thinking(&mut self, delta: &str) {
        match self.transcript.last_mut() {
            Some(Entry::Thinking(text)) => text.push_str(delta),
            _ => self.transcript.push(Entry::Thinking(delta.to_string())),
        }
        self.mark_entry_dirty(self.transcript.len() - 1);
    }

    /// Settle the view against the content: pin to the newest output while
    /// following, and re-engage follow once the user scrolls back to the bottom.
    ///
    /// This is what makes the transcript scrollable during a run. Follow used to
    /// be re-engaged on every agent event, so each streamed delta pulled the view
    /// back down and scrolling up mid-run was impossible.
    fn reconcile_follow(&mut self, max_scroll: u16) {
        if self.stick_to_bottom {
            self.scroll = max_scroll;
            self.seen_entries = self.transcript.len();
        } else if self.scroll >= max_scroll {
            self.stick_to_bottom = true;
            self.seen_entries = self.transcript.len();
        }
    }

    fn scroll_up(&mut self, amount: u16) {
        // Leaving the bottom: everything currently in the transcript has been
        // seen, so anything appended from here on is new. Recording it at the
        // moment of scrolling away keeps this correct whichever path added the
        // entries.
        if self.stick_to_bottom {
            self.seen_entries = self.transcript.len();
        }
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
        self.mark_all_dirty();
    }

    /// Map a screen cell to a transcript cell, when it is over the transcript.
    ///
    /// Returns `(row, col)` in absolute transcript coordinates, clamped to the
    /// content so a drag past an edge still selects to that edge.
    fn cell_at(&self, column: u16, row: u16) -> Option<(usize, usize)> {
        let area = self.transcript_area;
        if area.width == 0 || area.height == 0 {
            return None;
        }
        let total = self.flat.len();
        if total == 0 {
            return None;
        }
        // Track the pointer beyond either edge instead of ignoring it.
        let line = area.y..area.y.saturating_add(area.height);
        let offset = if row < area.y {
            0
        } else if row >= line.end {
            area.height as usize - 1
        } else {
            (row - area.y) as usize
        };
        let row = (self.scroll as usize + offset).min(total - 1);
        let col = if column < area.x {
            0
        } else {
            (column - area.x) as usize
        };
        Some((row, col))
    }

    /// Start or extend a selection at a screen cell.
    fn drag_to(&mut self, column: u16, row: u16) {
        let Some((row, col)) = self.cell_at(column, row) else {
            return;
        };
        match &mut self.selection {
            Some(selection) => selection.extend(row, col),
            None => self.selection = Some(Selection::new(row, col)),
        }
    }

    /// Copy the selected transcript text to the clipboard.
    ///
    /// The sequence is queued rather than written here: the event loop owns the
    /// terminal, and writing mid-draw would fight the renderer.
    fn copy_selection(&mut self) -> bool {
        let Some(selection) = self.selection else {
            return false;
        };
        let text = selection::text(&self.flat, &selection);
        if text.is_empty() {
            return false;
        }
        self.clipboard = Some(selection::osc52(&text));
        true
    }

    /// Take the queued clipboard sequence, if any.
    pub(crate) fn take_clipboard(&mut self) -> Option<String> {
        self.clipboard.take()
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
            self.mark_entry_dirty(index);
        }
    }

    /// Build the wrapped transcript lines, per-entry row ranges, and the total
    /// height. The renderer draws a slice of these lines, so the count is exact.
    /// Rebuild the cached layout if the width changed or an entry is dirty.
    fn ensure_layout(&mut self, width: u16) {
        let width = width.max(1);
        if width != self.rendered_width {
            for lines in &mut self.rendered {
                lines.clear();
            }
            self.rendered_width = width;
            self.layout_dirty = true;
        }
        if !self.layout_dirty {
            return;
        }

        self.rendered.resize(self.transcript.len(), Vec::new());
        let mut flat = std::mem::take(&mut self.flat);
        flat.clear();
        let mut hits = Vec::with_capacity(self.transcript.len());
        let mut y = 0usize;
        for (index, entry) in self.transcript.iter().enumerate() {
            if index > 0 {
                flat.push(Line::default());
                y += 1;
            }
            if self.rendered[index].is_empty() {
                self.rendered[index] = crate::wrap::wrap_lines(&entry.lines(), width as usize);
            }
            let height = self.rendered[index].len().max(1);
            hits.push((y..y + height, index));
            y += height;
            flat.extend(self.rendered[index].iter().cloned());
        }
        self.flat = flat;
        self.hits = hits;
        self.layout_dirty = false;
    }

    /// Mark one entry's cached lines stale.
    fn mark_entry_dirty(&mut self, index: usize) {
        if let Some(lines) = self.rendered.get_mut(index) {
            lines.clear();
        }
        self.layout_dirty = true;
    }

    /// Mark every entry's cached lines stale.
    fn mark_all_dirty(&mut self) {
        for lines in &mut self.rendered {
            lines.clear();
        }
        self.layout_dirty = true;
    }

    /// Render the app into the frame.
    pub fn draw(&mut self, frame: &mut Frame) {
        let area = frame.area();
        let prompt_height: u16 = if self.pending.is_some() { 5 } else { 0 };
        let completions = self.completions();
        let completion_rows = completions.len().min(MAX_COMPLETIONS) as u16;
        let completion_height = if completion_rows > 0 {
            completion_rows + 2
        } else {
            0
        };
        // The box grows with its text, so its height depends on the width it will
        // get. With no left or right border the inner width is the frame's.
        let input_height = input_height(self.input.lines(), area.width);
        // The jump button sits directly above the input, as Claude's does. It is
        // always laid out so its position is stable; it only draws when there is
        // somewhere to jump to.
        let button_height: u16 = if self.shows_jump_button() { 1 } else { 0 };
        let [
            transcript_area,
            completion_area,
            prompt_area,
            button_area,
            input_area,
            status_area,
        ] = area.layout(&Layout::vertical([
            Fill(1),
            Length(completion_height),
            Length(prompt_height),
            Length(button_height),
            Length(input_height),
            Length(STATUS_ROWS),
        ]));
        self.button_area = button_area;

        let elapsed = self.turn_started.map(|start| start.elapsed());
        let status = crate::status::lines(
            self.busy,
            &self.context,
            &self.usage,
            self.context_tokens,
            elapsed,
            status_area.width,
        );

        if let Some(pending) = &self.pending {
            render_prompt(frame, prompt_area, pending);
        }

        self.ensure_layout(transcript_area.width);
        let total = self.flat.len();
        let viewport = transcript_area.height as usize;
        let max_scroll = total.saturating_sub(viewport) as u16;
        self.reconcile_follow(max_scroll);
        self.scroll = self.scroll.min(max_scroll);
        self.max_scroll = max_scroll;
        self.transcript_area = transcript_area;

        // Render exactly the visible window from the cached lines, highlighting
        // the selected cells.
        let start = (self.scroll as usize).min(total);
        let end = (start + viewport).min(total);
        let visible: Vec<Line<'static>> = match &self.selection {
            Some(selection) if !selection.is_empty() => self.flat[start..end]
                .iter()
                .enumerate()
                .map(|(offset, line)| {
                    selection::highlight(line, start + offset, selection, SELECTION_STYLE)
                })
                .collect(),
            _ => self.flat[start..end].to_vec(),
        };
        frame.render_widget(Paragraph::new(Text::from(visible)), transcript_area);

        // The jump button, centered above the input.
        if self.shows_jump_button() {
            let label = jump_label(self.new_messages());
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    format!(" {label} "),
                    Style::new()
                        .fg(Color::Black)
                        .bg(Color::Yellow)
                        .add_modifier(Modifier::BOLD),
                )))
                .alignment(Alignment::Center),
                button_area,
            );
        }

        // Draw the scrollbar over the right edge when the transcript overflows.
        if total > viewport {
            let mut state = ScrollbarState::new(max_scroll as usize + 1)
                .position(self.scroll as usize)
                .viewport_content_length(viewport);
            frame.render_stateful_widget(
                Scrollbar::new(ScrollbarOrientation::VerticalRight),
                transcript_area,
                &mut state,
            );
        }

        if completion_height > 0 {
            render_completions(
                frame,
                completion_area,
                &self.commands,
                &completions,
                self.completion_index,
            );
        }

        self.input.set_block(input_block());
        self.input.render(input_area, frame.buffer_mut());

        // The status bar is last on screen, so it is drawn last here.
        frame.render_widget(Paragraph::new(Text::from(status.to_vec())), status_area);
    }
}

/// The commands the UI handles itself; always available.
fn local_commands() -> Vec<CommandInfo> {
    fn local(name: &str, description: &str, action: LocalAction) -> CommandInfo {
        CommandInfo {
            name: name.into(),
            description: description.into(),
            argument_hint: None,
            arguments: Vec::new(),
            kind: CommandKind::Local(action),
        }
    }
    vec![
        local("quit", "Exit Lupo", LocalAction::Quit),
        local("compact", "Compact the conversation", LocalAction::Compact),
        local(
            "stop",
            "Stop the turn that is running",
            LocalAction::Interrupt,
        ),
    ]
}

/// Split `/name args` into the command name and its arguments.
fn slash(text: &str) -> Option<(&str, &str)> {
    let rest = text.trim().strip_prefix('/')?;
    Some(match rest.split_once(char::is_whitespace) {
        Some((name, arguments)) => (name, arguments.trim()),
        None => (rest, ""),
    })
}

/// Concatenate the text blocks of a message.
fn text_of(blocks: &[ContentBlock]) -> String {
    blocks
        .iter()
        .filter_map(ContentBlock::as_text)
        .collect::<Vec<_>>()
        .join("")
}

/// Render the slash-command completion list.
fn render_completions(
    frame: &mut Frame,
    area: Rect,
    commands: &[CommandInfo],
    matches: &[usize],
    selected: Option<usize>,
) {
    let selected = selected.unwrap_or(0);
    let start = completion_window(matches.len(), selected);
    let lines: Vec<Line<'static>> = matches
        .iter()
        .skip(start)
        .take(MAX_COMPLETIONS)
        .enumerate()
        .map(|(offset, &index)| {
            let command = &commands[index];
            let highlight = start + offset == selected;
            let base = if highlight {
                Style::new().fg(Color::Black).bg(Color::Cyan)
            } else {
                Style::new().fg(Color::DarkGray)
            };
            let mut spans = vec![Span::styled(
                format!("/{}", command.name),
                base.add_modifier(Modifier::BOLD),
            )];
            if let Some(hint) = &command.argument_hint {
                spans.push(Span::styled(format!(" {hint}"), base));
            }
            if !command.description.is_empty() {
                spans.push(Span::raw("  "));
                spans.push(Span::styled(command.description.clone(), base));
            }
            Line::from(spans)
        })
        .collect();
    let block = Block::new().borders(Borders::ALL).title("Commands");
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

/// The first match index to show so `selected` stays visible.
fn completion_window(len: usize, selected: usize) -> usize {
    if len <= MAX_COMPLETIONS {
        0
    } else {
        selected
            .saturating_sub(MAX_COMPLETIONS - 1)
            .min(len - MAX_COMPLETIONS)
    }
}

fn render_prompt(frame: &mut Frame, area: Rect, pending: &Pending) {
    let lines = vec![
        Line::from(vec![
            Span::styled("Allow ", Style::new().fg(Color::Yellow)),
            Span::styled(
                pending.request.tool.clone(),
                Style::new().add_modifier(Modifier::BOLD),
            ),
            Span::styled(" ?", Style::new().fg(Color::Yellow)),
        ]),
        Line::from(Span::styled(
            pending.request.arguments.to_string(),
            Style::new().fg(Color::DarkGray),
        )),
        Line::from(Span::styled(
            format!("{}  -  [y] allow   [n] deny", pending.request.reason),
            Style::new().fg(Color::DarkGray),
        )),
    ];
    let block = Block::new()
        .borders(Borders::ALL)
        .border_style(Style::new().yellow())
        .title("Permission required");
    frame.render_widget(
        Paragraph::new(lines).wrap(Wrap { trim: true }).block(block),
        area,
    );
}

/// Rows the status bar occupies.
const STATUS_ROWS: u16 = 2;

/// How selected transcript cells are styled. Patched onto each cell, so the
/// text keeps its own foreground and only the background changes.
const SELECTION_STYLE: Style = Style::new().bg(Color::Indexed(24));

/// Rows the input box's top and bottom borders take.
const BORDER_ROWS: u16 = 2;

/// Most rows the input box may grow to, so it cannot crowd out the transcript.
const MAX_INPUT_ROWS: u16 = 10;

/// The "new output, jump to it" hint shown while scrolled away from the bottom.
/// The jump button's label, as Claude words it.
fn jump_label(new_messages: usize) -> &'static str {
    match new_messages {
        0 => "↓ Jump to bottom (Click)",
        1 => "↓ Jump to new message (Click)",
        _ => "↓ Jump to new messages (Click)",
    }
}

fn input_block() -> Block<'static> {
    Block::new()
        .border_style(Style::new().blue())
        .border_set(symbols::border::PLAIN)
        .borders(Borders::TOP | Borders::BOTTOM)
}

/// The input box's height: its wrapped rows plus the two borders, growing with
/// the text and capped at [`MAX_INPUT_ROWS`].
///
/// It takes the textarea's lines directly rather than a string. Joining them and
/// splitting again would be lossy: `str::lines` drops a trailing empty line, so
/// pressing Shift+Enter on the last row — which appends an empty line — would not
/// grow the box while the cursor moved to the invisible row.
///
/// Each line is wrapped with the same wrapper the transcript uses, because the
/// textarea word-wraps internally and does not expose its wrapped row count: a
/// single long line would otherwise count as one row and overflow the box.
fn input_height(lines: &[String], width: u16) -> u16 {
    let usable = width.max(1) as usize;
    let rows: usize = lines
        .iter()
        .map(|line| wrap::wrap_line(&Line::from(line.clone()), usable).len())
        .map(|rows| rows.max(1))
        .sum::<usize>()
        .max(1);
    (rows as u16).clamp(1, MAX_INPUT_ROWS) + BORDER_ROWS
}

#[cfg(test)]
mod tests {
    use super::*;
    use lupo_core::{AssistantMessage, StopReason, ToolResultMessage, UserMessage};
    use ratatui::crossterm::event::{KeyEvent, MouseEvent};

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

    fn rows(lines: &[&str]) -> Vec<String> {
        lines.iter().map(|line| (*line).to_string()).collect()
    }

    /// Dragging across the transcript selects its text, and copying yields the
    /// selected rows — the whole point of the feature.
    #[test]
    fn dragging_selects_transcript_text_and_copies_it() {
        let mut app = App::new();
        app.transcript.push(Entry::User("first line".into()));
        app.transcript.push(Entry::Assistant("second line".into()));
        // Lay the transcript out as the renderer would.
        app.ensure_layout(40);
        app.transcript_area = Rect::new(0, 0, 40, 10);

        // Press on the first row, drag to the end of the last row. The entries
        // are separated by a blank row, so the transcript is three rows.
        app.handle_event(Event::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 0,
            row: 0,
            modifiers: KeyModifiers::NONE,
        }));
        app.handle_event(Event::Mouse(MouseEvent {
            kind: MouseEventKind::Drag(MouseButton::Left),
            column: 20,
            row: 2,
            modifiers: KeyModifiers::NONE,
        }));

        let selection = app.selection.expect("a selection");
        assert!(!selection.is_empty());
        let text = selection::text(&app.flat, &selection);
        assert!(text.contains("first line"), "{text}");
        assert!(text.contains("second line"), "{text}");

        // Ctrl+C queues the OSC 52 sequence.
        app.handle_event(Event::Key(KeyEvent::new(
            KeyCode::Char('c'),
            KeyModifiers::CONTROL,
        )));
        let sequence = app.take_clipboard().expect("a clipboard sequence");
        assert!(sequence.starts_with("\x1b]52;c;"), "{sequence}");
        assert!(sequence.ends_with('\x07'), "{sequence}");
    }

    /// A press with no drag is still a click on a tool block, not a selection.
    #[test]
    fn a_plain_click_still_toggles_a_tool_block() {
        let mut app = App::new();
        app.transcript.push(Entry::Tool {
            id: "1".into(),
            name: "read".into(),
            arguments: "{}".into(),
            result: Some("ok".into()),
            is_error: false,
            expanded: false,
        });
        app.ensure_layout(40);
        app.transcript_area = Rect::new(0, 0, 40, 10);

        app.handle_event(Event::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 2,
            row: 0,
            modifiers: KeyModifiers::NONE,
        }));
        app.handle_event(Event::Mouse(MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: 2,
            row: 0,
            modifiers: KeyModifiers::NONE,
        }));

        assert!(app.selection.is_none(), "a click is not a selection");
        match &app.transcript[0] {
            Entry::Tool { expanded, .. } => assert!(*expanded),
            other => panic!("expected a tool entry, got {other:?}"),
        }
    }

    /// Copying with nothing selected must not emit a clipboard sequence.
    #[test]
    fn copying_without_a_selection_does_nothing() {
        let mut app = App::new();
        app.transcript.push(Entry::User("hi".into()));
        app.ensure_layout(40);

        assert!(!app.copy_selection());
        assert!(app.take_clipboard().is_none());
    }

    /// The box starts at one row of text and grows with it, borders included.
    #[test]
    fn input_height_grows_with_the_text() {
        // One empty row plus two borders.
        assert_eq!(input_height(&rows(&[""]), 80), 3);
        assert_eq!(input_height(&rows(&["hello"]), 80), 3);
        assert_eq!(input_height(&rows(&["a", "b"]), 80), 4);
        assert_eq!(input_height(&rows(&["a", "b", "c"]), 80), 5);
    }

    /// Shift+Enter on the last row appends an empty line: the box must grow even
    /// though that line has no content. Passing a joined string here would lose
    /// it, because `str::lines` drops a trailing empty line.
    #[test]
    fn input_height_grows_for_a_trailing_empty_line() {
        assert_eq!(input_height(&rows(&["hi", ""]), 80), 4);
        assert_eq!(input_height(&rows(&["hi", "", ""]), 80), 5);
    }

    /// A long single line must count as several wrapped rows, or it would
    /// overflow the box the textarea word-wraps inside.
    #[test]
    fn input_height_counts_wrapped_rows() {
        // 30 characters at width 10 wraps to three rows.
        assert_eq!(input_height(&rows(&[&"x".repeat(30)]), 10), 5);
        // Long words hard-break rather than overflow.
        assert_eq!(input_height(&rows(&[&"y".repeat(25)]), 10), 5);
    }

    #[test]
    fn input_height_is_capped() {
        let many: Vec<String> = std::iter::repeat_n("line".to_string(), 50).collect();
        assert_eq!(input_height(&many, 80), MAX_INPUT_ROWS + BORDER_ROWS);
    }

    /// Shift+Enter must actually grow the box end to end, which is the bug this
    /// guards: the cursor moved to a row the box did not have.
    #[test]
    fn shift_enter_grows_the_input_box() {
        let mut app = App::new();
        type_text(&mut app, "hi");
        let before = input_height(app.input.lines(), 80);

        app.handle_input(Input {
            key: Key::Enter,
            ctrl: false,
            alt: false,
            shift: true,
        });
        let after = input_height(app.input.lines(), 80);

        assert_eq!(before, 3);
        assert_eq!(after, 4, "the box must grow with the new line");
    }

    /// ratatui-textarea underlines the cursor line by default; the input must
    /// not carry that style, or ordinary text is hard to read while typing.
    #[test]
    fn the_cursor_line_is_not_underlined() {
        let app = App::new();
        assert_eq!(app.input.cursor_line_style(), Style::default());
    }

    #[test]
    fn submitting_returns_text_and_records_it() {
        let mut app = App::new();
        type_text(&mut app, "hello");
        let submitted = app.handle_input(key(Key::Enter));
        assert_eq!(submitted.as_ref().and_then(UiInput::as_str), Some("hello"));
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
    fn esc_interrupts_instead_of_quitting_while_busy() {
        let mut app = App::new();
        type_text(&mut app, "hello");
        app.handle_input(key(Key::Enter));
        assert!(app.busy());

        assert_eq!(app.handle_input(key(Key::Esc)), Some(UiInput::Interrupt));
        assert!(!app.is_exit());
    }

    #[test]
    fn esc_only_interrupts_once_per_turn() {
        let mut app = App::new();
        type_text(&mut app, "hello");
        app.handle_input(key(Key::Enter));

        assert_eq!(app.handle_input(key(Key::Esc)), Some(UiInput::Interrupt));
        assert_eq!(app.handle_input(key(Key::Esc)), None);
        assert!(!app.is_exit());
    }

    #[test]
    fn esc_quits_again_once_the_turn_ends() {
        let mut app = App::new();
        type_text(&mut app, "hello");
        app.handle_input(key(Key::Enter));
        app.handle_input(key(Key::Esc));
        app.apply(AgentEvent::Done);

        assert!(!app.busy());
        app.handle_input(key(Key::Esc));
        assert!(app.is_exit());
    }

    #[test]
    fn stop_command_interrupts_a_running_turn() {
        let mut app = App::new();
        type_text(&mut app, "hello");
        app.handle_input(key(Key::Enter));

        type_text(&mut app, "/stop");
        assert_eq!(app.handle_input(key(Key::Enter)), Some(UiInput::Interrupt));
        assert!(!app.is_exit());
    }

    #[test]
    fn text_deltas_accumulate_into_one_entry() {
        let mut app = App::new();
        app.apply(AgentEvent::TextDelta("Hel".into()));
        app.apply(AgentEvent::TextDelta("lo".into()));
        assert_eq!(app.transcript(), &[Entry::Assistant("Hello".into())]);
    }

    /// Lays out a transcript tall enough to scroll, and returns the app.
    /// Lays out at `width` with a `viewport`-row window, settling the state that
    /// `draw` would (`max_scroll`, follow, and the seen baseline).
    fn draw_state(app: &mut App, width: u16, viewport: u16) {
        app.ensure_layout(width);
        let total = app.flat.len();
        let max_scroll = total.saturating_sub(viewport as usize) as u16;
        app.reconcile_follow(max_scroll);
        app.scroll = app.scroll.min(max_scroll);
        app.max_scroll = max_scroll;
    }

    fn scrollable(lines: usize) -> App {
        let mut app = App::new();
        for index in 0..lines {
            app.transcript
                .push(Entry::Assistant(format!("line {index}")));
        }
        app.ensure_layout(40);
        app
    }

    /// Scrolled away, the button appears. With nothing waiting it offers the way
    /// back down; once messages arrive it names them.
    #[test]
    fn the_jump_button_appears_when_scrolled_away() {
        let mut app = scrollable(40);
        // End on a user entry so a delta appends rather than growing the
        // assistant text already there.
        app.transcript.push(Entry::User("a question".into()));
        draw_state(&mut app, 40, 5);
        assert!(
            !app.shows_jump_button(),
            "at the bottom there is nowhere to jump"
        );

        // Scrolling away with nothing waiting: the plain way back down.
        app.scroll_up(5);
        assert!(
            app.shows_jump_button(),
            "scrolling away offers the way back"
        );
        assert_eq!(app.new_messages(), 0);
        assert_eq!(jump_label(0), "↓ Jump to bottom (Click)");

        // A message arrives while away: the label changes.
        app.apply(AgentEvent::TextDelta("one".into()));
        assert_eq!(app.new_messages(), 1);
        assert_eq!(jump_label(1), "↓ Jump to new message (Click)");
    }

    /// Growing the entry already on screen changes the view without adding a
    /// message, so the label stays on "new messages".
    #[test]
    fn growing_an_entry_does_not_invent_a_message() {
        let mut app = scrollable(40);
        // End on a user entry, so the first delta appends an assistant entry
        // rather than growing the one already there.
        app.transcript.push(Entry::User("a question".into()));
        draw_state(&mut app, 40, 5);
        app.scroll_up(5);

        app.apply(AgentEvent::TextDelta("a reply".into()));
        assert_eq!(app.new_messages(), 1, "a new assistant entry");
        app.apply(AgentEvent::TextDelta(" grows".into()));
        assert_eq!(app.new_messages(), 1, "the same entry, grown");
    }

    #[test]
    fn the_button_label_names_the_count() {
        assert_eq!(jump_label(0), "↓ Jump to bottom (Click)");
        assert_eq!(jump_label(1), "↓ Jump to new message (Click)");
        assert_eq!(jump_label(5), "↓ Jump to new messages (Click)");
    }

    #[test]
    fn jumping_to_the_bottom_hides_the_button_and_follows() {
        let mut app = scrollable(40);
        draw_state(&mut app, 40, 5);
        app.scroll_up(10);
        app.apply(AgentEvent::TextDelta("new".into()));
        assert!(app.shows_jump_button());

        app.scroll_to_bottom();

        assert!(!app.shows_jump_button());
        assert!(app.stick_to_bottom, "jumping back resumes follow");
        assert_eq!(app.new_messages(), 0);
    }

    #[test]
    fn following_does_not_accumulate_new_messages() {
        let mut app = scrollable(10);
        draw_state(&mut app, 40, 5);
        for _ in 0..3 {
            app.apply(AgentEvent::TextDelta("x".into()));
            draw_state(&mut app, 40, 5);
        }
        assert_eq!(app.new_messages(), 0, "follow consumes arrivals");
        assert!(!app.shows_jump_button());
    }

    /// Clicking the button jumps to the bottom, like Claude's.
    #[test]
    fn clicking_the_button_jumps_to_the_bottom() {
        let mut app = scrollable(40);
        draw_state(&mut app, 40, 5);
        app.scroll_up(10);
        // Lay the button out as draw would: one row above the input.
        app.button_area = Rect::new(0, 20, 40, 1);
        assert!(app.shows_jump_button());

        app.handle_event(Event::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 20,
            row: 20,
            modifiers: KeyModifiers::NONE,
        }));
        app.handle_event(Event::Mouse(MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: 20,
            row: 20,
            modifiers: KeyModifiers::NONE,
        }));

        assert!(app.stick_to_bottom, "the click jumped to the bottom");
        assert!(!app.shows_jump_button());
    }

    /// Streaming output must not drag the view back down: this is the bug where
    /// scrolling up during a run was impossible, because every delta re-engaged
    /// follow.
    #[test]
    fn streaming_does_not_steal_a_scrolled_view() {
        let mut app = scrollable(40);
        app.scroll_up(5);
        assert!(!app.stick_to_bottom, "scrolling up leaves follow mode");
        let after_scroll = app.scroll;

        app.apply(AgentEvent::TextDelta("more text".into()));
        assert_eq!(app.scroll, after_scroll, "the view must not move");
        assert!(!app.stick_to_bottom);
    }

    /// Follow stays on while the user has not scrolled, so new output is shown.
    #[test]
    fn streaming_follows_until_the_user_scrolls() {
        let mut app = scrollable(40);
        assert!(app.stick_to_bottom);
        app.apply(AgentEvent::TextDelta("more text".into()));
        assert!(app.stick_to_bottom, "follow is still engaged");
    }

    /// Scrolling back to the bottom resumes following, as Pi and Claude do.
    #[test]
    fn scrolling_back_to_the_bottom_resumes_follow() {
        let mut app = scrollable(40);
        // Lay out and draw once, so `scroll` and `max_scroll` are meaningful.
        app.scroll_up(5);
        // One row of viewport, so max_scroll is one less than the content.
        app.transcript_area = Rect::new(0, 0, 40, 1);
        let max = app.flat.len().saturating_sub(1) as u16;
        app.scroll = max;
        app.reconcile_follow(max);

        assert!(app.stick_to_bottom, "back at the bottom means follow again");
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

    /// A resumed session opens with its recorded totals, so the bar does not
    /// reset to zero on every restart.
    #[test]
    fn context_seeds_the_usage_and_context_size() {
        let context = Context {
            usage: Some(Usage {
                input: 7_100_000,
                output: 1_200_000,
                total_tokens: 8_300_000,
                ..Usage::default()
            }),
            context_tokens: 61_000,
            ..Context::default()
        };
        let app = App::new().with_context(context);

        assert_eq!(app.usage.input, 7_100_000);
        assert_eq!(app.usage.output, 1_200_000);
        assert_eq!(app.context_tokens, 61_000);
    }

    /// Without a seed the bar starts empty; the default must not invent figures.
    #[test]
    fn context_without_usage_starts_at_zero() {
        let app = App::new().with_context(Context::default());
        assert_eq!(app.usage, Usage::default());
        assert_eq!(app.context_tokens, 0);
    }

    #[test]
    fn loads_history_into_the_transcript() {
        let mut app = App::new();
        let messages = vec![
            Message::User(UserMessage {
                content: vec![ContentBlock::text("hi")],
                timestamp: 1,
            }),
            Message::Assistant(AssistantMessage {
                content: vec![ContentBlock::tool_call("c1", "read", serde_json::json!({}))],
                provider: "p".into(),
                model: "m".into(),
                stop_reason: StopReason::ToolUse,
                usage: Usage::default(),
                timestamp: 2,
            }),
            Message::ToolResult(ToolResultMessage {
                tool_call_id: "c1".into(),
                tool_name: "read".into(),
                content: vec![ContentBlock::text("out")],
                is_error: false,
                timestamp: 3,
            }),
        ];
        app.load_history(&messages);
        assert_eq!(app.transcript().len(), 2);
        assert!(matches!(app.transcript()[0], Entry::User(_)));
        match &app.transcript()[1] {
            Entry::Tool { result, .. } => assert_eq!(result.as_deref(), Some("out")),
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

    fn command(name: &str, body: &str) -> CommandInfo {
        CommandInfo {
            name: name.into(),
            description: format!("{name} command"),
            argument_hint: None,
            arguments: Vec::new(),
            kind: CommandKind::Prompt { body: body.into() },
        }
    }

    #[test]
    fn expands_a_slash_command_with_arguments() {
        let mut app = App::new().with_commands(vec![command("review", "Review $ARGUMENTS now")]);
        type_text(&mut app, "/review auth code");
        assert_eq!(
            app.handle_input(key(Key::Enter))
                .as_ref()
                .and_then(UiInput::as_str),
            Some("Review auth code now")
        );
        assert!(
            matches!(app.transcript()[0], Entry::User(ref text) if text == "/review auth code")
        );
    }

    #[test]
    fn appends_arguments_when_the_template_has_no_placeholder() {
        let mut app = App::new().with_commands(vec![command("test", "Run the tests.")]);
        type_text(&mut app, "/test --all");
        assert_eq!(
            app.handle_input(key(Key::Enter))
                .as_ref()
                .and_then(UiInput::as_str),
            Some("Run the tests.\n\nARGUMENTS: --all")
        );
    }

    #[test]
    fn leaves_unknown_slash_text_alone() {
        let mut app = App::new().with_commands(vec![command("review", "Review")]);
        type_text(&mut app, "/nope hello");
        assert_eq!(
            app.handle_input(key(Key::Enter))
                .as_ref()
                .and_then(UiInput::as_str),
            Some("/nope hello")
        );
    }

    #[test]
    fn tab_completes_the_command_name() {
        let mut app =
            App::new().with_commands(vec![command("review", "Review"), command("test", "Test")]);
        type_text(&mut app, "/re");
        app.handle_input(key(Key::Tab));
        assert_eq!(app.completions(), Vec::<usize>::new());
        type_text(&mut app, "auth");
        assert_eq!(
            app.handle_input(key(Key::Enter))
                .as_ref()
                .and_then(UiInput::as_str),
            Some("Review\n\nARGUMENTS: auth")
        );
    }

    #[test]
    fn quit_is_handled_locally() {
        let mut app = App::new();
        type_text(&mut app, "/quit");
        assert_eq!(app.handle_input(key(Key::Enter)), None);
        assert!(app.is_exit());
    }

    #[test]
    fn compact_requests_compaction() {
        let mut app = App::new();
        type_text(&mut app, "/compact");
        assert_eq!(app.handle_input(key(Key::Enter)), Some(UiInput::Compact));
    }
}
