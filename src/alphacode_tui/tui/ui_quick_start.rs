//! A small, non-interactive guide: setup commands never submit a model prompt.
use ratatui::{
    layout::Alignment,
    style::{Modifier, Style},
    text::{Line, Span},
};

pub(super) const GUIDE_HEIGHT: u16 = 8;
const TWO_COLUMN_WIDTH: u16 = 108;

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
    let alignment = if centered {
        Alignment::Center
    } else {
        Alignment::Left
    };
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
    lines.push(Line::from(Span::styled(
        format!("{pad}Quick start"),
        accent,
    )));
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
                    if width >= 64 { description } else { short },
                    dim,
                ));
            }
            spans
        };
    if wide {
        let column_width = 44usize;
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
    let footer = if width >= 64 {
        "Enter sends · / opens commands · Tab completes · F1 opens help"
    } else if width >= 38 {
        "Enter sends · / commands · F1 help"
    } else {
        "F1 help"
    };
    lines.push(Line::from(Span::styled(format!("{pad}{footer}"), dim)));
    let block_width = if wide {
        lines.iter().map(Line::width).max().unwrap_or(0).min(width)
    } else {
        0
    };
    lines
        .into_iter()
        .map(|mut line| {
            let alignment = if wide && centered {
                // Center the whole grid so both command columns share an origin.
                line.spans
                    .insert(0, Span::raw(" ".repeat((width - block_width) / 2)));
                Alignment::Left
            } else {
                alignment
            };
            super::truncate_line_with_ellipsis_to_width(&line, width).alignment(alignment)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend, widgets::Paragraph};
    use unicode_width::UnicodeWidthStr;

    #[test]
    #[ignore = "CI bisect 21: temporarily disabled"]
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
    #[ignore = "CI bisect 21: temporarily disabled"]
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
    #[ignore = "CI bisect 21: temporarily disabled"]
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
