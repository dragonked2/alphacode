//! Session facts.
use super::*;

/// Draw the pinned context meter below the input. Elastic mode also
/// reserves the right edge for its countdown.
pub(in crate::alphacode_tui::tui::ui) fn draw_overscroll_status(
    frame: &mut Frame,
    app: &dyn TuiState,
    data: &crate::alphacode_tui::tui::info_widget::InfoWidgetData,
    area: Rect,
) {
    if area.height == 0 || area.width == 0 {
        return;
    }

    let sep = || Span::styled(" · ", Style::default().fg(dim_color()));

    // The countdown is the priority affordance: it explains the line exists and
    // is going away. Build it first so it always gets space on the right edge.
    let countdown: Option<Span> = app.chat_overscroll_remaining().map(|secs| {
        Span::styled(
            format!("(overscroll {:.1})", secs.max(0.0)),
            Style::default().fg(muted_text_color()).italic(),
        )
    });

    let mut spans: Vec<Span> = Vec::new();

    // Put the meter first when pinned so long model names cannot clip it.
    let usage = overscroll_context_usage(data);
    if countdown.is_none()
        && let Some((used, limit)) = usage
    {
        let width = usize::from(area.width);
        let cells = width.saturating_sub(5).min(10);
        spans.extend(overscroll_context_bar(used, limit, cells));
        if width >= 48 {
            spans.push(Span::styled(
                format!(
                    "  {}{}/{}",
                    if data.observed_context_tokens.is_none() {
                        "≈"
                    } else {
                        ""
                    },
                    overscroll_format_tokens(used),
                    overscroll_format_tokens(limit)
                ),
                Style::default().fg(muted_text_color()),
            ));
        }
        if width < 20 {
            frame.render_widget(Paragraph::new(Line::from(spans)), area);
            return;
        }
    }

    if countdown.is_none() && usage.is_none() {
        if let Some(label) = context_without_meter(data, area.width) {
            spans.push(Span::styled(label, Style::default().fg(muted_text_color())));
        }
    }

    // Model
    let model = data
        .model
        .clone()
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| app.provider_model());
    if !model.is_empty() && !overscroll_is_placeholder(&model) {
        if !spans.is_empty() {
            spans.push(sep());
        }
        spans.push(Span::styled(
            session_facts::pretty_model(&model),
            Style::default().fg(user_color()).bold(),
        ));
        // Reasoning level shown inline next to the model, e.g. " high".
        if let Some(effort) = data
            .reasoning_effort
            .as_deref()
            .and_then(overscroll_short_reasoning)
        {
            spans.push(Span::styled(
                format!(" {}", effort),
                Style::default().fg(muted_text_color()),
            ));
        }
    }

    // Provider
    let provider = data
        .provider_name
        .clone()
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| app.provider_name());
    if !provider.is_empty() && !overscroll_is_runtime_placeholder(&provider) {
        if !spans.is_empty() {
            spans.push(sep());
        }
        spans.push(Span::styled(
            overscroll_provider_display(&provider),
            Style::default().fg(info_color()),
        ));
    }

    // Access method (auth)
    if let Some((label, color)) = overscroll_auth_label(data.auth_method) {
        if !spans.is_empty() {
            spans.push(sep());
        }
        spans.push(Span::styled(label.to_string(), Style::default().fg(color)));
    }

    // Context usage as a rounded bar
    if countdown.is_some()
        && let Some((used, limit)) = usage
    {
        if !spans.is_empty() {
            spans.push(sep());
        }
        spans.push(Span::styled(
            format!(
                "{}/{} ",
                overscroll_format_tokens(used),
                overscroll_format_tokens(limit)
            ),
            Style::default().fg(muted_text_color()),
        ));
        spans.extend(overscroll_context_bar(used, limit, 10));
    }

    // Working directory last, shown as a home-relative path, with the git
    // branch alongside when available.
    if let Some(dir) = app.working_dir().and_then(|d| overscroll_dir_label(&d)) {
        if !spans.is_empty() {
            spans.push(sep());
        }
        spans.push(Span::styled(" ", Style::default().fg(info_color())));
        spans.push(Span::styled(dir, Style::default().fg(muted_text_color())));
        if let Some(branch) = overscroll_git_branch(data) {
            spans.push(Span::styled(
                format!("  {branch}"),
                Style::default().fg(success_color()),
            ));
        }
    }

    let total_width = area.width as usize;

    // No countdown active: just render the info line (centered or not) as before.
    let Some(countdown) = countdown else {
        // Pin token totals and cost only when the context meter and model
        // still have space. Never clip a dollar amount into a different value.
        if total_width >= 64
            && let Some(stats) = right_fact_session_stats(app, data)
            && total_width >= usize::from(stats.width) + 48
        {
            if !spans.is_empty() {
                spans =
                    overscroll_truncate_spans(spans, total_width - usize::from(stats.width) - 3);
                spans.push(sep());
            }
            spans.extend(stats.spans);
        } else {
            spans = overscroll_truncate_spans(spans, total_width);
        }
        let line = Line::from(spans);
        let aligned_line = if app.centered_mode() {
            line.alignment(Alignment::Center)
        } else {
            line
        };
        frame.render_widget(Paragraph::new(aligned_line), area);
        return;
    };

    let countdown_width = unicode_width::UnicodeWidthStr::width(countdown.content.as_ref());

    // Tight width: if there is not even room for the countdown plus a single
    // space of breathing room, drop the info entirely and just show the
    // countdown (truncated as a last resort). The affordance survives.
    if total_width <= countdown_width + 1 {
        let countdown_line = Line::from(overscroll_truncate_spans(vec![countdown], total_width))
            .alignment(Alignment::Right);
        frame.render_widget(Paragraph::new(countdown_line), area);
        return;
    }

    // Reserve the countdown on the right; the info line gets the rest and is
    // truncated to fit so the two never collide.
    let gap = 1u16;
    let right_w = countdown_width as u16;
    let left_w = area.width.saturating_sub(right_w);
    let left_area = Rect {
        width: left_w.saturating_sub(gap),
        ..area
    };
    let right_area = Rect {
        x: area.x + left_w,
        width: right_w,
        ..area
    };

    if !spans.is_empty() {
        let avail = left_area.width as usize;
        let info_line = Line::from(overscroll_truncate_spans(spans, avail));
        let info_line = if app.centered_mode() {
            info_line.alignment(Alignment::Center)
        } else {
            info_line
        };
        frame.render_widget(Paragraph::new(info_line), left_area);
    }

    let countdown_line = Line::from(vec![countdown]).alignment(Alignment::Right);
    frame.render_widget(Paragraph::new(countdown_line), right_area);
}

/// Truncate a list of spans to at most `max_width` display columns, appending a
/// single-cell ellipsis when content is dropped. Preserves per-span styling.
pub(super) fn overscroll_truncate_spans(
    spans: Vec<Span<'static>>,
    max_width: usize,
) -> Vec<Span<'static>> {
    let line = Line::from(spans);
    if line.width() <= max_width {
        return line.spans;
    }
    let mut truncated =
        crate::alphacode_tui_render::truncate_line_with_ellipsis_to_width(&line, max_width);
    if let Some(ellipsis) = truncated.spans.last_mut() {
        ellipsis.style = Style::default().fg(dim_color());
    }
    truncated.spans
}

/// Format a working dir path home-relative (~/foo/bar), keeping the last 2 segments.
/// Compact git branch label for the status line and fact stack. Truncated so
/// long branch names cannot crowd out the other facts.
pub(super) fn overscroll_git_branch(
    data: &crate::alphacode_tui::tui::info_widget::InfoWidgetData,
) -> Option<String> {
    let branch = data.git_info.as_ref()?.branch.trim();
    if branch.is_empty() {
        return None;
    }
    Some(crate::alphacode_tui_render::single_line_label(branch, 24))
}

pub(super) fn overscroll_dir_label(path: &str) -> Option<String> {
    session_facts::dir_label_short(path)
}

/// Placeholder header strings used during remote startup; not real model names.
pub(super) fn overscroll_is_placeholder(model: &str) -> bool {
    let m = model.trim().to_ascii_lowercase();
    m.starts_with("connecting")
        || m.starts_with("loading")
        || m == "connected"
        || m.contains("connecting to server")
}

/// Inert runtime provider labels (remote/replay/test-harness) shown before the
/// real provider name is known; not real provider names.
pub(super) fn overscroll_is_runtime_placeholder(provider: &str) -> bool {
    matches!(
        provider.trim().to_ascii_lowercase().as_str(),
        "remote" | "replay" | "test-harness"
    )
}

pub(crate) fn overscroll_provider_display(provider: &str) -> String {
    match provider.to_ascii_lowercase().as_str() {
        // Keep provider labels credential-neutral: the adjacent auth chip
        // (`overscroll_auth_label`) reports OAuth vs API key from the canonical
        // credential resolution. Baking a credential into the provider name
        // used to produce contradictions like "Claude OAuth · API key" when
        // the Anthropic route was pinned to the API key.
        "claude" => "Claude".to_string(),
        "anthropic" => "Anthropic".to_string(),
        "openai" => "OpenAI".to_string(),
        "openrouter" => "OpenRouter".to_string(),
        "opencode" => "OpenCode".to_string(),
        "gemini" => "Gemini".to_string(),
        "copilot" => "GitHub Copilot".to_string(),
        "cursor" => "Cursor".to_string(),
        "bedrock" => "AWS Bedrock".to_string(),
        "antigravity" => "Antigravity".to_string(),
        _ => provider.to_string(),
    }
}

pub(super) fn overscroll_auth_label(
    method: crate::alphacode_tui::tui::info_widget::AuthMethod,
) -> Option<(&'static str, Color)> {
    use crate::alphacode_tui::tui::info_widget::AuthMethod;
    match method {
        AuthMethod::Unknown => None,
        AuthMethod::ApiKey | AuthMethod::AnthropicApiKey | AuthMethod::OpenAIApiKey => {
            Some(("API key", muted_text_color()))
        }
        AuthMethod::OpenRouterApiKey | AuthMethod::OpenCodeApiKey => {
            Some(("API key", info_color()))
        }
        // All OAuth flows share one accent: the provider name right next to the
        // chip already carries the brand identity, so per-provider hues here
        // just read as noise against the rest of the chrome.
        AuthMethod::AnthropicOAuth
        | AuthMethod::OpenAIOAuth
        | AuthMethod::CopilotOAuth
        | AuthMethod::GeminiOAuth => Some(("OAuth", accent_color())),
    }
}

pub(super) fn overscroll_short_reasoning(effort: &str) -> Option<&str> {
    let effort = effort.trim();
    if effort.is_empty() {
        return None;
    }
    Some(match effort {
        "max" => "max",
        "xhigh" => "xhigh",
        "high" => "high",
        "medium" => "medium",
        "low" => "low",
        "none" => "none",
        other => other,
    })
}

pub(super) fn overscroll_context_usage(
    data: &crate::alphacode_tui::tui::info_widget::InfoWidgetData,
) -> Option<(usize, usize)> {
    use crate::alphacode_tui::tui::info_widget::ContextReading;
    let used_tokens = match data.context_reading()? {
        ContextReading::Reported(value) | ContextReading::Estimated(value) => value,
        ContextReading::Updating => return None,
    };
    let limit = crate::alphacode_tui::tui::known_context_limit(data.context_limit)?;
    Some((used_tokens, limit))
}

/// Preserve the reading without inventing a percentage for unknown limits.
fn context_without_meter(
    data: &crate::alphacode_tui::tui::info_widget::InfoWidgetData,
    width: u16,
) -> Option<String> {
    use crate::alphacode_tui::tui::info_widget::ContextReading;
    let label = if width < 20 { "Ctx" } else { "Context" };
    match data.context_reading()? {
        ContextReading::Updating if width < 20 => Some("Ctx …".into()),
        ContextReading::Updating => Some("Context updating".into()),
        ContextReading::Estimated(value) => {
            Some(format!("{label} ≈{}", overscroll_format_tokens(value)))
        }
        ContextReading::Reported(value) => {
            Some(format!("{label} {}", overscroll_format_tokens(value)))
        }
    }
}

/// Format a token count compactly: 1234 -> "1.2k", 200000 -> "200k",
/// 1_500_000 -> "1.5M", 2_000_000 -> "2M" (whole millions drop the decimal).
pub(super) fn overscroll_format_tokens(tokens: usize) -> String {
    if tokens >= 1_000_000 {
        let millions = tokens as f64 / 1_000_000.0;
        if millions.fract() == 0.0 {
            format!("{}M", millions as u64)
        } else {
            format!("{:.1}M", millions)
        }
    } else if tokens >= 10_000 {
        format!("{}k", tokens / 1000)
    } else if tokens >= 1_000 {
        format!("{:.1}k", tokens as f64 / 1000.0)
    } else {
        tokens.to_string()
    }
}

/// Render a compact rounded progress bar (◖████░░◗) plus a percentage label.
pub(super) fn overscroll_context_bar(
    used: usize,
    limit: usize,
    cells: usize,
) -> Vec<Span<'static>> {
    let limit = limit.max(1);
    let ratio = (used as f64 / limit as f64).clamp(0.0, 1.0);
    let pct = (ratio * 100.0).round() as u16;
    let filled = (ratio * cells as f64).round() as usize;
    let filled = filled.min(cells);

    // Thresholds match the info widget usage bar: the meter reddens as the
    // remaining context shrinks, and the track sits on the shared border role.
    let left_pct = 100u16.saturating_sub(pct);
    let fill_color = if left_pct <= 20 {
        error_color()
    } else if left_pct <= 50 {
        warning_color()
    } else {
        success_color()
    };
    let track_color = border_color();

    let mut spans = Vec::with_capacity(3);
    // Slim segmented pill (▰ filled / ▱ empty) reads thinner than full blocks.
    spans.push(Span::styled(
        "▰".repeat(filled),
        Style::default().fg(fill_color),
    ));
    spans.push(Span::styled(
        "▱".repeat(cells.saturating_sub(filled)),
        Style::default().fg(track_color),
    ));
    spans.push(Span::styled(
        format!(" {}%", pct),
        Style::default().fg(fill_color).bold(),
    ));
    spans
}

pub(super) const RIGHT_FACT_CONTEXT_CELLS: usize = 6;

pub(super) const RIGHT_FACT_GAP: u16 = 2;

pub(super) const RIGHT_FACT_PAD: u16 = 1;

pub(super) const RIGHT_FACT_TRANSCRIPT_ROWS: u16 = 4;

/// Maximum number of rows the compact session-fact stack may occupy, and the
/// budget [`right_fact_lines`] sizes itself against.
///
/// The stack ships up to five facts, but a three-row scan block is the most the
/// transcript tail can spare, so exactly [`RIGHT_FACT_ROWS`] lines are
/// rendered. One row is reserved for the session token/cost fact (see
/// `right_fact_lines`); the remaining three are available to the descriptive
/// facts and are claimed in priority order.
pub(super) const RIGHT_FACT_ROWS: usize = 4;

pub(super) fn right_fact_neutral_style() -> Style {
    Style::default().fg(muted_text_color())
}

#[derive(Clone)]
pub(crate) struct RightFactLine {
    pub(super) spans: Vec<Span<'static>>,
    pub(super) width: u16,
}

impl RightFactLine {
    pub(super) fn new(spans: Vec<Span<'static>>) -> Option<Self> {
        use unicode_width::UnicodeWidthStr;
        let width: usize = spans.iter().map(|span| span.content.width()).sum();
        let width = u16::try_from(width).ok()?;
        (width > 0).then_some(Self { spans, width })
    }
}

#[derive(Clone)]
pub(crate) struct RightFactPlacement {
    pub(super) line: RightFactLine,
    pub(super) area: Rect,
}

/// Draw session facts as a bottom-anchored stack in otherwise unused cells on
/// the right side of the composer chrome. When chrome rows are occupied, the
/// stack may climb into at most the last few transcript rows, but only where
/// the final rendered buffer has a genuinely blank suffix. It never reflows or
/// overwrites transcript, status, notification, inline UI, or input content.
pub(in crate::alphacode_tui::tui::ui) fn draw_right_fact_stack(
    frame: &mut Frame,
    app: &dyn TuiState,
    data: &crate::alphacode_tui::tui::info_widget::InfoWidgetData,
    messages_area: Rect,
    input_area: Rect,
    transcript_scrollbar_visible: bool,
    input_cursor: Option<Position>,
) {
    // The legacy overscroll row owns these same facts while it is visible.
    // Standing down here avoids duplicates and keeps its elastic reveal from
    // changing transcript-tail overlays mid-gesture. Users with overscroll off
    // get the compact stack continuously.
    if app.chat_overscroll_active() || input_area.width == 0 || input_area.height == 0 {
        return;
    }

    // The framed composer's outer rows/columns are border chrome; facts
    // composite onto the inner text area so they can never sit on a border.
    let input_area = composer_inner_area(input_area);

    let lines = right_fact_lines(app, data);
    if lines.is_empty() {
        return;
    }

    // Never composite into a live transcript while a turn is processing. Its
    // tail changes every frame, so even collision-safe facts could appear to
    // jump as streaming rows arrive. Chrome rows remain available.
    let transcript_rows = if app.auto_scroll_paused() || app.is_processing() {
        0
    } else {
        RIGHT_FACT_TRANSCRIPT_ROWS.min(messages_area.height)
    };
    let top = if app.composer_at_top() {
        input_area.y
    } else {
        messages_area.bottom().saturating_sub(transcript_rows)
    };
    let bottom = input_area.bottom();
    if top >= bottom {
        return;
    }

    let placements = {
        let buffer = frame.buffer_mut();
        right_fact_placements(
            buffer,
            lines,
            top,
            bottom,
            input_area.x,
            input_area.right(),
            messages_area,
            transcript_scrollbar_visible,
            input_cursor,
        )
    };

    for placement in placements {
        frame.render_widget(
            Paragraph::new(Line::from(placement.line.spans)),
            placement.area,
        );
    }
}

/// Build fact rows in their visual top-to-bottom order: provider/auth, model,
/// directory, then context usage. Placement walks this list in reverse so the
/// context row is anchored nearest the input whenever space permits.
pub(super) fn right_fact_lines(
    app: &dyn TuiState,
    data: &crate::alphacode_tui::tui::info_widget::InfoWidgetData,
) -> Vec<RightFactLine> {
    let sep = || Span::styled(" · ", right_fact_neutral_style());
    let mut lines = Vec::with_capacity(4);

    let mut access = Vec::new();
    let provider = data
        .provider_name
        .clone()
        .filter(|provider| !provider.trim().is_empty())
        .unwrap_or_else(|| app.provider_name());
    let mut provider_label = String::new();
    if !provider.is_empty() && !overscroll_is_runtime_placeholder(&provider) {
        provider_label = overscroll_provider_display(&provider);
        access.push(Span::styled(
            provider_label.clone(),
            right_fact_neutral_style(),
        ));
    }
    let mut access_has_auth = false;
    if let Some((label, _)) = overscroll_auth_label(data.auth_method) {
        if !access.is_empty() {
            access.push(sep());
        }
        access_has_auth = true;
        access.push(Span::styled(label.to_string(), right_fact_neutral_style()));
    }
    let mut access_line = RightFactLine::new(access);

    let model = data
        .model
        .clone()
        .filter(|model| !model.trim().is_empty())
        .unwrap_or_else(|| app.provider_model());
    let mut model_line = None;
    if !model.is_empty() && !overscroll_is_placeholder(&model) {
        let model_label = session_facts::pretty_model(&model);
        // A route whose name restates the tier repeats one fact on two
        // rows: the free route's provider reads "GraphRouter" while its
        // model reads "Free", and the stack showed both, stacked. When one
        // label wholly contains the other and the access row carries no
        // auth chip of its own, keep only the more informative label.
        let mut suppress_model = false;
        if !access_has_auth && !provider_label.is_empty() {
            let provider_text = provider_label.to_lowercase();
            let model_text = model_label.to_lowercase();
            if model_text.contains(&provider_text) || provider_text.contains(&model_text) {
                if provider_label.len() <= model_label.len() {
                    access_line = None;
                } else {
                    suppress_model = true;
                }
            }
        }
        if !suppress_model {
            let mut spans = vec![Span::styled(model_label, right_fact_neutral_style())];
            if let Some(effort) = data
                .reasoning_effort
                .as_deref()
                .and_then(overscroll_short_reasoning)
            {
                spans.push(Span::styled(
                    format!(" {effort}"),
                    right_fact_neutral_style(),
                ));
            }
            model_line = RightFactLine::new(spans);
        }
    }
    if let Some(line) = access_line {
        lines.push(line);
    }
    if let Some(line) = model_line {
        lines.push(line);
    }

    if let Some(dir) = app
        .working_dir()
        .and_then(|path| overscroll_dir_label(&path))
    {
        let mut spans = vec![Span::styled(dir, right_fact_neutral_style())];
        if let Some(branch) = overscroll_git_branch(data) {
            spans.push(Span::styled(
                format!("  {branch}"),
                right_fact_neutral_style(),
            ));
        }
        if let Some(line) = RightFactLine::new(spans) {
            lines.push(line);
        }
    }

    // Context usage is the lowest-priority descriptive fact, and one row of the
    // budget is reserved for the session token/cost fact below. When the higher
    // priority facts already claim every descriptive row (provider+auth, model
    // and directory all present), context steps aside rather than crowding cost
    // out of the stack. It remains visible on the context-usage widget and in
    // the header, so nothing is lost.
    let session_stats = right_fact_session_stats(app, data);
    let context_has_budget = lines.len() + 1 < RIGHT_FACT_ROWS || session_stats.is_none();
    if context_has_budget && let Some((used, limit)) = overscroll_context_usage(data) {
        let mut spans = vec![Span::styled(
            format!(
                "{}/{} ",
                overscroll_format_tokens(used),
                overscroll_format_tokens(limit)
            ),
            right_fact_neutral_style(),
        )];
        spans.extend(overscroll_context_bar(
            used,
            limit,
            RIGHT_FACT_CONTEXT_CELLS,
        ));
        if let Some(line) = RightFactLine::new(spans) {
            lines.push(line);
        }
    }

    // Session token/cost fact. This row is *reserved*: it is the only surface
    // that reports session cost and token totals once a transcript exists, because
    // the idle status line below the composer is only drawn while the session is
    // idle with no conversation. Gating it on a spare 5th slot (`lines.len() < 4`)
    // made it dead whenever provider+auth occupied a row, which is the common
    // case — the stack filled with provider · model · directory · context and the
    // cost silently disappeared for the rest of the session. The stack therefore
    // budgets [`RIGHT_FACT_ROWS`] rows: at most three descriptive facts plus this
    // one. Context usage is the fact dropped when all four claimants are present.
    if lines.len() < RIGHT_FACT_ROWS {
        lines.extend(session_stats);
    }

    lines
}

/// Session token + estimated cost fact for the compact stack. Like the other
/// facts it stays neutral gray (only the context meter is colored).
pub(super) fn right_fact_session_stats(
    app: &dyn TuiState,
    data: &super::super::info_widget::InfoWidgetData,
) -> Option<RightFactLine> {
    let (total_in, total_out) = app.total_session_tokens()?;
    if total_in == 0 && total_out == 0 {
        return None;
    }
    let mut spans = vec![Span::styled(
        format!(
            "⌁ ↑{} ↓{}",
            overscroll_format_tokens(usize::try_from(total_in).unwrap_or(0)),
            overscroll_format_tokens(usize::try_from(total_out).unwrap_or(0)),
        ),
        right_fact_neutral_style(),
    )];
    // Dollar figure. A metered transport reports what it actually billed; a
    // free-tier or subscription transport has no per-token price, so it reports
    // the notional value of its tokens at the UI reference rate rather than a dead
    // `$0.00` or nothing at all. This is the same convention the idle status line
    // and the usage widget already use (`info_widget::format_token_value_usd`), so
    // the three surfaces cannot disagree.
    let dollars = data
        .usage_info
        .as_ref()
        .filter(|info| info.available)
        .map(|info| {
            if matches!(
                info.provider,
                super::super::info_widget::UsageProvider::CostBased
            ) && info.total_cost > 0.0
            {
                format!("${:.2}", info.total_cost)
            } else {
                format!(
                    "est. {}",
                    super::super::info_widget::format_token_value_usd(
                        total_in.saturating_add(total_out)
                    )
                )
            }
        });
    if let Some(dollars) = dollars {
        spans.push(Span::styled(
            format!(" · {dollars}"),
            right_fact_neutral_style(),
        ));
    }
    RightFactLine::new(spans)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn right_fact_placements(
    buffer: &ratatui::buffer::Buffer,
    lines: Vec<RightFactLine>,
    top: u16,
    bottom: u16,
    left: u16,
    right: u16,
    messages_area: Rect,
    transcript_scrollbar_visible: bool,
    protected_position: Option<Position>,
) -> Vec<RightFactPlacement> {
    if top >= bottom || left >= right || lines.is_empty() {
        return Vec::new();
    }

    let Ok(block_height) = u16::try_from(lines.len()) else {
        return Vec::new();
    };
    if bottom.saturating_sub(top) < block_height {
        return Vec::new();
    }

    // Facts are one visual object. Probe complete consecutive blocks from the
    // bottom upward; if any row collides, move the entire stack rather than
    // skipping that row and letting unrelated content split the facts apart.
    let mut block_bottom = bottom;
    loop {
        let Some(block_top) = block_bottom.checked_sub(block_height) else {
            return Vec::new();
        };
        if block_top < top {
            return Vec::new();
        }

        let areas = lines
            .iter()
            .enumerate()
            .map(|(index, line)| {
                let row = block_top + index as u16;
                right_fact_area_on_row(
                    buffer,
                    line,
                    row,
                    left,
                    right,
                    messages_area,
                    transcript_scrollbar_visible,
                    protected_position,
                )
            })
            .collect::<Option<Vec<_>>>();
        if let Some(areas) = areas {
            return lines
                .into_iter()
                .zip(areas)
                .map(|(line, area)| RightFactPlacement { line, area })
                .collect();
        }

        if block_top == top {
            return Vec::new();
        }
        block_bottom = block_bottom.saturating_sub(1);
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn right_fact_area_on_row(
    buffer: &ratatui::buffer::Buffer,
    line: &RightFactLine,
    row: u16,
    left: u16,
    right: u16,
    messages_area: Rect,
    transcript_scrollbar_visible: bool,
    protected_position: Option<Position>,
) -> Option<Rect> {
    let row_right =
        if transcript_scrollbar_visible && row >= messages_area.y && row < messages_area.bottom() {
            right.saturating_sub(1)
        } else {
            right
        };

    let required = line
        .width
        .saturating_add(RIGHT_FACT_GAP)
        .saturating_add(RIGHT_FACT_PAD);
    if row_right.saturating_sub(left) < required {
        return None;
    }

    let fact_right = row_right.saturating_sub(RIGHT_FACT_PAD);
    let fact_left = fact_right.saturating_sub(line.width);
    let probe_left = fact_left.saturating_sub(RIGHT_FACT_GAP);
    let status_background = status_row_background();
    if probe_left < left
        || !(probe_left..row_right).all(|x| {
            protected_position != Some(Position::new(x, row))
                && right_fact_cell_is_blank(&buffer[(x, row)], status_background)
        })
    {
        return None;
    }

    Some(Rect::new(fact_left, row, line.width, 1))
}

// Background `draw_status` paints across its whole row as a visual separator
/// between the status line and the transcript above. It is decoration this app
/// owns, not content, so the session-fact stack may composite over it - hence the
/// single named exemption instead of relaxing the "styled blank is occupied"
/// rule generally. Hoisted here so the fill and the exemption cannot drift
/// apart.
pub(super) fn status_row_background() -> Color {
    crate::alphacode_tui_style::theme::tool_bg_color()
}

pub(crate) fn right_fact_cell_is_blank(
    cell: &ratatui::buffer::Cell,
    status_background: Color,
) -> bool {
    cell.symbol().trim().is_empty()
        && (cell.bg == Color::Reset || cell.bg == status_background)
        && cell.modifier.is_empty()
        && cell.diff_option != ratatui::buffer::CellDiffOption::Skip
}

#[cfg(test)]
mod compact_status_regressions {
    use super::*;

    #[test]
    fn compact_status_preserves_joined_emoji_and_marks_overflow() {
        let style = Style::default().fg(Color::Green);
        let spans = overscroll_truncate_spans(vec![Span::styled("A👩‍💻XY", style)], 4);
        let line = Line::from(spans);
        assert_eq!(crate::alphacode_tui_render::line_plain_text(&line), "A👩‍💻…");
        assert_eq!(line.width(), 4);
        assert_eq!(line.spans[0].style, style);
    }

    #[test]
    fn preview_strips_terminal_controls_before_measuring() {
        assert_eq!(
            truncate_preview("\x1b[31mready\x1b[0m\nnow", 30),
            "ready now"
        );
        assert_eq!(truncate_preview("anything", 0), "");
    }
}
