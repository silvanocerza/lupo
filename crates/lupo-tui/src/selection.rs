//! Selecting transcript text and copying it to the clipboard.
//!
//! Mouse capture is on (for wheel scrolling and click-to-collapse), so the
//! terminal cannot do its own selection. Selection therefore lives here: a
//! start and end cell over the wrapped transcript rows, resolved against the
//! same layout the renderer draws.
//!
//! Copying goes through **OSC 52** rather than an OS clipboard library: it needs
//! no dependency, works over SSH, and works in every modern terminal. The
//! sequence is `ESC ] 52 ; c ; <base64 of the text> BEL`.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

/// A selection over transcript rows and columns.
///
/// `row` is an absolute row in the wrapped transcript (not the viewport), so the
/// selection survives scrolling. `col` is a character offset within that row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Selection {
    anchor: (usize, usize),
    cursor: (usize, usize),
}

impl Selection {
    /// Start a selection at `(row, col)`.
    pub fn new(row: usize, col: usize) -> Self {
        Self {
            anchor: (row, col),
            cursor: (row, col),
        }
    }

    /// Extend the selection to `(row, col)`.
    pub fn extend(&mut self, row: usize, col: usize) {
        self.cursor = (row, col);
    }

    /// The selection's start, ordered top-to-bottom then left-to-right.
    pub fn start(&self) -> (usize, usize) {
        self.anchor.min(self.cursor)
    }

    /// The selection's end, ordered the same way as [`Self::start`].
    pub fn end(&self) -> (usize, usize) {
        self.anchor.max(self.cursor)
    }

    /// Whether anything is actually selected (a click is not a selection).
    pub fn is_empty(&self) -> bool {
        self.anchor == self.cursor
    }

    /// The rows the selection covers, inclusive.
    pub fn row_range(&self) -> std::ops::RangeInclusive<usize> {
        self.start().0..=self.end().0
    }

    /// Whether `(row, col)` falls inside the selection.
    pub fn contains(&self, row: usize, col: usize) -> bool {
        let (start, end) = (self.start(), self.end());
        if row < start.0 || row > end.0 {
            return false;
        }
        // Whole rows between the first and last are fully selected.
        if row != start.0 && row != end.0 {
            return true;
        }
        // A single-row selection is bounded on both sides.
        if start.0 == end.0 {
            return col >= start.1 && col <= end.1;
        }
        if row == start.0 {
            return col >= start.1;
        }
        col <= end.1
    }
}

/// The text a selection covers, given the transcript's wrapped lines.
///
/// Rows are joined with newlines; the leading column is dropped on the first row
/// and the text is cut after the final column on the last. Trailing whitespace
/// is trimmed per row, since wrapped lines are padded by their width.
pub fn text(lines: &[Line<'static>], selection: &Selection) -> String {
    if selection.is_empty() {
        return String::new();
    }
    let (start, end) = (selection.start(), selection.end());
    let mut out: Vec<String> = Vec::new();
    for row in start.0..=end.0 {
        let Some(line) = lines.get(row) else {
            break;
        };
        let content: String = line
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect::<String>();
        let chars: Vec<char> = content.chars().collect();
        let from = if row == start.0 { start.1 } else { 0 };
        let to = if row == end.0 {
            (end.1 + 1).min(chars.len())
        } else {
            chars.len()
        };
        if from >= to {
            out.push(String::new());
            continue;
        }
        let slice: String = chars[from..to].iter().collect();
        out.push(slice.trim_end().to_string());
    }
    out.join("\n")
}

/// Wrap the selection's text in an OSC 52 clipboard sequence.
pub fn osc52(text: &str) -> String {
    format!("\x1b]52;c;{}\x07", STANDARD.encode(text))
}

/// Restyle one rendered line so the selected cells are highlighted.
pub fn highlight(
    line: &Line<'static>,
    row: usize,
    selection: &Selection,
    style: Style,
) -> Line<'static> {
    if selection.is_empty() || !selection.row_range().contains(&row) {
        return line.clone();
    }
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut col = 0usize;
    for span in &line.spans {
        let mut current = String::new();
        let mut current_selected = selection.contains(row, col);
        for ch in span.content.chars() {
            let selected = selection.contains(row, col);
            if selected != current_selected && !current.is_empty() {
                spans.push(Span::styled(
                    std::mem::take(&mut current),
                    if current_selected {
                        span.style.patch(style)
                    } else {
                        span.style
                    },
                ));
                current_selected = selected;
            }
            current.push(ch);
            col += 1;
        }
        if !current.is_empty() {
            let style = if current_selected {
                span.style.patch(style)
            } else {
                span.style
            };
            spans.push(Span::styled(current, style));
        }
    }
    Line::from(spans)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::style::Color;

    fn lines() -> Vec<Line<'static>> {
        vec![
            Line::from("hello world"),
            Line::from("second line"),
            Line::from("third"),
        ]
    }

    #[test]
    fn a_click_is_not_a_selection() {
        let selection = Selection::new(1, 2);
        assert!(selection.is_empty());
        assert_eq!(text(&lines(), &selection), "");
    }

    #[test]
    fn selects_within_one_row() {
        let mut selection = Selection::new(0, 0);
        selection.extend(0, 4);
        assert_eq!(text(&lines(), &selection), "hello");
    }

    #[test]
    fn selects_backwards_the_same_as_forwards() {
        let mut forwards = Selection::new(0, 0);
        forwards.extend(0, 4);
        let mut backwards = Selection::new(0, 4);
        backwards.extend(0, 0);
        assert_eq!(text(&lines(), &forwards), text(&lines(), &backwards));
    }

    #[test]
    fn selects_across_rows() {
        let mut selection = Selection::new(0, 6);
        selection.extend(1, 5);
        // From column 6 of row 0 to column 5 of row 1, inclusive.
        assert_eq!(text(&lines(), &selection), "world\nsecond");
    }

    #[test]
    fn selects_whole_rows_in_between() {
        let mut selection = Selection::new(0, 0);
        selection.extend(2, 4);
        assert_eq!(
            text(&lines(), &selection),
            "hello world\nsecond line\nthird"
        );
    }

    #[test]
    fn a_column_past_the_end_is_clamped() {
        let mut selection = Selection::new(2, 0);
        selection.extend(2, 999);
        assert_eq!(text(&lines(), &selection), "third");
    }

    #[test]
    fn contains_marks_the_right_cells() {
        let mut selection = Selection::new(0, 6);
        selection.extend(1, 5);
        assert!(!selection.contains(0, 5));
        assert!(selection.contains(0, 6));
        assert!(selection.contains(0, 99));
        assert!(selection.contains(1, 0));
        assert!(selection.contains(1, 5));
        assert!(!selection.contains(1, 6));
        assert!(!selection.contains(2, 0));
    }

    #[test]
    fn osc52_encodes_the_text() {
        let sequence = osc52("hi");
        assert!(sequence.starts_with("\x1b]52;c;"));
        assert!(sequence.ends_with('\x07'));
        // "hi" is "aGk=" in standard base64.
        assert!(sequence.contains("aGk="), "{sequence}");
    }

    #[test]
    fn highlight_patches_only_the_selected_cells() {
        let line = Line::from("abcd");
        let mut selection = Selection::new(0, 1);
        selection.extend(0, 2);
        let highlighted = highlight(&line, 0, &selection, Style::new().bg(Color::Blue));

        let text: String = highlighted
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect();
        assert_eq!(text, "abcd", "highlighting must not change the text");
        assert_eq!(highlighted.spans.len(), 3, "a b c → unselected/selected");
        assert_eq!(highlighted.spans[1].content, "bc");
        assert_eq!(highlighted.spans[1].style.bg, Some(Color::Blue));
        assert_eq!(highlighted.spans[0].style.bg, None);
    }

    #[test]
    fn highlight_leaves_other_rows_alone() {
        let line = Line::from("abcd");
        let mut selection = Selection::new(5, 1);
        selection.extend(5, 2);
        let untouched = highlight(&line, 0, &selection, Style::new().bg(Color::Blue));
        assert_eq!(untouched.spans.len(), 1);
        assert_eq!(untouched.spans[0].content, "abcd");
        assert_eq!(untouched.spans[0].style.bg, None);
    }
}
