//! Width-aware wrapping of styled lines.
//!
//! The transcript is wrapped here rather than by `Paragraph::wrap`, so the
//! scroll clamp and click hit-testing use the exact rendered line count.

use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthChar;

/// Wrap every line to `width` columns.
pub fn wrap_lines(lines: &[Line<'static>], width: usize) -> Vec<Line<'static>> {
    lines
        .iter()
        .flat_map(|line| wrap_line(line, width))
        .collect()
}

/// Wrap one styled line to `width` columns, breaking at spaces when possible.
pub fn wrap_line(line: &Line<'static>, width: usize) -> Vec<Line<'static>> {
    let mut cells: Vec<(char, Style)> = Vec::new();
    for span in &line.spans {
        for ch in span.content.chars() {
            cells.push((ch, span.style));
        }
    }
    if cells.is_empty() || width == 0 {
        return vec![line.clone()];
    }

    let mut wrapped: Vec<Vec<(char, Style)>> = Vec::new();
    let mut current: Vec<(char, Style)> = Vec::new();
    let mut current_width = 0usize;
    let mut last_space: Option<usize> = None;

    for (ch, style) in cells {
        let char_width = UnicodeWidthChar::width(ch).unwrap_or(0);
        if current_width + char_width > width && !current.is_empty() {
            let break_at = last_space.unwrap_or(current.len());
            let (head, tail) = current.split_at(break_at);
            wrapped.push(head.to_vec());
            // Drop the space we broke at, if any.
            current = if last_space.is_some() {
                tail.get(1..).unwrap_or_default().to_vec()
            } else {
                tail.to_vec()
            };
            current_width = width_of(&current);
            last_space = current.iter().rposition(|(ch, _)| *ch == ' ');
            if ch == ' ' {
                // The overflow was a space; use it as the break and drop it.
                continue;
            }
        }
        if ch == ' ' {
            last_space = Some(current.len());
        }
        current.push((ch, style));
        current_width += char_width;
    }
    wrapped.push(current);

    wrapped
        .into_iter()
        .map(|cells| Line::from(spans_of(&cells)))
        .collect()
}

fn width_of(cells: &[(char, Style)]) -> usize {
    cells
        .iter()
        .map(|(ch, _)| UnicodeWidthChar::width(*ch).unwrap_or(0))
        .sum()
}

/// Group consecutive cells with the same style into spans.
fn spans_of(cells: &[(char, Style)]) -> Vec<Span<'static>> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    for (ch, style) in cells {
        match spans.last_mut() {
            Some(span) if span.style == *style => span.content.to_mut().push(*ch),
            _ => spans.push(Span::styled(ch.to_string(), *style)),
        }
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::style::Color;

    fn text(line: &Line<'_>) -> String {
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect()
    }

    #[test]
    fn short_lines_are_untouched() {
        let line = Line::from("hello");
        let wrapped = wrap_line(&line, 10);
        assert_eq!(wrapped.len(), 1);
        assert_eq!(text(&wrapped[0]), "hello");
    }

    #[test]
    fn breaks_at_spaces() {
        let wrapped = wrap_line(&Line::from("hello world"), 5);
        assert_eq!(
            wrapped.iter().map(text).collect::<Vec<_>>(),
            ["hello", "world"]
        );
    }

    #[test]
    fn hard_breaks_long_tokens() {
        let wrapped = wrap_line(&Line::from("abcdefghij"), 4);
        assert_eq!(
            wrapped.iter().map(text).collect::<Vec<_>>(),
            ["abcd", "efgh", "ij"]
        );
    }

    #[test]
    fn preserves_styles_across_wraps() {
        let line = Line::from(vec![
            Span::styled("aa ", Style::new().fg(Color::Red)),
            Span::styled("bb", Style::new().fg(Color::Blue)),
        ]);
        let wrapped = wrap_line(&line, 3);
        assert_eq!(wrapped[0].spans[0].style.fg, Some(Color::Red));
        assert_eq!(text(&wrapped[1]), "bb");
        assert_eq!(wrapped[1].spans[0].style.fg, Some(Color::Blue));
    }
}
