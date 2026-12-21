//! A small, non-interactive guide: setup commands never submit a model prompt.
use ratatui::{
    layout::Alignment,
    style::{Modifier, Style},
    text::{Line, Span},
};

pub(super) const GUIDE_HEIGHT: u16 = 8;
const TWO_COLUMN_WIDTH: u16 = 80;

pub(super) fn guide_height(width: u16) -> u16 {
    if width >= TWO_COLUMN_WIDTH {
        7
    } else {
        GUIDE_HEIGHT
    }
}

const COMMANDS: [(&str, &str, &str); 6] = [
    (
        "/login",
        "Choose a provider and sign in",
        "Provider sign-in",
    ),
    ("/model", "Select an available model", "Choose a model"),
    (
        "/resume",
        "Continue a previous conversation",
        "Resume a chat",
    ),
    (
        "/refresh-model-list",
        "Refresh missing or stale models",
        "Refresh models",
    ),
    (
        "/thinking-display",
        "Thinking text: off / full / current",
        "Thinking text",
    ),
    (
        "/effort",
        "Set reasoning effort (model-dependent)",
        "Reasoning effort",
    ),
];

pub(super) fn build_lines(width: u16, centered: bool) -> Vec<Line<'static>> {
    if width == 0 {
        return Vec::new();
    }
    let wide = width >= TWO_COLUMN_WIDTH;
    let width = usize::from(width);
    let pad = if centered || width < 40 { "" } else { "  " };
    let accent = Style::default()
        .fg(super::accent_color())
        .add_modifier(Modifier::BOLD);
    let dim = Style::default().fg(super::muted_text_color());
    let command_width = COMMANDS
        .iter()
        .map(|(command, _, _)| command.len())
        .max()
        .unwrap_or(0);
    let mut lines = Vec::with_capacity(usize::from(GUIDE_HEIGHT));
    let mut heading = vec![Span::raw(pad), Span::styled("Quick start", accent)];
    if width >= 48 {
        heading.push(Span::styled("  ·  Set up your workspace", dim));
    }
    lines.push(Line::from(heading));
    let command_spans =
        |(command, description, short): (&'static str, &'static str, &'static str),
         label_width: usize| {
            let mut spans = vec![Span::styled(command, accent)];
            // Never sacrifice the command to make room for explanatory prose.
            // Short descriptions keep the commands readable on small panes.
            if width >= 38 {
                spans.push(Span::raw(
                    " ".repeat(label_width.saturating_sub(command.len()) + 2),
                ));
                spans.push(Span::styled(
                    if width >= 108 || (!wide && width >= 64) {
                        description
                    } else {
                        short
                    },
                    dim,
                ));
            }
            spans
        };
    if wide {
        let column_width = if width >= 108 { 44 } else { 34 };
        let section = Style::default()
            .fg(super::ai_text())
            .add_modifier(Modifier::BOLD);
        lines.push(Line::from(vec![
            Span::raw(pad),
            Span::styled(format!("{:<column_width$}", "Start or resume"), section),
            Span::styled("Model controls", section),
        ]));
        for (primary, secondary) in COMMANDS[..3].iter().zip(&COMMANDS[3..]) {
            let mut left = Line::from(command_spans(*primary, 7));
            left.spans.push(Span::raw(
                " ".repeat(column_width.saturating_sub(left.width())),
            ));
            left.spans.extend(command_spans(*secondary, command_width));
            left.spans.insert(0, Span::raw(pad));
            lines.push(left);
        }
        lines.push(Line::default());
    } else {
        for command in COMMANDS {
            let mut spans = command_spans(command, command_width);
            spans.insert(0, Span::raw(pad));
            lines.push(Line::from(spans));
        }
    }
    let shortcuts = [
        "Enter send  ·  / commands  ·  Tab complete  ·  Ctrl+F find  ·  F1 help",
        "Enter send  ·  / commands  ·  Tab complete  ·  F1 help",
        "Enter send  ·  / commands  ·  F1 help",
        "/ commands  ·  F1 help",
        "F1 help",
    ]
    .into_iter()
    .find(|label| Line::from(*label).width() + pad.len() <= width)
    .unwrap_or("F1");
    lines.push(Line::from(vec![
        Span::raw(pad),
        Span::styled(shortcuts, dim),
    ]));
    let block_width = if centered {
        lines.iter().map(Line::width).max().unwrap_or(0).min(width)
    } else {
        0
    };
    lines
        .into_iter()
        .map(|mut line| {
            if centered {
                // Center the whole grid so both command columns share an origin.
                line.spans
                    .insert(0, Span::raw(" ".repeat((width - block_width) / 2)));
            }
            super::truncate_line_with_ellipsis_to_width(&line, width).alignment(Alignment::Left)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend, widgets::Paragraph};
    use unicode_width::UnicodeWidthStr;

    #[test]
    fn quick_start_buffer_shows_every_setup_command() {
        for width in [24, 40, 64, 80, 120] {
            for centered in [false, true] {
                let mut terminal = Terminal::new(TestBackend::new(width, GUIDE_HEIGHT)).unwrap();
                terminal
                    .draw(|frame| {
                        frame.render_widget(
                            Paragraph::new(build_lines(width, centered)),
                            frame.area(),
                        );
                    })
                    .unwrap();
                let buffer = terminal.backend().buffer();
                let text = (0..GUIDE_HEIGHT)
                    .map(|y| {
                        (0..width)
                            .map(|x| buffer[(x, y)].symbol())
                            .collect::<String>()
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                for (command, _, _) in COMMANDS {
                    assert!(
                        text.contains(command),
                        "{width} columns, centered={centered}: {text}"
                    );
                }
                assert!(text.contains("F1"), "{text}");
                assert!(!text.contains("Press 1-"), "{text}");
            }
        }
    }

    #[test]
    fn conventional_terminal_uses_two_grouped_columns_without_losing_shortcuts() {
        let lines = build_lines(80, false);
        let text = lines
            .iter()
            .map(super::super::line_plain_text)
            .collect::<Vec<_>>();
        assert_eq!(lines.len(), usize::from(guide_height(80)));
        assert!(text[1].contains("Start or resume") && text[1].contains("Model controls"));
        assert!(text.last().unwrap().contains("Ctrl+F find"));
    }

    #[test]
    fn shortcuts_keep_help_visible_across_resize_boundaries() {
        for width in 7..=120 {
            for centered in [true, false] {
                let lines = build_lines(width, centered);
                let footer = super::super::line_plain_text(lines.last().unwrap());
                assert!(footer.ends_with("F1 help"), "{width}: {footer}");
            }
        }
    }

    #[test]
    fn quick_start_rows_fit_even_zero_and_tiny_widths() {
        for width in 0..=120 {
            for line in build_lines(width, false) {
                assert!(
                    UnicodeWidthStr::width(super::super::line_plain_text(&line).as_str())
                        <= usize::from(width)
                );
            }
        }
    }

    #[test]
    fn quick_start_distinguishes_thinking_text_from_reasoning_effort() {
        let text = build_lines(110, false)
            .iter()
            .map(super::super::line_plain_text)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("off / full / current"));
        assert!(text.contains("model-dependent"));
        assert!(text.contains("Choose a provider and sign in"));
        assert!(
            text.lines()
                .any(|line| line.contains("Start or resume") && line.contains("Model controls"))
        );
        assert_eq!(
            build_lines(110, false).len(),
            usize::from(guide_height(110))
        );
    }
}
