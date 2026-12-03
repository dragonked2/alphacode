//! System notices.
use super::*;

pub(super) fn prefer_width_stable_system_glyphs() -> bool {
    std::env::var("TERM_PROGRAM")
        .ok()
        .map(|value| value.eq_ignore_ascii_case("kitty"))
        .unwrap_or(false)
        || std::env::var("TERM")
            .ok()
            .map(|value| value.to_ascii_lowercase().contains("kitty"))
            .unwrap_or(false)
}

pub(super) fn width_stable_system_title<'a>(normal: &'a str, stable: &'a str) -> &'a str {
    if prefer_width_stable_system_glyphs() {
        stable
    } else {
        normal
    }
}

pub(super) fn normalize_system_content_for_display(content: &str) -> Cow<'_, str> {
    let sanitized = strip_ansi_escape_sequences(content);
    if !prefer_width_stable_system_glyphs() {
        return Cow::Owned(sanitized);
    }

    let normalized = sanitized
        .replace("⚡ ", "! ")
        .replace("⏳ ", "... ")
        .replace("⏰ ", "* ");
    Cow::Owned(normalized)
}

pub(super) fn render_single_line_system_notice(
    msg: &DisplayMessage,
    width: u16,
) -> Option<Vec<Line<'static>>> {
    let is_launch_hotkey_notice = msg.title.as_deref() == Some("Launch hotkeys");
    let is_update_divergence_notice = msg.content.starts_with("Update diverged. Press ")
        || msg.content.starts_with("Local and upstream have diverged");
    let is_cold_cache_notice = msg.content.starts_with("🧊 Prompt cache went cold");
    if !is_cold_cache_notice && !is_launch_hotkey_notice && !is_update_divergence_notice {
        return None;
    }

    let centered = markdown::center_code_blocks();
    let line_width = centered_wrap_width(width.saturating_sub(4), centered, 96);
    let display_content = normalize_system_content_for_display(&msg.content);
    let compact = display_content
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let line = Line::from(Span::styled(compact, system_message_color()));
    let mut lines = vec![super::super::truncate_line_with_ellipsis_to_width(
        &line, line_width,
    )];
    if centered {
        left_pad_lines_for_centered_mode(&mut lines, width);
    }
    for span in &mut lines[0].spans {
        span.style.fg = Some(system_message_color());
    }
    Some(lines)
}

/// Deserialized shape of the `/theme` listing payload (see
/// `commands_theme::ThemePreviewRow` for the emitting side).
#[derive(serde::Deserialize)]
pub(super) struct ThemePreviewPayload {
    pub(super) active: Option<String>,
    pub(super) rows: Vec<ThemePreviewRow>,
}

#[derive(serde::Deserialize)]
pub(super) struct ThemePreviewRow {
    pub(super) id: String,
    pub(super) dark: bool,
    pub(super) description: String,
    /// Representative colors for the preview bar, in display order.
    pub(super) swatch: Vec<(u8, u8, u8)>,
}

/// Render the `/theme` listing with a truecolor preview bar per theme.
///
/// The command pushes the listing as JSON with `title == THEME_PREVIEW_TITLE`;
/// regular system messages are forced to the system color, so this is the only
/// place real theme colors can reach the screen. Falls back to a plain-text
/// table (like the pre-preview listing) when the payload cannot be parsed,
/// e.g. a persisted message that predates the payload format.
pub(super) fn render_theme_preview(msg: &DisplayMessage, width: u16) -> Vec<Line<'static>> {
    let centered = markdown::center_code_blocks();
    let wrap_width = centered_wrap_width(width.saturating_sub(4), centered, 96);

    let Ok(payload) = serde_json::from_str::<ThemePreviewPayload>(&msg.content) else {
        // Unparseable (e.g. a persisted message from before the payload
        // format): degrade to the plaintext table at the system color, exactly
        // like any other system message, so the raw JSON never shows.
        let mut lines = render_plaintext_lines(&msg.content, wrap_width);
        for line in &mut lines {
            for span in &mut line.spans {
                span.style.fg = Some(system_message_color());
            }
        }
        return lines;
    };

    // Pad ids so the columns line up regardless of which themes are in the
    // catalog. The id column is the longest token on each row.
    let id_width = payload
        .rows
        .iter()
        .map(|row| row.id.width())
        .max()
        .unwrap_or(0);
    let mut lines = vec![Line::from(Span::styled(
        "Color themes (`/theme <name>`):",
        Style::default().fg(system_message_color()),
    ))];

    for row in &payload.rows {
        let marker = if payload.active.as_deref() == Some(row.id.as_str()) {
            "●"
        } else {
            " "
        };
        let mode = if row.dark { "dark" } else { "light" };

        // One solid bar per theme: two-cell blocks tinted with each swatch
        // color, so the terminal's own palette is never involved.
        let mut swatch_spans = Vec::new();
        for (r, g, b) in &row.swatch {
            swatch_spans.push(Span::styled(
                "██",
                Style::default().fg(Color::Rgb(*r, *g, *b)),
            ));
        }
        let bar: Line<'static> = Line::from(swatch_spans);

        let label = format!(
            "{marker} {:<id_width$}  {mode:<5}  ",
            row.id,
            id_width = id_width
        );
        let label_style = Style::default().fg(system_message_color());
        let mut spans = vec![Span::styled(label, label_style)];
        spans.extend(bar.spans);
        spans.push(Span::styled(format!("  {}", row.description), label_style));

        lines.push(super::super::truncate_line_with_ellipsis_to_width(
            &Line::from(spans),
            wrap_width,
        ));
    }

    lines.push(Line::from(""));
    match payload.active.as_deref() {
        Some(id) => lines.push(Line::from(Span::styled(
            format!("Active: {id}. `/theme off` restores Royal Gold."),
            Style::default().fg(system_message_color()),
        ))),
        None => lines.push(Line::from(Span::styled(
            "Active: Royal Gold. Per-role tweaks live in `/colors`.",
            Style::default().fg(system_message_color()),
        ))),
    }

    if centered {
        left_pad_lines_for_centered_mode(&mut lines, width);
    }
    lines
}

pub(crate) fn render_system_message(
    msg: &DisplayMessage,
    width: u16,
    _diff_mode: crate::config::DiffDisplayMode,
) -> Vec<Line<'static>> {
    if let Some(title) = msg.title.as_deref() {
        if title == "Reload" {
            return render_reload_system_message(msg, width);
        }
        if title == "Connection" {
            return render_connection_system_message(msg, width);
        }
        if title == THEME_PREVIEW_TITLE {
            return render_theme_preview(msg, width);
        }
    }

    if msg
        .content
        .starts_with("⚡ Server reload in progress - waiting for handoff")
        || msg.content.starts_with("⚡ Connection lost - retrying")
    {
        return render_connection_system_message(msg, width);
    }

    // Compact notices are transient status summaries. Keep them scannable and
    // prevent a narrow viewport from turning one notice into a paragraph.
    if let Some(lines) = render_single_line_system_notice(msg, width) {
        return lines;
    }

    if let Some(lines) = render_scheduled_session_message(msg, width) {
        return lines;
    }

    let centered = markdown::center_code_blocks();
    let wrap_width = centered_wrap_width(width.saturating_sub(4), centered, 96);
    let display_content = normalize_system_content_for_display(&msg.content);
    // Authored summaries that use markdown (bold/lists/headings/links) render as
    // markdown so they read cleanly. Plain status/help text keeps the original
    // line-oriented plaintext path, which preserves authored indentation and
    // wraps long lines to width: markdown parsing would otherwise strip leading
    // indentation and leave long paragraphs unwrapped (stretching edge to edge).
    // Either way, color is forced to the system color so output stays distinct.
    let mut lines = if content_has_markdown_formatting(&display_content) {
        // Keep single newlines as hard breaks rather than letting markdown
        // collapse them into one paragraph, then wrap to width so long lines
        // still respect the layout/gutters.
        let hard_broken = preserve_hard_line_breaks_for_markdown(&display_content);
        let rendered = markdown::render_markdown_with_width(&hard_broken, Some(wrap_width));
        markdown::wrap_lines(rendered, wrap_width)
    } else {
        render_plaintext_lines(&display_content, wrap_width)
    };
    if centered {
        left_pad_lines_for_centered_mode(&mut lines, width);
    }
    for line in &mut lines {
        for span in &mut line.spans {
            span.style.fg = Some(system_message_color());
        }
    }
    lines
}

/// Heuristic: does authored system content use markdown formatting that is
/// worth rendering (bold/italic, inline code, headings, lists, links,
/// blockquotes, fenced code, tables)?
///
/// Plain status/help text (no markdown) keeps the original plaintext path so
/// authored indentation is preserved and long lines wrap to width. We only opt
/// into markdown when a marker is actually present, which avoids regressing
/// indented/aligned output that markdown parsing would otherwise flatten.
pub(super) fn content_has_markdown_formatting(content: &str) -> bool {
    // Inline markers that can appear anywhere on a line.
    if content.contains("**")
        || content.contains("__")
        || content.contains('`')
        || content.contains("](")
    {
        return true;
    }
    // Block markers only count at the start of a (trimmed) line.
    content.lines().any(|line| {
        let trimmed = line.trim_start();
        trimmed.starts_with("# ")
            || trimmed.starts_with("## ")
            || trimmed.starts_with("### ")
            || trimmed.starts_with("- ")
            || trimmed.starts_with("* ")
            || trimmed.starts_with("+ ")
            || trimmed.starts_with("> ")
            || trimmed.starts_with("```")
            || trimmed.starts_with("~~~")
            || trimmed.starts_with('|')
            || trimmed.split_once('.').is_some_and(|(num, rest)| {
                !num.is_empty() && num.chars().all(|c| c.is_ascii_digit()) && rest.starts_with(' ')
            })
    })
}

/// Convert single newlines in authored system content into markdown hard line
/// breaks (a trailing `  ` before the newline) so the renderer keeps each
/// source line on its own row instead of reflowing them into one paragraph.
///
/// Blank-line paragraph boundaries are left untouched, and lines that already
/// belong to block constructs (list items, headings, fenced code, blockquotes,
/// tables) are not given a hard break since markdown already breaks on them.
pub(super) fn preserve_hard_line_breaks_for_markdown(content: &str) -> Cow<'_, str> {
    if !content.contains('\n') {
        return Cow::Borrowed(content);
    }

    let lines: Vec<&str> = content.split('\n').collect();
    let mut out = String::with_capacity(content.len() + lines.len() * 2);
    let mut in_fence = false;
    for (idx, line) in lines.iter().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
        }
        out.push_str(line);

        let is_last = idx + 1 == lines.len();
        if is_last {
            continue;
        }
        let next = lines[idx + 1];
        let next_trimmed = next.trim_start();
        // Don't touch paragraph breaks (blank line follows), fenced code, or the
        // current/next line being a markdown block construct that already forces
        // its own line.
        let current_blank = line.trim().is_empty();
        let next_blank = next.trim().is_empty();
        let next_is_block = next_trimmed.starts_with('#')
            || next_trimmed.starts_with("- ")
            || next_trimmed.starts_with("* ")
            || next_trimmed.starts_with("+ ")
            || next_trimmed.starts_with("> ")
            || next_trimmed.starts_with('|')
            || next_trimmed
                .split_once('.')
                .is_some_and(|(num, _)| !num.is_empty() && num.chars().all(|c| c.is_ascii_digit()));
        if in_fence || current_blank || next_blank || next_is_block {
            out.push('\n');
        } else {
            // Hard break: two trailing spaces before the newline.
            out.push_str("  \n");
        }
    }
    Cow::Owned(out)
}
