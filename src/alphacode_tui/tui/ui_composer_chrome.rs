//! Stable, width-aware composer guidance. All chrome occupies existing borders.
use super::{ComposerMode, TuiState};
use crate::alphacode_tui::tui::brand_ux::BrandTheme;
use ratatui::{prelude::*, widgets::Paragraph};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

fn primary_action(mode: ComposerMode, new_session: bool, processing: bool) -> &'static str {
    // Explicit command/shell modes consume Enter before normal chat routing.
    if mode.is_shell() || mode == ComposerMode::SlashCommand {
        "run"
    } else if new_session {
        "new chat"
    } else if processing {
        // Mid-turn prompts are added as guidance to the active turn. Calling
        // this "send now" suggests a separate turn starts immediately.
        "add guidance"
    } else {
        "send"
    }
}

pub(super) enum Guidance {
    Draft {
        mode: ComposerMode,
        history_preview: bool,
    },
    Suggestions(&'static str),
    History,
    SidePane,
}

type Action = (&'static str, &'static str);

struct Actions {
    items: [Action; 8],
    len: usize,
}

impl Actions {
    fn new() -> Self {
        Self {
            items: [("", ""); 8],
            len: 0,
        }
    }

    fn add(&mut self, action: Action) {
        if let Some(slot) = self.items.get_mut(self.len) {
            *slot = action;
            self.len += 1;
        }
    }

    fn extend(&mut self, actions: &[Action]) {
        for action in actions {
            self.add(*action);
        }
    }

    fn as_slice(&self) -> &[Action] {
        &self.items[..self.len]
    }
}

fn actions(guidance: Guidance, app: &dyn TuiState) -> Actions {
    let mut actions = Actions::new();
    match guidance {
        Guidance::History => {
            actions.extend(&[("Enter", "insert"), ("Esc", "close"), ("↑↓", "select")]);
        }
        Guidance::SidePane => {
            actions.extend(&[("↑↓", "scroll"), ("Esc", "back"), ("F1", "help")]);
        }
        Guidance::Suggestions(enter) => {
            actions.extend(&[
                ("Enter", enter),
                ("Esc", "close"),
                ("↑↓", "select"),
                ("Tab", "complete"),
            ]);
        }
        Guidance::Draft {
            mode,
            history_preview,
        } => {
            let processing = app.is_processing();
            let empty = app.input().is_empty();
            let routes_to_new_session = app.next_prompt_new_session_armed()
                && mode == ComposerMode::Chat
                && !app.input().trim_start().starts_with('/');
            let primary = primary_action(mode, routes_to_new_session, processing);
            actions.add(("Enter", primary));
            if processing {
                actions.add(("Esc", "stop"));
                if !empty {
                    actions.add((
                        "Ctrl+Enter",
                        if routes_to_new_session {
                            "new chat"
                        } else {
                            "send now"
                        },
                    ));
                }
            }
            if empty {
                actions.extend(&[
                    ("/", "commands"),
                    ("@", "files"),
                    ("F1", "help"),
                    ("Ctrl+F", "find"),
                    ("Ctrl+R", "history"),
                ]);
            } else {
                if history_preview {
                    actions.add(("Tab", "accept"));
                }
                actions.extend(&[
                    ("F1", "help"),
                    ("Shift/Alt+Enter", "newline"),
                    ("Ctrl+R", "history"),
                    ("Ctrl+F", "find"),
                ]);
            }
        }
    }
    actions
}

fn action_line(actions: &[Action], width: usize) -> Line<'static> {
    if let [("Enter", label), ("Esc", escape), ..] = actions
        && width < "Enter  · Esc ".width() + label.width() + escape.width()
    {
        if width >= "↵  · Esc ".width() + label.width() + escape.width() {
            return action_line(&[("↵", label), ("Esc", escape)], width);
        }
        return action_line(&[("Esc", escape)], width);
    }
    let mut spans = Vec::new();
    let mut used = 0;
    for (index, (key, label)) in actions.iter().enumerate() {
        let needed = key.width() + label.width() + 1 + usize::from(!spans.is_empty()) * 3;
        if used + needed > width {
            // At very small widths keep the primary key discoverable instead
            // of dropping it in favour of a shorter secondary shortcut.
            if index == 0 {
                let compact_key = if *key == "Enter" { "↵" } else { key };
                let compact = format!("{compact_key} {label}");
                let text = if compact.width() <= width {
                    compact
                } else if key.width() <= width {
                    key.to_string()
                } else if compact_key.width() <= width {
                    compact_key.to_string()
                } else {
                    String::new()
                };
                spans.push(Span::styled(
                    text,
                    Style::default()
                        .fg(BrandTheme::accent())
                        .add_modifier(Modifier::BOLD),
                ));
            }
            // Preserve action priority across resizes. Do not replace a
            // hidden primary action with an unrelated, shorter shortcut.
            break;
        }
        if !spans.is_empty() {
            spans.push(Span::styled(" · ", Style::default().fg(BrandTheme::dim())));
        }
        spans.push(Span::styled(
            *key,
            Style::default()
                .fg(BrandTheme::accent())
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::raw(" "));
        spans.push(Span::styled(
            *label,
            Style::default().fg(BrandTheme::dim_bright()),
        ));
        used += needed;
    }
    Line::from(spans)
}

pub(super) fn draw_footer(
    frame: &mut Frame,
    app: &dyn TuiState,
    guidance: Guidance,
    area: Rect,
    visible_rows: Range<usize>,
    total_rows: usize,
) {
    if area.height < 3 || area.width < 11 {
        return;
    }
    // In a narrow split the border corners are enough of an inset. The
    // reclaimed cells leave room for the full stop action.
    let gutter = if area.width < 24 { 1 } else { 3 };
    let width = usize::from(area.width - 2 * gutter);
    let position = if !matches!(guidance, Guidance::Draft { .. }) {
        String::new()
    } else if total_rows > visible_rows.len() && !visible_rows.is_empty() {
        format!(
            " {}-{}/{} ",
            visible_rows.start + 1,
            visible_rows.end.min(total_rows),
            total_rows
        )
    } else if total_rows > 1 {
        let before_cursor = app.input().get(..app.cursor_pos()).unwrap_or("");
        let line = before_cursor.bytes().filter(|byte| *byte == b'\n').count() + 1;
        let column = before_cursor
            .rsplit('\n')
            .next()
            .unwrap_or("")
            .graphemes(true)
            .count()
            + 1;
        format!(" Ln {line}, Col {column} ")
    } else {
        String::new()
    };
    let position_width = position.width();
    // Reserve the actual primary shortcut plus the gutter. A fixed reserve
    // could hide the primary action behind line/column metadata on narrow frames.
    let actions = actions(guidance, app);
    let actions = actions.as_slice();
    let primary_width = actions
        .first()
        .map(|(key, label)| key.width() + label.width() + 1)
        .unwrap_or(0);
    let stop_width = usize::from(actions.get(1) == Some(&("Esc", "stop"))) * " · Esc stop".width();
    // Account for the leading inset as well as the gap before the position.
    let show_position =
        !position.is_empty() && width >= 1 + primary_width + stop_width + 2 + position_width;
    let left_width = if show_position {
        width - position_width - 2
    } else {
        width
    };
    // The top border's title is padded (" Message "): a blank cell sits
    // between the corner rule and the first glyph. Give the bottom label
    // the same convention — one leading blank — so the footer reads
    // "── / commands" like the top reads "── Message", instead of
    // "──/ commands" hard against the corner.
    let mut line = action_line(actions, left_width.saturating_sub(1));
    line.spans.insert(0, Span::raw(" "));
    let row = area.bottom().saturating_sub(1);
    frame.render_widget(
        Paragraph::new(line),
        Rect::new(area.x + gutter, row, left_width as u16, 1),
    );
    if show_position {
        frame.render_widget(
            Paragraph::new(position).style(Style::default().fg(BrandTheme::dim_bright())),
            Rect::new(
                area.right() - gutter - position_width as u16,
                row,
                position_width as u16,
                1,
            ),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composer_action_labels_follow_enter_routing_priority() {
        assert_eq!(primary_action(ComposerMode::Chat, false, false), "send");
        assert_eq!(
            primary_action(ComposerMode::Chat, false, true),
            "add guidance"
        );
        assert_eq!(primary_action(ComposerMode::Chat, true, true), "new chat");
        assert_eq!(
            primary_action(ComposerMode::SlashCommand, true, true),
            "run"
        );
        assert_eq!(primary_action(ComposerMode::ShellRemote, true, true), "run");
    }

    #[test]
    fn composer_actions_fit_every_width_without_partial_shortcuts() {
        let actions = [
            ("Enter", "send"),
            ("Shift/Alt+Enter", "newline"),
            ("F1", "help"),
        ];
        for width in 0..200 {
            let line = action_line(&actions, width);
            assert!(line.width() <= width);
            if width >= 10 {
                assert!(line.spans.iter().any(|span| span.content == "Enter"));
            }
        }
    }

    #[test]
    fn narrow_footer_does_not_promote_secondary_actions_over_primary() {
        let actions = [("Enter", "add guidance"), ("F1", "help"), ("/", "commands")];
        assert_eq!(action_line(&actions, 4).width(), 1);
        let line = action_line(&actions, 15);
        assert_eq!(
            line.spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect::<String>(),
            "↵ add guidance"
        );
        let line = action_line(&actions, 24);
        assert!(line.spans.iter().any(|span| span.content == "Enter"));
        assert!(line.spans.iter().any(|span| span.content == "add guidance"));
        assert!(!line.spans.iter().any(|span| span.content == "F1"));
        assert!(!line.spans.iter().any(|span| span.content == "/"));
    }

    #[test]
    fn running_footer_keeps_stop_visible_at_narrow_widths() {
        let actions = [("Enter", "add guidance"), ("Esc", "stop"), ("F1", "help")];
        for width in 5..=30 {
            let line = action_line(&actions, width);
            assert!(line.width() <= width);
            assert!(line.spans.iter().any(|span| span.content == "Esc"));
        }
    }
}
