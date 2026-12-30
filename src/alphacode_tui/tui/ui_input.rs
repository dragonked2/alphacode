use super::inline_interactive_ui::format_elapsed;
use super::selection_highlight::{highlight_line_selection, highlight_line_selection_ranges};
use super::tools_ui;
use super::tools_ui::{get_tool_activity_detail, summarize_batch_running_tools_compact};
use super::visual_debug::FrameCaptureBuilder;
use super::{
    ProcessingStatus, TuiState, accent_color, ai_color, animated_tool_color, asap_color,
    border_color, dim_color, error_color, info_color, muted_text_color, queued_color,
    rainbow_prompt_color, success_color, user_color, warning_color,
};
use crate::alphacode_tui::message::ConnectionPhase;
use crate::alphacode_tui::tui::app;
use crate::alphacode_tui::tui::brand_ux::BrandTheme;
use crate::alphacode_tui::tui::color_support::rgb;
use crate::alphacode_tui::tui::composer_token;
use crate::alphacode_tui::tui::detect_kv_cache_problem;
use crate::alphacode_tui::tui::info_widget::occasional_status_tip;
use crate::alphacode_tui::tui::layout_utils;
use crate::alphacode_tui::tui::session_facts;
use ratatui::{prelude::*, style::Modifier, widgets::Paragraph};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

#[path = "ui_composer_chrome.rs"]
mod composer_chrome;

fn shell_mode_color() -> Color {
    success_color()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ComposerMode {
    Chat,
    SlashCommand,
    ShellLocal,
    ShellRemote,
}

impl ComposerMode {
    fn is_shell(self) -> bool {
        matches!(self, Self::ShellLocal | Self::ShellRemote)
    }
}

fn composer_mode(input: &str, is_remote_mode: bool) -> ComposerMode {
    if app::extract_input_shell_command(input).is_some() {
        if is_remote_mode {
            ComposerMode::ShellRemote
        } else {
            ComposerMode::ShellLocal
        }
    } else if composer_token::slash_token(input)
        .is_some_and(|token| !composer_token::is_path_like_token(token))
    {
        ComposerMode::SlashCommand
    } else {
        ComposerMode::Chat
    }
}

fn shell_mode_hint(mode: ComposerMode) -> Option<&'static str> {
    match mode {
        ComposerMode::ShellLocal => {
            Some("  \u{2699} Shell mode \u{00b7} Enter runs this command on your machine")
        }
        ComposerMode::ShellRemote => {
            Some("  \u{2699} Shell mode \u{00b7} Enter runs this command on the connected server")
        }
        _ => None,
    }
}

fn compact_shell_mode_hint(mode: ComposerMode) -> Option<&'static str> {
    match mode {
        ComposerMode::ShellLocal => Some("  \u{2699} Local · Enter runs here"),
        ComposerMode::ShellRemote => Some("  \u{2699} Server · Enter runs there"),
        _ => None,
    }
}

/// Rounded-frame chrome for the composer: one border row above and below the
/// text rows (`COMPOSER_FRAME_ROWS`), one border column on each side
/// (`COMPOSER_FRAME_COLS`). The frame's row budget is reserved at layout time
/// and every screen-space reader — click hit-testing, copy-selection mapping,
/// cursor painting — derives text geometry from [`composer_inner_area`] so
/// none of them can drift apart from the drawing code.
pub(crate) const COMPOSER_FRAME_ROWS: u16 = 2;
pub(crate) const COMPOSER_FRAME_COLS: u16 = 2;

/// Interior rect of the framed composer: the rounded border owns the outer
/// rows and columns. Degenerate sizes collapse to a zero-area rect, which
/// makes `draw_input` fall through to its usual no-op.
pub(crate) fn composer_inner_area(area: Rect) -> Rect {
    Rect {
        x: area.x.saturating_add(1),
        y: area.y.saturating_add(1),
        width: area.width.saturating_sub(COMPOSER_FRAME_COLS),
        height: area.height.saturating_sub(COMPOSER_FRAME_ROWS),
    }
}

/// Rounded-frame chrome for the composer.
///
/// Use the border to indicate focus or an active turn.
fn composer_frame_block(busy: bool, focused: bool) -> ratatui::widgets::Block<'static> {
    use ratatui::widgets::Block;

    let border = if focused {
        BrandTheme::accent()
    } else if busy {
        BrandTheme::info()
    } else {
        border_color()
    };
    Block::default()
        .borders(ratatui::widgets::Borders::ALL)
        .border_type(crate::alphacode_tui_style::Radius::Card.to_border_type())
        .border_style(Style::default().fg(border))
}

/// Prepare a transient status string for rendering inside the TUI.
///
/// Two jobs, both of them load-bearing:
///
/// 1. **Strip terminal escapes.** Ratatui writes cell symbols verbatim; it has
///    no SGR parser. Any escape sequence that reaches a `Span` is displayed as
///    the literal characters `ESC [ 3 8 ; 2 ; …`, which is how a raw-ANSI
///    status notice once printed `ESC[38;2;90;200;130mPasted 12 lines…` into
///    the status line. Stripping here makes the class of bug impossible rather
///    than fixing one call site at a time.
/// 2. **Collapse zero-width formatting characters.** A variation selector
///    changes the glyph the terminal picks and can invalidate ratatui's cell
///    width cache mid-frame, producing a one-frame flicker. `⚠️` (U+26A0
///    U+FE0F) is normalized to bare `⚠`, which is what the TUI renders
///    everywhere else.
///
/// The result also has newlines folded to spaces: notices live on a single
/// status row, and an embedded `\n` would silently clip the rest of the text.
fn normalize_repaint_sensitive_notice_text(text: &str) -> String {
    crate::alphacode_tui_render::single_line_text(text).replace("⚠️", "⚠")
}

pub(super) fn input_hint_line_height(app: &dyn TuiState) -> u16 {
    // Command suggestions render as an overlay (see
    // `draw_command_suggestions_overlay`) and intentionally reserve no layout
    // height: opening the palette must not move the transcript or footer.
    if command_suggestions_active(app, &app.command_suggestions()) {
        return 0;
    }
    let mode = composer_mode(app.input(), app.is_remote_mode());

    u16::from(shell_mode_hint(mode).is_some() || app.next_prompt_new_session_armed())
}

fn input_prompt(mode: ComposerMode) -> (&'static str, Color) {
    if mode.is_shell() {
        ("$ ", BrandTheme::success())
    } else {
        // An active skill deliberately does NOT get a mode prefix. Echoing the
        // skill name inside the composer ("> bugbounty") pushed the typed text
        // right and read like leftover slash-command text stuck in the input.
        // The active skill is already reported by the system message, the
        // header, and `clear_skill`, so the composer stays uncluttered.
        ("> ", BrandTheme::accent())
    }
}

#[cfg(test)]
pub(crate) fn input_prompt_len(app: &dyn TuiState, _next_prompt: usize) -> usize {
    unicode_width::UnicodeWidthStr::width(
        input_prompt(composer_mode(app.input(), app.is_remote_mode())).0,
    )
}

pub(crate) fn next_input_prompt_number(app: &dyn TuiState) -> usize {
    app.display_user_message_count() + 1
}

pub(super) fn wrapped_input_line_count(
    app: &dyn TuiState,
    area_width: u16,
    _next_prompt: usize,
) -> usize {
    let mode = composer_mode(app.input(), app.is_remote_mode());
    let line_width = ComposerColumns::new(app, mode, area_width).line_width;
    if line_width == 0 {
        return 1;
    }

    // Measuring height needs no styled Lines or cursor scan. The same cached
    // segments are reused by drawing and mouse hit-testing below.
    wrap_input_segments(app.input(), line_width).len().max(1)
}

#[derive(Clone, Copy)]
enum PendingFeedbackKind {
    Pending,
    Interleave,
}

fn format_stream_tokens(tokens: u64) -> String {
    // Keep rounded thousands from displaying as "1000k" immediately before
    // the million-scale representation begins.
    if tokens >= 999_500 {
        format!("{:.1}M", tokens as f64 / 1_000_000.0)
    } else if tokens >= 1_000 {
        format!("{:.0}k", tokens as f64 / 1_000.0)
    } else {
        tokens.to_string()
    }
}

fn occasional_session_history_warning(
    total_tokens: u64,
    compaction_count: usize,
    context_limit: Option<usize>,
    width: usize,
    elapsed_secs: u64,
) -> Option<String> {
    let context_limit = context_limit.and_then(|limit| u64::try_from(limit).ok());
    let token_threshold = context_limit.unwrap_or(100_000).max(1);

    if total_tokens < token_threshold || width < 64 {
        return None;
    }

    // This is not current context usage, so keep it an occasional nudge rather
    // than a persistent warning. The first reminder is never shown before the
    // session has processed a full model context window, then it reappears at
    // context-window-sized token intervals as the session grows. Keep the
    // existing time gate as a short visibility window within each interval.
    let token_interval = token_threshold;
    let token_window = (token_interval / 20).clamp(10_000, 100_000);
    if (total_tokens - token_threshold) % token_interval >= token_window {
        return None;
    }
    if elapsed_secs % 300 >= 10 {
        return None;
    }

    let tokens = format_stream_tokens(total_tokens);
    let compactions = if compaction_count > 0 {
        format!(
            " and {compaction_count} compact{}",
            if compaction_count == 1 { "" } else { "s" }
        )
    } else {
        String::new()
    };

    Some(format!(
        "Session history: {tokens} tokens processed{compactions}; /clear starts fresh context"
    ))
}

fn connection_phase_label(phase: &ConnectionPhase) -> String {
    match phase {
        ConnectionPhase::Authenticating => "refreshing sign-in".to_string(),
        ConnectionPhase::Connecting => "connecting".to_string(),
        ConnectionPhase::SendingRequest => "working".to_string(),
        ConnectionPhase::WaitingForResponse => "waiting for response".to_string(),
        ConnectionPhase::Streaming => "responding".to_string(),
        ConnectionPhase::Retrying { attempt, max } => format!("retrying {}/{}", attempt, max),
    }
}

fn display_connection_type(connection_type: &str) -> String {
    match connection_type.trim() {
        "https/sse" => "https".to_string(),
        "websocket/persistent-fresh" => "websocket".to_string(),
        "websocket/persistent-reuse" => "existing websocket".to_string(),
        other => other.to_string(),
    }
}

fn normalize_status_detail(detail: &str) -> Option<String> {
    let trimmed = detail.trim();
    if trimmed.is_empty() {
        return None;
    }

    Some(
        match trimmed {
            "fresh websocket" => "opening websocket",
            "reusing websocket" => "using existing websocket",
            "websocket healthcheck" => "verifying websocket",
            "https fallback" => "using https fallback",
            other => other,
        }
        .to_string(),
    )
}

fn transport_label_overlaps(left: &str, right: &str) -> bool {
    let left = left.trim().to_ascii_lowercase();
    let right = right.trim().to_ascii_lowercase();
    !left.is_empty()
        && !right.is_empty()
        && (left == right || left.contains(&right) || right.contains(&left))
}

fn collect_transport_context_labels(
    detail: Option<String>,
    connection: Option<String>,
    upstream: Option<String>,
) -> Vec<String> {
    let mut labels = Vec::new();

    if let Some(detail) = detail.filter(|detail| !detail.trim().is_empty()) {
        labels.push(detail);
    }

    if let Some(connection) = connection.filter(|conn| !conn.trim().is_empty()) {
        let overlaps_existing = labels
            .iter()
            .any(|existing| transport_label_overlaps(existing, &connection));
        if !overlaps_existing {
            labels.push(connection);
        }
    }

    if let Some(upstream) = upstream
        .map(|upstream| upstream.trim().to_string())
        .filter(|upstream| !upstream.is_empty())
    {
        labels.push(format!("via {}", upstream));
    }

    labels
}

fn transport_context_labels(app: &dyn TuiState) -> Vec<String> {
    collect_transport_context_labels(
        app.status_detail()
            .and_then(|detail| normalize_status_detail(&detail)),
        app.connection_type()
            .map(|conn| display_connection_type(&conn))
            .filter(|conn| !conn.is_empty()),
        app.upstream_provider(),
    )
}

fn streaming_liveness_label(
    time_str: String,
    stale_secs: Option<f32>,
    stream_message_ended: bool,
) -> String {
    if stream_message_ended {
        return time_str;
    }
    match stale_secs {
        Some(s) if s > 15.0 => format!("\u{26a0} stalled {:.0}s \u{00b7} {}", s, time_str),
        Some(s) if s > 5.0 => format!("(idle {:.0}s) \u{00b7} {}", s, time_str),
        Some(s) if s > 2.0 => format!("(quiet {:.0}s) \u{00b7} {}", s, time_str),
        _ => time_str,
    }
}

fn batch_progress_state(
    batch_prog: Option<&crate::bus::BatchProgress>,
    initial_total: Option<usize>,
) -> (usize, usize, Option<&str>) {
    match batch_prog {
        Some(progress) => (
            progress.completed,
            progress.total,
            progress.last_completed.as_deref(),
        ),
        None => (0, initial_total.unwrap_or(0), None),
    }
}

fn batch_running_summary(batch_prog: &crate::bus::BatchProgress) -> Option<String> {
    summarize_batch_running_tools_compact(&batch_prog.running)
}

fn append_batch_progress_spans(
    spans: &mut Vec<Span<'static>>,
    anim_color: Color,
    batch_prog: Option<&crate::bus::BatchProgress>,
    initial_total: Option<usize>,
) {
    let running_summary = batch_prog.and_then(batch_running_summary);
    let (completed, total, last_completed) = batch_progress_state(batch_prog, initial_total);

    if total > 0 {
        spans.push(Span::styled(
            format!(" · {}/{} done", completed, total),
            Style::default().fg(anim_color).bold(),
        ));
        // Inline gradient progress bar so the batch's position within the run
        // is visible at a glance, not just as two numbers. Sized to fit a
        // normal-width terminal; collapses gracefully on narrow panes.
        let frac = completed as f32 / total as f32;
        let bar_width = 10usize;
        let filled = ((frac * bar_width as f32).round() as usize).clamp(0, bar_width);
        spans.push(Span::styled(" ", Style::default()));
        if filled > 0 {
            spans.push(Span::styled(
                "█".repeat(filled),
                Style::default().fg(anim_color),
            ));
        }
        let empty = bar_width - filled;
        if empty > 0 {
            spans.push(Span::styled(
                "░".repeat(empty),
                Style::default().fg(dim_color()),
            ));
        }
        spans.push(Span::styled(
            format!(" {:>3}%", (frac * 100.0).round() as u8),
            Style::default().fg(anim_color),
        ));
    }

    if let Some(running) = running_summary {
        spans.push(Span::styled(
            format!(" · running: {}", running),
            Style::default().fg(dim_color()),
        ));
    }

    if let Some(tool_name) = last_completed.filter(|_| completed < total) {
        spans.push(Span::styled(
            format!(" · last done: {}", tool_name),
            Style::default().fg(dim_color()),
        ));
    }
}

/// One independently-droppable piece of a status row, tagged with the priority
/// that decides what survives when the terminal is too narrow to show it all.
///
/// Status rows used to be a single long concatenation that a trailing ellipsis
/// clipped from the right, so whatever sat at the end (context usage, cost, the
/// queued suffix) vanished first regardless of importance. Building rows from
/// segments lets the renderer drop the least useful piece first and guarantees
/// the high-priority facts survive down to very narrow widths.
struct StatusSegment {
    /// Lower values survive longer when space runs out.
    priority: u8,
    text: String,
    /// Shorter substitute tried when `text` does not fit, e.g. token totals
    /// without the per-direction breakdown or a model name without its
    /// provider prefix.
    short: Option<String>,
    color: Color,
    bold: bool,
}

const STATUS_SEGMENT_GAP: &str = " · ";

/// Below this width the header session strip may have dropped fragments to fit,
/// so the idle bottom row falls back to the full stats line. Above it the
/// session numbers (model, tokens, ctx, queue) live in the header strip and the
/// bottom row stays a clean activity/tip line.
const NARROW_STATUS_FALLBACK_WIDTH: u16 = 56;

impl StatusSegment {
    fn new(priority: u8, text: impl Into<String>, color: Color) -> Self {
        Self {
            priority,
            text: text.into(),
            short: None,
            color,
            bold: false,
        }
    }

    fn short(mut self, short: impl Into<String>) -> Self {
        self.short = Some(short.into());
        self
    }

    fn bold(mut self) -> Self {
        self.bold = true;
        self
    }

    /// The widest variant of this segment that fits in `budget` columns, or
    /// `None` when even the short form is too long.
    fn fit(&self, budget: usize) -> Option<&str> {
        use unicode_width::UnicodeWidthStr;
        if UnicodeWidthStr::width(self.text.as_str()) <= budget {
            return Some(self.text.as_str());
        }
        let short = self.short.as_deref()?;
        (UnicodeWidthStr::width(short) <= budget).then_some(short)
    }

    fn style(&self) -> Style {
        let style = Style::default().fg(self.color);
        if self.bold { style.bold() } else { style }
    }
}

/// Fit status segments into `max_width` columns, keeping as many as possible
/// by priority while rendering the survivors in their original display order.
///
/// Lower `priority` wins space first; ties are resolved by display order. A
/// dropped segment frees both its own width and the separator that would have
/// preceded it, so the joined line always lands exactly within budget instead
/// of being clipped mid-text by an ellipsis.
fn fit_status_segments(segments: &[StatusSegment], max_width: usize) -> Line<'static> {
    use unicode_width::UnicodeWidthStr;

    if max_width == 0 {
        return Line::default();
    }
    let gap_width = UnicodeWidthStr::width(STATUS_SEGMENT_GAP);

    let mut by_priority: Vec<usize> = (0..segments.len()).collect();
    by_priority.sort_unstable_by_key(|&index| (segments[index].priority, index));

    let mut kept: Vec<(usize, &str)> = Vec::with_capacity(segments.len());
    let mut used = 0usize;
    for index in by_priority {
        let segment = &segments[index];
        let separator = if kept.is_empty() { 0 } else { gap_width };
        let budget = max_width.saturating_sub(used + separator);
        let text = if let Some(text) = segment.fit(budget) {
            text
        } else {
            // Compact existing readings before hiding another useful fact.
            // Only commit substitutions when the new segment can actually fit.
            let savings: usize = kept
                .iter()
                .map(|(index, text)| {
                    segments[*index].short.as_deref().map_or(0, |short| {
                        UnicodeWidthStr::width(*text).saturating_sub(UnicodeWidthStr::width(short))
                    })
                })
                .sum();
            let compact_budget = max_width.saturating_sub(used - savings + separator);
            let Some(text) = segment.fit(compact_budget) else {
                continue;
            };
            let required =
                (used + separator + UnicodeWidthStr::width(text)).saturating_sub(max_width);
            let mut reclaimed = 0;
            for (index, kept_text) in kept.iter_mut().rev() {
                if reclaimed >= required {
                    break;
                }
                if let Some(short) = segments[*index].short.as_deref() {
                    let saving = UnicodeWidthStr::width(*kept_text)
                        .saturating_sub(UnicodeWidthStr::width(short));
                    if saving > 0 {
                        *kept_text = short;
                        reclaimed += saving;
                    }
                }
            }
            used -= reclaimed;
            text
        };
        used += separator + UnicodeWidthStr::width(text);
        kept.push((index, text));
    }

    kept.sort_unstable_by_key(|(index, _)| *index);
    let mut spans: Vec<Span<'static>> = Vec::with_capacity(kept.len() * 2);
    for (position, (index, text)) in kept.into_iter().enumerate() {
        if position > 0 {
            spans.push(Span::styled(
                STATUS_SEGMENT_GAP,
                Style::default().fg(dim_color()),
            ));
        }
        spans.push(Span::styled(text.to_owned(), segments[index].style()));
    }
    Line::from(spans)
}

/// Compact `ctx=` fragment shared by the idle stats line and the tip line.
/// `42%` when the context window is known, the raw token count otherwise.
/// Five-cell context meter: filled cells track usage so pressure reads at a
/// glance, while the exact `ctx=NN%` text beside it stays authoritative.
fn context_meter(input_tokens: u64, limit: usize) -> String {
    if limit == 0 {
        return "\u{25b1}\u{25b1}\u{25b1}\u{25b1}\u{25b1}".to_string();
    }
    let ratio = (input_tokens as f64 / limit as f64).clamp(0.0, 1.0);
    let filled = (ratio * 5.0).round() as usize;
    (0..5)
        .map(|i| if i < filled { '\u{25b0}' } else { '\u{25b1}' })
        .collect()
}

/// Full status segment: meter + exact reading when the limit is known,
/// bare token count otherwise (a meter without a limit would invent one).
fn context_segment(app: &dyn TuiState, input_tokens: u64) -> String {
    match crate::alphacode_tui::tui::known_context_limit(app.context_limit()) {
        Some(limit) => format!(
            "{} ctx={}",
            context_meter(input_tokens, limit),
            super::status_support::format_context_percent(input_tokens, limit)
        ),
        _ => format!("ctx={}", format_stream_tokens(input_tokens)),
    }
}

fn idle_context_fragment(app: &dyn TuiState, input_tokens: u64) -> String {
    match crate::alphacode_tui::tui::known_context_limit(app.context_limit()) {
        Some(limit) => super::status_support::format_context_percent(input_tokens, limit),
        _ => format_stream_tokens(input_tokens),
    }
}

/// Return the compact context label shared by the idle tip and stats rows.
fn idle_context_suffix(app: &dyn TuiState) -> Option<String> {
    let used = app.current_context_tokens()?;
    (used > 0).then(|| format!(" · {}", context_segment(app, used)))
}

/// Reserve space for context before selecting an idle tip, so truncation of a
/// long tip can never remove the context value that follows it.
fn idle_status_tip_line(
    app: &dyn TuiState,
    max_width: usize,
    elapsed_seconds: u64,
) -> Option<Line<'static>> {
    use unicode_width::UnicodeWidthStr;

    let suffix = idle_context_suffix(app);
    let suffix_width = suffix
        .as_deref()
        .map(UnicodeWidthStr::width)
        .unwrap_or_default();
    let tip_width = max_width.saturating_sub(suffix_width);
    let tip = occasional_status_tip(tip_width, elapsed_seconds)?;
    Some(compose_idle_status_tip(&tip, suffix.as_deref(), max_width))
}

fn compose_idle_status_tip(tip: &str, suffix: Option<&str>, max_width: usize) -> Line<'static> {
    use unicode_width::UnicodeWidthStr;

    let suffix_width = suffix.map(UnicodeWidthStr::width).unwrap_or_default();
    let tip_width = max_width.saturating_sub(suffix_width);
    let tip = truncate_preview(tip, tip_width);
    let mut spans = vec![Span::styled(tip, Style::default().fg(dim_color()))];
    if let Some(suffix) = suffix {
        spans.push(Span::styled(
            suffix.to_string(),
            Style::default().fg(muted_text_color()),
        ));
    }
    truncate_line_with_ellipsis(Line::from(spans), max_width)
}

fn with_idle_context(line: Line<'static>, app: &dyn TuiState, width: usize) -> Line<'static> {
    let Some(suffix) = idle_context_suffix(app) else {
        return line;
    };
    let text = if line.width() == 0 {
        suffix.trim_start_matches(" · ").to_owned()
    } else {
        suffix
    };
    super::truncate_line_preserving_suffix_to_width(
        &line,
        &Line::from(Span::styled(text, Style::default().fg(muted_text_color()))),
        width,
    )
}

/// Build the always-on idle session-stats line shown under the input: session
/// tokens, per-direction tokens, context usage, model identity, estimated cost
/// or provider window usage (when reported), and compaction count.
///
/// The row is assembled from priority-tagged segments and fitted to the
/// available width, so context usage and token totals are never pushed off the
/// edge by lower-value detail — that detail is dropped first instead.
///
/// Returns `None` for a fresh session (nothing to show yet) so the rotating
/// tips keep the line friendly instead of a zeroed counter.
fn idle_session_stats_line(app: &dyn TuiState, max_width: usize) -> Option<Line<'static>> {
    let (total_in, total_out) = app.total_session_tokens()?;
    let total = total_in.saturating_add(total_out);
    if total == 0 {
        return None;
    }

    let model_short = super::shorten_model_name(&app.provider_model());
    let context = app
        .current_context_tokens()
        .filter(|used| *used > 0)
        .map(|used| idle_context_fragment(app, used));

    // Below this width even the shortest useful arrangement crowds itself; the
    // compact builder's hard-reserved `tokens · ctx` layout reads better.
    const COMPACT_FALLBACK_WIDTH: usize = 28;
    if max_width < COMPACT_FALLBACK_WIDTH {
        return Some(compact_idle_session_stats_line(
            &model_short,
            total,
            context.as_deref(),
            max_width,
        ));
    }

    let provider = app.provider_name();
    let provider_display = if provider.is_empty() {
        "auto".to_string()
    } else {
        provider.to_string()
    };

    // Priority 1 (context usage) > 2 (session tokens) > 3 (model identity) >
    // 4 (provider billing/window) > 5 (estimated cost, housekeeping).
    let mut segments: Vec<StatusSegment> = Vec::with_capacity(7);
    if let Some(guard) = app.session_guard_snapshot() {
        let status = if let Some(reason) = guard.stalled_reason.as_deref() {
            format!("STALL: {}", reason)
        } else {
            format!(
                "guard {}/{} tokens · {} turns · {} blockers · {} claims",
                format_stream_tokens(guard.cumulative_tokens),
                format_stream_tokens(guard.token_budget),
                guard.turns,
                guard.blockers,
                guard.unverified_claims,
            )
        };
        segments.push(StatusSegment::new(1, status, muted_text_color()));
    }
    if !model_short.is_empty() {
        segments.push(
            StatusSegment::new(
                3,
                format!("{} \u{00b7} {}", provider_display, model_short),
                user_color(),
            )
            .short(model_short.clone())
            .bold(),
        );
    }
    segments.push(
        StatusSegment::new(
            2,
            format!(
                "\u{2301} {} total \u{00b7} \u{2191}{} \u{00b7} \u{2193}{}",
                format_stream_tokens(total),
                format_stream_tokens(total_in),
                format_stream_tokens(total_out),
            ),
            muted_text_color(),
        )
        .short(format!("\u{2301} {}", format_stream_tokens(total))),
    );
    if let Some(used) = app.current_context_tokens().filter(|used| *used > 0) {
        segments.push(
            StatusSegment::new(1, context_segment(app, used), muted_text_color())
                .short(format!("ctx={}", context.as_deref().unwrap_or_default())),
        );
    }

    let data = app.info_widget_data();
    if let Some(info) = data.usage_info.as_ref().filter(|info| info.available) {
        let usage = if matches!(info.provider, super::info_widget::UsageProvider::CostBased)
            && info.total_cost > 0.0
        {
            Some(format!("billed ${:.2}", info.total_cost))
        } else {
            let mut parts = Vec::new();
            if let Some(label) = info
                .primary_limit_label
                .as_deref()
                .filter(|_| info.five_hour > 0.0)
            {
                parts.push(format!("{} {:.0}%", label, info.five_hour * 100.0));
            }
            if let Some(label) = info
                .secondary_limit_label
                .as_deref()
                .filter(|_| info.seven_day > 0.0)
            {
                parts.push(format!("{} {:.0}%", label, info.seven_day * 100.0));
            }
            (!parts.is_empty()).then(|| parts.join(STATUS_SEGMENT_GAP))
        };
        if let Some(usage) = usage {
            segments.push(StatusSegment::new(4, usage, muted_text_color()));
        }
    }

    segments.push(StatusSegment::new(
        5,
        format!(
            "est. ${} @ ${}/M",
            super::info_widget::format_token_value_usd(total),
            super::info_widget::NOTIONAL_USD_PER_MTOK
        ),
        success_color(),
    ));

    let compactions = app.session_compaction_count();
    if compactions > 0 {
        segments.push(StatusSegment::new(
            5,
            format!(
                "{} compact{}",
                compactions,
                if compactions == 1 { "" } else { "s" }
            ),
            muted_text_color(),
        ));
    }

    let recovered = crate::alphacode_app_core::agent::provider_errors_auto_recovered();
    if recovered > 0 {
        segments.push(StatusSegment::new(
            5,
            format!("{} recovered", recovered),
            muted_text_color(),
        ));
    }

    // The status dot is always drawn, so the segments get only the width left
    // over after it.
    const DOT_WIDTH: usize = 2; // "● "
    let stats = fit_status_segments(&segments, max_width.saturating_sub(DOT_WIDTH));
    if stats.spans.is_empty() {
        return None;
    }

    let mut spans = vec![Span::styled(
        "\u{25cf} ",
        Style::default()
            .fg(success_color())
            .add_modifier(Modifier::BOLD),
    )];
    spans.extend(stats.spans);
    Some(Line::from(spans))
}

/// Build the narrow-terminal session summary, reserving width for token and
/// context metrics before spending the remainder on a shortened model name.
fn compact_idle_session_stats_line(
    model: &str,
    total_tokens: u64,
    context: Option<&str>,
    max_width: usize,
) -> Line<'static> {
    use unicode_width::UnicodeWidthStr;

    if max_width == 0 {
        return Line::default();
    }

    let token_count = format_stream_tokens(total_tokens);
    let metrics = match context {
        Some(context) if max_width < 24 => format!("{token_count} · ctx{context}"),
        Some(context) => format!("{token_count} tok · ctx={context}"),
        None if max_width < 24 => token_count,
        None => format!("{token_count} tok"),
    };
    let marker = "● ";
    let separator = " · ";
    let metrics_width = UnicodeWidthStr::width(metrics.as_str());
    let marker_width = UnicodeWidthStr::width(marker);
    if let Some(context) = context
        && marker_width + metrics_width > max_width
    {
        return truncate_line_with_ellipsis(
            Line::styled(
                format!("ctx={context}"),
                Style::default().fg(muted_text_color()),
            ),
            max_width,
        );
    }
    let separator_width = UnicodeWidthStr::width(separator);
    let model_budget = max_width.saturating_sub(marker_width + separator_width + metrics_width);

    let mut spans = vec![Span::styled(
        marker,
        Style::default()
            .fg(success_color())
            .add_modifier(Modifier::BOLD),
    )];
    if model_budget >= 6 && !model.is_empty() {
        let model = truncate_preview(model, model_budget);
        if !model.is_empty() {
            spans.push(Span::styled(
                model,
                Style::default()
                    .fg(user_color())
                    .add_modifier(Modifier::BOLD),
            ));
            spans.push(Span::raw(separator));
        }
    }
    spans.push(Span::styled(
        metrics,
        Style::default().fg(muted_text_color()),
    ));
    truncate_line_with_ellipsis(Line::from(spans), max_width)
}

pub(super) fn draw_status(frame: &mut Frame, app: &dyn TuiState, area: Rect, pending_count: usize) {
    if area.is_empty() {
        return;
    }
    let processing = app.is_processing();
    let status = app.status();
    let shows_turn_metrics = matches!(
        &status,
        ProcessingStatus::Streaming | ProcessingStatus::RunningTool(_)
    );
    let turn_changes = if !processing || shows_turn_metrics {
        super::work_summary::turn_changes(app, area.width)
    } else {
        None
    };
    let elapsed = app.elapsed().map(|d| d.as_secs_f32()).unwrap_or(0.0);
    let stale_secs = app.time_since_activity().map(|d| d.as_secs_f32());
    let kv_cache_problem = if shows_turn_metrics {
        let (cache_read, cache_creation) = app.streaming_cache_tokens();
        detect_kv_cache_problem(
            &app.provider_name(),
            app.upstream_provider().as_deref(),
            app.display_user_message_count(),
            app.streaming_tokens().0,
            cache_read,
            cache_creation,
            app.cache_ttl_status().as_ref(),
        )
    } else {
        None
    };

    let queued_suffix = if pending_count > 0 {
        format!(" · +{} queued", pending_count)
    } else {
        String::new()
    };

    let line = if let Some(build_progress) = crate::build::read_build_progress() {
        let spinner = super::activity_indicator(elapsed, 12.5);
        Line::from(vec![
            Span::styled(spinner, Style::default().fg(warning_color())),
            Span::styled(
                format!(" {}", build_progress),
                Style::default().fg(warning_color()),
            ),
        ])
    } else if let Some(remaining) = app.rate_limit_remaining() {
        let secs = remaining
            .as_secs()
            .saturating_add(u64::from(remaining.subsec_nanos() > 0));
        let spinner = super::activity_indicator(elapsed, 4.0);
        let time_str = if secs >= 3600 {
            let hours = secs / 3600;
            let mins = (secs % 3600) / 60;
            format!("{}h {}m", hours, mins)
        } else if secs >= 60 {
            let mins = secs / 60;
            let s = secs % 60;
            format!("{}m {}s", mins, s)
        } else {
            format!("{}s", secs)
        };
        Line::from(streaming_status_spans(
            spinner,
            vec![
                StatusSegment::new(2, format!("Retrying in {time_str}"), warning_color())
                    .short(format!("Retry {time_str}"))
                    .bold(),
            ],
            queued_suffix_for_segment(&queued_suffix),
            area.width as usize,
        ))
    } else if processing {
        let spinner = super::activity_indicator(elapsed, 12.5);

        match status {
            ProcessingStatus::Idle => Line::from(""),
            ProcessingStatus::Sending => Line::from(streaming_status_spans(
                spinner,
                vec![
                    StatusSegment::new(
                        2,
                        format!("Sending… {}", format_elapsed(elapsed)),
                        dim_color(),
                    )
                    .short("Sending…"),
                ],
                queued_suffix_for_segment(&queued_suffix),
                area.width as usize,
            )),
            ProcessingStatus::Connecting(ref phase) => {
                let phase_label = connection_phase_label(phase);
                // "Suspiciously long" is measured per connection attempt, not
                // across the whole turn, so later round-trips don't immediately
                // render yellow just because the turn has been running a while.
                let phase_elapsed = app
                    .connection_phase_elapsed()
                    .map_or(elapsed, |d| d.as_secs_f32());
                let label_color = match phase {
                    crate::message::ConnectionPhase::Retrying { .. } => warning_color(),
                    crate::message::ConnectionPhase::Authenticating if phase_elapsed > 10.0 => {
                        warning_color()
                    }
                    crate::message::ConnectionPhase::Connecting if phase_elapsed > 10.0 => {
                        warning_color()
                    }
                    crate::message::ConnectionPhase::SendingRequest if phase_elapsed > 10.0 => {
                        warning_color()
                    }
                    _ => dim_color(),
                };
                let mut segments = vec![
                    StatusSegment::new(
                        2,
                        format!("{phase_label}… {}", format_elapsed(elapsed)),
                        label_color,
                    )
                    .short(phase_label),
                ];
                for label in transport_context_labels(app) {
                    segments.push(StatusSegment::new(7, label, dim_color()));
                }
                Line::from(streaming_status_spans(
                    spinner,
                    segments,
                    queued_suffix_for_segment(&queued_suffix),
                    area.width as usize,
                ))
            }
            ProcessingStatus::Thinking(_start) => {
                let mut segments = vec![
                    StatusSegment::new(
                        2,
                        format!("Thinking · {}", format_elapsed(elapsed)),
                        muted_text_color(),
                    )
                    .short("Thinking"),
                ];
                if let Some(tps) = app.output_tps() {
                    segments.push(generation_rate_segment(tps, app.output_tps_is_estimated()));
                }
                for label in transport_context_labels(app) {
                    segments.push(StatusSegment::new(6, label, dim_color()));
                }
                Line::from(streaming_status_spans(
                    spinner,
                    segments,
                    queued_suffix_for_segment(&queued_suffix),
                    area.width as usize,
                ))
            }
            ProcessingStatus::Streaming => {
                let time_str = format_elapsed(elapsed);
                let (input_tokens, output_tokens) = app.streaming_tokens();
                let stream_message_ended = app.stream_message_ended();

                // Built as priority-tagged segments so a narrow row degrades
                // gracefully: transport detail and per-direction tokens drop
                // first, while the cache warning, liveness label, throughput,
                // and context usage survive (the same `ctx=` reading as the
                // idle line, so it reads identically in both states).
                let mut segments: Vec<StatusSegment> = Vec::with_capacity(6);
                if let Some(changes) = &turn_changes {
                    segments.push(StatusSegment::new(
                        3,
                        super::line_plain_text(changes).trim().to_owned(),
                        super::accent_color(),
                    ));
                }
                let liveness =
                    streaming_liveness_label(time_str.clone(), stale_secs, stream_message_ended);
                let label = if liveness == time_str {
                    let state = if stream_message_ended {
                        "Finishing"
                    } else {
                        "Generating"
                    };
                    format!("{state} · {time_str}")
                } else {
                    liveness
                };
                segments.push(StatusSegment::new(2, label, muted_text_color()).short(time_str));
                if let Some(tps) = app.output_tps() {
                    segments.push(generation_rate_segment(tps, app.output_tps_is_estimated()));
                }
                if let Some(used) = app.current_context_tokens().filter(|used| *used > 0) {
                    let ctx = context_segment(app, used);
                    segments.push(StatusSegment::new(1, ctx, muted_text_color()));
                }
                if input_tokens > 0 || output_tokens > 0 {
                    segments.push(
                        StatusSegment::new(
                            4,
                            format!(
                                "\u{2191}{} \u{00b7} \u{2193}{}",
                                format_stream_tokens(input_tokens),
                                format_stream_tokens(output_tokens)
                            ),
                            muted_text_color(),
                        )
                        .short(format!("\u{2193}{}", format_stream_tokens(output_tokens))),
                    );
                }
                for label in transport_context_labels(app) {
                    segments.push(StatusSegment::new(6, label, dim_color()));
                }
                if let Some(problem) = kv_cache_problem {
                    segments.insert(
                        0,
                        StatusSegment::new(
                            0,
                            format!("\u{26a0} {}", cache_miss_label(problem)),
                            warning_color(),
                        )
                        .bold(),
                    );
                }

                let spans = streaming_status_spans(
                    spinner,
                    segments,
                    queued_suffix_for_segment(&queued_suffix),
                    area.width as usize,
                );
                Line::from(spans)
            }
            ProcessingStatus::WaitingForNetwork { listener } => {
                let mut segments = vec![
                    StatusSegment::new(0, "Waiting for network", warning_color())
                        .short("Reconnecting")
                        .bold(),
                    StatusSegment::new(2, format_elapsed(elapsed), dim_color()),
                    StatusSegment::new(4, listener, dim_color()),
                ];
                if let Some(label) = queued_suffix_for_segment(&queued_suffix) {
                    segments.push(StatusSegment::new(3, label, queued_color()));
                }
                fit_status_segments(&segments, usize::from(area.width))
            }
            ProcessingStatus::RunningTool(ref name) => {
                // The leading glyph is a single pulsing dot so the eye lands
                // on the tool name first; the trailing marquee is a thin
                // gradient sweep that reads as liveness without competing
                // with the bold tool label.
                let trailing_width = 4;
                let anim_color = animated_tool_color(elapsed);
                let decorative = crate::perf::tui_policy().enable_decorative_animations;
                // When decorative animations are disabled we still nudge the bar
                // forward at a slow "liveness" rate so a long-running tool (e.g.
                // bash) reads as alive instead of frozen.
                let bar_speed = if decorative {
                    1.6
                } else {
                    crate::alphacode_tui_style::theme::LIVENESS_INDICATOR_FPS
                        / trailing_width as f32
                };
                let progress = elapsed * bar_speed % 1.0;
                let head_pos = ((progress * trailing_width as f32) as usize) % trailing_width;
                // Trailing marquee: a gradient sweep `▁▂▃▄▃▂▁`-style wave
                // where the brightest cell travels along a thin underscore
                // track. The wave is built as discrete span steps so the
                // highlight can carry the brand accent while the dim cells
                // sit in `dim_color`, giving the bar a polished "alive" feel
                // without the harshness of a single blinking dot.
                let marquee_glyphs = ['\u{2581}', '\u{2582}', '\u{2583}', '\u{2584}'];
                let mut trailing_spans: Vec<Span<'static>> = Vec::with_capacity(trailing_width);
                let dim = dim_color();
                for i in 0..trailing_width {
                    // Distance from the moving head (0..trailing_width-1).
                    // Cell at the head is the brightest; cells further behind
                    // fade into the dim color.
                    let distance = (head_pos + trailing_width - i) % trailing_width;
                    let glyph = if distance == 0 {
                        '\u{2585}' // bright head: top-half block
                    } else {
                        marquee_glyphs[trailing_width - 1 - distance]
                    };
                    let style = if distance == 0 {
                        Style::default().fg(anim_color)
                    } else {
                        Style::default().fg(dim)
                    };
                    trailing_spans.push(Span::styled(glyph.to_string(), style));
                }

                let batch_prog = app.batch_progress();
                let is_batch = name == "batch";
                // For batch: compute initial total from the streaming tool call input
                let batch_total_initial = if is_batch {
                    app.streaming_tool_calls()
                        .last()
                        .and_then(|tc| tc.input.get("tool_calls"))
                        .and_then(|v| v.as_array())
                        .map(|a| a.len())
                } else {
                    None
                };
                let running_call = app.streaming_tool_calls().last().cloned();
                let tool_label = running_call
                    .as_ref()
                    .filter(|tool| {
                        tools_ui::canonical_tool_name(&tool.name)
                            == tools_ui::canonical_tool_name(name)
                    })
                    .map(tools_ui::tool_display_label)
                    .unwrap_or_else(|| name.to_string());
                let tool_detail = if is_batch {
                    None // batch always uses progress display
                } else {
                    running_call
                        .as_ref()
                        .map(get_tool_activity_detail)
                        .filter(|s| !s.is_empty())
                };
                let experimental_notice = app.active_experimental_feature_notice();
                let subagent = app.subagent_status();

                // Leading marker: a single dot so the tool name has a clear
                // visual anchor without a noisy "──●" track on both sides.
                // It alternates ◉/○ on a 1s cycle when decorative animations
                // are on, and holds still otherwise — motion that carries no
                // information is exactly what that policy turns off (the
                // marquee below keeps its slow liveness crawl either way).
                let pulse_phase = (elapsed * 2.0) as i32;
                let pulse_glyph = if decorative && pulse_phase % 2 != 0 {
                    "\u{25CB}" // ○ - hollow ring
                } else {
                    "\u{25C9}" // ◉ - filled circle with center dot
                };
                let mut spans: Vec<Span<'static>> = vec![
                    Span::styled(pulse_glyph, Style::default().fg(anim_color)),
                    Span::styled(" ", Style::default()),
                    Span::styled(tool_label, Style::default().fg(anim_color).bold()),
                    Span::styled(" ", Style::default()),
                ];
                spans.extend(trailing_spans);

                // For batch tool: show "completed/total · last_tool" progress
                // right after the marquee; it is the point of the row, so it
                // is never a candidate for dropping.
                if is_batch {
                    append_batch_progress_spans(
                        &mut spans,
                        anim_color,
                        batch_prog,
                        batch_total_initial,
                    );
                }

                // Everything after the head competes for the remaining width
                // by priority, so a long tool detail can no longer push the
                // elapsed time, the queued count, or the cache warning off
                // the row — the least useful piece is dropped first.
                let mut segments: Vec<StatusSegment> = Vec::with_capacity(7);
                if let Some(changes) = &turn_changes {
                    segments.push(StatusSegment::new(
                        4,
                        super::line_plain_text(changes).trim().to_owned(),
                        super::accent_color(),
                    ));
                }
                if let Some(detail) = tool_detail {
                    segments.push(StatusSegment::new(2, detail, dim_color()));
                }
                if let Some(notice) = experimental_notice {
                    segments.push(
                        StatusSegment::new(1, format!("\u{26a0} {}", notice), warning_color())
                            .bold(),
                    );
                }
                if let Some(status) = subagent {
                    segments.push(StatusSegment::new(4, format!("({})", status), dim_color()));
                }
                if let Some(problem) = kv_cache_problem {
                    segments.push(StatusSegment::new(
                        3,
                        format!("\u{26a0} {}", cache_miss_label(problem)),
                        warning_color(),
                    ));
                }
                segments.push(StatusSegment::new(5, format_elapsed(elapsed), dim_color()));
                if let Some(label) = queued_suffix_for_segment(&queued_suffix) {
                    segments.push(StatusSegment::new(6, label, queued_color()));
                }
                for label in transport_context_labels(app) {
                    segments.push(StatusSegment::new(7, label, dim_color()));
                }
                segments.push(StatusSegment::new(
                    8,
                    format!("{} bg", crate::alphacode_tui_core::keybind::alt_chord("B")),
                    dim_color(),
                ));

                let head_width: usize = spans
                    .iter()
                    .map(|span| unicode_width::UnicodeWidthStr::width(span.content.as_ref()))
                    .sum();
                let fitted = fit_status_segments(
                    &segments,
                    (area.width as usize).saturating_sub(head_width),
                );
                if !fitted.spans.is_empty() {
                    spans.push(Span::styled(
                        STATUS_SEGMENT_GAP,
                        Style::default().fg(dim_color()),
                    ));
                    spans.extend(fitted.spans);
                }
                Line::from(spans)
            }
        }
    } else if let Some((total_in, total_out)) = app.total_session_tokens() {
        let total = total_in.saturating_add(total_out);
        if let Some(warning) = occasional_session_history_warning(
            total,
            app.session_compaction_count(),
            app.context_limit(),
            area.width as usize,
            app.animation_elapsed() as u64,
        ) {
            let severe_token_threshold = app
                .context_limit()
                .and_then(|limit| u64::try_from(limit).ok())
                .map(|limit| limit.saturating_mul(3))
                .unwrap_or(1_000_000);
            let warning_color =
                if total >= severe_token_threshold || app.session_compaction_count() >= 3 {
                    error_color()
                } else {
                    warning_color()
                };
            let warning = Line::from(vec![
                Span::styled("⚠ ", Style::default().fg(warning_color)),
                Span::styled(warning, Style::default().fg(warning_color)),
            ]);
            with_idle_context(warning, app, area.width as usize)
        } else if let Some(changes) = &turn_changes {
            with_idle_context(changes.clone(), app, area.width as usize)
        } else if let Some(tip) =
            idle_status_tip_line(app, area.width as usize, app.animation_elapsed() as u64)
        {
            // Keep the context-usage segment visible even while a tip shows:
            // tips used to displace the `ctx=` reading entirely, hiding the
            // most important number for up to 12s at a time.
            tip
        } else if area.width < NARROW_STATUS_FALLBACK_WIDTH {
            // The session numbers (model, tokens, ctx, queue) live in the
            // header strip now, so the bottom row stays a clean activity/tip
            // line. On narrow terminals the header strip may have dropped
            // fragments, so fall back to the stats line there.
            idle_session_stats_line(app, area.width as usize)
                .unwrap_or_else(|| with_idle_context(Line::default(), app, area.width as usize))
        } else {
            with_idle_context(Line::default(), app, area.width as usize)
        }
    } else if let Some(changes) = &turn_changes {
        with_idle_context(changes.clone(), app, area.width as usize)
    } else if let Some(tip) =
        idle_status_tip_line(app, area.width as usize, app.animation_elapsed() as u64)
    {
        tip
    } else {
        with_idle_context(Line::default(), app, area.width as usize)
    };

    crate::memory::check_staleness();
    let line = truncate_line_with_ellipsis(line, area.width as usize);
    let line = if app.auto_scroll_paused()
        && !app.diff_pane_focus()
        && !app.diagram_focus()
        && !app.swarm_panel_focused()
        && super::last_resolved_chat_scroll() < super::last_max_scroll()
    {
        let key = app.scroll_page_down_key_label();
        let hint = if line.width() == 0 {
            format!("{key} toward latest")
        } else {
            format!(" · {key} toward latest")
        };
        let hint_width = UnicodeWidthStr::width(hint.as_str());
        if usize::from(area.width) >= line.width() + hint_width {
            let mut line = line;
            line.spans
                .push(Span::styled(hint, Style::default().fg(queued_color())));
            line
        } else {
            line
        }
    } else {
        line
    };

    // Subtle background highlight for the status line to visually separate it
    // from the transcript above. Uses a very dim brand-tinted background.
    // `right_fact_cell_is_blank` knows this exact colour, so the session-fact
    // stack can still overlay the row's empty right-hand suffix.
    if area.height > 0 && area.width > 0 {
        super::fill_background(frame, area, status_row_background());
    }

    if app.centered_mode() {
        frame.render_widget(Paragraph::new(line.alignment(Alignment::Center)), area);
        return;
    }
    frame.render_widget(Paragraph::new(line), area);
}

#[path = "ui_input/suggestions.rs"]
mod suggestions;
use suggestions::{command_suggestions_active, suggestion_enter_action};
pub(super) use suggestions::{
    draw_command_suggestions_overlay, draw_prompt_history_search_overlay,
};

#[path = "ui_input/editor.rs"]
mod editor;
use editor::ComposerColumns;
pub(super) use editor::draw_input;

#[path = "ui_input/pending_feedback.rs"]
mod pending_feedback;
use pending_feedback::truncate_preview;
pub(super) use pending_feedback::{
    draw_pending_feedback, pending_prompt_count, pending_queue_preview,
};

#[path = "ui_input/status_layout.rs"]
mod status_layout;
pub(super) use status_layout::centered_line_offset;
#[cfg(test)]
use status_layout::push_queued_suffix;
use status_layout::{
    cache_miss_label, generation_rate_segment, queued_suffix_for_segment, streaming_status_spans,
    truncate_line_with_ellipsis,
};

#[path = "ui_input/notifications.rs"]
mod notifications;
pub(super) use notifications::draw_notification;

#[path = "ui_input/session_facts.rs"]
mod session_facts_ui;
use session_facts_ui::status_row_background;
pub(super) use session_facts_ui::{draw_overscroll_status, draw_right_fact_stack};

#[path = "ui_input/text_layout.rs"]
mod text_layout;
pub(crate) use text_layout::input_cursor_pos_from_screen;
#[cfg(test)]
pub(crate) use text_layout::wrap_input_text;
#[cfg(test)]
use text_layout::wrap_input_text_with_segments;
use text_layout::{
    empty_composer_placeholder, input_copy_snapshot, input_cursor_location, input_scroll_offset,
    input_segment_line, rendered_input_cursor_col, rendered_input_selection_cols,
    rendered_segment_display_width, wrap_input_segments,
};

#[cfg(test)]
#[path = "ui_input/tests.rs"]
mod tests;

#[cfg(test)]
pub(crate) use notifications::build_notification_spans;

#[cfg(test)]
pub(crate) use session_facts_ui::overscroll_provider_display;

#[cfg(test)]
pub(crate) use session_facts_ui::RightFactLine;

#[cfg(test)]
pub(crate) use session_facts_ui::right_fact_placements;

#[cfg(test)]
pub(crate) use session_facts_ui::right_fact_cell_is_blank;

#[cfg(test)]
pub(crate) use suggestions::command_suggestion_window_start;

#[cfg(test)]
pub(crate) use suggestions::command_suggestions_overlay_rect;

#[cfg(test)]
pub(crate) use suggestions::brighten_command_color;

#[cfg(test)]
pub(crate) use suggestions::dim_command_color;

#[cfg(test)]
pub(crate) use text_layout::WrappedInputSegment;

#[cfg(test)]
pub(crate) use text_layout::input_copy_snapshot_parts;

#[cfg(test)]
pub(crate) use text_layout::INPUT_LAYOUT_CACHE_BYTES;

#[cfg(test)]
pub(crate) use text_layout::INPUT_LAYOUT_CACHE;

#[cfg(test)]
pub(crate) use text_layout::compute_input_segments;

#[cfg(test)]
pub(crate) use text_layout::update_input_segments;

#[cfg(test)]
pub(crate) use text_layout::cursor_col_for_segment;

#[cfg(test)]
pub(crate) use text_layout::byte_offset_for_rendered_col;
