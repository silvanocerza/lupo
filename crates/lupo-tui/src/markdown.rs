//! A light Markdown renderer for assistant text.
//!
//! It handles the constructs that show up in coding-agent replies: fenced code
//! blocks, inline code, bold/italic emphasis, and ATX headings. It is not a full
//! Markdown parser; anything it does not recognise is rendered as plain text.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

/// Render Markdown text into styled lines.
pub fn render(text: &str) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let mut in_code = false;

    for raw in text.lines() {
        let trimmed = raw.trim_start();

        if let Some(rest) = trimmed.strip_prefix("```") {
            in_code = !in_code;
            if in_code && !rest.trim().is_empty() {
                lines.push(Line::from(Span::styled(
                    format!("  {}", rest.trim()),
                    Style::new().fg(Color::DarkGray),
                )));
            }
            continue;
        }

        if in_code {
            lines.push(Line::from(Span::styled(
                format!("│ {raw}"),
                Style::new().fg(Color::LightGreen),
            )));
            continue;
        }

        if let Some((level, rest)) = heading(raw) {
            let style = if level == 1 {
                Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD)
            } else {
                Style::new().add_modifier(Modifier::BOLD)
            };
            lines.push(Line::from(Span::styled(rest.to_string(), style)));
            continue;
        }

        lines.push(Line::from(inline_spans(raw, Style::new())));
    }

    if lines.is_empty() {
        lines.push(Line::default());
    }
    lines
}

/// Parse inline emphasis and code spans.
fn inline_spans(text: &str, base: Style) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let mut buffer = String::new();
    let mut bold = false;
    let mut italic = false;
    let mut code = false;
    let mut chars = text.chars().peekable();

    while let Some(ch) = chars.next() {
        match ch {
            '`' => {
                flush(&mut spans, &mut buffer, style_for(base, bold, italic, code));
                code = !code;
            }
            '*' => {
                if chars.peek() == Some(&'*') {
                    chars.next();
                    flush(&mut spans, &mut buffer, style_for(base, bold, italic, code));
                    bold = !bold;
                } else {
                    flush(&mut spans, &mut buffer, style_for(base, bold, italic, code));
                    italic = !italic;
                }
            }
            _ => buffer.push(ch),
        }
    }
    flush(&mut spans, &mut buffer, style_for(base, bold, italic, code));

    if spans.is_empty() {
        spans.push(Span::styled(String::new(), base));
    }
    spans
}

fn flush(spans: &mut Vec<Span<'static>>, buffer: &mut String, style: Style) {
    if !buffer.is_empty() {
        spans.push(Span::styled(std::mem::take(buffer), style));
    }
}

fn style_for(base: Style, bold: bool, italic: bool, code: bool) -> Style {
    let mut style = base;
    if code {
        style = style.fg(Color::LightGreen);
    }
    if bold {
        style = style.add_modifier(Modifier::BOLD);
    }
    if italic {
        style = style.add_modifier(Modifier::ITALIC);
    }
    style
}

/// Recognise an ATX heading (`# ` through `###### `).
fn heading(line: &str) -> Option<(usize, &str)> {
    let level = line.chars().take_while(|ch| *ch == '#').count();
    if level == 0 || level > 6 {
        return None;
    }
    let rest = &line[level..];
    if !rest.is_empty() && !rest.starts_with(' ') {
        return None;
    }
    Some((level, rest.trim_start()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_of(spans: &[Span<'_>]) -> Vec<String> {
        spans.iter().map(|span| span.content.to_string()).collect()
    }

    #[test]
    fn renders_inline_code_and_emphasis() {
        let line = &inline_spans("a **b** `c`", Style::new());
        assert_eq!(text_of(line), ["a ", "b", " ", "c"]);
        assert!(line[1].style.add_modifier.contains(Modifier::BOLD));
        assert_eq!(line[3].style.fg, Some(Color::LightGreen));
    }

    #[test]
    fn renders_code_fences() {
        let lines = render("```rust\nlet x = 1;\n```");
        assert!(
            lines
                .iter()
                .any(|line| line.spans[0].content.contains("rust"))
        );
        assert!(
            lines
                .iter()
                .any(|line| line.spans[0].content.contains("let x = 1;"))
        );
    }

    #[test]
    fn renders_headings() {
        let lines = render("# Title");
        assert_eq!(lines[0].spans[0].content, "Title");
        assert!(
            lines[0].spans[0]
                .style
                .add_modifier
                .contains(Modifier::BOLD)
        );
    }

    #[test]
    fn empty_text_yields_one_line() {
        assert_eq!(render("").len(), 1);
    }
}
