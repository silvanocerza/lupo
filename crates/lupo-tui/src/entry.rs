//! Transcript entries and their rendering.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::text::Text;
use ratatui::widgets::Widget;

/// One item in the conversation transcript.
#[derive(Debug, Clone, PartialEq)]
pub enum Entry {
    /// A message the user submitted.
    User(String),
    /// Assistant text, accumulated from streamed deltas.
    Assistant(String),
    /// Assistant reasoning, accumulated from streamed deltas.
    Thinking(String),
    /// A tool call and, once available, its result.
    Tool {
        id: String,
        name: String,
        arguments: String,
        result: Option<String>,
        is_error: bool,
    },
    /// A harness notice (aborts, errors, status).
    Notice(String),
}

impl Entry {
    /// The number of terminal rows this entry needs, including one blank row.
    pub fn height(&self) -> u16 {
        self.body().lines().count().max(1) as u16 + 1
    }

    fn body(&self) -> String {
        match self {
            Entry::User(text) => format!("> {text}"),
            Entry::Assistant(text) => text.clone(),
            Entry::Thinking(text) => format!("(thinking) {text}"),
            Entry::Notice(text) => format!("· {text}"),
            Entry::Tool {
                name,
                arguments,
                result,
                is_error,
                ..
            } => {
                let mut body = format!("⚙ {name} {arguments}");
                match result {
                    Some(result) => {
                        let mark = if *is_error { "✗" } else { "✓" };
                        body.push_str(&format!("\n  {mark} {result}"));
                    }
                    None => body.push_str("\n  …"),
                }
                body
            }
        }
    }

    fn style(&self) -> Style {
        let color = match self {
            Entry::User(_) => Color::Cyan,
            Entry::Assistant(_) => Color::Reset,
            Entry::Thinking(_) => Color::DarkGray,
            Entry::Notice(_) => Color::DarkGray,
            Entry::Tool { is_error, .. } => {
                if *is_error {
                    Color::Red
                } else {
                    Color::Yellow
                }
            }
        };
        Style::new().fg(color)
    }
}

impl Widget for &Entry {
    fn render(self, area: Rect, buf: &mut Buffer) {
        Text::raw(self.body()).style(self.style()).render(area, buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn height_counts_lines_plus_spacing() {
        assert_eq!(Entry::Assistant("one line".into()).height(), 2);
        assert_eq!(Entry::Assistant("a\nb".into()).height(), 3);
    }

    #[test]
    fn tool_body_shows_result_when_present() {
        let pending = Entry::Tool {
            id: "1".into(),
            name: "read".into(),
            arguments: "{}".into(),
            result: None,
            is_error: false,
        };
        assert!(pending.body().contains('…'));

        let done = Entry::Tool {
            id: "1".into(),
            name: "read".into(),
            arguments: "{}".into(),
            result: Some("contents".into()),
            is_error: false,
        };
        assert!(done.body().contains("✓ contents"));
    }
}
