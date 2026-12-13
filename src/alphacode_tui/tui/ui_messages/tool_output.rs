//! Tool output.
use super::*;

pub(super) fn edit_tool_inline_diff_lines(
    tc: &ToolCall,
    content: &str,
) -> Option<Vec<ParsedDiffLine>> {
    let from_content = collect_diff_lines(content);
    let change_lines = if !from_content.is_empty() {
        from_content
    } else {
        generate_diff_lines_from_tool_input(tc)
    };
    (!change_lines.is_empty()).then_some(change_lines)
}

pub(in crate::alphacode_tui::tui::ui) fn edit_tool_inline_diff_is_expandable(
    tc: &ToolCall,
    content: &str,
    width: u16,
) -> bool {
    let Some(change_lines) = edit_tool_inline_diff_lines(tc, content) else {
        return false;
    };
    if change_lines.len() > MAX_INLINE_DIFF_LINES {
        return true;
    }

    change_lines.iter().any(|line| {
        let border_prefix_width = unicode_width::UnicodeWidthStr::width("│ ")
            + unicode_width::UnicodeWidthStr::width(line.prefix.as_str());
        let max_content_width = (width as usize).saturating_sub(border_prefix_width + 1);
        max_content_width > 1
            && unicode_width::UnicodeWidthStr::width(line.content.as_str()) > max_content_width
    })
}

/// Clip an inline output-preview row to `budget` columns, marking the cut
/// with an ellipsis when (and only when) characters were actually dropped.
/// Preview rows used to be hard-cut at the row edge, which made a truncated
/// line read like the end of the output.
pub(crate) fn clip_preview_line(line: &str, budget: usize) -> String {
    if line.trim_start().starts_with("[Output truncated:") {
        return crate::alphacode_tui_tool_display::truncate_tail_display(
            "Output shortened · beginning and end retained",
            budget,
        );
    }
    if line.len() > 4096 && line.match_indices("\\n").take(5).count() == 5 {
        return crate::alphacode_tui_tool_display::truncate_tail_display(
            &format!(
                "Encoded output · {} bytes (copy tool output to inspect)",
                line.len()
            ),
            budget,
        );
    }
    crate::alphacode_tui_tool_display::truncate_tail_display(line, budget)
}

pub(super) fn push_output_preview<'a>(
    lines: &mut Vec<Line<'static>>,
    output: impl Iterator<Item = &'a str>,
    hidden: usize,
    width: usize,
    tail: bool,
) {
    let output_style = Style::default().fg(muted_text_color());
    let omission = || {
        Line::from(vec![
            Span::raw("    "),
            Span::styled(
                format!("⋮ {hidden} more lines"),
                Style::default().fg(dim_color()),
            ),
        ])
    };
    if tail && hidden > 0 {
        lines.push(omission());
    }
    for line in output {
        lines.push(Line::from(vec![
            Span::raw("    "),
            Span::styled(
                clip_preview_line(line, width.saturating_sub(4)),
                output_style,
            ),
        ]));
    }
    if !tail && hidden > 0 {
        lines.push(omission());
    }
}

pub(in crate::alphacode_tui::tui::ui) fn push_tool_failure_lines(
    lines: &mut Vec<Line<'static>>,
    mut header: Line<'static>,
    reason: Span<'static>,
    _token_suffix: &Line<'static>,
    width: usize,
    indent: &'static str,
) {
    let reason_text = crate::alphacode_tui_render::single_line_text(&reason.content);
    // The viewport adds the raw-output copy shortcut after layout. Leave room
    // on the header so it cannot clip a reason or remove a suggested action.
    let header_width = width.saturating_sub(super::super::viewport::copy_badge_shortcut_width());
    let inline = header.width() + " · ".width() + reason_text.width() <= header_width;
    let style = reason.style;
    if inline {
        header
            .spans
            .push(Span::styled(" · ", Style::default().fg(dim_color())));
        header.spans.push(Span::styled(reason_text.clone(), style));
    }
    // Keep failure rows focused on the cause rather than token usage.
    lines.push(super::super::truncate_line_with_ellipsis_to_width(
        &header, width,
    ));

    if inline || reason_text.is_empty() || width <= indent.width() {
        return;
    }
    const MAX_REASON_ROWS: usize = 4;
    let detail = wrap_detail_text(&reason_text, width - indent.width());
    let clipped = detail.len() > MAX_REASON_ROWS;
    for (index, mut chunk) in detail.into_iter().take(MAX_REASON_ROWS).enumerate() {
        if clipped && index == MAX_REASON_ROWS - 1 {
            chunk.push('…');
        }
        lines.push(super::super::truncate_line_with_ellipsis_to_width(
            &Line::from(vec![Span::raw(indent), Span::styled(chunk, style)]),
            width,
        ));
    }
}

pub(crate) fn render_tool_message(
    msg: &DisplayMessage,
    width: u16,
    diff_mode: crate::config::DiffDisplayMode,
) -> Vec<Line<'static>> {
    if let Some(lines) = render_scheduled_tool_message(msg, width) {
        return lines;
    }

    let centered = markdown::center_code_blocks();
    let token_badge = tool_output_token_badge(&msg.content);

    // A restored or remotely mirrored transcript can occasionally retain the
    // todo result while losing its paired ToolCall metadata. Recognize the
    // structured todo payload itself so the full card never disappears merely
    // because that display-only association was unavailable.
    let is_todo_tool = msg
        .tool_data
        .as_ref()
        .is_none_or(|tc| tools_ui::canonical_tool_name(&tc.name) == "todo");
    if is_todo_tool
        && !tools_ui::tool_output_looks_failed(&msg.content)
        && let Some(parsed) = parse_todo_tool_output(&msg.content)
    {
        // The live todo list belongs to the side-panel session widget; the
        // chat transcript no longer duplicates it as an inline card (that
        // repeated header over the same todos made the console noisy). A
        // successful write surfaces here only as goal refinements, with the
        // item-level "what changed" delta rendered below the tool row by
        // ui_prepare::todo_change_lines. Reads and plan-only bookkeeping stay
        // silent, and the complete card remains available via /todos.
        if !parsed.goal_updates.is_empty() {
            return render_todo_goal_updates(&parsed.goal_updates, width);
        }
        return Vec::new();
    }

    let mut lines: Vec<Line<'static>> = Vec::new();
    let Some(ref tc) = msg.tool_data else {
        return lines;
    };

    if tools_ui::is_memory_store_tool(tc) && !msg.content.starts_with("Error:") {
        let content = tc
            .input
            .get("content")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let category = tc
            .input
            .get("category")
            .and_then(|v| v.as_str())
            .or_else(|| tc.input.get("tag").and_then(|v| v.as_str()))
            .unwrap_or("fact");
        let title = format!("💾 saved ({}) · {}", category, token_badge.label.as_str());
        let border_style = Style::default().fg(rgb(255, 200, 100));
        let text_style = Style::default().fg(dim_color());
        let max_box = (width.saturating_sub(4) as usize).min(72);
        let inner_width = max_box.saturating_sub(4);

        let mut box_content: Vec<Line<'static>> = Vec::new();
        let text_display_width = unicode_width::UnicodeWidthStr::width(content);
        if text_display_width <= inner_width {
            box_content.push(Line::from(Span::styled(content.to_string(), text_style)));
        } else {
            for chunk in split_by_display_width(content, inner_width) {
                box_content.push(Line::from(Span::styled(chunk, text_style)));
            }
        }

        let box_lines = render_rounded_box(&title, box_content, max_box, border_style);
        for line in box_lines {
            lines.push(line);
        }
        if centered {
            left_pad_lines_for_centered_mode(&mut lines, width);
        }
        return lines;
    }

    if tools_ui::is_memory_recall_tool(tc) && !msg.content.starts_with("Error:") {
        let gradient = crate::alphacode_tui::tui::brand_ux::BrandTheme::gradient();
        let border_style = Style::default().fg(gradient[2]); // blue accent for memory recall
        let text_style = Style::default().fg(dim_color());

        let mut entries: Vec<(String, String)> = Vec::new();
        for line in msg.content.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("- [")
                && let Some(rest) = trimmed.strip_prefix("- [")
                && let Some(bracket_end) = rest.find(']')
            {
                let cat = rest[..bracket_end].to_string();
                let content = rest[bracket_end + 1..].trim();
                let content = if let Some(tag_start) = content.rfind(" [") {
                    content[..tag_start].trim()
                } else {
                    content
                };
                entries.push((cat, content.to_string()));
            }
        }

        if !entries.is_empty() {
            let count = entries.len();
            let tiles = group_into_tiles(entries);
            let header_text = format!(
                "💾 recalled {} memor{} · {}",
                count,
                if count == 1 { "y" } else { "ies" },
                token_badge.label.as_str()
            );
            let header = Line::from(Span::styled(header_text, border_style));
            let total_width = (width.saturating_sub(4) as usize).min(120);
            let tile_lines =
                render_memory_tiles(&tiles, total_width, border_style, text_style, Some(header));
            for line in tile_lines {
                lines.push(line);
            }
            if centered {
                left_pad_lines_for_centered_mode(&mut lines, width);
            }
            return lines;
        }
    }

    let tool_key = tools_ui::canonical_tool_name(&tc.name);
    let details_visible = tools_ui::show_tool_call_details();
    let preview_limit = match tool_key {
        "bash" => 64,
        "read" | "glob" | "grep" => 24,
        "alphagrep" if !crate::config::config().display.show_alphagrep_output => 24,
        _ => 0,
    };
    let batch_counts = if tc.name == "batch" {
        tools_ui::parse_batch_completion_counts(&msg.content)
    } else {
        None
    };
    let error_summary = batch_counts
        .is_none()
        .then(|| tools_ui::concise_tool_error_summary(&msg.content))
        .flatten();
    let interrupted = if tc.name == "batch" && batch_counts.is_none() {
        let total = tc
            .input
            .get("tool_calls")
            .and_then(|v| v.as_array())
            .map_or(0, Vec::len);
        tools_ui::interrupted_batch_outcomes(&msg.content, total)
    } else {
        None
    };
    let is_error = if interrupted.is_some() {
        true
    } else if let Some(counts) = batch_counts {
        counts.failed > 0 && counts.succeeded == 0
    } else {
        error_summary.is_some()
    };
    let is_partial_batch = batch_counts
        .map(|counts| counts.failed > 0 && counts.succeeded > 0)
        .unwrap_or(false);

    // Brighter, bolder status icons for tool results
    let (icon, icon_color) = if is_partial_batch {
        ("⚠", rgb(255, 210, 90))
    } else if is_error {
        ("✖", rgb(255, 90, 90))
    } else {
        ("✓", rgb(100, 220, 130))
    };

    let is_edit_tool = tools_ui::is_edit_tool_name(&tc.name);
    let (additions, deletions) = if is_edit_tool && !is_error {
        diff_change_counts_for_tool(tc, &msg.content)
    } else {
        (0, 0)
    };
    let has_diff_changes = additions > 0 || deletions > 0;

    let block_width = if centered {
        super::super::centered_content_block_width(width, super::super::MAX_CENTERED_CONTENT_WIDTH)
    } else {
        width as usize
    };
    let row_width = block_width.saturating_sub(1);
    let display_name = tools_ui::resolve_display_tool_name(&tc.name).to_string();
    // `skill_manage` calls read as `skill_manage (tui_design)`: the target skill
    // is surfaced inline right after the tool name instead of only on the
    // dimmed detail line, so at a glance the row says which skill ran.
    let skill_suffix = tools_ui::skill_name_for_tool(tc)
        .map(|name| format!(" ({})", crate::alphacode_tui_render::single_line_text(name)))
        .unwrap_or_default();
    let icon_gap = if row_width < 24 { " " } else { "  " };
    let icon_prefix = format!("  {icon}{icon_gap}");
    let token_suffix_width =
        UnicodeWidthStr::width(format!(" · {}", token_badge.label.as_str()).as_str());
    let edit_suffix_width = if is_edit_tool && has_diff_changes {
        UnicodeWidthStr::width(format!(" (+{} -{})", additions, deletions).as_str())
    } else {
        0
    };
    let reserved_summary_width = row_width
        .saturating_sub(icon_prefix.width() + display_name.width() + skill_suffix.width() + 1)
        .saturating_sub(token_suffix_width)
        .saturating_sub(edit_suffix_width);

    let intent = tc
        .intent
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let intent_reserved_width = intent
        .map(|intent| UnicodeWidthStr::width(intent).saturating_add(3))
        .unwrap_or(0)
        .min(reserved_summary_width.saturating_sub(8));
    let technical_summary_width = reserved_summary_width.saturating_sub(intent_reserved_width);

    let summary = if let Some(outcomes) = &interrupted {
        let skipped = outcomes
            .iter()
            .filter(|&&status| status == "skipped")
            .count();
        if skipped > 0 {
            format!("Interrupted, {skipped} skipped")
        } else {
            "Interrupted".to_string()
        }
    } else if let Some(counts) = batch_counts {
        if counts.failed > 0 {
            if counts.succeeded == 0 {
                format!("{}/{} failed", counts.failed, counts.total())
            } else {
                format!("{}/{} succeeded", counts.succeeded, counts.total())
            }
        } else if counts.total() == 1 {
            "1 call".to_string()
        } else {
            format!("{} calls", counts.total())
        }
    } else if let Some(error_summary) = error_summary {
        error_summary
    } else if tools_ui::skill_name_for_tool(tc).is_some() {
        tools_ui::skill_result_summary(tc, is_error)
    } else if tc.name == "subagent" {
        msg.title
            .as_deref()
            .filter(|title| !title.trim().is_empty())
            .map(|title| {
                super::super::line_plain_text(&super::super::truncate_line_with_ellipsis_to_width(
                    &Line::from(title.to_string()),
                    technical_summary_width,
                ))
            })
            .unwrap_or_else(|| {
                tools_ui::get_tool_summary_with_budget(tc, 50, Some(technical_summary_width))
            })
    } else {
        tools_ui::get_tool_summary_with_budget(tc, 50, Some(technical_summary_width))
    };

    // Gradient-colored tool name for a premium look
    let gradient = crate::alphacode_tui::tui::brand_ux::BrandTheme::gradient();
    let tool_name_color = gradient[5]; // teal for tool names
    let mut tool_line = vec![
        Span::styled(
            icon_prefix,
            Style::default().fg(icon_color).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            display_name,
            Style::default()
                .fg(tool_name_color)
                .add_modifier(Modifier::BOLD),
        ),
    ];
    if !skill_suffix.is_empty() {
        tool_line.push(Span::styled(
            skill_suffix.clone(),
            Style::default().fg(crate::alphacode_tui_style::theme::accent_color()),
        ));
    }
    let token_suffix = Line::from(vec![
        Span::styled(" · ", Style::default().fg(dim_color())),
        Span::styled(token_badge.label, Style::default().fg(token_badge.color)),
    ]);

    if is_error || is_partial_batch {
        push_tool_failure_lines(
            &mut lines,
            Line::from(tool_line),
            Span::styled(summary, Style::default().fg(icon_color)),
            &token_suffix,
            row_width,
            "    ",
        );
    } else {
        if tools_ui::skill_name_for_tool(tc).is_some() {
            if !summary.is_empty() {
                tool_line.push(Span::styled(
                    format!(" · {summary}"),
                    Style::default().fg(dim_color()),
                ));
            }
        } else if let Some(intent) = intent {
            tool_line.push(Span::styled(" · ", Style::default().fg(dim_color())));
            tool_line.push(Span::styled(
                intent.to_string(),
                Style::default().fg(tool_color()),
            ));
            if details_visible && !summary.is_empty() && summary != intent {
                tool_line.push(Span::styled(" · ", Style::default().fg(dim_color())));
                tool_line.push(Span::styled(summary, Style::default().fg(dim_color())));
            }
        } else if !summary.is_empty() {
            tool_line.push(Span::styled(
                format!(" {summary}"),
                Style::default().fg(dim_color()),
            ));
        }
        if is_edit_tool && has_diff_changes {
            tool_line.push(Span::styled(" (", Style::default().fg(dim_color())));
            tool_line.push(Span::styled(
                format!("+{}", additions),
                Style::default().fg(diff_add_color()),
            ));
            tool_line.push(Span::styled(" ", Style::default().fg(dim_color())));
            tool_line.push(Span::styled(
                format!("-{}", deletions),
                Style::default().fg(diff_del_color()),
            ));
            tool_line.push(Span::styled(")", Style::default().fg(dim_color())));
        }
        lines.push(super::super::truncate_line_preserving_suffix_to_width(
            &Line::from(tool_line),
            &token_suffix,
            row_width,
        ));
    }
    let rendered_tool_line_text = super::super::line_plain_text(&lines[0]);
    // A long name may not fit alongside the tool label and token badge. Keep
    // the exact target available in cell-width-safe continuation lines.
    if let Some(name) = tools_ui::skill_name_for_tool(tc) {
        let name = crate::alphacode_tui_render::single_line_text(name);
        if !rendered_tool_line_text.contains(&format!("({name})")) && row_width > 4 {
            for part in split_by_display_width(&format!("Skill: {name}"), row_width - 4) {
                lines.push(Line::from(vec![
                    Span::raw("    "),
                    Span::styled(part, Style::default().fg(super::super::accent_color())),
                ]));
            }
        }
    }
    if let Some(draft_lines) = render_gmail_draft_card(tc, &msg.content, is_error, row_width) {
        lines.extend(draft_lines);
    }
    if let Some(discovery_lines) = render_discovery_card(tc, &msg.content, is_error, row_width) {
        lines.extend(discovery_lines);
    }

    // Optionally render the full alphagrep search output inline in the
    // transcript. Gated behind `display.show_alphagrep_output` (default false)
    // so most users keep the compact one-line summary.
    if tools_ui::canonical_tool_name(&tc.name) == "alphagrep"
        && crate::config::config().display.show_alphagrep_output
        && !msg.content.trim().is_empty()
    {
        for line in render_alphagrep_output_body(&msg.content, row_width) {
            lines.push(line);
        }
    }

    // Fallback command preview on a second line only when the row has no
    // intent. With an intent present, the command summary is inline-only: it
    // shows on the tool row when it fits and is dropped otherwise, never
    // spilling onto a second line.
    if tool_key == "bash"
        && (intent.is_none() || is_error)
        && !rendered_tool_line_text.contains('$')
        && let Some(command) = tc.input.get("command").and_then(|v| v.as_str())
    {
        let detail_width = row_width.saturating_sub(4).max(1);
        let command_detail = tools_ui::get_tool_summary_with_budget(tc, 80, Some(detail_width));
        if !command_detail.trim().is_empty() {
            let stripped = command_detail
                .trim_start_matches('$')
                .trim_start()
                .to_string();
            let detail_line = Line::from(vec![
                Span::raw("    "),
                Span::styled(
                    "$ ",
                    Style::default()
                        .fg(rgb(160, 170, 185))
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(stripped, Style::default().fg(dim_color())),
            ]);
            lines.push(super::super::truncate_line_with_ellipsis_to_width(
                &detail_line,
                row_width,
            ));
        } else if !command.trim().is_empty() {
            let fallback = command.trim().to_string();
            let detail_line = Line::from(vec![
                Span::raw("    "),
                Span::styled(
                    "$ ",
                    Style::default()
                        .fg(rgb(160, 170, 185))
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(fallback, Style::default().fg(dim_color())),
            ]);
            lines.push(super::super::truncate_line_with_ellipsis_to_width(
                &detail_line,
                row_width,
            ));
        }
    }

    // Recovery guidance must survive collapsed output: the summary often
    // consumes its entire budget on the bridge's wrapper error.
    if is_error
        && tool_key == "browser"
        && row_width > 4
        && let Some((_, hint)) = msg.content.split_once("Hint:")
    {
        let hint = crate::alphacode_tui_render::single_line_text(hint.trim());
        for part in split_by_display_width(&format!("Next: {hint}"), row_width - 4) {
            lines.push(Line::from(vec![
                Span::raw("    "),
                Span::styled(part, Style::default().fg(dim_color())),
            ]));
        }
    }

    if is_error
        && tool_key == "bash"
        && (details_visible
            || !msg.content.lines().any(|line| {
                [
                    "FileNotFoundError:",
                    "PermissionError:",
                    "ModuleNotFoundError:",
                    "SyntaxError:",
                ]
                .iter()
                .any(|prefix| line.trim_start().starts_with(prefix))
            }))
        && let Some((body, _)) = msg.content.rsplit_once("\n\nExit code: ")
    {
        // The exit verdict already appears in the header. Keep the output
        // immediately preceding it, where shell diagnostics usually land.
        let body = body.trim();
        let limit = if details_visible { preview_limit } else { 4 };
        let hidden = body.lines().count().saturating_sub(limit);
        push_output_preview(
            &mut lines,
            body.lines().skip(hidden),
            hidden,
            row_width,
            true,
        );
    } else if !is_error && details_visible && preview_limit > 0 {
        let body = msg.content.trim();
        let hidden = body.lines().count().saturating_sub(preview_limit);
        push_output_preview(
            &mut lines,
            body.lines().take(preview_limit),
            hidden,
            row_width,
            false,
        );
    }

    if tc.name == "batch"
        && let Some(calls) = tc.input.get("tool_calls").and_then(|v| v.as_array())
    {
        let sub_results = tools_ui::parse_batch_sub_outputs_by_index(&msg.content);

        for (i, call) in calls.iter().enumerate() {
            let raw_name = call
                .get("tool")
                .or_else(|| call.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            let params = tools_ui::batch_subcall_params(call);
            let intent = tools_ui::batch_subcall_intent(call, &params);

            let sub_tc = ToolCall {
                id: String::new(),
                name: tools_ui::resolve_display_tool_name(raw_name).to_string(),
                input: params,
                intent,
                thought_signature: None,
            };

            let sub_result = sub_results.get(&(i + 1));
            let sub_errored = sub_result.map(|result| result.errored).unwrap_or_else(|| {
                batch_counts.is_some_and(|counts| {
                    counts.failed > 0 && counts.succeeded == 0 && counts.total() == calls.len()
                })
            });
            let success = ("\u{2713}", rgb(100, 180, 100));
            let failure = ("\u{2717}", crate::alphacode_tui_style::theme::error_color());
            let unknown = ("?", dim_color());
            let (sub_icon, sub_icon_color) = if let Some(outcomes) = &interrupted {
                match outcomes.get(i).copied() {
                    Some("succeeded") => success,
                    Some("failed") => failure,
                    Some("skipped") => ("\u{2013}", dim_color()),
                    _ => unknown,
                }
            } else if sub_errored {
                failure
            } else if sub_result.is_some()
                || batch_counts
                    .is_some_and(|counts| counts.failed == 0 && counts.succeeded == calls.len())
            {
                success
            } else {
                unknown
            };

            tools_ui::push_batch_subcall_lines(
                &mut lines,
                &sub_tc,
                sub_icon,
                sub_icon_color,
                50,
                Some(row_width),
                sub_result.map(|result| result.content.as_str()),
            );

            if let Some(result) = sub_result
                && let Some(mut draft_lines) = render_gmail_draft_card(
                    &sub_tc,
                    &result.content,
                    sub_errored,
                    row_width.saturating_sub(4),
                )
            {
                for line in &mut draft_lines {
                    line.spans.insert(0, Span::raw("    "));
                }
                lines.extend(draft_lines);
            }

            if let Some(result) = sub_result
                && let Some(mut discovery_lines) = render_discovery_card(
                    &sub_tc,
                    &result.content,
                    sub_errored,
                    row_width.saturating_sub(4),
                )
            {
                for line in &mut discovery_lines {
                    line.spans.insert(0, Span::raw("    "));
                }
                lines.extend(discovery_lines);
            }

            if tools_ui::canonical_tool_name(&sub_tc.name) == "todo"
                && !sub_errored
                && let Some(result) = sub_result
                && let Some(parsed) = parse_todo_tool_output(&result.content)
            {
                let nested_width = row_width.saturating_sub(4).max(1).min(u16::MAX as usize) as u16;
                // Plan-only bookkeeping (User intention / intent score) is
                // deliberately silent here too; goal refinements still render.
                // Nested sub-call writes follow the same contract as the top
                // level: no inline card duplication — the session widget owns
                // the full list.
                let mut todo_lines = if !parsed.goal_updates.is_empty() {
                    render_todo_goal_updates(&parsed.goal_updates, nested_width)
                } else {
                    Vec::new()
                };
                for line in &mut todo_lines {
                    line.spans.insert(0, Span::raw("    "));
                }
                lines.extend(todo_lines);
            }
        }
    }

    if diff_mode.is_inline()
        && is_edit_tool
        && !is_error
        && let Some(change_lines) = edit_tool_inline_diff_lines(tc, &msg.content)
    {
        let full_inline = diff_mode.is_full_inline();
        let file_path_for_ext = tc
            .input
            .get("file_path")
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .or_else(|| {
                tc.input
                    .get("patch_text")
                    .and_then(|v| v.as_str())
                    .and_then(|patch_text| match tools_ui::canonical_tool_name(&tc.name) {
                        "apply_patch" => tools_ui::extract_apply_patch_primary_file(patch_text),
                        "patch" => tools_ui::extract_unified_patch_primary_file(patch_text),
                        _ => None,
                    })
            });
        let file_ext = file_path_for_ext
            .as_deref()
            .and_then(|p| std::path::Path::new(p).extension())
            .and_then(|e| e.to_str());

        const MAX_DIFF_LINES: usize = MAX_INLINE_DIFF_LINES;
        let total_changes = change_lines.len();
        let additions = change_lines
            .iter()
            .filter(|line| line.kind == DiffLineKind::Add)
            .count();
        let deletions = change_lines
            .iter()
            .filter(|line| line.kind == DiffLineKind::Del)
            .count();

        let (display_lines, truncated, half_point): (Vec<&ParsedDiffLine>, bool, usize) =
            if full_inline || total_changes <= MAX_DIFF_LINES {
                (change_lines.iter().collect(), false, usize::MAX)
            } else {
                let half = MAX_DIFF_LINES / 2;
                let mut result: Vec<&ParsedDiffLine> = change_lines.iter().take(half).collect();
                result.extend(change_lines.iter().skip(total_changes - half));
                (result, true, half)
            };

        let pad_str = "";

        lines.push(
            Line::from(Span::styled(
                format!("{}┌─ diff", pad_str),
                Style::default().fg(dim_color()),
            ))
            .alignment(ratatui::layout::Alignment::Left),
        );

        let mut shown_truncation = false;

        for (i, line) in display_lines.iter().enumerate() {
            if truncated && !shown_truncation && i >= half_point {
                let skipped = total_changes - MAX_DIFF_LINES;
                lines.push(
                    Line::from(Span::styled(
                        format!("{}│ ... {} more changes ...", pad_str, skipped),
                        Style::default().fg(dim_color()),
                    ))
                    .alignment(ratatui::layout::Alignment::Left),
                );
                shown_truncation = true;
            }

            let base_color = if line.kind == DiffLineKind::Add {
                diff_add_color()
            } else {
                diff_del_color()
            };

            let border_prefix = format!("{}│ ", pad_str);
            let prefix_visual_width = unicode_width::UnicodeWidthStr::width(border_prefix.as_str())
                + unicode_width::UnicodeWidthStr::width(line.prefix.as_str());
            let max_content_width = (width as usize).saturating_sub(prefix_visual_width + 1);

            let mut spans: Vec<Span<'static>> = vec![
                Span::styled(border_prefix, Style::default().fg(dim_color())),
                Span::styled(line.prefix.clone(), Style::default().fg(base_color)),
            ];

            if !line.content.is_empty() {
                let content = &line.content;
                let content_vis_width = unicode_width::UnicodeWidthStr::width(content.as_str());
                if !full_inline && max_content_width > 1 && content_vis_width > max_content_width {
                    let mut end = 0;
                    let mut vis_w = 0;
                    let limit = max_content_width.saturating_sub(1);
                    for (i, ch) in content.char_indices() {
                        let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
                        if vis_w + cw > limit {
                            break;
                        }
                        vis_w += cw;
                        end = i + ch.len_utf8();
                    }
                    let truncated = &content[..end];
                    let highlighted = markdown::highlight_line(truncated, file_ext);
                    for span in highlighted {
                        spans.push(tint_span_with_diff_color(span, base_color));
                    }
                    spans.push(Span::styled("…", Style::default().fg(dim_color())));
                } else {
                    let highlighted = markdown::highlight_line(content.as_str(), file_ext);
                    for span in highlighted {
                        spans.push(tint_span_with_diff_color(span, base_color));
                    }
                }
            }

            lines.push(Line::from(spans).alignment(ratatui::layout::Alignment::Left));
        }

        let footer = if total_changes > 0 && truncated {
            format!("{}└─ (+{} -{} total)", pad_str, additions, deletions)
        } else {
            format!("{}└─", pad_str)
        };
        lines.push(
            Line::from(Span::styled(footer, Style::default().fg(dim_color())))
                .alignment(ratatui::layout::Alignment::Left),
        );
    }

    if centered {
        super::super::left_pad_lines_to_block_width(&mut lines, width, block_width);
    }

    lines
}

/// Render tool output with a subtle left border for visual distinction.
///
/// Wraps content lines with a left-side vertical bar and optional tool name
/// header, creating a clear visual separation between tool output and regular
/// assistant text. The border uses the tool's semantic color.
#[allow(dead_code)]
pub(crate) fn render_tool_output_with_border(
    tool_name: &str,
    content_lines: Vec<Line<'static>>,
    width: u16,
    border_color: Color,
) -> Vec<Line<'static>> {
    let max_width = width.saturating_sub(6) as usize; // 4 for border + 2 margin
    let mut lines: Vec<Line<'static>> = Vec::with_capacity(content_lines.len() + 2);

    // Tool name header with subtle background
    let tool_name_owned = tool_name.to_string();
    let header = Line::from(vec![
        Span::raw("  "),
        Span::styled(
            "│ ",
            Style::default()
                .fg(border_color)
                .add_modifier(Modifier::DIM),
        ),
        Span::styled(
            tool_name_owned,
            Style::default()
                .fg(border_color)
                .add_modifier(Modifier::BOLD),
        ),
    ]);
    lines.push(header);

    // Content lines with left border
    for line in content_lines {
        let mut spans = vec![
            Span::raw("  "),
            Span::styled(
                "│ ",
                Style::default()
                    .fg(border_color)
                    .add_modifier(Modifier::DIM),
            ),
        ];

        // Copy content spans, respecting width
        let mut remaining_width = max_width;
        for span in &line.spans {
            let span_width = unicode_width::UnicodeWidthStr::width(span.content.as_ref());
            if span_width <= remaining_width {
                spans.push(span.clone());
                remaining_width -= span_width;
            } else {
                // Truncate span to fit
                let mut truncated = String::new();
                let mut used = 0;
                for ch in span.content.chars() {
                    let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
                    if used + cw > remaining_width {
                        break;
                    }
                    truncated.push(ch);
                    used += cw;
                }
                if !truncated.is_empty() {
                    spans.push(Span::styled(truncated, span.style));
                }
                break;
            }
        }

        lines.push(Line::from(spans));
    }

    lines
}

pub(super) struct ToolOutputTokenBadge {
    pub(super) label: String,
    pub(super) color: Color,
}

pub(super) fn tool_output_token_badge(content: &str) -> ToolOutputTokenBadge {
    let tokens = crate::util::estimate_tokens(content);
    let color = match crate::util::approx_tool_output_token_severity(tokens) {
        crate::util::ApproxTokenSeverity::Normal => rgb(118, 118, 118),
        crate::util::ApproxTokenSeverity::Warning => rgb(214, 184, 92),
        crate::util::ApproxTokenSeverity::Danger => rgb(224, 118, 118),
    };
    ToolOutputTokenBadge {
        label: crate::util::format_approx_token_count(tokens),
        color,
    }
}
