//! Error toast widget — short-lived, role-colored, dismissible.
//!
//! # Why this exists
//!
//! Before this widget, every error in the TUI went through one of two
//! paths:
//!
//! 1. `app.push_display_message(DisplayMessage { role: "error", .. })` —
//!    the error became an inline markdown block, visually identical to a
//!    user message. Users had to scroll up to find it after the next
//!    turn scrolled the transcript.
//! 2. A silent log line via `crate::logging::warn!`. The user never
//!    saw it.
//!
//! Neither path is right for *transient* errors: "OAuth flow cancelled",
//! "rate-limited by upstream", "checksum mismatch, will retry". They
//! deserve a brief, distinct, dismissible surface that doesn't pollute
//! the transcript.
//!
//! # Design
//!
//! - A bounded queue (max 4 visible toasts) so a flood of errors doesn't
//!   fill the screen; collapsed notices are evicted before diagnostics the
//!   user has explicitly expanded.
//! - Each toast has an `expires_at: Instant`; rendering skips expired
//!   ones and prunes them lazily.
//! - Three severities: `Error` (red), `Warning` (amber), `Info` (blue),
//!   all drawn from the existing palette roles so they theme correctly.
//! - Per-toast `Esc` dismissal hook is wired in the input layer (not in
//!   this file), so the widget stays render-only.
//! - Long failures collapse to a short preview while complete diagnostics stay
//!   available in the expandable hint.
//! - Toasts in one stack share a right edge and width, so notifications line up
//!   instead of appearing as unrelated floating boxes.
//!
//! # Public API
//!
//! ```ignore
//! use crate::alphacode_tui::tui::ui_error_toast;
//! ui_error_toast::push_error("OAuth flow was cancelled by the user.");
//! ui_error_toast::push_warning("Rate-limited; retrying in 30s.");
//! ui_error_toast::push_info("New session started.");
//! ui_error_toast::clear();   // dismiss all toasts immediately
//! ```

#[cfg(not(test))]
use std::sync::Mutex;
use std::time::{Duration, Instant};

use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph, Wrap},
};

use crate::alphacode_tui::tui::ui_transitions::{Transition, ease_out_cubic};
use crate::alphacode_tui_style::icons::Icon;
use crate::alphacode_tui_style::palette::{Role, role_color};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Severity tier — drives the color and icon of the toast.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    /// Something failed and the user should notice.
    Error,
    /// Heads-up; non-fatal but worth a glance.
    Warning,
    /// FYI / status update.
    Info,
}

impl Severity {
    /// Icon shown at the start of the toast line.
    fn icon(self) -> &'static str {
        match self {
            Self::Error => Icon::Error.glyph(),
            Self::Warning => Icon::Warn.glyph(),
            Self::Info => Icon::Info.glyph(),
        }
    }

    /// Label prefix (`Error`, `Warning`, `Info`) used by screen readers
    /// and printed as the toast's "kind" badge after the icon.
    fn label(self) -> &'static str {
        match self {
            Self::Error => "Error",
            Self::Warning => "Warning",
            Self::Info => "Info",
        }
    }

    /// Role used for the border + icon color.
    fn role(self) -> Role {
        match self {
            Self::Error => Role::Error,
            Self::Warning => Role::Warning,
            Self::Info => Role::Info,
        }
    }
}

/// One queued toast.
#[derive(Debug, Clone)]
pub struct Toast {
    pub severity: Severity,
    pub message: String,
    pub hint: Option<String>,
    pub recovery: Option<String>,
    pub created_at: Instant,
    pub ttl: Duration,
    /// Whether the toast is expanded to show the full message and hint.
    /// Collapsed toasts show a truncated preview; expanded show everything.
    pub expanded: bool,
    /// Number of consecutive identical notifications merged into this card.
    pub occurrences: u32,
}

impl Toast {
    fn expires_at(&self) -> Instant {
        self.created_at + self.ttl
    }

    fn is_expired(&self, now: Instant) -> bool {
        // Expanding a notification is an explicit request to inspect its
        // diagnostics. Never remove that content while it is being read; the
        // user can dismiss it with Esc once they are done. Collapsed toasts
        // remain intentionally short-lived so routine status chatter does not
        // accumulate over the transcript.
        !self.expanded && now >= self.expires_at()
    }
}

/// Maximum number of toasts shown at once. Beyond this, the oldest collapsed
/// toast is evicted first so expanded diagnostics stay visible while there is
/// another notice available to remove.
pub const MAX_VISIBLE_TOASTS: usize = 4;

/// Default time-to-live for a toast.
pub const DEFAULT_TTL: Duration = Duration::from_secs(6);

/// Maximum toast width in cells. Expanded details use a wider cap.
pub const MAX_TOAST_WIDTH: u16 = 60;

/// Maximum toast width when expanded.
pub const MAX_TOAST_WIDTH_EXPANDED: u16 = 100;

/// Collapsed messages stay short; full diagnostics remain available by
/// expanding the toast.
const TOAST_PREVIEW_WIDTH: usize = 48;
const MAX_TOAST_DETAIL_CHARS: usize = 8_000;

/// Process-global toast queue. A `Mutex<Vec<Toast>>` is fine here: the
/// queue is touched once per push (from input handlers), once per render
/// pass (to drain expired entries), and contention is therefore bounded
/// to user-driven actions + 60Hz render. If profiling ever shows this is
/// hot, swap for a `crossbeam` channel — but the current shape keeps the
/// API a one-liner from any call site.
#[cfg(not(test))]
static TOASTS: Mutex<Vec<Toast>> = Mutex::new(Vec::new());

#[cfg(test)]
thread_local! {
    // Each libtest case runs on its own thread. A process-global queue lets
    // unrelated fixtures clear or inject toasts between count() and Esc,
    // changing which keyboard action the test exercises.
    static TEST_TOASTS: std::cell::RefCell<Vec<Toast>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn with_toasts<T>(f: impl FnOnce(&mut Vec<Toast>) -> T) -> T {
    #[cfg(not(test))]
    {
        let mut guard = TOASTS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        f(&mut guard)
    }
    #[cfg(test)]
    {
        TEST_TOASTS.with(|toasts| f(&mut toasts.borrow_mut()))
    }
}

/// Push an error toast with the default TTL.
pub fn push_error(message: impl Into<String>) {
    push(Severity::Error, message, None);
}

/// Push an error toast with an extra hint line (e.g. "Try /login again.").
pub fn push_error_with_hint(message: impl Into<String>, hint: impl Into<String>) {
    push(Severity::Error, message, Some(hint.into()));
}

/// How long a diagnostics-carrying error toast stays up. The transcript
/// keeps only a one-line summary of a failure, so a toast holding the
/// full error is the only in-session copy of the cause; expiring it
/// after the default seconds destroys the evidence before the user can
/// read it. It still dismisses with Esc and never expires while
/// expanded, like every toast.
pub const DIAGNOSTIC_TTL: Duration = Duration::from_secs(30 * 60);

/// Push an error toast whose hint carries full diagnostics (e.g. the
/// complete provider error behind a one-line transcript summary).
pub fn push_error_with_diagnostics(message: impl Into<String>, hint: impl Into<String>) {
    push_with_ttl(
        Severity::Error,
        message.into(),
        Some(hint.into()),
        DIAGNOSTIC_TTL,
    );
}

/// Push an error toast with a recovery suggestion (e.g. "Did you mean /login?").
pub fn push_error_with_recovery(message: impl Into<String>, recovery: impl Into<String>) {
    push_with_recovery(Severity::Error, message, Some(recovery.into()));
}

/// Push a warning toast with a recovery suggestion.
pub fn push_warning_with_recovery(message: impl Into<String>, recovery: impl Into<String>) {
    push_with_recovery(Severity::Warning, message, Some(recovery.into()));
}

/// Push an info toast with a recovery suggestion.
pub fn push_info_with_recovery(message: impl Into<String>, recovery: impl Into<String>) {
    push_with_recovery(Severity::Info, message, Some(recovery.into()));
}

/// Push an error toast specifically for auth failures with a tailored recovery path.
pub fn push_auth_error(provider: &str) {
    let message = format!("{} authentication failed", provider);
    let hint = "Check your credentials or run /login to re-authenticate.";
    let recovery = "/login — Re-authenticate with provider";
    push_with_ttl_and_recovery(
        Severity::Error,
        message,
        Some(hint.to_string()),
        Some(recovery.to_string()),
        None,
        DEFAULT_TTL,
    );
}

/// Push a warning toast for rate limits with recovery guidance.
pub fn push_rate_limit_with_recovery(
    provider: &str,
    attempt: u32,
    max_attempts: u32,
    retry_after_secs: u64,
) {
    let message = format!(
        "{provider}: rate-limited, retrying in {retry_after_secs}s (attempt {attempt}/{max_attempts})"
    );
    let hint = if retry_after_secs >= 5 {
        "Task preserved and queued; the agent will keep trying automatically."
    } else {
        "Retrying now."
    };
    let recovery = "Task preserved and queued. Use /model only if you choose to switch providers.";
    // Do not pin a toast to the screen for the entire provider cooldown. The
    // queue owns the retry deadline; the UI should remain unobtrusive.
    let ttl = Duration::from_secs(retry_after_secs.clamp(2, 12));
    push_with_ttl_and_recovery(
        Severity::Warning,
        message,
        Some(hint.to_string()),
        Some(recovery.to_string()),
        None,
        ttl,
    );
}

/// Push a warning toast with the default TTL.
pub fn push_warning(message: impl Into<String>) {
    push(Severity::Warning, message, None);
}

/// Push an info toast with the default TTL.
pub fn push_info(message: impl Into<String>) {
    push(Severity::Info, message, None);
}

/// Push a rate-limit toast with the seconds-until-retry so the user can
/// see exactly when the in-flight retry will fire. We size the TTL to
/// match the ETA so the toast naturally disappears at the moment the
/// retry actually happens.
pub fn push_rate_limit(provider: &str, attempt: u32, max_attempts: u32, retry_after_secs: u64) {
    let message = format!(
        "{provider}: rate-limited, retrying in {retry_after_secs}s (attempt {attempt}/{max_attempts})"
    );
    let hint = if retry_after_secs >= 5 {
        "Task preserved and queued; the agent will keep trying automatically."
    } else {
        "Retrying now."
    };
    let ttl = Duration::from_secs(retry_after_secs.clamp(2, 12));
    push_with_ttl(Severity::Warning, message, Some(hint.to_string()), ttl);
}

/// Push a server-error toast so transient 5xx are visible without
/// polluting the transcript.
pub fn push_server_error(provider: &str, status: u16, retry_after_secs: Option<u64>) {
    let message = match retry_after_secs {
        Some(secs) => format!("{provider}: HTTP {status} (server error), retrying in {secs}s"),
        None => format!("{provider}: HTTP {status} (server error), retrying…"),
    };
    let hint = "The server is having a transient issue; the agent will keep trying.";
    let ttl = retry_after_secs
        .map(Duration::from_secs)
        .unwrap_or_else(|| Duration::from_secs(4))
        .max(Duration::from_secs(2));
    push_with_ttl(Severity::Warning, message, Some(hint.to_string()), ttl);
}

/// What kind of hard HTTP 400 the provider returned (classified by the
/// agent recovery layer — the raw body alone rarely says it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadRequestKind {
    /// The message was refused under the model's content policy.
    ContentPolicy,
    /// The payload exceeded the model's context window.
    ContextOverflow,
    /// Anything else: endpoint/model/parameter configuration issue.
    Configuration,
}

impl BadRequestKind {
    pub(crate) fn from_error_text(error_text: &str) -> Self {
        let lower = error_text.to_ascii_lowercase();
        let overflow = lower.contains("context length")
            || lower.contains("context window")
            || lower.contains("context size")
            || lower.contains("context capacity")
            || lower.contains("too many tokens")
            || lower.contains("exceeds context")
            || lower.contains("token limit")
            || lower.contains("prompt too long")
            || lower.contains("prompt is too long")
            || lower.contains("prompt too large")
            || lower.contains("prompt is too large")
            || lower.contains("prompt size")
            || lower.contains("maximum prompt")
            || lower.contains("request too large")
            || lower.contains("input too large")
            || lower.contains("input is too large");
        if overflow {
            Self::ContextOverflow
        } else {
            Self::Configuration
        }
    }
}

/// Push a toast for a hard HTTP 400 so the failure class is visible at a
/// glance without wading through the transcript.
///
/// Each class has its own recovery path, and the provider body almost never
/// says which one it was:
/// - content policy → switch model (different upstreams apply different policies);
/// - context overflow → /compact;
/// - everything else → /doctor to check endpoint, model, and key configuration.
pub fn push_bad_request(provider: &str, kind: BadRequestKind) {
    match kind {
        BadRequestKind::ContentPolicy => push_with_recovery(
            Severity::Warning,
            format!("{provider}: HTTP 400 — refused under this model's content policy"),
            Some(
                "/model — Switch model (different upstreams apply different policies)".to_string(),
            ),
        ),
        BadRequestKind::ContextOverflow => push_with_recovery(
            Severity::Warning,
            format!("{provider}: HTTP 400 — payload exceeds the model's context window"),
            Some("/compact — Shrink the session history, then retry".to_string()),
        ),
        BadRequestKind::Configuration => push_with_recovery(
            Severity::Error,
            format!("{provider}: HTTP 400 (bad request)"),
            Some("/doctor — Check endpoint, model, and key configuration".to_string()),
        ),
    }
}

/// Push a toast with explicit severity and TTL.
pub fn push_with_ttl(
    severity: Severity,
    message: impl Into<String>,
    hint: Option<String>,
    ttl: Duration,
) {
    push_with_ttl_and_recovery(severity, message, hint, None, None, ttl);
}

/// Push a toast with explicit severity, hint, recovery suggestion, and TTL.
pub fn push_with_ttl_and_recovery(
    severity: Severity,
    message: impl Into<String>,
    hint: Option<String>,
    recovery: Option<String>,
    _expanded: Option<bool>,
    ttl: Duration,
) {
    let raw_message = clean_toast_text(&message.into());
    let hint = hint.map(|text| clean_toast_text(&text));
    let recovery = recovery.map(|text| clean_toast_text(&text));
    let (message, details) = compact_toast_message(&raw_message);
    let hint = match (hint, details) {
        (Some(hint), Some(details)) => Some(format!("{details}\n\nSuggestion: {hint}")),
        (None, Some(details)) => Some(details),
        (hint, None) => hint,
    };

    with_toasts(|guard| {
        let now = Instant::now();
        guard.retain(|toast| !toast.is_expired(now));
        if let Some(index) = guard.iter().rposition(|toast| {
            toast.severity == severity
                && toast.message == message
                && toast.hint == hint
                && toast.recovery == recovery
        }) {
            let mut previous = guard.remove(index);
            previous.occurrences = previous.occurrences.saturating_add(1);
            // Extend readability without restarting the slide-in animation or
            // collapsing diagnostics the user is currently inspecting.
            previous.ttl = now
                .saturating_duration_since(previous.created_at)
                .saturating_add(ttl);
            if previous.expanded {
                // Keep diagnostics in place while the user is reading them.
                let insert_at = index.min(guard.len());
                guard.insert(insert_at, previous);
            } else {
                // A collapsed repeat is the newest event, so put its card at
                // the bottom where Enter and Escape naturally target it.
                guard.push(previous);
            }
            return;
        }
        guard.push(Toast {
            severity,
            message,
            hint,
            recovery,
            created_at: Instant::now(),
            ttl,
            expanded: false,
            occurrences: 1,
        });
        // Keep the stack bounded, but respect an explicit request to inspect
        // diagnostics when a routine collapsed notice can be removed instead.
        while guard.len() > MAX_VISIBLE_TOASTS {
            let drop_index = guard.iter().position(|toast| !toast.expanded).unwrap_or(0);
            guard.remove(drop_index);
        }
    });
}

/// Notifications are plain terminal cells, never terminal control sequences.
fn clean_toast_text(text: &str) -> String {
    let plain = crate::alphacode_base::message::strip_ansi_escape_sequences(text);
    plain
        .replace("\r\n", "\n")
        .chars()
        .filter_map(|ch| match ch {
            '\r' => Some('\n'),
            '\t' => Some(' '),
            '\n' => Some(ch),
            ch if ch.is_control() => None,
            ch => Some(ch),
        })
        .collect()
}

fn compact_toast_message(message: &str) -> (String, Option<String>) {
    let normalized = message.split_whitespace().collect::<Vec<_>>().join(" ");
    let multiple_lines = message
        .lines()
        .filter(|line| !line.trim().is_empty())
        .count()
        > 1;
    if !multiple_lines && UnicodeWidthStr::width(normalized.as_str()) <= TOAST_PREVIEW_WIDTH {
        return (normalized, None);
    }

    let first_line = message
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("Something went wrong");
    let first_line = first_line
        .strip_prefix("Error: ")
        .or_else(|| first_line.strip_prefix("error: "))
        .unwrap_or(first_line)
        .trim();
    let preview = truncate_to_width(first_line, TOAST_PREVIEW_WIDTH.saturating_sub(1));
    let preview = if preview == first_line {
        preview
    } else {
        format!("{preview}…")
    };

    let mut details: String = message.chars().take(MAX_TOAST_DETAIL_CHARS).collect();
    if message.chars().count() > MAX_TOAST_DETAIL_CHARS {
        details.push_str("\n… additional diagnostic text was omitted");
    }
    (preview, Some(details))
}

fn truncate_to_width(text: &str, max_width: usize) -> String {
    let mut width = 0usize;
    let mut end = 0usize;
    for (index, grapheme) in text.grapheme_indices(true) {
        let grapheme_width = grapheme.width();
        if width.saturating_add(grapheme_width) > max_width {
            break;
        }
        width += grapheme_width;
        end = index + grapheme.len();
    }
    text[..end].trim_end().to_string()
}

fn wrapped_line_count(text: &str, width: usize) -> usize {
    let width = width.max(1);
    let mut lines = 0usize;
    for logical_line in text.lines() {
        if logical_line.trim().is_empty() {
            lines += 1;
            continue;
        }

        let mut current_width = 0usize;
        for word in logical_line.split_whitespace() {
            let word_width = UnicodeWidthStr::width(word);
            if current_width > 0 && current_width + 1 + word_width <= width {
                current_width += 1 + word_width;
                continue;
            }
            if current_width > 0 {
                lines += 1;
            }
            lines += word_width / width;
            current_width = word_width % width;
        }
        lines += usize::from(current_width > 0);
    }
    lines.max(1)
}

/// Push a toast with a recovery suggestion.
pub fn push_with_recovery(
    severity: Severity,
    message: impl Into<String>,
    recovery: Option<String>,
) {
    push_with_ttl_and_recovery(severity, message, None, recovery, None, DEFAULT_TTL);
}

fn push(severity: Severity, message: impl Into<String>, hint: Option<String>) {
    push_with_ttl(severity, message, hint, DEFAULT_TTL);
}

/// Clear all currently-visible toasts programmatically.
pub fn clear() {
    with_toasts(|toasts| toasts.clear());
}

/// Dismiss a single toast by index. Out-of-range indices are ignored.
pub fn dismiss(index: usize) {
    with_toasts(|guard| {
        if index < guard.len() {
            guard.remove(index);
        }
    });
}

/// Dismiss the newest visible toast, which is the card Escape targets.
/// Returns false when the queue is empty so input routing can handle the same
/// Escape key without a separate, racy count check.
pub fn dismiss_latest() -> bool {
    let now = Instant::now();
    with_toasts(|guard| {
        guard.retain(|toast| !toast.is_expired(now));
        guard.pop().is_some()
    })
}

/// Toggle the expanded state of a toast by index. When expanded, the full
/// message and hint are shown at wider width. Out-of-range indices are
/// ignored. Returns whether the toast was expanded after toggling.
pub fn toggle_expand(index: usize) -> bool {
    with_toasts(|guard| {
        if let Some(toast) = guard.get_mut(index) {
            if toast.hint.is_none() && toast.recovery.is_none() {
                return false;
            }
            toast.expanded = !toast.expanded;
            toast.expanded
        } else {
            false
        }
    })
}

/// Toggle the newest visible toast atomically with selecting it.
pub fn toggle_latest_expand() -> Option<bool> {
    let now = Instant::now();
    with_toasts(|guard| {
        guard.retain(|toast| !toast.is_expired(now));
        guard.last_mut().and_then(|toast| {
            if toast.hint.is_none() && toast.recovery.is_none() {
                return None;
            }
            toast.expanded = !toast.expanded;
            Some(toast.expanded)
        })
    })
}

/// Expand a specific toast by index. Out-of-range indices are ignored.
pub fn expand(index: usize) {
    with_toasts(|guard| {
        if let Some(toast) = guard.get_mut(index) {
            toast.expanded = true;
        }
    });
}

/// Collapse a specific toast by index. Out-of-range indices are ignored.
pub fn collapse(index: usize) {
    with_toasts(|guard| {
        if let Some(toast) = guard.get_mut(index) {
            toast.expanded = false;
        }
    });
}

/// Snapshot of the current toast queue, after pruning expired entries.
/// Returns owned `Toast`s so the caller can render without holding the
/// mutex during ratatui calls.
pub fn snapshot() -> Vec<Toast> {
    let now = Instant::now();
    with_toasts(|guard| {
        guard.retain(|t| !t.is_expired(now));
        guard.clone()
    })
}

/// Number of currently-visible toasts. Used by tests and the `/help`
/// overlay ("3 active toasts" status line).
pub fn count() -> usize {
    snapshot().len()
}

fn toast_expand_hint(toast: &Toast) -> &'static str {
    if toast.recovery.is_some() {
        "▸ Alt+E: newest suggestions · Esc: dismiss newest"
    } else {
        "▸ Alt+E: newest details · Esc: dismiss newest"
    }
}

/// Render the toast queue into `area`.
///
/// Layout: anchored to the bottom-right of the supplied area, with a
/// 1-cell margin. Toasts in the stack share a width and right edge; content
/// wraps within the terminal bounds and expanded diagnostics can use a wider
/// card. Toasts stack vertically with a 1-cell gap between them.
///
/// This is called once per render pass after the main frame has been
/// drawn, so the toasts visually float over the transcript.
pub fn draw(frame: &mut ratatui::Frame, area: Rect) {
    let toasts = snapshot();
    if toasts.is_empty() || area.width == 0 || area.height == 0 {
        return;
    }
    if area.width < 12 || area.height < 4 {
        // Keep the newest failure visible in very small terminals. Omitting
        // the full card is reasonable when there is no room for its controls,
        // but silently dropping every notification hides actionable errors.
        if let Some(toast) = toasts.last() {
            let line = crate::alphacode_tui_render::truncate_line_with_ellipsis_to_width(
                &Line::from(format!("{} {}", toast.severity.icon(), toast.message)),
                usize::from(area.width),
            )
            .style(Style::default().fg(role_color(toast.severity.role())));
            let compact_area = Rect::new(
                area.x,
                area.y.saturating_add(area.height - 1),
                area.width,
                1,
            );
            frame.render_widget(Clear, compact_area);
            frame.render_widget(
                Paragraph::new(line).style(Style::default().bg(role_color(Role::CodeBg))),
                compact_area,
            );
        }
        return;
    }

    let width_cap = if toasts.iter().any(|toast| toast.expanded) {
        MAX_TOAST_WIDTH_EXPANDED
    } else {
        MAX_TOAST_WIDTH
    }
    .min(area.width.saturating_sub(2));
    let widest_message = toasts
        .iter()
        .map(|toast| UnicodeWidthStr::width(toast.message.as_str()))
        .max()
        .unwrap_or(0);
    // Leave enough room for a short recovery phrase even when the primary
    // message is brief. This makes stacked notices feel like one stable
    // component instead of changing width as progress text changes.
    let width = u16::try_from(widest_message.saturating_add(4))
        .unwrap_or(u16::MAX)
        .max(36)
        .min(width_cap);
    if width < 12 {
        return;
    }

    let inner_width = usize::from(width.saturating_sub(2)).max(1);
    let max_height = area.height.saturating_sub(2).max(3);
    let mut bottom = area.y.saturating_add(area.height).saturating_sub(2);
    for (toast_index, toast) in toasts.iter().enumerate().rev() {
        // Slide-in: young toasts rise from one row below with an ease-out
        // settle, so the stack reads as fluid rather than popping in. The
        // animation is ~180ms and only shifts the spawn row, so it never
        // moves a toast that the user is already reading.
        const SLIDE_IN_MS: f32 = 180.0;
        let mut slide = Transition::new(SLIDE_IN_MS / 1000.0);
        slide.advance(toast.created_at.elapsed().as_secs_f32());
        let slide_rows: u16 = if slide.is_complete() {
            0
        } else {
            // ease_out_cubic: fast start, gentle settle.
            let eased = ease_out_cubic(slide.progress);
            ((1.0_f32 - eased) * 2.0).round() as u16 // 2 → 1 → 0 rows
        };

        // Every toast in a stack shares one width and right edge, so errors read
        // as one tidy notification group instead of unrelated floating boxes.
        let message_lines = wrapped_line_count(&toast.message, inner_width);
        let detail_lines = if toast.expanded {
            toast
                .hint
                .as_deref()
                .map(|hint| wrapped_line_count(hint, inner_width))
                .unwrap_or(0)
                + toast
                    .recovery
                    .as_deref()
                    .map(|recovery| {
                        recovery
                            .lines()
                            .enumerate()
                            .map(|(index, line)| {
                                let prefix = if index == 0 { " ↳ " } else { "   " };
                                wrapped_line_count(&format!("{prefix}{line}"), inner_width)
                            })
                            .sum::<usize>()
                    })
                    .unwrap_or(0)
        } else if toast.hint.is_some() || toast.recovery.is_some() {
            wrapped_line_count(toast_expand_hint(toast), inner_width)
        } else {
            0
        };
        let body_lines = message_lines.saturating_add(detail_lines);
        let height = u16::try_from(body_lines.saturating_add(2))
            .unwrap_or(u16::MAX)
            .min(max_height);
        let has_older_expanded = toasts[..toast_index].iter().any(|older| older.expanded);
        let is_newest = toast_index + 1 == toasts.len();
        if has_older_expanded && !toast.expanded && !is_newest {
            // Keep the newest event as the visible stack anchor, but let
            // intermediate routine notices yield room to diagnostics the
            // user explicitly expanded.
            continue;
        }
        let available_height = bottom
            .saturating_sub(area.y)
            .saturating_add(1)
            .min(max_height);
        if available_height < 3 {
            break; // No room for another titled card above the visible stack.
        }
        if height > available_height && !toast.expanded {
            // A short-lived collapsed notice must not crowd out older
            // diagnostics the user explicitly opened.
            continue;
        }
        let height = height.min(available_height);
        let y = bottom.saturating_add(1).saturating_sub(height);
        let x = area.x + area.width.saturating_sub(width + 1);
        bottom = y.saturating_sub(2); // one blank row between stacked toasts

        let toast_area = Rect {
            x,
            y: y.saturating_add(slide_rows.min(2))
                .min(area.y.saturating_add(area.height.saturating_sub(height))),
            width,
            height,
        };

        // Clear the area under the toast so the chat transcript does not
        // bleed through.
        frame.render_widget(Clear, toast_area);

        let border_color = role_color(toast.severity.role());
        // Show expand/collapse indicator when hint is available.
        let expand_indicator = if toast.hint.is_some() || toast.recovery.is_some() {
            if toast.expanded { " ▾" } else { " ▸" }
        } else {
            ""
        };
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(ratatui::widgets::BorderType::Rounded)
            .border_style(Style::default().fg(border_color))
            .title(Span::styled(
                format!(
                    " {} {}{}{} ",
                    toast.severity.icon(),
                    toast.severity.label(),
                    if toast.occurrences > 1 {
                        format!(" ×{}", toast.occurrences)
                    } else {
                        String::new()
                    },
                    expand_indicator
                ),
                Style::default()
                    .fg(border_color)
                    .add_modifier(Modifier::BOLD),
            ));

        let mut lines: Vec<Line<'static>> = Vec::new();
        lines.push(Line::from(Span::styled(
            toast.message.clone(),
            Style::default(),
        )));
        if toast.expanded {
            // Expanded: show full hint.
            if let Some(hint) = &toast.hint {
                for detail_line in hint.lines() {
                    lines.push(Line::from(Span::styled(
                        detail_line.to_string(),
                        Style::default().fg(role_color(Role::Dim)),
                    )));
                }
            }
            // Expanded: show recovery suggestion.
            if let Some(recovery) = &toast.recovery {
                for (index, recovery_line) in recovery.lines().enumerate() {
                    let prefix = if index == 0 { " ↳ " } else { "   " };
                    lines.push(Line::from(Span::styled(
                        format!("{prefix}{recovery_line}"),
                        Style::default()
                            .fg(role_color(Role::Success))
                            .add_modifier(Modifier::ITALIC),
                    )));
                }
            }
        } else if toast.hint.is_some() || toast.recovery.is_some() {
            // Collapsed: show expand indicator.
            let collapse_hint = toast_expand_hint(toast);
            lines.push(Line::from(Span::styled(
                collapse_hint,
                Style::default().fg(role_color(Role::Dim)),
            )));
        }

        // Toast text is user/provider-facing prose: same shared bidi pass as
        // every other grid surface before it reaches the buffer.
        let lines = crate::alphacode_render_core::prepare_rtl_lines(lines);
        let paragraph = Paragraph::new(lines).block(block).wrap(Wrap { trim: true });
        frame.render_widget(paragraph, toast_area);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bad_request_classifier_recognizes_common_context_overflow_wording() {
        for message in [
            "maximum context length exceeded",
            "context size exceeds model limit",
            "context capacity exceeded",
            "prompt is too long",
            "prompt is too large",
            "maximum prompt size exceeded",
            "token limit exceeded",
            "input too large for model",
            "input is too large for model",
        ] {
            assert_eq!(
                BadRequestKind::from_error_text(message),
                BadRequestKind::ContextOverflow,
                "{message}"
            );
        }
        assert_eq!(
            BadRequestKind::from_error_text("invalid model parameter"),
            BadRequestKind::Configuration
        );
    }

    fn reset() {
        clear();
    }

    #[test]
    fn parallel_fixtures_cannot_dismiss_or_inject_each_others_toasts() {
        reset();
        push_error("parent notification");
        std::thread::spawn(|| {
            assert_eq!(count(), 0);
            clear();
            push_warning("other fixture");
            assert_eq!(snapshot()[0].message, "other fixture");
        })
        .join()
        .unwrap();
        assert_eq!(count(), 1);
        assert_eq!(snapshot()[0].message, "parent notification");
        reset();
    }

    #[test]
    fn repeated_notifications_keep_one_readable_card() {
        reset();
        push_error_with_hint("Connection lost", "Retrying");
        expand(0);
        let first = snapshot()[0].created_at;
        for _ in 0..20 {
            push_error_with_hint("Connection lost", "Retrying");
        }
        let cards = snapshot();
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].occurrences, 21);
        assert_eq!(cards[0].created_at, first);
        assert!(cards[0].expanded);
        push_error_with_hint("Connection lost", "Use /login");
        assert_eq!(
            count(),
            2,
            "different recovery guidance must remain distinct"
        );
        reset();
    }

    #[test]
    fn repeated_toasts_coalesce_across_other_notifications() {
        reset();
        push_error_with_hint("Connection lost", "Retrying");
        expand(0);
        let created_at = snapshot()[0].created_at;
        push_warning("Another event");
        push_error_with_hint("Connection lost", "Retrying");

        let cards = snapshot();
        assert_eq!(cards.len(), 2);
        assert_eq!(cards[0].message, "Connection lost");
        assert_eq!(cards[0].occurrences, 2);
        assert_eq!(cards[0].created_at, created_at);
        assert!(cards[0].expanded);
        assert_eq!(cards[1].message, "Another event");
        reset();
    }

    #[test]
    fn collapsed_repeat_moves_to_newest_position() {
        reset();
        push_error("Connection lost");
        let created_at = snapshot()[0].created_at;
        push_warning("Another event");
        push_error("Connection lost");

        let cards = snapshot();
        assert_eq!(cards.len(), 2);
        assert_eq!(cards[0].message, "Another event");
        assert_eq!(cards[1].message, "Connection lost");
        assert_eq!(cards[1].occurrences, 2);
        assert_eq!(cards[1].created_at, created_at);
        reset();
    }

    #[test]
    fn notification_content_cannot_leak_terminal_controls() {
        assert_eq!(
            clean_toast_text("\x1b[31mFailed\x1b[0m\r\nTry\t/login\x07"),
            "Failed\nTry /login"
        );
    }

    #[test]
    fn push_and_count() {
        reset();
        assert_eq!(count(), 0);
        push_error("first");
        push_warning("second");
        push_info("third");
        assert_eq!(count(), 3);
        reset();
    }

    #[test]
    fn max_visible_caps_queue() {
        reset();
        for i in 0..10 {
            push_error(format!("toast {i}"));
        }
        // Queue is bounded — only the most recent MAX_VISIBLE_TOASTS survive.
        assert_eq!(count(), MAX_VISIBLE_TOASTS);
        reset();
    }

    #[test]
    fn expanded_diagnostics_survive_when_collapsed_toasts_can_be_evicted() {
        reset();
        push_error_with_hint("Connection lost", "Full provider diagnostics");
        expand(0);
        for i in 0..MAX_VISIBLE_TOASTS {
            push_warning(format!("Transient notice {i}"));
        }

        let cards = snapshot();
        assert_eq!(cards.len(), MAX_VISIBLE_TOASTS);
        assert_eq!(cards[0].message, "Connection lost");
        assert!(cards[0].expanded);
        assert!(
            cards
                .iter()
                .any(|toast| toast.message == "Transient notice 2")
        );
        reset();
    }

    #[test]
    fn expanded_diagnostic_keeps_visible_space_in_a_crowded_stack() {
        reset();
        push_error_with_hint("Connection lost", "Full provider diagnostics");
        expand(0);
        push_warning("Intermediate notice one");
        push_warning("Intermediate notice two");
        push_warning("Newest notice");

        let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 10))
            .expect("test terminal");
        terminal
            .draw(|frame| draw(frame, frame.area()))
            .expect("render crowded toast stack");
        let buffer = terminal.backend().buffer();
        let rendered = (0..10)
            .map(|y| (0..60).map(|x| buffer[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");

        assert!(rendered.contains("Connection lost"), "{rendered}");
        assert!(rendered.contains("Newest notice"), "{rendered}");
        reset();
    }

    #[test]
    fn ttl_expires_toast() {
        reset();
        push_with_ttl(Severity::Error, "instant", None, Duration::from_millis(0));
        // After 0ms TTL, the toast is already expired at snapshot time.
        std::thread::sleep(Duration::from_millis(2));
        assert_eq!(count(), 0);
        reset();
    }

    #[test]
    fn rate_limit_toast_renders_preserved_task_guidance_without_long_cooldown() {
        reset();
        push_rate_limit_with_recovery("provider", 1, 3, 60);
        let toast = &snapshot()[0];
        assert_eq!(
            toast.expires_at() - toast.created_at,
            Duration::from_secs(12)
        );
        assert_eq!(
            toast.recovery.as_deref(),
            Some("Task preserved and queued. Use /model only if you choose to switch providers.")
        );
        expand(0);
        let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 18))
            .expect("test terminal");
        terminal
            .draw(|frame| draw(frame, frame.area()))
            .expect("render toast");
        let buffer = terminal.backend().buffer();
        let rendered = (0..18)
            .map(|y| {
                (0..120)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(rendered.contains("Task preserved and queued"), "{rendered}");
        reset();
    }

    #[test]
    fn collapsed_toast_renders_newest_card_keyboard_guidance() {
        reset();
        push_error_with_hint("Could not connect", "Try again shortly.");
        let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(70, 8))
            .expect("test terminal");
        terminal
            .draw(|frame| draw(frame, frame.area()))
            .expect("render toast");
        let buffer = terminal.backend().buffer();
        let rendered = (0..8)
            .map(|y| (0..70).map(|x| buffer[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(rendered.contains("Alt+E: newest details"), "{rendered}");
        assert!(rendered.contains("dismiss newest"), "{rendered}");
        reset();
    }

    #[test]
    fn expanded_toast_stays_visible_past_its_ttl_until_dismissed() {
        reset();
        push_with_ttl(
            Severity::Error,
            "diagnostic details",
            Some("Open the log for the full request trace".to_string()),
            Duration::from_millis(0),
        );
        expand(0);

        assert_eq!(count(), 1, "expanded diagnostics must not vanish mid-read");
        dismiss(0);
        assert_eq!(count(), 0);
        reset();
    }

    #[test]
    fn clear_removes_all() {
        reset();
        push_error("a");
        push_warning("b");
        clear();
        assert_eq!(count(), 0);
        reset();
    }

    #[test]
    fn severity_icon_role_mapping_is_distinct() {
        // Each severity picks a distinct role. If two ever collapse to
        // the same role, the toast colors will be indistinguishable and
        // this test fails.
        assert_ne!(Severity::Error.role(), Severity::Warning.role());
        assert_ne!(Severity::Warning.role(), Severity::Info.role());
        assert_ne!(Severity::Error.role(), Severity::Info.role());
        // Each severity also exposes a non-empty icon and label.
        for sev in [Severity::Error, Severity::Warning, Severity::Info] {
            assert!(!sev.icon().is_empty());
            assert!(!sev.label().is_empty());
        }
    }

    #[test]
    fn long_errors_collapse_to_a_short_preview_and_keep_details() {
        let raw = format!(
            "Error: provider request failed after retries\nCaused by: {}",
            "upstream diagnostic details ".repeat(30)
        );
        let (preview, details) = compact_toast_message(&raw);

        assert!(UnicodeWidthStr::width(preview.as_str()) <= TOAST_PREVIEW_WIDTH);
        assert!(!preview.contains('\n'));
        let details = details.expect("long error should keep expandable details");
        assert!(details.contains("Caused by:"));
        assert!(details.contains("upstream diagnostic details"));
    }

    #[test]
    fn short_errors_stay_unchanged() {
        let (preview, details) = compact_toast_message("Could not connect");
        assert_eq!(preview, "Could not connect");
        assert!(details.is_none());
    }

    #[test]
    fn dismiss_removes_one() {
        reset();
        push_error("a");
        push_error("b");
        push_error("c");
        dismiss(1); // remove the middle one
        let snap = snapshot();
        assert_eq!(snap.len(), 2);
        // The remaining two should be the original first and third; their
        // messages should be "a" and "c" in that order.
        assert_eq!(snap[0].message, "a");
        assert_eq!(snap[1].message, "c");
        reset();
    }

    #[test]
    fn latest_toast_expansion_is_selected_and_updated_atomically() {
        reset();
        assert_eq!(toggle_latest_expand(), None);
        push_error("older");
        push_error_with_hint("newest", "Details");
        assert_eq!(toggle_latest_expand(), Some(true));
        let cards = snapshot();
        assert!(!cards[0].expanded);
        assert!(cards[1].expanded);
        assert_eq!(toggle_latest_expand(), Some(false));
        assert!(dismiss_latest());
        assert!(dismiss_latest());
        assert!(!dismiss_latest());
        reset();
    }

    #[test]
    fn latest_toast_shortcuts_prune_expired_cards() {
        reset();
        push_with_ttl(Severity::Error, "already expired", None, Duration::ZERO);
        assert_eq!(toggle_latest_expand(), None);
        assert!(!dismiss_latest());
        assert_eq!(count(), 0);
        reset();
    }

    #[test]
    fn plain_toasts_cannot_be_expanded_without_visible_details() {
        reset();
        push_error("Could not connect");
        assert_eq!(toggle_latest_expand(), None);
        assert!(!toggle_expand(0));
        let cards = snapshot();
        assert!(!cards[0].expanded);
        reset();
    }

    #[test]
    fn toast_preview_preserves_graphemes_and_terminal_width() {
        assert_eq!(
            truncate_to_width("e\u{301}👩\u{200d}💻x", 3),
            "e\u{301}👩\u{200d}💻"
        );
        assert_eq!(truncate_to_width("e\u{301}👩\u{200d}💻x", 1), "e\u{301}");
    }
}
