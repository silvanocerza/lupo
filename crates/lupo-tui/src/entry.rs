//! Transcript entries and their rendering.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use crate::markdown;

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
        expanded: bool,
    },
    /// A harness notice (aborts, errors, status).
    Notice(String),
}

impl Entry {
    /// Render this entry to lines. Tool results appear only when expanded.
    pub fn lines(&self) -> Vec<Line<'static>> {
        match self {
            Entry::User(text) => vec![Line::from(vec![
                Span::styled("› ", Style::new().fg(Color::Cyan)),
                Span::styled(text.clone(), Style::new().fg(Color::Cyan)),
            ])],
            Entry::Assistant(text) => markdown::render(text),
            Entry::Thinking(text) => text
                .lines()
                .map(|line| {
                    Line::from(Span::styled(
                        format!("✻ {line}"),
                        Style::new()
                            .fg(Color::DarkGray)
                            .add_modifier(Modifier::ITALIC),
                    ))
                })
                .collect(),
            Entry::Notice(text) => vec![Line::from(Span::styled(
                format!("· {text}"),
                Style::new().fg(Color::DarkGray),
            ))],
            Entry::Tool {
                name,
                arguments,
                result,
                is_error,
                expanded,
                ..
            } => {
                let (mark, color) = match result {
                    None => ("…", Color::Yellow),
                    Some(_) if *is_error => ("✗", Color::Red),
                    Some(_) => ("✓", Color::Green),
                };
                let mut lines = vec![Line::from(vec![
                    Span::styled(format!("{mark} "), Style::new().fg(color)),
                    Span::styled(name.clone(), Style::new().add_modifier(Modifier::BOLD)),
                    Span::raw(" "),
                    Span::styled(arguments.clone(), Style::new().fg(Color::DarkGray)),
                ])];
                if *expanded && let Some(result) = result {
                    lines.extend(text_lines(result, Style::new().fg(color)).into_iter().map(
                        |line| {
                            let mut spans = vec![Span::raw("   ")];
                            spans.extend(line.spans);
                            Line::from(spans)
                        },
                    ));
                }
                lines
            }
        }
    }
}

/// Split text into lines with a base style, using one empty line for empty text.
fn text_lines(text: &str, style: Style) -> Vec<Line<'static>> {
    if text.is_empty() {
        return vec![Line::default()];
    }
    text.lines()
        .map(|line| Line::from(Span::styled(line.to_string(), style)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(result: Option<String>, expanded: bool) -> Entry {
        Entry::Tool {
            id: "1".into(),
            name: "read".into(),
            arguments: "{}".into(),
            result,
            is_error: false,
            expanded,
        }
    }

    #[test]
    fn tool_lines_collapse_and_expand() {
        assert_eq!(tool(None, false).lines().len(), 1);
        assert_eq!(tool(Some("a\nb".into()), false).lines().len(), 1);
        assert_eq!(tool(Some("a\nb".into()), true).lines().len(), 3);
    }

    #[test]
    fn user_entry_has_a_prefix() {
        let lines = Entry::User("hi".into()).lines();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].spans[0].content, "› ");
    }
}
