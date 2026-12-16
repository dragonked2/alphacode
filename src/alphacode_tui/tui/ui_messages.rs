use super::*;
#[path = "ui_messages_cache.rs"]
mod cache_support;
use crate::alphacode_tui::message::{
    ParsedBackgroundTaskNotification, ParsedBackgroundTaskProgressNotification,
    parse_background_task_notification_markdown,
    parse_background_task_progress_notification_markdown, strip_ansi_escape_sequences,
};
pub(super) use cache_support::get_cached_message_lines;
pub(super) use cache_support::get_cached_message_lines_shared;
use cache_support::{centered_wrap_width, left_pad_lines_for_centered_mode};
use std::borrow::Cow;
use unicode_width::UnicodeWidthStr;

const MAX_INLINE_DIFF_LINES: usize = 24;
const MAX_DISCOVERY_DETAIL_LINES: usize = 2;
const MAX_DISCOVERY_SETUP_LINES: usize = 3;

/// Title the `/theme` command attaches to its listing message. The renderer
/// matches it to draw truecolor preview bars; the command module reads this
/// same constant so the two never drift apart.
pub(crate) const THEME_PREVIEW_TITLE: &str = "Themes";

pub(crate) fn render_usage_message(
    msg: &DisplayMessage,
    width: u16,
    _diff_mode: crate::config::DiffDisplayMode,
) -> Vec<Line<'static>> {
    let border_style = Style::default().fg(crate::alphacode_tui_style::theme::border_color());
    let title = msg.title.as_deref().unwrap_or("Usage");
    // The box below is `width - 4` wide and its content area is another 4
    // cells narrower, so wrap at exactly `width - 8`. The old floor of 24
    // forced a wider wrap than the box on narrow terminals (< 32 cols):
    // `render_rounded_box` then ellipsized each over-wide chunk instead of
    // the text wrapping, silently dropping the tail of every usage line.
    let inner_width = width.saturating_sub(8).max(1) as usize;
    let content_width = inner_width.min(96);

    let mut content = Vec::new();
    for raw_line in msg.content.lines() {
        if raw_line.is_empty() {
            content.push(Line::from(""));
            continue;
        }

        // The `!` / `~` / `+` / `#` prefixes are the non-color markers; the
        // colors come from the semantic theme roles so a user theme (or a
        // light terminal) restyles this card with the rest of the TUI
        // instead of the hard-coded dark-terminal literals it used before.
        let (text, style) = if let Some(rest) = raw_line.strip_prefix("! ") {
            (rest, Style::default().fg(error_color()))
        } else if let Some(rest) = raw_line.strip_prefix("~ ") {
            (rest, Style::default().fg(warning_color()))
        } else if let Some(rest) = raw_line.strip_prefix("+ ") {
            (rest, Style::default().fg(success_color()))
        } else if let Some(rest) = raw_line.strip_prefix("# ") {
            (
                rest,
                Style::default()
                    .fg(crate::alphacode_tui_style::theme::heading_color())
                    .bold(),
            )
        } else {
            (raw_line, Style::default().fg(dim_color()))
        };

        let chunks = split_by_display_width(text, content_width);
        if chunks.is_empty() {
            content.push(Line::from(""));
        } else {
            for chunk in chunks {
                content.push(Line::from(Span::styled(chunk, style)));
            }
        }
    }

    if content.is_empty() {
        content.push(Line::from(Span::styled(
            "No usage data available.",
            Style::default().fg(dim_color()),
        )));
    }

    render_rounded_box(
        title,
        content,
        width.saturating_sub(4) as usize,
        border_style,
    )
}

#[cfg(test)]
#[path = "ui_messages/tests.rs"]
mod tests;

#[path = "ui_messages/system_notices.rs"]
mod system_notices;
use system_notices::normalize_system_content_for_display;
pub(crate) use system_notices::render_system_message;
use system_notices::width_stable_system_title;

#[path = "ui_messages/assistant_content.rs"]
mod assistant_content;
use assistant_content::render_alphagrep_output_body;
pub(crate) use assistant_content::render_assistant_message;
use assistant_content::render_plaintext_lines;
pub(crate) use assistant_content::render_reasoning_message;

#[path = "ui_messages/scheduled_tasks.rs"]
mod scheduled_tasks;
use scheduled_tasks::push_wrapped_kv_line;
pub(crate) use scheduled_tasks::render_overnight_message;
use scheduled_tasks::render_scheduled_session_message;
use scheduled_tasks::render_scheduled_tool_message;

#[path = "ui_messages/todo_cards.rs"]
mod todo_cards;
use todo_cards::parse_todo_tool_output;
use todo_cards::render_todo_goal_updates;
#[cfg(test)]
pub(crate) use todo_cards::render_todos_message;
use todo_cards::wrap_detail_text;

#[path = "ui_messages/connection_status.rs"]
mod connection_status;
use connection_status::render_connection_system_message;
use connection_status::render_reload_system_message;

#[path = "ui_messages/background_tasks.rs"]
mod background_tasks;
pub(crate) use background_tasks::render_background_task_message;

#[path = "ui_messages/swarm_cards.rs"]
mod swarm_cards;
pub(crate) use swarm_cards::SWARM_AGENT_SNAPSHOT_TITLE;
pub(crate) use swarm_cards::SWARM_COLLAPSE_BADGE;
pub(crate) use swarm_cards::SWARM_DIFF_COLLAPSE_BADGE;
pub(crate) use swarm_cards::SWARM_DIFF_EXPAND_BADGE;
pub(crate) use swarm_cards::SWARM_EXPAND_BADGE;
pub(crate) use swarm_cards::compact_swarm_await_summary;
pub(crate) use swarm_cards::encode_swarm_agent_snapshot;
use swarm_cards::render_compact_swarm_await;
pub(crate) use swarm_cards::render_swarm_message;

#[path = "ui_messages/tool_output.rs"]
mod tool_output;
pub(super) use tool_output::edit_tool_inline_diff_is_expandable;
pub(super) use tool_output::push_tool_failure_lines;
pub(crate) use tool_output::render_tool_message;

#[path = "ui_messages/discovery_cards.rs"]
mod discovery_cards;
use discovery_cards::render_discovery_card;
use discovery_cards::render_gmail_draft_card;

#[path = "ui_messages/bubbles.rs"]
mod bubbles;

#[cfg(test)]
pub(crate) use assistant_content::split_plan_segments;

#[cfg(test)]
pub(crate) use assistant_content::render_plan_card;

#[cfg(test)]
pub(crate) use todo_cards::todo_group_color;

#[cfg(test)]
pub(crate) use todo_cards::todo_meta_color;

#[cfg(test)]
pub(crate) use todo_cards::todo_confidence_color;

#[cfg(test)]
pub(crate) use tool_output::clip_preview_line;
