//! Terminal UI for Lupo.
//!
//! Temporary seed: the original single-screen chat shell was moved here from the
//! repository-root `src/main.rs` so the workspace builds. It will be reworked into
//! the transcript/editor/dialog UI during Phases 1-3.

use std::cmp;

use color_eyre::eyre::Result;
use color_eyre::eyre::WrapErr;
use ratatui::layout::Constraint;
use ratatui::layout::Constraint::Fill;
use ratatui::layout::Constraint::Length;
use ratatui::layout::HorizontalAlignment;
use ratatui::layout::Layout;
use ratatui::style::Color;
use ratatui::style::Style;
use ratatui::symbols;
use ratatui::text::Text;
use ratatui::widgets::Block;
use ratatui::widgets::Borders;
use ratatui::{
    DefaultTerminal, Frame,
    buffer::Buffer,
    crossterm::event::{self},
    layout::Rect,
    style::Stylize,
    widgets::Widget,
};
use ratatui_textarea::Input;
use ratatui_textarea::Key;
use ratatui_textarea::TextArea;

#[derive(Debug, PartialEq)]
pub enum Role {
    User,
    System,
    Agent,
}

#[derive(Debug)]
pub struct Message {
    sender: Role,
    text: String,
}

#[derive(Debug)]
pub struct App {
    exit: bool,
    messages: Vec<Message>,
    chat_box: TextArea<'static>,
}

impl App {
    pub fn init() -> Self {
        let mut chat_box = TextArea::default();
        chat_box.set_wrap_mode(ratatui_textarea::WrapMode::WordOrGlyph);
        chat_box.set_block(
            Block::new()
                .border_style(Style::new().blue())
                .border_set(symbols::border::LIGHT_DOUBLE_DASHED)
                .borders(Borders::ALL)
                .title("Text"),
        );
        Self {
            exit: false,
            messages: vec![],
            chat_box,
        }
    }

    pub fn run(&mut self, terminal: &mut DefaultTerminal) -> Result<()> {
        while !self.exit {
            terminal.draw(|frame| self.draw(frame))?;
            self.handle_events().wrap_err("handle events failed")?;
        }
        Ok(())
    }

    fn draw(&self, frame: &mut Frame) {
        frame.render_widget(self, frame.area());
    }

    fn handle_events(&mut self) -> Result<()> {
        let event = event::read()?;
        match event.into() {
            input @ Input {
                key: Key::Enter,
                shift: true,
                ..
            } => {
                self.chat_box.input(Input {
                    shift: false,
                    ..input
                });
            }
            Input {
                key: Key::Enter,
                ctrl: false,
                alt: false,
                shift: false,
            } => {
                if !self.chat_box.is_empty() {
                    self.chat_box.select_all();
                    self.chat_box.cut();
                    self.messages.push(Message {
                        sender: Role::User,
                        text: self.chat_box.yank_text(),
                    });
                }
            }
            Input { key: Key::Esc, .. } => self.exit(),
            input => {
                self.chat_box.input(input);
            }
        }
        Ok(())
    }

    fn exit(&mut self) {
        self.exit = true;
    }
}

impl Widget for &App {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let chat_box_height = cmp::max(3, self.chat_box.lines().len()) as u16 + 2;
        let [discussion_area, input_area] =
            area.layout(&Layout::vertical([Fill(10), Length(chat_box_height)]));
        let mut layouts: Vec<Constraint> = self
            .messages
            .iter()
            .map(|m| {
                let lines = m.text.lines().count() as u16;
                Length(lines + 2)
            })
            .collect();
        // We want the messages to be shown at the top, so we add a fill at the end
        layouts.push(Fill(1));
        let layouts = discussion_area.layout_vec(&Layout::vertical(layouts));

        for (i, message) in self.messages.iter().enumerate() {
            message.render(layouts[i], buf);
        }

        self.chat_box.render(input_area, buf);
    }
}

impl Widget for &Message {
    fn render(self, area: Rect, buf: &mut Buffer)
    where
        Self: Sized,
    {
        let text_alignment = match self.sender {
            Role::Agent => HorizontalAlignment::Left,
            Role::User => HorizontalAlignment::Right,
            Role::System => HorizontalAlignment::Center,
        };
        let color = match self.sender {
            Role::Agent => Color::Black,
            Role::User => Color::Gray,
            Role::System => Color::Red,
        };
        Text::raw(&self.text)
            .alignment(text_alignment)
            .fg(color)
            .render(area, buf);
    }
}

/// Initialize the terminal, run the app until exit, then restore the terminal.
pub fn run() -> Result<()> {
    let mut terminal = ratatui::init();
    let _ = terminal.show_cursor();
    let app_result = App::init().run(&mut terminal);
    ratatui::restore();
    app_result
}
