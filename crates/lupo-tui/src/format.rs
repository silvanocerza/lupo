//! Small presentation helpers shared across the UI.
//!
//! These are deliberately free functions over ratatui primitives rather than
//! methods: the status bar uses them today, and other views (a header, a
//! completion popup, a diff block) want the same formatting.

use ratatui::text::{Line, Span};

/// Push `left` and `right` apart across `width`, dropping the gap when the two
/// halves would not fit. The halves are joined by two spaces in that case, so
/// neither is lost.
pub(crate) fn justify(
    left: Vec<Span<'static>>,
    right: Vec<Span<'static>>,
    width: u16,
) -> Line<'static> {
    let used: usize = left
        .iter()
        .chain(right.iter())
        .map(|span| span.content.chars().count())
        .sum();
    if used >= width as usize || right.is_empty() {
        let mut line = left;
        if !right.is_empty() {
            line.push(Span::raw("  "));
            line.extend(right);
        }
        return Line::from(line);
    }
    let mut spans = left;
    spans.push(Span::raw(" ".repeat(width as usize - used)));
    spans.extend(right);
    Line::from(spans)
}

/// Example: collapse a token count to `12k` / `1.2M`.
pub(crate) fn compact(value: u64) -> String {
    if value < 1_000 {
        value.to_string()
    } else if value < 1_000_000 {
        format!("{:.0}k", value as f64 / 1_000.0)
    } else {
        format!("{:.1}M", value as f64 / 1_000_000.0)
    }
}

/// A duration as `12s` / `1m30s`.
pub(crate) fn elapsed(duration: std::time::Duration) -> String {
    let seconds = duration.as_secs();
    if seconds < 60 {
        format!("{seconds}s")
    } else {
        format!("{}m{}s", seconds / 60, seconds % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::style::Style;

    fn width(line: &Line<'static>) -> usize {
        line.spans
            .iter()
            .map(|span| span.content.chars().count())
            .sum()
    }

    fn span(text: &str) -> Span<'static> {
        Span::styled(text.to_string(), Style::new())
    }

    #[test]
    fn justify_pads_between_the_halves() {
        let line = justify(vec![span("left")], vec![span("right")], 20);
        assert_eq!(width(&line), 20);

        let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(text.starts_with("left"), "{text}");
        assert!(text.ends_with("right"), "{text}");
    }

    #[test]
    fn justify_joins_with_two_spaces_when_it_does_not_fit() {
        let line = justify(vec![span("left")], vec![span("right")], 4);
        let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(text, "left  right");
    }

    #[test]
    fn justify_keeps_the_left_half_when_there_is_no_right() {
        let line = justify(vec![span("only")], Vec::new(), 40);
        let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(text, "only");
    }

    #[test]
    fn compact_collapses_to_k_and_m() {
        assert_eq!(compact(0), "0");
        assert_eq!(compact(999), "999");
        assert_eq!(compact(1_000), "1k");
        assert_eq!(compact(12_345), "12k");
        assert_eq!(compact(1_200_000), "1.2M");
        assert_eq!(compact(7_100_000), "7.1M");
    }

    #[test]
    fn elapsed_reads_as_seconds_then_minutes() {
        use std::time::Duration;
        assert_eq!(elapsed(Duration::from_secs(0)), "0s");
        assert_eq!(elapsed(Duration::from_secs(59)), "59s");
        assert_eq!(elapsed(Duration::from_secs(60)), "1m0s");
        assert_eq!(elapsed(Duration::from_secs(90)), "1m30s");
        assert_eq!(elapsed(Duration::from_secs(3_600)), "60m0s");
    }
}
