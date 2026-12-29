//! The two-row status bar.
//!
//! Row 1 shows where you are (directory, branch, permission mode, session) and
//! which model is in use. Row 2 shows what it has cost (tokens, cache, context
//! window) and what is happening now. Each row is split into a left and a right
//! half that [justify] pushes apart.

use std::time::Duration;

use lupo_core::Usage;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use crate::Context;
use crate::format::{compact, elapsed, justify};

/// The status bar: two rows, ready to render.
pub(crate) fn lines(
    busy: bool,
    context: &Context,
    usage: &Usage,
    context_tokens: u64,
    elapsed_time: Option<Duration>,
    width: u16,
) -> [Line<'static>; 2] {
    [
        first_row(context, width),
        second_row(busy, context, usage, context_tokens, elapsed_time, width),
    ]
}

/// Row 1: where we are (left) and which model (right).
fn first_row(context: &Context, width: u16) -> Line<'static> {
    let dim = Style::new().fg(Color::DarkGray);
    let separator = || Span::styled("  ", dim);

    let mut left = vec![Span::styled(
        " Lupo ",
        Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD),
    )];
    if let Some(cwd) = &context.cwd {
        left.push(separator());
        left.push(Span::styled(cwd.clone(), dim));
    }
    if let Some(branch) = &context.branch {
        left.push(Span::styled(
            format!(" ({branch})"),
            Style::new().fg(Color::Magenta),
        ));
    }
    if let Some(mode) = &context.permission_mode
        && mode != "default"
    {
        left.push(separator());
        left.push(Span::styled(mode.clone(), Style::new().fg(Color::Yellow)));
    }
    if let Some(session) = &context.session {
        left.push(separator());
        left.push(Span::styled(short_session(session), dim));
    }

    let mut right = Vec::new();
    if let Some(model) = &context.model {
        right.push(Span::styled(model.clone(), Style::new().fg(Color::White)));
    }
    if let Some(level) = &context.thinking_level {
        right.push(Span::styled(
            format!(" \u{2022} {level}"),
            Style::new().fg(Color::Magenta),
        ));
    }

    justify(left, right, width)
}

/// Row 2: usage and the context gauge (left) and run state (right).
fn second_row(
    busy: bool,
    context: &Context,
    usage: &Usage,
    context_tokens: u64,
    elapsed_time: Option<Duration>,
    width: u16,
) -> Line<'static> {
    let dim = Style::new().fg(Color::DarkGray);
    let mut stats: Vec<Span<'static>> = Vec::new();
    let mut push = |span: Span<'static>| {
        if !stats.is_empty() {
            stats.push(Span::styled(" ", dim));
        }
        stats.push(span);
    };

    if usage.input > 0 {
        push(Span::styled(
            format!("\u{2191}{}", compact(usage.input)),
            dim,
        ));
    }
    if usage.output > 0 {
        push(Span::styled(
            format!("\u{2193}{}", compact(usage.output)),
            dim,
        ));
    }
    if usage.cache_read > 0 {
        push(Span::styled(format!("R{}", compact(usage.cache_read)), dim));
    }
    if let Some(percent) = cache_hit_rate(usage) {
        push(Span::styled(
            format!("CH{percent:.1}%"),
            Style::new().fg(Color::Green),
        ));
    }
    if usage.cost.total > 0.0 {
        push(Span::styled(
            format!("${:.3}", usage.cost.total),
            Style::new().fg(Color::Yellow),
        ));
    }
    if let Some(window) = context.context_window
        && window > 0
    {
        let percent = (context_tokens as f64 / window as f64) * 100.0;
        push(Span::styled(
            format!("{percent:.1}%/{}", compact(window)),
            context_style(percent, context.compaction_threshold, window),
        ));
        // Whether the next compaction runs on its own or needs /compact.
        if let Some(threshold) = context.compaction_threshold.filter(|t| *t > 0) {
            let (label, style) = if context_tokens > threshold {
                ("(manual)", Style::new().fg(Color::Yellow))
            } else {
                ("(auto)", dim)
            };
            push(Span::styled(label, style));
        }
    }

    let mut state = vec![if busy {
        Span::styled("working\u{2026}", Style::new().fg(Color::Yellow))
    } else {
        Span::styled("idle", dim)
    }];
    if let Some(elapsed_time) = elapsed_time {
        state.push(Span::styled(
            format!(" {}", elapsed(elapsed_time)),
            Style::new().fg(Color::Yellow),
        ));
    }

    justify(stats, state, width)
}

/// A short, recognisable form of a session id.
fn short_session(session: &str) -> String {
    session.chars().take(8).collect()
}

/// The share of the prompt that was served from cache.
fn cache_hit_rate(usage: &Usage) -> Option<f64> {
    if usage.input == 0 {
        return None;
    }
    Some((usage.cache_read as f64 / usage.input as f64) * 100.0)
}

/// Colour the context gauge by how full the window is, turning yellow once the
/// compaction threshold is in sight.
fn context_style(percent: f64, threshold: Option<u64>, window: u64) -> Style {
    let near = threshold
        .filter(|threshold| *threshold > 0)
        .map(|threshold| percent >= (threshold as f64 / window as f64) * 100.0)
        .unwrap_or(percent >= 90.0);
    if near {
        Style::new().fg(Color::Yellow)
    } else {
        Style::new().fg(Color::DarkGray)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lupo_core::Cost;

    fn text(lines: &[Line<'static>; 2]) -> String {
        lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn describe(cwd: Option<&str>, model: Option<&str>, width: u16) -> String {
        let context = Context {
            cwd: cwd.map(str::to_string),
            model: model.map(str::to_string),
            ..Context::default()
        };
        text(&lines(false, &context, &Usage::default(), 0, None, width))
    }

    #[test]
    fn shows_where_we_are_and_which_model() {
        let context = Context {
            cwd: Some("~/work/lupo".into()),
            branch: Some("main".into()),
            session: Some("2bad794e73bb4a6ba4efd85aa272b461".into()),
            permission_mode: Some("default".into()),
            model: Some("deepseek/deepseek-v4.1-flash".into()),
            thinking_level: Some("high".into()),
            ..Context::default()
        };
        let rendered = text(&lines(false, &context, &Usage::default(), 0, None, 120));

        assert!(rendered.contains("~/work/lupo"), "{rendered}");
        assert!(rendered.contains("(main)"), "{rendered}");
        assert!(
            rendered.contains("deepseek/deepseek-v4.1-flash"),
            "{rendered}"
        );
        assert!(rendered.contains("high"), "{rendered}");
        // The session id is shortened, not printed in full.
        assert!(rendered.contains("2bad794e"), "{rendered}");
        assert!(
            !rendered.contains("2bad794e73bb4a6ba4efd85aa272b461"),
            "{rendered}"
        );
        // `default` is the norm, so it is not called out.
        assert!(!rendered.contains("default"), "{rendered}");
    }

    #[test]
    fn marks_a_non_default_permission_mode() {
        let context = Context {
            permission_mode: Some("plan".into()),
            ..Context::default()
        };
        let rendered = text(&lines(false, &context, &Usage::default(), 0, None, 120));
        assert!(rendered.contains("plan"), "{rendered}");
    }

    #[test]
    fn reports_usage_and_the_context_gauge() {
        let usage = Usage {
            input: 7_100_000,
            output: 1_200_000,
            cache_read: 3_500_000,
            total_tokens: 8_300_000,
            cost: Cost {
                total: 7.113,
                ..Default::default()
            },
            ..Usage::default()
        };
        let context = Context {
            context_window: Some(1_000_000),
            compaction_threshold: Some(984_000),
            ..Context::default()
        };
        let rendered = text(&lines(false, &context, &usage, 61_000, None, 140));

        assert!(rendered.contains("\u{2191}7.1M"), "{rendered}");
        assert!(rendered.contains("\u{2193}1.2M"), "{rendered}");
        assert!(rendered.contains("R3.5M"), "{rendered}");
        assert!(rendered.contains("CH49.3%"), "{rendered}");
        assert!(rendered.contains("$7.113"), "{rendered}");
        assert!(rendered.contains("6.1%/1.0M"), "{rendered}");
        assert!(rendered.contains("(auto)"), "{rendered}");
    }

    /// Past the threshold the next compaction needs `/compact`, so the gauge
    /// says `manual` rather than `auto`.
    #[test]
    fn flags_a_manual_compaction_past_the_threshold() {
        let context = Context {
            context_window: Some(1_000_000),
            compaction_threshold: Some(100_000),
            ..Context::default()
        };
        let under = text(&lines(
            false,
            &context,
            &Usage::default(),
            50_000,
            None,
            140,
        ));
        assert!(under.contains("(auto)"), "{under}");

        let over = text(&lines(
            false,
            &context,
            &Usage::default(),
            150_000,
            None,
            140,
        ));
        assert!(over.contains("(manual)"), "{over}");
    }

    #[test]
    fn shows_elapsed_time_while_working() {
        let rendered = text(&lines(
            true,
            &Context::default(),
            &Usage::default(),
            0,
            Some(Duration::from_secs(90)),
            120,
        ));
        assert!(rendered.contains("working"), "{rendered}");
        assert!(rendered.contains("1m30s"), "{rendered}");
    }

    #[test]
    fn drops_the_gap_when_it_would_not_fit() {
        let rendered = describe(Some("~/work/lupo"), Some("a-very-long-model-name"), 10);
        assert!(rendered.contains("~/work/lupo"), "{rendered}");
        assert!(rendered.contains("a-very-long-model-name"), "{rendered}");
    }

    #[test]
    fn an_empty_context_renders_without_panicking() {
        let rendered = text(&lines(
            false,
            &Context::default(),
            &Usage::default(),
            0,
            None,
            80,
        ));
        assert!(rendered.contains("Lupo"), "{rendered}");
        assert!(rendered.contains("idle"), "{rendered}");
    }
}
